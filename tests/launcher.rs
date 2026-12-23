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
                assert_eq!(
                    m["mcpServers"]["parley_team"]["args"],
                    json!(["team", "serve", "--coordinator", "claude", args[3]])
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
