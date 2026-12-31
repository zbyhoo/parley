//! Monitor input and the statistics shared with agents. No network or model access.
mod common;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

fn script(dir: &Path, name: &str, body: &str) {
    let file = dir.join(name);
    fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
}

fn parley(dir: &Path) -> Command {
    if !dir.join("curl").exists() {
        script(dir, "curl", "exit 1");
    }
    let mut c = Command::new(env!("CARGO_BIN_EXE_parley"));
    c.current_dir(dir)
        .env_clear()
        .env("HOME", common::home(dir))
        .env("PATH", format!("{}:/bin:/usr/bin", dir.display()));
    c
}

struct Client(Child, BufReader<ChildStdout>);

impl Client {
    fn new(dir: &Path, id: &str, variable: (&str, &str)) -> Self {
        Self::start(parley(dir).env(variable.0, variable.1), id)
    }

    fn start(cmd: &mut Command, id: &str) -> Self {
        let mut child = cmd
            .args(["team", "serve", "--id", id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self(child, out);
        client.request("initialize", json!({}));
        client
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let request = json!({"id":1,"method":method,"params":params});
        writeln!(self.0.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        self.1.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].take()
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        let out = self.request("tools/call", json!({"name":name,"arguments":args}));
        assert_ne!(out["isError"], true, "{out}");
        serde_json::from_str(out["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn work(&mut self) {
        self.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":"pi","model":"test","effort":"high","task":"work"}]}),
        );
        assert_eq!(self.call("wait", json!({"name":"a"}))["status"], "done");
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

fn monitor_dir(d: &Path) -> std::path::PathBuf {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    d.canonicalize().unwrap().hash(&mut hash);
    let uid = unsafe { libc::geteuid() };
    format!("/tmp/parley-team-{uid}-{:016x}", hash.finish()).into()
}

#[test]
fn private_server_with_matching_run_id_is_invisible_to_peers_and_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    script(
        d,
        "pi",
        r#"cat > "$HOME/prompt"
echo '{"type":"session","id":"fixture"}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}]}}'"#,
    );
    assert!(
        parley(d)
            .args(["memory", "enable", "--no-semantic"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut peer = Client::new(d, "open", ("PARLEY_RUN", "open"));
    let mut private = Client::start(
        parley(d)
            .env("PARLEY_RUN", "hidden")
            .env("PARLEY_PRIVATE", "1"),
        "hidden",
    );
    private.work();
    let snapshot = monitor_dir(d).join(format!("{}.json", private.0.id()));
    let board: Value = serde_json::from_slice(&fs::read(snapshot).unwrap()).unwrap();
    assert_eq!(board["private"], true);
    assert_eq!(board["shared"], false);
    assert_eq!(
        peer.call("activity", json!({"session":"hidden"}))["teams"],
        json!([])
    );
    assert_eq!(peer.call("memory_recent", json!({})), json!([]));
    assert!(
        !fs::read_to_string(d.join("prompt"))
            .unwrap()
            .contains("Parley project activity")
    );
    assert_eq!(peer.call("stats", json!({})), json!([]));
    let denied = peer.request(
        "tools/call",
        json!({"name":"message","arguments":{"session":"hidden","message":"ping"}}),
    );
    assert_eq!(denied["isError"], true);
    peer.work();
    assert_eq!(peer.call("memory_recent", json!({}))[0]["team"], "open");
}

#[test]
fn stats_for_agents_skip_private_sessions_and_unknown_visibility() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    script(
        d,
        "pi",
        r#"echo '{"type":"session","id":"fixture"}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}],"usage":{"input":70,"output":15}}}'"#,
    );
    let mut shared = Client::new(d, "open", ("PARLEY_RUN", "open"));
    let mut private = Client::new(d, "hidden", ("PARLEY_PRIVATE", "1"));
    private.work();
    assert_eq!(shared.call("stats", json!({})), json!([]));
    shared.work();

    // Journals of earlier versions do not say who may see them.
    let logs = d.join(".local/state/parley/logs");
    let project = fs::read_dir(logs).unwrap().next().unwrap().unwrap().path();
    let old = project.join("old.jsonl");
    let turn = json!({"event":"turn_finished","team_id":"old","agent":"a","backend":"pi",
        "model":"test","effort":"high","status":"done"});
    fs::write(&old, format!("{turn}\n")).unwrap();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o600)).unwrap();

    let turns = |rows: &Value| -> u64 {
        let rows = rows.as_array().unwrap().iter();
        rows.map(|r| r["turns"].as_u64().unwrap()).sum()
    };
    assert_eq!(turns(&shared.call("stats", json!({}))), 1);
    // The user still sees the whole project.
    let out = parley(d).args(["stats", "--json"]).output().unwrap();
    assert!(out.status.success());
    assert_eq!(turns(&serde_json::from_slice(&out.stdout).unwrap()), 3);
}

#[test]
fn history_under_umask_002_accepts_group_writable_parents_but_rejects_group_writable_parley() {
    use std::os::unix::process::CommandExt;

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    assert!(
        Command::new("sh")
            .current_dir(home)
            .args(["-c", "umask 002 && mkdir -p .local/state"])
            .status()
            .unwrap()
            .success()
    );
    let mode = |p: &str| fs::metadata(home.join(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(".local"), 0o775);
    assert_eq!(mode(".local/state"), 0o775);

    let mut serve = parley(home);
    serve.env("PARLEY_RUN", "open");
    unsafe {
        serve.pre_exec(|| {
            libc::umask(0o002);
            Ok(())
        });
    }
    let mut client = Client::start(&mut serve, "open");
    let reply = client.request(
        "tools/call",
        json!({
            "name":"list","arguments":{},"_meta":{"threadId":"native"}
        }),
    );
    assert_ne!(reply["isError"], true, "{reply}");
    drop(client);
    assert_eq!(mode(".local/state/parley"), 0o700);
    assert_eq!(mode(".local/state/parley/teams"), 0o700);

    let history = || {
        let out = parley(home)
            .env("PARLEY_MONITOR_DIRS", "")
            .args(["monitor", "--history", "--once"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let text = history();
    assert!(
        text.contains("#open") && !text.contains("niepełne dane"),
        "{text}"
    );
    let root = home.join(".local/state/parley");
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let text = history();
    assert!(
        text.contains("#open") && !text.contains("niepełne dane"),
        "{text}"
    );
    fs::set_permissions(&root, fs::Permissions::from_mode(0o775)).unwrap();
    let text = history();
    assert!(
        !text.contains("#open") && text.contains("niepełne dane"),
        "{text}"
    );

    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let state = home.join(".local/state");
    fs::rename(&state, home.join(".local/moved")).unwrap();
    std::os::unix::fs::symlink("moved", state).unwrap();
    let text = history();
    assert!(
        !text.contains("#open") && text.contains("niepełne dane"),
        "{text}"
    );
}

#[test]
fn plain_global_list_skips_legacy_labels_and_private_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let teams = d.join(".local/state/parley/teams");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&teams)
        .unwrap();
    let cwd = d.canonicalize().unwrap();
    for (id, private, group) in [("open", false, "recenzenci"), ("closed", true, "CANARY")] {
        let team = json!({"version":1,"id":id,"parley_id":id,"cwd":cwd,"private":private,"jobs":[
            {"profile":{"name":"CANARY1","backend":"pi","group":group,"role":"CANARY"},
             "info":{"status":"done","question":true},"activity":{"task":"CANARY"}},
            {"profile":{"name":"CANARY2","backend":"pi","group":"CANARY","parent":"CANARY1"},
             "info":{"status":"failed","code":"usage_limit","error":"CANARY"}},
            {"profile":{"name":"CANARY3","backend":"pi"},"info":{"status":"idle"}}]});
        let file = teams.join(format!("{id}.json"));
        fs::write(&file, team.to_string()).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let out = parley(d)
        .env("PARLEY_MONITOR_DIRS", "")
        .args(["monitor", "--history", "--once"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("PARLEY · historia · 1\n"), "{text}");
    assert!(
        text.contains("#open") && !text.contains("#closed"),
        "{text}"
    );
    assert!(!text.contains("Grupa "));
    let alert = "  Uwaga · wyczerpany limit użycia 1\n";
    assert_eq!(text.matches(alert).count(), 1, "{text}");
    assert!(!text.contains("CANARY"), "{text}");
}

#[test]
fn a_repeated_operation_is_visible_in_both_plain_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    script(
        d,
        "pi",
        r#"echo '{"type":"session","id":"fixture"}'
for n in 1 2 3 4; do
echo '{"type":"tool_execution_start","toolCallId":"'$n'","toolName":"read","args":{"path":"CANARY"}}'
echo '{"type":"tool_execution_end","toolCallId":"'$n'","result":"CANARY"}'
done
exec sleep 15"#,
    );
    let mut client = Client::new(d, "open", ("PARLEY_RUN", "open"));
    client.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"pi","model":"test","effort":"high","task":"work"}]}),
    );
    let list = |args: &[&str]| {
        let out = parley(d)
            .env("PARLEY_MONITOR_DIRS", d)
            .arg("monitor")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut local = String::new();
    while Instant::now() < deadline && !local.contains("możliwa pętla ×4") {
        std::thread::sleep(Duration::from_millis(50));
        local = list(&["--local", "--once"]);
    }
    assert!(local.contains("⚠ możliwa pętla ×4"), "{local}");
    let global = list(&["--once"]);
    assert!(global.contains("  Uwaga · możliwa pętla 1\n"), "{global}");
    assert!(!global.contains("CANARY"), "{global}");
}

struct Screen(Child, fs::File);

impl Screen {
    fn open(dir: &Path, args: &[&str]) -> Self {
        Self::start(parley(dir).env("NO_COLOR", "1"), args)
    }

    fn start(command: &mut Command, args: &[&str]) -> Self {
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: 12,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        assert_eq!(opened, 0);
        let master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        let child = command
            .arg("monitor")
            .args(args)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave)
            .spawn()
            .unwrap();
        // The command keeps its copy of the terminal open.
        command.stdin(Stdio::null()).stdout(Stdio::null());
        Self(child, master)
    }

    fn send(&mut self, keys: &[u8]) {
        self.1.write_all(keys).unwrap();
    }

    /// Everything painted since the previous call, up to the expected text.
    fn until(&mut self, expected: &str) -> String {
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
                // Nothing more comes from a finished plain list.
                let n = self.1.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                output.extend_from_slice(&buf[..n]);
            } else if String::from_utf8_lossy(&output).contains(expected) {
                break;
            }
        }
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains(expected), "missing {expected} in {text:?}");
        text
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn private_sessions_are_only_in_the_interactive_terminal_of_the_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    script(
        d,
        "pi",
        r#"echo '{"type":"session","id":"fixture"}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}],"usage":{"input":70,"output":15}}}'"#,
    );
    let mut shared = Client::new(d, "open", ("PARLEY_RUN", "open"));
    let mut private = Client::start(
        parley(d)
            .env("PARLEY_RUN", "hidden")
            .env("PARLEY_PRIVATE", "1"),
        "hidden",
    );
    for (client, name) in [(&mut shared, "Public"), (&mut private, "Secret")] {
        client.call(
            "spawn",
            json!({"agents":[{"name":name,"group":format!("Group{name}"),"backend":"pi","model":"test",
                "effort":"high","task":format!("Task{name} token=CANARY")}]}),
        );
        assert_eq!(client.call("wait", json!({"name":name}))["status"], "done");
    }
    // The snapshot is complete once the owner can see it.
    let mut view = Screen::open(d, &["hidden"]);
    view.until("Secret");
    view.send(b"q");
    assert!(view.0.wait().unwrap().success());

    let list = |args: &[&str]| {
        let out = parley(d)
            .env("PARLEY_MONITOR_DIRS", d)
            .arg("monitor")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !list(&["--all", "--once"]).contains("TaskPublic") {
        std::thread::sleep(Duration::from_millis(50));
    }
    for args in [
        &["--local", "--once"][..],
        &["--all", "--once"],
        &["--local"],
        &["--all"],
    ] {
        let text = list(args);
        assert!(!text.contains("GroupPublic"), "{text}");
        assert!(text.contains("TaskPublic [ukryto]"), "{text}");
        for hidden in ["Secret", "hidden", "CANARY"] {
            assert!(!text.contains(hidden), "{args:?}: {text}");
        }
    }
    // The same answer as for a session that does not exist.
    let missing = list(&["missing", "--once"]).replace("missing", "hidden");
    assert!(missing.contains("Brak aktywnej sesji hidden"));
    assert_eq!(list(&["hidden", "--once"]), missing);
    assert_eq!(list(&["hidden"]), missing);
    for role in ["PARLEY_WORKER", "PARLEY_COORDINATOR"] {
        let mut view = Screen::start(parley(d).env(role, "1"), &["hidden"]);
        let text = view.until("Brak aktywnej sesji hidden");
        assert!(!text.contains("Secret") && !text.contains('\x1b'), "{text}");
        assert!(view.0.wait().unwrap().success());
    }

    let global = |args: &[&str]| {
        let text = list(args);
        assert!(text.contains("#open"), "{args:?}: {text}");
        for hidden in ["Secret", "hidden", "CANARY"] {
            assert!(!text.contains(hidden), "{args:?}: {text}");
        }
    };
    let owner = |args: &[&str]| {
        let mut view = Screen::start(
            parley(d).env("NO_COLOR", "1").env("PARLEY_MONITOR_DIRS", d),
            args,
        );
        view.until("hidden");
        view.send(b"q");
        assert!(view.0.wait().unwrap().success());
    };
    for args in [
        &["--once"][..],
        &[],
        &["--history", "--once"],
        &["--history"],
    ] {
        global(args);
    }
    owner(&[]);
    // Only the journals are left. They also say which session was private.
    drop(private);
    drop(shared);
    global(&["--history", "--once"]);
    global(&["--history"]);
    owner(&["--history"]);
}

#[test]
fn old_markers_do_not_expose_private_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let servers = ["job", "hidden"].map(|id| Client::new(d, id, ("PARLEY_PRIVATE", "1")));
    let dir = monitor_dir(d);
    let deadline = Instant::now() + Duration::from_secs(5);
    for server in &servers {
        while !dir.join(format!("{}.json", server.0.id())).exists() {
            assert!(Instant::now() < deadline, "no snapshot");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let pid = std::process::id();
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let publish = |kind: &str, body: &Value| {
        let file = dir.join(format!("{pid}.{kind}"));
        fs::write(&file, body.to_string()).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        file
    };
    let list = |args: &[&str]| {
        let out = parley(d)
            .env("PARLEY_MONITOR_DIRS", d)
            .arg("monitor")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let missing = |id: &str| list(&["missing", "--once"]).replace("missing", id);
    assert_eq!(list(&["job", "--once"]), missing("job"));

    let mut marker = json!({"root":"codex","id":"job","pid":pid,"start":start,"private":true});
    publish("host", &marker);
    assert_eq!(list(&["job", "--once"]), missing("job"));
    marker["root"] = json!("service-codex");
    let host = publish("host", &marker);
    assert_eq!(list(&["job", "--once"]), missing("job"));
    for args in [&["--all", "--once"][..], &["--once"]] {
        let text = list(args);
        assert!(
            !text.contains("#job") && !text.contains("#hidden"),
            "{text}"
        );
    }
    assert_eq!(list(&["hidden", "--once"]), missing("hidden"));
    fs::remove_file(host).unwrap();

    // A server of an earlier version does not say whether it is private.
    let mut old =
        json!({"root":"Codex · MCP","id":"old","pid":pid,"start":start,"agents":[],"shared":true});
    let mut peer = Client::new(d, "open", ("PARLEY_RUN", "open"));
    publish("json", &old);
    assert_eq!(
        peer.call("activity", json!({"session":"old"}))["teams"],
        json!([])
    );
    for args in [&["--once"][..], &[], &["--history", "--once"]] {
        let text = list(args);
        assert!(
            !text.contains("#old") && !text.contains("#hidden"),
            "{text}"
        );
    }
    assert_eq!(list(&["old", "--once"]), missing("old"));
    let mut view = Screen::start(
        parley(d).env("NO_COLOR", "1").env("PARLEY_MONITOR_DIRS", d),
        &[],
    );
    view.until("old");
    view.send(b"q");
    assert!(view.0.wait().unwrap().success());
    old["private"] = json!(true);
    publish("json", &old);
    assert_eq!(
        peer.call("activity", json!({"session":"old"}))["teams"],
        json!([])
    );
    old["private"] = json!(false);
    let file = publish("json", &old);
    assert_eq!(
        peer.call("activity", json!({"session":"old"}))["teams"][0]["team"],
        "old"
    );
    assert!(list(&["--once"]).contains("#old"));
    assert!(list(&["old", "--once"]).contains("Codex · MCP  #old"));
    fs::remove_file(file).unwrap();
}

#[test]
fn a_damaged_old_journal_is_listed_without_its_content() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let project = d.join(".local/state/parley/logs/1234567890abcdef");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&project)
        .unwrap();
    let log = project.join("older.jsonl");
    let text = "{\"event\":\"team_closed\",\"ts_ms\":1000,\"role\":\"SECRET\"}\n{";
    fs::write(&log, text).unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&log, project.join("linked.jsonl")).unwrap();
    let out = parley(d)
        .env("PARLEY_MONITOR_DIRS", d)
        .args(["monitor", "--history", "--once"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains("older"), "{shown}");
    assert!(
        !shown.contains("linked") && !shown.contains("SECRET"),
        "{shown}"
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), text);
}

#[test]
fn delete_and_page_up_in_pieces_do_not_switch_local_views() {
    let tmp = tempfile::tempdir().unwrap();
    let mut view = Screen::open(tmp.path(), &["--local"]);
    view.until("Czekam na zespół");
    // The digit of each sequence is also a shortcut of the unwanted view.
    for (start, unwanted, next, expected) in [
        (&b"\x1b[3"[..], "Ostatnie operacje", b"2", "Sesje projektu"),
        (
            &b"\x1b[5"[..],
            "historia projektu",
            b"3",
            "Ostatnie operacje",
        ),
    ] {
        view.send(start);
        // Longer than the monitor waits for more input.
        std::thread::sleep(Duration::from_millis(400));
        view.send(b"~");
        std::thread::sleep(Duration::from_millis(400));
        view.send(next);
        let text = view.until(expected);
        assert!(!text.contains(unwanted), "{text:?}");
    }
    view.send(b"q");
    assert!(view.0.wait().unwrap().success());
}

#[test]
fn working_agent_animates_in_tree_while_done_stays_static_and_keys_stay_responsive() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    script(
        d,
        "pi",
        r#"echo '{"type":"session","id":"fixture"}'
if grep -q "STAY_RUNNING" /dev/stdin 2>/dev/null; then
    exec sleep 30
fi
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}],"usage":{"input":40,"output":10}}}'"#,
    );
    let mut client = Client::new(d, "anim", ("PARLEY_RUN", "anim"));
    client.call(
        "spawn",
        json!({"agents":[
            {"name":"busy","backend":"pi","model":"test","effort":"high","task":"STAY_RUNNING work"},
            {"name":"ready","backend":"pi","model":"test","effort":"high","task":"quick work"}
        ]}),
    );
    assert_eq!(
        client.call("wait", json!({"name":"ready"}))["status"],
        "done"
    );

    let mut view = Screen::open(d, &["--local"]);
    let initial = view.until("ready");
    assert!(
        initial.contains("busy") && initial.contains('✓'),
        "{initial:?}"
    );

    // Collect animation output for ~650 ms; expect multiple distinct braille frames
    // and zero ANSI color codes because Screen::open sets NO_COLOR=1.
    let mut fd = libc::pollfd {
        fd: view.1.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let mut stream = initial;
    let until = Instant::now() + Duration::from_millis(650);
    while Instant::now() < until {
        if unsafe { libc::poll(&mut fd, 1, 50) } > 0 {
            let mut buf = [0; 4096];
            let n = view.1.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            stream.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    }
    let braille = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let distinct = braille.iter().filter(|&&c| stream.contains(c)).count();
    assert!(
        distinct >= 3,
        "expected >=3 spinner frames in PTY output, saw {distinct}: {stream:?}"
    );
    assert!(
        !stream.contains("\x1b[0;3"),
        "NO_COLOR must suppress ANSI colors during animation: {stream:?}"
    );

    // Keys respond immediately while animating: move selection and open/close details, then quit.
    view.send(b"j\r");
    let expanded = view.until("drzewo");
    assert!(expanded.contains("ready"), "{expanded:?}");
    view.send(b"q");
    assert!(view.0.wait().unwrap().success());
}
