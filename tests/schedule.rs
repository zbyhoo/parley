//! Exercise the runner with a local CLI and isolated project state.
mod common;
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

fn parley(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.current_dir(root)
        .env_clear()
        .env("HOME", common::home(root))
        .env("PATH", format!("{}:/bin:/usr/bin", root.display()));
    cmd
}

fn schedule(root: &Path) -> Command {
    let mut cmd = parley(root);
    cmd.arg("schedule");
    cmd
}

fn database(root: &Path) -> std::path::PathBuf {
    fs::read_dir(root.join(".local/state/parley/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("schedule.sqlite")
}

fn sql(root: &Path, query: &str) -> String {
    let out = Command::new("sqlite3")
        .args(["-cmd", ".timeout 2000"])
        .arg(database(root))
        .arg(query)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    fs::create_dir(p.join(".codex")).unwrap();
    fs::write(
        p.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"model","supported_reasoning_levels":[{"effort":"high"}]}]}"#,
    )
    .unwrap();
    fs::write(
        p.join("codex"),
        r#"#!/bin/sh
test "$PARLEY_WORKER" = 1 || exit 1
cat >/dev/null
while test -f block; do sleep 0.05; done
echo start >> starts
if test -f answer; then
    echo '{"type":"thread.started","thread_id":"job"}'
    cat answer
    echo '{"type":"turn.completed"}'
    if test -f hold_exit; then
        echo $$ > worker_pid
        touch ready
        while test -f hold_exit; do sleep 0.02; done
    fi
    exit 0
fi
echo broken >&2
echo token=SECRET123 >&2
exit 2
"#,
    )
    .unwrap();
    fs::set_permissions(p.join("codex"), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        schedule(p)
            .args(["add", "1h", "codex", "model", "high", "check"])
            .output()
            .unwrap()
            .status
            .success()
    );
    sql(
        p,
        r#"PRAGMA user_version=0; UPDATE jobs SET due=0,result='{"status":"done","result":"old","team":"first"}'"#,
    );
    tmp
}

struct Runner(Child);
impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(p: &Path, status: &str) -> Value {
    for _ in 0..150 {
        let v: Value = serde_json::from_str(&sql(p, "SELECT result FROM jobs")).unwrap();
        if v["status"] == status {
            return v;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!(
        "expected {status}, got {}",
        sql(p, "SELECT result FROM jobs")
    )
}

#[test]
fn failure_keeps_last_answer_across_retries() {
    let tmp = fixture();
    let p = tmp.path();
    let _runner = Runner(schedule(p).arg("run").spawn().unwrap());
    for _ in 0..2 {
        let v = wait_for(p, "failed");
        assert_eq!(v["previous"]["result"], "old");
        assert!(v["previous"].get("previous").is_none());
        assert_eq!(v["reason"], "exit");
        assert!(v["error"].as_str().unwrap().contains("exit status: 2"));
        assert!(v["error"].as_str().unwrap().contains("broken"));
        assert!(!v.to_string().contains("SECRET123"));
        sql(
            p,
            "UPDATE jobs SET due=0,result=json_set(result,'$.status','running')",
        );
    }
}

#[test]
fn running_and_interrupted_keep_last_answer() {
    let tmp = fixture();
    let p = tmp.path();
    fs::write(p.join("block"), "").unwrap();
    let mut runner = Runner(schedule(p).arg("run").spawn().unwrap());
    let v = wait_for(p, "running");
    unsafe {
        libc::kill(runner.0.id() as i32, libc::SIGTERM);
    }
    assert!(runner.0.wait().unwrap().success());
    let stopped = wait_for(p, "interrupted");
    assert_eq!(v["previous"]["result"], "old");
    assert_eq!(stopped["previous"], v["previous"]);
}

#[test]
fn future_database_rejects_removal() {
    let tmp = fixture();
    let p = tmp.path();
    let id = sql(p, "PRAGMA user_version=999; SELECT id FROM jobs");
    let db = database(p);
    let before = fs::read(&db).unwrap();
    let out = schedule(p).args(["remove", &id]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read(&db).unwrap(), before);
}

#[test]
fn question_preserves_answer_until_success() {
    let tmp = fixture();
    let p = tmp.path();
    let reply = |text: &str| {
        let item = serde_json::json!({"type":"item.completed","item":{"type":"agent_message","text":text}});
        fs::write(p.join("answer"), format!("{item}\n")).unwrap();
    };
    reply(r#"{"parley":1,"confirm":"Proceed?"}"#);
    let _runner = Runner(schedule(p).arg("run").spawn().unwrap());
    // Distinguish the old completed row from the next completed turn.
    for _ in 0..150 {
        if sql(p, "SELECT json_extract(result,'$.question') FROM jobs") == "1" {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let question = wait_for(p, "done");
    assert_eq!(question["question"], true);
    assert_eq!(question["previous"]["result"], "old");
    reply("new");
    sql(
        p,
        "UPDATE jobs SET due=0,result=json_set(result,'$.status','running')",
    );
    let answer = wait_for(p, "done");
    assert_eq!(answer["result"], "new");
    assert!(answer.get("previous").is_none());
}

#[test]
fn future_version_only_in_wal_rejects_all_commands_without_checkpoint() {
    let tmp = fixture();
    let p = tmp.path();
    let id = sql(p, "PRAGMA user_version=1; SELECT id FROM jobs");
    let db = database(p);
    let wal = db.with_extension("sqlite-wal");
    // Exit without closing SQLite, leaving the committed version in the WAL.
    assert!(
        Command::new("python3")
            .args([
                "-c",
                r#"
import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("PRAGMA journal_mode=WAL")
db.execute("PRAGMA user_version=9")
os._exit(0)
"#
            ])
            .arg(&db)
            .status()
            .unwrap()
            .success()
    );
    let before = fs::read(&db).unwrap();
    assert_eq!(&before[60..64], &1u32.to_be_bytes());
    let pending = fs::read(&wal).unwrap();
    assert!(!pending.is_empty());
    for args in [
        &["list"][..],
        &["result", &id],
        &["remove", &id],
        &["add", "1h", "codex", "model", "high", "check"],
        &["run"],
        &["start"],
        &["stop"],
    ] {
        let out = schedule(p).args(args).output().unwrap();
        assert_eq!(fs::read(&db).unwrap(), before, "{args:?}");
        assert_eq!(fs::read(&wal).unwrap(), pending, "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains("schema version 9"),
            "{args:?}: {err}"
        );
    }
}

#[test]
fn reads_leave_missing_database_absent() {
    let tmp = fixture();
    let p = tmp.path();
    let db = database(p);
    fs::remove_file(&db).unwrap();
    assert!(schedule(p).arg("list").output().unwrap().status.success());
    assert!(!db.exists());
    assert!(
        !schedule(p)
            .args(["result", "missing"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!db.exists());
}

#[test]
fn locked_writer_delays_save_without_relaunch() {
    let tmp = fixture();
    let p = tmp.path();
    fs::write(p.join("block"), "").unwrap();
    let mut runner = Runner(schedule(p).arg("run").spawn().unwrap());
    wait_for(p, "running");
    assert!(!schedule(p).arg("run").output().unwrap().status.success());
    let path = database(p);
    assert!(
        Command::new("python3")
            .current_dir(p)
            .args([
                "-c",
                r#"
import sqlite3, os, sys, time
db=sqlite3.connect(sys.argv[1])
db.execute("BEGIN IMMEDIATE")
os.unlink("block")
time.sleep(1.2)
db.commit()
"#
            ])
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
    assert!(runner.0.try_wait().unwrap().is_none());
    let failed = wait_for(p, "failed");
    assert!(!failed.to_string().contains("SECRET123"));
    assert_eq!(fs::read_to_string(p.join("starts")).unwrap(), "start\n");
}

#[test]
fn list_recovers_interrupted_schedule_write() {
    let tmp = fixture();
    let p = tmp.path();
    let id = sql(p, "SELECT id FROM jobs");
    let db = database(p);
    // Spill uncommitted pages to disk and exit before SQLite can roll back.
    let script = r#"
import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("PRAGMA journal_mode=DELETE")
db.execute("PRAGMA cache_size=2")
db.execute("PRAGMA cache_spill=2")
db.execute("PRAGMA synchronous=FULL")
db.execute("BEGIN IMMEDIATE")
db.execute("DELETE FROM jobs")
db.execute("CREATE TABLE spill(data BLOB)")
db.executemany("INSERT INTO spill VALUES(zeroblob(8000))", [()] * 150)
os._exit(0)
"#;
    assert!(
        Command::new("python3")
            .args(["-c", script])
            .arg(&db)
            .status()
            .unwrap()
            .success()
    );
    let journal = db.with_extension("sqlite-journal");
    assert!(
        fs::read(&journal)
            .unwrap()
            .starts_with(&[0xd9, 0xd5, 0x05, 0xf9])
    );
    let out = schedule(p).arg("list").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["id"], id);
    assert!(!journal.exists());
    let out = schedule(p).args(["result", &id]).output().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"],
        "old"
    );
}

#[test]
fn notify_status_distinguishes_default_without_creating_state() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let notify = |op| {
        let out = parley(p).args(["notify", op]).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let default = notify("status");
    assert!(
        default.contains("nie ustawiono")
            && default.contains("pilne")
            && default.contains("koniec pracy"),
        "{default}"
    );
    assert!(!p.join(".local").exists());
    for state in ["on", "off"] {
        notify(state);
        assert!(notify("status").trim().ends_with(state));
    }
}

#[test]
fn missing_cli_is_distinct_from_launch_failure() {
    let tmp = fixture();
    let p = tmp.path();
    fs::remove_file(p.join("codex")).unwrap();
    let _runner = Runner(schedule(p).env("PATH", p).arg("run").spawn().unwrap());
    let result = wait_for(p, "failed");
    assert_eq!(result["reason"], "missing_cli", "{result}");
}

impl Runner {
    fn wait_bounded(&mut self) -> ExitStatus {
        let deadline = std::time::Instant::now() + Duration::from_secs(12);
        while std::time::Instant::now() < deadline {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("runner did not exit within twelve seconds");
    }
}

// Hold the writer across SIGTERM after the CLI has produced a new answer.
fn stop_during_save(p: &Path) -> (Runner, Runner) {
    fs::write(p.join("hold_exit"), "").unwrap();
    fs::write(p.join("block"), "").unwrap();
    fs::write(
        p.join("answer"),
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"new"}}
"#,
    )
    .unwrap();
    let runner = Runner(
        schedule(p)
            .arg("run")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    wait_for(p, "running");
    let writer = Runner(
        Command::new("python3")
            .current_dir(p)
            .args([
                "-c",
                r#"
import sqlite3, os, sys
db = sqlite3.connect(sys.argv[1])
db.execute("BEGIN IMMEDIATE")
os.unlink("block")
sys.stdin.read()
db.commit()
"#,
            ])
            .arg(database(p))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    for _ in 0..150 {
        if p.join("ready").exists() {
            assert_eq!(
                unsafe { libc::kill(runner.0.id() as i32, libc::SIGTERM) },
                0
            );
            // The final event is already written. Model delayed process exit
            // under load without relying on the speed of the fixture CLI.
            std::thread::sleep(Duration::from_millis(200));
            fs::remove_file(p.join("hold_exit")).unwrap();
            return (runner, writer);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("worker did not finish")
}

#[test]
fn shutdown_retries_save_after_temporary_lock() {
    let tmp = fixture();
    let p = tmp.path();
    let (mut runner, mut writer) = stop_during_save(p);
    std::thread::sleep(Duration::from_millis(2600));
    assert!(writer.0.wait().unwrap().success());
    assert!(runner.wait_bounded().success());
    let result: Value = serde_json::from_str(&sql(p, "SELECT result FROM jobs")).unwrap();
    assert_eq!(result["result"], "new", "{result}");
    assert_eq!(fs::read_to_string(p.join("starts")).unwrap(), "start\n");
}

#[test]
fn shutdown_reports_unsaved_result_and_restart_recovers_running() {
    let tmp = fixture();
    let p = tmp.path();
    let (mut runner, mut writer) = stop_during_save(p);
    assert!(!runner.wait_bounded().success());
    let mut err = String::new();
    runner
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(
        err.contains("wynik") && err.contains(&sql(p, "SELECT id FROM jobs")),
        "{err}"
    );
    assert!(writer.0.wait().unwrap().success());
    let _restarted = Runner(schedule(p).arg("run").spawn().unwrap());
    assert_eq!(wait_for(p, "interrupted")["previous"]["result"], "old");
    assert_eq!(fs::read_to_string(p.join("starts")).unwrap(), "start\n");
}

#[test]
fn non_executable_cli_is_not_missing() {
    let tmp = fixture();
    let p = tmp.path();
    fs::set_permissions(p.join("codex"), fs::Permissions::from_mode(0o600)).unwrap();
    let _runner = Runner(schedule(p).env("PATH", p).arg("run").spawn().unwrap());
    let result = wait_for(p, "failed");
    assert_eq!(result["reason"], "denied", "{result}");
}

#[test]
fn reads_distinguish_live_and_abandoned_attempts_before_restart() {
    let tmp = fixture();
    let p = tmp.path();
    let id = sql(p, "SELECT id FROM jobs");
    sql(
        p,
        "UPDATE jobs SET result=json_set(result,'$.status','running')",
    );
    let lock = fs::File::create(database(p).with_file_name("runner.lock")).unwrap();
    lock.try_lock().unwrap();
    let check = |status| {
        for args in [&["list"][..], &["result", &id]] {
            let out = schedule(p).args(args).output().unwrap();
            assert!(out.status.success());
            let row: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(row["status"], status, "{args:?}");
        }
    };
    check("running");
    drop(lock);
    check("interrupted");
    assert_eq!(
        sql(p, "SELECT json_extract(result,'$.status') FROM jobs"),
        "running"
    );
}

#[test]
fn notify_off_stays_off_with_relocated_local_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    fs::create_dir(p.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(p.join("elsewhere"), p.join(".local")).unwrap();
    for op in ["off", "status"] {
        let out = parley(p).args(["notify", op]).output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).trim().ends_with("off"));
    }
}

#[test]
fn orphaned_cli_holds_runner_lock_until_exit() {
    let tmp = fixture();
    let p = tmp.path();
    fs::write(p.join("hold_exit"), "").unwrap();
    fs::write(
        p.join("answer"),
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"old worker"}}
"#,
    )
    .unwrap();
    let mut first = Runner(schedule(p).arg("run").spawn().unwrap());
    wait_for(p, "running");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !p.join("ready").exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(25));
    }
    let pid = fs::read_to_string(p.join("worker_pid")).unwrap();
    first.0.kill().unwrap();
    assert!(!first.0.wait().unwrap().success());
    let lock = fs::File::open(database(p).with_file_name("runner.lock")).unwrap();
    let held = lock.try_lock_shared().is_err();
    drop(lock);
    sql(p, "UPDATE jobs SET due=0");
    let mut second = Runner(
        schedule(p)
            .arg("run")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    std::thread::sleep(Duration::from_millis(350));
    let before = fs::read_to_string(p.join("starts")).unwrap();
    fs::remove_file(p.join("hold_exit")).unwrap();
    assert!(held, "the CLI lost runner.lock on SIGKILL");
    assert_eq!(before, "start\n");
    assert!(second.0.try_wait().unwrap().is_none());
    wait_for(p, "done");
    unsafe {
        libc::kill(second.0.id() as i32, libc::SIGTERM);
    }
    assert!(second.wait_bounded().success());
    let mut warning = String::new();
    second
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut warning)
        .unwrap();
    assert!(
        warning.contains(&format!("PID CLI {}", pid.trim())),
        "{warning}"
    );
    assert_eq!(
        fs::read_to_string(p.join("starts")).unwrap(),
        "start\nstart\n"
    );
}
