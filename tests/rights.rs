//! Agents of every CLI get the rights of the manager. This compares the
//! complete arguments of the started processes, not an intermediate value.
mod common;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

const AGENTS: [(&str, &str); 4] = [
    ("claude", "sonnet"),
    ("codex", "test-gpt"),
    ("agy", "orbit-4-wave-high"),
    ("pi", "sample/local"),
];

fn parley(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.current_dir(root)
        .env_clear()
        .env("PATH", format!("{}:/bin:/usr/bin", root.display()))
        .env("PI_CODING_AGENT_DIR", root)
        .env("HOME", common::home(root));
    cmd
}

/// Every CLI prints its launch as a manager and saves its arguments as an agent.
fn install(root: &Path) {
    for (name, _) in AGENTS {
        let answer = match name {
            "claude" => r#"{"type":"result","subtype":"success","result":"ok"}"#,
            "codex" => {
                r#"{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}
{"type":"turn.completed"}"#
            }
            "agy" => {
                r#"{"event":"init","conversation_id":"agy-conv-1"}
{"event":"result","result":{"status":"SUCCESS","response":"ok"}}"#
            }
            _ => {
                r#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}]}}"#
            }
        };
        let path = root.join(name);
        fs::write(
            &path,
            format!(
                r#"#!/bin/sh
case "$1" in --version|models|login|usage|app-server) exit 1 ;; esac
if test -z "$PARLEY_WORKER"; then
    printf '%s\n' "$PARLEY_HOOK_ACCESS" "${{PARLEY_HOOK_SESSION:-native}}"
    printf '%s\n' "PARLEY_HOOK_OPTIONS=\"$(printf %s "$PARLEY_HOOK_OPTIONS" | sed 's/["\\]/\\&/g')\"" "$@"
    exit 0
fi
cat > "$0.in"
printf '%s\n' "$@" > "$0.args"
cat <<'EOF'
{answer}
EOF
"#
            ),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

struct Manager<'a> {
    root: &'a Path,
    host: &'a str,
    access: String,
    session: String,
    meta: Value,
    server: Child,
    out: BufReader<ChildStdout>,
}

/// The options that a CLI hands to its team server, from its environment (Pi)
/// or its arguments. The first value that is not empty counts.
fn server_options(text: &str) -> String {
    text.split("PARLEY_HOOK_OPTIONS")
        .skip(1)
        .filter_map(|rest| {
            let value = rest.strip_prefix("\":").or(rest.strip_prefix('='))?;
            serde_json::Deserializer::from_str(value)
                .into_iter::<String>()
                .next()?
                .ok()
        })
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

impl<'a> Manager<'a> {
    /// Launch the CLI through Parley, as the user does.
    fn launch(root: &'a Path, host: &'a str, options: &[&str]) -> Self {
        let out = parley(root)
            .args([host, "--private", "--no-monitor"])
            .args(options)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        let mut lines = text.lines();
        let access = lines.next().unwrap().to_owned();
        let session = lines.next().unwrap().to_owned();
        let options = server_options(&text);
        let mut cmd = parley(root);
        cmd.args(["team", "serve"]);
        if host != "codex" {
            cmd.args(["--coordinator", host, &session]);
        }
        let mut server = cmd
            .env("PARLEY_PRIVATE", "1")
            .env("PARLEY_HOOK_ACCESS", &access)
            .env("PARLEY_HOOK_OPTIONS", &options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(server.stdout.take().unwrap());
        Self {
            root,
            host,
            access,
            session,
            meta: json!({}),
            server,
            out,
        }
    }

    /// The CLI reports the mode that the user has just selected.
    fn switch(&mut self, mode: &str) {
        // Codex reports its plan mode only through a hook.
        if self.host == "codex" && mode != "plan" {
            let (sandbox, review) = mode.split_once('+').unwrap_or((mode, ""));
            self.meta = json!({"x-codex-turn-metadata":{
                "sandbox_mode":sandbox,"auto_review_enabled":review == "review"}});
            return;
        }
        let mut hook = parley(self.root)
            .args(["team", "hook", self.host, "--role-only"])
            .env("PARLEY_HOOK_ACCESS", &self.access)
            .env("PARLEY_HOOK_SESSION", &self.session)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        writeln!(
            hook.stdin.take().unwrap(),
            "{}",
            json!({"session_id":self.session,"hook_event_name":"PreToolUse","permission_mode":mode})
        )
        .unwrap();
        assert!(hook.wait().unwrap().success());
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        writeln!(
            self.server.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "_meta":self.meta,"name":name,"arguments":args}})
        )
        .unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{line}");
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Arguments of a new agent in each CLI, in the order of AGENTS.
    fn agents(&mut self) -> [String; 4] {
        let agents = AGENTS.map(|(name, model)| {
            let effort = "high";
            json!({"name":name,"backend":name,"model":model,"effort":effort,
                "persistent":false,"task":"check"})
        });
        self.call("spawn", json!({"agents":agents}));
        AGENTS.map(|(name, _)| {
            let end = self.call("wait", json!({"name":name}));
            assert_eq!(end["result"], "ok", "{end}");
            self.call("remove", json!({"name":name}));
            let args = fs::read_to_string(self.root.join(format!("{name}.args"))).unwrap();
            args.trim_end().replace('\n', " ")
        })
    }
}

impl Drop for Manager<'_> {
    fn drop(&mut self) {
        drop(self.server.stdin.take());
        let _ = self.server.wait();
    }
}

/// Complete arguments of a read-only agent, in the order of AGENTS.
const READ: [&str; 4] = [
    "--output-format stream-json --verbose --include-partial-messages --strict-mcp-config --safe-mode --restricted --disable-slash-commands --permission-mode dontAsk --tools Read,Grep,Glob,WebSearch,WebFetch --allowedTools WebSearch WebFetch --no-session-persistence --model sonnet --effort high -p",
    r#"--no-daemon --ask-for-approval never exec --json --skip-git-repo-check --disable plugins --disable apps --disable hooks --disable multi_agent --disable multi_agent_v2 -c default_permissions="parley_read" -c permissions.parley_read.filesystem={":root"="read"} -c permissions.parley_read.network={enabled=true} --ignore-rules -c approval_policy="never" --ephemeral --model test-gpt --effort high -"#,
    r#"--settings {"permissions":{"allow":["read_url(*)"],"deny":["command(*)","write_file(*)","edit_file(*)","mcp(*)","execute_url(*)","download_url(*)"]}} --no-server --input-format stream-json --output-format stream-json --sandbox --disable-slash-commands --model orbit-4-wave-high --print="#,
    "--mode json --provider lmstudio --offline --no-extensions --no-mcp --no-skills --no-context-files --no-prompt-templates --no-approve --tools read,grep,find,ls --no-session --model sample/local --thinking high -p",
];

/// Complete arguments of an agent that may write, with its rights in front.
fn writing(rights: [&str; 4]) -> [String; 4] {
    let rest = [
        r#"--output-format stream-json --verbose --include-partial-messages --permission-prompts none --settings {"deniedMcpServers":[{"serverName":"parley_team"}]} --no-session-persistence --model sonnet --effort high -p"#,
        "--no-daemon exec --json --skip-git-repo-check --ephemeral --model test-gpt --effort high -",
        "--no-server --input-format stream-json --output-format stream-json --model orbit-4-wave-high --print=",
        "--mode json --provider lmstudio --exclude-tools mcp__parley_team__* --no-session --model sample/local --thinking high -p",
    ];
    std::array::from_fn(|i| format!("{} {}", rights[i], rest[i]).trim_start().to_owned())
}

const USER: &str =
    r#"--sandbox=workspace-write -c approval_policy="on-request" -c approvals_reviewer="user""#;
const REVIEW: &str = r#"--sandbox=workspace-write -c approval_policy="on-request" -c approvals_reviewer="auto_review""#;
const ORDINARY: &str = r#"--settings {"agentMode":""}"#;
const FULL: [&str; 4] = [
    "--dangerously-skip-permissions",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-skip-permissions",
    "--perm yolo",
];

fn settings(root: &Path, packages: Value) {
    fs::write(
        root.join("settings.json"),
        json!({"defaultProvider":"lmstudio","defaultModel":"sample/local","packages":packages})
            .to_string(),
    )
    .unwrap();
}

/// Start one manager, switch its mode in a running session and compare.
fn check(host: &str, options: &[&str], steps: &[(&str, Option<[&str; 4]>)]) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    install(root);
    settings(root, json!(["npm:pi-permission-modes"]));
    let mut manager = Manager::launch(root, host, options);
    for (mode, rights) in steps {
        if !mode.is_empty() {
            manager.switch(mode);
        }
        let expected = rights.map_or_else(|| READ.map(String::from), writing);
        for (actual, expected) in manager.agents().iter().zip(expected) {
            assert_eq!(*actual, expected, "{host} {options:?} {mode}");
        }
    }
}

#[test]
fn agents_have_the_mode_of_a_claude_manager() {
    let ask = ["--permission-mode manual", USER, ORDINARY, "--perm default"];
    let auto = [
        "--permission-mode auto",
        REVIEW,
        "--mode auto",
        "--perm build",
    ];
    check(
        "claude",
        &["--allow-dangerously-skip-permissions"],
        &[
            ("plan", None),
            ("default", Some(ask)),
            (
                "dontAsk",
                Some(["--permission-mode dontAsk", ask[1], ask[2], ask[3]]),
            ),
            (
                "acceptEdits",
                Some([
                    "--permission-mode acceptEdits",
                    USER,
                    "--mode accept-edits",
                    "--perm default",
                ]),
            ),
            ("auto", Some(auto)),
            ("bypassPermissions", Some(FULL)),
            ("plan", None),
        ],
    );
    // A report alone never grants what the user has not allowed at launch.
    check(
        "claude",
        &["--permission-mode", "auto"],
        &[("", Some(auto)), ("bypassPermissions", Some(ask))],
    );
}

#[test]
fn agents_have_the_mode_of_a_codex_manager() {
    let own =
        |reviewer: &str| format!(r#"-c approvals_reviewer="{reviewer}" --sandbox workspace-write"#);
    check(
        "codex",
        &[],
        &[
            (
                "",
                Some([
                    "--permission-mode manual",
                    "--sandbox workspace-write",
                    ORDINARY,
                    "--perm default",
                ]),
            ),
            ("read-only", None),
            (
                "workspace-write",
                Some([
                    "--permission-mode acceptEdits",
                    &own("user"),
                    "--mode accept-edits",
                    "--perm default",
                ]),
            ),
            (
                "workspace-write+review",
                Some([
                    "--permission-mode auto",
                    &own("auto_review"),
                    "--mode auto",
                    "--perm build",
                ]),
            ),
            ("danger-full-access", Some(FULL)),
            ("plan", None),
        ],
    );
    // "untrusted" asks before most commands, also inside the sandbox.
    let untrusted = |reported: &str| {
        format!(r#"-c approval_policy="untrusted"{reported} --sandbox workspace-write"#)
    };
    let ask = |own| Some(["--permission-mode manual", own, ORDINARY, "--perm default"]);
    check(
        "codex",
        &["--ask-for-approval", "untrusted"],
        &[
            ("", ask(&untrusted(""))),
            (
                "workspace-write",
                ask(&untrusted(r#" -c approvals_reviewer="user""#)),
            ),
        ],
    );
    check("codex", &["--sandbox", "read-only"], &[("", None)]);
}

#[test]
fn agents_have_the_mode_of_a_pi_manager() {
    check(
        "pi",
        &[],
        &[
            ("plan", None),
            (
                "default",
                Some(["--permission-mode manual", USER, ORDINARY, "--perm default"]),
            ),
            (
                "build",
                Some([
                    "--permission-mode auto",
                    REVIEW,
                    "--mode auto",
                    "--perm build",
                ]),
            ),
            ("yolo", Some(FULL)),
        ],
    );
    // Without the extension Pi itself never asks.
    let mut full = FULL;
    full[3] = "";
    check("pi", &[], &[("none", Some(full))]);
}

#[test]
fn pi_agents_without_permission_modes_lose_tools_instead_of_asking() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    install(root);
    settings(root, json!([]));
    let mut manager = Manager::launch(root, "claude", &[]);
    for (mode, tools) in [
        ("default", "--tools read,grep,find,ls"),
        ("acceptEdits", "--tools read,grep,find,ls,edit,write"),
        ("auto", "--tools read,grep,find,ls,edit,write"),
    ] {
        manager.switch(mode);
        assert_eq!(
            manager.agents()[3],
            writing(["", "", "", tools])[3],
            "{mode}"
        );
    }
}

/// Neither the schemas nor any text for the manager offers lower rights.
#[test]
fn no_tool_or_instruction_offers_lower_rights() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    install(root);
    settings(root, json!([]));
    let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
    let mut request = |method: &str| {
        writeln!(
            manager.server.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"protocolVersion":"2025-11-25","capabilities":{}}})
        )
        .unwrap();
        let mut line = String::new();
        manager.out.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    };
    let guide = request("initialize")["instructions"].to_string();
    let tools = request("tools/list")["tools"].to_string();
    assert!(
        guide.contains("automatically has the rights of this session"),
        "{guide}"
    );
    assert!(tools.contains("set_team") && tools.contains("max_parallel"));
    let models = manager.call("models", json!({})).to_string();
    manager.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"codex","model":"test-gpt","effort":"high"}]}),
    );
    let list = manager.call("list", json!({"detail":true})).to_string();
    for (name, text) in [("guide", &guide), ("tools", &tools), ("models", &models)] {
        for old in [
            "read-only",
            "read_only",
            "workspace-write",
            "\"permissions\"",
        ] {
            assert!(!text.contains(old), "{name}: {old}");
        }
    }
    for text in [&guide, &tools, &models, &list] {
        assert!(!text.contains("team_permissions"), "{text}");
        assert!(!text.to_lowercase().contains("requires workspace-write"));
    }
}

/// AGY takes the project from PWD and denies writes outside of it.
#[test]
fn agy_gets_the_real_path_of_a_linked_project() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    install(&root);
    settings(&root, json!([]));
    fs::write(
        root.join("agy"),
        "#!/bin/sh\ntest -n \"$PARLEY_WORKER\" || exit 1\ncat >/dev/null\nprintf %s \"$PWD\" > \"$HOME/agy.pwd\"\necho '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"ok\"}}'\n",
    )
    .unwrap();
    let project = root.join("project");
    let link = root.join("link");
    fs::create_dir(&project).unwrap();
    std::os::unix::fs::symlink(&project, &link).unwrap();
    let mut server = parley(&root)
        .args(["team", "serve"])
        .current_dir(&link)
        .env("PWD", &link)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(server.stdout.take().unwrap());
    for (name, args) in [
        (
            "spawn",
            json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","task":"check"}]}),
        ),
        ("wait", json!({"name":"a"})),
    ] {
        writeln!(
            server.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})
        )
        .unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert!(line.contains("\"isError\":false"), "{line}");
    }
    drop(server.stdin.take());
    assert!(server.wait().unwrap().success());
    assert_eq!(
        fs::read_to_string(root.join("agy.pwd")).unwrap(),
        project.to_str().unwrap()
    );
}

/// A worker that delegates "split" and lets the test decide when turns end.
fn delegating(root: &Path) {
    fs::write(
        root.join("claude"),
        r#"#!/bin/sh
case "$1" in --version) exit 1 ;; esac
if test -z "$PARLEY_WORKER"; then
    printf '%s\n' "$PARLEY_HOOK_ACCESS" "$PARLEY_HOOK_SESSION"
    exit 0
fi
input=$(cat)
result=ok
name=again
case "$input" in
  *"You are kid."*) name=kid ;;
  *"Child results"*) name=summary ;;
  *split)
    name=split
    : > split.started
    while ! test -f go; do sleep 0.02; done
    result='{\"parley\":1,\"spawn\":[{\"name\":\"kid\",\"role\":\"helper\",\"task\":\"look\"}]}' ;;
  *slow)
    name=slow
    : > slow.started
    while ! test -f finish; do sleep 0.02; done ;;
esac
printf '%s\n' "$@" > "$name.tmp"
mv "$name.tmp" "$name.args"
echo '{"type":"system","subtype":"init","session_id":"fixture"}'
printf '{"type":"result","subtype":"success","result":"%s"}\n' "$result"
"#,
    )
    .unwrap();
}

fn appears(path: &Path) -> String {
    for _ in 0..500 {
        if let Ok(text) = fs::read_to_string(path) {
            return text.replace('\n', " ");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("missing {}", path.display());
}

#[test]
fn a_new_mode_reaches_existing_agents_and_delegated_work() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    install(root);
    settings(root, json!([]));
    delegating(root);
    let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
    manager.switch("auto");
    let agent = json!({"name":"a","backend":"claude","model":"sonnet","effort":"high",
        "delegate":true,"task":"split"});
    let row = manager.call("spawn", json!({"agents":[agent]}));
    assert!(row[0].get("mode_warning").is_none(), "{row}");
    appears(&root.join("split.started"));
    // No call follows the switch. The end of the turn alone starts new work.
    manager.switch("plan");
    fs::write(root.join("go"), "").unwrap();
    assert!(appears(&root.join("split.args")).contains("--permission-mode auto"));
    for name in ["kid.args", "summary.args"] {
        let args = appears(&root.join(name));
        assert!(
            args.contains("--permission-mode dontAsk --tools Read"),
            "{name}: {args}"
        );
    }
    assert_eq!(manager.call("wait", json!({"name":"a"}))["result"], "ok");
    // The same agent follows each later switch.
    for (mode, expected) in [
        ("acceptEdits", "acceptEdits"),
        ("plan", "dontAsk"),
        ("auto", "auto"),
    ] {
        manager.switch(mode);
        let _ = fs::remove_file(root.join("again.args"));
        manager.call("send", json!({"name":"a","message":"next"}));
        manager.call("wait", json!({"name":"a"}));
        let args = appears(&root.join("again.args"));
        assert!(
            args.contains(&format!("--permission-mode {expected} ")),
            "{mode}: {args}"
        );
    }
    // A running turn is listed with the mode it started with.
    manager.call("send", json!({"name":"a","message":"slow"}));
    appears(&root.join("slow.started"));
    manager.switch("plan");
    let list = manager.call("list", json!({"name":"a"}));
    assert_eq!(list["settings"]["mode"], "read-only");
    assert_eq!(list["agents"][0]["access"]["mode"], "auto", "{list}");
    fs::write(root.join("finish"), "").unwrap();
    manager.call("wait", json!({"name":"a"}));
    let list = manager.call("list", json!({"name":"a"}));
    assert_eq!(list["agents"][0]["access"]["mode"], "read-only");
}

#[test]
fn a_denial_of_the_user_holds_in_every_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    install(root);
    settings(root, json!([]));
    fs::create_dir(root.join(".codex")).unwrap();
    fs::write(
        root.join(".codex/config.toml"),
        "[mcp_servers.docs]\ncommand=\"docs\"\n",
    )
    .unwrap();
    let start = |host, options: &[&str], mode: &str| {
        let mut manager = Manager::launch(root, host, options);
        if !mode.is_empty() {
            manager.switch(mode);
        }
        manager.agents()
    };
    // Codex without edits is a complete read-only agent.
    let [claude, codex, ..] = start(
        "claude",
        &["--permission-mode=auto", "--disallowedTools", "Edit,Write"],
        "auto",
    );
    assert!(
        claude.contains("--disallowedTools Edit Write --permission-mode auto"),
        "{claude}"
    );
    for part in [
        r#"mcp_servers={"docs".enabled=false"#,
        "--ask-for-approval never exec",
        "--disable plugins --disable apps --disable hooks",
        r#"default_permissions="parley_read""#,
        "--ignore-rules",
    ] {
        assert!(codex.contains(part), "{part}: {codex}");
    }
    assert!(!codex.contains("workspace-write"), "{codex}");
    let mut manager = Manager::launch(
        root,
        "claude",
        &["--permission-mode=auto", "--disallowedTools", "Edit"],
    );
    manager.switch("auto");
    let agents = ["codex", "claude"]
        .map(|n| json!({"name":n,"backend":n,"model":"test-gpt","effort":"high"}));
    manager.call("spawn", json!({"agents":agents}));
    let list = manager.call("list", json!({}));
    let access = |i: usize| &list["agents"][i]["access"];
    assert_eq!(access(0)["mode"], "read-only", "{list}");
    assert!(access(0)["reason"].as_str().unwrap().contains("Edit"));
    assert_eq!(access(1)["mode"], "auto");
    assert!(access(1).get("reason").is_none());
    drop(manager);
    // A read-only mode does not give back what the user has turned off.
    let [claude, codex, agy, _] = start("claude", &["--tools", "Read"], "plan");
    assert!(
        claude.contains("--disallowedTools Grep Glob WebSearch WebFetch"),
        "{claude}"
    );
    assert!(codex.contains(r#"web_search="disabled""#), "{codex}");
    assert!(
        agy.contains("read_url(*)") && !agy.contains("allow"),
        "{agy}"
    );
    let [claude, codex, ..] = start("codex", &["-c", "web_search=\"disabled\""], "read-only");
    assert!(
        claude.contains("--disallowedTools WebSearch WebFetch"),
        "{claude}"
    );
    assert!(codex.contains(r#"-c web_search="disabled""#), "{codex}");
    // Pi without the extension is limited by its tools alone.
    let [claude, codex, agy, pi] = start("pi", &["--no-builtin-tools"], "none");
    assert!(
        claude.contains("--disallowedTools Read Grep Glob Bash Edit Write"),
        "{claude}"
    );
    assert!(codex.contains("parley_read"), "{codex}");
    assert!(agy.contains("command(*)"), "{agy}");
    assert!(pi.contains("--no-tools"), "{pi}");
    for args in [&claude, &codex, &agy] {
        assert!(!args.contains("dangerously"), "{args}");
    }
}

#[test]
fn an_unknown_codex_mode_drops_the_bypass_and_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    install(root);
    settings(root, json!([]));
    let mut manager = Manager::launch(root, "codex", &[]);
    manager.switch("danger-full-access");
    assert!(manager.agents()[1].contains("--dangerously-bypass"));
    manager.switch("future-mode");
    let list = manager.call("list", json!({}));
    assert_eq!(list["settings"]["mode"], "ask");
    assert!(
        list["mode_warning"]
            .as_str()
            .unwrap()
            .contains("Tell the user")
    );
    for args in manager.agents() {
        assert!(
            !args.contains("dangerously") && !args.contains("yolo"),
            "{args}"
        );
    }
}

#[test]
fn agy_auto_gets_sandbox_guidance_across_switches_and_resume_without_extra_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    install(root);
    settings(root, json!(["npm:pi-permission-modes"]));
    let read_in = |name: &str| fs::read_to_string(root.join(format!("{name}.in"))).unwrap();
    let read_args = |name: &str| {
        fs::read_to_string(root.join(format!("{name}.args")))
            .unwrap()
            .trim_end()
            .replace('\n', " ")
    };

    let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
    manager.switch("auto");
    let args = manager.agents();
    assert_eq!(args[2], writing(["", "", "--mode auto", ""])[2]);
    assert!(
        !args[2].contains("--dangerously-skip-permissions") && !args[2].contains("command(*)"),
        "{}",
        args[2]
    );
    let agy_in = read_in("agy");
    for phrase in [
        "BypassSandbox: true",
        "Auto mode evaluates approval",
        "Do not bypass a refusal",
        "Never call a test failed when only the sandbox blocked it",
    ] {
        assert!(agy_in.contains(phrase), "missing {phrase:?} in {agy_in}");
    }
    for other in ["claude", "codex", "pi"] {
        assert!(
            !read_in(other).contains("BypassSandbox"),
            "{other} should not receive AGY sandbox guidance"
        );
    }

    // Read, Ask and Edits must omit the guidance on AGY too.
    for (mode, expected) in [
        ("plan", None),
        (
            "default",
            Some(["--permission-mode manual", USER, ORDINARY, "--perm default"]),
        ),
        (
            "acceptEdits",
            Some([
                "--permission-mode acceptEdits",
                USER,
                "--mode accept-edits",
                "--perm default",
            ]),
        ),
    ] {
        manager.switch(mode);
        let got = manager.agents();
        let want = expected.map_or_else(|| READ.map(String::from), writing);
        assert_eq!(got[2], want[2], "{mode}");
        assert!(
            !read_in("agy").contains("BypassSandbox"),
            "mode={mode} should not get BypassSandbox guidance"
        );
    }

    // Persistent AGY agent resumed across mode switches (acceptEdits -> auto -> acceptEdits).
    manager.switch("acceptEdits");
    manager.call(
        "spawn",
        json!({"agents":[{"name":"worker","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":true,"task":"turn 1"}]}),
    );
    assert_eq!(
        manager.call("wait", json!({"name":"worker"}))["result"],
        "ok"
    );
    assert!(!read_in("agy").contains("BypassSandbox"));

    manager.switch("auto");
    manager.call("send", json!({"name":"worker","message":"turn 2"}));
    assert_eq!(
        manager.call("wait", json!({"name":"worker"}))["result"],
        "ok"
    );
    let resumed_args = read_args("agy");
    assert!(
        resumed_args.contains("--conversation agy-conv-1")
            && resumed_args.contains("--mode auto")
            && !resumed_args.contains("--dangerously-skip-permissions")
            && !resumed_args.contains("command(*)"),
        "{resumed_args}"
    );
    assert!(read_in("agy").contains("BypassSandbox: true"));

    manager.switch("acceptEdits");
    manager.call("send", json!({"name":"worker","message":"turn 3"}));
    assert_eq!(
        manager.call("wait", json!({"name":"worker"}))["result"],
        "ok"
    );
    assert!(!read_in("agy").contains("BypassSandbox"));
    drop(manager);

    // Full mode (--dangerously-skip-permissions) must also omit the Auto sandbox guidance.
    let mut full = Manager::launch(root, "claude", &["--dangerously-skip-permissions"]);
    let got = full.agents();
    assert_eq!(got[2], writing(FULL)[2]);
    assert!(!read_in("agy").contains("BypassSandbox"));
    drop(full);

    // Denied shell in Auto mode must not advise BypassSandbox.
    let mut no_shell = Manager::launch(
        root,
        "claude",
        &["--permission-mode", "auto", "--disallowedTools", "Bash"],
    );
    no_shell.switch("auto");
    let got = no_shell.agents();
    assert!(got[2].contains("command(*)"), "{}", got[2]);
    assert!(!read_in("agy").contains("BypassSandbox"));
    drop(no_shell);

    // Codex with approval_policy=never keeps --mode auto on AGY but omits BypassSandbox,
    // and newer turn metadata overrides the launch approval_policy.
    let mut codex_never = Manager::launch(
        root,
        "codex",
        &[
            "--sandbox",
            "workspace-write",
            "-a",
            "never",
            "-c",
            "approvals_reviewer=auto_review",
        ],
    );
    let got = codex_never.agents();
    assert_eq!(got[2], writing(["", "", "--mode auto", ""])[2]);
    assert!(!read_in("agy").contains("BypassSandbox"));
    codex_never.meta = json!({"x-codex-turn-metadata":{
        "sandbox_mode":"workspace-write","auto_review_enabled":true,"approval_policy":"on-request"}});
    let got = codex_never.agents();
    assert_eq!(got[2], writing(["", "", "--mode auto", ""])[2]);
    assert!(read_in("agy").contains("BypassSandbox: true"));
    codex_never.meta = json!({"x-codex-turn-metadata":{
        "sandbox_mode":"workspace-write","auto_review_enabled":true,"approval_policy":"never"}});
    let got = codex_never.agents();
    assert_eq!(got[2], writing(["", "", "--mode auto", ""])[2]);
    assert!(!read_in("agy").contains("BypassSandbox"));
}
