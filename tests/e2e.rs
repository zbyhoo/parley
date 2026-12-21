//! Testy end-to-end prawdziwej binarki `parley` (PTY + plikowa skrzynka + CLI).

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::process::Child;
use tungstenite::Message;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_parley")
}

fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut cond: F) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn run_parley(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .current_dir(dir)
        .env("HOME", dir) // Even a rejected duplicate launch can refresh global skills.
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .output()
        .expect("run parley")
}

fn agent(dir: &Path, binary: &str, name: &str, script: &str) -> Command {
    let path = dir.join(binary);
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = Command::new(bin());
    cmd.args(["--as", name])
        .arg(path)
        .current_dir(dir)
        .env("HOME", dir)
        .env("PARLEY_QUIET", "1")
        .env_remove("HERDR_ENV")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .env_remove("PARLEY_NO_SKILL")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    cmd
}

fn read_file(dir: &Path, file: &str) -> String {
    let path = dir.join(file);
    assert!(
        wait_until(Duration::from_secs(4), || fs::metadata(&path)
            .is_ok_and(|m| m.len() > 0)),
        "missing {file}"
    );
    fs::read_to_string(path).unwrap()
}

fn finish_draft(mut peer: Child, dir: &Path) {
    assert!(
        !dir.join("input").exists(),
        "Parley submitted an unfinished draft"
    );
    peer.stdin
        .take()
        .unwrap()
        .write_all(b" finished\n")
        .unwrap();
    assert_eq!(read_file(dir, "input"), "draft finished");
    assert!(wait_until(Duration::from_secs(3), || peer
        .try_wait()
        .unwrap()
        .is_some()));
    assert!(peer.wait().unwrap().success());
    let after = run_parley(dir, &["peers", "--project"]);
    assert!(String::from_utf8_lossy(&after.stdout).contains("no peers connected"));
}

#[test]
fn peer_commands_require_a_live_session_or_explicit_external_action() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join(".parley");
    let peer = parley::mailbox::register(&state, "claude", None).unwrap();
    let subdir = tmp.path().join("subdir");
    fs::create_dir(&subdir).unwrap();

    for args in [
        &["peers"][..],
        &["send", "claude", "unexpected"],
        &["send", "all", "unexpected"],
        &["rename", "unexpected"],
    ] {
        let out = run_parley(&subdir, args);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("no Parley session"));
        for (dir, token) in [
            (Some(&state), None),
            (None, Some(peer.token())),
            (Some(&state), Some("p-stale")),
        ] {
            let mut cmd = Command::new(bin());
            cmd.current_dir(&subdir).args(args).env_remove("PARLEY_DIR").env_remove("PARLEY_SELF");
            if let Some(dir) = dir {
                cmd.env("PARLEY_DIR", dir);
            }
            if let Some(token) = token {
                cmd.env("PARLEY_SELF", token);
            }
            let out = cmd.output().unwrap();
            assert!(!out.status.success());
            assert!(out.stdout.is_empty());
        }
    }
    assert!(!run_parley(&subdir, &["send", "--from", "", "all", "unexpected"]).status.success());
    assert!(!state.join("timeline.jsonl").exists());
    assert!(fs::read_dir(peer.peer_dir().join("inbox")).unwrap().next().is_none());
    let peers = run_parley(&subdir, &["peers", "--project"]);
    assert_eq!(String::from_utf8(peers.stdout).unwrap(), "claude (claude)\n");
    let sent = run_parley(&subdir, &["send", "--from", "user", "claude", "manual"]);
    assert!(sent.status.success());
    assert!(read_file(&state, "timeline.jsonl").contains(r#""from":"user""#));
}

#[test]
fn wrapper_and_install_skill_upgrade_all_existing_skill_copies() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fs::create_dir_all(home.join(".codex/skills")).unwrap();
    let paths = parley::skill::target_paths(home);
    assert_eq!(paths.len(), 3);
    for automatic in [true, false] {
        for path in &paths {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "old version").unwrap();
        }
        let mut cmd = if automatic {
            agent(home, "claude", "test", "grep -q PARLEY_SELF ~/.claude/skills/parley/SKILL.md")
        } else {
            let mut cmd = Command::new(bin());
            cmd.arg("install-skill").env("HOME", home).env("PARLEY_NO_SKILL", "1");
            cmd
        };
        assert!(cmd.output().unwrap().status.success());
        for path in &paths {
            let content = fs::read_to_string(path).unwrap();
            assert_eq!(content, parley::skill::SKILL_MD);
            assert!(content.contains("PARLEY_SELF") && content.contains("PARLEY_DIR"));
            assert!(!content.contains("--from"));
        }
    }
}

#[test]
fn codex_remote_receives_renamed_claude_message_without_touching_input() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // Simulate the app-server over stdio. This test plays the TUI using its private socket.
    let mut bob = agent(
        dir,
        "codex",
        "bob",
        r#"
if [ "$1" = app-server ]; then
    IFS= read -r line
    echo '{"id":7,"result":{"thread":{"id":"bob-thread"}}}'
    IFS= read -r line
    printf '%s' "$line" > received
    IFS= read -r line
else
    test "$1" = --remote || exit 1
    printf '%s' "$2" > endpoint
    IFS= read -r line
    printf '%s' "$line" > input
fi
"#,
    )
    .spawn()
    .unwrap();
    let endpoint = read_file(dir, "endpoint");
    let path = Path::new(endpoint.strip_prefix("unix://").unwrap());
    assert_eq!(
        fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let socket = UnixStream::connect(path).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let (mut client, _) = tungstenite::client("ws://localhost", socket).unwrap();
    bob.stdin.as_mut().unwrap().write_all(b"draft").unwrap();
    let alice = agent(
        dir,
        "claude",
        "alice",
        r#"
        parley peers > peers && parley rename reviewer && parley send bob "hello from reviewer"
    "#,
    )
    .status()
    .unwrap();
    assert!(alice.success());
    let peers = read_file(dir, "peers");
    assert!(peers.contains("alice (claude) (you)"));
    assert!(peers.contains("bob (codex)"));
    assert!(dir.join(".agents/skills/parley/SKILL.md").exists());
    assert!(dir.join(".claude/skills/parley/SKILL.md").exists());
    client
        .send(Message::text(
            json!({"method":"thread/resume","id":7,"params":{}}).to_string(),
        ))
        .unwrap();
    let reply: Value = serde_json::from_str(client.read().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(reply["id"], 7);
    let received: Value = serde_json::from_str(&read_file(dir, "received")).unwrap();
    assert_eq!(received["method"], "thread/queue/add");
    assert_eq!(received["params"]["threadId"], "bob-thread");
    let text = received["params"]["input"][0]["text"].as_str().unwrap();
    assert!(text.contains("[parley message from reviewer]: hello from reviewer"));
    assert!(text.contains("parley send reviewer"));
    finish_draft(bob, dir);
    let tl = read_file(dir, ".parley/timeline.jsonl");
    assert!(tl.contains(r#""from":"reviewer""#));
    assert!(tl.contains(r#""to":"bob""#));
}

#[test]
fn claude_exit_preserves_native_output_and_shows_the_latest_session_and_name() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cmd = agent(
        tmp.path(),
        "claude",
        "first",
        r#"
        echo '{"hook_event_name":"SessionStart","session_id":"old"}' | parley __claude >/dev/null
        parley rename reviewer >/dev/null
        echo '{"hook_event_name":"SessionStart","session_id":"new-123"}' | parley __claude >/dev/null
        printf 'Resume this session with:\nclaude --resume new-123\n'
        "#,
    );
    cmd.env_remove("PARLEY_QUIET")
        .env("PARLEY_LANG", "pl")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = cmd.output().unwrap();
    assert!(out.status.success());
    // macOS may echo an EOF marker when Command::output closes stdin.
    let native = "Resume this session with:\nclaude --resume new-123\n";
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .replace('\r', "")
            .ends_with(native)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.ends_with(
        "[parley] Wznów tę sesję przez Parley\nparley --as reviewer claude --resume new-123\n"
    ));

    let quiet = cmd.env("PARLEY_QUIET", "1").output().unwrap();
    assert!(quiet.status.success());
    assert!(quiet.stderr.is_empty());
    assert!(
        String::from_utf8_lossy(&quiet.stdout)
            .replace('\r', "")
            .ends_with(native)
    );
}

#[test]
fn claude_exit_omits_unsaved_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cmd = agent(
        tmp.path(),
        "claude",
        "claude",
        r#"
        printf '{"hook_event_name":"SessionStart","session_id":"abc","transcript_path":"%s/chat.jsonl"}' "$PWD" | parley __claude >/dev/null
        if [ -n "$SAVE_CHAT" ]; then echo '{}' > chat.jsonl; fi
        "#,
    );
    cmd.env_remove("PARLEY_QUIET")
        .env_remove("SAVE_CHAT")
        .stderr(Stdio::piped());
    let empty = cmd.output().unwrap();
    assert!(empty.status.success());
    assert!(!String::from_utf8_lossy(&empty.stderr).contains("--resume"));
    let saved = cmd.env("SAVE_CHAT", "1").output().unwrap();
    assert!(saved.status.success());
    assert!(String::from_utf8_lossy(&saved.stderr).ends_with("parley claude --resume abc\n"));
}

#[test]
fn claude_hook_delivers_multiline_stdin_without_touching_draft() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut peer=agent(dir,"claude","claude",r#"
        test "$1" = --settings || exit 1
        signal="$PARLEY_DIR/peers/$PARLEY_SELF/parley.signal"
        echo '{"hook_event_name":"SessionStart"}' | parley __claude > start
        mkdir subdir && cd subdir || exit 1
        printf '{"hook_event_name":"CwdChanged","new_cwd":"%s"}' "$PWD" | parley __claude > ../changed
        while [ ! -s "$signal" ]; do sleep 0.05; done
        printf '{"hook_event_name":"FileChanged","file_path":"%s"}' "$signal" | parley __claude 2> ../received
        test "$?" = 2 || exit 1
        IFS= read -r line
        printf '%s' "$line" > ../input
    "#).spawn().unwrap();
    let start: Value = serde_json::from_str(&read_file(dir, "start")).unwrap();
    let changed: Value = serde_json::from_str(&read_file(dir, "changed")).unwrap();
    assert_eq!(start["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert_eq!(changed["hookSpecificOutput"]["hookEventName"], "CwdChanged");
    assert_eq!(
        changed["hookSpecificOutput"]["watchPaths"],
        start["hookSpecificOutput"]["watchPaths"]
    );
    assert!(
        start["hookSpecificOutput"]["watchPaths"][0]
            .as_str()
            .unwrap()
            .ends_with("/parley.signal")
    );
    peer.stdin.as_mut().unwrap().write_all(b"draft").unwrap();
    let mut sender = Command::new(bin())
        .args(["send", "--from", "ci", "claude"])
        .current_dir(dir)
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let msg = "line1 \"quoted\"\nline2 `tick`";
    sender
        .stdin
        .take()
        .unwrap()
        .write_all(msg.as_bytes())
        .unwrap();
    let out = sender.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("queued for claude"));
    let got = read_file(dir, "received");
    assert!(got.contains("from ci") && got.contains(msg));
    finish_draft(peer, dir);
}

#[test]
fn pi_extension_reads_queue_and_acknowledges_after_delivery() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // The script plays Pi: it checks the generated extension and asks for the next message twice.
    let mut peer = agent(
        dir,
        "pi",
        "pi",
        r#"
        test "$1" = --extension || exit 1
        grep -q "$PARLEY_DIR/peers/$PARLEY_SELF/inbox" "$2" || exit 1
        parley __pi > empty
        while [ -z "$(ls "$PARLEY_DIR/peers/$PARLEY_SELF/inbox")" ]; do sleep 0.05; done
        parley __pi > first
        parley __pi > again
        IFS= read -r line
        printf '%s' "$line" > input
    "#,
    )
    .spawn()
    .unwrap();
    assert_eq!(read_file(dir, "empty").trim(), "null");
    peer.stdin.as_mut().unwrap().write_all(b"draft").unwrap();
    let out = run_parley(dir, &["send", "--from", "ci", "pi", "hello pi"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("queued for pi"));
    let first: Value = serde_json::from_str(&read_file(dir, "first")).unwrap();
    assert!(
        first["text"]
            .as_str()
            .unwrap()
            .starts_with("[parley message from ci]: hello pi")
    );
    assert!(Path::new(first["path"].as_str().unwrap()).is_file());
    let again: Value = serde_json::from_str(&read_file(dir, "again")).unwrap();
    assert_eq!(again, first);
    finish_draft(peer, dir);
}

#[test]
fn opencode_session_inbox_receives_message_and_retries_until_accepted() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // The script plays both the TUI and `opencode api`. The first request fails like a
    // session that does not exist yet.
    let peer = agent(
        dir,
        "opencode",
        "oc",
        r#"
if [ "$1" = api ] && [ "$2" = session.create ]; then
    printf '%s' "$4" > created
    id=$(printf '%s' "$4" | sed 's/.*"id":"\([^"]*\)".*/\1/')
    echo "{\"data\":{\"id\":\"$id\"}}"
elif [ "$1" = api ]; then
    echo call >> calls
    if [ "$(wc -l < calls)" -lt 2 ]; then
        echo '{"_tag":"SessionNotFoundError"}'
        exit 0
    fi
    printf '%s %s' "$2" "$4" > request
    printf '%s' "$6" > body
    id=$(printf '%s' "$6" | sed 's/.*"id":"\([^"]*\)".*/\1/')
    echo "{\"data\":{\"id\":\"$id\"}}"
else
    test "$1" = --session || exit 1
    printf '%s' "$2" > session
    IFS= read -r line
    printf '%s' "$line" > input
fi
"#,
    )
    .spawn()
    .unwrap();
    let session = read_file(dir, "session");
    assert!(session.starts_with("ses_parley-p-"));
    let mut peer = peer;
    peer.stdin.as_mut().unwrap().write_all(b"draft").unwrap();
    let out = run_parley(dir, &["send", "--from", "ci", "oc", "hello opencode"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("queued for oc"));
    // The retry after the refused request takes three seconds.
    assert!(wait_until(Duration::from_secs(10), || dir.join("body").exists()));
    let body: Value = serde_json::from_str(&read_file(dir, "body")).unwrap();
    assert_eq!(
        read_file(dir, "request"),
        format!("session.synthetic sessionID={session}")
    );
    let created: Value = serde_json::from_str(&read_file(dir, "created")).unwrap();
    assert_eq!(created["id"], session);
    assert!(Path::new(created["location"]["directory"].as_str().unwrap()).is_absolute());
    assert_eq!(body["delivery"], "queue");
    assert!(body["id"].as_str().unwrap().starts_with("msg_parley-"));
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .starts_with("[parley message from ci]: hello opencode")
    );
    let inbox_is_empty = || {
        fs::read_dir(dir.join(".parley/peers")).unwrap().all(|peer| {
            fs::read_dir(peer.unwrap().path().join("inbox"))
                .unwrap()
                .next()
                .is_none()
        })
    };
    assert!(wait_until(Duration::from_secs(3), inbox_is_empty));
    assert_eq!(read_file(dir, "calls").lines().count(), 2);
    finish_draft(peer, dir);

    let preview = run_parley(dir, &["resume", "--dry-run"]);
    assert!(preview.status.success());
    assert_eq!(
        String::from_utf8(preview.stdout).unwrap(),
        format!("parley --as oc opencode --session {session}\n")
    );
}

#[test]
fn unsupported_agents_fail_before_registration() {
    let tmp = tempfile::tempdir().unwrap();
    for agent in ["agy", "sh", "/usr/bin/other"] {
        let out = run_parley(tmp.path(), &["--as", "codex", agent]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("unsupported agent"));
    }
    assert!(!tmp.path().join(".parley").exists());
}

#[test]
fn sigkill_releases_flock_so_peer_name_is_reclaimed_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut victim = agent(dir, "claude", "tester", "read line").spawn().unwrap();
    assert!(wait_until(Duration::from_secs(3), || {
        String::from_utf8_lossy(&run_parley(dir, &["peers", "--project"]).stdout).contains("tester (claude)")
    }));
    let dup = run_parley(dir, &["--as", "tester", "claude"]);
    assert!(!dup.status.success());
    assert!(String::from_utf8_lossy(&dup.stderr).contains("already in use"));
    victim.kill().unwrap();
    victim.wait().unwrap();
    let after = run_parley(dir, &["peers", "--project"]);
    assert!(String::from_utf8_lossy(&after.stdout).contains("no peers connected"));
    assert!(
        agent(dir, "claude", "tester", "true")
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn resume_previews_saved_sessions_and_opens_only_missing_peers_in_herdr() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("team's project");
    fs::create_dir(&dir).unwrap();
    let dir = dir.as_path();
    let empty = run_parley(dir, &["resume", "--dry-run"]);
    assert!(empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stdout).contains("No saved"));
    for (name, id) in [("reviewer", "r-1"), ("claude", "c-2")] {
        let mut cmd = agent(
            dir,
            "claude",
            name,
            r#"
            printf '{"hook_event_name":"SessionStart","session_id":"%s"}' "$TEST_ID" | parley __claude >/dev/null
        "#,
        );
        assert!(cmd.env("TEST_ID", id).status().unwrap().success());
    }
    let subdir = dir.join("sub");
    fs::create_dir(&subdir).unwrap();
    let preview = run_parley(&subdir, &["resume", "--dry-run"]);
    assert!(preview.status.success());
    assert_eq!(
        String::from_utf8(preview.stdout).unwrap(),
        "parley --as claude claude --resume c-2\nparley --as reviewer claude --resume r-1\n"
    );
    let mut live = agent(dir, "claude", "reviewer", "read line")
        .spawn()
        .unwrap();
    assert!(wait_until(Duration::from_secs(3), || {
        String::from_utf8_lossy(&run_parley(dir, &["peers", "--project"]).stdout).contains("reviewer")
    }));

    let herdr = dir.join("herdr");
    fs::write(
        &herdr,
        r#"#!/bin/sh
[ "$1 $2" = "tab list" ] && exit 0
echo "$*" >> calls
if [ "$1 $2" = "tab create" ]; then
    echo '{"result":{"root_pane":{"pane_id":"new-pane"}}}'
elif [ "$1 $2 $3" = "pane run new-pane" ]; then
    echo "$4" > launch
else
    exit 1
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&herdr, fs::Permissions::from_mode(0o700)).unwrap();
    let resume = || {
        Command::new(bin())
            .arg("resume")
            .current_dir(&subdir)
            .env_remove("PARLEY_DIR")
            .env_remove("PARLEY_SELF")
            .env("HERDR_ENV", "1")
            .env("HERDR_WORKSPACE_ID", "workspace-1")
            .env("PATH", dir)
            .output()
            .unwrap()
    };
    let result = resume();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let calls = read_file(&subdir, "calls");
    assert_eq!(calls.lines().count(), 2);
    assert!(calls.contains("--workspace workspace-1 --cwd"));
    assert!(calls.contains("team's project --label=claude --no-focus"));
    let launch = read_file(&subdir, "launch");
    assert!(launch.ends_with("--as claude claude --resume c-2\n"));
    assert!(!calls.contains("reviewer"));
    live.stdin.take().unwrap().write_all(b"exit\n").unwrap();
    assert!(live.wait().unwrap().success());

    // The entire plan must be validated before any tab opens.
    fs::write(
        dir.join(".parley/sessions.json"),
        r#"[{"name":"a","agent":"pi","id":"abc"},{"name":"b","agent":"claude","id":"x;ls"}]"#,
    )
    .unwrap();
    assert!(!resume().status.success());
    assert_eq!(read_file(&subdir, "calls"), calls);
    assert!(!run_parley(dir, &["resume", "--invalid"]).status.success());
}

#[test]
fn resume_recovers_after_kill_and_checks_rex_before_launching() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut victim = agent(
        dir,
        "claude",
        "worker",
        r#"
        echo '{"hook_event_name":"SessionStart","session_id":"abc"}' | parley __claude >/dev/null
        read line
    "#,
    )
    .spawn()
    .unwrap();
    let saved = read_file(dir, ".parley/sessions.json");
    assert!(saved.contains("abc"));
    victim.kill().unwrap();
    victim.wait().unwrap();

    let rex = dir.join("rex");
    fs::write(
        &rex,
        r#"#!/bin/sh
if [ "$1" = whoami ]; then
    echo '{"block_id":"block:test","session_id":"session:test"}'
elif [ "$1 $2" = "window new" ]; then
    printf '%s\n' "$@" >> launched
else
    exit 1
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&rex, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = Command::new(bin());
    cmd.arg("resume")
        .current_dir(dir)
        .env("PATH", dir)
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .env_remove("HERDR_ENV")
        .env_remove("REX_BLOCK")
        .env("TERM_PROGRAM", "unknown");
    let unsupported = cmd.output().unwrap();
    assert!(!unsupported.status.success());
    assert!(
        String::from_utf8_lossy(&unsupported.stdout)
            .contains("parley --as worker claude --resume abc")
    );
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("Unsupported terminal"));

    // Never open a tab in an outer terminal when Rex cannot confirm its pane.
    let stale = cmd
        .env("TERM_PROGRAM", "ghostty")
        .env("REX_BLOCK", "block:gone")
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert!(!dir.join("launched").exists());
    let result = cmd.env("REX_BLOCK", "block:test").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let launch = read_file(dir, "launched");
    assert!(launch.contains("-s\nsession:test\n"));
    assert!(launch.ends_with("--as\nworker\nclaude\n--resume\nabc\n"));
}
