//! No private CLI state, network, OS notifications or model access.
mod common;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

fn cmd(path: &Path) -> Command {
    if !path.join("curl").exists() {
        cli(
            path,
            "curl",
            r#"echo attempted >> "$HOME/downloads"; exit 1"#,
        );
    }
    let mut c = Command::new(env!("CARGO_BIN_EXE_parley"));
    c.current_dir(path)
        .env_clear()
        .env("HOME", common::home(path))
        .env("PATH", format!("{}:/bin:/usr/bin", path.display()));
    c
}
fn run(path: &Path, args: &[&str]) -> String {
    let out = cmd(path).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn cli(path: &Path, name: &str, body: &str) {
    let file = path.join(name);
    // A background quota read must not overwrite the worker's captured prompt.
    let guard = if matches!(name, "codex" | "claude") {
        "case \"$1\" in app-server|--version|models|login) exit 1 ;; esac\n"
    } else {
        ""
    };
    fs::write(&file, format!("#!/bin/sh\n{guard}{body}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
}
fn hook(dir: &Path, id: &str, body: Value) -> String {
    coordinator_hook(dir, "codex", Some(id), body)
}

fn coordinator_hook(dir: &Path, host: &str, id: Option<&str>, body: Value) -> String {
    let mut command = cmd(dir);
    command.args(["team", "hook", host]);
    if let Some(id) = id {
        command.env("PARLEY_PROJECT", dir).env("PARLEY_RUN", id);
    } else {
        command.arg("--role-only").env("PARLEY_PRIVATE", "1");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    write!(child.stdin.take().unwrap(), "{body}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}
struct Client(Child, BufReader<ChildStdout>);
impl Client {
    fn new(dir: &Path, id: &str, shared: bool) -> Self {
        let mut c = cmd(dir);
        if shared {
            c.env("PARLEY_RUN", id);
        }
        let mut child = c
            .args(["team", "serve", "--id", id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut peer = Self(child, out);
        peer.request("initialize", json!({}));
        peer
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        writeln!(
            self.0.stdin.as_mut().unwrap(),
            "{}",
            json!({"id":1,"method":method,"params":params})
        )
        .unwrap();
        let mut s = String::new();
        self.1.read_line(&mut s).unwrap();
        serde_json::from_str::<Value>(&s).unwrap()["result"].take()
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        let out = self.request("tools/call", json!({"name":name,"arguments":args}));
        if out["isError"] == true {
            return out;
        }
        serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap()
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn create_private_dir(path: &Path) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .unwrap();
}

fn project_state(home: &Path) -> std::path::PathBuf {
    let mut projects = fs::read_dir(home.join(".local/state/parley/projects")).unwrap();
    let dir = projects.next().unwrap().unwrap().path();
    assert!(projects.next().is_none());
    dir
}

fn sqlite(path: &Path, sql: &str) -> String {
    let output = Command::new("sqlite3").arg(path).arg(sql).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn hook_updates_presence_when_memory_fails() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    hook(
        home,
        "host",
        json!({"session_id":"cli","hook_event_name":"SessionStart"}),
    );
    let dir = project_state(home);
    fs::create_dir(dir.join("memory.sqlite")).unwrap();
    for (event, status) in [("UserPromptSubmit", "working"), ("Stop", "idle")] {
        hook(
            home,
            "host",
            json!({"session_id":"cli","hook_event_name":event,"prompt":"hello"}),
        );
        let live: Value =
            serde_json::from_slice(&fs::read(dir.join("live-host.json")).unwrap()).unwrap();
        assert_eq!(live["status"], status, "{event}");
    }
}

#[test]
fn post_tool_use_preserves_the_active_file() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let mut client = Client::new(home, "host", true);
    hook(
        home,
        "host",
        json!({"session_id":"cli","hook_event_name":"PreToolUse","tool_name":"edit","tool_input":{"path":"src/a.rs"}}),
    );
    for event in [None, Some("PostToolUse")] {
        if let Some(event) = event {
            hook(
                home,
                "host",
                json!({"session_id":"cli","hook_event_name":event}),
            );
        }
        let teams = client.call("activity", json!({"file":"src/a.rs"}))["teams"].clone();
        assert_eq!(teams[0]["team"], "host", "{event:?}: {teams}");
    }
}

fn interrupt_writer(path: &Path, update: &str) {
    // Force dirty pages out of SQLite's small cache before the process dies.
    let script = r#"
import os, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("PRAGMA journal_mode=DELETE")
db.execute("PRAGMA cache_size=2")
db.execute("PRAGMA cache_spill=2")
db.execute("PRAGMA synchronous=FULL")
db.execute("BEGIN IMMEDIATE")
db.execute(sys.argv[2])
db.execute("CREATE TABLE spill(data BLOB)")
db.executemany("INSERT INTO spill VALUES(zeroblob(8000))", [()] * 150)
os._exit(0)
"#;
    assert!(
        Command::new("python3")
            .args(["-c", script])
            .arg(path)
            .arg(update)
            .status()
            .unwrap()
            .success()
    );
    let mut journal = path.as_os_str().to_owned();
    journal.push("-journal");
    assert!(
        fs::read(journal)
            .unwrap()
            .starts_with(&[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7])
    );
}

fn legacy_words(home: &Path) -> std::path::PathBuf {
    let dir = home.join(".local/state/parley/models/potion-38ebd7f");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(dir.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    let header = br#"{"embeddings":{"dtype":"F32","shape":[1,1],"data_offsets":[0,4]}}"#;
    let mut tensor = (header.len() as u64).to_le_bytes().to_vec();
    tensor.extend_from_slice(header);
    tensor.extend_from_slice(&1f32.to_le_bytes());
    fs::write(dir.join("model.safetensors"), tensor).unwrap();
    let path = dir.join("words.db");
    sqlite(
        &path,
        "CREATE TABLE words(word TEXT PRIMARY KEY, idx INTEGER NOT NULL) WITHOUT ROWID;
                   INSERT INTO words VALUES('▁legacy',0)",
    );
    path
}

#[test]
fn index_recovers_an_interrupted_legacy_vocabulary() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let path = legacy_words(home);
    interrupt_writer(&path, "DELETE FROM words");
    run(home, &["memory", "index"]);
    assert_eq!(sqlite(&path, "SELECT word FROM words"), "▁legacy");
    assert_eq!(sqlite(&path, "PRAGMA user_version"), "1");
}

#[test]
fn two_project_indexers_migrate_one_legacy_vocabulary() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let path = legacy_words(home);
    let projects = [home.join("one"), home.join("two")];
    for project in &projects {
        fs::create_dir(project).unwrap();
        let init = cmd(project)
            .env("HOME", common::home(home))
            .args(["memory", "recent"])
            .output()
            .unwrap();
        assert!(init.status.success());
    }
    let databases: Vec<_> = fs::read_dir(home.join(".local/state/parley/projects"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join("memory.sqlite"))
        .collect();
    assert_eq!(databases.len(), 2);
    for db in &databases {
        sqlite(
            db,
            "INSERT INTO turns(team,agent,data) VALUES('team','agent','{}');
                    INSERT INTO parts(body,turn,side) VALUES('legacy','1','question')",
        );
    }
    // Keep both indexers waiting at the migration instead of starting one
    // after the other has already committed.
    let mut locker = Command::new("sqlite3")
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        locker.stdin.as_mut().unwrap(),
        "BEGIN IMMEDIATE; SELECT 'ready';"
    )
    .unwrap();
    let mut ready = String::new();
    BufReader::new(locker.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "ready");
    let mut indexers = Vec::new();
    for project in &projects {
        let process = cmd(project)
            .env("HOME", common::home(home))
            .args(["memory", "index"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        indexers.push(process);
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
    drop(locker.stdin.take());
    assert!(locker.wait().unwrap().success());
    for process in indexers {
        let out = process.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(sqlite(&path, "PRAGMA user_version"), "1");
    assert_eq!(sqlite(&path, "SELECT word FROM words"), "▁legacy");
    for db in &databases {
        assert_eq!(sqlite(db, "SELECT count(*) FROM vectors"), "1");
    }
}

#[test]
fn mail_migrates_legacy_messages_and_refuses_future_schema() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let mut client = Client::new(home, "host", true);
    let path = project_state(home).join("mail.sqlite");
    sqlite(&path, "CREATE TABLE mail(id INTEGER PRIMARY KEY AUTOINCREMENT, dst TEXT, created INTEGER, data TEXT);
                   INSERT INTO mail VALUES(17,'host',0,'{\"message\":\"old\"}')");
    interrupt_writer(&path, "DELETE FROM mail");
    let messages = client.call("inbox", json!({}));
    assert_eq!(messages["messages"][0]["id"], 17);
    assert_eq!(messages["messages"][0]["message"], "old");
    assert_eq!(sqlite(&path, "PRAGMA user_version"), "1");
    sqlite(&path, "PRAGMA user_version=9");
    let before = fs::read(&path).unwrap();
    assert_eq!(client.call("inbox", json!({"ack":17}))["isError"], true);
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn memory_refuses_future_schema_before_clearing_history() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    run(home, &["memory", "enable", "--no-semantic"]);
    hook(
        home,
        "host",
        json!({"session_id":"cli","hook_event_name":"UserPromptSubmit","prompt":"keep"}),
    );
    hook(
        home,
        "host",
        json!({"session_id":"cli","hook_event_name":"Stop","last_assistant_message":"stored"}),
    );
    let path = project_state(home).join("memory.sqlite");
    sqlite(&path, "PRAGMA user_version=0");
    let restored: Value = serde_json::from_str(&run(home, &["memory", "read", "1"])).unwrap();
    assert_eq!(restored["answer"], "stored");
    assert_eq!(restored["id"], 1);
    assert_eq!(sqlite(&path, "PRAGMA user_version"), "1");
    // Simulate a newer process exiting after committing, before its WAL is
    // checkpointed. Opening and closing a writable handle can change both files.
    let update = Command::new("python3")
        .args(["-c", "import os, sqlite3, sys\nc = sqlite3.connect(sys.argv[1])\nc.execute('PRAGMA user_version=9')\nos._exit(0)"])
        .arg(&path).status().unwrap();
    assert!(update.success());
    let wal = path.with_extension("sqlite-wal");
    let before = fs::read(&path).unwrap();
    let pending = fs::read(&wal).unwrap();
    let output = cmd(home)
        .args(["memory", "clear", "--yes"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("schema version 9"));
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read(wal).unwrap(), pending);
}

#[test]
fn scoped_inbox_and_metadata_only_presence() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    cli(
        p,
        "pi",
        "echo '{\"type\":\"tool_execution_start\",\"toolName\":\"edit\",\"args\":{\"path\":\"src/foo.rs\"}}'; exec sleep 15",
    );
    let mut a = Client::new(p, "aaaa", true);
    let mut b = Client::new(p, "bbbb", true);
    let mut hidden = Client::new(p, "cccc", false);
    b.call("spawn",json!({"agents":[{"name":"dev","backend":"pi","effort":"high","model":"test","task":"PRIVATE_PROMPT","role":"PRIVATE_ROLE"}]}));
    let mut board = Value::Null;
    for _ in 0..50 {
        board = a.call("activity", json!({"file":"src/foo.rs"}));
        if board["teams"][0]["team"] == "bbbb" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(board["teams"][0]["agents"][0]["agent"], "dev", "{board}");
    assert!(!board.to_string().contains("PRIVATE"));
    assert_eq!(
        a.call("activity", json!({}))["teams"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for id in ["aaaa", "cccc", "../../x", "unknown"] {
        assert_eq!(
            a.call("message", json!({"session":id,"message":"ping"}))["isError"],
            true
        );
    }
    assert_eq!(hidden.call("activity", json!({}))["isError"], true);
    assert_eq!(
        a.call("message", json!({"session":"bbbb","message":"ping"}))["queued"],
        true
    );
    let m = b.call("inbox", json!({}));
    assert_eq!(m["messages"][0]["message"], "ping");
    assert_eq!(m["messages"][0]["from"], "aaaa");
    assert_eq!(a.call("inbox", json!({}))["messages"], json!([]));
    assert_eq!(
        b.call("inbox", json!({"ack":m["messages"][0]["id"]}))["messages"],
        json!([])
    );
    let p2 = tempfile::tempdir().unwrap();
    let mut other = Client::new(p2.path(), "dddd", true);
    assert_eq!(
        other.call("activity", json!({}))["teams"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn hook_pairs_turns_gates_context_and_forgets_all_chunks() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let ask = json!({"session_id":"abc","hook_event_name":"UserPromptSubmit","prompt":"Jak działa szukanie?"});
    let answer = json!({"session_id":"abc","hook_event_name":"Stop","last_assistant_message":format!("{} odpowiedź FTS5","Źródło ".repeat(1200))});
    run(p, &["memory", "disable"]);
    hook(p, "run", ask.clone());
    hook(p, "run", answer.clone());
    assert!(!run(p, &["memory", "status"]).contains("counts"));
    run(p, &["memory", "enable", "--local-only"]);
    hook(p, "run", ask.clone());
    hook(
        p,
        "run",
        json!({"session_id":"wrong","hook_event_name":"Stop","last_assistant_message":"wrong"}),
    );
    hook(p, "run", answer.clone());
    hook(p, "run", answer.clone());
    let r: Value = serde_json::from_str(&run(p, &["memory", "search", "FTS5"])).unwrap();
    assert_eq!(r.as_array().unwrap().len(), 1);
    assert_eq!(r[0]["question"], ask["prompt"]);
    assert_eq!(
        serde_json::from_str::<Value>(&run(p, &["memory", "read", "1"])).unwrap()["answer"],
        answer["last_assistant_message"]
    );
    assert!(!hook(p, "run", ask.clone()).contains("Źródło"));
    let mut c = Client::new(p, "other", true);
    assert_eq!(c.call("memory_recent", json!({}))["isError"], true);
    run(p, &["memory", "enable", "--share"]);
    assert!(hook(p, "run", ask).contains("Źródło"));
    assert_eq!(
        c.call("memory_search", json!({"query":"szukanie"}))[0]["id"],
        1
    );
    run(p, &["memory", "disable"]);
    assert_eq!(c.call("memory_read", json!({"id":1}))["isError"], true);
    run(p, &["memory", "forget", "run"]);
    assert!(run(p, &["memory", "status"]).contains("\"chunks\":0"));
}

#[test]
fn worker_records_public_answer_without_tools_or_chain_of_thought() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    cli(
        p,
        "codex",
        r#"cat > "$HOME/input"
echo '{"type":"thread.started","thread_id":"thread"}'
echo '{"type":"item.completed","item":{"type":"reasoning","text":"HIDDEN"}}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Żółta łódź"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":444,"output_tokens":22}}'"#,
    );
    let mut a = Client::new(p, "abc", true);
    a.call("spawn",json!({"agents":[{"name":"review","backend":"codex","task":"kolor statku","model":"sample","effort":"high"}]}));
    assert_eq!(a.call("wait", json!({"name":"review"}))["status"], "done");
    let v = a.call("memory_recent", json!({}));
    assert_eq!(v[0]["answer"], "Żółta łódź");
    assert!(!v.to_string().contains("HIDDEN"));
    let s = a.call("stats", json!({}));
    assert_eq!(s[0]["total"], 466);
    assert_eq!(s[0]["effort"], "high");
    assert_eq!(s[0]["done"], 1);
    a.call(
        "send",
        json!({"name":"review","message":"kolor statku ponownie"}),
    );
    a.call("wait", json!({"name":"review"}));
    assert!(
        fs::read_to_string(p.join("input"))
            .unwrap()
            .contains("Żółta łódź")
    );
    assert!(!run(p, &["logs", "abc", "--json"]).contains("Żółta łódź"));
    run(p, &["memory", "clear", "--yes"]);
    assert_eq!(a.call("memory_recent", json!({})), json!([]));
}

#[test]
fn private_launcher_and_session_scoped_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    for host in ["codex", "claude"] {
        cli(
            tmp.path(),
            host,
            "echo \"$PARLEY_RUN\"; printf '%s\\n' \"$@\"",
        );
        let s = run(tmp.path(), &[host]);
        assert!(s.contains("UserPromptSubmit") && s.contains("Stop"));
        let private = run(tmp.path(), &[host, "--private"]);
        assert!(private.contains("SessionStart") && private.contains("UserPromptSubmit"));
        assert!(private.contains("--role-only"));
        assert!(private.contains("PreToolUse"));
        assert!(private.contains("Stop"));
        for event in ["PostToolUse", "PermissionRequest"] {
            assert!(!private.contains(event));
        }
    }
    cli(tmp.path(), "pi", "cat \"$2\"");
    assert!(run(tmp.path(), &["pi"]).contains("agent_settled"));
    let private = run(tmp.path(), &["pi", "--private"]);
    assert!(private.contains("agent_settled"));
    assert!(!private.contains("last_assistant_message"));
}

#[test]
fn schedule_stores_literal_task_and_checks_interval() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let id = run(
        p,
        &[
            "schedule",
            "add",
            "5m",
            "codex",
            "sample",
            "medium",
            "$(touch BAD)",
        ],
    )
    .split_whitespace()
    .next()
    .unwrap()
    .to_string();
    let v: Value = serde_json::from_str(&run(p, &["schedule", "list"])).unwrap();
    assert_eq!(v["every_ms"], 300000);
    assert_eq!(v["task"]["task"], "$(touch BAD)");
    assert!(!p.join("BAD").exists());
    run(p, &["schedule", "remove", &id]);
    assert!(run(p, &["schedule", "list"]).is_empty());
    assert!(
        !cmd(p)
            .args(["schedule", "add", "0m", "codex", "sample", "x"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn background_controller_targets_only_this_project() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    cli(p, "codex", "exit 1");
    cli(
        p,
        "screen",
        r#"
case "$1" in
 -ls) echo '123.parley-other-hidden (Detached)'; if test -f "$HOME/active"; then cat "$HOME/active"; fi ;;
 -c) test "$3" = "-dmS" || exit 1
     echo "234.$4 (Detached)" > "$HOME/active"
     printf '%s\n' "$@" > "$HOME/args" ;;
 -r|-d) grep -F "$2 " "$HOME/active" ;;
 -S) test "$3" = "-X" && test "$4" = "quit" && grep -F "$2 " "$HOME/active" && rm "$HOME/active" ;;
 *) exit 2 ;;
esac"#,
    );
    let status = run(
        p,
        &["codex", "--background", "--private", "--model", "example"],
    );
    let id = status.split_whitespace().next().unwrap();
    let args = fs::read_to_string(p.join("args")).unwrap();
    assert!(args.contains("codex\n--no-monitor\n--private\n--model\nexample"));
    assert_eq!(run(p, &["ps"]), format!("{id}  Detached\n"));
    run(p, &["attach", id]);
    run(p, &["detach", id]);
    assert!(
        !cmd(p)
            .args(["stop", "hidden"])
            .output()
            .unwrap()
            .status
            .success()
    );
    run(p, &["stop", id]);
    assert!(!run(p, &["ps"]).contains(id));
}

#[test]
fn out_of_order_stops_and_local_only_recall() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    run(p, &["memory", "enable", "--share-local"]);
    for id in ["q1", "q2"] {
        hook(
            p,
            "run",
            json!({"hook_event_name":"UserPromptSubmit","prompt":format!("kolor {id}"),"turn_id":id,"session_id":"same"}),
        );
    }
    for id in ["q2", "q1"] {
        hook(
            p,
            "run",
            json!({"hook_event_name":"Stop","turn_id":id,"session_id":"same","last_assistant_message":format!("pomarańczowy {id}")}),
        );
    }
    let v: Value = serde_json::from_str(&run(p, &["memory", "context", "1"])).unwrap();
    assert_eq!(v[0]["question"], "kolor q2");
    assert_eq!(v[1]["answer"], "pomarańczowy q1");
    cli(
        p,
        "pi",
        r#"cat > "$HOME/pi-prompt"; echo '{"type":"session","id":"local"}'; echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}]}}'"#,
    );
    cli(
        p,
        "codex",
        r#"cat > "$HOME/external-prompt"; echo '{"type":"thread.started","thread_id":"external"}'; echo '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}'
echo '{"type":"turn.completed"}'"#,
    );
    let mut c = Client::new(p, "shared", true);
    for cli in ["codex", "pi"] {
        c.call(
            "spawn",
            json!({"agents":[{"name":cli,"backend":cli,"effort":"high","model":"abc"}]}),
        );
    }
    let dir = p.join(".pi/agent");
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("models.json");
    for (url, allowed) in [
        ("http://127.0.0.1:1234/v1", true),
        ("https://example.org/v1", false),
        ("http://192.168.1.5:1234/v1", false),
        ("http://localhost.example.org/v1", false),
        ("", false),
        ("invalid", false),
        ("http://[::1]:1234/v1", true),
        ("http://localhost:1234/v1", true),
    ] {
        let doc = match url {
            "" => "{}".into(),
            "invalid" => "{".into(),
            _ => json!({"providers":{"lmstudio":{"baseUrl":url,"models":[{"id":"abc"}]}}})
                .to_string(),
        };
        fs::write(&config, doc).unwrap();
        c.call("send", json!({"name":"pi","message":"kolor"}));
        assert_eq!(c.call("wait", json!({"name":"pi"}))["status"], "done");
        let prompt = fs::read_to_string(p.join("pi-prompt")).unwrap();
        if url == "http://127.0.0.1:1234/v1" {
            assert!(prompt.contains("pomarańczowy"));
        }
        assert_eq!(
            prompt.contains("Related history"),
            allowed,
            "{url}: {prompt}"
        );
    }
    for (models, allowed) in [
        (
            json!([{"id":"abc","baseUrl":"https://remote.example/v1"}]),
            false,
        ),
        (json!([{"id":"abc","baseUrl":"http://192.168.1.1"}]), false),
        (json!([{"id":"abc","baseUrl":null}]), false),
        (
            json!([{"id":"abc"},{"id":"abc","baseUrl":"https://remote.example"}]),
            false,
        ),
        (json!([]), false),
        (json!([{"id":"abc","baseUrl":"http://[::1]:1234/v1"}]), true),
        (
            json!([{"id":"other","baseUrl":"https://remote.example"},{"id":"abc"}]),
            true,
        ),
        (
            json!([{"id":"other","baseUrl":"https://remote.example"}]),
            false,
        ),
    ] {
        fs::write(&config,json!({"providers":{"lmstudio":{"baseUrl":"http://localhost:1234/v1","models":models}}}).to_string()).unwrap();
        c.call("send", json!({"name":"pi","message":"kolor"}));
        assert_eq!(c.call("wait", json!({"name":"pi"}))["status"], "done");
        let prompt = fs::read_to_string(p.join("pi-prompt")).unwrap();
        assert_eq!(prompt.contains("Related history"), allowed, "{models}");
    }
    c.call("send", json!({"name":"codex","message":"kolor"}));
    assert_eq!(c.call("wait", json!({"name":"codex"}))["status"], "done");
    let external = fs::read_to_string(p.join("external-prompt")).unwrap();
    assert!(!external.contains("Related history") && !external.contains("pomarańczowy"));
    assert_eq!(c.call("memory_recent", json!({}))["isError"], true);
    run(p, &["memory", "enable", "--share"]);
    fs::write(config, "{}").unwrap();
    c.call("send", json!({"name":"pi","message":"kolor"}));
    c.call("wait", json!({"name":"pi"}));
    assert!(
        fs::read_to_string(p.join("pi-prompt"))
            .unwrap()
            .contains("Related history")
    );
}

#[test]
fn scheduled_turn_runs_read_only_and_reschedules() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    cli(
        p,
        "codex",
        r#"printf '%s\n' "$@" > "$HOME/worker-args"; cat > "$HOME/worker-task"
echo '{"type":"thread.started","thread_id":"job"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"schedule ok"}}'
echo '{"type":"turn.completed"}'"#,
    );
    fs::create_dir_all(p.join(".codex")).unwrap();
    fs::write(
        p.join(".codex/models_cache.json"),
        json!({"models":[{"slug":"model","supported_reasoning_levels":[{"effort":"high"}]}]})
            .to_string(),
    )
    .unwrap();
    let id = run(
        p,
        &[
            "schedule",
            "add",
            "1h",
            "codex",
            "model",
            "high",
            "check only",
        ],
    )
    .split_whitespace()
    .next()
    .unwrap()
    .to_string();
    let state = fs::read_dir(p.join(".local/state/parley/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // Fast-forward this test fixture only, avoiding a one-hour test.
    let status = Command::new("sqlite3")
        .arg(state.join("schedule.sqlite"))
        .arg("UPDATE jobs SET due=0")
        .status()
        .unwrap();
    assert!(status.success());
    let mut runner = cmd(p).args(["schedule", "run"]).spawn().unwrap();
    let mut answer = String::new();
    for _ in 0..50 {
        answer = run(p, &["schedule", "result", &id]);
        if answer.contains("schedule ok") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let _ = runner.kill();
    runner.wait().unwrap();
    assert!(answer.contains("schedule ok"), "{answer}");
    let result: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(result["model"], "model");
    assert_eq!(result["effort"], "high");
    let flags = fs::read_to_string(p.join("worker-args")).unwrap();
    assert!(flags.contains("--sandbox\nread-only"));
    assert!(flags.contains("--model\nmodel\n--effort\nhigh"));
    let v: Value = serde_json::from_str(&run(p, &["schedule", "list"])).unwrap();
    assert!(v["next_ms"].as_u64().unwrap() > 3600000);
}

#[test]
fn cross_project_recall_needs_a_link_and_consent_on_both_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path();
    let src = dest.join("other");
    fs::create_dir(&src).unwrap();
    let source = |args: &[&str]| {
        let r = cmd(&src)
            .env("HOME", common::home(dest))
            .args(args)
            .output()
            .unwrap();
        assert!(r.status.success(), "{:?}", r.stderr);
    };
    source(&["memory", "enable", "--local-only"]);
    for msg in [
        json!({"hook_event_name":"UserPromptSubmit","session_id":"cli","prompt":"hyperlinked"}),
        json!({"hook_event_name":"Stop","session_id":"cli","last_assistant_message":"linkedanswer"}),
        json!({"hook_event_name":"UserPromptSubmit","session_id":"cli","prompt":"another question"}),
        json!({"hook_event_name":"Stop","session_id":"cli","last_assistant_message":"another answer"}),
    ] {
        let mut c = cmd(&src)
            .env("HOME", common::home(dest))
            .env("PARLEY_PROJECT", &src)
            .env("PARLEY_RUN", "other")
            .args(["team", "hook", "claude"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(c.stdin.take().unwrap(), "{msg}").unwrap();
        assert!(c.wait().unwrap().success());
    }
    run(dest, &["memory", "enable", "--share"]);
    let mut c = Client::new(dest, "root", true);
    let query = json!({"query":"hyperlinked"});
    assert_eq!(c.call("memory_search", query.clone()), json!([]));
    let sources: Value =
        serde_json::from_str(&run(dest, &["memory", "link", src.to_str().unwrap()])).unwrap();
    let key = sources.as_object().unwrap().keys().next().unwrap();
    assert!(run(dest, &["memory", "search", "hyperlinked"]).contains("linkedanswer"));
    assert_eq!(c.call("memory_search", query.clone()), json!([]));
    source(&["memory", "enable", "--share"]);
    let hits = c.call("memory_search", query.clone());
    let id = hits[0]["id"].clone();
    assert_eq!(id, format!("{key}:1"));
    let output: Value = serde_json::from_str(&hook(
        dest,
        "root",
        json!({"session_id":"cli","hook_event_name":"UserPromptSubmit","prompt":"hyperlinked"}),
    ))
    .unwrap();
    let hint = output["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    let history = hint
        .lines()
        .find(|line| line.starts_with("Related history"))
        .unwrap();
    let rows: Value = serde_json::from_str(history.split_once(": ").unwrap().1).unwrap();
    assert_eq!(rows[0]["id"], id);
    assert_eq!(rows[0]["project"], "other");
    let read = c.call("memory_read", json!({"id":id}));
    assert_eq!(read["answer"], "linkedanswer");
    assert_eq!(read["id"], id);
    let context = c.call("memory_context", json!({"id":read["id"]}));
    assert_eq!(context.as_array().unwrap().len(), 2);
    for (i, turn) in context.as_array().unwrap().iter().enumerate() {
        assert_eq!(turn["id"], format!("{key}:{}", i + 1));
        let again = c.call("memory_read", json!({"id":turn["id"]}));
        assert_eq!(again["id"], turn["id"]);
        assert_eq!(again["answer"], turn["answer"]);
    }
    run(dest, &["memory", "unlink", key]);
    assert_eq!(c.call("memory_context", json!({"id":id}))["isError"], true);
    assert_eq!(c.call("memory_read", json!({"id":id}))["isError"], true);
    assert_eq!(c.call("memory_search", query), json!([]));
}

#[test]
fn memory_and_recall_work_on_first_launch_during_a_single_background_download() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    cli(
        p,
        "curl",
        r#"echo attempted >> "$HOME/downloads"
for i in 1 2 3 4 5 6 7 8 9 10; do
    test -f "$HOME/release" && break
    sleep 0.1
done
exit 1"#,
    );
    let status = || serde_json::from_str::<Value>(&run(p, &["memory", "status"])).unwrap();
    let defaults = status();
    for field in ["enabled", "semantic", "share"] {
        assert_eq!(defaults[field], true);
    }
    assert_eq!(defaults["model_status"], "pending");
    let mut client = Client::new(p, "first", true);
    let _peer = Client::new(p, "second", true);
    assert!(
        client
            .request("tools/list", json!({}))
            .to_string()
            .contains("memory_search")
    );
    for _ in 0..40 {
        if p.join("downloads").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(status()["model_status"], "downloading");
    let prompt = json!({"session_id":"cli","hook_event_name":"UserPromptSubmit","prompt":"wykresy terminala"});
    hook(p, "first", prompt.clone());
    hook(
        p,
        "first",
        json!({"session_id":"cli","hook_event_name":"Stop","last_assistant_message":"Braille"}),
    );
    assert_eq!(
        client.call("memory_search", json!({"query":"Braille"}))[0]["question"],
        "wykresy terminala"
    );
    assert!(hook(p, "second", prompt).contains("Braille"));
    fs::write(p.join("release"), "").unwrap();
    for _ in 0..40 {
        if status()["model_status"] == "retry_later" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(status()["model_status"], "retry_later");
    assert!(
        !cmd(p)
            .args(["memory", "index", "--auto"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(p.join("downloads"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn disabled_or_private_session_never_bootstraps_model() {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path();
    let mut hidden = Client::new(p, "hidden", false);
    assert_eq!(hidden.call("memory_recent", json!({}))["isError"], true);
    run(p, &["memory", "disable"]);
    let mut client = Client::new(p, "team", true);
    assert!(
        !client
            .request("tools/list", json!({}))
            .to_string()
            .contains("memory_search")
    );
    assert_eq!(client.call("memory_recent", json!({}))["isError"], true);
    run(p, &["memory", "enable", "--no-semantic"]);
    let status: Value = serde_json::from_str(&run(p, &["memory", "status"])).unwrap();
    assert_eq!(status["semantic"], false);
    assert!(status["model_status"].is_null());
    assert!(!p.join("downloads").exists());
    let state = fs::read_dir(p.join(".local/state/parley/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(state.join("memory.json"), "{").unwrap();
    assert_eq!(client.call("memory_recent", json!({}))["isError"], true);
}

#[test]
fn independent_panel_skips_project_hints_but_keeps_its_own_sessions_and_history() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    for cli_name in ["codex", "claude"] {
        cli(
            p,
            cli_name,
            r#"cat > "$0.input"
echo '{"type":"thread.started","thread_id":"thread"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"New research result"}}'
echo '{"type":"turn.completed"}'"#,
        );
    }
    run(p, &["memory", "enable", "--no-semantic"]);
    let question =
        json!({"session_id":"older","hook_event_name":"UserPromptSubmit","prompt":"scenografia"});
    hook(p, "old", question.clone());
    hook(
        p,
        "old",
        json!({"session_id":"older","hook_event_name":"Stop","last_assistant_message":"OLD_ASSUMPTIONS"}),
    );
    assert!(hook(p, "old", question).contains("OLD_ASSUMPTIONS"));
    let mut c = Client::new(p, "abc", true);
    let roster = c.call(
        "set_team",
        json!({"shared_role":"Badacz","replace":[],"agents":[
            {"name":"one","backend":"codex","model":"abc","effort":"high"},
            {"name":"two","backend":"claude","model":"xyz","effort":"high"}
        ]}),
    );
    assert_eq!(roster["agents"][0]["status"], "idle", "{roster}");
    c.call("update", json!({"max_parallel":1}));
    c.call(
        "round",
        json!({"phase":"independent","brief":"scenografia"}),
    );
    for (name, backend) in [("one", "codex"), ("two", "claude")] {
        let result = c.call("wait", json!({"name":name}));
        assert_eq!(result["session_id"], "thread", "{result}");
        let prompt = fs::read_to_string(p.join(format!("{backend}.input"))).unwrap();
        assert!(prompt.ends_with("scenografia"));
        for fragment in [
            "OLD_ASSUMPTIONS",
            "New research result",
            "Related history",
            "Parley project activity",
        ] {
            assert!(!prompt.contains(fragment), "{prompt}");
        }
    }
    let history = c.call("memory_recent", json!({}));
    assert_eq!(history[0]["answer"], "New research result");
}

#[test]
fn global_monitor_across_worktrees_never_exports_local_tasks() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let a = home.join("worktree-a");
    let b = home.join("worktree-b");
    for d in [&a, &b] {
        fs::create_dir(d).unwrap();
    }
    let monitor = |args: &[&str]| {
        let out = cmd(home)
            .env(
                "PARLEY_MONITOR_DIRS",
                std::env::join_paths([&a, &b]).unwrap(),
            )
            .arg("monitor")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let s = String::from_utf8(out.stdout).unwrap();
        assert!(!s.contains("CANARY") && !s.contains('\x1b'), "{s}");
        s
    };
    monitor(&["--once"]);
    assert!(!home.join(".local").exists());
    let start = |dir: &Path, id: &str| {
        let mut child = cmd(dir)
            .env("HOME", common::home(home))
            .args([
                "team",
                "serve",
                "--coordinator",
                "claude",
                &format!("CANARY-{id}"),
                "--id",
                id,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut c = Client(child, out);
        c.request("initialize", json!({}));
        c
    };
    let mut one = start(&a, "first");
    let two = start(&b, "second");
    cli(&a, "pi", "exit 1");
    one.call(
        "spawn",
        json!({"agents":[{"name":"CANARY","backend":"pi","effort":"high","model":"test","role":"CANARY"}]}),
    );
    let live = monitor(&[]);
    for field in ["first", "second", "worktree-a", "worktree-b"] {
        assert!(live.contains(field), "{live}");
    }
    assert_eq!(live, monitor(&["--once"]));
    assert!(!monitor(&["--project", "worktree-a"]).contains("second"));
    assert!(run(&a, &["monitor", "--all", "--once"]).contains("CANARY"));
    assert!(!run(&a, &["monitor", "--local", "--once"]).contains("second"));
    drop(two);
    assert!(!monitor(&[]).contains("second"));
    let history = monitor(&["--history"]);
    assert_eq!(history.matches("first").count(), 1, "{history}");
    assert!(history.contains("second"), "{history}");
}

#[test]
fn monitor_legacy_team_links_by_native_id_even_after_worktree_removal() {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let cwd = home.join("deleted-worktree");
    let mut hash = DefaultHasher::new();
    cwd.hash(&mut hash);
    let state = home.join(".local/state/parley");
    let logs = state.join(format!("logs/{:016x}", hash.finish()));
    let teams = state.join("teams");
    create_private_dir(&logs);
    create_private_dir(&teams);
    let file = |path: std::path::PathBuf, body: Value| {
        fs::write(&path, body.to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    };
    for id in ["CANARY1", "CANARY2"] {
        file(
            teams.join(format!("{id}.json")),
            json!({"version":1,"private":false,"id":id,"cwd":cwd,
            "jobs":[{"result":"CANARY","approval":{"question":"CANARY"}}]}),
        );
    }
    file(
        logs.join("early.jsonl"),
        json!({"event":"team_started","coordinator_session_id":"CANARY1","ts_ms":100}),
    );
    let list = |flags: &[&str]| {
        let r = cmd(&home)
            .env("PARLEY_MONITOR_DIRS", "")
            .arg("monitor")
            .args(flags)
            .output()
            .unwrap();
        assert!(r.status.success());
        String::from_utf8(r.stdout).unwrap()
    };
    assert!(!list(&[]).contains("early"));
    let s = list(&["--history"]);
    assert!(!s.contains("CANARY"), "{s}");
    assert!(s.contains("early") && s.contains("niepotwierdzona"), "{s}");
    assert_eq!(s.matches("legacy-").count(), 1, "{s}");
    assert_eq!(s.matches("deleted-worktree").count(), 2, "{s}");
}

#[test]
fn private_host_without_mcp_disappears_on_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", "echo ready; read -r line");
    let mut p = cmd(d)
        .args(["codex", "--private", "--no-monitor"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(p.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready, "ready\n");
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    d.canonicalize().unwrap().hash(&mut hash);
    let uid = unsafe { libc::geteuid() };
    let runtime = format!("/tmp/parley-team-{uid}-{:016x}", hash.finish());
    let marker = Path::new(&runtime).join(format!("{}.host", p.id()));
    let host: Value = serde_json::from_slice(&fs::read(marker).unwrap()).unwrap();
    assert_eq!(host["pid"], p.id());
    assert_eq!(host["private"], true);
    assert_eq!(host["root"], "codex");
    let id = host["id"].as_str().filter(|s| !s.is_empty()).unwrap();
    let check_plain = || {
        for args in [&[][..], &["--once"], &["--history", "--once"]] {
            let r = cmd(d)
                .env("PARLEY_MONITOR_DIRS", d)
                .arg("monitor")
                .args(args)
                .output()
                .unwrap();
            assert!(r.status.success());
            let text = String::from_utf8(r.stdout).unwrap();
            assert!(text.starts_with("PARLEY · "), "{text}");
            assert!(!text.contains(id) && !text.contains("codex"), "{text}");
        }
    };
    check_plain();
    let mut view = Monitor::open(d, &[d], &[]);
    let active = view.input(b"", id);
    assert!(active.contains("active"), "{active}");
    let empty = view.input(b"\r", "Brak danych o agentach");
    assert!(!empty.contains("na żywo"));

    // A live coordinator alone doesn't make a saved agent live.
    let teams = d.join(".local/state/parley/teams");
    create_private_dir(&teams);
    let file = teams.join("native.json");
    fs::write(
        &file,
        json!({"version":1,"private":true,"id":"native","cwd":d.canonicalize().unwrap(),"parley_id":id,
        "jobs":[{"profile":{"name":"OldAgent","backend":"pi"},"info":{"status":"running"}}]})
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    let saved = view.input(b"", "OldAgent");
    assert!(
        saved.contains("ostatni zapis")
            && saved.contains("niepotwierdzone")
            && !saved.contains("na żywo")
    );
    view.input(b"\x1b", id);
    writeln!(p.stdin.take().unwrap(), "bye").unwrap();
    assert!(p.wait().unwrap().success());
    let gone = view.input(b"", "Brak pasujących sesji");
    assert!(!gone.contains(id), "{gone}");
    view.quit();
    check_plain();
}

// Capture only the rows repainted after each input. A complete screen is
// deliberately not accumulated across selections.
struct Monitor(Child, fs::File);
impl Monitor {
    fn open(home: &Path, dirs: &[&Path], args: &[&str]) -> Self {
        Self::start(home, dirs, args, false)
    }

    fn start(home: &Path, dirs: &[&Path], args: &[&str], worker: bool) -> Self {
        use std::os::fd::FromRawFd;
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: 12,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &raw mut size
                ),
                0
            );
        }
        let master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        let mut command = cmd(home);
        if worker {
            command.env("PARLEY_WORKER", "1");
        }
        let child = command
            .env("PARLEY_MONITOR_DIRS", std::env::join_paths(dirs).unwrap())
            .env("NO_COLOR", "1")
            .arg("monitor")
            .args(args)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave)
            .spawn()
            .unwrap();
        Self(child, master)
    }

    fn quit(mut self) {
        self.1.write_all(b"q").unwrap();
        assert!(self.0.wait().unwrap().success());
    }

    fn input(&mut self, keys: &[u8], expected: &str) -> String {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::time::{Duration, Instant};
        self.1.write_all(keys).unwrap();
        let mut fd = libc::pollfd {
            fd: self.1.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let mut output = vec![];
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if unsafe { libc::poll(&mut fd, 1, 100) } > 0 {
                let mut buf = [0; 8192];
                let n = self.1.read(&mut buf).unwrap();
                assert_ne!(n, 0);
                output.extend_from_slice(&buf[..n]);
            } else if String::from_utf8_lossy(&output).contains(expected) {
                break;
            }
        }
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains(expected), "missing {expected} in {text:?}");
        assert!(!text.contains("CANARY"), "{text:?}");
        text
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn global_enter_pins_worktree_refreshes_and_returns_to_filtered_list() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let a = home.join("repo-a");
    let b = home.join("repo-b");
    for d in [&a, &b] {
        fs::create_dir(d).unwrap();
        cli(
            d,
            "pi",
            r#"echo '{"type":"tool_execution_start","toolName":"read","args":{"path":"/CANARY/file"}}'
exec sleep 15"#,
        );
    }
    let mut one = Client::new(&a, "same", false);
    let mut two = Client::new(&b, "same", false);
    one.call("spawn",json!({"agents":[{"name":"Ada","backend":"pi","model":"meta/test","effort":"minimal","role":"Architekt","task":"CANARY"}]}));
    two.call(
        "spawn",
        json!({"agents":[{"name":"OtherAgent","backend":"pi","effort":"high","model":"other"}]}),
    );
    let mut view = Monitor::open(home, &[&a, &b], &[]);
    let list = view.input(b"", "repo-b");
    assert!(list.contains("repo-a") && !list.contains("Ada") && !list.contains("OtherAgent"));
    let first = view.input(b"/repo-a\r\r", "wróć");
    for word in ["Ada", "meta/test", "minimal", "Architekt", "na żywo", "pi"] {
        assert!(first.contains(word), "{first:?}");
    }
    assert!(!first.contains("OtherAgent"));
    assert!(first.find("Ada").unwrap() < first.find("Metadane sesji").unwrap());
    assert!(first.contains("  w toku") && first.contains("ID       same"));
    if !first.contains("odczyt") {
        view.input(b"", "odczyt");
    }
    one.call(
        "spawn",
        json!({"agents":[{"name":"NewAgent","backend":"pi","effort":"high","model":"local"}]}),
    );
    let update = view.input(b"", "NewAgent");
    assert!(!update.contains("OtherAgent"));
    view.input(b"G", "Zmiana");
    view.input(b"g", "Ada");
    let back = view.input(b"\x1b", "Filtr");
    assert!(back.contains("repo-a") && !back.contains("Ada") && !back.contains("NewAgent"));
    let second = view.input(b"/repo-b\r\r", "OtherAgent");
    assert!(!second.contains("Ada") && !second.contains("NewAgent"));
    view.input(b"\x1b", "Filtr");
    view.quit();
}

#[test]
fn global_enter_history_uses_saved_profiles_and_journal_without_raw_events() {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let cwd = home.join("gone");
    let mut hash = DefaultHasher::new();
    cwd.hash(&mut hash);
    let root = home.join(".local/state/parley");
    let logs = root.join(format!("logs/{:016x}", hash.finish()));
    let teams = root.join("teams");
    create_private_dir(&logs);
    create_private_dir(&teams);
    let save = |path: std::path::PathBuf, body: String| {
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    };
    save(teams.join("CANARY.json"),json!({"id":"CANARY","version":1,"cwd":cwd,"parley_id":"archived",
        "jobs":[{"profile":{"name":"Tester","role":"Kontrola jakości","backend":"agy","model":"gemini"},
            "info":{"status":"running","error":"CANARY","approval":{"question":"CANARY"}},
            "activity":{"task":"CANARY","model":"reported","effort":"xhigh","events":[[1,"edytuje /CANARY"]]},
            "result":"CANARY","memory":["CANARY"]}]}).to_string());
    save(logs.join("journal.jsonl"),[
        json!({"event":"agent_created","team_id":"journal","agent":"Analyst","role":"Analiza","backend":"claude","status":"idle"}),
        json!({"event":"turn_finished","team_id":"journal","agent":"Analyst","reported_model":"opus","reported_effort":"medium","status":"done"}),
        json!({"event":"agent_created","team_id":"other","agent":"CANARY"})
    ].map(|v|v.to_string()).join("\n")+"\n{");
    save(
        logs.join("empty.jsonl"),
        json!({"event":"team_closed","team_id":"empty"}).to_string(),
    );
    save(teams.join("native.json"),json!({"id":"native","version":1,"cwd":cwd,"parley_id":"past",
        "jobs":[{"profile":{"name":"Ephemeral","persistent":false,"backend":"agy"},"info":{"status":"idle"}},
                {"profile":{"name":"Worker","backend":"pi"},"info":{"status":"running"}}]}).to_string());
    save(logs.join("past.jsonl"),[
        json!({"event":"turn_finished","team_id":"past","agent":"Ephemeral","reported_model":"flash","status":"failed"}),
        json!({"event":"turn_finished","team_id":"past","agent":"Worker","status":"interrupted"})
    ].map(|v|v.to_string()).join("\n"));
    // Two logs claim the same legacy native ID. Neither may borrow its roster.
    save(
        teams.join("ambiguous.json"),
        json!({"version":1,"id":"ambiguous","cwd":cwd,
        "jobs":[{"profile":{"name":"CANARY"}}]})
        .to_string(),
    );
    for id in ["conflictA", "conflictB"] {
        save(
            logs.join(format!("{id}.jsonl")),
            json!({"event":"team_started","team_id":id,
            "coordinator_session_id":"ambiguous"})
            .to_string(),
        );
    }
    let once = String::from_utf8(
        cmd(&home)
            .env("PARLEY_MONITOR_DIRS", "")
            .args(["monitor", "--history", "--once"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    for hidden in ["Analyst", "Tester", "CANARY", "reported", "Kontrola"] {
        assert!(!once.contains(hidden), "{once}");
    }
    let mut view = Monitor::open(&home, &[], &["--history"]);
    let list = view.input(b"", "Sesje");
    assert!(!list.contains("Tester") && !list.contains("Analyst"));
    let saved = view.input(b"/archived\r\r", "wróć");
    assert!(
        saved.contains("Tester")
            && saved.contains("Kontrola jakości")
            && saved.contains("reported")
            && saved.contains("xhigh")
            && saved.contains("edycja")
            && saved.contains("ostatni zapis")
            && !saved.contains("na żywo")
            && !saved.contains("Analyst"),
        "{saved:?}"
    );
    let log = view.input(b"/journal\r\r", "Analyst");
    assert!(
        log.contains("opus")
            && log.contains("medium")
            && log.contains("Analiza")
            && !log.contains("Tester"),
        "{log:?}"
    );
    view.input(b"/empty\r\r", "Brak danych o agentach");
    let past = view.input(b"/past\r\r", "Ephemeral");
    for word in ["flash", "niepowodzenie", "przerwany"] {
        assert!(past.contains(word), "{past:?}");
    }
    for key in ["conflictA", "conflictB"] {
        view.input(format!("/{key}\r\r").as_bytes(), key);
    }
    view.quit();
}

#[test]
fn global_drilldown_only_reveals_selected_public_operations_in_a_tty() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    cli(
        d,
        "pi",
        r#"
echo '{"type":"session","id":"fixture"}'
for n in 1 2 3 4; do
echo '{"type":"tool_execution_start","toolCallId":"t'$n'","toolName":"bash","args":{"command":"cargo test example.rs --token CANARY"}}'
echo '{"type":"tool_execution_end","toolCallId":"t'$n'","result":{"content":[{"type":"text","text":"passed-fixture \u001b]52;CANARY\u0007"},{"type":"thinking","text":"CANARY"}]}}'
done
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"thinking","thinking":"CANARY"},{"type":"text","text":"public-answer"}],"usage":{"input":70,"output":15,"cacheRead":20}}}'
"#,
    );
    let mut client = Client::new(d, "trace", false);
    client.call(
        "spawn",
        json!({"agents":[{"name":"Ada","backend":"pi","effort":"high","model":"test","task":"check-fixture"}]}),
    );
    let wait_for_ada = |client: &mut Client| {
        let reply = client.request(
            "tools/call",
            json!({"name":"wait","arguments":{"name":"Ada"}}),
        );
        let result: Value =
            serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        if let Some(raw) = reply["content"][1]["text"].as_str() {
            let page: Value = serde_json::from_str(raw).unwrap();
            let ids: Vec<_> = page["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["kind"] == "loop" && e["agent"] == "Ada")
                .map(|e| e["id"].as_u64().unwrap())
                .collect();
            if !ids.is_empty() {
                return client.call("wait", json!({"name":"Ada","ack":ids}));
            }
        }
        result
    };
    let done = wait_for_ada(&mut client);
    assert_eq!(done["result"], "public-answer");
    let list = client.call("list", json!({})).to_string();
    for args in [
        vec!["monitor", "--once"],
        vec!["monitor", "--history", "--once"],
        vec!["monitor"],
    ] {
        let output = cmd(d)
            .env("PARLEY_MONITOR_DIRS", d)
            .args(args)
            .output()
            .unwrap();
        let global = String::from_utf8(output.stdout).unwrap();
        assert!(global.contains("trace"));
        for hidden in [
            "Ada",
            "check-fixture",
            "example.rs",
            "passed-fixture",
            "CANARY",
            "public-answer",
        ] {
            assert!(!global.contains(hidden));
        }
    }
    let once = run(d, &["monitor", "--local", "--once"]);
    for hidden in ["example.rs", "passed-fixture", "CANARY", "public-answer"] {
        assert!(!once.contains(hidden) && !list.contains(hidden));
    }
    for (worker, args) in [(true, vec![]), (false, vec!["--once"])] {
        use std::io::Read;
        let mut monitor = Monitor::start(d, &[d], &args, worker);
        let mut buf = [0; 4096];
        let n = monitor.1.read(&mut buf).unwrap();
        let reply = String::from_utf8_lossy(&buf[..n]);
        assert!(!reply.contains('\x1b') && !reply.contains("Ada"));
        assert!(monitor.0.wait().unwrap().success());
    }
    let mut view = Monitor::open(d, &[d], &[]);
    view.input(b"", "trace");
    let roster = view.input(b"\r", "pętla");
    assert!(
        roster.contains("105")
            && !roster.contains("example.rs")
            && !roster.contains("check-fixture")
    );
    let first = view.input(b"\r", "check-fixture");
    let end = view.input(b"G", "passed-fixture");
    let screen = first + &end;
    for word in [
        "cargo test example.rs",
        "public-answer",
        "105",
        "cache 20",
        "Δ 60 s 105",
    ] {
        assert!(screen.contains(word), "{screen}");
    }
    view.input(b"\x1b", "Agenci");
    view.input(b"\x1b", "Sesje");
    client.call("send", json!({"name":"Ada","message":"follow-up"}));
    assert_eq!(wait_for_ada(&mut client)["status"], "done");
    let next = view.input(b"\r", "Δ60s 210");
    assert!(next.contains("×4") && !next.contains("×8"));
    view.input(b"\r", "Δ 60 s 210");
    view.quit();
}

#[test]
fn new_memory_is_private_with_umask_022() {
    use std::os::unix::{fs::symlink, process::CommandExt};
    let temp = tempfile::tempdir().unwrap();
    let alias = temp.path().join("alias");
    symlink(temp.path(), &alias).unwrap();
    let home = alias.join("home");
    fs::create_dir(&home).unwrap();
    for _ in 0..2 {
        let mut child = cmd(&home);
        // SAFETY: only the forked child changes its mask, using a POSIX
        // async-signal-safe call. Parallel tests keep their original mask.
        unsafe {
            child.pre_exec(|| {
                libc::umask(0o022);
                Ok(())
            });
        }
        let out = child
            .args(["memory", "enable", "--no-semantic"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let projects = fs::read_dir(home.join(".local/state/parley/projects")).unwrap();
        let paths: Vec<_> = projects.map(|entry| entry.unwrap().path()).collect();
        let [project] = paths.as_slice() else {
            panic!("expected one project")
        };
        for name in [
            "memory.sqlite",
            "memory.json",
            "schema.lock",
            "memory.sqlite-wal",
            "memory.sqlite-shm",
        ] {
            let file = match fs::symlink_metadata(project.join(name)) {
                // SQLite may remove both sidecars on last close.
                Err(e)
                    if name.starts_with("memory.sqlite-")
                        && e.kind() == std::io::ErrorKind::NotFound =>
                {
                    continue;
                }
                result => result.unwrap(),
            };
            assert!(file.is_file(), "{name}");
            assert_eq!(file.permissions().mode() & 0o777, 0o600, "{name}");
        }
    }
}

#[test]
fn archived_agent_and_coordinator_are_separate_and_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    run(d, &["memory", "enable", "--no-semantic"]);
    hook(
        d,
        "past",
        json!({"hook_event_name":"UserPromptSubmit","session_id":"native","prompt":"coord-task"}),
    );
    hook(
        d,
        "past",
        json!({"hook_event_name":"Stop","session_id":"native","last_assistant_message":"coord-reply"}),
    );
    let teams = d.join(".local/state/parley/teams");
    create_private_dir(&teams);
    let file = teams.join("native.json");
    fs::write(&file,json!({"version":1,"id":"native","cwd":d.canonicalize().unwrap(),"parley_id":"past","coordinator":"codex","jobs":[
        {"profile":{"name":"A","backend":"pi"},"info":{"status":"done"},"activity":{"task":"A-task","events":[[13,"czyta src/main.rs"],[14,"CANARY"]]},"result":"A-reply"},
        {"profile":{"name":"B","backend":"pi"},"info":{"status":"failed","error":"B-error"},"activity":{"task":"B-task"},"memory":["CANARY"]}
    ]}).to_string()).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let project = fs::read_dir(d.join(".local/state/parley/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let sides = || {
        [
            project.join("memory.sqlite-wal").exists(),
            project.join("memory.sqlite-shm").exists(),
        ]
    };
    let before = sides();
    let modified = || {
        [project.join("memory.sqlite"), teams.join("native.json")]
            .map(|p| fs::metadata(p).unwrap().modified().unwrap())
    };
    let stamps = modified();
    let mut view = Monitor::open(d, &[], &["--history"]);
    view.input(b"", "past");
    let list = view.input(b"\r", "Koordynator");
    assert!(!list.contains("-task"));
    let agent = view.input(b"\r", "A-reply") + &view.input(b"G", "src/main.rs");
    assert!(!agent.contains("B-error") && !agent.contains("coord-reply"));
    view.input(b"\x1b", "Agenci");
    let b = view.input(b"j\r", "B-error");
    assert!(!b.contains("A-reply") && !b.contains("coord-reply"));
    view.input(b"\x1b", "Agenci");
    let coord = view.input(b"j\r", "coord-reply");
    assert!(coord.contains("coord-task") && !coord.contains("A-reply"));
    view.quit();
    assert_eq!(before, sides());
    assert_eq!(stamps, modified());

    // An older, overly permissive database must stay unread and unmodified.
    let db = project.join("memory.sqlite");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
    let mut view = Monitor::open(d, &[], &["--history"]);
    view.input(b"", "past");
    view.input(b"\r", "Koordynator");
    let blocked = view.input(b"jj\r", "Szczegóły");
    assert!(blocked.contains("Koordynator"));
    assert!(!blocked.contains("coord-task") && !blocked.contains("coord-reply"));
    view.quit();
    assert_eq!(
        fs::metadata(db).unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert_eq!(before, sides());
    assert_eq!(stamps, modified());
}

#[test]
fn service_queue_details_are_scoped_to_job_and_agent() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().canonicalize().unwrap();
    let service = d.join(".local/state/parley/service");
    create_private_dir(&service);
    let db = service.join("state.sqlite");
    let schema = format!(
        r#"PRAGMA user_version=1;
CREATE TABLE launches(team,token,cwd,native,host);
CREATE TABLE jobs(team,id,status,updated,project,request,spec,result,launch);
CREATE TABLE events(seq,id,team,status,ms);
INSERT INTO jobs VALUES('demo','demo','done',2000,'repo','CANARY','["{}",{{"agents":[{{"name":"One","backend":"codex","task":"first-question"}},{{"name":"Two","backend":"pi","task":"CANARY"}}]}}]','[{{"agent":"Two","answer":"CANARY"}},{{"agent":"One","answer":"first-answer","model":"executed","effort":"medium","usage":{{"input":405,"cached":301,"output":16,"total":421}},"turn_usage":{{"input":405,"cached":301,"output":16,"total":421}}}}]',NULL);
INSERT INTO jobs VALUES('director','director','coordinator_finished',1000,'repo','CANARY','["{0}",{{"coordinator":{{"prompt":"review-changes","write":true}}}}]','[{{"agent":"codex","answer":"queue-reply"}}]',NULL);
INSERT INTO events VALUES(1,'demo','demo','running',1000);
INSERT INTO events VALUES(2,'demo','demo','done',2000);
INSERT INTO events VALUES(3,'demo','other','CANARY',3000);"#,
        d.display()
    );
    assert!(
        Command::new("sqlite3")
            .arg(&db)
            .arg(schema)
            .status()
            .unwrap()
            .success()
    );
    fs::set_permissions(&db, fs::Permissions::from_mode(0o600)).unwrap();
    let before = fs::metadata(&db).unwrap().modified().unwrap();
    let mut v = Monitor::open(&d, &[], &["--history"]);
    let list = v.input(b"", "demo");
    assert!(!list.contains("One"));
    let session = v.input(b"\r", "Usługa");
    assert!(session.contains("One") && !session.contains("first-question"));
    assert!(session.contains("executed") && session.contains("medium"));
    let detail = v.input(b"\r", "first-answer");
    assert!(detail.contains("first-question"));
    assert!(
        detail.contains("Łącznie 421") && detail.contains("Tura 421"),
        "{detail}"
    );
    v.input(b"\x1b", "Agenci");
    v.input(b"jj\r", "Szczegóły");
    v.input(b"G", "running");
    let other = v.input(b"/director\r\r", "Koordynator");
    assert!(!other.contains("review-changes"));
    let reply = v.input(b"\r", "queue-reply");
    assert!(reply.contains("review-changes") && !reply.contains("first-answer"));
    v.quit();
    assert_eq!(before, fs::metadata(&db).unwrap().modified().unwrap());
    assert_eq!(fs::read_dir(service).unwrap().count(), 1);
}

#[test]
fn live_monitor_handles_large_results_and_filters_mcp_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    cli(
        d,
        "codex",
        r#"
echo '{"type":"thread.started","thread_id":"thread"}'
n=0
while test "$n" -lt 32; do
echo '{"type":"item.started","item":{"type":"command_execution","id":"i'$n'","command":"ls dir-'$n'"}}'
printf '{"type":"item.completed","item":{"type":"command_execution","id":"i%s","aggregated_output":"output-%s-%03000d","exit_code":0}}\n' "$n" "$n" 0
n=$((n+1))
done
echo '{"type":"item.completed","item":{"type":"agent_message","text":"done"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":800,"output_tokens":20}}'
"#,
    );
    let mut c = Client::new(d, "large", false);
    c.call(
        "spawn",
        json!({"agents":[{"name":"C","backend":"codex","model":"test-gpt","effort":"high","task":"work"}]}),
    );
    assert_eq!(c.call("wait", json!({"name":"C"}))["status"], "done");
    assert!(!c.call("list", json!({})).to_string().contains("dir-"));
    let mut v = Monitor::open(d, &[d], &[]);
    v.input(b"", "large");
    let session = v.input(b"\r", "Agenci");
    assert!(!session.contains("pętla") && !session.contains("dir-"));
    v.input(b"\r", "Szczegóły");
    let page = v.input(b"\x1b[6~", "output-31");
    assert!(page.contains("ls dir-31") && page.contains("exit=0"));
    v.quit();
}

#[test]
fn quota_guides_roster_selection_before_any_mcp_call() {
    for host in ["claude", "codex", "pi"] {
        for id in [Some("run"), None] {
            let tmp = tempfile::tempdir().unwrap();
            let d = tmp.path();
            let cache = d.join(".local/state/parley/quota");
            create_private_dir(&cache);
            for name in ["claude", "codex", "agy", "pi"] {
                cli(d, name, "echo called >> attempted");
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            let record = |name: &str, age: u64, pct: f64| {
                let path = cache.join(format!("{name}.json"));
                let data = json!({"read_at_ms":now-age,"attempted_at_ms":now,"account":"SECRET",
                    "windows":[{"scope":if name == "agy" { "public pool" } else { "SECRET" },"label":"5 h","remaining_percent":pct,
                                "resets_at_ms":now+14_400_000}]});
                fs::write(&path, data.to_string()).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            };
            record("claude", 83 * 60_000, 76.);
            record("agy", 0, 16.);
            let context = |event: &str, source: &str| {
                let output = coordinator_hook(
                    d,
                    host,
                    id,
                    json!({"session_id":"abc",
                    "hook_event_name":event, "source":source, "first":source=="private_pi"}),
                );
                if output.is_empty() {
                    return String::new();
                }
                let value: Value = serde_json::from_str(&output).unwrap();
                value["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            };
            for source in ["startup", "resume"] {
                let start = context("SessionStart", source);
                assert!(start.contains("call models before set_team or spawn"));
                assert!(!start.contains("SECRET"));
                let quota = |name: &str| -> Value {
                    let prefix = format!("Quota {name} ");
                    let mut lines = start.lines().filter_map(|s| s.strip_prefix(&prefix));
                    let row = serde_json::from_str(lines.next().unwrap()).unwrap();
                    assert!(lines.next().is_none());
                    row
                };
                assert_eq!(quota("agy")["window"], "5 h");
                assert_eq!(quota("agy")["status"], "low");
                assert_eq!(quota("agy")["remaining_percent"], 16.);
                assert!(quota("agy")["reset_in_s"].as_u64().unwrap() > 14_300);
                assert_eq!(quota("claude")["status"], "stale");
                assert!(quota("claude")["age_s"].as_u64().unwrap() >= 4980);
                assert_eq!(quota("codex")["status"], "unknown");
                assert_eq!(quota("pi")["status"], "local");
            }
            let prompt = if host == "pi" && id.is_none() {
                assert!(context("Quota", "private_pi").contains("Quota agy "));
                "Quota"
            } else {
                "UserPromptSubmit"
            };
            assert!(!context(prompt, "").contains("Quota agy "));
            record("agy", 0, 15.9);
            assert!(!context(prompt, "").contains("Quota agy "));
            record("agy", 0, 0.);
            assert!(context(prompt, "").contains("exhausted"));
            record("claude", 0, 76.);
            let updated = context(prompt, "");
            assert!(updated.contains("Quota claude ") && !updated.contains("stale"));
            assert!(!d.join("attempted").exists());
        }
    }
}

#[test]
fn session_start_includes_explicit_choice_guidance() {
    let dir = tempfile::tempdir().unwrap();
    let guide = hook(
        dir.path(),
        "run",
        json!({"hook_event_name":"SessionStart","session_id":"x"}),
    );
    for phrase in [
        "Call models",
        "cost and privacy",
        "high effort",
        "medium effort",
        "low effort",
        "one short reason",
    ] {
        assert!(guide.contains(phrase), "{guide}");
    }
    assert!(!guide.contains("omit model"));
}

#[test]
fn manager_role_survives_session_events_and_private_hooks_are_stateless() {
    let consent = "Require explicit user permission before cross-provider collaboration or sharing reports or diffs";
    for host in ["claude", "codex", "pi"] {
        for id in [None, Some("run")] {
            let tmp = tempfile::tempdir().unwrap();
            let d = tmp.path();
            let invoke = |body| coordinator_hook(d, host, id, body);
            for source in ["startup", "resume", "compact", "clear"] {
                let body =
                    json!({"session_id":"abc","hook_event_name":"SessionStart","source":source});
                let text = invoke(body);
                let out: Value = serde_json::from_str(&text).unwrap();
                let context = out["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .unwrap();
                assert!(
                    context.starts_with("Parley launched this session"),
                    "{host} {source}: {context}"
                );
                assert!(context.contains("Parley manager") && context.contains("Agent/Task"));
                assert!(
                    context.contains("management only") && context.contains("tests and trials")
                );
                assert!(context.contains("start independent work in parallel"));
                for phrase in [
                    "cross-provider research and planning",
                    "one round independent for parallel",
                    "round consult to compare and challenge",
                    "review the plan before implementation",
                    "assign code review to a different CLI",
                    "Spread work across suitable providers",
                ] {
                    assert_eq!(
                        context.contains(phrase),
                        id.is_some(),
                        "{host} {source}: {phrase}"
                    );
                }
                assert_eq!(context.contains(consent), id.is_none());
                assert_eq!(context.contains("Private session."), id.is_none());
                assert_eq!(
                    context.contains("For same-project collaboration"),
                    id.is_some()
                );
            }
            let prompt = json!({"session_id":"abc","hook_event_name":"UserPromptSubmit","prompt":"PRIVATE_CANARY"});
            let text = invoke(prompt.clone());
            let out: Value = serde_json::from_str(&text).unwrap();
            let context = out["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap();
            assert!(context.starts_with("As Parley manager, manage only by default"));
            assert!(context.contains("tests") && context.contains("another agent"));
            assert!(context.contains("parallel work"));
            if id.is_none() {
                assert!(context.contains(consent));
                assert!(context.contains("same provider"));
                assert!(!context.contains("cross-CLI review"));
                assert!(!context.contains("joint research and planning"));
            } else {
                assert!(context.contains("cross-CLI review"));
                assert!(context.contains("joint research and planning"));
                assert!(!context.contains("Private session."));
            }
            assert!(!context.contains("PRIVATE_CANARY"));
            for key in ["agent_id", "subagent_id"] {
                for event in ["SessionStart", "UserPromptSubmit"] {
                    let mut worker = prompt.clone();
                    worker[key] = json!("worker");
                    worker["hook_event_name"] = json!(event);
                    assert!(invoke(worker).is_empty());
                }
            }
            if id.is_none() {
                assert!(!context.contains("memory") && !context.contains("activity"));
                assert!(invoke(json!({"session_id":"abc","hook_event_name":"PreToolUse",
                    "permission_mode":"plan","tool_name":"Read","tool_input":{"path":"PRIVATE_CANARY"}})).is_empty());
                assert!(invoke(json!({"session_id":"abc","hook_event_name":"Stop","last_assistant_message":"PRIVATE_CANARY"})).is_empty());
                assert!(!d.join(".local").exists());
                assert!(!d.join("downloads").exists());
            }
        }
    }
}

#[test]
fn schedule_refuses_missing_choices_and_fails_legacy_jobs_before_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", "echo ran > started");
    fs::create_dir_all(d.join(".codex")).unwrap();
    fs::write(d.join(".codex/models_cache.json"),r#"{"models":[{"slug":"whispering-pines","supported_reasoning_levels":[{"effort":"extra"}]}]}"#).unwrap();
    for args in [
        vec!["schedule", "add", "5m", "codex", "task"],
        vec!["schedule", "add", "5m", "codex", "whispering-pines", "task"],
    ] {
        let out = cmd(d).args(args).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("whispering-pines (extra)"));
    }
    let id = run(
        d,
        &[
            "schedule",
            "add",
            "5m",
            "codex",
            "whispering-pines",
            "extra",
            "task",
        ],
    )
    .split_whitespace()
    .next()
    .unwrap()
    .to_string();
    let state = fs::read_dir(d.join(".local/state/parley/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(
        Command::new("sqlite3")
            .arg(state.join("schedule.sqlite"))
            .arg("UPDATE jobs SET due=0,spec=json_remove(spec,'$.effort')")
            .status()
            .unwrap()
            .success()
    );
    let mut runner = cmd(d).args(["schedule", "run"]).spawn().unwrap();
    let mut result = String::new();
    for _ in 0..50 {
        result = run(d, &["schedule", "result", &id]);
        if result.contains("failed") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let _ = runner.kill();
    runner.wait().unwrap();
    assert!(
        result.contains("missing effort") && !d.join("started").exists(),
        "{result}"
    );
}
