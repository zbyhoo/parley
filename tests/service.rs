//! Real processes, private HOME, no provider binaries in PATH.
mod common;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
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

// Match session::private_dir for every new component, including parley itself.
fn create_private_dir(path: &Path) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .unwrap();
}

struct Fixture(tempfile::TempDir, PathBuf);
impl Fixture {
    fn new() -> Self {
        fs::create_dir_all("target").unwrap();
        let tmp = tempfile::tempdir_in("target").unwrap();
        let d = tmp.path().canonicalize().unwrap();
        let f = Self(tmp, d);
        create_private_dir(&f.state());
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
    fn write_snapshot(&self, snapshot: &Value) {
        let teams = self.state().parent().unwrap().join("teams");
        create_private_dir(&teams);
        let path = teams.join(format!("{}.json", snapshot["id"].as_str().unwrap()));
        fs::write(&path, snapshot.to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fn policy(&self) {
        let p = self.state().join("policy.json");
        let spec = json!({"demo":{"path":self.dir(),"observe":true,"tasks":{"audit":{"mcp":"submit","agents":[{"name":"a","backend":"codex","model":"fable","effort":"medium","task":"SECRET_PROMPT"}]}}}});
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
            .env("HOME", common::home(self.dir()))
            .env("PATH", self.dir())
            .env("PARLEY_LOG", "0")
            .env("EXE", env!("CARGO_BIN_EXE_parley"));
        c
    }
    fn monitor(&self, args: &[&str]) -> String {
        let out = self
            .cmd()
            .env(
                "PARLEY_MONITOR_DIRS",
                std::env::join_paths([self.dir(), &self.repo()]).unwrap(),
            )
            .args(["monitor", "--once"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains("SECRET") && !text.contains(self.dir().to_str().unwrap()));
        text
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
    fn result(&self, id: &str) -> Value {
        let out = self.service(&["result", id]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!result.is_null(), "null result for {id}");
        result
    }
    fn sql(&self, sql: &str) {
        let out = Command::new("sqlite3")
            .arg(self.state().join("state.sqlite"))
            .arg(sql)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    fn sqlite_session(&self, sql: &str) -> Process {
        let mut p = Process(
            Command::new("sqlite3")
                .arg(self.state().join("state.sqlite"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        writeln!(p.0.stdin.as_mut().unwrap(), "{sql}; SELECT 1;").unwrap();
        let mut line = String::new();
        BufReader::new(p.0.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "1");
        p
    }
    fn hook(&self, token: &str, body: Value) {
        let mut event = json!({"session_id":"cli","turn_id":"one"});
        event
            .as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        let mut p = self
            .cmd()
            .args(["team", "hook", "codex"])
            .env("PARLEY_LAUNCH", token)
            .env("PARLEY_RUN", "chat")
            .env("PARLEY_PROJECT", self.dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        writeln!(p.stdin.take().unwrap(), "{event}").unwrap();
        assert!(p.wait().unwrap().success());
    }
    fn observed_turn(&self) {
        self.sql(&format!("INSERT INTO launches(token,team,host,native,cwd,workers) VALUES('tok','chat','codex','cli','{}','idle');
            INSERT INTO jobs(id,team,status,updated,launch,turn) VALUES('turn','chat','running',1,'tok','one')",self.dir().display()));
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
    f.write_snapshot(&json!({"version":1,"id":"native","parley_id":"short","coordinator":"codex","cwd":f.dir(),"jobs":[]}));
    f.script(
        "codex",
        r#"case " $* " in *" exec "*"--json "*)
 test -z "${PARLEY_RUN:-}${PARLEY_LAUNCH:-}"
 if test -f hold; then
 n=0
 while ! test -f release; do /bin/sleep 0.05; n=$((n+1)); test "$n" -lt 200; done
 echo '{"type":"item.completed","item":{"type":"agent_message","text":"held reply"}}'
 else
 echo '{"type":"item.completed","item":{"type":"agent_message","text":"worker reply"}}'
 fi
 echo '{"type":"turn.completed"}'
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
    let active = f.monitor(&[]);
    assert!(
        active.contains("short") && active.contains("running"),
        "{active}"
    );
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
        json!({"agents":[{"name":"worker","backend":"codex","model":"test-gpt","effort":"high","task":"fake","persistent":false}]}),
    );
    let reply = call("wait", json!({"name":"worker"}));
    assert!(reply.contains("worker reply"), "{reply}");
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
    hook(
        "PermissionRequest",
        "three",
        json!({"question":"SECRET_ALLOW?","tool_input":{"command":"SECRET_CMD"}}),
    );
    let permission = f.run(&["status", "short"]);
    hook("Stop", "three", json!({}));
    assert_eq!(f.run(&["status", "short"])["status"], "needs_decision");
    assert_eq!(
        f.result(permission["id"].as_str().unwrap()),
        json!([{"agent":"codex","question":"SECRET_ALLOW?"}])
    );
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
    let live = f.monitor(&[]);
    assert_eq!(live.matches("short").count(), 1, "{live}");
    assert!(live.contains("coordinator_finished"), "{live}");
    assert!(f.monitor(&["--history"]).contains(id));
    assert!(server.0.try_wait().unwrap().is_none());
    drop(server.0.stdin.take());
    until(|| server.0.try_wait().unwrap().is_some());
    hook("UserPromptSubmit", "ask", json!({}));
    hook(
        "PermissionRequest",
        "ask",
        json!({"question":"SECRET_RESUME?"}),
    );
    let pending = f.run(&["status", "short"]);
    assert_eq!(pending["status"], "needs_decision");
    drop(input);
    until(|| host.0.try_wait().unwrap().is_some());
    let resumed = f
        .cmd()
        .args(["resume", "short", "--no-monitor"])
        .output()
        .unwrap();
    assert!(resumed.status.success(), "{resumed:?}");
    assert_eq!(f.run(&["status", "short"]), pending);
    let question = pending["id"].as_str().unwrap();
    assert_eq!(f.result(question)[0]["question"], "SECRET_RESUME?");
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
echo '{"type":"item.completed","item":{"type":"agent_message","text":"SECRET_RESULT"}}'
echo '{"type":"turn.completed"}'"#,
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
    let global = f.monitor(&[]);
    assert_eq!(global.matches(id).count(), 1, "{global}");
    assert!(global.contains("usługa · agenci"), "{global}");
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
fn replay_of_a_legacy_job_needs_no_new_model_choice() {
    let f = Fixture::new();
    drop(f.daemon());
    // Accepted by 0.18.1, before the service required an explicit effort.
    let plan = json!({"mcp":"submit","agents":[
        {"name":"a","backend":"codex","model":"fable","task":"SECRET_PROMPT"}]});
    let write = |plan: &Value| {
        let policy = json!({"demo":{"path":f.dir(),"tasks":{"audit":plan}}});
        fs::write(f.state().join("policy.json"), policy.to_string()).unwrap();
    };
    write(&plan);
    let spec = json!([f.dir(), plan]);
    let sql = format!(
        "INSERT INTO jobs(id,team,status,updated,project,task,request,spec)
        VALUES('legacy','legacy','done',1,'demo','audit','old','{spec}')"
    );
    assert!(
        Command::new("sqlite3")
            .arg(f.state().join("state.sqlite"))
            .arg(sql)
            .status()
            .unwrap()
            .success()
    );
    let _daemon = f.daemon();
    let old = ["submit", "demo", "audit", "old"];
    let remote = json!({"project":"demo","task":"audit","key":"old"});
    assert_eq!(f.run(&old)["id"], "legacy");
    assert_eq!(f.remote("submit", remote.clone())["id"], "legacy");
    f.deny(&["submit", "demo", "audit", "new"]);
    for (field, value) in [
        ("mcp", json!("read")),
        (
            "agents",
            json!([{"name":"a","backend":"codex","model":"fable","task":"other"}]),
        ),
    ] {
        let mut changed = plan.clone();
        changed[field] = value;
        write(&changed);
        f.deny(&old);
        assert_eq!(f.mcp(true, "submit", remote.clone())["isError"], true);
    }
    assert_eq!(f.run(&["history"]).as_array().unwrap().len(), 1);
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
    let denied = f
        .service(&["submit", "demo", "other", "key"])
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("Brak zadania w policy.json"));
    let rejected = f.mcp(
        true,
        "submit",
        json!({"project":"demo","task":"other","key":"key"}),
    );
    assert_eq!(rejected["isError"], true);
    assert!(
        rejected["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("polityk")
    );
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
    assert!(f.result(id)["error"].is_string());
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
 while test "$1" != --session-id; do shift; done
 for prompt in one two; do
     printf '{"hook_event_name":"UserPromptSubmit","session_id":"%s","prompt":"%s"}\n' "$2" "$prompt" | "$EXE" team hook claude >/dev/null
 done
 printf '{"hook_event_name":"StopFailure","session_id":"%s","error":"rate_limit"}\n' "$2" | "$EXE" team hook claude >/dev/null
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
    // The local monitor must ignore the snapshot of the crashed process.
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
    f.script("codex",r#"printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"{\"parley\":1,\"confirm\":\"SECRET?\"}"}}'
echo '{"type":"turn.completed"}'"#);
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
    let _again = f.daemon();
    let key = id["id"].as_str().unwrap();
    assert_eq!(f.terminal(key), "needs_decision");
    assert_eq!(f.result(key)[0]["question"], "SECRET?");
    assert_eq!(f.remote("status", id.clone())["status"], "needs_decision");
    assert_eq!(f.remote("events", id)["terminal"], true);
}

impl Fixture {
    fn coordinator() -> Self {
        let f = Self::new();
        fs::create_dir(f.repo()).unwrap();
        f.write_plan(json!({"write":true,"prompt":"SECRET_PROMPT"}));
        f.script("codex", include_str!("service_codex.sh"));
        f
    }

    fn repo(&self) -> PathBuf {
        self.dir().join("repo")
    }

    fn write_plan(&self, coordinator: Value) {
        let policy = json!({"demo":{"path":self.repo(),"observe":true,"tasks":{
            "edit":{"mcp":"submit","coordinator":coordinator},
            "audit":{"mcp":"submit","agents":[{"name":"a","backend":"codex","model":"fable","effort":"medium","task":"SECRET_PROMPT"}]}
        }}});
        fs::write(self.state().join("policy.json"), policy.to_string()).unwrap();
    }

    fn remote(&self, name: &str, args: Value) -> Value {
        // Each request closes Hermes's stdio connection, including submit.
        let out = self.mcp(name == "submit", name, args);
        assert_eq!(out["isError"], false, "{out}");
        serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn edit(&self, key: &str) -> String {
        self.remote("submit", json!({"project":"demo","task":"edit","key":key}))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn terminal(&self, id: &str) -> Value {
        until(|| self.events(id, 0)["terminal"] == true);
        self.events(id, 0)["status"].clone()
    }
}

#[test]
fn coordinator_private_mcp_disconnect_and_restart() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("hold"), "").unwrap();
    let daemon = f.daemon();
    let id = f.edit("one");
    until(|| f.repo().join("consulted").exists());
    let start = f.remote("events", json!({"id":id}));
    assert_eq!(start["status"], "running");
    let queued = f.edit("two");
    drop(daemon);
    let live = f.monitor(&[]);
    assert_eq!(live.matches(&id).count(), 1, "{live}");
    assert!(
        live.contains("running") && live.contains("koordynator"),
        "{live}"
    );
    assert!(live.contains(&queued) && live.contains("queued"), "{live}");
    let _again = f.daemon();
    assert!(f.monitor(&[]).contains(&id));
    assert_eq!(f.edit("one"), id);
    assert_eq!(f.remote("status", json!({"id":queued}))["status"], "queued");
    assert_eq!(
        fs::read_to_string(f.repo().join("calls")).unwrap(),
        "start\n"
    );
    f.run(&["cancel", &queued]);
    assert_eq!(f.terminal(&queued), "cancelled");
    fs::write(f.repo().join("release"), "").unwrap();
    assert_eq!(f.terminal(&id), "coordinator_finished");
    assert!(!f.monitor(&[]).contains(&id));
    assert!(f.monitor(&["--history"]).contains("coordinator_finished"));
    let after = f.remote("events", json!({"id":id,"cursor":start["cursor"]}));
    assert_eq!(after["terminal"], true);
    assert_eq!(after["events"].as_array().unwrap().len(), 1);
    assert_eq!(after["status"], "coordinator_finished");
    assert_eq!(f.edit("one"), id);
    let result = f.service(&["result", &id]).output().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!([{"agent":"codex","answer":"SECRET_RESULT"}])
    );
    for tool in ["result", "cancel", "history"] {
        assert_eq!(f.mcp(true, tool, json!({"id":id}))["isError"], true);
    }
    assert_eq!(f.run(&["history"]).as_array().unwrap().len(), 2);
    let projects = f.state().parent().unwrap().join("projects");
    if projects.exists() {
        for entry in fs::read_dir(projects).unwrap() {
            assert!(
                fs::read_dir(entry.unwrap().path())
                    .unwrap()
                    .next()
                    .is_none()
            );
        }
    }
    for dir in ["logs", "teams"] {
        assert!(!f.state().parent().unwrap().join(dir).exists(), "{dir}");
    }
    let audit = f.run(&["submit", "demo", "audit", "read"]);
    assert_eq!(f.terminal(audit["id"].as_str().unwrap()), "done");
}

#[test]
fn coordinator_rejects_overrides_and_revalidates_queued_spec() {
    let f = Fixture::coordinator();
    let _daemon = f.daemon();
    let p = f.state().join("policy.json");
    let original: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
    let args = json!({"project":"demo","task":"edit","key":"one"});
    let denied = || assert_eq!(f.mcp(true, "submit", args.clone())["isError"], true);
    assert_eq!(f.mcp(false, "submit", args.clone())["isError"], true);
    for field in [
        "prompt", "message", "args", "command", "path", "cwd", "write", "sandbox", "model", "op",
    ] {
        let mut bad = args.clone();
        bad[field] = json!("injected");
        assert_eq!(f.mcp(true, "submit", bad)["isError"], true, "{field}");
    }
    for bad in [
        json!({"prompt":"x"}),
        json!({"write":false,"prompt":"x"}),
        json!({"write":true,"prompt":"  "}),
        json!({"write":true,"prompt":"x","args":[]}),
        json!({"write":true,"prompt":"x","backend":"sh"}),
    ] {
        f.write_plan(bad);
        denied();
        f.deny(&["submit", "demo", "edit", "one"]);
    }
    let link = f.dir().join("link");
    symlink(f.repo(), &link).unwrap();
    for path in [link, f.dir().to_owned(), f.repo().join("."), "repo".into()] {
        let mut bad = original.clone();
        bad["demo"]["path"] = json!(path);
        fs::write(&p, bad.to_string()).unwrap();
        denied();
    }
    for (field, value) in [
        ("mcp", json!("read")),
        ("mcp", json!("none")),
        ("agents", json!([])),
    ] {
        let mut bad = original.clone();
        bad["demo"]["tasks"]["edit"][field] = value;
        fs::write(&p, bad.to_string()).unwrap();
        denied();
    }
    fs::write(&p, original.to_string()).unwrap();
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(f.state().join("runner.lock"))
        .unwrap();
    lock.lock().unwrap();
    let id = f.edit("one");
    assert_eq!(f.run(&["status", &id])["status"], "queued");
    f.write_plan(json!({"write":true,"prompt":"changed"}));
    denied();
    assert_eq!(f.mcp(false, "events", json!({"id":id}))["isError"], true);
    drop(lock);
    assert_eq!(f.terminal(&id), "denied");
    assert!(
        f.result(&id)["error"]
            .as_str()
            .unwrap()
            .contains("Zmiana polityki")
    );
    assert!(!f.repo().join("calls").exists());
}

#[test]
fn coordinator_cancel_running_and_no_replay_after_runner_crash() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("hold"), "").unwrap();
    let daemon = f.daemon();
    let id = f.edit("cancel");
    let pid_path = f.repo().join("pid");
    until(|| pid_path.exists());
    let pid = || {
        fs::read_to_string(&pid_path)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap()
    };
    let child = pid();
    assert_eq!(f.run(&["cancel", &id])["status"], "cancelling");
    assert_eq!(f.terminal(&id), "cancelled");
    assert_eq!(unsafe { libc::kill(child, 0) }, -1);
    f.deny(&["result", &id]);
    fs::remove_file(pid_path.clone()).unwrap();
    let orphan = f.edit("lost");
    until(|| pid_path.exists());
    let runner = fs::read_to_string(f.repo().join("runner"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert_eq!(unsafe { libc::kill(runner, libc::SIGKILL) }, 0);
    drop(daemon);
    let _again = f.daemon();
    assert_eq!(f.edit("lost"), orphan);
    let next = f.edit("next");
    assert_eq!(f.events(&orphan, 0)["status"], "running");
    assert_eq!(f.events(&next, 0)["status"], "queued");
    fs::write(f.repo().join("release"), "").unwrap();
    assert_eq!(f.terminal(&orphan), "uncertain");
    assert_eq!(f.terminal(&next), "coordinator_finished");
    assert_eq!(
        fs::read_to_string(f.repo().join("calls")).unwrap(),
        "start\n".repeat(3)
    );
}

#[test]
fn coordinator_never_accepts_partial_or_failed_turn() {
    let f = Fixture::coordinator();
    let _daemon = f.daemon();
    for (mode, expected) in [
        ("empty", "failed"),
        ("partial", "failed"),
        ("error", "failed"),
        ("nonzero", "failed"),
        ("denied", "denied"),
        ("limit", "limit"),
        ("missing_team", "uncertain"),
        ("busy", "uncertain"),
    ] {
        fs::write(f.repo().join("mode"), mode).unwrap();
        let id = f.edit(mode);
        assert_eq!(f.terminal(&id), expected, "{mode}");
        let result = f.result(&id);
        assert!(result["error"].is_string(), "{result}");
        assert!(!result.to_string().contains("SECRET"));
    }
}

#[test]
fn coordinator_excludes_interactive_parley_in_both_directions() {
    let f = Fixture::coordinator();
    let _daemon = f.daemon();
    f.script("claude", "echo active > interactive; read -r line");
    let interactive = || {
        let mut cmd = f.cmd();
        cmd.current_dir(f.repo())
            .args(["claude", "--private", "--no-monitor"]);
        cmd
    };
    let other = Process(interactive().stdin(Stdio::piped()).spawn().unwrap());
    until(|| f.repo().join("interactive").exists());
    let occupied = f.edit("occupied");
    assert_eq!(f.terminal(&occupied), "denied");
    assert!(
        f.result(&occupied)["error"]
            .as_str()
            .unwrap()
            .contains("Katalog zajęty")
    );
    assert!(!f.repo().join("calls").exists());
    drop(other);

    fs::write(f.repo().join("hold"), "").unwrap();
    let id = f.edit("active");
    until(|| f.repo().join("consulted").exists());
    let refused = interactive().output().unwrap();
    assert!(String::from_utf8_lossy(&refused.stderr).contains("Katalog zajęty"));
    // Even the real job ID cannot stand in for the worker's exclusive lock.
    let bin = f.dir().join("other");
    fs::create_dir(&bin).unwrap();
    f.script("other/codex", "echo entered > forged");
    let forged = f
        .cmd()
        .current_dir(f.repo())
        .env("PATH", bin)
        .env("PARLEY_SERVICE_JOB", &id)
        .args([
            "codex",
            "--private",
            "--no-monitor",
            "exec",
            "--sandbox",
            "workspace-write",
        ])
        .output()
        .unwrap();
    fs::write(f.repo().join("release"), "").unwrap();
    assert_eq!(f.terminal(&id), "coordinator_finished");
    assert!(!f.repo().join("forged").exists());
    assert!(!forged.status.success());
    assert!(String::from_utf8_lossy(&forged.stderr).contains("Katalog zajęty"));
}

#[test]
fn coordinator_missing_codex_is_a_failed_launch() {
    let f = Fixture::new();
    fs::create_dir(f.repo()).unwrap();
    f.write_plan(json!({"write":true,"prompt":"SECRET_PROMPT"}));
    let _daemon = f.daemon();
    assert_eq!(f.terminal(&f.edit("missing")), "failed");
}

#[test]
fn coordinator_waits_for_inherited_locks() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("mode"), "lingering").unwrap();
    let _daemon = f.daemon();
    let id = f.edit("late");
    assert_eq!(f.terminal(&id), "uncertain");
    until(|| f.repo().join("late").exists());
    assert_eq!(f.edit("late"), id);
}

#[test]
fn coordinator_keeps_answer_after_reconnect_or_checklist() {
    let f = Fixture::coordinator();
    let _daemon = f.daemon();
    for mode in ["checklist", "reconnect"] {
        fs::write(f.repo().join("mode"), mode).unwrap();
        assert_eq!(f.terminal(&f.edit(mode)), "coordinator_finished", "{mode}");
    }
}

#[test]
fn coordinator_pins_sandbox_and_refuses_consultant_writes() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("mode"), "access").unwrap();
    let _daemon = f.daemon();
    assert_eq!(f.terminal(&f.edit("access")), "coordinator_finished");
    let replies = fs::read_to_string(f.repo().join("team.out")).unwrap();
    for id in [4, 5] {
        assert!(
            replies
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .any(|v| v["id"] == id && v["result"]["isError"] == true),
            "id={id}"
        );
    }
    // The interactive write default and a role's own request do not apply here.
    // The fake CLI replies only when it is started with a read-only sandbox.
    let writer = replies
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|v| v["id"] == 7)
        .unwrap();
    let text = writer["result"]["content"][0]["text"].as_str().unwrap();
    let writer: Value = serde_json::from_str(text).unwrap();
    assert_eq!(writer["status"], "done");
    assert_eq!(writer["permissions"], "read-only");
}

#[test]
fn queued_local_agents_fail_while_the_model_server_is_off() {
    let f = Fixture::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let config = f.dir().join(".pi/agent");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("models.json"),
        json!({"providers":{"lmstudio":{"baseUrl":format!("http://{addr}/v1")}}}).to_string(),
    )
    .unwrap();
    fs::write(
        f.state().join("policy.json"),
        json!({"demo":{"path":f.dir(),"tasks":{"audit":{"mcp":"submit","agents":[
            {"name":"a","backend":"pi","model":"sample/local","effort":"medium","task":"SECRET_PROMPT"}
        ]}}}})
        .to_string(),
    )
    .unwrap();
    f.script("pi", "echo start >> calls");
    let _daemon = f.daemon();
    let id = f.run(&["submit", "demo", "audit", "off"]);
    assert_eq!(f.terminal(id["id"].as_str().unwrap()), "failed");
    assert!(!f.dir().join("calls").exists());
}

#[test]
fn coordinator_probe_cannot_hide_a_later_decision() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("mode"), "probe").unwrap();
    let _daemon = f.daemon();
    let id = f.edit("probe");
    assert_eq!(f.terminal(&id), "needs_decision");
    drop(_daemon);
    let _again = f.daemon();
    assert_eq!(f.edit("probe"), id);
    assert_eq!(
        f.result(&id),
        json!([{"agent":"request","question":"SECRET?"}])
    );
    assert_eq!(
        f.remote("events", json!({"id":id}))["status"],
        "needs_decision"
    );
}

#[test]
fn coordinator_rejects_truncated_completion() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("mode"), "truncated").unwrap();
    let _daemon = f.daemon();
    assert_eq!(f.terminal(&f.edit("truncated")), "limit");
}

#[test]
fn coordinator_cancels_live_consultation() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("live"), "").unwrap();
    let _daemon = f.daemon();
    let id = f.edit("cancel-live");
    until(|| f.repo().join("reader.pid").exists());
    assert_eq!(f.run(&["cancel", &id])["status"], "cancelling");
    assert_eq!(f.terminal(&id), "cancelled");
    for name in ["codex.pid", "server.pid", "reader.pid"] {
        let pid = fs::read_to_string(f.repo().join(name))
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "{name}");
    }
}

#[test]
fn coordinator_retries_busy_final_write_without_replaying() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("hold"), "").unwrap();
    let _daemon = f.daemon();
    let id = f.edit("busy");
    until(|| f.repo().join("pid").exists());
    let mut blocker = f.sqlite_session("BEGIN IMMEDIATE");
    let input = blocker.0.stdin.as_mut().unwrap();
    fs::write(f.repo().join("release"), "").unwrap();
    // Hold the writer past SQLite's first 1 s busy timeout.
    std::thread::sleep(Duration::from_millis(1500));
    writeln!(input, "ROLLBACK;").unwrap();
    drop(blocker);
    assert_eq!(f.terminal(&id), "coordinator_finished");
    assert_eq!(
        fs::read_to_string(f.repo().join("calls")).unwrap(),
        "start\n"
    );
}

#[test]
fn monitor_offline_all_jobs_and_old_journals_are_read_only() {
    let f = Fixture::coordinator();
    drop(f.daemon());
    let path = f.state().join("state.sqlite");
    let sql = format!(
        r#"
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<135)
        INSERT INTO jobs(id,team,status,updated,request,spec,result,project)
        SELECT printf('job%03d',i),printf('job%03d',i),'done',1700000000000+i,
        'SECRET_KEY',json_array('{}',json_object('agents','SECRET')),'SECRET_RESULT','demo' FROM n;
        UPDATE jobs SET status='running' WHERE id='job005';
        INSERT INTO launches(token,team,host,native,cwd,workers)
        VALUES('SECRET_TOKEN','oldchat','claude','SECRET_NATIVE','{}','idle');
        INSERT INTO jobs(id,team,status,updated,launch)
        VALUES('orphan','oldchat','running',1,'SECRET_TOKEN');
        INSERT INTO launches(token,team,host,native,cwd,workers)
        SELECT 'SECRET_NEXT',team,host,native,cwd,'unknown' FROM launches;
    "#,
        f.repo().display(),
        f.dir().display()
    );
    assert!(
        Command::new("sqlite3")
            .arg(&path)
            .arg(sql)
            .status()
            .unwrap()
            .success()
    );
    let logs = f.state().parent().unwrap().join("logs");
    let project = logs.join("1234567890abcdef");
    create_private_dir(&project);
    let log = project.join("older.jsonl");
    fs::write(
        &log,
        "{\"event\":\"team_closed\",\"ts_ms\":1000,\"role\":\"SECRET\"}\n{",
    )
    .unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&log, project.join("linked.jsonl")).unwrap();
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    let entries = || fs::read_dir(f.state()).unwrap().count();
    let count = entries();
    let live = f.monitor(&[]);
    for id in ["oldchat", "older", "job005"] {
        assert!(!live.contains(id), "{live}");
    }
    let all = f.monitor(&["--history"]);
    assert_eq!(all.matches("job").count(), 135, "{all}");
    for id in ["job001", "job135", "older", "oldchat", "orphan"] {
        assert!(all.contains(id), "{all}");
    }
    assert!(!all.contains("linked"));
    assert!(
        all.lines()
            .any(|s| s.contains("oldchat") && s.contains("awaiting_prompt")),
        "{all}"
    );
    let filtered = f.monitor(&["--project", "demo", "--history"]);
    assert!(filtered.contains("job001") && !filtered.contains("older"));
    assert!(
        f.monitor(&["--project", "repo", "--history"])
            .contains("job001")
    );
    assert_eq!(entries(), count);
    assert_eq!(before, fs::metadata(&path).unwrap().modified().unwrap());
    assert!(log.exists());
    fs::write(path, "broken SECRET").unwrap();
    assert!(f.monitor(&["--history"]).contains("older"));
}

#[test]
fn legacy_null_results_are_explained_without_rewriting_history() {
    let f = Fixture::new();
    drop(f.daemon());
    f.sql(
        "INSERT INTO jobs(id,team,status,updated,request,result) VALUES
         ('old','old','denied',1,'one','null'),
         ('lost','lost','uncertain',2,'two',NULL),
         ('ask','ask','needs_decision',3,'three','[]'),
         ('limited','limited','limit',4,'four','null'),
         ('failed','failed','failed',5,'five','null')",
    );
    let _again = f.daemon();
    for id in ["old", "lost", "ask", "limited", "failed"] {
        assert!(f.result(id)["error"].is_string());
        assert_eq!(f.events(id, 0)["events"], json!([]));
    }
}

#[test]
fn newer_schema_refuses_wait_worker_and_startup_without_writing() {
    for wal in [false, true] {
        check_future_database(wal);
    }
}

fn check_future_database(wal: bool) {
    let f = Fixture::new();
    let path = f.state().join("state.sqlite");
    let log = f.state().join("state.sqlite-wal");
    f.sql("CREATE TABLE jobs(id TEXT,team TEXT,status TEXT,updated INTEGER,request TEXT,project TEXT,task TEXT,spec TEXT,result TEXT);
        CREATE TABLE events(seq INTEGER PRIMARY KEY,id TEXT,team TEXT,status TEXT,ms INTEGER);
        INSERT INTO jobs(id,team,status,updated,request) VALUES('future','future','launching',1,'key');
        PRAGMA user_version=1");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    if wal {
        f.sql("PRAGMA journal_mode=WAL");
        // Kill without closing SQLite so version 2 exists only in the WAL.
        drop(f.sqlite_session("PRAGMA user_version=2"));
        assert!(log.metadata().unwrap().len() > 32);
        fs::remove_file(f.state().join("state.sqlite-shm")).unwrap();
    } else {
        f.sql("PRAGMA user_version=2");
    }
    let before = fs::read(&path).unwrap();
    let before_log = fs::read(&log).ok();
    for args in [
        &["worker", "future"][..],
        &["wait", "--id", "future", "--json", "--timeout", "0"],
        &["run"],
    ] {
        let out = f.service(args).output().unwrap();
        assert!(fs::read(&path).unwrap() == before, "{args:?}");
        assert!(fs::read(&log).ok() == before_log, "{args:?}");
        assert!(!out.status.success(), "{args:?}");
    }
}

#[test]
fn coordinator_question_survives_restart_and_stays_local() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("mode"), "question").unwrap();
    let daemon = f.daemon();
    let id = f.edit("ask");
    assert_eq!(f.terminal(&id), "needs_decision");
    drop(daemon);
    let _again = f.daemon();
    assert_eq!(f.edit("ask"), id);
    assert_eq!(f.terminal(&id), "needs_decision");
    assert_eq!(
        f.remote("status", json!({"id":id}))["status"],
        "needs_decision"
    );
    assert_eq!(
        f.result(&id),
        json!([{"agent":"codex","question":"SECRET?"}])
    );
    fs::write(f.repo().join("mode"), "direct_question").unwrap();
    let direct = f.edit("direct");
    assert_eq!(f.terminal(&direct), "needs_decision");
    assert_eq!(f.result(&direct), f.result(&id));
}

#[test]
fn first_call_after_bind_reconciles_worker_questions() {
    let f = Fixture::new();
    let _daemon = f.daemon();
    f.observed_turn();
    let mut snapshot: Value =
        serde_json::from_str(include_str!("fixtures/0.18.1/team.json")).unwrap();
    snapshot["cwd"] = json!(f.dir());
    snapshot["id"] = json!("cli");
    snapshot["parley_id"] = json!("chat");
    for op in ["stop", "remove"] {
        f.write_snapshot(&snapshot);
        f.sql(
            r#"UPDATE jobs SET status='needs_decision',
            result='[{"agent":"review","question":"Continue test?","_source":"worker"}]';
            UPDATE launches SET workers='disconnected'"#,
        );
        let parallel = op == "stop";
        if parallel {
            f.hook(
                "tok",
                json!({"hook_event_name":"PermissionRequest","tool_use_id":"a","question":"Allow?"}),
            );
        }
        let mut server = Process(
            f.cmd()
                .args(["team", "serve", "--id", "chat"])
                .env("PARLEY_LAUNCH", "tok")
                .env("PARLEY_RUN", "chat")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut replies = BufReader::new(server.0.stdout.take().unwrap());
        let mut send = |method: &str, params: Value| {
            let msg = json!({"jsonrpc":"2.0","id":9,"method":method,"params":params});
            writeln!(server.0.stdin.as_mut().unwrap(), "{msg}").unwrap();
            let mut line = String::new();
            replies.read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        };
        // The MCP handshake must leave the previous server's questions alone.
        assert!(send("ping", json!({}))["result"].is_object());
        assert_eq!(
            f.result("turn").as_array().unwrap().len(),
            if parallel { 2 } else { 1 }
        );
        let reply = send(
            "tools/call",
            json!({"_meta":{"threadId":"cli"},"name":op,"arguments":{"name":"review"}}),
        );
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        if parallel {
            assert_eq!(
                f.result("turn"),
                json!([{"agent":"codex","question":"Allow?"}])
            );
            f.hook(
                "tok",
                json!({"hook_event_name":"PostToolUse","tool_use_id":"a"}),
            );
        }
        assert_eq!(f.events("turn", 0)["status"], "running");
        f.deny(&["result", "turn"]);
        drop(server.0.stdin.take());
        until(|| server.0.try_wait().unwrap().is_some());
    }
}

#[test]
fn observed_agent_question_survives_stop_and_disconnect() {
    let f = Fixture::new();
    let daemon = f.daemon();
    f.observed_turn();
    f.script("codex", include_str!("service_codex.sh"));
    let mut server = Process(
        f.cmd()
            .args(["team", "serve", "--id", "chat", "--read-only"])
            .env("PARLEY_LAUNCH", "tok")
            .env("PARLEY_RUN", "chat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut replies = BufReader::new(server.0.stdout.take().unwrap());
    let mut call = |name: &str, args: Value| {
        let msg = json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"_meta":{"threadId":"cli"},"arguments":args}});
        writeln!(server.0.stdin.as_mut().unwrap(), "{msg}").unwrap();
        let mut line = String::new();
        replies.read_line(&mut line).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["result"]["isError"],
            false,
            "{line}"
        );
    };
    call(
        "spawn",
        json!({"agents":[{"name":"reader","backend":"codex","model":"test-gpt","effort":"high","task":"ask_the_user","persistent":false}]}),
    );
    call("wait", json!({"name":"reader"}));
    f.hook(
        "tok",
        json!({"hook_event_name":"PermissionRequest","tool_use_id":"a","question":"Allow?"}),
    );
    assert_eq!(f.result("turn").as_array().unwrap().len(), 2);
    call("send", json!({"name":"reader","message":"yes"}));
    call("wait", json!({"name":"reader"}));
    assert_eq!(
        f.result("turn"),
        json!([{"agent":"codex","question":"Allow?"}])
    );
    f.hook(
        "tok",
        json!({"hook_event_name":"PermissionDenied","tool_use_id":"a"}),
    );
    assert_eq!(f.events("turn", 0)["status"], "running");
    call("send", json!({"name":"reader","message":"ask_the_user"}));
    call("wait", json!({"name":"reader"}));
    assert_eq!(f.events("turn", 0)["status"], "needs_decision");
    f.hook(
        "tok",
        json!({"hook_event_name":"Stop","last_assistant_message":"done"}),
    );
    drop(server.0.stdin.take());
    until(|| server.0.try_wait().unwrap().is_some());
    f.hook(
        "tok",
        json!({"hook_event_name":"PostToolUse","tool_use_id":"other"}),
    );
    drop(daemon);
    let _again = f.daemon();
    assert_eq!(f.events("turn", 0)["status"], "needs_decision");
    assert_eq!(f.events("turn", 0)["terminal"], false);
    assert_eq!(
        f.result("turn"),
        json!([{"agent":"reader","question":"SECRET?"}])
    );
}

#[test]
fn consultation_and_coordinator_questions_are_published_together() {
    let f = Fixture::coordinator();
    fs::write(f.repo().join("mode"), "combined").unwrap();
    fs::write(f.repo().join("hold"), "").unwrap();
    let daemon = f.daemon();
    let id = f.edit("both");
    until(|| f.repo().join("consulted").exists());
    drop(daemon);
    let _again = f.daemon();
    assert_eq!(f.run(&["status", &id])["status"], "running");
    f.deny(&["result", &id]);
    fs::write(f.repo().join("release"), "").unwrap();
    assert_eq!(f.terminal(&id), "needs_decision");
    assert_eq!(
        f.result(&id),
        json!([
            {"agent":"codex","question":"SECRET_COORDINATOR?"},
            {"agent":"request","question":"SECRET?"}
        ])
    );
    assert_eq!(f.run(&["history"]).as_array().unwrap().len(), 1);
}

#[test]
fn parallel_tool_does_not_answer_another_question() {
    let f = Fixture::new();
    let _daemon = f.daemon();
    f.observed_turn();
    let hook = |body| f.hook("tok", body);
    hook(
        json!({"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_use_id":"a",
        "tool_input":{"questions":[{"question":"First?"},{"question":"Second?"}]}}),
    );
    hook(json!({"hook_event_name":"PreToolUse","tool_name":"Read","tool_use_id":"b"}));
    assert_eq!(f.events("turn", 0)["status"], "needs_decision");
    hook(
        json!({"hook_event_name":"PermissionRequest","tool_name":"Read","tool_use_id":"b","question":"Allow?"}),
    );
    hook(json!({"hook_event_name":"PostToolUse","tool_name":"Read","tool_use_id":"c"}));
    assert_eq!(f.result("turn").as_array().unwrap().len(), 3);
    hook(json!({"hook_event_name":"PostToolUse","tool_name":"AskUserQuestion","tool_use_id":"a"}));
    assert_eq!(
        f.result("turn"),
        json!([{"agent":"codex","question":"Allow?"}])
    );
    hook(
        json!({"hook_event_name":"PostToolUseFailure","tool_name":"Read","tool_use_id":"b","is_interrupt":true}),
    );
    assert_eq!(f.events("turn", 0)["status"], "running");
    f.deny(&["result", "turn"]);
}

#[test]
fn permission_matches_shared_keys_when_tool_id_is_missing() {
    let f = Fixture::new();
    let _daemon = f.daemon();
    f.observed_turn();
    for (request_id, end_id) in [(true, false), (false, true), (false, false)] {
        let mut request = json!({"hook_event_name":"PermissionRequest","tool_name":"Bash",
            "tool_input":{"command":"SECRET_CMD"},"question":"Allow?"});
        if request_id {
            request["tool_use_id"] = json!("a");
        }
        f.hook("tok", request);
        let mut end = json!({"hook_event_name":"PostToolUse","tool_name":"Bash",
            "tool_input":{"command":"SECRET_CMD"}});
        if request_id {
            end["tool_use_id"] = json!("b");
            f.hook("tok", end.clone());
            end.as_object_mut().unwrap().remove("tool_use_id");
        }
        assert_eq!(
            f.result("turn"),
            json!([{"agent":"codex","question":"Allow?"}])
        );
        if end_id {
            end["tool_use_id"] = json!("a");
        }
        f.hook("tok", end);
        assert_eq!(
            f.events("turn", 0)["status"],
            "running",
            "{request_id} / {end_id}"
        );
    }
}

#[test]
fn parallel_permission_without_id_matches_only_its_tool_input() {
    let f = Fixture::new();
    let _daemon = f.daemon();
    f.observed_turn();
    f.hook("tok", json!({"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"SECRET_CMD"}}));
    f.hook("tok", json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"other"},"tool_use_id":"b"}));
    assert_eq!(f.events("turn", 0)["status"], "needs_decision");
    assert!(!f.result("turn").to_string().contains("SECRET_CMD"));
    // An exact ID must win over a second request with identical arguments.
    f.hook("tok", json!({"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"SECRET_CMD"},"tool_use_id":"c","question":"Another?"}));
    f.hook("tok", json!({"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"SECRET_CMD"},"tool_use_id":"d","question":"Third?"}));
    f.hook("tok", json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"SECRET_CMD"}}));
    assert_eq!(f.result("turn").as_array().unwrap().len(), 3);
    f.hook(
        "tok",
        json!({"hook_event_name":"PermissionDenied","tool_use_id":"d"}),
    );
    assert_eq!(f.result("turn").as_array().unwrap().len(), 2);
    f.hook("tok", json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"SECRET_CMD"},"tool_use_id":"c"}));
    assert_eq!(f.events("turn", 0)["status"], "needs_decision");
    f.hook("tok", json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"SECRET_CMD"},"tool_use_id":"a"}));
    assert_eq!(f.events("turn", 0)["status"], "running");
}

#[test]
fn tool_batch_and_terminal_refusal_clear_pending_questions() {
    let f = Fixture::new();
    let _daemon = f.daemon();
    f.observed_turn();
    let hook = |body| f.hook("tok", body);
    hook(json!({"hook_event_name":"PermissionRequest","tool_use_id":"a","question":"A?"}));
    hook(json!({"hook_event_name":"PostToolBatch","tool_calls":[{"tool_use_id":"b"}]}));
    assert_eq!(f.events("turn", 0)["status"], "needs_decision");
    hook(json!({"hook_event_name":"PostToolBatch","tool_calls":[{"tool_use_id":"a"}]}));
    assert_eq!(f.events("turn", 0)["status"], "running");
    hook(json!({"hook_event_name":"PermissionRequest","question":"C?"}));
    hook(json!({"hook_event_name":"Stop","status":"permission_denied"}));
    assert_eq!(f.events("turn", 0)["status"], "denied");
    f.deny(&["result", "turn"]);
}

#[test]
fn late_cancel_preserves_completed_coordinator_answer() {
    let f = Fixture::coordinator();
    // The coordinator has exited, but its process group still holds the lock.
    f.script(
        "codex",
        &include_str!("service_codex.sh").replace("/bin/sleep 4; echo late > late", "/bin/sleep 1"),
    );
    fs::write(f.repo().join("mode"), "lingering").unwrap();
    let _daemon = f.daemon();
    let id = f.edit("late-cancel");
    until(|| {
        let Ok(pid) = fs::read_to_string(f.repo().join("pid")) else {
            return false;
        };
        pid.trim()
            .parse::<i32>()
            .is_ok_and(|pid| unsafe { libc::kill(pid, 0) } == -1)
    });
    assert_eq!(f.run(&["cancel", &id])["status"], "cancelling");
    assert_eq!(f.terminal(&id), "coordinator_finished");
    assert_eq!(f.result(&id)[0]["answer"], "SECRET_RESULT");
}

#[test]
fn busy_cancel_check_keeps_running_agents() {
    let f = Fixture::new();
    let daemon = f.daemon();
    let lock = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(f.state().join("runner.lock"))
        .unwrap();
    lock.lock().unwrap();
    let job = f.run(&["submit", "demo", "audit", "busy"]);
    let id = job["id"].as_str().unwrap();
    drop(daemon);
    drop(lock);
    // In WAL a normal writer does not block SELECT. Use rollback mode to
    // force a real SQLITE_BUSY on the already running worker's read.
    f.sql("PRAGMA journal_mode=DELETE; UPDATE jobs SET status='launching'");
    f.script(
        "codex",
        r#"echo start >> calls
n=0
while ! test -f release; do /bin/sleep 0.05; n=$((n+1)); test "$n" -lt 200; done
echo '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}'
echo '{"type":"turn.completed"}'"#,
    );
    let mut worker = Process(f.service(&["worker", id]).spawn().unwrap());
    until(|| f.dir().join("calls").exists());
    let blocker = f.sqlite_session("BEGIN EXCLUSIVE");
    std::thread::sleep(Duration::from_millis(1500));
    drop(blocker);
    fs::write(f.dir().join("release"), "").unwrap();
    until(|| worker.0.try_wait().unwrap().is_some());
    let _daemon = f.daemon();
    assert_eq!(f.terminal(id), "done");
    assert_eq!(f.result(id)[0]["answer"], "ok");
    assert_eq!(
        fs::read_to_string(f.dir().join("calls")).unwrap(),
        "start\n"
    );
}

#[test]
fn resumed_worker_question_survives_new_hook_token_until_next_turn() {
    let f = Fixture::new();
    let _daemon = f.daemon();
    f.observed_turn();
    // A previous Parley instance stored just agent and question.
    f.sql(r#"UPDATE jobs SET status='needs_decision', result='[{"agent":"reader","question":"Continue?"}]';
             UPDATE launches SET workers='disconnected'"#);
    f.write_snapshot(&json!({"version":1,"id":"cli","parley_id":"chat","coordinator":"codex","cwd":f.dir(),"jobs":[]}));
    f.script("codex", r#"echo "$PARLEY_LAUNCH" > launched"#);
    assert!(
        f.cmd()
            .args(["resume", "chat", "--no-monitor"])
            .status()
            .unwrap()
            .success()
    );
    let token = fs::read_to_string(f.dir().join("launched")).unwrap();
    let token = token.trim();
    f.hook(
        token,
        json!({"hook_event_name":"PostToolUse","tool_use_id":"other"}),
    );
    assert_eq!(f.events("turn", 0)["status"], "needs_decision");
    f.sql("UPDATE launches SET workers='idle'");
    f.hook(
        token,
        json!({"hook_event_name":"Stop","last_assistant_message":"done"}),
    );
    assert_eq!(f.result("turn")[0]["question"], "Continue?");
    f.hook(
        token,
        json!({"hook_event_name":"UserPromptSubmit","turn_id":"two"}),
    );
    assert_eq!(f.events("turn", 0)["status"], "superseded");
    assert_eq!(f.events("chat", 0)["status"], "running");
}
