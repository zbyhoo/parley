//! The list of saved sessions and the choice of one, with fake CLIs only.
mod common;
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const CODEX: &str = "01a2bd00-0660-7e31-90e5-bb3a2cb65059";

fn parley(d: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.current_dir(d)
        .env_clear()
        .env("PATH", d)
        .env("NO_COLOR", "1")
        .env("HOME", common::home(d));
    cmd
}

fn output(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn list(d: &Path) -> String {
    output(parley(d).arg("sessions"))
}

fn put(path: PathBuf, text: impl AsRef<[u8]>) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())
        .unwrap();
    fs::write(&path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

/// A team without agents whose file was saved right now.
fn team(d: &Path, host: &str, native: &str, id: &str, extra: Value) {
    let mut data = json!({"version":1,"id":native,"parley_id":id,"coordinator":host,
        "cwd":d.canonicalize().unwrap(),"jobs":[]});
    for (key, value) in extra.as_object().unwrap() {
        data[key] = value.clone();
    }
    let path = format!(".local/state/parley/teams/{native}.json");
    put(d.join(path), data.to_string());
}

fn now() -> u64 {
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    time.unwrap().as_millis() as u64
}

fn iso(ms: u64) -> String {
    let seconds = (ms / 1000) as libc::time_t;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&seconds, &mut t) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    )
}

fn minutes(n: u64) -> u64 {
    now() - n * 60_000 - 5_000
}

/// The directory where a CLI keeps conversations of this project.
fn encoded(d: &Path, pi: bool) -> String {
    let cwd = d.canonicalize().unwrap().to_string_lossy().into_owned();
    if pi {
        format!("--{}--", cwd[1..].replace('/', "-"))
    } else {
        cwd.replace(|c: char| !c.is_ascii_alphanumeric(), "-")
    }
}

fn claude(d: &Path, root: &str, native: &str, title: &str, ms: u64) {
    let lines = [
        json!({"type":"assistant","timestamp":iso(ms),"message":{"role":"assistant","model":"claude-test"}}),
        json!({"type":"ai-title","aiTitle":title,"sessionId":native}),
    ];
    let dir = encoded(d, false);
    put(
        d.join(format!("{root}/projects/{dir}/{native}.jsonl")),
        lines.map(|l| format!("{l}\n")).concat(),
    );
}

#[test]
fn sessions_show_topics_of_every_cli_and_sort_by_the_last_activity() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    // The files are saved in a different order than the last activity.
    team(d, "claude", "claude-1", "team-claude", json!({}));
    team(d, "pi", "pi-1", "team-pi", json!({}));
    team(d, "codex", CODEX, "team-codex", json!({}));
    team(
        d,
        "codex",
        "work",
        "team-work",
        json!({"updated_ms":minutes(2)}),
    );
    claude(d, ".claude", "claude-1", "Temat z Claude", minutes(30));
    put(
        d.join(".codex/session_index.jsonl"),
        format!(
            "{}\nuszkodzony\n{}\n",
            json!({"id":CODEX,"thread_name":"Stary temat"}),
            json!({"id":CODEX,"thread_name":"Temat z Codexa"})
        ),
    );
    // The local date is a part of the path, so try both days around midnight.
    let start = u64::from_str_radix(&CODEX.replace('-', "")[..12], 16).unwrap();
    let day = iso(start)[..10].replace('-', "/");
    put(
        d.join(format!(
            ".codex/sessions/{day}/rollout-2026-12-28T15-13-45-{CODEX}.jsonl"
        )),
        format!(
            "{}\n",
            json!({"type":"event_msg","timestamp":iso(minutes(10)),"payload":{"type":"task_complete"}})
        ),
    );
    put(
        d.join(format!(
            ".pi/agent/sessions/{}/2026-12-28T10-00-00-000Z_pi-1.jsonl",
            encoded(d, true)
        )),
        format!(
            "{}\n{}\n",
            json!({"type":"session_info","name":"Temat z Pi"}),
            json!({"type":"message","timestamp":iso(minutes(20)),"message":{"role":"assistant"}})
        ),
    );
    let text = list(d);
    let rows: Vec<Vec<&str>> = text
        .lines()
        .map(|l| l.trim().split("  ").filter(|s| !s.is_empty()).collect())
        .map(|v: Vec<&str>| v.into_iter().map(str::trim).collect())
        .collect();
    assert_eq!(
        rows,
        [
            ["2 min temu", "bez tematu", "codex", "team-work"],
            ["10 min temu", "Temat z Codexa", "codex", "team-codex"],
            ["20 min temu", "Temat z Pi", "pi", "team-pi"],
            ["30 min temu", "Temat z Claude", "claude", "team-claude"],
        ],
        "{text}"
    );

    // The same data in the directories chosen by the user.
    claude(d, "other", "claude-1", "Inny katalog", minutes(1));
    put(
        d.join("names/session_index.jsonl"),
        json!({"id":CODEX,"thread_name":"Inna nazwa"}).to_string() + "\n",
    );
    let text = output(
        parley(d)
            .arg("sessions")
            .env("CLAUDE_CONFIG_DIR", d.join("other"))
            .env("CODEX_HOME", d.join("names")),
    );
    assert!(text.contains("1 min temu    Inny katalog"), "{text}");
    assert!(text.contains("Inna nazwa") && !text.contains("Temat z Codexa"));

    // Without a terminal the last used session opens.
    for host in ["claude", "codex", "pi"] {
        cli(d, host, r#"printf '%s\n' "$PARLEY_RUN""#);
    }
    assert_eq!(output(parley(d).arg("resume")), "team-work\n");
}

fn cli(d: &Path, name: &str, body: &str) {
    let path = d.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn unreadable_private_and_hostile_conversations_never_break_the_list() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    for (native, id) in [("hostile", "a"), ("damaged", "b"), ("missing", "c")] {
        team(d, "claude", native, id, json!({}));
    }
    team(d, "claude", "secret", "d", json!({"private":true}));
    let title = "x\u{1b}[2J\u{1b}]0;evil\u{7}y\r\nz\u{202e}";
    claude(d, ".claude", "hostile", title, minutes(3));
    claude(d, ".claude", "secret", "Tajny temat", minutes(4));
    let dir = d.join(".claude/projects").join(encoded(d, false));
    fs::write(dir.join("damaged.jsonl"), b"\xff\xfe{\"type\":\n\0\0").unwrap();
    put(d.join(".codex/session_index.jsonl"), b"\xff\n{");
    let text = list(d);
    assert_eq!(text.lines().count(), 4, "{text}");
    assert!(text.contains("  xy z  "), "{text:?}");
    assert!(!text.contains("Tajny") && text.contains("4 min temu    prywatna"));
    assert_eq!(text.matches("bez tematu").count(), 2);
    assert!(text.chars().all(|c| c == '\n' || !c.is_control()));
}

#[test]
fn the_first_question_replaces_a_missing_title() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    team(d, "claude", "chat", "team-a", json!({}));
    team(d, "claude", "secret", "team-b", json!({"private":true}));
    output(parley(d).args(["memory", "enable", "--no-semantic"]));
    let project = fs::read_dir(d.join(".local/state/parley/projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let db = project.join("memory.sqlite");
    put(db.clone(), []);
    let turn = |session: &str, question: &str, ms: u64| {
        let data = json!({"agent":"coordinator","session":session,"question":question,
            "answer":"ok","ts_ms":ms,"duration_ms":1000});
        format!("INSERT INTO turns(team,agent,data) VALUES('t','coordinator','{data}');")
    };
    let sql = [
        "CREATE TABLE turns (id INTEGER PRIMARY KEY AUTOINCREMENT,team TEXT NOT NULL, agent TEXT NOT NULL, data TEXT NOT NULL);".into(),
        "CREATE TABLE pending (team TEXT, native TEXT, turn TEXT, data TEXT NOT NULL, PRIMARY KEY(team,native,turn));".into(),
        turn("other", "Inna rozmowa", minutes(1)),
        turn("chat", "Dlaczego lista\njest pusta?", minutes(50)),
        turn("chat", "Drugie pytanie", minutes(7)),
        turn("secret", "Tajne pytanie", minutes(9)),
        "PRAGMA user_version=1;".into(),
    ]
    .concat();
    output(Command::new("sqlite3").arg("-bail").arg(&db).arg(sql));
    let text = list(d);
    let row = text.lines().find(|l| l.contains("team-a")).unwrap();
    assert!(
        row.contains("7 min temu") && row.contains("Dlaczego lista jest pusta?"),
        "{text}"
    );
    assert!(
        !text.contains("Tajne") && !text.contains("Drugie"),
        "{text}"
    );
    output(parley(d).args(["memory", "disable"]));
    assert!(!list(d).contains("Dlaczego"));
}

#[test]
fn opening_a_team_keeps_its_time_and_marks_it_as_open() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let old = minutes(40);
    team(d, "codex", "a", "team-a", json!({"updated_ms":old}));
    team(d, "codex", "b", "team-b", json!({"updated_ms":minutes(20)}));
    let path = d.join(".local/state/parley/teams/a.json");
    let saved =
        |path: &Path| -> Value { serde_json::from_slice(&fs::read(path).unwrap()).unwrap() };
    let mut server = parley(d)
        .args(["team", "serve", "--session", "a", "--id", "team-a"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut answers = std::io::BufReader::new(server.stdout.take().unwrap());
    let mut call = |name: &str, args: Value| {
        use std::io::BufRead;
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(input, "{call}").unwrap();
        let mut line = String::new();
        answers.read_line(&mut line).unwrap();
        assert!(line.contains(r#""isError":false"#), "{line}");
    };
    call("list", json!({}));
    let text = list(d);
    assert!(
        text.lines().nth(1).unwrap().starts_with("● 40 min temu")
            && text.lines().next().unwrap().starts_with("  20 min temu")
            && text.ends_with("\n● otwarta teraz w innym oknie\n"),
        "{text}"
    );
    assert_eq!(saved(&path)["updated_ms"], old);
    cli(d, "codex", "exit 1");
    call(
        "spawn",
        json!({"agents":[{"name":"editor","backend":"codex","model":"test","effort":"high"}]}),
    );
    assert!(saved(&path)["updated_ms"].as_u64().unwrap() > old);
    assert!(list(d).starts_with("● przed chwilą"));
    drop(input);
    server.wait().unwrap();
    assert!(!list(d).contains('●'));
}

/// Opens a team and closes it without any work.
fn reopen(d: &Path, host: &str, native: &str, id: &str) {
    let chat = match host {
        "codex" => vec!["--session", native],
        _ => vec!["--coordinator", host, native],
    };
    let status = parley(d)
        .args(["team", "serve"])
        .args(chat)
        .args(["--id", id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
}

fn saved_at(d: &Path, native: &str, ms: u64) {
    let path = d.join(format!(".local/state/parley/teams/{native}.json"));
    let time = SystemTime::UNIX_EPOCH + Duration::from_millis(ms);
    fs::File::open(path).unwrap().set_modified(time).unwrap();
}

#[test]
fn opening_an_old_team_without_any_other_time_keeps_its_place() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    team(d, "codex", "a", "team-a", json!({}));
    saved_at(d, "a", minutes(40));
    team(d, "codex", "b", "team-b", json!({"updated_ms":minutes(20)}));
    let before = list(d);
    assert!(before.lines().nth(1).unwrap().contains("40 min temu"));
    for _ in 0..2 {
        reopen(d, "codex", "a", "team-a");
        let file = d.join(".local/state/parley/teams/a.json");
        let data: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        // The field proves that the file was written again.
        assert_eq!(data.get("updated_ms"), Some(&Value::Null));
        assert_eq!(list(d), before);
    }
}

#[test]
fn later_work_of_agents_in_old_teams_counts_more_than_the_manager() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    output(parley(d).args(["memory", "enable", "--no-semantic"]));
    let projects = fs::read_dir(d.join(".local/state/parley/projects"));
    let key = projects.unwrap().next().unwrap().unwrap().file_name();
    let event = |id: u64, agent: Value, ms: u64| {
        json!({"event":{"id":id,"ts_ms":ms,"agent":agent,"turn":1,"kind":"result",
            "code":"completed","summary":"","hint":"","may_have_changed_files":false}})
    };
    let pending = [
        event(1, json!("editor"), minutes(15)),
        event(2, Value::Null, minutes(3)),
    ];
    let events = json!({"events":{"next_id":3,"next_turn":2,"pending":pending}});
    team(d, "claude", "log", "team-log", json!({}));
    team(d, "claude", "queue", "team-queue", events);
    team(d, "claude", "chat", "team-chat", json!({}));
    let row = |agent: Value, event: &str, chat: &str, n: u64| json!({"agent":agent,"event":event,"coordinator_session_id":chat,"ts_ms":minutes(n)});
    for (name, rows) in [
        (
            "team-log",
            vec![
                row(json!("editor"), "turn_finished", "log", 10),
                row(json!("editor"), "turn_finished", "other", 5),
                row(Value::Null, "team_resumed", "log", 2),
                row(json!("editor"), "agent_restored", "log", 2),
            ],
        ),
        (
            "team-chat",
            vec![row(json!("editor"), "turn_finished", "chat", 50)],
        ),
    ] {
        let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
        let dir = d.join(".local/state/parley/logs").join(&key);
        put(dir.join(format!("{name}.jsonl")), text);
    }
    for native in ["log", "queue", "chat"] {
        claude(d, ".claude", native, "Temat", minutes(30));
    }
    let text = list(d);
    let rows: Vec<_> = text
        .lines()
        .map(|l| {
            let words: Vec<_> = l.split_whitespace().collect();
            (words[0], *words.last().unwrap())
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("10", "team-log"),
            ("15", "team-queue"),
            ("30", "team-chat")
        ],
        "{text}"
    );
    for native in ["queue", "chat", "log"] {
        reopen(d, "claude", native, &format!("team-{native}"));
    }
    assert_eq!(list(d), text);
}

#[test]
fn unusual_files_neither_block_nor_hide_the_list() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    team(d, "codex", "a", "team-a", json!({}));
    team(d, "codex", "huge", "team-huge", json!({}));
    let teams = d.join(".local/state/parley/teams");
    let huge = fs::OpenOptions::new()
        .write(true)
        .open(teams.join("huge.json"));
    huge.unwrap().set_len(1 << 40).unwrap();
    let fifo = std::ffi::CString::new(teams.join("a.lock").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let mut child = parley(d)
        .arg("sessions")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the list is blocked");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut text = String::new();
    child.stdout.unwrap().read_to_string(&mut text).unwrap();
    assert!(text.contains("team-a") && !text.contains("huge") && !text.contains('●'));
}

struct Screen(Child, fs::File);

impl Screen {
    fn resume(d: &Path, args: &[&str]) -> Self {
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
        let child = parley(d)
            .arg("resume")
            .args(args)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave)
            .spawn()
            .unwrap();
        Self(child, master)
    }

    fn send(&mut self, keys: &[u8]) {
        self.1.write_all(keys).unwrap();
    }

    fn until(&mut self, expected: &str) -> String {
        let mut fd = libc::pollfd {
            fd: self.1.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let mut output = vec![];
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !String::from_utf8_lossy(&output).contains(expected) {
            if unsafe { libc::poll(&mut fd, 1, 100) } > 0 {
                let mut buf = [0; 8192];
                let n = self.1.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                output.extend_from_slice(&buf[..n]);
            }
        }
        let text = String::from_utf8_lossy(&output).into_owned();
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
fn resume_lets_the_user_choose_or_leave() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"echo "opened=$PARLEY_RUN""#);
    for (n, name) in ["one", "two", "three"].iter().enumerate() {
        let updated = json!({"updated_ms":minutes(5 * n as u64 + 5)});
        team(d, "codex", name, &format!("team-{name}"), updated);
    }
    for (keys, expected) in [
        (&b"\r"[..], "team-one"),
        (b"\x1b[B\r", "team-two"),
        (b"3\r", "team-three"),
        (b"\x1b[B\x1b[B\x1b[A\r", "team-two"),
    ] {
        let mut screen = Screen::resume(d, &["--no-monitor"]);
        let first = screen.until("Esc wyjście");
        assert!(first.contains("Wybierz sesję") && first.contains("5 min temu"));
        screen.send(keys);
        screen.until(&format!("opened={expected}\r\n"));
        assert!(screen.0.wait().unwrap().success());
    }
    for keys in [&b"\x1b"[..], b"q", b"\x03"] {
        let mut screen = Screen::resume(d, &["--no-monitor"]);
        screen.until("Esc wyjście");
        screen.send(keys);
        let rest = screen.until("\x1b[?1049l");
        assert!(screen.0.wait().unwrap().success());
        assert!(!rest.contains("opened"), "{rest}");
    }

    // A session held by another window stays on the list.
    let lock = fs::File::create(d.join(".local/state/parley/teams/one.lock")).unwrap();
    lock.lock().unwrap();
    let mut screen = Screen::resume(d, &["--no-monitor"]);
    screen.until("Esc wyjście");
    screen.send(b"\r");
    screen.until("otwarta w innym oknie.");
    screen.send(b"2\r");
    screen.until("opened=team-two");
    drop(screen);
    drop(lock);

    // An ID opens its session without the list, and so does the only one.
    Screen::resume(d, &["team-three", "--no-monitor"]).until("opened=team-three");
    for name in ["one", "three"] {
        fs::remove_file(d.join(format!(".local/state/parley/teams/{name}.json"))).unwrap();
    }
    let text = Screen::resume(d, &["--no-monitor"]).until("opened=team-two");
    assert!(!text.contains("Wybierz"), "{text}");
}
