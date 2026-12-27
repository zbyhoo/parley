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
fn catalog_uses_local_sources_and_refreshes_missing_agy() {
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
        "test \"$1\" = models || exit 1; echo 'orbit-test-high    Test'",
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
    assert_eq!(catalog["agy"]["models"], json!(["orbit-test-high"]));
    let refreshed = run(d, &["models", "--refresh"]);
    assert!(refreshed.contains("orbit-test-high"));
    cli(d, "agy", "exit 1");
    assert!(run(d, &["models", "--refresh"]).contains("orbit-test-high"));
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
        writeln!(input,"{}",json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"spawn","arguments":{"agents":[{"name":"editor","backend":"claude","model":"sonnet","effort":"high"}]}}})).unwrap();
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

#[test]
fn pi_rejects_native_session_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "pi", r#"printf '%s\n' "$@""#);
    for option in [
        "--resume",
        "-r",
        "--continue",
        "-c",
        "--session",
        "--session-id",
        "--fork",
    ] {
        for args in [
            vec![option.to_owned(), "id".into()],
            vec![format!("{option}=id")],
        ] {
            let out = parley(d).arg("pi").args(&args).output().unwrap();
            assert!(
                !out.status.success()
                    && String::from_utf8_lossy(&out.stderr)
                        .contains("Wznów zespół przez parley resume [id]"),
                "{args:?}"
            );
        }
    }
    assert!(run(d, &["pi", "--", "--session"]).ends_with("--session\n"));
}

#[test]
fn private_snapshots_require_a_private_server_for_every_host() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    run(d, &["sessions"]);
    for host in ["pi", "codex", "claude"] {
        cli(d, host, r#"echo "$PARLEY_PRIVATE"; printf '%s\n' "$@""#);
        let path = d.join(format!(".local/state/parley/teams/{host}.json"));
        let saved = json!({"version":1,"id":host,"coordinator":host,"cwd":d.canonicalize().unwrap(),"jobs":[],"private":true});
        fs::write(&path, saved.to_string()).unwrap();
        let mut cmd = parley(d);
        cmd.args(["team", "serve"]);
        if host == "codex" {
            cmd.args(["--session", host]);
        } else {
            cmd.args(["--coordinator", host, host]);
        }
        let result = cmd.output().unwrap();
        assert!(!result.status.success(), "{host}");
        assert!(
            cmd.env("PARLEY_PRIVATE", "1")
                .output()
                .unwrap()
                .status
                .success()
        );
        let args = run(d, &["resume", host]);
        assert!(
            args.starts_with("1\n") && args.ends_with(&format!("\n{host}\n")),
            "{args}"
        );
    }
}

#[test]
fn manager_role_reaches_mcp_and_resumed_coordinators_in_both_modes() {
    for host in ["codex", "claude", "pi"] {
        for private in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let d = tmp.path();
            let mut command = parley(d);
            command.args(["team", "serve"]);
            if host != "codex" {
                command.args(["--coordinator", host, "native"]);
            }
            if private {
                command.env("PARLEY_PRIVATE", "1");
            }
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})
            )
            .unwrap();
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"models","arguments":{}}})
            )
            .unwrap();
            drop(input);
            let response = child.wait_with_output().unwrap();
            assert!(response.status.success());
            let mut replies =
                serde_json::Deserializer::from_slice(&response.stdout).into_iter::<Value>();
            let reply = replies.next().unwrap().unwrap();
            let models = replies.next().unwrap().unwrap();
            assert_eq!(models["result"]["isError"], false);
            let catalog = models["result"]["content"][0]["text"].as_str().unwrap();
            assert!(catalog.contains("quota"));
            assert!(!catalog.contains("cross-provider research and planning"));
            assert!(!catalog.contains("Spread work across suitable providers"));
            assert!(!catalog.contains("assign code review to a different CLI"));
            let guide = reply["result"]["instructions"].as_str().unwrap();
            assert!(guide.starts_with("Parley launched this session"));
            assert!(guide[..200].contains("management only"));
            assert!(guide[..200].contains("delegate every concrete task"));
            assert!(guide[..200].contains("parley_team MCP"));
            for phrase in [
                "Parley manager",
                "Parley agents",
                "Agent/Task",
                "monitor",
                "one agent",
                "For implementation, start independent work in parallel",
                "separate agents",
                "files or responsibilities",
                "small or indivisible",
                "Queue only dependent steps",
                "Check web_search before promising online research",
                "recheck fixes",
                "remaining quota and reset times",
                "Unknown does not mean full",
                "Never switch silently",
                "simple questions",
                "one quick read",
                "code reading and search",
                "web research",
                "tests and trials",
                "review and follow-up fixes",
                "agents find the cause",
                "compare reports",
                "another agent",
                "no available agent",
                "one sentence",
                "Never claim",
                "no agents",
                "cost",
                "irreversible",
                "public actions",
                "idle",
            ] {
                assert!(guide.contains(phrase), "{host} {phrase}");
            }
            for phrase in [
                "at least two eligible CLIs",
                "default to cross-provider research and planning",
                "same question in one shared brief",
                "one round independent for parallel",
                "round consult to compare and challenge",
                "agreement, disagreements and unverified claims",
                "one plan",
                "justify choices",
                "key decisions and open questions to the user",
                "different CLI from the lead author's",
                "review the plan before implementation",
                "small, obvious tasks",
                "By default, assign code review to a different CLI",
                "multiple other CLIs",
                "independently, preferably in parallel",
                "review each other's parts",
                "separate agent on the same CLI and tell the user",
                "Spread work across suitable providers",
                "For same-project collaboration",
            ] {
                assert_eq!(guide.contains(phrase), !private, "{host} {phrase}");
            }
            assert_eq!(guide.contains("Private session."), private);
            let consent = "Require explicit user permission before cross-provider collaboration or sharing reports or diffs";
            assert_eq!(guide.contains(consent), private);
            if private {
                assert!(guide[..250].contains(consent));
                assert!(guide.contains("same provider"));
            }
            assert!(!guide.contains("consider reviewers"));
            assert!(!guide.contains("Delegation, peer links"));
            assert!(
                !guide.contains("verification tests") && !guide.contains("verify and summarize")
            );
            if private {
                assert!(!guide.contains("memory_search"));
            }
            run(d, &["sessions"]);
            fs::write(d.join(".local/state/parley/teams/saved.json"),json!({"version":1,"id":"saved","coordinator":host,"cwd":d.canonicalize().unwrap(),"jobs":[],"private":private}).to_string()).unwrap();
            cli(
                d,
                host,
                if host == "pi" {
                    r#"/bin/cat "$2""#
                } else {
                    r#"printf '%s\n' "$@""#
                },
            );
            let args = if private {
                vec![host, "--private"]
            } else {
                vec![host]
            };
            for launch in [run(d, &args), run(d, &["resume", "saved"])] {
                let (manager, _) = guide.split_once(" Preserve open questions.").unwrap();
                assert!(manager.contains("For question:true"));
                if host == "codex" {
                    let role = manager_override(&launch);
                    assert!(role.starts_with(manager));
                    assert_eq!(
                        role.contains("cross-provider research and planning"),
                        !private
                    );
                    assert_eq!(
                        role.contains("assign code review to a different CLI"),
                        !private
                    );
                }
                if host == "pi" {
                    assert!(
                        launch.contains("before_agent_start") && launch.contains("systemPrompt")
                    );
                    assert!(
                        launch.contains("Parley launched this session")
                            && launch.contains("Parley manager")
                    );
                    assert!(launch.contains(manager));
                    assert_eq!(
                        launch.contains("cross-provider research and planning"),
                        !private
                    );
                    assert_eq!(
                        launch.contains("assign code review to a different CLI"),
                        !private
                    );
                    assert_eq!(launch.contains("UserPromptSubmit"), !private);
                    assert_eq!(launch.contains("agent_settled"), !private);
                } else {
                    assert!(launch.contains("SessionStart") && launch.contains("UserPromptSubmit"));
                    assert_eq!(launch.contains("--role-only"), private);
                }
            }
        }
    }
}

fn manager_override(args: &str) -> String {
    let values: Vec<_> = args
        .lines()
        .filter_map(|line| {
            let (_, value) = line.split_once("developer_instructions=")?;
            Some(serde_json::from_str::<String>(value).unwrap())
        })
        .collect();
    assert_eq!(values.len(), 1);
    let role = &values[0];
    for phrase in [
        "explicit request for delegation and parallel agent work",
        "Parley manager",
        "every concrete task",
        "parley_team MCP",
        "call models",
        "explicit model and effort",
        "Do not edit files yourself",
        "management only",
        "tests and trials",
        "another agent",
        "start independent work in parallel",
        "Queue only dependent steps",
        "Apply quota, model and effort rules to every role",
        "PARLEY_SELF",
        "PARLEY_DIR",
        "legacy messaging mode",
    ] {
        assert!(role.contains(phrase), "{phrase}");
    }
    role.clone()
}

#[test]
fn codex_exec_merges_profile_and_cli_instructions_without_changing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    let project = d.join("work");
    fs::create_dir(&project).unwrap();
    let path = d.join(".codex/config.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = r#"developer_instructions = "base\n\"quoted\"" # comment
[profiles.other]
developer_instructions = 'inactive'
[profiles.work]
developer_instructions = 'use #7'
"#;
    fs::write(&path, file).unwrap();
    for (args, prefix) in [
        (vec!["exec", "task"], "base\n\"quoted\""),
        (vec!["--profile=work", "exec", "task"], "use #7"),
        (vec!["-p", "work"], "use #7"),
        (vec!["-c", "profile='work'"], "use #7"),
        (
            vec!["exec", "--config=developer_instructions='cli'", "task"],
            "cli",
        ),
        (
            vec!["-c", "developer_instructions=raw text", "exec", "task"],
            "raw text",
        ),
        (vec!["--config", "developer_instructions=\"a=b\""], "a=b"),
        (vec!["-cdeveloper_instructions='attached'"], "attached"),
    ] {
        let output = parley(d)
            .current_dir(&project)
            .arg("codex")
            .args(&args)
            .output()
            .unwrap();
        assert!(output.status.success());
        let role = manager_override(&String::from_utf8(output.stdout).unwrap());
        assert!(role.starts_with(&format!("{prefix}\n\n")), "{args:?}");
        assert!(!role.contains("inactive"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(prefix));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), file);
    fs::write(&path, format!("profile='work'\n{file}")).unwrap();
    assert!(manager_override(&run(d, &["codex"])).starts_with("use #7"));
    let custom = d.join("custom");
    fs::create_dir(&custom).unwrap();
    fs::rename(&path, custom.join("config.toml")).unwrap();
    let out = parley(d)
        .env("CODEX_HOME", custom)
        .args(["codex", "exec", "--", "-c", "prompt"])
        .output()
        .unwrap();
    let args = String::from_utf8(out.stdout).unwrap();
    assert!(manager_override(&args).starts_with("use #7"));
    assert!(args.ends_with("exec\n--\n-c\nprompt\n"));
}

#[test]
fn codex_uncertain_settings_are_preserved_with_a_private_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    fs::create_dir_all(d.join("work/.codex")).unwrap();
    fs::create_dir_all(d.join(".codex")).unwrap();
    for (file, value) in [
        (
            "work/.codex/config.toml",
            "developer_instructions='private project rule'",
        ),
        (
            ".codex/config.toml",
            "developer_instructions=\"\"\"private\nrule\"\"\"",
        ),
    ] {
        fs::write(d.join(file), value).unwrap();
        let out = parley(d)
            .args(["codex", "--cd", "work", "exec", "task"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let args = String::from_utf8(out.stdout).unwrap();
        assert!(!args.contains("developer_instructions="));
        let warning = String::from_utf8(out.stderr).unwrap();
        assert!(warning.contains("Rola zarządcy") && !warning.contains("private"));
        assert_eq!(fs::read_to_string(d.join(file)).unwrap(), value);
        fs::remove_file(d.join(file)).unwrap();
    }
    let raw = "developer_instructions=\"\"\"private\nrule\"\"\"";
    let out = parley(d).args(["codex", "-c", raw]).output().unwrap();
    let args = String::from_utf8(out.stdout).unwrap();
    assert!(args.contains(raw) && !args.contains("Parley manager"));
    let warning = String::from_utf8(out.stderr).unwrap();
    assert!(warning.contains("Rola zarządcy") && !warning.contains("private"));
}

#[test]
fn codex_profile_file_overrides_only_the_settings_it_contains() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    let home = d.join(".codex");
    fs::create_dir(&home).unwrap();
    let base = home.join("config.toml");
    let profile = home.join("work.config.toml");
    fs::write(&base, "developer_instructions='base'").unwrap();
    fs::write(&profile, "model='example'").unwrap();
    let launch = |args: &[&str]| manager_override(&run(d, args));
    assert!(launch(&["codex", "-p", "work"]).starts_with("base\n\n"));
    fs::write(&profile, "developer_instructions='from file'").unwrap();
    for args in [
        vec!["codex", "--profile=work"],
        vec!["codex", "-c", "profile='work'"],
    ] {
        assert!(launch(&args).starts_with("from file\n\n"));
    }
    fs::write(&base, "profile='work'").unwrap();
    assert!(launch(&["codex"]).starts_with("from file\n\n"));
    fs::write(
        &base,
        "profile='work'\n[profiles.work]\ndeveloper_instructions='inline'",
    )
    .unwrap();
    assert!(launch(&["codex"]).starts_with("from file\n\n"));
    fs::write(&profile, "model='example'").unwrap();
    assert!(launch(&["codex"]).starts_with("inline\n\n"));
}

#[test]
fn codex_follows_user_config_and_profile_symlinks_only_to_files() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    let home = d.join(".codex");
    fs::create_dir(&home).unwrap();
    fs::write(d.join("base"), "developer_instructions='linked base'").unwrap();
    fs::write(d.join("work"), "developer_instructions='linked profile'").unwrap();
    symlink("../base", home.join("config.toml")).unwrap();
    symlink("../work", home.join("work.config.toml")).unwrap();
    assert!(manager_override(&run(d, &["codex"])).starts_with("linked base\n\n"));
    assert!(manager_override(&run(d, &["codex", "-pwork"])).starts_with("linked profile\n\n"));
    symlink("..", home.join("dir.config.toml")).unwrap();
    symlink("../missing", home.join("broken.config.toml")).unwrap();
    for name in ["dir", "broken"] {
        expect_codex_warning(d, &["-p", name]);
    }
}

fn expect_codex_warning(d: &Path, args: &[&str]) {
    let out = parley(d).arg("codex").args(args).output().unwrap();
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("developer_instructions="));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("Rola zarządcy") && !err.contains("private"));
}

#[test]
fn codex_ambiguous_profile_and_path_names_preserve_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    let home = d.join(".codex");
    fs::create_dir(&home).unwrap();
    fs::write(
        home.join("config.toml"),
        "developer_instructions='private base'",
    )
    .unwrap();
    fs::write(
        home.join("work.config.toml"),
        "developer_instructions=\"\"\"private\nrule\"\"\"",
    )
    .unwrap();
    for name in ["work", "../outside", r"sub\dir", "/abs"] {
        expect_codex_warning(d, &["--profile", name]);
    }
    fs::write(home.join("config.toml"), "profile='../outside'").unwrap();
    expect_codex_warning(d, &[]);
}

#[test]
fn codex_appends_to_only_the_last_instruction_override() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    let args = run(
        d,
        &[
            "codex",
            "-c",
            "developer_instructions='first'",
            "exec",
            "-c",
            "developer_instructions='last'",
            "task",
        ],
    );
    let (_, tail) = args
        .split_once("-c\ndeveloper_instructions='first'\nexec\n-c\n")
        .unwrap();
    assert!(manager_override(tail).starts_with("last\n\n"));
    assert_eq!(args.matches("Parley manager").count(), 1);
}

#[test]
fn codex_ignore_user_config_still_checks_profile_project_and_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    let home = d.join(".codex");
    fs::create_dir(&home).unwrap();
    fs::write(
        home.join("config.toml"),
        "profile='work'\ndeveloper_instructions='private base'",
    )
    .unwrap();
    fs::write(
        home.join("work.config.toml"),
        "developer_instructions='chosen'",
    )
    .unwrap();
    let launch = |extra: &[&str]| {
        let mut args = vec!["codex", "exec", "--ignore-user-config"];
        args.extend_from_slice(extra);
        let role = manager_override(&run(d, &args));
        assert!(!role.contains("private base"));
        role
    };
    assert!(launch(&[]).starts_with("Parley launched"));
    assert!(launch(&["-p", "work"]).starts_with("chosen\n\n"));
    assert!(launch(&["-c", "developer_instructions='cli'"]).starts_with("cli\n\n"));
    fs::create_dir_all(d.join("work/.codex")).unwrap();
    fs::write(
        d.join("work/.codex/config.toml"),
        "developer_instructions='private project'",
    )
    .unwrap();
    expect_codex_warning(d, &["exec", "--ignore-user-config", "--cd", "work"]);
}

#[test]
fn agy_cache_refreshes_after_a_day_and_keeps_good_data_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let path = d.join(".config/parley/agy-models.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, r#"["old-choice"]"#).unwrap();
    cli(d, "agy", r#"test "$1" = models || exit 1; echo new-choice"#);
    let catalog = || serde_json::from_str::<Value>(&run(d, &["models", "--json"])).unwrap();
    assert_eq!(catalog()["agy"]["models"], json!(["old-choice"]));
    let age = || {
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86500))
            .unwrap()
    };
    age();
    assert_eq!(catalog()["agy"]["models"], json!(["new-choice"]));
    age();
    cli(d, "agy", "echo wrong-choice; exit 1");
    assert_eq!(catalog()["agy"]["models"], json!(["new-choice"]));
    assert!(catalog()["agy"]["age_seconds"].as_u64().unwrap() >= 86400);
}

#[test]
fn interactive_launch_refreshes_agy_without_waiting_for_it() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(
        d,
        "agy",
        r#"test "$1" = models || exit 1
while ! test -f coordinator; do /bin/sleep 0.02; done
echo future-choice"#,
    );
    cli(d, "codex", ": > coordinator");
    let start = std::time::Instant::now();
    run(d, &["codex", "--private"]);
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
    let path = d.join(".config/parley/agy-models.json");
    while !path.exists() {
        assert!(start.elapsed() < std::time::Duration::from_secs(4));
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(fs::read_to_string(path).unwrap(), r#"["future-choice"]"#);
}

#[test]
fn demo_does_not_pick_a_model_from_the_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    cli(
        d,
        "pi",
        r#"printf '%s\n' "$@" > pi.args
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}'"#,
    );
    fs::create_dir_all(d.join(".pi/agent")).unwrap();
    fs::write(
        d.join(".pi/agent/models.json"),
        r#"{"providers":{"lmstudio":{"models":[{"id":"only-option"}]}}}"#,
    )
    .unwrap();
    let out = parley(d).arg("demo").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Podaj model Pi"));
    assert!(!d.join("pi.args").exists());
    run(d, &["demo", "chosen", "future"]);
    let args = fs::read_to_string(d.join("pi.args")).unwrap();
    assert!(
        args.contains("--model\nchosen\n--thinking\nfuture"),
        "{args}"
    );
}

#[test]
fn codex_array_rows_cannot_hide_a_later_profile() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    cli(d, "codex", r#"printf '%s\n' "$@""#);
    let home = d.join(".codex");
    fs::create_dir(&home).unwrap();
    let config = "matrix = [\n  [1, 2]\n]\nprofile = \"work\"\n";
    let profile = "developer_instructions = 'private instructions'";
    fs::write(home.join("config.toml"), config).unwrap();
    fs::write(home.join("work.config.toml"), profile).unwrap();
    expect_codex_warning(d, &[]);
    assert_eq!(
        fs::read_to_string(home.join("config.toml")).unwrap(),
        config
    );
    assert_eq!(
        fs::read_to_string(home.join("work.config.toml")).unwrap(),
        profile
    );
}
