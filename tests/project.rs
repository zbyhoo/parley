//! No private CLI state, network, OS notifications or model access.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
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
        .env("HOME", path)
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
    fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
}
fn hook(dir: &Path, id: &str, body: Value) -> String {
    let mut child = cmd(dir)
        .args(["team", "hook", "codex"])
        .env("PARLEY_PROJECT", dir)
        .env("PARLEY_RUN", id)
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
    b.call("spawn",json!({"agents":[{"name":"dev","backend":"pi","model":"test","task":"PRIVATE_PROMPT","role":"PRIVATE_ROLE"}]}));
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
        assert!(!run(tmp.path(), &[host, "--private"]).contains("UserPromptSubmit"));
    }
    cli(tmp.path(), "pi", "cat \"$2\"");
    assert!(run(tmp.path(), &["pi"]).contains("agent_settled"));
    assert!(!run(tmp.path(), &["pi", "--private"]).contains("agent_settled"));
}

#[test]
fn schedule_stores_literal_task_and_checks_interval() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let id = run(
        p,
        &["schedule", "add", "5m", "codex", "sample", "$(touch BAD)"],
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
        r#"cat > "$HOME/pi-prompt"; echo '{"type":"session","id":"local"}'; echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}'"#,
    );
    cli(
        p,
        "codex",
        r#"cat > "$HOME/external-prompt"; echo '{"type":"thread.started","thread_id":"external"}'; echo '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}'"#,
    );
    let mut c = Client::new(p, "shared", true);
    for cli in ["codex", "pi"] {
        c.call(
            "spawn",
            json!({"agents":[{"name":cli,"backend":cli,"model":"abc","task":"kolor"}]}),
        );
        assert_eq!(c.call("wait", json!({"name":cli}))["status"], "done");
    }
    assert!(
        fs::read_to_string(p.join("pi-prompt"))
            .unwrap()
            .contains("pomarańczowy")
    );
    assert!(
        !fs::read_to_string(p.join("external-prompt"))
            .unwrap()
            .contains("pomarańczowy")
    );
    assert_eq!(c.call("memory_recent", json!({}))["isError"], true);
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
echo '{"type":"item.completed","item":{"type":"agent_message","text":"schedule ok"}}'"#,
    );
    let id = run(
        p,
        &["schedule", "add", "1h", "codex", "model", "check only"],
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
    let flags = fs::read_to_string(p.join("worker-args")).unwrap();
    assert!(flags.contains("--sandbox\nread-only"));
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
        let r = cmd(&src).env("HOME", dest).args(args).output().unwrap();
        assert!(r.status.success(), "{:?}", r.stderr);
    };
    source(&["memory", "enable", "--local-only"]);
    for msg in [
        json!({"hook_event_name":"UserPromptSubmit","session_id":"cli","prompt":"hyperlinked"}),
        json!({"hook_event_name":"Stop","session_id":"cli","last_assistant_message":"linkedanswer"}),
    ] {
        let mut c = cmd(&src)
            .env("HOME", dest)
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
    assert_eq!(
        c.call("memory_read", json!({"id":id}))["answer"],
        "linkedanswer"
    );
    run(dest, &["memory", "unlink", key]);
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
echo '{"type":"item.completed","item":{"type":"agent_message","text":"New research result"}}'"#,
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
            .env("HOME", home)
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
        json!({"agents":[{"name":"CANARY","backend":"pi","model":"test","role":"CANARY"}]}),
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
    fs::create_dir_all(&logs).unwrap();
    fs::create_dir(&teams).unwrap();
    for dir in [&logs, logs.parent().unwrap(), &teams] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let file = |path: std::path::PathBuf, body: Value| {
        fs::write(&path, body.to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    };
    for id in ["CANARY1", "CANARY2"] {
        file(
            teams.join(format!("{id}.json")),
            json!({"version":1,"private":true,"id":id,"cwd":cwd,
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
    let live = || {
        let r = cmd(d)
            .env("PARLEY_MONITOR_DIRS", d)
            .args(["monitor", "--once"])
            .output()
            .unwrap();
        assert!(r.status.success());
        String::from_utf8(r.stdout).unwrap()
    };
    let s = live();
    assert!(s.contains("aktywna") && s.contains("codex"), "{s}");
    let mut view = Monitor::open(d, &[d], &[]);
    view.input(b"", "Sesje");
    let empty = view.input(b"\r", "Brak danych o agentach");
    assert!(!empty.contains("na żywo"));

    // A live coordinator alone doesn't make a saved agent live.
    let id = s
        .split_once('#')
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    let teams = d.join(".local/state/parley/teams");
    fs::create_dir_all(&teams).unwrap();
    fs::set_permissions(&teams, fs::Permissions::from_mode(0o700)).unwrap();
    let file = teams.join("native.json");
    fs::write(
        &file,
        json!({"version":1,"id":"native","cwd":d.canonicalize().unwrap(),"parley_id":id,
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
    view.quit();
    writeln!(p.stdin.take().unwrap(), "bye").unwrap();
    assert!(p.wait().unwrap().success());
    assert!(!live().contains("codex"));
}

// Capture only the rows repainted after each input. A complete screen is
// deliberately not accumulated across selections.
struct Monitor(Child, fs::File);
impl Monitor {
    fn open(home: &Path, dirs: &[&Path], args: &[&str]) -> Self {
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
                    &mut size
                ),
                0
            );
        }
        let master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        let child = cmd(home)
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
    one.call("spawn",json!({"agents":[{"name":"Ada","backend":"pi","model":"meta/test","role":"Architekt","task":"CANARY"}]}));
    two.call(
        "spawn",
        json!({"agents":[{"name":"OtherAgent","backend":"pi","model":"other"}]}),
    );
    let mut view = Monitor::open(home, &[&a, &b], &[]);
    let list = view.input(b"", "repo-b");
    assert!(list.contains("repo-a") && !list.contains("Ada") && !list.contains("OtherAgent"));
    let first = view.input(b"/repo-a\r\r", "wróć");
    for word in ["Ada", "meta/test", "Architekt", "na żywo", "pi"] {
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
        json!({"agents":[{"name":"NewAgent","backend":"pi","model":"local"}]}),
    );
    let update = view.input(b"", "NewAgent");
    assert!(!update.contains("OtherAgent"));
    view.input(b"G", "Zmiana");
    view.input(b"g", "Ada");
    let back = view.input(b"\r", "Filtr");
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
    fs::create_dir_all(&logs).unwrap();
    fs::create_dir(&teams).unwrap();
    for dir in [&logs, logs.parent().unwrap(), &teams] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let save = |path: std::path::PathBuf, body: String| {
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    };
    save(teams.join("CANARY.json"),json!({"id":"CANARY","version":1,"cwd":cwd,"parley_id":"archived",
        "jobs":[{"profile":{"name":"Tester","role":"Kontrola jakości","backend":"agy","model":"gemini"},
            "info":{"status":"running","error":"CANARY","approval":{"question":"CANARY"}},
            "activity":{"task":"CANARY","model":"reported","events":[[1,"edytuje /CANARY"]]},
            "result":"CANARY","memory":["CANARY"]}]}).to_string());
    save(logs.join("journal.jsonl"),[
        json!({"event":"agent_created","team_id":"journal","agent":"Analyst","role":"Analiza","backend":"claude","status":"idle"}),
        json!({"event":"turn_finished","team_id":"journal","agent":"Analyst","reported_model":"opus","status":"done"}),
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
            && saved.contains("edycja")
            && saved.contains("ostatni zapis")
            && !saved.contains("na żywo")
            && !saved.contains("Analyst"),
        "{saved:?}"
    );
    let log = view.input(b"/journal\r\r", "Analyst");
    assert!(
        log.contains("opus") && log.contains("Analiza") && !log.contains("Tester"),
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
