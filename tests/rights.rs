//! Agents of every CLI get the rights of the manager. This compares the
//! complete arguments of the started processes, not an intermediate value.
mod common;
#[path = "common/grok.rs"]
pub mod grok;
#[path = "common/stdio.rs"]
mod stdio;
#[path = "common/grok_window.rs"]
pub mod window;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

/// Temporary directory for a test whose HOME must not sit under `/tmp`
/// (otherwise Parley rightly refuses to grant AGY `write_file(/tmp)`).
fn test_root() -> tempfile::TempDir {
    let tmp_canon = fs::canonicalize("/tmp").unwrap_or_else(|_| PathBuf::from("/tmp"));
    let under_tmp = |p: &Path| {
        fs::canonicalize(p)
            .map(|c| c == tmp_canon || c.starts_with(&tmp_canon))
            .unwrap_or(false)
    };
    if !under_tmp(&std::env::temp_dir()) {
        return tempfile::tempdir().unwrap();
    }
    let var_tmp = Path::new("/var/tmp");
    if var_tmp.is_dir()
        && !under_tmp(var_tmp)
        && let Ok(dir) = tempfile::tempdir_in(var_tmp)
    {
        return dir;
    }
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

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
        .envs(common::env(root));
    cmd
}

/// Every CLI prints its launch as a manager and saves its arguments as an agent.
fn install(root: &Path) {
    for (name, _) in AGENTS {
        let answer = match name {
            "claude" => r#"{"type":"result","subtype":"success","result":"ok"}"#,
            "codex" => {
                r#"{"type":"thread.started","thread_id":"codex-1"}
{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}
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
printf '%s\n' "$@" > "$0.tmp"
mv "$0.tmp" "$0.args"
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
        let (mut cmd, access, session) = Self::server_command(root, host, options);
        let mut server = cmd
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

    fn server_command(root: &Path, host: &str, options: &[&str]) -> (Command, String, String) {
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
        cmd.env("PARLEY_PRIVATE", "1")
            .env("PARLEY_HOOK_ACCESS", &access)
            .env("PARLEY_HOOK_OPTIONS", options);
        (cmd, access, session)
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
    r#"--output-format stream-json --verbose --include-partial-messages --permission-mode plan --permission-prompts none --settings {"deniedMcpServers":[{"serverName":"parley_team"}]} --no-session-persistence --model sonnet --effort high -p"#,
    r#"--no-daemon --ask-for-approval never exec --json --skip-git-repo-check --disable plugins --disable apps --disable hooks --disable multi_agent --disable multi_agent_v2 -c default_permissions="parley_read" -c permissions.parley_read.filesystem={":root"="read"} -c permissions.parley_read.network={enabled=true} --ignore-rules -c approval_policy="never" --ephemeral --model test-gpt --effort high -"#,
    r#"--settings {"permissions":{"allow":["read_url(*)"],"deny":["command(*)","write_file(*)","edit_file(*)","mcp(*)","execute_url(*)","download_url(*)"]}} --no-server --input-format stream-json --output-format stream-json --sandbox --disable-slash-commands --model orbit-4-wave-high --print="#,
    "--mode json --provider lmstudio --offline --no-extensions --no-mcp --no-skills --no-context-files --no-prompt-templates --no-approve --tools read,grep,find,ls --no-session --model sample/local --thinking high -p",
];

fn reading(host: &str) -> [String; 4] {
    let mut expected = READ.map(String::from);
    if host != "claude" {
        expected[0] = r#"--output-format stream-json --verbose --include-partial-messages --permission-mode plan --strict-mcp-config --disable-slash-commands --tools Read,Grep,Glob,WebSearch,WebFetch --permission-prompts none --settings {"deniedMcpServers":[{"serverName":"parley_team"}],"disableAllHooks":true} --no-session-persistence --model sonnet --effort high -p"#.into();
    }
    if host == "codex" {
        expected[1] = r#"--no-daemon --ask-for-approval never exec --json --skip-git-repo-check --disable plugins --disable apps --disable hooks --disable multi_agent --disable multi_agent_v2 --sandbox read-only --ignore-rules -c approval_policy="never" --ephemeral --model test-gpt --effort high -"#.into();
    }
    expected
}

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
const ASK_CODEX: &str =
    r#"--sandbox=read-only -c approval_policy="on-request" -c approvals_reviewer="user""#;
const REVIEW: &str = r#"--sandbox=workspace-write -c approval_policy="on-request" -c approvals_reviewer="auto_review""#;
const ORDINARY: &str = r#"--settings {"agentMode":"","permissions":{"ask":["write_file(*)"]}}"#;
const FULL: [&str; 4] = [
    "--dangerously-skip-permissions",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-skip-permissions",
    "--perm yolo",
];

/// Expected AGY flags when Parley adds system temp write_file rules (under env_clear, no TMPDIR).
fn agy_temp(mode_flag: &str) -> String {
    let mut dirs = vec!["/tmp".to_owned()];
    if let Ok(canon) = fs::canonicalize("/tmp") {
        let s = canon.to_string_lossy().trim_end_matches('/').to_owned();
        if !dirs.contains(&s) {
            dirs.push(s);
        }
    }
    let allow: Vec<_> = dirs
        .into_iter()
        .map(|d| format!("write_file({d})"))
        .collect();
    format!(
        "--settings {} {mode_flag}",
        json!({"permissions":{"allow":allow}})
    )
}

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
    let tmp = test_root();
    let root = tmp.path();
    install(root);
    settings(root, json!(["npm:pi-permission-modes"]));
    let mut manager = Manager::launch(root, host, options);
    for (mode, rights) in steps {
        if !mode.is_empty() {
            manager.switch(mode);
        }
        let expected = rights.map_or_else(|| reading(host), writing);
        let review = expected[1].contains("auto_review");
        for (actual, expected) in manager.agents().iter().zip(expected) {
            assert_eq!(*actual, expected, "{host} {options:?} {mode}");
        }
        for cli in ["codex", "agy", "claude", "pi"] {
            let input = fs::read_to_string(root.join(format!("{cli}.in"))).unwrap();
            assert_eq!(
                input.contains("require_escalated"),
                review && cli == "codex",
                "{host} {mode} {cli}"
            );
        }
    }
}

#[test]
fn agents_have_the_mode_of_a_claude_manager() {
    let agy_auto = agy_temp("--mode auto");
    let ask = [
        "--permission-mode manual",
        ASK_CODEX,
        ORDINARY,
        "--perm default",
    ];
    let auto = [
        "--permission-mode auto",
        REVIEW,
        agy_auto.as_str(),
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

fn agy_codex_edits() -> String {
    let mut dirs = vec!["/tmp".to_owned()];
    if let Ok(canon) = fs::canonicalize("/tmp") {
        let s = canon.to_string_lossy().trim_end_matches('/').to_owned();
        if !dirs.contains(&s) {
            dirs.push(s);
        }
    }
    let allow: Vec<_> = dirs
        .into_iter()
        .map(|d| format!("write_file({d})"))
        .collect();
    format!(
        "--settings {} --mode accept-edits --sandbox",
        json!({"permissions":{"allow":allow},"toolPermission":"proceed-in-sandbox"})
    )
}

#[test]
fn agents_have_the_mode_of_a_codex_manager() {
    let agy_edits = agy_codex_edits();
    let agy_auto = agy_temp("--mode auto");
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
                    agy_edits.as_str(),
                    "--perm default",
                ]),
            ),
            (
                "workspace-write+review",
                Some([
                    "--permission-mode auto",
                    &own("auto_review"),
                    agy_auto.as_str(),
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
    let agy_auto = agy_temp("--mode auto");
    check(
        "pi",
        &[],
        &[
            ("plan", None),
            (
                "default",
                Some([
                    "--permission-mode manual",
                    ASK_CODEX,
                    ORDINARY,
                    "--perm default",
                ]),
            ),
            (
                "build",
                Some([
                    "--permission-mode auto",
                    REVIEW,
                    agy_auto.as_str(),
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
    let tmp = test_root();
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
    let tmp = test_root();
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
    let tmp = test_root();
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
    let tmp = test_root();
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
            args.contains("--permission-mode plan --permission-prompts none"),
            "{name}: {args}"
        );
    }
    assert_eq!(manager.call("wait", json!({"name":"a"}))["result"], "ok");
    // The same agent follows each later switch.
    for (mode, expected) in [
        ("acceptEdits", "acceptEdits"),
        ("plan", "plan"),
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
    let plan = list["agents"][0]["access"].clone();
    assert_eq!(plan["mcp"], "CLI policy and project trust");
    fs::remove_file(root.join("slow.started")).unwrap();
    fs::remove_file(root.join("finish")).unwrap();
    manager.call("send", json!({"name":"a","message":"slow"}));
    appears(&root.join("slow.started"));
    manager.switch("auto");
    let list = manager.call("list", json!({"name":"a"}));
    assert_eq!(list["settings"]["mode"], "auto");
    assert_eq!(list["agents"][0]["access"], plan);
    fs::write(root.join("finish"), "").unwrap();
    manager.call("wait", json!({"name":"a"}));
}

#[test]
fn a_denial_of_the_user_holds_in_every_mode() {
    let tmp = test_root();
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
        claude.contains("--disallowedTools Grep Glob WebSearch WebFetch")
            && claude.contains("--tools Read --output-format"),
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
    let tmp = test_root();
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
fn resumed_codex_only_requests_escalation_when_the_current_reviewer_can_approve() {
    let tmp = test_root();
    let root = tmp.path();
    install(root);
    let mut manager = Manager::launch(
        root,
        "codex",
        &["--sandbox", "workspace-write", "-a", "never"],
    );
    for (i, (policy, auto, guide)) in [
        ("never", true, false),
        ("on-request", true, true),
        ("on-request", false, false),
        ("never", true, false),
    ]
    .into_iter()
    .enumerate()
    {
        manager.meta = json!({"x-codex-turn-metadata":{"sandbox_mode":"workspace-write","auto_review_enabled":auto,"approval_policy":policy}});
        if i == 0 {
            manager.call("spawn",json!({"agents":[{"name":"worker","backend":"codex","model":"test-gpt","effort":"high","persistent":true,"task":"check"}]}));
        } else {
            manager.call("send", json!({"name":"worker","message":"again"}));
        }
        let end = manager.call("wait", json!({"name":"worker"}));
        assert_eq!(end["result"], "ok", "{end}");
        let args = fs::read_to_string(root.join("codex.args")).unwrap();
        assert_eq!(args.contains("resume\ncodex-1"), i > 0, "{args}");
        assert!(
            args.contains(&format!("approval_policy={}", json!(policy))),
            "{args}"
        );
        let input = fs::read_to_string(root.join("codex.in")).unwrap();
        for part in [
            "require_escalated",
            "git worktree",
            "localhost",
            "simulators",
            "Never bypass a refusal",
            "test failure",
        ] {
            assert_eq!(input.contains(part), guide, "{i} {input}");
        }
    }
}

#[test]
fn agy_auto_gets_sandbox_guidance_across_switches_and_resume_without_extra_flags() {
    let tmp = test_root();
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

    let agy_auto = agy_temp("--mode auto");
    let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
    manager.switch("auto");
    let args = manager.agents();
    assert_eq!(args[2], writing(["", "", agy_auto.as_str(), ""])[2]);
    assert!(
        !args[2].contains("--dangerously-skip-permissions") && !args[2].contains("command(*)"),
        "{}",
        args[2]
    );
    let agy_in = read_in("agy");
    for phrase in [
        "BypassSandbox: true",
        "writes to .git (add, commit, checkout, worktree)",
        "simulators, devices, browsers",
        "Avoid reading .env files unless needed",
        "existing non-git file outside the project, added directories, and temp directories",
        "choose run_command with BypassSandbox: true up front",
        "Auto mode evaluates approval",
        "If auto mode refuses an operation, never retry or work around it",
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
            Some([
                "--permission-mode manual",
                ASK_CODEX,
                ORDINARY,
                "--perm default",
            ]),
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
    assert!(!read_in("codex").contains("require_escalated"));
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
    assert!(got[1].contains(r#"approval_policy="never""#), "{}", got[1]);
    assert!(!read_in("codex").contains("require_escalated"));
    assert_eq!(got[2], writing(["", "", agy_auto.as_str(), ""])[2]);
    assert!(!read_in("agy").contains("BypassSandbox"));
    codex_never.meta = json!({"x-codex-turn-metadata":{
        "sandbox_mode":"workspace-write","auto_review_enabled":true,"approval_policy":"on-request"}});
    let got = codex_never.agents();
    assert!(
        got[1].contains(r#"approval_policy="on-request""#),
        "{}",
        got[1]
    );
    assert!(read_in("codex").contains("require_escalated"));
    assert_eq!(got[2], writing(["", "", agy_auto.as_str(), ""])[2]);
    assert!(read_in("agy").contains("BypassSandbox: true"));
    codex_never.meta = json!({"x-codex-turn-metadata":{
        "sandbox_mode":"workspace-write","auto_review_enabled":true,"approval_policy":"never"}});
    let got = codex_never.agents();
    assert!(got[1].contains(r#"approval_policy="never""#), "{}", got[1]);
    assert!(!read_in("codex").contains("require_escalated"));
    assert_eq!(got[2], writing(["", "", agy_auto.as_str(), ""])[2]);
    assert!(!read_in("agy").contains("BypassSandbox"));
}

#[test]
fn agy_inherits_manager_add_dir_and_preserves_user_deny_rules_without_widening_plan() {
    let tmp = test_root();
    let root = tmp.path();
    let extra = root.join("extra-work");
    fs::create_dir(&extra).unwrap();
    install(root);
    settings(root, json!(["npm:pi-permission-modes"]));
    let agy_cfg = common::home(root).join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(agy_cfg.parent().unwrap()).unwrap();
    let user_cfg = json!({"permissions":{"deny":["write_file(/tmp/secret-dir)"]}}).to_string();
    fs::write(&agy_cfg, &user_cfg).unwrap();

    let mut manager = Manager::launch(
        root,
        "claude",
        &[
            "--permission-mode",
            "auto",
            "--add-dir",
            extra.to_str().unwrap(),
        ],
    );
    manager.switch("auto");
    let [claude, codex, agy, _] = manager.agents();
    let expected_dir = format!("--add-dir {}", extra.display());
    for args in [&claude, &codex, &agy] {
        assert!(args.contains(&expected_dir), "{args}");
    }
    assert!(agy.contains("write_file(/tmp)"), "{agy}");
    assert!(agy.contains("write_file(/tmp/secret-dir)"), "{agy}");
    assert!(!agy.contains("--dangerously-skip-permissions"), "{agy}");

    // Switching to default (Ask) under Claude with --add-dir must NOT pass --add-dir to Codex
    // and runs Codex in read-only sandbox with a clear reason in list.
    manager.switch("default");
    let [claude_ask, codex_ask, agy_ask, _] = manager.agents();
    assert!(claude_ask.contains(&expected_dir), "{claude_ask}");
    assert!(agy_ask.contains(&expected_dir), "{agy_ask}");
    assert!(
        codex_ask.contains("--sandbox=read-only") && !codex_ask.contains(&expected_dir),
        "{codex_ask}"
    );
    // Running Codex started in Ask keeps permissions="read-only" and access.shell="read-only sandbox"
    // even after the manager switches from Ask to Auto while Codex is still running.
    let orig_codex = fs::read_to_string(root.join("codex")).unwrap();
    fs::write(
        root.join("codex"),
        r#"#!/bin/sh
case "$1" in --version|models|login|usage|app-server) exit 1 ;; esac
test -n "$PARLEY_WORKER" || exit 1
cat > /dev/null
: > "$PWD/cx.running"
while ! test -f "$PWD/cx.go"; do sleep 0.01; done
echo '{"type":"thread.started","thread_id":"codex-ask-run"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}'
echo '{"type":"turn.completed"}'
"#,
    )
    .unwrap();
    fs::set_permissions(root.join("codex"), fs::Permissions::from_mode(0o700)).unwrap();
    manager.call(
        "spawn",
        json!({"agents":[{"name":"cx","backend":"codex","model":"test-gpt","effort":"high","task":"hi"}]}),
    );
    appears(&root.join("cx.running"));
    manager.switch("auto");
    let listed = manager.call("list", json!({"name":"cx"}));
    assert_eq!(listed["agents"][0]["permissions"], "read-only", "{listed}");
    assert_eq!(listed["agents"][0]["access"]["mode"], "ask", "{listed}");
    assert_eq!(
        listed["agents"][0]["access"]["shell"], "read-only sandbox",
        "{listed}"
    );
    assert!(
        listed["agents"][0]["access"]["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("read-only sandbox"),
        "{listed}"
    );
    fs::write(root.join("cx.go"), "").unwrap();
    manager.call("wait", json!({"name":"cx"}));
    manager.call("remove", json!({"name":"cx"}));
    fs::write(root.join("codex"), orig_codex).unwrap();
    fs::set_permissions(root.join("codex"), fs::Permissions::from_mode(0o700)).unwrap();

    // Switching to acceptEdits under Claude keeps --add-dir, drops /tmp write_file allow.
    manager.switch("acceptEdits");
    let [_, _, agy_edits, _] = manager.agents();
    assert!(agy_edits.contains("--mode accept-edits"), "{agy_edits}");
    assert!(agy_edits.contains(&expected_dir), "{agy_edits}");
    assert!(!agy_edits.contains("write_file(/tmp)"), "{agy_edits}");

    // Switching to plan drops both --add-dir and /tmp allow, while keeping user deny rules.
    manager.switch("plan");
    let [_, _, agy_plan, _] = manager.agents();
    assert!(!agy_plan.contains("--add-dir"), "{agy_plan}");
    assert!(!agy_plan.contains("write_file(/tmp)"), "{agy_plan}");
    assert!(agy_plan.contains("write_file(*)"), "{agy_plan}");
    assert!(
        agy_plan.contains("write_file(/tmp/secret-dir)"),
        "{agy_plan}"
    );

    // Global settings.json on disk is never modified.
    assert_eq!(fs::read_to_string(&agy_cfg).unwrap(), user_cfg);
}

#[test]
fn agy_ask_abort_resumes_same_session_with_limits_downgrade_and_stop_guards() {
    let tmp = test_root();
    let root = tmp.path();
    install(root);
    settings(root, json!(["npm:pi-permission-modes"]));

    // Scripted AGY binary that simulates headless Ask turn aborts (exit 0, status SUCCESS,
    // empty response, denied_actions) and checks --conversation + recovery prompt on resume.
    fs::write(
        root.join("agy"),
        r#"#!/bin/sh
case "$1" in --version|models|login|usage) exit 1 ;; esac
test -n "$PARLEY_WORKER" || exit 1
input=$(cat)
count_file="$PWD/agy.count"
n=$(cat "$count_file" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$count_file"
printf '%s\n' "$@" > "$PWD/agy.$n.args"
printf '%s\n' "$input" > "$PWD/agy.$n.in"
mode=$(cat "$PWD/agy.scenario" 2>/dev/null || echo recover_once)
case "$mode" in
  recover_once)
    if [ "$n" -eq 1 ]; then
      echo '{"event":"init","conversation_id":"agy-conv-rec1"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-rec1","status":"SUCCESS","response":"","usage":{"input_tokens":100,"output_tokens":20,"total_tokens":120},"denied_actions":[{"action":"read_file","display_name":"ReadFile"}]}}'
    else
      echo '{"event":"init","conversation_id":"agy-conv-rec1"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-rec1","status":"SUCCESS","response":"recovered ok","usage":{"input_tokens":130,"output_tokens":40,"total_tokens":170}}}'
    fi ;;
  always_abort)
    echo '{"event":"init","conversation_id":"agy-conv-loop"}'
    echo '{"event":"result","result":{"conversation_id":"agy-conv-loop","status":"SUCCESS","response":"","denied_actions":[{"action":"write_file","display_name":"Edit"}]}}' ;;
  downgrade)
    if [ "$n" -eq 1 ]; then
      : > "$PWD/downgrade.started"
      while ! test -f "$PWD/downgrade.go"; do sleep 0.02; done
      echo '{"event":"init","conversation_id":"agy-conv-down"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-down","status":"SUCCESS","response":"","denied_actions":[{"action":"write_file","display_name":"Edit"}]}}'
    else
      echo '{"event":"init","conversation_id":"agy-conv-down"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-down","status":"SUCCESS","response":"should not happen"}}'
    fi ;;
  stop_during_resume)
    if [ "$n" -eq 1 ]; then
      echo '{"event":"init","conversation_id":"agy-conv-stop"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-stop","status":"SUCCESS","response":"","denied_actions":[{"action":"read_file","display_name":"ReadFile"}]}}'
    else
      : > "$PWD/resume.running"
      sleep 10
    fi ;;
  wrong_session_on_resume)
    if [ "$n" -eq 1 ]; then
      echo '{"event":"init","conversation_id":"agy-conv-orig"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-orig","status":"SUCCESS","response":"","denied_actions":[{"action":"read_file","display_name":"ReadFile"}]}}'
    else
      echo '{"event":"init","conversation_id":"agy-conv-different"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-different","status":"SUCCESS","response":"wrong session answer"}}'
    fi ;;
  missing_session_on_resume)
    if [ "$n" -eq 1 ]; then
      echo '{"event":"init","conversation_id":"agy-conv-orig"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-orig","status":"SUCCESS","response":"","denied_actions":[{"action":"read_file","display_name":"ReadFile"}]}}'
    else
      echo '{"event":"result","result":{"status":"SUCCESS","response":"no session id"}}'
    fi ;;
  eof_abort)
    if [ "$n" -eq 1 ]; then
      : > "$PWD/eof.started"
      while ! test -f "$PWD/eof.go"; do sleep 0.01; done
      echo '{"event":"init","conversation_id":"agy-conv-eof"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-eof","status":"SUCCESS","response":"","denied_actions":[{"action":"read_file","display_name":"ReadFile"}]}}'
      : > "$PWD/eof.exited"
    else
      echo '{"event":"init","conversation_id":"agy-conv-eof"}'
      echo '{"event":"result","result":{"conversation_id":"agy-conv-eof","status":"SUCCESS","response":"should not launch after eof"}}'
    fi ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(root.join("agy"), fs::Permissions::from_mode(0o700)).unwrap();

    let call_raw = |manager: &mut Manager<'_>, name: &str, args: Value| -> (Value, Option<Value>) {
        writeln!(
            manager.server.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "_meta":manager.meta,"name":name,"arguments":args}})
        )
        .unwrap();
        let mut line = String::new();
        manager.out.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{line}");
        let content = reply["result"]["content"].as_array().unwrap();
        let primary = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
        let block = content
            .get(1)
            .and_then(|b| serde_json::from_str(b["text"].as_str().unwrap()).ok());
        (primary, block)
    };

    // 1. Both persistent and non-persistent AGY recover on headless Ask abort:
    //    --conversation passed, refusal kept in result, 1 permission_denied event, 0 error events,
    //    no double-counted token usage, and clean journal (1 permission_denied, 1 agy_ask_resumed).
    for persistent in [true, false] {
        let _ = fs::remove_file(root.join("agy.count"));
        fs::write(root.join("agy.scenario"), "recover_once").unwrap();
        let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
        manager.switch("auto");
        manager.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":persistent,"task":"do work"}]}),
        );
        let mut events = Vec::new();
        let mut ack = Vec::<u64>::new();
        let final_out = loop {
            let mut args = json!({"name":"a"});
            if !ack.is_empty() {
                args["ack"] = json!(std::mem::take(&mut ack));
            }
            let (out, block) = call_raw(&mut manager, "wait", args);
            if let Some(b) = block {
                for ev in b["events"].as_array().into_iter().flatten() {
                    if let Some(id) = ev["id"].as_u64() {
                        ack.push(id);
                    }
                    events.push(ev.clone());
                }
            }
            if out.get("interrupted") == Some(&json!(true)) {
                continue;
            }
            break out;
        };
        assert_eq!(
            final_out["status"], "done",
            "persistent={persistent}: {final_out}"
        );
        assert_eq!(final_out["result"], "recovered ok");
        assert_eq!(final_out["denied"], true, "{final_out}");
        assert_eq!(final_out["denied_action"], "read_file", "{final_out}");
        assert_eq!(
            final_out["usage"]["total"], 170,
            "no double-counted usage: {final_out}"
        );
        assert_eq!(
            final_out["usage"]["output"], 40,
            "no double-counted output: {final_out}"
        );
        assert_eq!(
            final_out["turn_usage"]["total"], 170,
            "full logical turn_usage total: {final_out}"
        );
        assert_eq!(
            final_out["turn_usage"]["output"], 40,
            "full logical turn_usage output: {final_out}"
        );
        let turns_view = manager.call("inspect", json!({"name":"a","section":"turns"}));
        assert_eq!(
            turns_view["items"][0]["total"], 170,
            "history total spans full logical turn: {turns_view}"
        );
        assert_eq!(
            turns_view["items"][0]["output"], 40,
            "history output spans full logical turn: {turns_view}"
        );
        assert_eq!(
            fs::read_to_string(root.join("agy.count")).unwrap().trim(),
            "2"
        );
        let args2 = fs::read_to_string(root.join("agy.2.args")).unwrap();
        assert!(args2.contains("--conversation\nagy-conv-rec1"), "{args2}");
        let in2 = fs::read_to_string(root.join("agy.2.in")).unwrap();
        assert!(
            in2.contains("read_file")
                && in2.contains("Do NOT repeat that operation")
                && in2.contains("do NOT try to work around a refusal"),
            "{in2}"
        );
        let denied_events: Vec<_> = events
            .iter()
            .filter(|e| e["kind"] == "permission_denied")
            .collect();
        let error_events: Vec<_> = events.iter().filter(|e| e["kind"] == "error").collect();
        assert_eq!(
            denied_events.len(),
            1,
            "expected 1 permission_denied event: {events:?}"
        );
        assert!(
            error_events.is_empty(),
            "no premature error events: {events:?}"
        );
        drop(manager);
        // Journal records exactly 1 permission_denied (no double-counting), 1 agy_ask_resumed,
        // and full logical turn usage (170 / 40) in turn_finished.
        let mut journal_denied = 0usize;
        let mut journal_resumed = 0usize;
        let mut journal_turn_total = None;
        let mut journal_turn_output = None;
        let logs_dir = common::home(root).join(".local/state/parley/logs");
        if let Ok(projects) = fs::read_dir(&logs_dir) {
            for proj in projects.flatten() {
                if let Ok(files) = fs::read_dir(proj.path()) {
                    for file in files.flatten() {
                        if let Ok(content) = fs::read_to_string(file.path()) {
                            for line in content.lines() {
                                if let Ok(ev) = serde_json::from_str::<Value>(line) {
                                    if ev["event"] == "permission_denied" {
                                        journal_denied += 1;
                                    } else if ev["event"] == "agy_ask_resumed" {
                                        journal_resumed += 1;
                                    } else if ev["event"] == "turn_finished" {
                                        journal_turn_total = ev["usage"]["total"].as_u64();
                                        journal_turn_output = ev["usage"]["output"].as_u64();
                                    }
                                }
                            }
                            let _ = fs::remove_file(file.path());
                        }
                    }
                }
            }
        }
        assert_eq!(journal_denied, 1, "persistent={persistent}");
        assert_eq!(journal_resumed, 1, "persistent={persistent}");
        assert_eq!(journal_turn_total, Some(170), "persistent={persistent}");
        assert_eq!(journal_turn_output, Some(40), "persistent={persistent}");
    }

    // 2. Retry cap: Auto allows 2 recoveries (3 total runs), Ask allows 1 recovery (2 total runs).
    for (mode, expected_runs) in [("auto", "3"), ("default", "2")] {
        let _ = fs::remove_file(root.join("agy.count"));
        fs::write(root.join("agy.scenario"), "always_abort").unwrap();
        let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
        manager.switch(mode);
        manager.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":false,"task":"loop"}]}),
        );
        let mut ack = Vec::<u64>::new();
        let out = loop {
            let mut args = json!({"name":"a"});
            if !ack.is_empty() {
                args["ack"] = json!(std::mem::take(&mut ack));
            }
            let (out, block) = call_raw(&mut manager, "wait", args);
            if let Some(b) = block {
                ack.extend(
                    b["events"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| e["id"].as_u64()),
                );
            }
            if out.get("interrupted") == Some(&json!(true)) {
                continue;
            }
            break out;
        };
        assert_eq!(out["status"], "failed", "{mode}: {out}");
        assert_eq!(out["code"], "permission_denied", "{mode}: {out}");
        assert_eq!(
            fs::read_to_string(root.join("agy.count")).unwrap().trim(),
            expected_runs,
            "mode={mode}"
        );
        drop(manager);
    }

    // 3. ANY manager mode/permissions change (auto->plan, plan->auto, ask->auto, ask->full) cancels recovery!
    for (launch_args, start_mode, next_mode) in [
        (&["--permission-mode", "auto"][..], "auto", "plan"),
        (&["--permission-mode", "plan"][..], "plan", "auto"),
        (&[][..], "default", "auto"),
        (
            &["--dangerously-skip-permissions"][..],
            "default",
            "bypassPermissions",
        ),
    ] {
        let _ = fs::remove_file(root.join("agy.count"));
        let _ = fs::remove_file(root.join("downgrade.started"));
        let _ = fs::remove_file(root.join("downgrade.go"));
        fs::write(root.join("agy.scenario"), "downgrade").unwrap();
        let mut manager = Manager::launch(root, "claude", launch_args);
        manager.switch(start_mode);
        manager.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":false,"task":"write something"}]}),
        );
        appears(&root.join("downgrade.started"));
        manager.switch(next_mode);
        fs::write(root.join("downgrade.go"), "").unwrap();
        let mut ack = Vec::<u64>::new();
        let out = loop {
            let mut args = json!({"name":"a"});
            if !ack.is_empty() {
                args["ack"] = json!(std::mem::take(&mut ack));
            }
            let (out, block) = call_raw(&mut manager, "wait", args);
            if let Some(b) = block {
                ack.extend(
                    b["events"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| e["id"].as_u64()),
                );
            }
            if out.get("interrupted") == Some(&json!(true)) {
                continue;
            }
            break out;
        };
        assert_eq!(out["status"], "failed", "{start_mode}->{next_mode}: {out}");
        assert_eq!(
            out["code"], "permission_denied",
            "{start_mode}->{next_mode}: {out}"
        );
        assert_eq!(
            fs::read_to_string(root.join("agy.count")).unwrap().trim(),
            "1",
            "must not resume across {start_mode}->{next_mode}"
        );
        drop(manager);
    }

    // 3b. Codex workspace-write (without auto_review) changing approval_policy on-request -> never
    //     also cancels AGY recovery.
    let _ = fs::remove_file(root.join("agy.count"));
    let _ = fs::remove_file(root.join("downgrade.started"));
    let _ = fs::remove_file(root.join("downgrade.go"));
    fs::write(root.join("agy.scenario"), "downgrade").unwrap();
    let mut codex_mgr = Manager::launch(
        root,
        "codex",
        &["--sandbox", "workspace-write", "-a", "on-request"],
    );
    codex_mgr.meta = json!({"x-codex-turn-metadata":{
        "sandbox_mode":"workspace-write","auto_review_enabled":false,"approval_policy":"on-request"}});
    codex_mgr.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":false,"task":"write something"}]}),
    );
    appears(&root.join("downgrade.started"));
    codex_mgr.meta = json!({"x-codex-turn-metadata":{
        "sandbox_mode":"workspace-write","auto_review_enabled":false,"approval_policy":"never"}});
    let _ = codex_mgr.call("list", json!({}));
    fs::write(root.join("downgrade.go"), "").unwrap();
    let mut ack = Vec::<u64>::new();
    let out = loop {
        let mut args = json!({"name":"a"});
        if !ack.is_empty() {
            args["ack"] = json!(std::mem::take(&mut ack));
        }
        let (out, block) = call_raw(&mut codex_mgr, "wait", args);
        if let Some(b) = block {
            ack.extend(
                b["events"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["id"].as_u64()),
            );
        }
        if out.get("interrupted") == Some(&json!(true)) {
            continue;
        }
        break out;
    };
    assert_eq!(out["status"], "failed", "on-request->never: {out}");
    assert_eq!(out["code"], "permission_denied", "on-request->never: {out}");
    assert_eq!(
        fs::read_to_string(root.join("agy.count")).unwrap().trim(),
        "1",
        "must not resume across on-request -> never"
    );
    drop(codex_mgr);

    // 4. Stopping an agent during a resumed recovery turn terminates it cleanly.
    let _ = fs::remove_file(root.join("agy.count"));
    let _ = fs::remove_file(root.join("resume.running"));
    fs::write(root.join("agy.scenario"), "stop_during_resume").unwrap();
    let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
    manager.switch("auto");
    manager.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":false,"task":"stop me"}]}),
    );
    appears(&root.join("resume.running"));
    let stopped = manager.call("stop", json!({"name":"a"}));
    assert_eq!(stopped["status"], "stopped", "{stopped}");
    drop(manager);

    // 5. Non-persistent AGY verifies conversation_id returned by the resumed process.
    for scenario in ["wrong_session_on_resume", "missing_session_on_resume"] {
        let _ = fs::remove_file(root.join("agy.count"));
        fs::write(root.join("agy.scenario"), scenario).unwrap();
        let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
        manager.switch("auto");
        manager.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":false,"task":"check id"}]}),
        );
        let mut ack = Vec::<u64>::new();
        let out = loop {
            let mut args = json!({"name":"a"});
            if !ack.is_empty() {
                args["ack"] = json!(std::mem::take(&mut ack));
            }
            let (out, block) = call_raw(&mut manager, "wait", args);
            if let Some(b) = block {
                ack.extend(
                    b["events"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|e| e["id"].as_u64()),
                );
            }
            if out.get("interrupted") == Some(&json!(true)) {
                continue;
            }
            break out;
        };
        assert_eq!(out["status"], "failed", "{scenario}: {out}");
        assert_eq!(out["code"], "session_mismatch", "{scenario}: {out}");
        assert_eq!(
            fs::read_to_string(root.join("agy.count")).unwrap().trim(),
            "2",
            "{scenario}"
        );
        drop(manager);
    }

    // 6. EOF on MCP server stdin never polls/schedules a new AGY recovery process.
    let _ = fs::remove_file(root.join("agy.count"));
    let _ = fs::remove_file(root.join("eof.started"));
    let _ = fs::remove_file(root.join("eof.go"));
    let _ = fs::remove_file(root.join("eof.exited"));
    fs::write(root.join("agy.scenario"), "eof_abort").unwrap();
    let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
    manager.switch("auto");
    manager.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":false,"task":"abort at eof"}]}),
    );
    appears(&root.join("eof.started"));
    // Synchronize right before recv_timeout(100ms), let attempt 1 exit with agy_ask_abort,
    // and close stdin so EOF wakes recv_timeout before the next tick.
    let _ = manager.call("list", json!({}));
    fs::write(root.join("eof.go"), "").unwrap();
    appears(&root.join("eof.exited"));
    std::thread::sleep(std::time::Duration::from_millis(15));
    drop(manager.server.stdin.take());
    let status = manager.server.wait().unwrap();
    assert!(status.success(), "{status}");
    assert_eq!(
        fs::read_to_string(root.join("agy.count")).unwrap().trim(),
        "1",
        "EOF must not spawn a recovery AGY process"
    );
    drop(manager);

    // 7. Corrupt or oversized user AGY settings.json fails closed without launching AGY.
    let agy_cfg = common::home(root).join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(agy_cfg.parent().unwrap()).unwrap();
    for (label, content) in [
        ("corrupt", "{not-json".to_owned()),
        (
            "oversized",
            format!("{{\"x\":\"{}\"}}", "a".repeat(256 * 1024)),
        ),
    ] {
        let _ = fs::remove_file(root.join("agy.count"));
        fs::write(&agy_cfg, content).unwrap();
        let mut manager = Manager::launch(root, "claude", &["--permission-mode", "auto"]);
        manager.switch("auto");
        let spawned = manager.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-wave-high","effort":"high","persistent":false,"task":"must not start"}]}),
        );
        assert_eq!(spawned[0]["status"], "failed", "{label}: {spawned}");
        assert_eq!(spawned[0]["code"], "launch_failed", "{label}: {spawned}");
        assert!(
            spawned[0]["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Refusing to launch AGY"),
            "{label}: {spawned}"
        );
        assert!(
            !root.join("agy.count").exists(),
            "{label}: agy must not be launched"
        );
        drop(manager);
    }
    let _ = fs::remove_file(&agy_cfg);

    // 8. Launcher warns accurately: WebSearch only mentions AGY (not own_cli_only),
    //    Edit-only warns in own_cli_only, and --agent / unknown options emit one warning.
    let out = parley(root)
        .args([
            "claude",
            "--private",
            "--no-monitor",
            "--disallowedTools",
            "WebSearch",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Te zakazy obejmą tylko agentów"),
        "WebSearch works in Codex and Pi: {stderr}"
    );
    assert!(stderr.contains("search_web"), "{stderr}");

    let out = parley(root)
        .args([
            "claude",
            "--private",
            "--no-monitor",
            "--disallowedTools",
            "Edit,WebSearch",
            "--agent",
            "reviewer",
            "--unknown-flag=SECRET_VAL",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Te zakazy obejmą tylko agentów claude") && stderr.contains("Edit"),
        "{stderr}"
    );
    assert!(stderr.contains("search_web"), "{stderr}");
    assert!(
        stderr.contains("Te opcje dotyczą tylko zarządcy")
            && stderr.contains("--agent")
            && stderr.contains("--unknown-flag")
            && !stderr.contains("SECRET_VAL"),
        "{stderr}"
    );

    // 9. Codex config.toml excluding /tmp prevents Parley from granting AGY write_file(/tmp).
    install(root);
    let codex_cfg = common::home(root).join(".codex/config.toml");
    fs::create_dir_all(codex_cfg.parent().unwrap()).unwrap();
    fs::write(
        &codex_cfg,
        "[sandbox_workspace_write]\nexclude_slash_tmp = true\n",
    )
    .unwrap();
    let mut codex_mgr = Manager::launch(root, "codex", &["--sandbox", "workspace-write"]);
    codex_mgr.switch("workspace-write");
    let [_, _, agy_no_tmp, _] = codex_mgr.agents();
    assert!(!agy_no_tmp.contains("write_file(/tmp)"), "{agy_no_tmp}");
    assert!(agy_no_tmp.contains("proceed-in-sandbox"), "{agy_no_tmp}");
    drop(codex_mgr);
    let _ = fs::remove_file(&codex_cfg);
}

#[test]
fn grok_matrix_worker_inherits_manager_mode() {
    for (host, opts, mode, sandbox) in [
        (
            "claude",
            ["--permission-mode", "acceptEdits"],
            "acceptEdits",
            None,
        ),
        (
            "codex",
            ["--sandbox", "workspace-write"],
            "acceptEdits",
            Some("workspace"),
        ),
        ("pi", ["--perm", "plan"], "dontAsk", Some("read-only")),
    ] {
        let dir = test_root();
        let d = dir.path();
        install(d);
        settings(d, json!(["npm:pi-permission-modes"]));
        let (mut cmd, _, _) = Manager::server_command(d, host, &opts);
        grok::install(d);
        let personal = d.join(".grok");
        fs::create_dir_all(&personal).unwrap();
        fs::write(
            personal.join("config.toml"),
            r#"disabled_mcp_servers = ["off", "gone"]
[mcp_servers.personal]
command = "fixture"
[mcp_servers.off]
command = "private"
[mcp_servers.masked]
enabled = false
"#,
        )
        .unwrap();
        fs::write(
            personal.join("personal-hook"),
            "echo ok >> \"$HOME/personal-called\"",
        )
        .unwrap();
        fs::create_dir(d.join(".cursor")).unwrap();
        fs::write(
            d.join(".cursor/mcp.json"),
            r#"{"mcpServers":{
                // "absent": {},
                "cursor":{"url":"https://example.invalid/\"/*",},
                "masked":{}, /* "absent": {}, */
            },}"#,
        )
        .unwrap();
        fs::write(
            d.join(".mcp.json"),
            r#"{"mcpServers":{"project":{"command":"private"},"gone":{}}}"#,
        )
        .unwrap();
        cmd.env("FIXTURE_PARLEY", env!("CARGO_BIN_EXE_parley"));
        let mut c = grok::Server::start(&mut cmd);
        let models = c.call("models", json!({}));
        assert_eq!(
            models["grok"]["configured_mcp_servers"],
            json!(["cursor", "personal", "project"])
        );
        c.call(
            "spawn",
            json!({"agents":[{"name":"g","backend":"grok","model":"grok-4.7","task":"USE_MCP"}]}),
        );
        let end = c.call("wait", json!({"name":"g"}));
        assert_eq!(end["result"], "ok", "{host}: {end}");
        assert_eq!(
            fs::read_to_string(d.join("personal-called")).unwrap(),
            "ok\n"
        );
        assert!(fs::read(d.join("hook-output")).unwrap().is_empty());
        let args = fs::read_to_string(d.join("grok.args")).unwrap();
        let arg = |key| args.lines().skip_while(|v| *v != key).nth(1);
        assert_eq!(arg("--deny"), Some("MCPTool(parley_team__*)"));
        assert_eq!(arg("--permission-mode"), Some(mode));
        assert_eq!(arg("--sandbox"), sandbox);
        assert_eq!(d.join("mcp-called").exists(), mode != "dontAsk", "{host}");
        assert!(!args.contains("--no-mcp") && !args.contains("--no-plugins"));
    }
}

/// A profile in a file limits the manager as much as one from the options.
#[test]
fn grok_matrix_own_codex_profile_stops_the_agent() {
    let own = "default_permissions = 'mine'\n[permissions.mine.filesystem]\n':root' = 'read'\n";
    let profile = Some("ograniczenia zarządcy: default_permissions.");
    let unreadable = Some("nieczytelny plik konfiguracji Codexa.");
    for (config, opts, blocked) in [
        (own, &[][..], profile),
        (own, &["--sandbox", "workspace-write"], profile),
        ("", &["-c", "default_permissions='mine'"], profile),
        (own, &["--sandbox", "danger-full-access"], None),
        (own, &["-c", "default_permissions=':workspace'"], None),
        ("default_permissions = ':workspace'", &[], None),
        ("broken = [", &[], unreadable),
        ("broken = [", &["--sandbox", "workspace-write"], unreadable),
        ("model = 'test'", &["--sandbox", "workspace-write"], None),
    ] {
        let dir = test_root();
        let d = dir.path();
        install(d);
        let (mut cmd, _, _) = Manager::server_command(d, "codex", opts);
        grok::install(d);
        let file = common::home(d).join(".codex/config.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, config).unwrap();
        let mut c = grok::Server::start(&mut cmd);
        let agent = json!({"name":"g","backend":"grok","model":"grok-4.7","task":"check"});
        c.call("spawn", json!({"agents":[agent]}));
        let end = c.call("wait", json!({"name":"g"})).to_string();
        let named = end.contains(blocked.unwrap_or("\"status\":\"done\""));
        assert!(named, "{config} {opts:?}: {end}");
        let about_profile = end.contains("default_permissions");
        assert_eq!(
            about_profile,
            blocked == profile,
            "{config} {opts:?}: {end}"
        );
        assert_eq!(d.join("grok.args").exists(), blocked.is_none(), "{end}");
    }
}

/// A usual Claude session has its own rules, hooks and folders.
#[test]
fn grok_matrix_starts_in_every_mode_of_a_personal_claude_session() {
    let personal = r#"{"permissions":{"allow":["Bash(git *)"],"deny":["Read(.env)","Skill(x)"],"ask":["Bash(git push *)"]},"hooks":{}}"#;
    std::thread::scope(|scope| {
        for (mode, target) in [
            ("default", "default"),
            ("acceptEdits", "acceptEdits"),
            ("plan", "dontAsk"),
            ("auto", "auto"),
            ("bypassPermissions", "bypassPermissions"),
        ] {
            scope.spawn(move || {
                let dir = test_root();
                let d = dir.path();
                install(d);
                settings(d, json!(["npm:pi-permission-modes"]));
                fs::create_dir(d.join("lib")).unwrap();
                let opts = [
                    "--strict-mcp-config",
                    "--settings",
                    personal,
                    "--disallowedTools",
                    "NotebookEdit",
                    "Agent(Explore)",
                    "--add-dir",
                    "lib",
                    "--permission-mode",
                    mode,
                ];
                let (mut cmd, _, _) = Manager::server_command(d, "claude", &opts);
                grok::install(d);
                let mut c = grok::Server::start(&mut cmd);
                let agent = json!({"name":"g","backend":"grok","model":"grok-4.7","task":"one"});
                c.call("spawn", json!({"agents":[agent]}));
                let first = c.call("wait", json!({"name":"g"}));
                assert_eq!(first["result"], "ok", "{mode}: {first}");
                c.call("send", json!({"name":"g","message":"two"}));
                let next = c.call("wait", json!({"name":"g"}));
                assert_eq!(next["result"], "ok", "{mode}: {next}");
                assert_eq!(next["session_id"], first["session_id"]);
                let args = fs::read_to_string(d.join("grok.args")).unwrap();
                c.call("send", json!({"name":"g","message":"WRITE"}));
                let last = c.call("wait", json!({"name":"g"}));
                let edits = !matches!(mode, "default" | "plan");
                assert_eq!(d.join("written").exists(), edits, "{mode}: {last}");
                assert_eq!(last["status"] != "done", !edits, "{mode}: {last}");
                let pair = |a: &str, b: &str| args.contains(&format!("{a}\n{b}\n"));
                assert!(pair("--permission-mode", target), "{args}");
                assert!(pair("--deny", "Read(**/.env)") && pair("--deny", "mcp__*"));
                assert!(pair("--deny", "Bash(git push *)") && !args.contains("Skill"));
            });
        }
    });
}

#[test]
fn grok_matrix_manager_switches_to_plan_before_queued_agents_start() {
    if std::env::var_os("GROK_FIXTURE").is_none() {
        let dir = test_root();
        let d = dir.path();
        install(d);
        grok::install(d);
        settings(d, json!(["npm:pi-permission-modes"]));
        window::window(d, &["grok", "--no-monitor"], true);
        return;
    }
    let root = std::env::current_dir().unwrap();
    let args = fs::read_to_string("window.args").unwrap();
    let id = args.lines().nth(1).unwrap();
    window::hook(id, "SessionStart", json!({}));
    window::hook(
        id,
        "UserPromptSubmit",
        json!({"prompt":"check","prompt_id":"first"}),
    );
    let mut cmd = window::server_command();
    cmd.env("PATH", format!("{}:/bin:/usr/bin", root.display()))
        .env("PI_CODING_AGENT_DIR", &root);
    let mut server = stdio::Client::start(&mut cmd);
    let mut call = |name, args| window::call(&mut server, id, name, args).0;
    call("update", json!({"max_parallel":1}));
    call(
        "spawn",
        json!({"agents":[{"name":"blocker","backend":"grok","model":"grok-4.7","task":"GATED"}]}),
    );
    appears(Path::new("turns"));
    let agents = AGENTS.map(|(name, model)| {
        json!({"name":name,"backend":name,"model":model,
        "effort":"high","persistent":false,"task":"check"})
    });
    call("spawn", json!({"agents":agents}));
    let list = call("list", json!({}));
    assert_ne!(list["settings"]["mode"], "read-only");
    let queued = &list["agents"].as_array().unwrap()[1..];
    assert_eq!(queued.len(), AGENTS.len());
    for agent in queued {
        assert_eq!(agent["status"], "queued");
    }
    // No MCP call after the switch. Finishing the first turn drains the queue.
    window::hook(
        id,
        "PreToolUse",
        json!({"permission_mode":"plan","tool_name":"read_file","toolUseId":"read"}),
    );
    fs::write("release", "").unwrap();
    for ((name, _), expected) in AGENTS.into_iter().zip(reading("grok")) {
        let args = appears(&root.join(format!("{name}.args")));
        assert_eq!(args.trim_end(), expected, "{name}");
    }
}
