//! Real processes, private HOME, no provider binaries in PATH.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Fixture(tempfile::TempDir, PathBuf);
impl Fixture {
    fn new() -> Self {
        fs::create_dir_all("target").unwrap();
        let tmp = tempfile::tempdir_in("target").unwrap();
        let d = tmp.path().canonicalize().unwrap();
        let f = Self(tmp, d);
        fs::create_dir_all(f.state()).unwrap();
        fs::set_permissions(f.state(), fs::Permissions::from_mode(0o700)).unwrap();
        f.policy();
        f.script("curl", "exit 1");
        f
    }
    fn dir(&self) -> &Path {
        assert!(self.0.path().exists());
        &self.1
    }
    fn state(&self) -> PathBuf {
        self.dir().join(".local/state/parley/service")
    }
    fn policy(&self) {
        let p = self.state().join("policy.json");
        let spec = json!({"demo":{"path":self.dir(),"observe":true,"tasks":{"audit":{"mcp":"submit","agents":[{"name":"a","backend":"codex","task":"SECRET_PROMPT"}]}}}});
        fs::write(&p, spec.to_string()).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fn script(&self, name: &str, s: &str) {
        let p = self.dir().join(name);
        fs::write(&p, format!("#!/bin/sh\nset -eu\n{s}\n")).unwrap();
        fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_parley"));
        c.current_dir(self.dir())
            .env_clear()
            .env("HOME", self.dir())
            .env("PATH", self.dir())
            .env("PARLEY_LOG", "0")
            .env("EXE", env!("CARGO_BIN_EXE_parley"));
        c
    }
    fn service(&self, args: &[&str]) -> Command {
        let mut c = self.cmd();
        c.arg("service").args(args);
        c
    }
    fn run(&self, args: &[&str]) -> Value {
        let r = self.service(args).output().unwrap();
        assert!(r.status.success(), "{args:?} {:?}", r);
        let s = String::from_utf8(r.stdout).unwrap();
        assert!(!s.contains("SECRET"));
        serde_json::from_str(&s).unwrap()
    }
    fn deny(&self, args: &[&str]) {
        assert!(!self.service(args).output().unwrap().status.success())
    }
    fn daemon(&self) -> Process {
        let mut p = Process(
            self.service(&["run", "--idle-seconds", "2"])
                .spawn()
                .unwrap(),
        );
        until(|| {
            assert!(p.0.try_wait().unwrap().is_none(), "service exited");
            self.service(&["status"]).output().unwrap().status.success()
        });
        p
    }
    fn events(&self, id: &str, cursor: u64) -> Value {
        self.run(&[
            "wait",
            "--json",
            "--id",
            id,
            "--cursor",
            &cursor.to_string(),
            "--timeout",
            "0",
        ])
    }
    fn mcp(&self, write: bool, tool: &str, args: Value) -> Value {
        let mut c = self.service(&["mcp"]);
        if write {
            c.arg("--submit");
        }
        let mut p = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(p.stdin.take().unwrap(),"{}",json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{"name":tool,"arguments":args}})).unwrap();
        let out = p.wait_with_output().unwrap();
        let s = String::from_utf8(out.stdout).unwrap();
        assert!(!s.contains("SECRET") && !s.contains(self.dir().to_str().unwrap()));
        serde_json::from_str::<Value>(&s).unwrap()["result"].clone()
    }
}
fn until(mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(40));
    }
}
#[test]
fn resumed_coordinator_finishes_while_open_and_replays() {
    let f = Fixture::new();
    let daemon = f.daemon();
    let teams = f.state().parent().unwrap().join("teams");
    fs::create_dir(&teams).unwrap();
    fs::set_permissions(&teams, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(teams.join("native.json"),json!({"version":1,"id":"native","parley_id":"short","coordinator":"codex","cwd":f.dir(),"jobs":[]}).to_string()).unwrap();
    f.script(
        "codex",
        r#"case "$*" in *"exec --json"*)
 test -z "${PARLEY_RUN:-}${PARLEY_LAUNCH:-}"
 if test -f hold; then
 n=0
 while ! test -f release; do /bin/sleep 0.05; n=$((n+1)); test "$n" -lt 200; done
 echo '{"type":"item.completed","item":{"type":"agent_message","text":"held reply"}}'
 else
 echo '{"type":"item.completed","item":{"type":"agent_message","text":"worker reply"}}'
 fi
 exit 0 ;;
 *"UserPromptSubmit"*"resume native"*) ;; *) exit 9;; esac
echo "$PARLEY_LAUNCH" > launched
while IFS= read -r line; do
 printf '%s\n' "$line" | "$EXE" team hook codex >/dev/null
 echo ack
done"#,
    );
    let mut host = Process(
        f.cmd()
            .args(["resume", "short", "--no-monitor"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = host.0.stdin.take().unwrap();
    let mut output = BufReader::new(host.0.stdout.take().unwrap());
    let mut hook = |event: &str, turn: &str, extra: Value| {
        let mut body = json!({"session_id":"native","turn_id":turn,"hook_event_name":event,"prompt":"SECRET_PROMPT"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        writeln!(input, "{body}").unwrap();
        let mut s = String::new();
        output.read_line(&mut s).unwrap();
        assert_eq!(s, "ack\n");
    };
    hook("UserPromptSubmit", "one", json!({}));
    hook("UserPromptSubmit", "one", json!({}));
    let start = f.events("short", 0);
    let id = start["events"][0]["id"].as_str().unwrap();
    let cursor = start["cursor"].as_u64().unwrap();
    assert_eq!(start["events"].as_array().unwrap().len(), 1);
    for bad in [
        json!({"agent_id":"x"}),
        json!({"session_id":"other"}),
        json!({"turn_id":"other"}),
    ] {
        hook("Stop", "one", bad);
    }
    let token = fs::read_to_string(f.dir().join("launched")).unwrap();
    let mut server = Process(
        f.cmd()
            .args(["team", "serve", "--session", "native", "--id", "short"])
            .env("PARLEY_LAUNCH", token.trim())
            .env("PARLEY_RUN", "short")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut replies = BufReader::new(server.0.stdout.take().unwrap());
    let mut call = |name: &str, args: Value| {
        let msg = json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(server.0.stdin.as_mut().unwrap(), "{msg}").unwrap();
        let mut line = String::new();
        replies.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{line}");
        line
    };
    call(
        "spawn",
        json!({"agents":[{"name":"worker","backend":"codex","task":"fake","persistent":false}]}),
    );
    assert!(call("wait", json!({"name":"worker"})).contains("worker reply"));
    assert_eq!(f.events(id, cursor)["events"], json!([]));
    drop(daemon);
    for _ in 0..2 {
        hook(
            "Stop",
            "one",
            json!({"last_assistant_message":"SECRET_RESULT"}),
        );
    }
    let offline = f
        .cmd()
        .args([
            "wait",
            "--json",
            "--id",
            id,
            "--cursor",
            &cursor.to_string(),
        ])
        .output()
        .unwrap();
    let offline: Value = serde_json::from_slice(&offline.stdout).unwrap();
    let _again = f.daemon();
    let end = f.events(id, cursor);
    assert_eq!(offline, end);
    assert_eq!(end["terminal"], true);
    assert_eq!(f.events("short", 0)["terminal"], false);
    assert_eq!(end["events"].as_array().unwrap().len(), 1);
    assert_eq!(end["events"][0]["status"], "coordinator_finished");
    assert_eq!(end, f.events(id, cursor));
    assert!(host.0.try_wait().unwrap().is_none());
    hook("UserPromptSubmit", "two", json!({}));
    hook("Stop", "one", json!({"last_assistant_message":"late"}));
    hook("Stop", "two", json!({"status":"rate_limit"}));
    assert_eq!(
        f.events("short", end["cursor"].as_u64().unwrap())["events"][1]["status"],
        "limit"
    );
    assert_eq!(f.events(id, cursor), end);
    assert_eq!(f.mcp(false, "status", json!({"id":id}))["isError"], true);
    for (reason, expected) in [("max_tokens", "limit"), ("aborted", "interrupted")] {
        hook("UserPromptSubmit", reason, json!({}));
        hook(
            "Stop",
            reason,
            json!({"status":"completed","stop_reason":reason,
            "last_assistant_message":"partial"}),
        );
        assert_eq!(f.events("short", 0)["status"], expected);
    }
    hook("UserPromptSubmit", "three", json!({}));
    hook("PermissionRequest", "three", json!({}));
    assert_eq!(f.run(&["status", "short"])["status"], "needs_decision");
    hook(
        "StopFailure",
        "three",
        json!({"error":{"code":"server_error"}}),
    );
    assert_eq!(f.run(&["status", "short"])["status"], "failed");
    hook("UserPromptSubmit", "four", json!({}));
    hook("Stop", "four", json!({}));
    until(|| f.run(&["status", "short"])["status"] == "idle");
    hook(
        "Stop",
        "four",
        json!({"last_assistant_message":"late answer"}),
    );
    assert_eq!(
        f.run(&["status", "short"])["status"],
        "coordinator_finished"
    );
    hook("UserPromptSubmit", "busy", json!({}));
    fs::write(f.dir().join("hold"), "").unwrap();
    call("send", json!({"name":"worker","message":"hold"}));
    hook(
        "Stop",
        "busy",
        json!({"last_assistant_message":"too early"}),
    );
    let blocked = f.events("short", 0);
    assert_eq!(blocked["status"], "awaiting_coordinator");
    let waited = f.run(&[
        "wait",
        "--json",
        "--id",
        "short",
        "--cursor",
        &blocked["cursor"].to_string(),
        "--timeout",
        "3",
    ]);
    assert_eq!(waited["events"], json!([]));
    fs::write(f.dir().join("release"), "").unwrap();
    assert!(call("wait", json!({"name":"worker"})).contains("held reply"));
    assert_eq!(
        f.run(&["status", "short"])["status"],
        "awaiting_coordinator"
    );
    hook("Stop", "busy", json!({"last_assistant_message":"finished"}));
    assert_eq!(
        f.run(&["status", "short"])["status"],
        "coordinator_finished"
    );
    assert!(server.0.try_wait().unwrap().is_none());
    drop(server.0.stdin.take());
    until(|| server.0.try_wait().unwrap().is_some());
}
#[test]
fn durable_queue_detach_reconnect_and_policy() {
    let f = Fixture::new();
    f.script(
        "codex",
        r#"test -z "${PARLEY_RUN:-}${PARLEY_LAUNCH:-}"
case "$*" in *"--sandbox read-only"*) ;; *) exit 1 ;; esac
echo start >> calls
n=0
while ! test -f release; do /bin/sleep 0.05; n=$((n+1)); test "$n" -lt 200; done
echo '{"type":"item.completed","item":{"type":"agent_message","text":"SECRET_RESULT"}}'"#,
    );
    let daemon = f.daemon();
    assert!(!f.dir().join("calls").exists());
    f.deny(&["run"]);
    let args = ["submit", "demo", "audit", "first"];
    let job = f.run(&args);
    let id = job["id"].as_str().unwrap();
    until(|| f.dir().join("calls").exists());
    assert_eq!(f.run(&args)["id"], id);
    let current = f.events(id, 0);
    let cursor = current["cursor"].as_u64().unwrap();
    let client = Process(
        f.service(&[
            "wait",
            "--id",
            id,
            "--cursor",
            &cursor.to_string(),
            "--json",
        ])
        .spawn()
        .unwrap(),
    );
    until(|| {
        let out = f.cmd().args(["monitor", "--once", id]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        out.status.success() && text.contains(id) && text.contains("usługa")
    });
    drop(client);
    let cancel = f.run(&["submit", "demo", "audit", "third"]);
    let cancel_id = cancel["id"].as_str().unwrap();
    assert_eq!(f.mcp(true, "cancel", cancel.clone())["isError"], true);
    f.run(&["cancel", cancel_id]);
    assert_eq!(f.events(cancel_id, 0)["status"], "cancelled");
    let submit = json!({"project":"demo","task":"audit","key":"second"});
    assert_eq!(f.mcp(false, "submit", submit.clone())["isError"], true);
    assert_eq!(
        f.mcp(
            true,
            "submit",
            json!({"project":"demo","task":"audit","key":"second","command":"sh"})
        )["isError"],
        true
    );
    assert_eq!(f.mcp(true, "submit", submit)["isError"], false);
    assert_eq!(f.mcp(false, "status", json!({"id":id}))["isError"], false);
    drop(daemon);
    let _again = f.daemon();
    assert_eq!(
        fs::read_to_string(f.dir().join("calls")).unwrap(),
        "start\n"
    );
    fs::write(f.dir().join("release"), "").unwrap();
    until(|| {
        f.events(id, cursor)["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["status"] == "done")
    });
    let id2 = f.run(&["submit", "demo", "audit", "second"]);
    until(|| f.run(&["status", id2["id"].as_str().unwrap()])["status"] == "done");
    assert_eq!(
        fs::read_to_string(f.dir().join("calls")).unwrap(),
        "start\nstart\n"
    );
    assert!(
        String::from_utf8(f.service(&["result", id]).output().unwrap().stdout)
            .unwrap()
            .contains("SECRET_RESULT")
    );
    fs::write(f.state().join("policy.json"), "{}").unwrap();
    assert_eq!(f.mcp(false, "events", json!({"id":id}))["isError"], true);
    f.deny(&["submit", "demo", "audit", "new"]);
}
#[test]
fn ipc_fails_closed() {
    let f = Fixture::new();
    let path = f.state().join("s");
    symlink("missing", &path).unwrap();
    f.deny(&["run"]);
    assert!(path.is_symlink());
    fs::remove_file(&path).unwrap();
    let _daemon = f.daemon();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    for bytes in [
        b"oops\n".to_vec(),
        vec![65; 100_000],
        b"{\"op\":\"exec\"}\n".to_vec(),
    ] {
        let mut c = UnixStream::connect(
            path.strip_prefix(std::env::current_dir().unwrap().canonicalize().unwrap())
                .unwrap(),
        )
        .unwrap();
        let _ = c.write_all(&bytes);
    }
    f.deny(&["submit", "../bad", "audit", "key"]);
    f.deny(&["submit", "demo", "other", "key"]);
    fs::set_permissions(
        f.state().join("policy.json"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    f.deny(&["submit", "demo", "audit", "key"]);
    f.run(&["status"]);
}

#[test]
fn dry_run_platforms_never_install() {
    let f = Fixture::new();
    for os in ["macos", "linux"] {
        let output = f.service(&["install", "--dry-run", os]).output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(env!("CARGO_BIN_EXE_parley")));
        assert!(!text.contains("SECRET"));
        if os == "macos" {
            assert!(text.contains("AbandonProcessGroup") && text.contains("<integer>63</integer>"));
            #[cfg(target_os = "macos")]
            {
                let p = f.dir().join("unit.plist");
                fs::write(&p, &text).unwrap();
                assert!(
                    Command::new("/usr/bin/plutil")
                        .arg("-lint")
                        .arg(p)
                        .status()
                        .unwrap()
                        .success()
                );
            }
        } else {
            for line in [
                "[Unit]",
                "[Service]",
                "UMask=0077",
                "Restart=on-failure",
                "KillMode=process",
                "WantedBy=default.target",
            ] {
                assert!(text.lines().any(|s| s == line));
            }
            assert!(text.contains(" service run"));
            #[cfg(target_os = "linux")]
            if Path::new("/usr/bin/systemd-analyze").is_file() {
                let p = f.dir().join("parley.service");
                fs::write(&p, &text).unwrap();
                assert!(
                    Command::new("/usr/bin/systemd-analyze")
                        .args(["--user", "verify"])
                        .arg(p)
                        .env("HOME", f.dir())
                        .status()
                        .unwrap()
                        .success()
                );
            }
        }
        for op in ["status", "uninstall"] {
            assert!(
                f.service(&[op, "--dry-run", os])
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        }
    }
    assert!(!f.dir().join("Library").exists() && !f.dir().join(".config").exists());
}

#[test]
fn abandoned_claim_is_never_replayed() {
    let f = Fixture::new();
    f.script("codex", "echo attempt >> calls; exit 1");
    let daemon = f.daemon();
    let args = ["submit", "demo", "audit", "once"];
    let job = f.run(&args);
    let id = job["id"].as_str().unwrap();
    until(|| f.run(&["status", id])["status"] == "failed");
    drop(daemon);
    // Simulate an interrupted runner after the durable claim but before its final transaction.
    assert!(
        Command::new("sqlite3")
            .arg(f.state().join("state.sqlite"))
            .arg("UPDATE jobs SET status='running',result=NULL")
            .status()
            .unwrap()
            .success()
    );
    let _again = f.daemon();
    assert_eq!(f.run(&args), job);
    assert_eq!(f.run(&["status", id])["status"], "uncertain");
    assert_eq!(
        fs::read_to_string(f.dir().join("calls")).unwrap(),
        "attempt\n"
    );
    f.deny(&["wait", "--id", id, "--cursor", "99999", "--json"]);
}
#[test]
fn unkeyed_prompts_do_not_swallow_next_task_and_private_is_unobserved() {
    let f = Fixture::new();
    let _daemon = f.daemon();
    f.script("claude",r#"
 if test "${PARLEY_PRIVATE:-}" = 1; then test -z "${PARLEY_LAUNCH:-}"; exit; fi
 case "$*" in *"$PARLEY_LAUNCH"*) ;; *) exit 8;; esac
 echo '{"hook_event_name":"UserPromptSubmit","session_id":"cli","prompt":"one"}' | "$EXE" team hook claude >/dev/null
 echo '{"hook_event_name":"UserPromptSubmit","session_id":"cli","prompt":"two"}' | "$EXE" team hook claude >/dev/null
 echo '{"hook_event_name":"StopFailure","session_id":"cli","error":"rate_limit"}' | "$EXE" team hook claude >/dev/null
 "#);
    assert!(
        f.cmd()
            .args(["claude", "--private"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(f.run(&["history"]), json!([]));
    assert!(f.cmd().arg("claude").status().unwrap().success());
    let rows = f.run(&["history"]);
    assert_eq!(rows.as_array().unwrap().len(), 2);
    for status in ["superseded", "limit"] {
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .any(|e| e["status"] == status)
        );
    }
}
#[test]
fn long_home_and_mcp_allowlist() {
    let mut f = Fixture::new();
    f.1 = f.dir().join("x".repeat(110));
    fs::create_dir_all(f.dir()).unwrap();
    let _daemon = f.daemon();
    f.policy();
    let p = f.state().join("policy.json");
    for access in ["read", "none"] {
        f.policy();
        let data = fs::read_to_string(&p).unwrap().replace("submit", access);
        fs::write(&p, data).unwrap();
        let id = f.run(&["submit", "demo", "audit", access])["id"].clone();
        assert_eq!(
            f.mcp(false, "events", json!({"id":id}))["isError"],
            access == "none"
        );
        assert_eq!(
            f.mcp(
                true,
                "submit",
                json!({"project":"demo","task":"audit","key":"new"})
            )["isError"],
            true
        );
        until(|| f.run(&["status", id.as_str().unwrap()])["status"] == "failed");
    }
}

#[test]
fn crash_of_runner_does_not_repeat_attempt_or_steal_the_slot() {
    let f = Fixture::new();
    let daemon = f.daemon();
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(f.state().join("runner.lock"))
        .unwrap();
    lock.lock().unwrap();
    let args = ["submit", "demo", "audit", "once"];
    let job = f.run(&args);
    let id = job["id"].as_str().unwrap();
    drop(daemon);
    drop(lock);
    assert!(
        Command::new("sqlite3")
            .arg(f.state().join("state.sqlite"))
            .arg("UPDATE jobs SET status='launching'")
            .status()
            .unwrap()
            .success()
    );
    f.script(
        "codex",
        r#"echo attempt >> calls
n=0
while ! test -f release; do /bin/sleep 0.05; n=$((n+1)); test "$n" -lt 200; done
exit 1"#,
    );
    let runner = Process(f.service(&["worker", id]).spawn().unwrap());
    until(|| f.dir().join("calls").exists());
    drop(runner);
    let _daemon = f.daemon();
    assert_eq!(f.run(&args), job);
    assert_eq!(f.run(&["status", id])["status"], "running");
    fs::write(f.dir().join("release"), "").unwrap();
    until(|| f.run(&["status", id])["status"] == "uncertain");
    assert_eq!(
        fs::read_to_string(f.dir().join("calls")).unwrap(),
        "attempt\n"
    );
    f.deny(&["worker", id]);
    // Let the monitor remove the snapshot of this crashed test process.
    assert!(
        f.cmd()
            .args(["monitor", "--once", id])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn explicit_limit_question_and_graceful_stop() {
    let f = Fixture::new();
    let mut daemon = f.daemon();
    f.script(
        "codex",
        r#"echo '{"type":"turn.failed","error":{"code":"rate_limit_error","message":"SECRET"}}'"#,
    );
    let id = f.run(&["submit", "demo", "audit", "rate"]);
    until(|| f.events(id["id"].as_str().unwrap(), 0)["terminal"] == true);
    assert_eq!(f.events(id["id"].as_str().unwrap(), 0)["status"], "limit");
    f.script(
        "codex",
        r#"echo '{"type":"error","code":"rate_limit_error"}'
echo '{"type":"turn.failed","error":{"message":"SECRET"}}'
exit 1"#,
    );
    let id = f.run(&["submit", "demo", "audit", "split"]);
    until(|| f.events(id["id"].as_str().unwrap(), 0)["terminal"] == true);
    assert_eq!(f.events(id["id"].as_str().unwrap(), 0)["status"], "limit");
    f.script(
        "codex",
        r#"echo '{"type":"turn.failed","error":{"message":"SECRET"}}'
exit 1"#,
    );
    let id = f.run(&["submit", "demo", "audit", "plain"]);
    until(|| f.events(id["id"].as_str().unwrap(), 0)["terminal"] == true);
    assert_eq!(f.events(id["id"].as_str().unwrap(), 0)["status"], "failed");
    f.script("codex",r#"printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"{\"parley\":1,\"confirm\":\"SECRET?\"}"}}'"#);
    let id = f.run(&["submit", "demo", "audit", "question"]);
    until(|| f.events(id["id"].as_str().unwrap(), 0)["terminal"] == true);
    assert_eq!(
        f.events(id["id"].as_str().unwrap(), 0)["status"],
        "needs_decision"
    );
    assert_eq!(
        unsafe { libc::kill(daemon.0.id() as i32, libc::SIGTERM) },
        0
    );
    until(|| daemon.0.try_wait().unwrap().is_some());
    assert!(!f.state().join("s").exists());
}
