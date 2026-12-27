//! No credentials, native session data or network access required.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

fn parley(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.current_dir(root)
        .env_clear()
        .env("PATH", root)
        .env("HOME", root);
    cmd
}

fn cli(root: &Path, name: &str, body: &str) {
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn run(root: &Path, args: &[&str]) -> String {
    let r = parley(root).args(args).output().unwrap();
    assert!(
        r.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&r.stderr)
    );
    String::from_utf8(r.stdout).unwrap()
}

#[test]
fn menu_never_launches_commands_and_only_offers_executables() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", ": > invoked");
    cli(d, "agy", ": > invoked");
    fs::write(d.join("claude"), "plain text").unwrap();
    let menu = run(d, &[]);
    assert!(
        menu.contains("parley codex") && menu.contains("agy  codex"),
        "{menu}"
    );
    assert!(
        !menu.contains("parley claude")
            && !menu.contains("parley pi")
            && !menu.contains("parley agy")
    );
    for args in [
        vec!["peers"],
        vec!["send", "all", "hi"],
        vec!["--as", "name", "codex"],
        vec!["--", "codex"],
        vec!["agy"],
        vec!["claude"],
    ] {
        assert!(!parley(d).args(args).output().unwrap().status.success());
    }
    assert!(!d.join("invoked").exists());
    assert!(!d.join(".parley").exists());
}

#[test]
fn catalog_uses_local_sources_and_explicit_refresh_only() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    for dir in [".codex", ".pi/agent", ".claude/cache/model-catalog"] {
        fs::create_dir_all(d.join(dir)).unwrap();
    }
    fs::write(d.join(".codex/models_cache.json"),json!({"models":[{"slug":"fixture","supported_reasoning_levels":[{"effort":"high"}]},{"slug":"private","visibility":"hide"}]}).to_string()).unwrap();
    fs::write(d.join(".pi/agent/models.json"),json!({"providers":{"lmstudio":{"models":[{"id":"local"}]},"other":{"models":[{"id":"hidden"}]}}}).to_string()).unwrap();
    fs::write(
        d.join(".claude/cache/model-catalog/sample.json"),
        json!({"catalog":{"config":{"models":[{"id":"claude-test"}]}}}).to_string(),
    )
    .unwrap();
    cli(
        d,
        "agy",
        "test \"$1\" = models || exit 1; echo 'gemini-test-high    Test'",
    );
    let catalog: Value = serde_json::from_str(&run(d, &["models", "--json"])).unwrap();
    assert_eq!(
        catalog["codex"]["models"],
        json!([{"id":"fixture","efforts":["high"]}])
    );
    assert_eq!(catalog["codex"]["installed"], false);
    assert_eq!(catalog["claude"]["models"], json!(["claude-test"]));
    assert_eq!(catalog["pi"]["models"], json!(["local"]));
    assert_eq!(catalog["claude"]["web_search"], "unavailable");
    assert_eq!(catalog["pi"]["web_search"], "unavailable");
    assert_eq!(catalog["agy"]["models"], json!([]));
    let refreshed = run(d, &["models", "--refresh"]);
    assert!(refreshed.contains("gemini-test-high"));
    cli(d, "agy", "exit 1");
    assert!(run(d, &["models", "--refresh"]).contains("gemini-test-high"));
}

#[test]
fn direct_coordinators_get_process_local_mcp_and_preserve_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    for name in ["codex", "claude", "pi"] {
        cli(d, name, r#"printf '%s\n' "$@""#);
        let text = run(d, &[name, "--model", "exact"]);
        assert!(text.ends_with("--model\nexact\n"));
        match name {
            "codex" => assert!(
                text.contains("mcp_servers.parley_team=") && text.contains("multi_agent_v2")
            ),
            "claude" => {
                let args: Vec<_> = text.lines().collect();
                let m: Value = serde_json::from_str(args[1]).unwrap();
                assert_eq!(args[0], "--mcp-config");
                assert_eq!(args[2], "--session-id");
                assert_eq!(args[3].len(), 36);
                let mcp = &m["mcpServers"]["parley_team"]["args"];
                let short = mcp[6].as_str().unwrap();
                assert_eq!(short.len(), 12);
                assert_eq!(
                    mcp,
                    &json!([
                        "team",
                        "serve",
                        "--coordinator",
                        "claude",
                        args[3],
                        "--id",
                        short
                    ])
                );
            }
            _ => {
                assert!(text.starts_with("--extension\n"));
                assert!(!Path::new(text.lines().nth(1).unwrap()).exists());
            }
        }
    }
    assert!(!d.join(".parley").exists());
    assert!(!d.join(".pi").exists());
    assert!(!d.join(".claude").exists());
    assert!(!d.join(".codex").exists());
}

#[test]
fn saved_team_selects_the_same_coordinator_and_rejects_another() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "claude", "exit 1");
    for (host, id, flag) in [
        ("pi", "pi-test", "--session"),
        ("claude", "claude-test", "--resume"),
    ] {
        cli(d, host, r#"printf '%s\n' "$@""#);
        let mut server = parley(d)
            .args(["team", "serve", "--coordinator", host, id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = server.stdin.take().unwrap();
        let mut out = BufReader::new(server.stdout.take().unwrap());
        writeln!(input,"{}",json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"spawn","arguments":{"agents":[{"name":"editor","backend":"claude"}]}}})).unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap()["result"]["isError"],
            false,
            "{line}"
        );
        drop(input);
        assert!(server.wait().unwrap().success());
        let list = run(d, &["sessions"]);
        assert!(list.contains(&format!("{id}  {host}  editor")), "{list}");
        assert!(run(d, &["resume", id]).ends_with(&format!("{flag}\n{id}\n")));
        assert!(
            !parley(d)
                .args(["team", "serve", "--session", id])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

// Use real terminal descriptors and isolated stand-ins for the two terminal
// CLIs. No test can split a pane in the user's desktop.
fn interactive(d: &Path, args: &[&str], env: &[(&str, &str)]) {
    use std::os::fd::FromRawFd;
    let (mut master, mut slave) = (-1, -1);
    unsafe {
        assert_eq!(
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            0
        );
    }
    let _master = unsafe { fs::File::from_raw_fd(master) };
    let slave = unsafe { fs::File::from_raw_fd(slave) };
    let result = parley(d)
        .args(args)
        .envs(env.iter().copied())
        .stdin(slave.try_clone().unwrap())
        .stdout(slave)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn rex_pins_each_new_monitor_to_its_coordinator_and_can_be_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let env = [("REX_BLOCK", "block-original")];
    cli(d, "rex", r#"printf '%s\n' "$@" > rex.args"#);
    cli(d, "codex", r#"printf '%s\n' "$@" > cli.args"#);
    let mut ids = Vec::new();
    for _ in 0..2 {
        interactive(d, &["codex"], &env);
        let args = fs::read_to_string(d.join("rex.args")).unwrap();
        assert!(args.contains("split\n-s\nblock-original\n-b\nblock-original\n"));
        assert!(args.contains("--focus=false\n") && args.contains("--shell=none\n"));
        assert!(args.contains(d.canonicalize().unwrap().to_str().unwrap()));
        let id = args
            .split("\nmonitor\n")
            .nth(1)
            .unwrap()
            .lines()
            .next()
            .unwrap();
        assert_eq!(id.len(), 12);
        let config = fs::read_to_string(d.join("cli.args")).unwrap();
        assert!(config.contains(&format!(r#""--id","{id}""#)));
        ids.push(id.to_owned());
        fs::remove_file(d.join("rex.args")).unwrap();
    }
    assert_ne!(ids[0], ids[1]);
    for args in [
        vec!["codex", "--no-monitor"],
        vec!["--no-monitor", "codex"],
        vec!["codex", "--help"],
        vec!["codex", "exec", "test"],
    ] {
        interactive(d, &args, &env);
        assert!(!d.join("rex.args").exists());
        assert!(
            !fs::read_to_string(d.join("cli.args"))
                .unwrap()
                .contains("--no-monitor")
        );
    }
    assert!(
        !parley(d)
            .args(["codex", "resume", "--last"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn herdr_only_runs_in_the_new_pane_and_never_uses_the_focus() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    cli(
        d,
        "herdr",
        r#"printf '%s\n' "$@" >> panes
if [ "$2" = split ]; then echo '{"result":{"pane":{"pane_id":"new-pane"}}}'; fi"#,
    );
    cli(d, "claude", r#"printf '%s\n' "$@" > cli.args"#);
    let env = [("HERDR_ENV", "1"), ("HERDR_PANE_ID", "source")];
    interactive(d, &["claude", "test prompt"], &env);
    let panes = fs::read_to_string(d.join("panes")).unwrap();
    let args = fs::read_to_string(d.join("cli.args")).unwrap();
    let config: Value = serde_json::from_str(args.lines().nth(1).unwrap()).unwrap();
    let id = config["mcpServers"]["parley_team"]["args"][6]
        .as_str()
        .unwrap();
    assert!(panes.contains("split\n--pane\nsource\n--direction\nright\n--no-focus\n"));
    assert!(panes.contains("pane\nrun\nnew-pane\nexec '"));
    assert!(panes.contains(&format!(" monitor {id} --owner ")));
    assert!(!panes.contains("test prompt"));
    cli(
        d,
        "herdr",
        r#"printf '%s\n' "$@" >> bad
echo '{"result":{"pane":{"pane_id":"source"}}}'"#,
    );
    interactive(d, &["claude"], &env);
    assert!(!fs::read_to_string(d.join("bad")).unwrap().contains("run\n"));
}

#[test]
fn only_an_explicit_read_only_launch_limits_the_team() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    for (host, flag, read, write) in [
        ("codex", "--sandbox", "read-only", "workspace-write"),
        ("claude", "--permission-mode", "plan", "acceptEdits"),
    ] {
        cli(d, host, r#"printf '%s\n' "$@""#);
        let limited = |args: &[&str]| {
            let args = [&[host], args].concat();
            let out = run(d, &args);
            assert!(out.contains("parley_team") && !out.contains("--team-write"));
            out.contains("\"--read-only\"")
        };
        assert!(limited(&[flag, read]));
        assert!(limited(&[&format!("{flag}={read}"), "--private"]));
        for args in [
            &[][..],
            &["--private"],
            &["--team-write"],
            &[flag, write],
            &["--", flag, read],
            &["--team-write", flag, read],
        ] {
            assert!(!limited(args), "{args:?}");
        }
    }
    cli(d, "pi", r#"/bin/cat "$2""#);
    for mode in ["--private", "--no-monitor"] {
        let script = run(d, &["pi", "--team-write", mode]);
        assert!(script.contains("registerMcpServer"));
        assert!(!script.contains("--team-write") && !script.contains("--read-only"));
    }
}
