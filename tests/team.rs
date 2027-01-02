//! Exercise the real stdio endpoint without a login or model calls.
mod common;
#[path = "common/grok.rs"]
pub mod grok;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::{fs, path::Path};

// A previous server may still have a quota probe or worker using this executable.
fn install_cli(path: impl AsRef<Path>, script: &str) -> std::io::Result<()> {
    let path = path.as_ref();
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(script.as_bytes())?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))?;
    file.into_temp_path().persist(path)?;
    Ok(())
}

fn parley_command() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"PARLEY_") {
            cmd.env_remove(name);
        }
    }
    cmd
}

fn command(dir: &Path) -> Command {
    let pi = r#"#!/bin/sh
case "$1" in --version|models|login) exit 1 ;; esac
input=$(cat)
case "$0" in
  *claude) echo '{"type":"system","subtype":"init","session_id":"claude-native"}' ;;
  *) echo '{"type":"session","id":"pi-native"}' ;;
esac
case "$input" in
  *block*) exec sleep 15 ;;
  *error*) echo "test failure" >&2; exit 2 ;;
  *watch*) echo '{"type":"message_end","message":{"role":"assistant","usage":{"input":321,"output":45,"cacheRead":20}}}'; echo '{"type":"tool_execution_start","toolName":"read","args":{"path":"src/team.rs"}}'; exec sleep 15 ;;
  *) printf '%s\n' "$@" > "$0.args"
     printf '%s' "$input" > "$0.in"
     case "$0" in
       *claude) echo '{"type":"result","is_error":false,"result":"ok"}' ;;
       *) echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"ok"}]}}' ;;
     esac ;;
esac
"#;
    for name in ["pi", "claude"] {
        install_cli(dir.join(name), pi).unwrap();
    }
    let codex = dir.join("codex");
    install_cli(&codex,r#"#!/bin/sh
case "$1" in app-server|--version|models|login) exit 1 ;; esac
printf '%s\n' "$@" > "$0.args"
input=$(tee "$0.in")
echo '{"type":"thread.started","thread_id":"test"}'
echo '{"type":"turn.started"}'
echo '{"type":"item.started","item":{"type":"command_execution","command":"/bin/zsh -lc rg secret"}}'
case "$input" in *watch*) exec sleep 15 ;; esac
echo '{"type":"item.completed","item":{"type":"agent_message","text":"codex ok"}}'
case " $* " in
  *" resume "*) echo '{"type":"turn.completed","usage":{"input_tokens":2000,"output_tokens":246,"cached_input_tokens":400}}' ;;
  *) echo '{"type":"turn.completed","usage":{"input_tokens":1000,"output_tokens":123,"cached_input_tokens":200}}' ;;
esac
"#).unwrap();
    let agy = dir.join("agy");
    install_cli(
        &agy,
        r#"#!/bin/sh
if test "$1" = models; then echo 'orbit-4-wave-high'; exit 0; fi
case "$1" in usage|--version|login) exit 1 ;; esac
printf '%s\n' "$@" > "$0.args"
pwd > "$0.cwd"
input=$(tee "$0.in")
echo '{"event":"init","conversation_id":"agy-native","init":{"model":"orbit-4-wave-high"}}'
echo '{"event":"step_update","step_update":{"text":"hidden"}}'
case "$input" in
*FAIL_TASK*)
  echo '{"event":"result","result":{"status":"ERROR","error":"model unavailable"}}' ;;
*)
  echo '{"event":"result","result":{"status":"SUCCESS","response":"agy ok"}}' ;;
esac
"#,
    )
    .unwrap();
    fs::write(
        dir.join("settings.json"),
        r#"{"defaultProvider":"lmstudio","defaultModel":"sample/local"}"#,
    )
    .unwrap();
    let mut cmd = parley_command();
    cmd.arg("team")
        .current_dir(dir)
        .envs(common::env(dir))
        .env("PI_CODING_AGENT_DIR", dir)
        .env_remove("PARLEY_WORKER")
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("PATH", format!("{}:/bin:/usr/bin", dir.display()));
    cmd
}

struct Client {
    child: Child,
    out: BufReader<ChildStdout>,
    killed: bool,
}

impl Client {
    fn new(dir: &Path) -> Self {
        Self::serve(dir, &[])
    }
    fn serve(dir: &Path, args: &[&str]) -> Self {
        let mut cmd = command(dir);
        cmd.arg("serve").args(args);
        Self::start(cmd)
    }
    fn start(mut cmd: Command) -> Self {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            out,
            killed: false,
        }
    }
    fn send(&mut self, id: u32, method: &str, params: Value) {
        writeln!(
            self.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    }
    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let r: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(r["jsonrpc"], "2.0");
        r
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        self.send(1, "tools/call", json!({"name":name,"arguments":args}));
        let r = self.read();
        let result = &r["result"];
        assert_eq!(result["isError"], false, "{r}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    // These fixtures have one possible alarm racing the requested result.
    fn wait_with_alarm(
        &mut self,
        tool: &str,
        name: &str,
        source: impl Into<Value>,
        kind: &str,
    ) -> Value {
        self.send(
            1,
            "tools/call",
            json!({"name":tool,"arguments":{"name":name}}),
        );
        let reply = self.read();
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        let block = |i: usize| -> Value {
            serde_json::from_str(result["content"][i]["text"].as_str().unwrap()).unwrap()
        };
        let first = block(0);
        if first["interrupted"] != true {
            return first;
        }
        assert_eq!(first["name"], name);
        let page = block(1);
        let alarm = &page["events"][0];
        assert_eq!(alarm["agent"], source.into(), "{page}");
        assert_eq!(alarm["kind"], kind, "{page}");
        self.call(tool, json!({"name":name,"ack":[alarm["id"]]}))
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        use std::os::unix::process::ExitStatusExt;
        drop(self.child.stdin.take());
        let status = self.child.wait().unwrap();
        if self.killed {
            assert_eq!(status.signal(), Some(libc::SIGKILL));
        } else {
            assert!(status.success(), "{status}");
        }
    }
}

#[test]
fn each_role_requires_a_backend_even_with_a_configured_pi_model() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.send(1, "tools/list", json!({}));
    let tools = c.read();
    let spawn = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "spawn")
        .unwrap();
    let profile = &spawn["inputSchema"]["properties"]["agents"]["items"];
    assert!(
        profile["required"]
            .as_array()
            .unwrap()
            .contains(&json!("backend"))
    );
    assert!(profile["properties"]["backend"].get("default").is_none());
    assert!(!spawn.to_string().contains("sample/local"));
    c.reject(
        "spawn",
        json!({"agents":[
            {"name":"client","backend":"codex","model":"test-gpt","effort":"high","task":"check"},
            {"name":"reviewer","role":"Review","task":"check"}
        ]}),
    );
    assert_eq!(c.call("list", json!({}))["agents"], json!([]));
    c.reject("spawn_agent", json!({"name":"unspecified","task":"check"}));
    let jobs = c.call(
        "spawn",
        json!({"agents":[
            {"name":"client","backend":"codex","model":"test-gpt","effort":"high"},
            {"name":"reviewer","backend":"claude","model":"sonnet","effort":"high"},
            {"name":"local","backend":"pi","model":"sample/local","effort":"high"}
        ]}),
    );
    assert_eq!(jobs[0]["backend"], "codex");
    assert_eq!(jobs[1]["backend"], "claude");
    assert_eq!(jobs[0]["model"], "test-gpt");
    assert_eq!(jobs[1]["model"], "sonnet");
    assert_eq!(jobs[2]["model"], "sample/local");
    c.reject("update", json!({"name":"client","backend":null}));
    assert_eq!(
        c.call("update", json!({"name":"client","effort":"high"}))["backend"],
        "codex"
    );
}

#[test]
fn parallel_wait_stop_and_collect() {
    let d = tempfile::tempdir().unwrap();
    let mut c = Client::new(d.path());
    c.send(1, "initialize", json!({"protocolVersion":"2025-06-18"}));
    assert_eq!(c.read()["result"]["protocolVersion"], "2025-06-18");
    c.send(2, "tools/list", json!({}));
    let response = c.read();
    let tools = response["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 12);
    assert!(tools.iter().any(|tool| tool["name"] == "inspect"));
    assert!(tools.iter().any(|tool| tool["name"] == "yield_turn"));
    for name in ["one", "two"] {
        let job = c.call(
            "spawn_agent",
            json!({"backend":"pi","model":"sample/local","effort":"high","name":name,"task":"block"}),
        );
        assert_eq!(job["model"], "sample/local");
    }
    let jobs = c.call("list_agents", json!({}));
    assert_eq!(jobs.as_array().unwrap().len(), 2);
    assert!(
        jobs.as_array()
            .unwrap()
            .iter()
            .all(|j| j["status"] == "running")
    );
    c.send(
        3,
        "tools/call",
        json!({"name":"wait_agent","arguments":{"name":"one"}}),
    );
    assert_eq!(
        c.call("stop_agent", json!({"name":"one"}))["status"],
        "stopped"
    );
    let waited = c.read();
    assert_eq!(waited["id"], 3);
    assert!(waited.to_string().contains("stopped"));
    let job = c.call(
        "spawn_agent",
        json!({"backend":"pi","model":"sample/local","name":"review","task":"$(touch unexpected)","effort":"high"}),
    );
    assert_eq!(job["backend"], "pi");
    let result = c.call("wait_agent", json!({"name":"review"}));
    assert_eq!(result["status"], "done");
    assert_eq!(result["result"], "ok");
    let args = fs::read_to_string(d.path().join("pi.args")).unwrap();
    assert!(
        args.contains("--provider\nlmstudio")
            && args.contains("--model\nsample/local\n--thinking\nhigh")
    );
    assert!(
        fs::read_to_string(d.path().join("pi.in"))
            .unwrap()
            .contains("$(touch unexpected)")
    );
    assert!(!d.path().join("unexpected").exists());
    // EOF also stops the second worker.
}

#[test]
fn rejects_unapproved_programs_and_reports_failed_jobs() {
    let d = tempfile::tempdir().unwrap();
    let mut c = Client::new(d.path());
    for backend in ["sh", "anything", "/bin/sh"] {
        c.send(
            1,
            "tools/call",
            json!({"name":"spawn_agent","arguments":{"backend":backend,"model":"test","effort":"high","name":"bad","task":"x"}}),
        );
        assert_eq!(c.read()["result"]["isError"], true);
    }
    c.call(
        "spawn_agent",
        json!({"backend":"pi","model":"sample/local","effort":"high","name":"one","task":"error"}),
    );
    let result = c.call("wait_agent", json!({"name":"one"}));
    assert_eq!(result["status"], "failed");
    assert!(result["result"].as_str().unwrap().contains("test failure"));
    assert_eq!(result["code"], "exit_nonzero");
    c.send(
        1,
        "tools/call",
        json!({"name":"spawn_agent","arguments":{"backend":"pi","model":"sample/local","effort":"high","name":"one","task":"again"}}),
    );
    assert_eq!(c.read()["result"]["isError"], true);
}

#[test]
fn claude_uses_the_requested_settings_and_demo_runs_without_codex() {
    let d = tempfile::tempdir().unwrap();
    let mut c = Client::new(d.path());
    c.call(
        "spawn_agent",
        json!({"name":"review","task":"read","backend":"claude","model":"sonnet","effort":"high"}),
    );
    let result = c.call("wait_agent", json!({"name":"review"}));
    assert_eq!(result["result"], "ok");
    let args = fs::read_to_string(d.path().join("claude.args")).unwrap();
    assert!(args.contains("--model\nsonnet\n--effort\nhigh"));
    assert!(!args.contains("--tools"));
    let demo = command(d.path()).arg("demo").output().unwrap();
    assert!(demo.status.success());
    assert_eq!(
        String::from_utf8_lossy(&demo.stdout)
            .matches("done")
            .count(),
        2
    );
    let args = fs::read_to_string(d.path().join("pi.args")).unwrap();
    assert!(args.contains("read,grep,find,ls\n"), "{args}");
}

fn snapshot(dir: &Path) -> String {
    let output = parley_command()
        .args(["monitor", "--local", "--once"])
        .envs(common::env(dir))
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn live_tree_is_scoped_to_project_and_shows_changes_before_completion() {
    let d = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let mut c = Client::new(d.path());
    c.call(
        "spawn_agent",
        json!({"backend":"pi","model":"sample/local","effort":"high","name":"mapa","task":"watch \u{1b}[2J"}),
    );
    c.call(
        "spawn_agent",
        json!({"backend":"pi","model":"sample/local","effort":"high","name":"testy","task":"block"}),
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let watch = |pattern: &str| loop {
        let text = snapshot(d.path());
        if text.contains(pattern) {
            break text;
        }
        assert!(
            std::time::Instant::now() < until,
            "missing {pattern}: {text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    };
    let tree = watch("czyta src/team.rs");
    assert!(tree.contains("Codex · MCP"));
    assert!(
        tree.contains("386 tok.") && tree.contains("wejście 341 (cache 20)"),
        "{tree}"
    );
    let progress = c.call("list", json!({"detail":true}));
    assert_eq!(progress["agents"][0]["status"], "running");
    assert_eq!(progress["agents"][0]["usage"]["total"], 386);
    assert_eq!(progress["usage"]["total"], 386);
    assert!(progress["agents"][1]["usage"].is_null());
    assert!(tree.contains("├─ ● mapa") && tree.contains("└─ ● testy"));
    assert!(!tree.contains('\x1b'));
    assert!(!snapshot(other.path()).contains("mapa"));
    c.call("stop_agent", json!({"name":"mapa"}));
    assert!(watch("zatrzymany").contains("386 tok."));
    drop(c);
    assert!(!snapshot(d.path()).contains("mapa"));
}

#[test]
fn dynamic_agent_roles_are_idle_until_assigned_and_reusable() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    let list = c.call("spawn_agents",json!({"agents":[
        {"name":"mapa","role":"Architekt API","backend":"codex","model":"test-gpt","effort":"xhigh"},
        {"name":"przeplyw","role":"Analiza logiki","backend":"claude","model":"aurora-flint-5-6","effort":"high"},
        {"name":"ux","role":"Projektant UX","backend":"agy","model":"orbit-4-wave-medium","effort":"medium"},
        {"name":"lokalny","role":"Korekta","backend":"pi","model":"sample/local","effort":"off"}
    ]}));
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .all(|v| v["status"] == "idle" && v["pid"].is_null())
    );
    assert_eq!(list[2]["model"], "orbit-4-wave-medium");
    assert!(!d.join("codex.args").exists());
    let mut other = Client::new(d);
    assert_eq!(other.call("list_agents", json!({})), json!([]));
    let tree = snapshot(d);
    for value in [
        "CLI",
        "MODEL",
        "EFFORT",
        "ROLA",
        "CZYNNOŚĆ",
        "Architekt API",
        "codex",
        "test-gpt",
        "xhigh",
        "aurora-flint-5-6",
        "orbit-4-wave-medium",
        "Korekta",
        "czeka na zadanie",
    ] {
        assert!(tree.contains(value), "{value}: {tree}");
    }
    let job = c.call("assign_task", json!({"name":"mapa","task":"watch"}));
    assert_eq!(job["status"], "running");
    assert!(job["pid"].is_u64() && job["spawn_ms"].is_u64());
    c.send(
        2,
        "tools/call",
        json!({"name":"assign_task","arguments":{"name":"mapa","task":"busy"}}),
    );
    assert_eq!(c.read()["result"]["isError"], true);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let view = snapshot(d);
        if view.contains("terminal · rg") {
            assert!(!view.contains("secret"));
            break;
        }
        assert!(std::time::Instant::now() < until, "{view}");
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    assert_eq!(
        c.call("list_agents", json!({}))[0]["activity"],
        "terminal · rg"
    );
    c.call("stop_agent", json!({"name":"mapa"}));
    for task in ["przejrzyj API", "opisz interfejs"] {
        c.call("assign_task", json!({"name":"mapa","task":task}));
        let result = c.call("wait_agent", json!({"name":"mapa"}));
        assert_eq!(result["result"], "codex ok");
        assert_eq!(result["role"], "Architekt API");
        let input = fs::read_to_string(d.join("codex.in")).unwrap();
        assert!(input.contains(task) && input.contains("Architekt API"));
    }
    let args = fs::read_to_string(d.join("codex.args")).unwrap();
    assert!(args.contains("exec\n--json"));
    assert!(!args.contains("--disable"));
    assert!(args.contains("--sandbox\nworkspace-write\n"), "{args}");
    assert!(args.contains("--model\ntest-gpt\n--effort\nxhigh\nresume\ntest\n-"));
}

#[test]
fn codex_workspace_fallback_respects_config_profile_and_coordinator() {
    for (config, profile, mode, override_arg, fallback) in [
        ("sandbox_mode='read-only'", None, None, None, false),
        ("default_permissions=':read-only'", None, None, None, false),
        (
            "profile='audit'\n[profiles.audit]\nsandbox_mode='read-only'",
            None,
            None,
            None,
            false,
        ),
        (
            "[profiles.other]\nsandbox_mode='read-only'",
            None,
            None,
            None,
            true,
        ),
        ("", Some("sandbox_mode='read-only'"), None, None, false),
        ("", Some("model='test'"), None, None, true),
        ("", None, Some("workspace-write"), None, false),
        (
            "[profiles.audit]\nsandbox_mode='read-only'",
            None,
            None,
            Some("profile='audit'"),
            false,
        ),
        (
            "[profiles.other]\nsandbox_mode='read-only'",
            None,
            None,
            Some("profile='audit'"),
            true,
        ),
        (
            "",
            None,
            None,
            Some("profiles.audit.sandbox_mode='read-only'"),
            false,
        ),
        (
            "",
            Some("model='test'"),
            None,
            Some("profiles.audit.default_permissions=':read-only'"),
            false,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let home = d.join("isolated");
        fs::create_dir(&home).unwrap();
        fs::write(home.join("config.toml"), config).unwrap();
        if let Some(text) = profile {
            fs::write(home.join("audit.config.toml"), text).unwrap();
        }
        let access = json!({"host":"codex","mode":mode,"profile":profile.map(|_| "audit"),
            "has_options":override_arg.is_some(), "dirs":[],"bypass":false,"approve_for_me":false});
        let mut cmd = command(d);
        cmd.arg("serve")
            .env("CODEX_HOME", home)
            .env("PARLEY_HOOK_ACCESS", access.to_string());
        if let Some(value) = override_arg {
            cmd.env(
                "PARLEY_HOOK_OPTIONS",
                json!({"deny":[],"args":["-c",value]}).to_string(),
            );
        }
        let mut c = Client::start(cmd);
        c.call("spawn",json!({"agents":[{"name":"agent","backend":"codex","model":"test","effort":"high","task":"check"}]}));
        assert_eq!(c.call("wait", json!({"name":"agent"}))["status"], "done");
        let args = fs::read_to_string(d.join("codex.args")).unwrap();
        assert_eq!(
            args.contains("--sandbox\nworkspace-write\n"),
            fallback,
            "{config} {profile:?} {args}"
        );
        assert_eq!(
            args.contains("--sandbox=workspace-write"),
            mode.is_some(),
            "{args}"
        );
        assert_eq!(
            args.contains("--profile=audit"),
            profile.is_some(),
            "{args}"
        );
        if let Some(value) = override_arg {
            assert!(args.contains(&format!("-c\n{value}\n")), "{args}");
        }
        assert!(!args.contains("--ignore-rules"));
    }
}

/// Unreadable options must stop the team, never narrow it without a word.
#[test]
fn lost_launch_options_are_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let agent = json!({"name":"a","backend":"codex","model":"test-gpt","effort":"high"});
    for (access, options) in [
        (r#"{"host":"codex","has_options":true}"#, None),
        (r#"{"host":"codex","has_options":true}"#, Some("{")),
        ("{", None),
    ] {
        let mut cmd = command(dir.path());
        cmd.arg("serve").env("PARLEY_HOOK_ACCESS", access);
        if let Some(value) = options {
            cmd.env("PARLEY_HOOK_OPTIONS", value);
        }
        let mut c = Client::start(cmd);
        // Reading the state still works.
        c.call("list", json!({}));
        c.send(
            5,
            "tools/call",
            json!({"name":"spawn","arguments":{"agents":[agent]}}),
        );
        let reply = c.read();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("No agent was started") && text.contains("parley resume"),
            "{text}"
        );
        assert_eq!(c.call("list", json!({}))["agents"], json!([]));
    }
}

#[test]
fn codex_read_only_permission_profile_limits_other_backends() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut launch = command(d);
    install_cli(
        d.join("codex"),
        r#"#!/bin/sh
printf '%s\n' "$PARLEY_HOOK_ACCESS" "$@"
"#,
    )
    .unwrap();
    let host = launch
        .args([
            "codex",
            "--no-monitor",
            "--",
            "-c",
            "default_permissions=':read-only'",
        ])
        .output()
        .unwrap();
    assert!(host.status.success(), "{host:?}");
    let flags = String::from_utf8(host.stdout).unwrap();
    assert!(!flags.contains("\"--read-only\""), "{flags}");
    let mut cmd = command(d);
    cmd.arg("serve")
        .env("PARLEY_HOOK_ACCESS", flags.lines().next().unwrap());
    let mut c = Client::start(cmd);
    let jobs = c.call("spawn",json!({"agents":[{"name":"agent","backend":"claude","model":"test","effort":"high","task":"check"}]}));
    assert_eq!(jobs[0]["permissions"], "read-only");
    assert_eq!(c.call("wait", json!({"name":"agent"}))["status"], "done");
    let args = fs::read_to_string(d.join("claude.args")).unwrap();
    assert!(args.contains("--strict-mcp-config"), "{args}");
    assert!(args.contains("WebSearch,WebFetch\n"), "{args}");
}

#[test]
fn worker_merges_manager_tool_options_on_start_and_resume() {
    for backend in ["codex", "pi"] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut cmd = command(d);
        cmd.arg("serve");
        let arg = r#"mcp_servers.Ray.env.PROBE="value""#;
        let options = if backend == "codex" {
            fs::create_dir(d.join(".codex")).unwrap();
            fs::write(d.join(".codex/config.toml"),
                "[mcp_servers.Ray]\ncommand='fixture'\nrequired=true\n[mcp_servers.parley_team]\ncommand='false'").unwrap();
            json!({"deny":[],"args":["-c",arg]})
        } else {
            cmd.args(["--coordinator", "pi", "probe"]);
            json!({"deny":["bash","edit"],"args":["-ne"]})
        };
        let access = json!({"host":backend,"dirs":[],"bypass":false,"approve_for_me":false,"has_options":true});
        cmd.env("PARLEY_HOOK_ACCESS", access.to_string())
            .env("PARLEY_HOOK_OPTIONS", options.to_string());
        let mut c = Client::start(cmd);
        c.call("spawn",json!({"agents":[{"name":"agent","backend":backend,"model":"test","effort":"high","task":"check"}]}));
        for resume in [false, true] {
            if resume {
                c.call("send", json!({"name":"agent","message":"again"}));
            }
            assert_eq!(c.call("wait", json!({"name":"agent"}))["status"], "done");
            let args = fs::read_to_string(d.join(format!("{backend}.args"))).unwrap();
            if backend == "codex" {
                let table = args.find("mcp_servers={").unwrap();
                assert!(table < args.find(arg).unwrap(), "{args}");
                assert!(args.contains(r#""parley_team".enabled=false"#));
                assert!(args.contains(r#""Ray".required=false"#));
                assert_eq!(args.lines().any(|a| a == "resume"), resume);
            } else {
                assert_eq!(args.matches("--exclude-tools").count(), 1);
                assert!(args.contains("--exclude-tools\nbash,edit,mcp__parley_team__*\n"));
                assert!(args.lines().any(|a| a == "-ne"));
                assert_eq!(args.lines().any(|a| a == "--session"), resume);
            }
        }
    }
}

#[test]
fn mixed_batch_starts_immediately_and_only_shares_requested_diff() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "init",
            "--allow-empty",
        ],
    ] {
        assert!(
            Command::new("git")
                .current_dir(d)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(d.join("change"), "SHARED_PATCH").unwrap();
    assert!(
        Command::new("git")
            .current_dir(d)
            .args(["add", "change"])
            .status()
            .unwrap()
            .success()
    );
    let mut c = Client::new(d);
    let jobs = c.call("spawn_agents",json!({"agents":[
        {"name":"x","backend":"agy","effort":"high","role":"Styl","model":"orbit-4-wave-high","task":"check","include_diff":true},
        {"name":"y","backend":"claude","effort":"high","role":"Testy","model":"sonnet","task":"check"},
        {"name":"z","backend":"codex","model":"test-gpt","effort":"high","role":"Interfejs","task":"check","include_diff":true}
    ]}));
    assert!(
        jobs.as_array()
            .unwrap()
            .iter()
            .all(|j| j["status"] == "running")
    );
    for (name, result) in [("x", "agy ok"), ("y", "ok"), ("z", "codex ok")] {
        assert_eq!(c.call("wait_agent", json!({"name":name}))["result"], result);
    }
    let args = fs::read_to_string(d.join("agy.args")).unwrap();
    assert!(args.contains("--model\norbit-4-wave-high"));
    assert!(!args.contains("--sandbox") && !args.contains("command(*)"));
    assert!(
        !args.contains("\"deny\"") && args.contains("\"ask\":[\"write_file(*)\"]"),
        "{args}"
    );
    for cli in ["codex", "claude", "agy"] {
        let prompt = fs::read_to_string(d.join(format!("{cli}.in"))).unwrap();
        assert_eq!(prompt.contains("SHARED_PATCH"), cli != "claude");
    }
    assert!(!snapshot(d).contains("SHARED_PATCH"));
    assert!(!snapshot(d).contains("hidden"));
    c.call("assign_task", json!({"name":"x","task":"FAIL_TASK"}));
    let result = c.call("wait_agent", json!({"name":"x"}));
    assert_eq!(result["status"], "failed");
    assert_eq!(result["result"], "model unavailable");
}

#[test]
fn validates_batch_before_launch_and_rejects_stale_presets() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    for bad in [
        json!({"backend":"pi","model":"sample/local","name":"b","effort":"--invalid"}),
        json!({"name":"b","backend":"agy","model":"orbit-4-wave-high","effort":"max"}),
        json!({"name":"b","backend":"codex","effort":"high","model":"--help"}),
        json!({"backend":"pi","model":"sample/local","effort":"high","name":"b","role":"a\nb"}),
        json!({"backend":"pi","model":"sample/local","effort":"high","name":"a"}),
    ] {
        c.send(
            1,
            "tools/call",
            json!({"name":"spawn_agents","arguments":{"agents":[{"backend":"pi","model":"sample/local","effort":"high","name":"a","task":"block"},bad]}}),
        );
        assert_eq!(c.read()["result"]["isError"], true);
        assert_eq!(c.call("list_agents", json!({})), json!([]));
    }
    c.send(
        2,
        "tools/call",
        json!({"name":"start_review","arguments":{"role":"both"}}),
    );
    assert_eq!(c.read()["result"]["isError"], true);
    for args in [
        vec!["review"],
        vec!["team", "review"],
        vec!["team", "codex", "--review"],
    ] {
        assert!(
            !parley_command()
                .current_dir(d)
                .envs(common::env(d))
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

#[test]
fn missing_cli_is_visible_alongside_successful_workers() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    fs::remove_file(dir.path().join("agy")).unwrap();
    let jobs = c.call(
        "spawn_agents",
        json!({"agents":[
            {"name":"mapa","backend":"agy","model":"orbit-4-wave-high","effort":"high","task":"check"},
            {"name":"kod","backend":"pi","model":"sample/local","effort":"high","task":"check"}
        ]}),
    );
    assert_eq!(jobs[0]["status"], "failed");
    assert_eq!(
        c.wait_with_alarm("wait_agent", "kod", "mapa", "error")["status"],
        "done"
    );
    assert_eq!(
        c.call("wait", json!({"name":"mapa"}))["code"],
        "launch_failed"
    );
    let tree = snapshot(dir.path());
    assert!(
        tree.contains("mapa") && tree.contains("błąd") && tree.contains("gotowe"),
        "{tree}"
    );
}

impl Client {
    /// Call a tool from a Codex turn with the given rights.
    fn call_as(&mut self, sandbox: &str, review: bool, name: &str, args: Value) -> Value {
        self.send(
            1,
            "tools/call",
            json!({"_meta":{"x-codex-turn-metadata":{"sandbox_mode":sandbox,"auto_review_enabled":review}},
                "name":name,"arguments":args}),
        );
        let reply = self.read();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }
    fn reject(&mut self, tool: &str, args: Value) {
        self.send(7, "tools/call", json!({"name":tool,"arguments":args}));
        let value = self.read();
        assert_eq!(value["result"]["isError"], true, "{value}");
    }
}

// A text-only CLI fixture with no dependency on login, network or a shell
// interpreting messages. It implements the same turn protocol as a model.
fn fixture(d: &Path) -> Client {
    let config = d.join(".config/parley");
    fs::create_dir_all(&config).unwrap();
    let script = d.join("fixture");
    fs::write(&script,r#"#!/bin/sh
input=$(cat)
name=$(printf '%s\n' "$input" | head -1 | cut -d' ' -f3 | tr -d .)
printf '%s\n' "$input" > "$name.last"
printf '%s\n' "$@" > "$name.flags"
case "$input" in
  *"Current task from coordinator:
question"*) echo '{"parley":1,"confirm":"Use option A?"}';;
  *"Child results"*leaf-report*) echo "merged leaf-report";;
  *"Current task from coordinator:
delegate"*) echo '{"parley":1,"spawn":[{"name":"branch","role":"Specialist","task":"split"}]}';;
  *"Current task from chief:
split"*) echo '{"parley":1,"spawn":[{"name":"leaf","role":"Researcher","task":"think"}]}';;
  *"Current task from branch:
think"*) if test -f block-leaf; then exec sleep 15; fi; echo leaf-report;;
  *"Current task from coordinator:
notify"*) echo '{"parley":1,"answer":"sent","send":[{"to":"receiver","message":"note-to-reader"}]}';;
  *"Current task from coordinator:
slow-question"*) while ! test -f release; do sleep 0.02; done; echo '{"parley":1,"confirm":"Use option A?"}';;
  *"Current task from coordinator:
slow-notify"*) while ! test -f release; do sleep 0.02; done; echo '{"parley":1,"send":[{"to":"receiver","message":"note-to-reader"}],"answer":"sent"}';;
  *"Current task from coordinator:
slow-spawn"*) while ! test -f release; do sleep 0.02; done; echo '{"parley":1,"spawn":[{"name":"kid","role":"Helper","task":"look"}]}';;
  *"Current task from coordinator:
slow-work"*) while ! test -f finish; do sleep 0.02; done; echo worked;;
  *"Current task from coordinator:
ask-child"*) echo '{"parley":1,"spawn":[{"name":"kid","role":"Helper","task":"child-question"}]}';;
  *"Child results"*) echo '{"parley":1,"confirm":"Child asks: Use option A?"}';;
  *"Current task from coordinator:
two-children"*) echo '{"parley":1,"spawn":[{"name":"kid","role":"Helper","task":"child-question"},{"name":"slow","role":"Helper","task":"child-slow"}]}';;
  *"Current task from parent:
child-slow"*) while ! test -f release; do sleep 0.02; done; echo ready;;
  *"Current task from sender:
peer-slow"*) while ! test -f peer-release; do sleep 0.02; done; echo ready;;
  *"Current task from coordinator:
many-notes"*) echo '{"parley":1,"send":[{"to":"receiver","message":"peer-slow"},{"to":"receiver","message":"two"},{"to":"locked","message":"one"}],"answer":"sent"}';;
  *"Current task from parent:
child-question"*) while test -f hold-question; do sleep 0.02; done; echo '{"parley":1,"confirm":"Use option A?"}';;
  *"Current task from coordinator:
forbidden"*) echo '{"parley":1,"send":[{"to":"wrong","message":"unauthorized"}]}';;
  *"Current task from coordinator:
hold"*) exec sleep 15;;
  *) echo "response-$name";;
esac
"#).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(config.join("adapters.json"),json!({"fixture":{"command":script,"args":["read","{model}","{effort}"],"write_args":["edit","{model}","{effort}"],"models":["first","second"],"efforts":["slow","fast"]}}).to_string()).unwrap();
    Client::new(d)
}

fn profile(name: &str) -> Value {
    json!({"name":name,"backend":"fixture","model":"first","effort":"slow"})
}

#[test]
fn memory_settings_restart_and_private_templates() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let catalog = c.call("models", json!({}));
    assert_eq!(catalog["fixture"]["models"], json!(["first", "second"]));
    assert_eq!(catalog["fixture"]["installed"], true);
    assert_eq!(catalog["fixture"]["quota"]["status"], "unknown");
    let mut a = profile("writer");
    a["task"] = json!("first-secret");
    c.call("spawn", json!({"agents":[a]}));
    assert_eq!(
        c.call("wait", json!({"name":"writer"}))["result"],
        "response-writer"
    );
    c.call(
        "update",
        json!({"name":"writer","role":"Author","model":"second","effort":"fast"}),
    );
    c.call("send", json!({"name":"writer","message":"next"}));
    c.call("wait", json!({"name":"writer"}));
    let input = fs::read_to_string(d.join("writer.last")).unwrap();
    assert!(
        input.contains("first-secret")
            && input.contains("response-writer")
            && input.contains("Author")
    );
    assert_eq!(
        fs::read_to_string(d.join("writer.flags")).unwrap(),
        "edit\nsecond\nfast\n"
    );
    c.call("update", json!({"name":"writer","persistent":false}));
    let job = c.call("send", json!({"name":"writer","message":"hold"}));
    let pending = c.call("update", json!({"name":"writer","effort":"slow"}));
    assert_eq!(pending["next"]["effort"], "slow");
    assert_eq!(pending["effort"], "fast");
    let restarted = c.call(
        "update",
        json!({"name":"writer","model":"first","restart":true}),
    );
    assert_ne!(restarted["pid"], job["pid"]);
    assert_eq!(restarted["effort"], "slow");
    assert_eq!(restarted["model"], "first");
    c.call("stop", json!({"name":"writer"}));
    c.call("send", json!({"name":"writer","message":"final"}));
    c.call("wait", json!({"name":"writer"}));
    assert!(
        !fs::read_to_string(d.join("writer.last"))
            .unwrap()
            .contains("first-secret")
    );
    c.call("update", json!({"save_template":"group"}));
    let path = d.join(".config/parley/teams/group.json");
    let saved = fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("permissions"));
    // Templates of 1.x could limit a role.
    let mut old: Value = serde_json::from_str(&saved).unwrap();
    old[0]["permissions"] = json!("read-only");
    fs::write(&path, old.to_string()).unwrap();
    c.reject("update", json!({"save_template":"group"}));
    c.reject("update", json!({"save_template":"../bad"}));
    let file = fs::read_to_string(d.join(".config/parley/teams/group.json")).unwrap();
    for secret in ["first-secret", "response-writer", "final", "hold"] {
        assert!(!file.contains(secret));
    }
    drop(c);
    let mut c = fixture(d);
    let agents = c.call("spawn", json!({"template":"group"}));
    assert_eq!(agents[0]["status"], "idle");
    assert_eq!(agents[0]["role"], "Author");
    assert_eq!(
        agents[0]["permissions"], "workspace-write",
        "a saved limit is ignored"
    );
}

#[test]
fn nested_delegation_works_with_one_slot_and_removal_clears_the_tree() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.call("update", json!({"max_parallel":1,"max_depth":3}));
    let mut a = profile("chief");
    a["delegate"] = json!(true);
    a["task"] = json!("delegate");
    c.call("spawn", json!({"agents":[a]}));
    let result = c.call("wait", json!({"name":"chief"}));
    assert_eq!(result["result"], "merged leaf-report", "{result}");
    for name in ["chief", "branch", "leaf"] {
        assert_eq!(
            fs::read_to_string(d.join(format!("{name}.flags"))).unwrap(),
            "edit\nfirst\nslow\n"
        );
    }
    let tree = snapshot(d);
    assert!(
        tree.contains("└─ ✓ chief")
            && tree.contains("   └─ ✓ branch")
            && tree.contains("     └─ ✓ leaf"),
        "{tree}"
    );
    c.reject("update", json!({"max_depth":2}));
    c.reject("update", json!({"name":"chief","parent":"leaf"}));
    c.reject("remove", json!({"name":"chief"}));
    assert_eq!(
        c.call("remove", json!({"name":"chief","recursive":true}))["removed"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(!snapshot(d).contains("chief"));
}

#[test]
fn peer_delivery_is_scoped_and_limited_and_queued_work_survives() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.call("update", json!({"max_parallel":1}));
    let mut sender = profile("sender");
    sender["peers"] = json!(["receiver"]);
    sender["task"] = json!("notify");
    c.call(
        "spawn",
        json!({"agents":[sender,profile("receiver"),profile("wrong")]}),
    );
    assert_eq!(c.call("wait", json!({"name":"sender"}))["result"], "sent");
    assert_eq!(
        c.call("wait", json!({"name":"receiver"}))["result"],
        "response-receiver"
    );
    let recipient = fs::read_to_string(d.join("receiver.last")).unwrap();
    assert!(recipient.contains("from sender") && recipient.contains("note-to-reader"));
    assert!(!snapshot(d).contains("note-to-reader"));
    c.call("send", json!({"name":"sender","message":"forbidden"}));
    assert_eq!(c.call("wait", json!({"name":"sender"}))["status"], "failed");
    assert!(!d.join("wrong.last").exists());
    c.call("send", json!({"name":"sender","message":"hold"}));
    let queued = c.call("send", json!({"name":"receiver","message":"one"}));
    assert_eq!(queued["status"], "queued");
    assert_eq!(
        c.call("send", json!({"name":"receiver","message":"two"}))["queued"],
        2
    );
    c.call("stop", json!({"name":"sender"}));
    assert_eq!(c.call("wait", json!({"name":"receiver"}))["status"], "done");
    assert_eq!(c.call("wait", json!({"name":"receiver"}))["status"], "done");
    let input = fs::read_to_string(d.join("receiver.last")).unwrap();
    assert!(input.contains("one") && input.contains("two"), "{input}");
}

#[test]
fn the_mode_of_the_manager_decides_the_tools_of_every_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    let mut tools = json!({"mcpServers":{
        "Ray":{"command":"PRIVATE_COMMAND","env":{"KEY":"PRIVATE_TOKEN"}},
        "dead":{"url":"http://127.0.0.1:1/PRIVATE_URL"},
        "parley_team":{"command":"unused"},
        "off":{"enabled":false,"disabled":true},
        "https://private.example/PRIVATE_TOKEN":{"command":"unused"}
    }});
    for path in [".claude.json", "mcp.json", ".gemini/config/mcp_config.json"] {
        let path = d.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, tools.to_string()).unwrap();
    }
    tools = json!({"mcpServers":{"project":{"command":"PRIVATE_PROJECT"}}});
    for path in [".mcp.json", ".pi/mcp.json", ".agents/mcp_config.json"] {
        let path = d.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, tools.to_string()).unwrap();
    }
    fs::create_dir_all(d.join(".codex")).unwrap();
    let config = r#"
[mcp_servers.Ray]
command="PRIVATE_COMMAND"
env={KEY="PRIVATE_TOKEN"}
[mcp_servers.dead]
url="http://127.0.0.1:1/PRIVATE_URL"
required=true
[mcp_servers.parley_team]
command="PRIVATE_COMMAND"
[mcp_servers.project]
command="PRIVATE_PROJECT"
[mcp_servers.off]
command="false"
enabled=false
"#;
    fs::write(d.join(".codex/config.toml"), config).unwrap();
    let models = c.call("models", json!({}));
    assert!(!models.to_string().contains("PRIVATE_"));
    for (backend, read, write) in [
        (
            "pi",
            vec![
                "--offline",
                "--no-approve",
                "--no-extensions",
                "--no-mcp",
                "--no-skills",
                "--no-context-files",
                "--no-prompt-templates",
                "read,grep,find,ls\n",
            ],
            vec!["--exclude-tools", "mcp__parley_team__*"],
        ),
        (
            "codex",
            vec![
                "--ignore-rules",
                "read-only",
                "--disable",
                "apps",
                "plugins",
                "hooks",
                "multi_agent",
                "multi_agent_v2",
                "--ask-for-approval",
                "never",
                r#""Ray".enabled=false"#,
            ],
            vec![r#""dead".required=false"#, r#""parley_team".enabled=false"#],
        ),
        (
            "agy",
            vec![
                "--disable-slash-commands",
                "command(*)",
                "mcp(*)",
                "\"allow\":[\"read_url(*)\"]",
                "execute_url(*)",
                "download_url(*)",
                "write_file(*)",
                "edit_file(*)",
            ],
            vec!["--no-server", "stream-json"],
        ),
        (
            "claude",
            vec![
                "--strict-mcp-config",
                "--disable-slash-commands",
                "plan",
                "--tools",
                "Read,Grep,Glob,WebSearch,WebFetch",
            ],
            vec![
                "--permission-prompts",
                "none",
                "deniedMcpServers",
                "parley_team",
            ],
        ),
    ] {
        let job = c.call_as(
            "workspace-write",
            false,
            "spawn",
            json!({"agents":[{"name":backend,"backend":backend,"model":"test","effort":"high","task":"check"}]}),
        );
        assert_eq!(job[0]["permissions"], "workspace-write");
        let capabilities = &models[backend];
        assert_eq!(capabilities["write"], true);
        let names = json!(["Ray", "dead", "project"]);
        assert_eq!(capabilities["configured_mcp_servers"], names, "{backend}");
        assert_eq!(capabilities["mcp"], "CLI policy and project trust");
        for access in ["default", "read-only", "workspace-write"] {
            if access != "default" {
                c.call_as(
                    access,
                    true,
                    "send",
                    json!({"name":backend,"message":"check"}),
                );
            }
            let page = c.event_page(json!({}));
            let event = &page["events"][0];
            assert_eq!(event["agent"], backend, "{page}");
            assert_eq!(
                event["may_have_changed_files"],
                access != "read-only",
                "{event}"
            );
            let reply = c.call("wait", json!({"name":backend}));
            assert_eq!(reply["status"], "done", "{reply}");
            let flags = fs::read_to_string(d.join(format!("{backend}.args"))).unwrap();
            let list = c.call("list", json!({}));
            assert!(!format!("{flags}{reply}{list}").contains("PRIVATE_"));
            assert!(
                !flags.contains("dangerously")
                    && !flags.contains("--trust")
                    && !flags.contains("--approve")
            );
            let row = list["agents"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["name"] == backend)
                .unwrap();
            let readonly = access == "read-only";
            if readonly && backend == "codex" {
                assert!(
                    flags.contains("--sandbox\nread-only") && !flags.contains("enabled=true"),
                    "{flags}"
                );
            }
            if backend == "agy" {
                let sandbox = flags.lines().any(|f| f == "--sandbox");
                let proceed = flags.contains("\"toolPermission\":\"proceed-in-sandbox\"");
                match access {
                    "default" => assert!(sandbox && proceed, "{flags}"),
                    "read-only" => assert!(sandbox && !proceed, "{flags}"),
                    _ => assert!(
                        !sandbox && !proceed && flags.contains("--mode\nauto"),
                        "{flags}"
                    ),
                }
            }
            for arg in &read {
                assert_eq!(
                    if arg.starts_with("--") {
                        flags.lines().any(|f| f == *arg)
                    } else {
                        flags.contains(arg)
                    },
                    readonly,
                    "{backend} {access} {arg} {flags}"
                );
            }
            if readonly {
                assert!(row["access"]["mcp"].as_str().unwrap().contains("disabled"));
                assert!(row["access"]["configured_mcp_servers"].is_null());
            } else {
                for arg in &write {
                    assert!(flags.contains(arg), "{backend} {access} {arg} {flags}");
                }
                assert_eq!(row["access"]["configured_mcp_servers"], names);
                assert_eq!(row["access"]["shell"], "as this session's mode allows");
            }
        }
    }
    assert_eq!(
        fs::read_to_string(d.join(".codex/config.toml")).unwrap(),
        config
    );
    assert!(!snapshot(d).contains("PRIVATE_"));
}

#[test]
fn workers_cannot_start_a_nested_team_server() {
    let dir = tempfile::tempdir().unwrap();
    let out = command(dir.path())
        .arg("serve")
        .env("PARLEY_WORKER", "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot start a team server"));
}

#[test]
fn depth_is_checked_before_start() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.call("update", json!({"max_depth":1}));
    let mut a = profile("chief");
    a["delegate"] = json!(true);
    a["task"] = json!("delegate");
    let b = profile("receiver");
    c.call("spawn", json!({"agents":[a,b]}));
    assert_eq!(c.call("wait", json!({"name":"chief"}))["status"], "failed");
    assert!(!d.join("branch.last").exists());
    c.reject("update", json!({"name":"chief","parent":"receiver"}));
    c.reject("update", json!({"max_parallel":0}));
    c.reject("update", json!({"name":"chief","backend":"/bin/sh"}));
    c.reject(
        "spawn",
        json!({"agents":[{"name":"rogue","backend":"fixture","model":"first","effort":"slow","command":"/bin/sh"}]}),
    );
}

#[test]
fn a_worker_question_reaches_the_coordinator_without_a_form() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    // A host with form support must not get one either. Every reply below is
    // the next line of output, so a form would fail the test.
    c.send(
        10,
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{"elicitation":{"form":{}}}}),
    );
    assert_eq!(c.read()["id"], 10);
    c.send(12, "tools/list", json!({}));
    assert!(!c.read().to_string().contains("\"ask\""));
    let mut a = profile("reader");
    a["task"] = json!("question");
    c.call("spawn", json!({"agents":[a]}));
    let state = c.call("wait", json!({"name":"reader"}));
    assert_eq!(state["status"], "done");
    assert_eq!(state["question"], true);
    assert_eq!(state["result"], "Use option A?");
    c.reject("approve", json!({"name":"reader","confirm":true}));
    c.call(
        "send",
        json!({"name":"reader","message":"The user chose B"}),
    );
    let state = c.call("wait", json!({"name":"reader"}));
    assert!(state["question"].is_null());
    assert_eq!(state["result"], "response-reader");
    let input = fs::read_to_string(d.join("reader.last")).unwrap();
    assert!(input.contains("Use option A?") && input.contains("The user chose B"));
}

impl Client {
    fn bind(&mut self, thread: &str) -> Value {
        self.send(
            98,
            "tools/call",
            json!({"_meta":{"threadId":thread},"name":"list","arguments":{"detail":true}}),
        );
        let reply = self.read();
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }
    fn reject_thread(&mut self, thread: &str) {
        self.send(
            99,
            "tools/call",
            json!({"_meta":{"threadId":thread},"name":"list","arguments":{"detail":true}}),
        );
        assert_eq!(self.read()["result"]["isError"], true);
    }
}

#[test]
fn team_restores_actual_cli_threads_and_links_without_replaying_prompts() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("coordinator-A");
    c.call("update", json!({"max_depth":5,"max_parallel":2}));
    c.call("spawn",json!({"agents":[
        {"name":"a","backend":"codex","model":"test-gpt","effort":"high","task":"context-alpha","role":"Planner","delegate":true,"peers":["b"]},
        {"name":"b","backend":"pi","model":"sample/local","effort":"high","task":"context-beta","parent":"a"},
        {"name":"c","backend":"claude","task":"context-gamma","model":"sonnet","effort":"high"},
        {"name":"d","backend":"agy","effort":"high","task":"context-delta","model":"orbit-4-wave-high"}
    ]}));
    let roles = [
        ("a", "codex", "resume", "test", "--ephemeral"),
        ("b", "pi", "--session", "pi-native", "--no-session"),
        (
            "c",
            "claude",
            "--resume",
            "claude-native",
            "--no-session-persistence",
        ),
        ("d", "agy", "--conversation", "agy-native", "--continue"),
    ];
    for (name, cli, flag, id, ephemeral) in roles {
        let r = c.call("wait", json!({"name":name}));
        assert_eq!(r["status"], "done", "{r}");
        assert_eq!(r["session_id"], id);
        let args = fs::read_to_string(d.join(format!("{cli}.args"))).unwrap();
        assert!(!args.lines().any(|a| a == flag || a == ephemeral), "{args}");
    }
    let file = d.join(".local/state/parley/teams/coordinator-A.json");
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
    assert!(!fs::read_to_string(&file).unwrap().contains("Recent turns"));
    c.reject_thread("coordinator-B");
    let mut other = Client::new(d);
    other.reject_thread("coordinator-A");
    other.reject_thread("../invalid");
    assert_eq!(other.bind("coordinator-B")["agents"], json!([]));
    drop(other);
    drop(c);
    let list = command(d).arg("sessions").output().unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let id = saved["parley_id"].as_str().unwrap();
    assert!(String::from_utf8_lossy(&list.stdout).contains(id));
    let mut c = Client::new(d);
    let restored = c.bind("coordinator-A");
    assert_eq!(restored["settings"]["max_depth"], 5);
    assert_eq!(restored["settings"]["max_parallel"], 2);
    assert_eq!(restored["agents"][1]["parent"], "a");
    assert_eq!(restored["agents"][0]["peers"], json!(["b"]));
    assert_eq!(restored["agents"][2]["model"], "sonnet");
    assert_eq!(c.call("wait", json!({"name":"a"}))["result"], "codex ok");
    for (name, cli, flag, id, _) in roles {
        c.call("send", json!({"name":name,"message":"next question"}));
        let r = c.call("wait", json!({"name":name}));
        assert_eq!(r["session_id"], id);
        let args = fs::read_to_string(d.join(format!("{cli}.args"))).unwrap();
        assert!(args.contains(&format!("{flag}\n{id}\n")), "{args}");
        let input = fs::read_to_string(d.join(format!("{cli}.in"))).unwrap();
        assert!(
            input.contains("next question")
                && !input.contains("context-")
                && !input.contains("Recent turns"),
            "{input}"
        );
    }
    c.call("update", json!({"name":"a","clear_memory":true}));
    assert!(c.call("list", json!({"detail":true}))["agents"][0]["session_id"].is_null());
    c.call(
        "update",
        json!({"name":"c","backend":"codex","model":"test-gpt","effort":"high"}),
    );
    assert!(c.call("list", json!({"detail":true}))["agents"][2]["session_id"].is_null());
    drop(c);
    let mut c = Client::new(d);
    assert!(c.bind("coordinator-A")["agents"][0]["session_id"].is_null());
}

#[test]
fn restored_queue_stays_paused_until_explicitly_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("interrupted");
    let mut a = profile("editor");
    a["task"] = json!("hold");
    c.call("spawn", json!({"agents":[a]}));
    c.call("send", json!({"name":"editor","message":"queued job"}));
    drop(c);
    let mut c = fixture(d);
    let state = c.bind("interrupted");
    assert_eq!(state["agents"][0]["status"], "paused");
    assert_eq!(state["agents"][0]["queued"], 2);
    assert!(state["agents"][0]["pid"].is_null());
    assert!(snapshot(d).contains("wstrzymano"));
    let resumed = c.call("send", json!({"name":"editor","resume_pending":true}));
    assert_eq!(resumed["status"], "running");
    drop(c);
    let mut c = fixture(d);
    assert_eq!(c.bind("interrupted")["agents"][0]["status"], "paused");
    c.call("stop", json!({"name":"editor"}));
    c.call("remove", json!({"name":"editor"}));
    drop(c);
    let mut c = fixture(d);
    assert_eq!(c.bind("interrupted")["agents"], json!([]));
}

#[test]
fn standalone_adapter_history_outlives_six_turns_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = fixture(dir.path());
    c.bind("custom");
    c.call("spawn", json!({"agents":[profile("helper")]}));
    for n in 0..8 {
        c.call(
            "send",
            json!({"name":"helper","message":format!("remember-{n}-{}","x".repeat(4700))}),
        );
        assert_eq!(c.call("wait", json!({"name":"helper"}))["status"], "done");
    }
    drop(c);
    let mut c = fixture(dir.path());
    c.bind("custom");
    c.call("send", json!({"name":"helper","message":"last"}));
    c.call("wait", json!({"name":"helper"}));
    let prompt = fs::read_to_string(dir.path().join("helper.last")).unwrap();
    assert!(prompt.contains("remember-0-") && prompt.len() > 32768);
}

#[test]
fn codex_first_bind_rejects_another_launch_without_switching_teams() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let start = |id: &str| {
        let mut cmd = command(d);
        cmd.args(["serve", "--id", id])
            .env("PARLEY_RUN", id)
            .env_remove("PARLEY_PRIVATE")
            .env_remove("PARLEY_WORKER");
        Client::start(cmd)
    };
    let mut previous = start("Y");
    previous.bind("old-thread");
    previous.call("update", json!({"max_parallel":7}));
    drop(previous);
    let saved = d.join(".local/state/parley/teams/old-thread.json");
    let before = fs::read(&saved).unwrap();
    let mut current = start("X");
    current.send(
        1,
        "tools/call",
        json!({
            "_meta":{"threadId":"old-thread"},"name":"list","arguments":{}
        }),
    );
    let reply = current.read();
    let result = &reply["result"];
    assert_eq!(result["isError"], true, "{reply}");
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Ten wątek należy do zespołu Y. Zamknij czat i uruchom: parley resume Y"),
        "{reply}"
    );
    assert_eq!(fs::read(&saved).unwrap(), before);
    current.call("request_list", json!({}));
    let fresh = current.bind("new-thread");
    assert_eq!(fresh["settings"]["id"], "X");
    assert_ne!(fresh["settings"]["max_parallel"], 7);
    // Both servers remain live. X must have released the native thread lock.
    let mut resumed = start("Y");
    let old = resumed.bind("old-thread");
    assert_eq!(old["settings"]["id"], "Y");
    assert_eq!(old["settings"]["max_parallel"], 7);
    resumed.call("request_list", json!({}));
}

#[test]
fn standalone_bind_without_launch_restores_the_saved_team_id() {
    let dir = tempfile::tempdir().unwrap();
    let start = |id: &str| {
        let mut cmd = command(dir.path());
        cmd.args(["serve", "--id", id]).env_remove("PARLEY_RUN");
        Client::start(cmd)
    };
    let mut original = start("Y");
    original.bind("saved-thread");
    original.call("update", json!({"max_parallel":7}));
    drop(original);
    let mut standalone = start("X");
    let restored = standalone.bind("saved-thread");
    assert_eq!(restored["settings"]["id"], "Y");
    assert_eq!(restored["settings"]["max_parallel"], 7);
}

#[test]
fn resume_waits_for_the_previous_server_to_release_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut previous = Client::new(d);
    previous.bind("closing");
    previous.call("update", json!({"max_depth":4}));
    let mut resume = command(d);
    install_cli(d.join("codex"), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    let next = resume
        .args(["resume", "closing"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(250));
    drop(previous);
    let out = next.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).ends_with("resume\nclosing\n"));
}

#[test]
fn team_resume_launches_the_exact_saved_coordinator_only_in_its_project() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    let saved = c.bind("saved-thread");
    let short = saved["settings"]["id"].as_str().unwrap();
    c.call(
        "spawn",
        json!({"agents":[{"name":"lab","backend":"pi","model":"sample/local","effort":"high"}]}),
    );
    drop(c);
    let mut resume = command(d);
    install_cli(d.join("codex"), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    let result = resume.arg("resume").output().unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    let args = String::from_utf8(result.stdout).unwrap();
    assert!(
        args.contains(&format!(
            r#"["team","serve","--session","saved-thread","--id","{short}"]"#
        )),
        "{args}"
    );
    assert!(args.ends_with("resume\nsaved-thread\n"), "{args}");
    assert!(!args.contains("--last"));
    let from_short = parley_command()
        .current_dir(d)
        .envs(common::env(d))
        .env("PATH", d)
        .args(["resume", short])
        .output()
        .unwrap();
    assert!(from_short.status.success());
    assert_eq!(String::from_utf8(from_short.stdout).unwrap(), args);
    let other = tempfile::tempdir().unwrap();
    let result = command(d)
        .current_dir(other.path())
        .args(["resume", "saved-thread"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("wrong project"));
}

#[test]
fn nonpersistent_role_restores_only_profile() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("opt-out");
    c.call("spawn",json!({"agents":[{"name":"temporary","backend":"codex","model":"test-gpt","effort":"high","persistent":false,"task":"private test input"}]}));
    assert_eq!(
        c.call("wait", json!({"name":"temporary"}))["status"],
        "done"
    );
    assert!(
        fs::read_to_string(d.join("codex.args"))
            .unwrap()
            .contains("--ephemeral")
    );
    drop(c);
    let saved = fs::read_to_string(d.join(".local/state/parley/teams/opt-out.json")).unwrap();
    assert!(!saved.contains("private test input") && !saved.contains("codex ok"));
    let mut c = Client::new(d);
    let state = c.bind("opt-out");
    assert_eq!(state["agents"][0]["status"], "idle");
    assert!(state["agents"][0]["session_id"].is_null());
}

fn usage_client(d: &Path, backend: &str) -> Client {
    let mut cmd = command(d);
    install_cli(
        d.join(backend),
        r#"#!/bin/sh
case "$1" in app-server|usage|models) exit 1 ;; esac
cat "$HOME/events"
"#,
    )
    .unwrap();
    cmd.arg("serve").env("PARLEY_LOG", "1");
    let mut c = Client::start(cmd);
    if c.bind("usage")["agents"] == json!([]) {
        c.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":backend,"model":"fixture","effort":"high"}]}),
        );
    }
    c
}

fn usage_turn(d: &Path, c: &mut Client, events: &[Value]) -> Value {
    fs::write(
        d.join("events"),
        events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    c.call("send", json!({"name":"a","message":"task"}));
    let result = c.call("wait", json!({"name":"a"}));
    assert_eq!(result["status"], "done", "{result}");
    result
}

fn codex_events(id: &str, n: u64) -> [Value; 3] {
    [
        json!({"type":"thread.started","thread_id":id}),
        json!({"type":"item.completed","item":{"type":"agent_message","text":"done"}}),
        json!({"type":"turn.completed","usage":{"input_tokens":n*10,"cached_input_tokens":n*4,"output_tokens":n}}),
    ]
}

#[test]
fn codex_usage_counts_deltas_across_resume_and_resets() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = usage_client(d, "codex");
    usage_turn(d, &mut c, &codex_events("thread", 10));
    let second = usage_turn(d, &mut c, &codex_events("thread", 15));
    assert_eq!(
        second["turn_usage"],
        json!({"input":50,"cached":20,"output":5,"total":55})
    );
    drop(c);
    let mut c = usage_client(d, "codex");
    let third = usage_turn(d, &mut c, &codex_events("thread", 17));
    assert_eq!(third["turn_usage"]["total"], 22);
    assert_eq!(c.call("list", json!({}))["usage"]["total"], 187);
    let view = snapshot(d);
    assert!(
        view.contains("187 tok.") && view.contains("tura 22"),
        "{view}"
    );
    let stats = parley_command()
        .args(["stats", "--json"])
        .current_dir(d)
        .envs(common::env(d))
        .output()
        .unwrap();
    let stats: Value = serde_json::from_slice(&stats.stdout).unwrap();
    assert_eq!(stats[0]["total"], 187);
    assert_eq!(stats[0]["cached"], 68);
    let reset = usage_turn(d, &mut c, &codex_events("thread", 2));
    assert_eq!(reset["turn_usage"]["total"], 22);
    c.call("update", json!({"name":"a","clear_memory":true}));
    let fresh = usage_turn(d, &mut c, &codex_events("new", 12));
    assert_eq!(fresh["turn_usage"]["total"], 132);
    assert_eq!(fresh["usage"]["total"], 341);
}

#[test]
fn legacy_and_missing_usage_establish_a_baseline_without_recounting_history() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = usage_client(d, "codex");
    usage_turn(d, &mut c, &codex_events("thread", 10));
    drop(c);
    let path = d.join(".local/state/parley/teams/usage.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["jobs"][0]
        .as_object_mut()
        .unwrap()
        .remove("session_usage");
    fs::write(path, saved.to_string()).unwrap();
    let mut c = usage_client(d, "codex");
    let old = usage_turn(d, &mut c, &codex_events("thread", 1000));
    assert!(old["turn_usage"].is_null());
    assert_eq!(old["usage"]["total"], 110);
    assert_eq!(
        usage_turn(d, &mut c, &codex_events("thread", 1001))["turn_usage"]["total"],
        11
    );
    let mut missing = codex_events("thread", 1002);
    missing[2] = json!({"type":"turn.completed"});
    usage_turn(d, &mut c, &missing);
    let unknown = usage_turn(d, &mut c, &codex_events("thread", 1500));
    assert!(unknown["turn_usage"].is_null());
    assert_eq!(unknown["usage"]["total"], 121);
}

#[test]
fn agy_usage_subtracts_only_session_results_and_keeps_step_reports() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = usage_client(d, "agy");
    let events = |input, output, cached| {
        [
            json!({"event":"init","conversation_id":"thread"}),
            json!({"event":"step_update","step_update":{"step_index":2,"usage":{"input_tokens":20,"output_tokens":3}}}),
            json!({"event":"result","result":{"status":"SUCCESS","response":"ok","usage":{"input_tokens":input,"output_tokens":output,"cache_read_tokens":cached,"total_tokens":input+output}}}),
        ]
    };
    usage_turn(d, &mut c, &events(100, 10, 700));
    let second = usage_turn(d, &mut c, &events(150, 16, 700));
    assert_eq!(
        second["turn_usage"],
        json!({"input":50,"output":6,"cached":0,"total":56})
    );
    assert_eq!(second["usage"]["cached"], 700);
    let mut partial = events(180, 20, 900);
    partial[2]["result"]
        .as_object_mut()
        .unwrap()
        .remove("usage");
    assert_eq!(usage_turn(d, &mut c, &partial)["turn_usage"]["total"], 23);
    let next = usage_turn(d, &mut c, &events(200, 24, 900));
    assert_eq!(next["turn_usage"]["total"], 23);
    assert_eq!(next["usage"]["total"], 212);
}

#[test]
fn claude_usage_is_per_turn_even_when_all_counters_grow() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = usage_client(d, "claude");
    for n in [10, 20] {
        let result = usage_turn(
            d,
            &mut c,
            &[
                json!({"type":"system","subtype":"init","session_id":"thread"}),
                json!({"type":"result","session_id":"thread","result":"ok","usage":{"input_tokens":n,"cache_read_input_tokens":n,"output_tokens":n}}),
            ],
        );
        assert_eq!(result["turn_usage"]["total"], 3 * n);
    }
    assert_eq!(c.call("list", json!({}))["usage"]["total"], 90);
}

#[test]
fn usage_survives_followups_removal_and_restore_without_saving_ephemeral_history() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("cost-test");
    c.call(
        "spawn",
        json!({"agents":[
            {"name":"first","backend":"codex","model":"test-gpt","effort":"high","task":"one"},
            {"name":"temp","backend":"codex","model":"test-gpt","effort":"high","task":"private task","persistent":false}
        ]}),
    );
    let mut times = vec![];
    for name in ["first", "temp"] {
        let r = c.call("wait", json!({"name":name}));
        assert_eq!(
            r["usage"],
            json!({"total":1123,"input":1000,"output":123,"cached":200})
        );
        assert_eq!(r["turn_usage"], r["usage"]);
        assert_eq!(r["work_ms"], r["duration_ms"]);
        times.push(r["work_ms"].as_u64().unwrap());
    }
    assert!(snapshot(d).contains("2246 tok."));
    drop(c);
    let mut c = Client::new(d);
    let restored = c.bind("cost-test");
    assert_eq!(restored["usage"]["total"], 2246);
    assert_eq!(restored["agents"][1]["status"], "idle");
    assert!(restored["agents"][1]["turn_usage"].is_null());
    for (i, ms) in times.iter().enumerate() {
        assert_eq!(restored["agents"][i]["work_ms"], *ms);
    }
    c.call("send", json!({"name":"first","message":"two"}));
    let r = c.call("wait", json!({"name":"first"}));
    assert_eq!(r["turn_usage"]["total"], 1123);
    assert_eq!(r["usage"]["total"], 2246);
    assert_eq!(r["work_ms"], times[0] + r["duration_ms"].as_u64().unwrap());
    c.call("remove", json!({"name":"first"}));
    assert!(snapshot(d).contains("3369 tok."));
    drop(c);
    let mut c = Client::new(d);
    let restored = c.bind("cost-test");
    assert_eq!(restored["usage"]["total"], 3369);
    assert_eq!(restored["agents"][0]["usage"]["total"], 1123);
    assert!(snapshot(d).contains("3369 tok."));
    assert!(
        !fs::read_to_string(d.join(".local/state/parley/teams/cost-test.json"))
            .unwrap()
            .contains("private task")
    );
}

#[test]
fn same_directory_and_role_have_distinct_monitors_that_survive_resume() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut first = Client::new(d);
    let mut second = Client::new(d);
    let a = first.bind("session-one")["settings"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = second.bind("session-two")["settings"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(a, b);
    let one = |id: &str| {
        let out = parley_command()
            .current_dir(d)
            .envs(common::env(d))
            .args(["monitor", id, "--once"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(one(&a).contains(&a) && !one(&a).contains(&b));
    for (client, role) in [(&mut first, "Alpha"), (&mut second, "Bravo")] {
        client.call(
            "spawn",
            json!({"agents":[{"name":"review","role":role,"backend":"codex","model":"test-gpt","effort":"high"}]}),
        );
    }
    let all = snapshot(d);
    assert!(all.contains("Alpha") && all.contains("Bravo"));
    assert!(one(&a).contains("Alpha") && !one(&a).contains("Bravo"));
    assert!(one(&b).contains("Bravo") && !one(&b).contains("Alpha"));
    drop(first);
    assert!(!one(&a).contains("Bravo") && !one(&a).contains("Alpha"));
    let mut resumed = Client::new(d);
    assert_eq!(resumed.bind("session-one")["settings"]["id"], a);
    assert!(one(&a).contains("Alpha") && !one(&a).contains("Bravo"));
}

fn logs(d: &Path, args: &[&str]) -> String {
    let output = parley_command()
        .current_dir(d)
        .envs(common::env(d))
        .arg("logs")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn journal_is_scoped_append_only_and_contains_metadata_without_task_contents() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    let id = c.bind("native-coordinator")["settings"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    c.call("spawn",json!({"agents":[
        {"name":"review","role":"Reviewer","backend":"codex","model":"test-a","effort":"high","task":"SECRET_PROMPT"},
        {"name":"design","parent":"review","backend":"agy","effort":"high","model":"orbit-4-wave-high","task":"FAIL_TASK"}
    ]}));
    assert_eq!(c.call("wait", json!({"name":"review"}))["status"], "done");
    assert_eq!(c.call("wait", json!({"name":"design"}))["status"], "failed");
    c.call(
        "update",
        json!({"name":"review","role":"QA","effort":"medium","model":"test-b"}),
    );
    let before = logs(d, &[&id, "--json"]);
    snapshot(d);
    snapshot(d);
    c.call("list", json!({}));
    assert_eq!(before, logs(d, &["--json"]));
    let path = logs(d, &["--path"]);
    assert!(path.trim().ends_with(&format!("/{id}.jsonl")));
    assert_eq!(
        fs::metadata(path.trim()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(Path::new(path.trim()).parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    drop(c);
    let mut c = Client::new(d);
    assert_eq!(c.bind("native-coordinator")["settings"]["id"], id);
    c.call("remove", json!({"name":"review","recursive":true}));
    drop(c);
    let mut other = Client::new(d);
    other.bind("another-coordinator");
    other.call(
        "spawn",
        json!({"agents":[{"name":"unrelated","backend":"codex","model":"test-gpt","effort":"high"}]}),
    );
    drop(other);
    let after = logs(d, &[&id, "--json"]);
    assert!(after.starts_with(&before));
    assert_eq!(after, fs::read_to_string(path.trim()).unwrap());
    for secret in [
        "SECRET_PROMPT",
        "codex ok",
        "rg secret",
        "FAIL_TASK",
        "model unavailable",
        "unrelated",
        "another-coordinator",
    ] {
        assert!(!after.contains(secret), "{secret}");
    }
    let rows = after
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert!(rows.iter().all(|v| v["team_id"] == id
        && v["coordinator_session_id"] == "native-coordinator"
        && v["ts_ms"].is_u64()));
    assert_eq!(
        rows.iter()
            .filter(|v| v["event"] == "agent_created")
            .count(),
        2
    );
    assert_eq!(
        rows.iter()
            .filter(|v| v["event"] == "agent_restored")
            .count(),
        2
    );
    assert_eq!(
        rows.iter()
            .filter(|v| v["event"] == "agent_removed")
            .count(),
        2
    );
    assert_eq!(
        rows.iter().filter(|v| v["event"] == "team_resumed").count(),
        1
    );
    let finished = rows
        .iter()
        .find(|v| v["event"] == "turn_finished" && v["agent"] == "review")
        .unwrap();
    assert_eq!(finished["agent_session_id"], "test");
    assert_eq!(finished["tools"], 1);
    assert!(finished["duration_ms"].is_number());
    assert_eq!(finished["usage"]["total"], 1123);
    let updated = rows.iter().find(|v| v["event"] == "agent_updated").unwrap();
    assert_eq!(
        updated["changes"]["model"],
        json!({"from":"test-a","to":"test-b"})
    );
    assert_eq!(updated["changes"]["role"]["to"], "QA");
    assert!(
        rows.iter()
            .any(|v| v["reported_model"] == "orbit-4-wave-high" && v["event"] == "model_reported")
    );
    let filtered = logs(d, &[&id, "--agent", "review", "--json"]);
    assert!(
        filtered
            .lines()
            .all(|s| serde_json::from_str::<Value>(s).unwrap()["agent"] == "review")
    );
    let human = logs(d, &[&id, "--agent", "review"]);
    assert!(
        human.contains("agent_created")
            && human.contains("test-a")
            && human.contains("tokens=1123")
    );
    let other = tempfile::tempdir().unwrap();
    for (cwd, key) in [(other.path(), id.as_str()), (d, "../invalid")] {
        assert!(
            !parley_command()
                .current_dir(cwd)
                .envs(common::env(d))
                .args(["logs", key])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

#[test]
fn journal_captures_changes_in_one_read_and_never_question_text() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("coordinator");
    fs::write(d.join("pi"),r#"#!/bin/sh
echo '{"type":"session","id":"pi-session"}'
echo '{"type":"model_change","modelId":"first"}'
echo '{"type":"model_change","modelId":"second"}'
echo '{"type":"model_change","modelId":"second"}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"HIDDEN_OUTPUT"}]}}'
"#).unwrap();
    c.call("spawn",json!({"agents":[{"name":"pi-agent","backend":"pi","effort":"high","model":"chosen","task":"HIDDEN_REQUEST"}]}));
    assert_eq!(c.call("wait", json!({"name":"pi-agent"}))["status"], "done");
    fs::write(d.join("pi"),r#"#!/bin/sh
echo '{"type":"session","id":"pi-session"}'
echo '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"{\"parley\":1,\"confirm\":\"HIDDEN_QUESTION?\"}"}]}}'
"#).unwrap();
    c.call(
        "send",
        json!({"name":"pi-agent","message":"HIDDEN_FOLLOWUP"}),
    );
    let asked = c.call("wait", json!({"name":"pi-agent"}));
    assert_eq!(asked["result"], "HIDDEN_QUESTION?");
    drop(c);
    let text = logs(d, &["--json"]);
    assert!(!text.contains("HIDDEN"));
    assert!(text.contains("agent_question") && !text.contains("approval_"));
    let models: Vec<_> = text
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .filter(|v| v["event"] == "model_reported")
        .map(|v| {
            assert_eq!(v["model"], "chosen");
            v["reported_model"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(models, ["first", "second"]);
}

#[test]
fn logging_is_optional_and_failure_does_not_stop_a_team() {
    for disabled in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut cmd = command(d);
        let path = d.join(".local/state/parley/logs");
        if disabled {
            cmd.env("PARLEY_LOG", "0");
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "keep").unwrap();
        }
        let mut child = cmd
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut c = Client {
            child,
            out,
            killed: false,
        };
        c.bind("test");
        c.call(
            "spawn",
            json!({"agents":[{"name":"agent","backend":"codex","model":"test-gpt","effort":"high","task":"test"}]}),
        );
        assert_eq!(c.call("wait", json!({"name":"agent"}))["status"], "done");
        drop(c);
        if disabled {
            assert!(!path.exists());
        } else {
            assert_eq!(fs::read_to_string(path).unwrap(), "keep");
        }
    }
}

#[test]
fn terminating_server_records_interrupted_turn_and_session_end() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("interruption");
    c.call(
        "spawn",
        json!({"agents":[{"name":"busy","backend":"pi","model":"sample/local","effort":"high","task":"block"}]}),
    );
    assert_eq!(unsafe { libc::kill(c.child.id() as i32, libc::SIGTERM) }, 0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while c.child.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "MCP server did not stop"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(c);
    let rows = logs(d, &["--json"])
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.last().unwrap()["event"], "team_closed");
    assert!(
        rows.iter()
            .any(|r| r["event"] == "turn_finished" && r["status"] == "interrupted")
    );
    let mut c = Client::new(d);
    assert_eq!(c.bind("interruption")["agents"][0]["status"], "paused");
}

#[test]
fn setting_a_roster_validates_all_members_before_replacing_idle_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.call(
        "spawn",
        json!({"agents":[
            {"name":"old","backend":"codex","model":"test-gpt","effort":"high","task":"check"},
            {"name":"other","backend":"claude","model":"sonnet","effort":"high","task":"block"}
        ]}),
    );
    assert_eq!(c.call("wait", json!({"name":"old"}))["session_id"], "test");
    let mut request = json!({"replace":["other","old"],"agents":[
        {"name":"old","role":"Researcher","backend":"codex","model":"test","effort":"high"},
        {"name":"new","role":"Reviewer","backend":"claude","model":"test2","effort":"high"}
    ]});
    c.reject("set_team", request.clone());
    c.call("stop", json!({"name":"other"}));
    request["replace"] = json!(["old"]);
    c.reject("set_team", request.clone());
    request["replace"] = json!(["old", "other"]);
    request["agents"][1]["parent"] = json!("missing");
    c.reject("set_team", request.clone());
    let before = c.call("list", json!({"detail":true}));
    assert_eq!(before["agents"][0]["session_id"], "test");
    assert_eq!(before["agents"][1]["name"], "other");
    request["agents"][1]
        .as_object_mut()
        .unwrap()
        .remove("parent");
    let actual = c.call("set_team", request.clone());
    assert_eq!(actual["removed"], json!(["old", "other"]));
    assert_eq!(actual["agents"][0]["session_id"], Value::Null);
    assert_eq!(actual["agents"][1]["name"], "new");
    let mut list = c.call("list", json!({"detail":true}));
    // Only list adds access and turn diagnostics to these idle profiles.
    for row in list["agents"].as_array_mut().unwrap() {
        let fields = row.as_object_mut().unwrap();
        assert!(fields.remove("access").unwrap()["mcp"].is_string());
        assert_eq!(fields.remove("silent_ms"), Some(Value::Null));
        for key in ["turn", "tools", "repeats"] {
            assert_eq!(fields.remove(key), Some(json!(0)), "{key}");
        }
    }
    assert_eq!(actual["agents"], list["agents"]);
    assert_eq!(before["usage"], list["usage"]);
    c.reject("set_team", request);
    assert!(!dir.path().join("claude.in").exists());
}

#[test]
fn independent_rounds_wait_for_the_whole_roster_and_survive_resume() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("panel");
    let panel = json!({"replace":[],"shared_role":"Badacz","agents":[
      {"name":"one","backend":"claude","model":"first","effort":"high"},
      {"name":"two","backend":"codex","model":"second","effort":"high"}
    ]});
    let mut bad = panel.clone();
    bad["agents"][1]["task"] = json!("start");
    c.reject("set_team", bad);
    let prepared = c.call("set_team", panel.clone());
    assert_eq!(prepared["agents"][0]["round"], "ready");
    assert_eq!(prepared["agents"][1]["role"], "Badacz");
    assert!(!d.join("codex.in").exists());
    c.call(
        "spawn",
        json!({"agents":[{"name":"extra","backend":"pi","model":"sample/local","effort":"high"}]}),
    );
    let consult = json!({"phase":"consult","brief":"Select direction"});
    c.reject("round", consult.clone());
    c.call(
        "round",
        json!({"phase":"independent","brief":"Broad topic"}),
    );
    for name in ["one", "two"] {
        assert_eq!(c.call("wait", json!({"name":name}))["status"], "done");
    }
    for cli in ["codex", "claude"] {
        assert!(
            fs::read_to_string(d.join(format!("{cli}.in")))
                .unwrap()
                .ends_with("Broad topic")
        );
    }
    drop(c);
    let mut c = Client::new(d);
    assert_eq!(c.bind("panel")["agents"][0]["round"], "independent");
    c.call("round", json!({"phase":"independent","brief":"deeper"}));
    for name in ["one", "two"] {
        assert_eq!(c.call("wait", json!({"name":name}))["status"], "done");
    }
    assert!(!d.join("pi.in").exists());
    c.call("send", json!({"name":"one","message":"followup"}));
    c.call("wait", json!({"name":"one"}));
    c.call("round", consult);
    for name in ["one", "two"] {
        assert_eq!(c.call("wait", json!({"name":name}))["status"], "done");
    }
    for cli in ["codex", "claude"] {
        let prompt = fs::read_to_string(d.join(format!("{cli}.in"))).unwrap();
        assert!(
            prompt.contains("codex ok") && prompt.contains(r#""answer":"ok""#),
            "{prompt}"
        );
    }
    c.call(
        "round",
        json!({"phase":"independent","brief":"block on details"}),
    );
    c.reject("round", json!({"phase":"consult","brief":"too soon"}));
    c.call("stop", json!({"name":"one"}));
    c.call("wait", json!({"name":"two"}));
    c.call(
        "round",
        json!({"phase":"consult","brief":"compare available reports"}),
    );
    c.call("wait", json!({"name":"two"}));
    let prompt = fs::read_to_string(d.join("codex.in")).unwrap();
    assert!(prompt.contains("codex ok") && !prompt.contains(r#""agent":"one""#));
}

#[test]
fn stop_all_does_not_launch_waiting_workers() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.call("update", json!({"max_parallel":1}));
    c.call(
        "spawn",
        json!({"agents":[
            {"name":"one","backend":"claude","model":"sonnet","effort":"high","task":"block"},
            {"name":"two","backend":"codex","model":"test-gpt","effort":"high","task":"pending"}
        ]}),
    );
    let stopped = c.call("stop", json!({"name":"all"}));
    for agent in stopped["agents"].as_array().unwrap() {
        assert_eq!(agent["status"], "stopped");
        assert_eq!(agent["queued"], 0);
    }
    assert!(!dir.path().join("codex.args").exists());
    c.reject("remove", json!({"name":"all"}));
}

#[test]
fn roster_respects_explicit_choices_even_outside_the_local_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    fs::create_dir_all(d.join(".claude/cache/model-catalog")).unwrap();
    fs::create_dir_all(d.join(".codex")).unwrap();
    fs::write(d.join(".claude/cache/model-catalog/test.json"),json!({"catalog":{"config":{"models":[{"id":"aurora-zephyr-5-6"},{"id":"aurora-flint-5-6"}]}}}).to_string()).unwrap();
    fs::write(d.join(".codex/models_cache.json"),json!({"models":[{"slug":"fixture","supported_reasoning_levels":[{"effort":"medium"},{"effort":"high"}]}]}).to_string()).unwrap();
    let plan = json!({"replace":[],"shared_role":"Badacz","agents":[
        {"name":"one","backend":"claude","model":"aurora-flint-5-6","effort":"high"},
        {"name":"two","backend":"codex","model":"fixture","effort":"high"},
        {"name":"three","backend":"agy","model":"orbit-4-wave-high","effort":"high"}
    ]});
    let mut explicit = plan.clone();
    explicit["agents"][1]["effort"] = json!("ultra");
    explicit["agents"][0]["model"] = json!("new-uncached-model");
    let actual = c.call("set_team", explicit);
    assert_eq!(actual["agents"][1]["effort"], "ultra");
    assert_eq!(actual["agents"][0]["model"], "new-uncached-model");
    let mut plan = plan;
    plan["replace"] = json!(["one", "two", "three"]);
    let team = c.call("set_team", plan);
    for (i, id) in ["aurora-flint-5-6", "fixture", "orbit-4-wave-high"]
        .iter()
        .enumerate()
    {
        assert_eq!(team["agents"][i]["model"], *id);
        assert_eq!(team["agents"][i]["effort"], "high");
    }
    let next=c.call("set_team",json!({"replace":["one","two","three"],"agents":[
        {"name":"expert","role":"Writer","backend":"claude","model":"aurora-zephyr-5-6","effort":"medium"}
    ]}));
    assert_eq!(next["agents"][0]["model"], "aurora-zephyr-5-6");
    assert_eq!(next["agents"][0]["effort"], "medium");
}

#[test]
fn agy_model_is_visible_before_launch_and_reported_model_wins() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    let agent = c.call(
        "spawn",
        json!({"agents":[{"name":"research","backend":"agy","model":"orbit-4-wave-medium","effort":"medium"}]}),
    );
    assert_eq!(agent[0]["model"], "orbit-4-wave-medium");
    assert!(snapshot(d).contains("orbit-4-wave-medium"));
    assert!(!d.join("agy.args").exists());
    c.call("send", json!({"name":"research","message":"check"}));
    let report = c.call("wait", json!({"name":"research"}));
    assert_eq!(report["reported_model"], "orbit-4-wave-high");
    assert_eq!(report["reported_effort"], "high");
    assert!(
        fs::read_to_string(d.join("agy.args"))
            .unwrap()
            .contains("--model\norbit-4-wave-medium")
    );
    assert!(snapshot(d).contains("orbit-4-wave-high"));
    fs::create_dir_all(d.join(".config/parley")).unwrap();
    fs::write(
        d.join(".config/parley/agy-models.json"),
        r#"["other-model"]"#,
    )
    .unwrap();
    c.call(
        "spawn",
        json!({"agents":[{"name":"writer","backend":"codex","model":"test-gpt","effort":"high"}]}),
    );
    let switched = c.call(
        "update",
        json!({"name":"writer","backend":"agy","model":"other-model","effort":"high"}),
    );
    assert_eq!(switched["model"], "other-model");
    assert!(snapshot(d).contains("other-model"));
}

#[test]
fn every_agent_has_the_rights_of_the_manager_and_no_call_changes_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.bind("rights");
    c.call(
        "spawn",
        json!({"agents":[
            {"name":"child","parent":"root","backend":"codex","model":"test-gpt","effort":"high"},
            {"name":"root","backend":"claude","model":"sonnet","effort":"high"},
            {"name":"limited","parent":"root","backend":"agy","model":"orbit-4-wave-high","effort":"high","permissions":"read-only"},
            {"name":"nested","parent":"limited","backend":"pi","model":"sample/local","effort":"high","permissions":"nonsense"}
        ]}),
    );
    let rights = |c: &mut Client, expected: &str| {
        for agent in c.call("list", json!({}))["agents"].as_array().unwrap() {
            assert_eq!(agent["permissions"], expected, "{agent}");
        }
    };
    rights(&mut c, "workspace-write");
    for (args, note) in [
        (json!({"name":"child","permissions":"read-only"}), true),
        (json!({"team_permissions":"read-only"}), true),
        (json!({"team_permissions":"read-only","name":"child"}), true),
        (
            json!({"name":"child","permissions":"read-only","role":"Author"}),
            true,
        ),
        (json!({"name":"child","role":"Reviewer"}), false),
    ] {
        let reply = c.call("update", args);
        assert_eq!(reply["note"].is_string(), note, "{reply}");
        rights(&mut c, "workspace-write");
    }
    assert_eq!(
        c.call("list", json!({"detail":true}))["agents"][0]["role"],
        "Reviewer"
    );
    // Only the mode of the manager counts, also for agents created before.
    let list = c.call_as("read-only", false, "list", json!({}));
    assert_eq!(list["settings"]["mode"], "read-only");
    rights(&mut c, "read-only");
    let list = c.call_as("workspace-write", true, "list", json!({}));
    assert_eq!(list["settings"]["mode"], "auto");
    rights(&mut c, "workspace-write");
}

#[test]
fn flags_of_older_launchers_do_not_limit_the_team() {
    for flag in ["--read-only", "--team-write"] {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Client::serve(dir.path(), &[flag]);
        let jobs = c.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":"codex","model":"test-gpt","effort":"high"}]}),
        );
        assert_eq!(jobs[0]["permissions"], "workspace-write", "{flag}");
    }
}

#[test]
fn an_adapter_without_write_args_stays_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    drop(fixture(d));
    let config = d.join(".config/parley/adapters.json");
    fs::write(
        &config,
        json!({"fixture":{"command":d.join("fixture"),"args":["read"]}}).to_string(),
    )
    .unwrap();
    let mut c = Client::new(d);
    let jobs = c.call(
        "spawn",
        json!({"agents":[{"name":"reader","backend":"fixture","model":"first","effort":"slow","task":"look"}]}),
    );
    assert_eq!(jobs[0]["permissions"], "read-only");
    assert_eq!(c.call("wait", json!({"name":"reader"}))["status"], "done");
    assert_eq!(
        fs::read_to_string(d.join("reader.flags")).unwrap(),
        "read\n"
    );
}

#[test]
fn sessions_saved_with_consent_forms_resume_without_them() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("legacy-ask");
    let a = profile("editor");
    assert_eq!(
        c.call("spawn", json!({"agents":[a]}))[0]["permissions"],
        "workspace-write"
    );
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy-ask.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let job = &mut state["jobs"][0];
    job["profile"]["permissions"] = json!("ask");
    job["info"]["permissions"] = json!("ask");
    job["info"]["status"] = json!("needs_confirmation");
    job["info"]["approval"] = json!({"id":1,"question":"old form"});
    job["current"] = json!({"text":"write sample","from":"coordinator","patch":null});
    fs::write(&path, state.to_string()).unwrap();
    let mut c = fixture(d);
    let restored = c.bind("legacy-ask");
    assert_eq!(restored["settings"]["mode"], "ask");
    let job = &restored["agents"][0];
    assert_eq!(job["status"], "paused");
    assert_eq!(job["permissions"], "workspace-write");
    assert!(job["approval"].is_null());
    c.call("send", json!({"name":"editor","resume_pending":true}));
    assert_eq!(c.call("wait", json!({"name":"editor"}))["status"], "done");
    assert!(
        fs::read_to_string(d.join("editor.flags"))
            .unwrap()
            .starts_with("edit\n")
    );
}

#[test]
fn no_default_team_depth_concurrency_or_message_size_limits() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    let mut agents = vec![];
    for i in 0..72 {
        let mut p =
            json!({"name":format!("a{i}"),"backend":"pi","model":"sample/local","effort":"high"});
        if i > 0 {
            p["parent"] = json!(format!("a{}", i - 1));
        }
        if i < 6 {
            p["task"] = json!("block");
        }
        agents.push(p);
    }
    let list = c.call("spawn", json!({"agents":agents}));
    assert_eq!(list.as_array().unwrap().len(), 72);
    assert_eq!(list[5]["status"], "running");
    c.reject("update", json!({"name":"a0","parent":"a71"}));
    c.call("update", json!({"max_depth":100,"max_parallel":100}));
    let settings = c.call("update", json!({"max_depth":null,"max_parallel":null}));
    assert!(settings["max_depth"].is_null() && settings["max_parallel"].is_null());
    for i in 1..=35 {
        let j = c.call("send", json!({"name":"a0","message":"queued"}));
        assert_eq!(j["queued"], i);
    }
    c.call("stop", json!({"name":"all"}));
    let msg = "ą".repeat(40000);
    c.call("send", json!({"name":"a0","message":msg}));
    assert_eq!(c.call("wait", json!({"name":"a0"}))["status"], "done");
    assert!(
        fs::read_to_string(dir.path().join("pi.in"))
            .unwrap()
            .ends_with(&msg)
    );
}

#[test]
fn agy_variant_effort_is_visible_and_can_be_changed() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    let tasks = c.call(
        "spawn",
        json!({"agents":[{"name":"rev-agy","backend":"agy","effort":"high","model":"orbit-4-zenith-high"}]}),
    );
    assert_eq!(tasks[0]["effort"], "high");
    assert!(
        snapshot(dir.path()).lines().any(
            |r| r.contains("orbit-4-zenith-high") && r.split_whitespace().any(|s| s == "high")
        )
    );
    let low = c.call(
        "update",
        json!({"name":"rev-agy","model":"orbit-4-zenith-low"}),
    );
    assert_eq!(low["effort"], "low");
    c.reject(
        "update",
        json!({"name":"rev-agy","backend":"codex","model":"orbit-4-zenith-high"}),
    );
    c.reject("update", json!({"name":"rev-agy","effort":"medium"}));
    fs::create_dir_all(dir.path().join(".config/parley")).unwrap();
    fs::write(
        dir.path().join(".config/parley/agy-models.json"),
        r#"["orbit-4-zenith-medium"]"#,
    )
    .unwrap();
    let updated = c.call("update", json!({"name":"rev-agy","effort":"medium"}));
    assert_eq!(updated["model"], "orbit-4-zenith-medium");
    assert_eq!(updated["effort"], "medium");
}

#[test]
fn more_than_24_automatic_messages_and_large_answers_are_delivered_in_full() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let send = (0..35)
        .map(|i| json!({"to":"receiver","message":format!("note-{i}")}))
        .collect::<Vec<_>>();
    let payload = json!({"parley":1,"send":send,"answer":"sent"});
    fs::write(
        d.join("fixture"),
        format!(
            r#"#!/bin/sh
msg=$(cat)
case "$msg" in
  *"You are sender."*) echo '{payload}' ;;
  *) echo "$msg" >> received ; head -c 70000 /dev/zero | tr '\000' x ; echo END ;;
esac
"#
        ),
    )
    .unwrap();
    let mut sender = profile("sender");
    sender["peers"] = json!(["receiver"]);
    sender["task"] = json!("start");
    let mut receiver = profile("receiver");
    receiver["persistent"] = json!(false);
    c.call("spawn", json!({"agents":[sender,receiver]}));
    assert_eq!(c.call("wait", json!({"name":"sender"}))["result"], "sent");
    for _ in 0..35 {
        let r = c.call("wait", json!({"name":"receiver"}));
        assert_eq!(r["result"].as_str().unwrap().len(), 70003);
    }
    assert!(
        fs::read_to_string(d.join("received"))
            .unwrap()
            .contains("note-34")
    );
}

#[test]
fn legacy_defaults_are_removed_but_explicit_new_limits_survive_resume() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("legacy");
    c.call(
        "spawn",
        json!({"agents":[{"name":"old","backend":"codex","model":"test-gpt","effort":"high"}]}),
    );
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    state.as_object_mut().unwrap().remove("custom_limits");
    state["parallel"] = json!(4);
    state["depth"] = json!(3);
    fs::write(&path, state.to_string()).unwrap();
    let mut c = Client::new(d);
    let settings = c.bind("legacy")["settings"].clone();
    assert!(settings["max_parallel"].is_null() && settings["max_depth"].is_null());
    c.call("update", json!({"max_parallel":4,"max_depth":3}));
    drop(c);
    let mut c = Client::new(d);
    let restored = c.bind("legacy");
    assert_eq!(restored["settings"]["max_parallel"], 4);
    assert_eq!(restored["settings"]["max_depth"], 3);
}

#[test]
fn local_agents_require_a_running_model_server() {
    use std::io::Read;
    use std::net::TcpListener;
    let d = tempfile::tempdir().unwrap();
    let mut c = Client::new(d.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    fs::write(
        d.path().join("models.json"),
        json!({"providers":{"lmstudio":{"baseUrl":format!("http://{addr}/v1"),"models":[{"id":"sample/local"}]}}}).to_string(),
    )
    .unwrap();
    let pi = json!({"agents":[{"name":"local","role":"r","backend":"pi","model":"sample/local","effort":"high"}]});
    let roster = json!({"replace":[],"agents":pi["agents"]});
    assert_eq!(c.call("models", json!({}))["pi"]["available"], false);
    for (tool, args) in [("spawn", &pi), ("set_team", &roster)] {
        c.send(1, "tools/call", json!({"name":tool,"arguments":args}));
        let reply = c.read();
        assert!(reply.to_string().contains("LM Studio is off"), "{reply}");
    }
    c.call(
        "spawn",
        json!({"agents":[{"name":"cloud","backend":"codex","model":"test-gpt","effort":"high"}]}),
    );
    c.send(
        1,
        "tools/call",
        json!({"name":"update","arguments":{"name":"cloud","backend":"pi","model":"sample/local","effort":"high"}}),
    );
    let reply = c.read();
    assert!(reply.to_string().contains("LM Studio is off"), "{reply}");

    // The first reply has only a speech model, the next one also the local LLM.
    let listener = TcpListener::bind(addr).unwrap();
    let server = std::thread::spawn(move || {
        for body in [
            r#"{"data":[{"id":"speech-only"}]}"#,
            r#"{"data":[{"id":"speech-only"},{"id":"sample/local"}]}"#,
        ] {
            let (mut s, _) = listener.accept().unwrap();
            let mut request = vec![];
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                s.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            assert!(request.starts_with(b"GET /v1/models "));
            write!(s, "HTTP/1.0 200 OK\r\n\r\n{body}").unwrap();
        }
    });
    c.send(1, "tools/call", json!({"name":"spawn","arguments":pi}));
    let reply = c.read();
    assert!(reply.to_string().contains("LM Studio is off"), "{reply}");
    c.call("spawn", pi);
    server.join().unwrap();
}

#[test]
fn a_slow_model_server_leaves_availability_unknown() {
    use std::io::Read;
    use std::time::{Duration, Instant};
    let d = tempfile::tempdir().unwrap();
    let mut c = Client::new(d.path());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    fs::write(
        d.path().join("models.json"),
        json!({"providers":{"lmstudio":{"baseUrl":url}}}).to_string(),
    )
    .unwrap();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.read_exact(&mut [0; 16]).unwrap();
        // Each byte arrives well before a per-read timeout.
        while s.write_all(b"H").is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let start = Instant::now();
    let models = c.call("models", json!({}));
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(models["pi"].get("available").is_none());
    server.join().unwrap();
}

fn until(mut done: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 8);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn asked(state: &Value, queued: u64) {
    assert_eq!(state["status"], "done", "{state}");
    assert_eq!(state["question"], true);
    assert_eq!(state["queued"], queued);
}

#[test]
fn a_question_holds_queued_work_until_the_coordinator_answers() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("asking");
    let mut a = profile("editor");
    a["task"] = json!("slow-question");
    let mut peer = profile("sender");
    peer["peers"] = json!(["editor"]);
    c.call("spawn", json!({"agents":[a,peer]}));
    c.call("send", json!({"name":"editor","message":"earlier-work"}));
    fs::write(d.join("release"), "").unwrap();
    let state = c.call("wait", json!({"name":"editor"}));
    asked(&state, 1);
    assert_eq!(state["result"], "Use option A?");
    assert!(snapshot(d).contains("ma pytanie"));

    // A message from another agent neither answers nor starts anything.
    fs::write(
        d.join("sender.reply"),
        json!({"parley":1,"answer":"sent","send":[{"to":"editor","message":"peer-note"}]})
            .to_string(),
    )
    .unwrap();
    let script = fs::read_to_string(d.join("fixture")).unwrap();
    fs::write(
        d.join("fixture"),
        script.replacen(
            "case \"$input\" in\n",
            "case \"$input\" in\n  *peer-go*) cat sender.reply;;\n",
            1,
        ),
    )
    .unwrap();
    c.call("send", json!({"name":"sender","message":"peer-go"}));
    assert_eq!(c.call("wait", json!({"name":"sender"}))["result"], "sent");
    asked(&c.call("wait", json!({"name":"editor"})), 2);

    // Settings and other operations keep the question open.
    c.call("update", json!({"name":"editor","effort":"fast"}));
    c.reject(
        "update",
        json!({"name":"editor","backend":"codex","model":"test-gpt","effort":"high"}),
    );
    c.reject(
        "set_team",
        json!({"replace":["editor","sender"],"agents":[{"name":"n","role":"r","backend":"codex","model":"test-gpt","effort":"high"}]}),
    );
    drop(c);
    let mut c = Client::new(d);
    asked(&c.bind("asking")["agents"][0], 2);
    asked(&c.call("wait", json!({"name":"editor"})), 2);

    fs::remove_file(d.join("editor.last")).unwrap();
    let state = c.call("send", json!({"name":"editor","message":"hold"}));
    assert_eq!(state["status"], "running");
    assert_eq!(state["queued"], 2);
    assert!(state["question"].is_null());
    c.call("stop", json!({"name":"editor"}));
}

#[test]
fn an_answer_runs_before_earlier_work_and_stop_discards_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let mut a = profile("editor");
    a["task"] = json!("slow-question");
    c.call("spawn", json!({"agents":[a]}));
    c.call("send", json!({"name":"editor","message":"earlier-work"}));
    fs::write(d.join("release"), "").unwrap();
    asked(&c.call("wait", json!({"name":"editor"})), 1);
    c.call("send", json!({"name":"editor","message":"the-answer"}));
    for _ in 0..2 {
        let state = c.call("wait", json!({"name":"editor"}));
        assert_eq!(state["result"], "response-editor");
    }
    // The last turn is the earlier work, with the answer already in its history.
    let input = fs::read_to_string(d.join("editor.last")).unwrap();
    let (history, task) = input.split_once("Current task from").unwrap();
    assert!(history.contains("the-answer") && task.contains("earlier-work"));

    for queue in [false, true] {
        c.call("send", json!({"name":"editor","message":"question"}));
        if queue {
            c.call("send", json!({"name":"editor","message":"never-runs"}));
        }
        asked(&c.call("wait", json!({"name":"editor"})), queue.into());
        let state = c.call("stop", json!({"name":"editor"}));
        assert_eq!(state["status"], "stopped");
        assert!(state["question"].is_null() && state["queued"] == 0);
    }
    c.call("send", json!({"name":"editor","message":"next"}));
    let state = c.call("wait", json!({"name":"editor"}));
    assert_eq!(state["result"], "response-editor");
    let input = fs::read_to_string(d.join("editor.last")).unwrap();
    assert!(!input.contains("never-runs"));
}

#[test]
fn an_open_question_blocks_rounds_only_until_it_is_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = fixture(dir.path());
    c.call(
        "set_team",
        json!({"replace":[],"agents":[profile("a")],"shared_role":"Researcher"}),
    );
    c.call("round", json!({"phase":"independent","brief":"question"}));
    asked(&c.call("wait", json!({"name":"a"})), 0);
    c.reject("round", json!({"phase":"consult","brief":"compare"}));
    c.call("assign_task", json!({"name":"a","task":"the-answer"}));
    assert_eq!(c.call("wait", json!({"name":"a"}))["result"], "response-a");
    c.call("round", json!({"phase":"consult","brief":"compare"}));
    assert_eq!(c.call("wait", json!({"name":"a"}))["status"], "done");
}

#[test]
fn a_parent_passes_on_a_childs_question() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let mut a = profile("parent");
    a["delegate"] = json!(true);
    a["task"] = json!("ask-child");
    c.call("spawn", json!({"agents":[a]}));
    let state = c.call("wait", json!({"name":"parent"}));
    asked(&state, 0);
    assert_eq!(state["result"], "Child asks: Use option A?");
    let input = fs::read_to_string(d.join("parent.last")).unwrap();
    assert!(input.contains("do not answer it yourself"));
    assert!(input.contains(r#""question":true"#), "{input}");
    let kid = &c.call("list", json!({}))["agents"][1];
    assert_eq!(kid["name"], "kid");
    assert_eq!(kid["question"], false, "only one agent asks the user");
}

#[test]
fn a_parent_confirmation_reports_the_child_question_blocking_queued_work_once() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    fs::write(d.join("hold-question"), "").unwrap();
    let mut parent = profile("parent");
    parent["delegate"] = json!(true);
    parent["task"] = json!("ask-child");
    c.call("spawn", json!({"agents":[parent]}));
    until(|| d.join("kid.last").exists());
    let queued = c.call("send", json!({"name":"kid","message":"later"}));
    assert_eq!(queued["status"], "running");
    assert_eq!(queued["queued"], 1);
    fs::remove_file(d.join("hold-question")).unwrap();

    let page = c.event_page(json!({}));
    let events = page["events"].as_array().unwrap();
    assert_eq!(events.len(), 2, "{page}");
    for name in ["parent", "kid"] {
        assert!(
            events
                .iter()
                .any(|e| e["agent"] == name && e["kind"] == "question"),
            "{page}"
        );
    }
    asked(&c.call("wait", json!({"name":"parent"})), 0);
    let pending = c.event_page(json!({}));
    assert_eq!(pending["events"].as_array().unwrap().len(), 1);
    assert_eq!(pending["events"][0]["agent"], "kid");
    let kid = c.call("wait", json!({"name":"kid"}));
    asked(&kid, 1);
    assert_eq!(kid["result"], "Use option A?");
    assert_eq!(c.call("wait", json!({}))["status"], "idle");
}

#[test]
fn a_parent_closes_only_the_questions_it_received() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let mut parent = profile("parent");
    parent["delegate"] = json!(true);
    let mut other = profile("other");
    other["parent"] = json!("parent");
    other["task"] = json!("question");
    c.call("spawn", json!({"agents":[parent,other]}));
    asked(&c.call("wait", json!({"name":"other"})), 0);
    c.call("send", json!({"name":"parent","message":"two-children"}));
    until(|| c.call("list", json!({}))["agents"][2]["name"] == "kid");
    // The parent still waits for "slow" when the first question is answered
    // and the same child asks a new one.
    asked(&c.call("wait", json!({"name":"kid"})), 0);
    c.call("send", json!({"name":"kid","message":"question"}));
    asked(&c.call("wait", json!({"name":"kid"})), 0);
    fs::write(d.join("release"), "").unwrap();
    asked(&c.call("wait", json!({"name":"parent"})), 0);
    for name in ["other", "kid"] {
        asked(&c.call("wait", json!({"name":name})), 0);
    }
}

#[test]
fn a_message_sent_before_reading_a_question_is_not_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("unread");
    let mut a = profile("editor");
    a["task"] = json!("question");
    c.call("spawn", json!({"agents":[a]}));
    // The list shows that there is a question, but not its text.
    until(|| {
        let list = c.call("list", json!({}));
        assert!(!list.to_string().contains("Use option A?"));
        list["agents"][0]["question"] == true
    });
    c.reject("assign_task", json!({"name":"editor","task":"refused"}));
    let state = c.call("send", json!({"name":"editor","message":"early-one"}));
    asked(&state, 1);
    assert!(state["note"].as_str().unwrap().contains("Call wait"));
    drop(c);
    let mut c = Client::new(d);
    c.bind("unread");
    let state = c.call("send", json!({"name":"editor","message":"early-two"}));
    asked(&state, 2);
    let state = c.call("wait", json!({"name":"editor"}));
    asked(&state, 2);
    assert_eq!(state["result"], "Use option A?");
    drop(c);
    // The resumed conversation already contains the question.
    let mut c = Client::new(d);
    c.bind("unread");
    let state = c.call("send", json!({"name":"editor","message":"the-answer"}));
    assert_eq!(state["status"], "running");
    assert!(state["question"].is_null() && state["note"].is_null());
    // The restored question can interrupt this wait while queued turns run.
    for _ in 0..3 {
        assert_eq!(
            c.wait_with_alarm("wait", "editor", "editor", "question")["status"],
            "done"
        );
    }
    let input = fs::read_to_string(d.join("editor.last")).unwrap();
    let place = |text: &str| input.find(text).unwrap();
    assert!(place("the-answer") < place("early-one"));
    assert!(place("early-one") < place("early-two"));
}

#[test]
fn settings_can_change_during_a_turn_with_queued_messages() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let mut sender = profile("sender");
    sender["peers"] = json!(["receiver", "locked"]);
    let mut agents = vec![sender];
    for name in ["receiver", "locked"] {
        let mut a = profile(name);
        a["task"] = json!("slow-work");
        agents.push(a);
    }
    c.call("spawn", json!({"agents":agents}));
    c.call("send", json!({"name":"sender","message":"many-notes"}));
    assert_eq!(c.call("wait", json!({"name":"sender"}))["result"], "sent");
    c.call("update", json!({"name":"receiver","model":"second"}));
    c.call("update", json!({"name":"locked","model":"second"}));
    fs::write(d.join("finish"), "").unwrap();
    until(|| {
        let state = &c.call("list", json!({}))["agents"][1];
        state["status"] == "running" && state["queued"] == 1
    });
    c.call("update", json!({"name":"receiver","effort":"fast"}));
    fs::write(d.join("peer-release"), "").unwrap();
    for _ in 0..3 {
        assert_eq!(c.call("wait", json!({"name":"receiver"}))["status"], "done");
    }
    assert_eq!(
        fs::read_to_string(d.join("receiver.flags")).unwrap(),
        "edit\nsecond\nfast\n"
    );
}

#[test]
fn limits_saved_by_older_versions_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("old");
    let mut kid = profile("kid");
    kid["parent"] = json!("parent");
    c.call(
        "spawn",
        json!({"agents":[profile("current"),profile("queued"),profile("asked"),profile("parent"),kid]}),
    );
    drop(c);
    let path = d.join(".local/state/parley/teams/old.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // A team narrowed by the manager in 1.2 and earlier.
    state["read_only"] = json!(true);
    for (i, access) in [
        "read-only",
        "inherit",
        "ask",
        "read-only",
        "workspace-write",
    ]
    .into_iter()
    .enumerate()
    {
        state["jobs"][i]["profile"]["permissions"] = json!(access);
        state["jobs"][i]["info"]["permissions"] = json!("read-only");
    }
    let turn = |from: &str| json!({"text":"work","from":from,"patch":null,"read_only":true,"process_read_only":true});
    let jobs = &mut state["jobs"];
    jobs[0]["current"] = turn("reader");
    jobs[1]["inbox"] = json!([turn("reader")]);
    jobs[2]["current"] = turn("coordinator");
    jobs[3]["current"] = turn("reader");
    jobs[3]["waiting"] = json!(["kid"]);
    jobs[3]["info"]["status"] = json!("waiting");
    jobs[4]["current"] = turn("parent");
    fs::write(&path, state.to_string()).unwrap();
    let mut c = Client::new(d);
    let restored = c.bind("old");
    for agent in restored["agents"].as_array().unwrap() {
        assert_eq!(agent["permissions"], "workspace-write", "{agent}");
    }
    for name in ["current", "queued", "asked", "kid"] {
        c.call("send", json!({"name":name,"resume_pending":true}));
    }
    for name in ["current", "queued", "asked", "kid", "parent"] {
        assert_eq!(c.call("wait", json!({"name":name}))["status"], "done");
        let flags = fs::read_to_string(d.join(format!("{name}.flags"))).unwrap();
        assert!(flags.starts_with("edit\n"), "{name}: {flags}");
    }
    drop(c);
    let saved = fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("read_only"), "{saved}");
}

#[test]
fn clear_memory_keeps_the_live_answer_and_forgets_the_session() {
    for backend in ["codex", "claude"] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut c = Client::new(d);
        install_cli(
            d.join(backend),
            r#"#!/bin/sh
test "$PARLEY_WORKER" = 1 || exit 1
echo "$*" > args
case "$0" in
 *claude) echo '{"type":"system","subtype":"init","session_id":"old"}' ;;
 *) echo '{"type":"thread.started","thread_id":"old"}' ;;
esac
while ! test -f release; do sleep 0.02; done
case "$0" in
 *claude) echo '{"type":"result","session_id":"old","result":"kept"}' ;;
 *) echo '{"type":"item.completed","item":{"type":"agent_message","text":"kept"}}'
    echo '{"type":"turn.completed"}' ;;
esac
"#,
        )
        .unwrap();
        c.call(
            "spawn",
            json!({"agents":[{"name":"a","backend":backend,"model":"test","effort":"high","task":"first"}]}),
        );
        until(|| c.call("list", json!({"detail":true}))["agents"][0]["session_id"] == "old");
        c.call("update", json!({"name":"a","clear_memory":true}));
        fs::write(d.join("release"), "").unwrap();
        let r = c.call("wait", json!({"name":"a"}));
        assert_eq!(r["result"], "kept", "{r}");
        assert!(r["session_id"].is_null());
        c.call("send", json!({"name":"a","message":"second"}));
        c.call("wait", json!({"name":"a"}));
        assert!(!fs::read_to_string(d.join("args")).unwrap().contains("old"));
    }
}

#[test]
fn clear_memory_applies_at_the_next_adapter_process() {
    for mode in ["finish", "resume", "restart"] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut c = fixture(d);
        c.bind("clear");
        let mut a = profile("a");
        a["task"] = json!("slow-work");
        c.call("spawn", json!({"agents":[a]}));
        c.call("update", json!({"name":"a","clear_memory":true}));
        if mode == "resume" {
            drop(c);
            c = fixture(d);
            c.bind("clear");
            c.ack_restored();
            c.call("send", json!({"name":"a","resume_pending":true}));
        } else if mode == "restart" {
            c.call("update", json!({"name":"a","restart":true}));
        }
        fs::write(d.join("finish"), "").unwrap();
        assert_eq!(c.call("wait", json!({"name":"a"}))["result"], "worked");
        c.call("send", json!({"name":"a","message":"next"}));
        c.call("wait", json!({"name":"a"}));
        let input = fs::read_to_string(d.join("a.last")).unwrap();
        assert_eq!(
            input.contains("slow-work"),
            mode != "finish",
            "{mode}: {input}"
        );
    }
}

fn waiting_team(d: &Path) -> Client {
    let mut c = fixture(d);
    c.bind("waiting");
    let mut parent = profile("parent");
    parent["delegate"] = json!(true);
    parent["task"] = json!("two-children");
    c.call("spawn", json!({"agents":[parent]}));
    until(|| {
        d.join("slow.flags").exists() && c.call("list", json!({}))["agents"][1]["status"] == "done"
    });
    c
}

#[test]
fn clear_memory_survives_a_late_session_id_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("late");
    install_cli(
        d.join("codex"),
        r#"#!/bin/sh
while ! test -f release; do sleep 0.02; done
echo '{"type":"thread.started","thread_id":"old"}'
exec sleep 15
"#,
    )
    .unwrap();
    c.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"codex","model":"test-gpt","effort":"high","task":"first"}]}),
    );
    c.call("update", json!({"name":"a","clear_memory":true}));
    fs::write(d.join("release"), "").unwrap();
    until(|| c.call("list", json!({"detail":true}))["agents"][0]["session_id"] == "old");
    drop(c);
    let mut c = Client::new(d);
    assert_eq!(c.bind("late")["agents"][0]["status"], "paused");
    c.ack_restored();
    c.call("send", json!({"name":"a","resume_pending":true}));
    assert_eq!(c.call("wait", json!({"name":"a"}))["status"], "done");
    assert!(
        !fs::read_to_string(d.join("codex.args"))
            .unwrap()
            .contains("resume")
    );
}

#[test]
fn queued_child_cannot_lose_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("queued");
    c.call("update", json!({"max_parallel":1}));
    fs::write(d.join("fixture"),r#"#!/bin/sh
case "$(cat)" in
 *"from coordinator:"*) echo '{"parley":1,"spawn":[{"name":"first","role":"r","task":"hold"},{"name":"second","role":"r","task":"queued"}]}' ;;
 *) exec sleep 15 ;;
esac
"#).unwrap();
    let mut parent = profile("parent");
    parent["delegate"] = json!(true);
    parent["task"] = json!("start");
    c.call("spawn", json!({"agents":[parent]}));
    until(|| c.call("list", json!({}))["agents"][2]["status"] == "queued");
    c.reject("update", json!({"name":"second","persistent":false}));
    drop(c);
    let mut c = fixture(d);
    assert_eq!(c.bind("queued")["agents"][2]["status"], "paused");
}

#[test]
fn persistence_cannot_be_disabled_during_a_delegation() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = waiting_team(d);
    for name in ["slow", "parent"] {
        c.reject("update", json!({"name":name,"persistent":false}));
    }
    c.reject(
        "update",
        json!({"name":"slow","persistent":false,"restart":true}),
    );
    drop(c);
    let mut c = fixture(d);
    assert_eq!(c.bind("waiting")["agents"][2]["status"], "paused");
    c.reject("update", json!({"name":"slow","persistent":false}));
    c.call("stop", json!({"name":"all"}));
    c.call("update", json!({"name":"slow","persistent":false}));
}

#[test]
fn legacy_pending_persistence_keeps_the_saved_child_attached_until_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    drop(waiting_team(d));
    let path = d.join(".local/state/parley/teams/waiting.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let child = &mut data["jobs"][2];
    assert_eq!(child["current"]["text"], "child-slow");
    child["next"] = child["profile"].clone();
    child["next"]["persistent"] = json!(false);
    child["next"]["permissions"] = json!("read-only");
    child["info"]["next"] = child["next"].clone();
    fs::write(&path, data.to_string()).unwrap();
    fs::remove_file(d.join("slow.flags")).unwrap();
    fs::write(d.join("release"), "").unwrap();

    for _ in 0..2 {
        let mut c = fixture(d);
        let state = c.bind("waiting");
        assert_eq!(state["agents"][0]["status"], "waiting");
        assert_eq!(state["agents"][2]["status"], "paused");
        assert_eq!(state["agents"][2]["permissions"], "workspace-write");
        let changed = c.call("update", json!({"name":"slow","role":"resumed helper"}));
        assert_eq!(changed["persistent"], true);
        assert_eq!(changed["next"]["persistent"], false);
        assert!(!d.join("slow.flags").exists());
    }

    let mut c = fixture(d);
    c.bind("waiting");
    c.ack_restored();
    c.call("send", json!({"name":"slow","resume_pending":true}));
    assert_eq!(c.call("wait", json!({"name":"parent"}))["status"], "done");
    let summary = fs::read_to_string(d.join("parent.last")).unwrap();
    assert!(
        summary.contains("ready") && !summary.contains("child task was not saved"),
        "{summary}"
    );
    assert_eq!(
        c.call("list", json!({"detail":true}))["agents"][2]["persistent"],
        false
    );
    drop(c);
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(!saved["jobs"][2].to_string().contains("child-slow"));
}

#[test]
fn restored_parent_stops_waiting_for_a_lost_child() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("partial");
    fs::write(d.join("hold-question"), "").unwrap();
    let mut parent = profile("parent");
    parent["delegate"] = json!(true);
    parent["task"] = json!("two-children");
    c.call("spawn", json!({"agents":[parent]}));
    until(|| d.join("slow.flags").exists() && d.join("kid.flags").exists());
    drop(c);

    let path = d.join(".local/state/parley/teams/partial.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(data["jobs"][0]["waiting"], json!(["kid", "slow"]));
    let child = &mut data["jobs"][1];
    child["profile"]["persistent"] = json!(false);
    child["current"] = Value::Null;
    child["info"]["status"] = json!("idle");
    fs::write(&path, data.to_string()).unwrap();

    let mut c = fixture(d);
    let state = c.bind("partial");
    assert_eq!(state["agents"][0]["status"], "waiting");
    assert_eq!(state["agents"][0]["activity"], "wynik od kid");
    assert_eq!(state["agents"][2]["status"], "paused");
}

#[test]
fn legacy_lost_dependency_pauses_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    drop(waiting_team(d));
    let path = d.join(".local/state/parley/teams/waiting.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let child = &mut data["jobs"][2];
    child["profile"]["persistent"] = json!(false);
    child["current"] = Value::Null;
    child["info"]["status"] = json!("idle");
    fs::write(&path, data.to_string()).unwrap();
    for pass in 0..2 {
        let mut c = fixture(d);
        let state = c.bind("waiting");
        assert_eq!(state["agents"][0]["status"], "paused");
        assert_eq!(state["agents"][2]["status"], "idle");
        if pass == 0 {
            let page = c.event_page(json!({}));
            assert_eq!(page["events"].as_array().unwrap().len(), 1, "{page}");
            let event = &page["events"][0];
            assert_eq!(event["agent"], "parent");
            assert_eq!(event["code"], "session_interrupted");
            c.call("wait", json!({"ack":[event["id"]]}));
        } else {
            assert_eq!(c.call("wait", json!({}))["status"], "idle");
        }
        c.call("update", json!({"max_parallel":1}));
        assert_eq!(c.call("list", json!({}))["agents"][0]["status"], "paused");
    }
}

#[test]
fn next_profile_applies_to_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = waiting_team(d);
    c.call(
        "update",
        json!({"name":"parent","model":"second","effort":"fast"}),
    );
    fs::write(d.join("release"), "").unwrap();
    c.call("wait", json!({"name":"parent"}));
    assert_eq!(
        fs::read_to_string(d.join("parent.flags")).unwrap(),
        "edit\nsecond\nfast\n"
    );
}

#[test]
fn pending_profile_and_clear_apply_before_explicit_resume() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("changes");
    let mut a = profile("a");
    a["task"] = json!("old-context");
    c.call("spawn", json!({"agents":[a]}));
    c.call("wait", json!({"name":"a"}));
    c.call("send", json!({"name":"a","message":"slow-work"}));
    c.call(
        "update",
        json!({"name":"a","clear_memory":true,"model":"second","effort":"fast"}),
    );
    drop(c);
    let mut c = fixture(d);
    c.bind("changes");
    c.ack_restored();
    fs::write(d.join("finish"), "").unwrap();
    c.call("send", json!({"name":"a","resume_pending":true}));
    c.call("wait", json!({"name":"a"}));
    assert_eq!(
        fs::read_to_string(d.join("a.flags")).unwrap(),
        "edit\nsecond\nfast\n"
    );
    assert!(
        !fs::read_to_string(d.join("a.last"))
            .unwrap()
            .contains("old-context")
    );
}

#[test]
fn codex_requires_successful_completion_and_keeps_partial_text() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    install_cli(
        d.join("codex"),
        r#"#!/bin/sh
test "$PARLEY_WORKER" = 1 || exit 1
input=$(cat)
echo '{"type":"thread.started","thread_id":"test"}'
case "$input" in *retry*) echo '{"type":"error","message":"retry"}' ;; esac
echo '{"type":"item.completed","item":{"type":"agent_message","text":"public text"}}'
case "$input" in
  *retry*) echo '{"type":"turn.completed"}' ;;
  *truncated*) echo '{"type":"turn.completed","stop_reason":"max_tokens"}' ;;
esac
"#,
    )
    .unwrap();
    for name in ["retry", "missing", "truncated"] {
        c.call(
            "spawn",
            json!({"agents":[{"name":name,"backend":"codex","model":"test-gpt","effort":"high","task":name}]}),
        );
        let r = c.call("wait", json!({"name":name}));
        if name == "retry" {
            assert_eq!(r["status"], "done");
        } else {
            assert_eq!(r["status"], "failed", "{r}");
            assert_eq!(r["limit"] == true, name == "truncated");
            let result = r["result"].as_str().unwrap();
            assert!(
                result.contains("public text")
                    && result.contains(if name == "missing" {
                        "turn.completed"
                    } else {
                        "limit"
                    }),
                "{r}"
            );
        }
    }
}

#[test]
fn codex_shutdown_shares_one_grace_period_for_stop_all_and_eof() {
    for eof in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut c = Client::new(d);
        install_cli(
            d.join("codex"),
            r#"#!/bin/sh
test "$PARLEY_WORKER" = 1 || exit 1
trap 'touch "int.$$"' INT
touch "ready.$$"
while :; do sleep 0.02; done
"#,
        )
        .unwrap();
        let agents: Vec<_> = (0..4).map(|i| json!({
            "name":format!("worker{i}"),"backend":"codex","model":"test","effort":"high","task":"check"
        })).collect();
        let jobs = c.call("spawn", json!({"agents":agents}));
        let pids: Vec<_> = jobs
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["pid"].as_u64().unwrap())
            .collect();
        assert_eq!(pids.len(), 4);
        until(|| {
            pids.iter()
                .all(|pid| d.join(format!("ready.{pid}")).exists())
        });
        let start = std::time::Instant::now();
        if eof {
            drop(c);
        } else {
            c.call("stop", json!({"name":"all"}));
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(1200),
            "eof={eof}, {elapsed:?}"
        );
        for pid in pids {
            assert!(d.join(format!("int.{pid}")).exists());
            assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
        }
    }
}

#[test]
fn stopping_codex_allows_mcp_shutdown_but_bounds_the_wait() {
    for cooperative in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut c = Client::new(d);
        let handler = if cooperative {
            "sleep 0.05; touch cleaned; exit 0"
        } else {
            ""
        };
        install_cli(
            d.join("codex"),
            &format!(
                r#"#!/bin/sh
test "$PARLEY_WORKER" = 1 || exit 1
trap '{handler}' INT
touch ready
while :; do sleep 0.02; done
"#
            ),
        )
        .unwrap();
        c.call("spawn",json!({ "agents":[{"name":"agent","backend":"codex","model":"test","effort":"high","task":"check"}]}));
        until(|| d.join("ready").exists());
        let start = std::time::Instant::now();
        let result = c.call("stop", json!({"name":"agent"}));
        assert_eq!(result["status"], "stopped");
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
        assert_eq!(d.join("cleaned").exists(), cooperative);
    }
}

#[test]
fn worker_exit_cleans_its_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    fs::write(
        d.join("fixture"),
        "#!/bin/sh\n(sleep 0.6; echo orphan > survived) &\necho done\n",
    )
    .unwrap();
    c.call("spawn",json!({"agents":[{"name":"test","backend":"fixture","model":"first","effort":"slow","task":"run"}]}));
    assert_eq!(c.call("wait", json!({"name":"test"}))["result"], "done");
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(!d.join("survived").exists());
}

#[test]
fn sigint_stops_the_server_and_worker() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    fs::write(
        d.join("fixture"),
        "#!/bin/sh\nsleep 0.6; echo orphan > survived\n",
    )
    .unwrap();
    c.call("spawn",json!({"agents":[{"name":"test","backend":"fixture","model":"first","effort":"slow","task":"run"}]}));
    assert_eq!(unsafe { libc::kill(c.child.id() as i32, libc::SIGINT) }, 0);
    until(|| c.child.try_wait().unwrap().is_some());
    drop(c);
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(!d.join("survived").exists());
}

#[test]
fn consult_shares_only_the_latest_round_reports() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("panel");
    c.call(
        "set_team",
        json!({"replace":[],"shared_role":"research","agents":[profile("one"),profile("two")]}),
    );
    c.call("round", json!({"phase":"independent","brief":"research"}));
    for name in ["one", "two"] {
        c.call("wait", json!({"name":name}));
    }
    fs::write(
        d.join("fixture"),
        "#!/bin/sh\ncat > prompt; grep -q fail prompt && exit 2; echo individual-secret\n",
    )
    .unwrap();
    c.call("send", json!({"name":"one","message":"individual"}));
    assert_eq!(
        c.call("wait", json!({"name":"one"}))["result"],
        "individual-secret"
    );
    c.call("send", json!({"name":"two","message":"fail"}));
    assert_eq!(c.call("wait", json!({"name":"two"}))["status"], "failed");
    drop(c);
    let mut c = fixture(d);
    c.bind("panel");
    c.call("round", json!({"phase":"consult","brief":"compare"}));
    c.call("wait", json!({"name":"two"}));
    let prompt = fs::read_to_string(d.join("two.last")).unwrap();
    let prompt = prompt
        .split_once("Compare the independent reports")
        .unwrap()
        .1;
    assert!(
        prompt.contains("response-one")
            && prompt.contains(r#""answer":"response-two""#)
            && !prompt.contains("individual-secret"),
        "{prompt}"
    );
    c.call("wait", json!({"name":"one"}));
    drop(c);
    // Older snapshots cannot prove that the latest result came from a round.
    let path = d.join(".local/state/parley/teams/panel.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for j in data["jobs"].as_array_mut().unwrap() {
        j.as_object_mut().unwrap().remove("round_report");
    }
    fs::write(path, data.to_string()).unwrap();
    let mut c = fixture(d);
    c.bind("panel");
    c.reject("round", json!({"phase":"consult","brief":"compare"}));
}

fn model_catalogs(d: &Path) {
    fs::create_dir_all(d.join(".claude/cache/model-catalog")).unwrap();
    fs::create_dir_all(d.join(".codex")).unwrap();
    fs::create_dir_all(d.join(".config/parley")).unwrap();
    fs::write(d.join(".claude/cache/model-catalog/test.json"),json!({"catalog":{"config":{"models":[{"id":"aurora-zephyr-5-6"},{"id":"aurora-flint-5-6"}]}}}).to_string()).unwrap();
    fs::write(
        d.join(".codex/models_cache.json"),
        json!({"models":[
            {"slug":"fixture","supported_reasoning_levels":[{"effort":"medium"},{"effort":"high"}]},
            {"slug":"small","supported_reasoning_levels":[{"effort":"low"}]},
            {"slug":"fixed","supported_reasoning_levels":[]}
        ]})
        .to_string(),
    )
    .unwrap();
    fs::write(
        d.join(".config/parley/agy-models.json"),
        r#"["orbit-4-wave-medium","orbit-4-wave-high"]"#,
    )
    .unwrap();
}

#[test]
fn spawn_pins_catalog_choices_and_passes_them_to_each_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = Client::new(d);
    for (cli, model) in [
        ("codex", "fixture"),
        ("claude", "aurora-flint-5-6"),
        ("pi", "sample/local"),
        ("agy", "orbit-4-wave-high"),
    ] {
        let jobs = c.call(
            "spawn",
            json!({"agents":[{"name":cli,"backend":cli,"model":model,"effort":"high","task":"check"}]}),
        );
        assert_eq!(jobs[0]["model"], model, "{jobs}");
        assert_eq!(jobs[0]["effort"], "high");
        assert_eq!(c.call("wait", json!({"name":cli}))["status"], "done");
        let flags = fs::read_to_string(d.join(format!("{cli}.args"))).unwrap();
        assert!(flags.contains(&format!("--model\n{model}\n")), "{flags}");
        if cli == "agy" {
            assert!(!flags.contains("--effort"));
        } else {
            assert!(
                flags.contains(if cli == "pi" {
                    "--thinking\nhigh"
                } else {
                    "--effort\nhigh"
                }),
                "{flags}"
            );
        }
    }
    let list = c.call("list", json!({}));
    assert_eq!(list["agents"][0]["model"], "fixture");
    assert!(snapshot(d).contains("fixture"));
}

#[test]
fn legacy_template_requires_update_and_new_templates_and_children_keep_choices() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = fixture(d);
    let jobs = c.call(
        "spawn",
        json!({"agents":[
            {"name":"one","backend":"codex","model":"small","effort":"low"},
            {"name":"two","backend":"claude","model":"aurora-flint-5-6","effort":"low"},
            {"name":"three","backend":"fixture","model":"first","effort":"slow","delegate":true},
            {"name":"four","backend":"codex","model":"fixed"}
        ]}),
    );
    assert_eq!(jobs[0]["effort"], "low");
    assert_eq!(jobs[1]["model"], "aurora-flint-5-6");
    assert_eq!(jobs[1]["effort"], "low");
    assert_eq!(jobs[2]["model"], "first");
    assert_eq!(jobs[2]["effort"], "slow");
    assert!(jobs[3]["effort"].is_null());
    assert!(
        snapshot(d)
            .lines()
            .any(|l| l.contains("fixed") && l.contains("brak"))
    );
    let changed = c.call(
        "update",
        json!({"name":"one","backend":"pi","model":"sample/local","effort":"high"}),
    );
    assert_eq!(changed["model"], "sample/local");
    assert_eq!(changed["effort"], "high");
    let changed = c.call(
        "update",
        json!({"name":"two","backend":"codex","model":"small","effort":"low"}),
    );
    assert_eq!(changed["effort"], "low");
    let teams = d.join(".config/parley/teams");
    fs::create_dir_all(&teams).unwrap();
    fs::write(
        teams.join("roles.json"),
        r#"[{"name":"from-template","backend":"codex"}]"#,
    )
    .unwrap();
    let added = c.call("spawn", json!({"template":"roles"}));
    assert_eq!(added[0]["choice_required"], true);
    assert_eq!(added[0]["status"], "idle");
    assert!(added[0]["model"].is_null() && added[0]["effort"].is_null());
    assert!(snapshot(d).contains("wymaga wyboru modelu"));
    c.reject("send", json!({"name":"from-template","message":"check"}));
    c.reject("update", json!({"name":"from-template","model":"fixture"}));
    c.reject("send", json!({"name":"from-template","message":"check"}));
    assert!(!d.join("codex.args").exists());
    c.call(
        "update",
        json!({"name":"from-template","model":"fixture","effort":"high"}),
    );
    c.call("send", json!({"name":"from-template","message":"check"}));
    assert_eq!(
        c.call("wait", json!({"name":"from-template"}))["status"],
        "done"
    );
    c.call("update", json!({"save_template":"current"}));
    let saved: Value =
        serde_json::from_slice(&fs::read(teams.join("current.json")).unwrap()).unwrap();
    assert_eq!(saved[4]["model"], "fixture");
    assert_eq!(saved[4]["effort"], "high");
    assert_eq!(saved[3]["effort_supported"], false);
    c.call("send", json!({"name":"three","message":"slow-spawn"}));
    fs::write(d.join("release"), "").unwrap();
    c.call("wait", json!({"name":"three"}));
    assert_eq!(
        fs::read_to_string(d.join("kid.flags")).unwrap(),
        "edit\nfirst\nslow\n"
    );
}

#[test]
fn agy_explicit_effort_never_selects_an_incompatible_variant() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = Client::new(d);
    let teams = d.join(".config/parley/teams");
    fs::create_dir_all(&teams).unwrap();
    for effort in ["none", "max", "low"] {
        let agents = json!([{"name":"a","role":"r","backend":"agy","effort":effort}]);
        fs::write(teams.join("legacy.json"), agents.to_string()).unwrap();
        let a = c.call("spawn", json!({"template":"legacy"}));
        assert_eq!(a[0]["effort"], effort);
        assert!(a[0]["model"].is_null());
        c.call("remove", json!({"name":"a"}));
    }
}

#[test]
fn native_resume_uses_reports_without_pinning_a_new_catalog_model() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("legacy");
    c.call("spawn",json!({"agents":[{"name":"old","backend":"codex","model":"initial","effort":"high","task":"check"}]}));
    c.call("wait", json!({"name":"old"}));
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["jobs"][0]["profile"]["model"] = Value::Null;
    saved["jobs"][0]["profile"]["effort"] = Value::Null;
    saved["jobs"][0]["activity"]["model"] = json!("reported-old");
    saved["jobs"][0]["activity"]["effort"] = json!("medium");
    fs::write(path, saved.to_string()).unwrap();
    model_catalogs(d);
    let mut c = Client::new(d);
    let old = c.bind("legacy");
    assert_eq!(old["agents"][0]["model"], "reported-old");
    assert_eq!(old["agents"][0]["effort"], "medium");
    c.call("update", json!({"name":"old","role":"reader"}));
    c.call("send", json!({"name":"old","message":"continue"}));
    c.call("wait", json!({"name":"old"}));
    let args = fs::read_to_string(d.join("codex.args")).unwrap();
    assert!(
        args.contains("resume\ntest") && !args.contains("--model") && !args.contains("--effort"),
        "{args}"
    );
    assert!(snapshot(d).contains("reported-old"));
}

#[test]
fn pi_catalog_without_reasoning_and_codex_reports_are_honored() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    fs::write(
        d.join("models.json"),
        json!({"providers":{"lmstudio":{"models":[{"id":"plain","reasoning":false}]}}}).to_string(),
    )
    .unwrap();
    c.call(
        "spawn",
        json!({"agents":[{"name":"p","backend":"pi","model":"plain","task":"read"}]}),
    );
    c.call("wait", json!({"name":"p"}));
    assert!(
        snapshot(d)
            .lines()
            .any(|s| s.contains("plain") && s.contains("brak"))
    );
    assert!(
        !fs::read_to_string(d.join("pi.args"))
            .unwrap()
            .contains("--thinking")
    );
    install_cli(
        d.join("codex"),
        r#"#!/bin/sh
echo '{"type":"thread.started","thread_id":"test"}'
echo '{"type":"turn.started","model":"reported","reasoning_effort":"medium"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}'
echo '{"type":"turn.completed"}'
"#,
    )
    .unwrap();
    c.call(
        "spawn",
        json!({"agents":[{"name":"c","backend":"codex","model":"reported","effort":"medium"}]}),
    );
    c.call("send", json!({"name":"c","message":"read"}));
    let out = c.call("wait", json!({"name":"c"}));
    assert_eq!(out["model"], "reported");
    assert_eq!(out["effort"], "medium");
    assert_eq!(out["reported_model"], "reported");
}

#[test]
fn explicit_choices_are_required_before_spawn_or_roster_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = Client::new(d);
    let fixed = json!({"name":"keep","role":"reader","backend":"codex","model":"fixed"});
    for tool in ["spawn", "set_team"] {
        let mut args = json!({"agents":[fixed]});
        if tool == "set_team" {
            args["replace"] = json!(["keep"]);
        }
        let result = c.call(tool, args);
        let agents = result.get("agents").unwrap_or(&result);
        assert!(agents[0]["effort"].is_null());
        for field in ["model", "effort"] {
            let mut first = json!({"name":"first","role":"writer","backend":"codex","model":"new-id","effort":"high"});
            let mut second = json!({"name":"last","role":"reviewer","backend":"codex","model":"fixture","effort":"medium","effort_supported":false});
            second.as_object_mut().unwrap().remove(field);
            if tool == "spawn" {
                first["task"] = json!("never run");
            }
            let mut args = json!({"agents":[first,second]});
            if tool == "set_team" {
                args["replace"] = json!(["keep"]);
            }
            c.send(1, "tools/call", json!({"name":tool,"arguments":args}));
            let reply = c.read();
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            let message = reply["result"]["content"][0]["text"].as_str().unwrap();
            for part in [
                "last",
                "reviewer",
                field,
                "codex",
                "fixture (medium, high)",
                "small (low)",
                "fixed (brak)",
            ] {
                assert!(message.contains(part), "{message}");
            }
            let current = c.call("list", json!({}));
            assert_eq!(current["agents"].as_array().unwrap().len(), 1);
            assert_eq!(current["agents"][0]["name"], "keep");
            assert!(!d.join("codex.args").exists());
        }
        assert_eq!(agents[0]["effort_label"], "brak");
    }
}

#[test]
fn backend_change_requires_a_fresh_choice_and_accepts_fixed_models() {
    let dir = tempfile::tempdir().unwrap();
    model_catalogs(dir.path());
    let mut c = Client::new(dir.path());
    c.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"claude","model":"external","effort":"medium"}]}),
    );
    for args in [
        json!({"name":"a","backend":"codex","effort":"high"}),
        json!({"name":"a","backend":"codex","model":"fixture"}),
        json!({"name":"a","backend":"codex","model":"external"}),
    ] {
        c.reject("update", args);
        let current = c.call("list", json!({}));
        assert_eq!(current["agents"][0]["model"], "external");
        assert_eq!(current["agents"][0]["backend"], "claude");
    }
    let changed = c.call(
        "update",
        json!({"name":"a","backend":"codex","model":"fixed"}),
    );
    assert_eq!(changed["effort_label"], "brak");
    assert!(changed["effort"].is_null());
}

#[test]
fn choice_schema_and_instructions_cover_role_difficulty_and_fixed_models() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.send(1, "initialize", json!({}));
    let init = c.read();
    let guide = init["result"]["instructions"].as_str().unwrap();
    for phrase in [
        "Call models",
        "cost and privacy",
        "strongest suitable",
        "high effort",
        "midrange",
        "medium effort",
        "fast model",
        "low effort",
        "independent panel",
        "By default, assign code review to a different CLI",
        "For large or risky changes",
        "Trivial changes may skip review",
        "For same-project collaboration",
        "relevant findings, plans and changes",
        "Other reports and diffs require user authorization",
        "one short reason",
        "Specify model and effort",
    ] {
        assert!(guide.contains(phrase), "{phrase}");
    }
    assert!(!guide.contains("omit model"));
    assert!(!guide.contains("diff sharing only on request"));
    assert!(!guide.contains("Cross-provider panel reports require user authorization"));
    assert!(guide.find("round independent").unwrap() < guide.find("round consult").unwrap());
    for fixed in [false, true] {
        if fixed {
            model_catalogs(dir.path());
        }
        c.send(1, "tools/list", json!({}));
        let list = c.read();
        let tools = list["result"]["tools"].as_array().unwrap();
        let round = tools.iter().find(|t| t["name"] == "round").unwrap();
        let sharing = round["description"].as_str().unwrap();
        assert!(sharing.contains("session's sharing rules"));
        assert!(!sharing.contains("only when authorized"));
        let send = tools.iter().find(|t| t["name"] == "send").unwrap();
        let diff = &send["inputSchema"]["properties"]["include_diff"]["description"];
        assert!(diff.as_str().unwrap().contains("entire diff"));
        assert!(!diff.as_str().unwrap().contains("only if requested"));
        for tool in tools {
            for keyword in ["if", "then", "allOf", "anyOf", "oneOf"] {
                assert!(
                    tool["inputSchema"].get(keyword).is_none(),
                    "{} {keyword}",
                    tool["name"]
                );
            }
        }
        for name in ["spawn", "set_team"] {
            let schema = &tools.iter().find(|t| t["name"] == name).unwrap()["inputSchema"];
            let role = &schema["properties"]["agents"]["items"];
            let required = role["required"].as_array().unwrap();
            assert!(required.contains(&json!("model")));
            if fixed {
                assert_eq!(role["anyOf"][0]["required"], json!(["effort"]));
                assert_eq!(role["anyOf"][1]["properties"]["backend"]["const"], "codex");
                assert_eq!(
                    role["anyOf"][1]["properties"]["model"]["enum"],
                    json!(["fixed"])
                );
            } else {
                assert!(required.contains(&json!("effort")));
            }
        }
    }
}

#[test]
fn missing_catalog_never_relaxes_explicit_choice_requirements() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    for cli in ["codex", "pi", "claude", "agy", "grok"] {
        for partial in [
            json!({"name":"a","backend":cli}),
            json!({"name":"a","backend":cli,"effort":"high"}),
            json!({"name":"a","backend":cli,"model":"external"}),
        ] {
            c.reject("spawn", json!({"agents":[partial]}));
        }
    }
    c.reject(
        "spawn_agent",
        json!({"name":"a","backend":"codex","model":"external"}),
    );
    assert_eq!(c.call("list", json!({}))["agents"], json!([]));
}

#[test]
fn manager_role_never_reaches_worker_prompts_or_cli_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    for cli in ["codex", "claude", "pi", "agy"] {
        c.call("spawn",json!({"agents":[{"name":cli,"backend":cli,"model":"test","effort":"high","task":"check"}]}));
        assert_eq!(c.call("wait", json!({"name":cli}))["status"], "done");
        let prompt = fs::read_to_string(d.join(format!("{cli}.in"))).unwrap();
        assert!(prompt.contains("Return your answer to the coordinator"));
        let args = fs::read_to_string(d.join(format!("{cli}.args"))).unwrap();
        assert!(!prompt.contains("parley_team"));
        for arg in args.lines().filter(|arg| arg.contains("parley_team")) {
            assert!(matches!(
                arg,
                r#"{"deniedMcpServers":[{"serverName":"parley_team"}]}"# | "mcp__parley_team__*"
            ));
        }
        for phrase in [
            "Parley manager",
            "Parley launched this session",
            "developer_instructions=",
            "team hook",
            "--extension\n",
            "team serve",
            "--mcp-config",
        ] {
            assert!(
                !prompt.contains(phrase) && !args.contains(phrase),
                "{cli} {phrase}"
            );
        }
    }
}

#[test]
fn agy_rejects_conflicting_encoded_effort_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    for model in [
        "orbit-4-zenith-high",
        "orbit-4-wave-high",
        "trial-8-other-high",
    ] {
        c.send(1,"tools/call",json!({"name":"spawn","arguments":{"agents":[{"name":"a","backend":"agy","model":model,"effort":"low","task":"check"}]}}));
        let reply = c.read();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        let msg = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            msg.contains(model) && msg.contains("effort") && msg.contains("low"),
            "{msg}"
        );
    }
    assert!(!dir.path().join("agy.args").exists());
}

#[test]
fn claude_catalog_uses_the_effort_levels_of_each_model() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let catalog = d.join(".claude/cache/model-catalog");
    fs::create_dir_all(&catalog).unwrap();
    fs::write(
        catalog.join("test.json"),
        json!({"catalog":{"config":{"models":[
            {"id":"fixed","thinking":{"type":"none"}},
            {"id":"light","runtime":{"effort_levels":["low"]}},
            {"id":"options","thinking":{"type":"effort","effort_options":[{"id":"medium"}]}},
            {"id":"unknown"}
        ]}}})
        .to_string(),
    )
    .unwrap();
    let mut c = Client::new(d);
    let models = c.call("models", json!({}));
    let entries = &models["claude"]["models"];
    assert_eq!(entries[0]["effort_supported"], false);
    assert_eq!(entries[1]["efforts"], json!(["low"]));
    assert_eq!(entries[2]["efforts"], json!(["medium"]));
    c.reject(
        "spawn",
        json!({"agents":[{"name":"a","backend":"claude","model":"unknown"}]}),
    );
    let out = c.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"claude","model":"fixed","task":"test"}]}),
    );
    assert_eq!(out[0]["effort_label"], "brak");
    c.call("wait", json!({"name":"a"}));
    assert!(
        !fs::read_to_string(d.join("claude.args"))
            .unwrap()
            .contains("--effort")
    );
}

#[test]
fn simple_adapters_do_not_require_an_unused_effort() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    drop(fixture(d));
    fs::write(
        d.join(".config/parley/adapters.json"),
        json!({
            "simple":{"command":d.join("fixture"),"args":["{model}"],"efforts":[]},
            "level":{"command":d.join("fixture"),"args":["read"],"write_args":["{effort}"]},
            "listed":{"command":d.join("fixture"),"args":["read"],"efforts":["fast"]}
        })
        .to_string(),
    )
    .unwrap();
    let mut c = Client::new(d);
    for backend in ["level", "listed"] {
        c.reject(
            "spawn",
            json!({"agents":[{"name":"a","backend":backend,"model":"other"}]}),
        );
    }
    let out = c.call(
        "spawn",
        json!({"agents":[{"name":"a","backend":"simple","model":"other","task":"test"}]}),
    );
    assert_eq!(out[0]["effort_label"], "brak");
    assert_eq!(c.call("wait", json!({"name":"a"}))["status"], "done");
    c.send(1, "tools/list", json!({}));
    let tools = c.read();
    let spawn = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "spawn")
        .unwrap();
    assert_eq!(
        spawn["inputSchema"]["properties"]["agents"]["items"]["anyOf"][1]["properties"]["backend"]
            ["const"],
        "simple"
    );
}

#[test]
fn question_instructions_precede_model_and_panel_guidance() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.send(1, "initialize", json!({}));
    let init = c.read();
    let guide = init["result"]["instructions"].as_str().unwrap();
    let quota_end = guide
        .find("finish only what remains.")
        .map(|i| i + "finish only what remains.".len())
        .unwrap();
    assert!(quota_end < 2048, "QUOTA_GUIDE end {quota_end} >= 2048");
    let wait_end = guide
        .find("Never loop on idle.")
        .map(|i| i + "Never loop on idle.".len())
        .unwrap();
    assert!(wait_end < 2048, "core wait rule end {wait_end} >= 2048");
    let question = guide.find("question:true").unwrap();
    assert!(guide.find("Parley manager").unwrap() < question);
    assert!(question < guide.find("Call models").unwrap());
    assert!(guide[..guide.find("Call models").unwrap()].contains("send"));
}

#[test]
fn legacy_agy_conflict_resumes_with_the_saved_model() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("legacy-agy");
    c.call("spawn",json!({"agents":[{"name":"a","backend":"agy","model":"orbit-4-zenith-high","effort":"high"}]}));
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy-agy.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["jobs"][0]["profile"]["effort"] = json!("low");
    fs::write(&path, saved.to_string()).unwrap();
    let mut c = Client::new(d);
    let restored = c.bind("legacy-agy");
    assert_eq!(restored["agents"][0]["model"], "orbit-4-zenith-high");
    assert_eq!(restored["agents"][0]["effort"], "high");
    c.call("send", json!({"name":"a","message":"check"}));
    c.call("wait", json!({"name":"a"}));
    let args = fs::read_to_string(d.join("agy.args")).unwrap();
    assert!(args.contains("orbit-4-zenith-high") && !args.contains("--effort"));
}

#[test]
fn a_new_mode_applies_from_the_next_turn_or_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let mut a = profile("a");
    a["task"] = json!("slow-work");
    let flags = d.join("a.flags");
    let started = |mode: &str| {
        until(|| fs::read_to_string(&flags).is_ok_and(|s| s.starts_with(mode)));
        fs::remove_file(&flags).unwrap();
    };
    c.call_as("read-only", false, "spawn", json!({"agents":[a]}));
    started("read\n");
    let list = c.call_as("workspace-write", true, "list", json!({}));
    // The running process keeps its rights until the turn ends.
    assert_eq!(list["agents"][0]["permissions"], "read-only");
    c.call("update", json!({"name":"a","restart":true}));
    started("edit\n");
    c.call_as("read-only", false, "list", json!({}));
    fs::write(d.join("finish"), "").unwrap();
    assert_eq!(c.call("wait", json!({"name":"a"}))["status"], "done");
    c.call("send", json!({"name":"a","message":"next"}));
    c.call("wait", json!({"name":"a"}));
    started("read\n");
}

#[test]
fn switching_from_fixed_to_reasoning_model_requires_effort_even_in_a_native_session() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = Client::new(d);
    c.bind("fixed");
    c.call(
        "spawn",
        json!({"agents":[{"name":"old","backend":"codex","model":"fixed","task":"check"}]}),
    );
    assert_eq!(c.call("wait", json!({"name":"old"}))["session_id"], "test");
    c.send(
        1,
        "tools/call",
        json!({"name":"update","arguments":{"name":"old","model":"fixture"}}),
    );
    let reply = c.read();
    let msg = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(reply["result"]["isError"], true, "{msg}");
    for phrase in [
        "old",
        "missing effort",
        "fixture (medium, high)",
        "fixed (brak)",
    ] {
        assert!(msg.contains(phrase), "{msg}");
    }
    let before = c.call("list", json!({"detail":true}));
    assert_eq!(before["agents"][0]["model"], "fixed");
    assert_eq!(before["agents"][0]["effort_supported"], false);
    c.call(
        "update",
        json!({"name":"old","model":"fixture","effort":"medium"}),
    );
    c.reject("update", json!({"name":"old","effort":null}));
    c.reject("update", json!({"name":"old","model":null}));
    c.call("send", json!({"name":"old","message":"continue"}));
    let after = c.call("wait", json!({"name":"old"}));
    assert_eq!(after["status"], "done");
    assert_eq!(after["effort"], "medium");
}

#[test]
fn legacy_partial_updates_use_reports_when_available() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("legacy");
    c.call("spawn",json!({"agents":[{"name":"old","backend":"codex","model":"initial","effort":"high","task":"check"}]}));
    c.call("wait", json!({"name":"old"}));
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["jobs"][0]["profile"]["model"] = Value::Null;
    saved["jobs"][0]["profile"]["effort"] = Value::Null;
    for report in [false, true] {
        if report {
            saved["jobs"][0]["activity"]["model"] = json!("reported");
            saved["jobs"][0]["activity"]["effort"] = json!("medium");
        }
        for key in ["model", "effort"] {
            fs::write(&path, saved.to_string()).unwrap();
            let mut c = Client::new(d);
            c.bind("legacy");
            let change = if key == "model" { "chosen" } else { "high" };
            if !report {
                c.reject("update", json!({"name":"old",key:change}));
                c.call("update", json!({"name":"old","role":"reader"}));
                c.call("send", json!({"name":"old","message":"continue"}));
                let result = c.call("wait", json!({"name":"old"}));
                assert_eq!(result["status"], "done");
                assert!(result["model"].is_null() && result["effort"].is_null());
                continue;
            }
            let a = c.call("update", json!({"name":"old",key:change}));
            assert_eq!(a[key], change);
            let (other, expected) = if key == "model" {
                ("effort", "medium")
            } else {
                ("model", "reported")
            };
            assert_eq!(a[other], expected);
        }
    }
}

#[test]
fn legacy_fixed_effort_is_removed_on_save_and_load() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.call(
        "spawn",
        json!({"agents":[{"name":"old","backend":"codex","model":"fixed","effort":"high"}]}),
    );
    model_catalogs(d);
    c.call("update", json!({"save_template":"current"}));
    let teams = d.join(".config/parley/teams");
    let saved: Value =
        serde_json::from_slice(&fs::read(teams.join("current.json")).unwrap()).unwrap();
    assert!(saved[0]["effort"].is_null());
    assert_eq!(saved[0]["effort_supported"], false);
    fs::write(
        teams.join("old.json"),
        r#"[{"name":"older","backend":"codex","model":"fixed","effort":"high"}]"#,
    )
    .unwrap();
    let added = c.call("spawn", json!({"template":"old"}));
    assert!(added[0]["effort"].is_null());
    assert_eq!(added[0]["effort_supported"], false);
}

#[test]
fn legacy_agy_template_keeps_encoded_effort() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let teams = d.join(".config/parley/teams");
    fs::create_dir_all(&teams).unwrap();
    fs::write(
        teams.join("old.json"),
        r#"[{"name":"old","backend":"agy","model":"orbit-4-zenith-high","effort":"low"}]"#,
    )
    .unwrap();
    let mut c = Client::new(d);
    let added = c.call("spawn", json!({"template":"old"}));
    assert_eq!(added[0]["model"], "orbit-4-zenith-high");
    assert_eq!(added[0]["effort"], "high");
}

#[test]
fn legacy_agy_delegation_uses_reported_variant() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("legacy");
    c.call("spawn", json!({"agents":[{"name":"old","backend":"agy","model":"custom","effort":"low","delegate":true,"task":"check"}]}));
    c.call("wait", json!({"name":"old"}));
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["jobs"][0]["profile"]["model"] = Value::Null;
    fs::write(&path, saved.to_string()).unwrap();
    let mut c = Client::new(d);
    c.bind("legacy");
    install_cli(d.join("agy"),r#"#!/bin/sh
input=$(cat)
echo '{"event":"init","conversation_id":"agy-native","init":{"model":"orbit-4-wave-high"}}'
case "$input" in
  *"Current task from coordinator:"*) echo '{"event":"result","result":{"status":"SUCCESS","response":"{\"parley\":1,\"spawn\":[{\"name\":\"kid\",\"role\":\"Helper\",\"task\":\"check\"}]}"}}';;
  *) echo '{"event":"result","result":{"status":"SUCCESS","response":"ok"}}';;
esac
"#).unwrap();
    c.call("send", json!({"name":"old","message":"delegate"}));
    let status = c.call("wait", json!({"name":"old"}));
    assert_eq!(status["status"], "done", "{status}");
    let jobs = c.call("list", json!({}));
    assert_eq!(jobs["agents"][1]["effort"], "high", "{jobs}");
}

#[test]
fn refreshed_catalogs_accept_unknown_models_and_new_efforts_without_restarting() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = Client::new(d);
    let first = c.call("models", json!({}));
    for cli in ["codex", "claude", "agy"] {
        assert!(first[cli]["age_seconds"].is_u64() && first[cli]["source"].is_string());
    }
    assert_eq!(first["pi"]["configured_model"], "sample/local");
    fs::write(
        d.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"frost-42","supported_reasoning_levels":[{"effort":"turbo"}]}]}"#,
    )
    .unwrap();
    fs::write(d.join(".claude/cache/model-catalog/test.json"),r#"{"catalog":{"config":{"models":[{"id":"dusk-91","runtime":{"effort_levels":["turbo"]}}]}}}"#).unwrap();
    fs::write(d.join("models.json"),r#"{"providers":{"lmstudio":{"models":[{"id":"star/ember","reasoning":true,"thinkingLevelMap":{"turbo":"more","medium":null}}]}}}"#).unwrap();
    fs::write(
        d.join(".config/parley/agy-models.json"),
        r#"["wind-sail","rune-7-8-high","brisk-max","dawn-low","dawn-medium"]"#,
    )
    .unwrap();
    let second = c.call("models", json!({}));
    assert_eq!(
        second["pi"]["models"][0]["efforts"],
        json!(["off", "minimal", "low", "high", "turbo"])
    );
    for (cli, id) in [
        ("codex", "frost-42"),
        ("claude", "dusk-91"),
        ("agy", "wind-sail"),
        ("pi", "star/ember"),
    ] {
        assert!(!first[cli].to_string().contains(id));
        assert!(second[cli].to_string().contains(id));
        if matches!(cli, "codex" | "claude") {
            assert_eq!(second[cli]["models"][0]["efforts"], json!(["turbo"]));
        }
        for tool in ["spawn", "set_team"] {
            for missing in ["model", "effort"] {
                let mut a =
                    json!({"name":"test","role":"test","backend":cli,"model":id,"effort":"turbo"});
                a.as_object_mut().unwrap().remove(missing);
                let mut args = json!({"agents":[a]});
                if tool == "spawn" {
                    args["agents"][0]["task"] = json!("must not run");
                } else {
                    args["replace"] = json!([]);
                }
                c.reject(tool, args);
                assert!(!d.join(format!("{cli}.args")).exists());
            }
        }
    }
    for (cli, id) in [
        ("codex", "frost-42"),
        ("claude", "dusk-91"),
        ("agy", "wind-sail"),
        ("pi", "star/ember"),
    ] {
        c.call("spawn",json!({"agents":[{"name":cli,"backend":cli,"model":id,"effort":"turbo","task":"check"}]}));
        assert_eq!(c.call("wait", json!({"name":cli}))["status"], "done");
        let args = fs::read_to_string(d.join(format!("{cli}.args"))).unwrap();
        assert!(
            args.contains(&format!("--model\n{id}\n")) && args.contains("\nturbo\n"),
            "{args}"
        );
    }
    for model in ["rune-7-8-high", "dawn-medium"] {
        c.reject(
            "spawn",
            json!({"agents":[{"name":"conflict","backend":"agy","model":model,"effort":"low"}]}),
        );
    }
    c.call(
        "spawn",
        json!({"agents":[{"name":"plain","backend":"agy","model":"brisk-max","effort":"low"}]}),
    );
}

#[test]
fn legacy_delegation_checks_inheritance_before_send_round_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = Client::new(d);
    c.bind("legacy");
    c.call(
        "set_team",
        json!({"replace":[],"shared_role":"research","agents":[
            {"name":"first","backend":"codex","model":"fixture","effort":"medium"},
            {"name":"parent","backend":"codex","model":"fixture","effort":"high","delegate":true}
        ]}),
    );
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy.json");
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (tool, args, missing) in [
        ("send", json!({"name":"parent","message":"check"}), "model"),
        (
            "round",
            json!({"phase":"independent","brief":"check"}),
            "effort",
        ),
        (
            "send",
            json!({"name":"parent","resume_pending":true}),
            "model and effort",
        ),
    ] {
        let mut old = saved.clone();
        // A non-delegating member can still use its native session as-is.
        old["jobs"][0]["session_id"] = json!("test");
        old["jobs"][0]["profile"]["model"] = Value::Null;
        old["jobs"][0]["profile"]["effort"] = Value::Null;
        let parent = &mut old["jobs"][1];
        parent["session_id"] = json!("test");
        let profile = parent["profile"].as_object_mut().unwrap();
        profile.remove("explicit_model");
        for field in ["model", "effort"] {
            if missing.contains(field) {
                profile.remove(field);
            }
        }
        if args["resume_pending"] == true {
            parent["inbox"] = json!([{"from":"coordinator","text":"interrupted"}]);
        }
        fs::write(&path, old.to_string()).unwrap();
        let mut c = Client::new(d);
        c.bind("legacy");
        c.send(1, "tools/call", json!({"name":tool,"arguments":args}));
        let reply = c.read();
        let msg = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(reply["result"]["isError"], true, "{args}: {msg}");
        for phrase in [
            "parent",
            "update",
            "fixture (medium, high)",
            &format!("missing {missing}"),
        ] {
            assert!(msg.contains(phrase), "{msg}");
        }
        assert!(!d.join("codex.args").exists());
        assert_eq!(c.call("list", json!({}))["agents"][0]["status"], "idle");
        if tool == "round" {
            // Catalog models without effort also work for delegation.
            c.call("update", json!({"name":"parent","model":"fixed"}));
        } else {
            c.call(
                "update",
                json!({"name":"parent","model":"fixture","effort":"high"}),
            );
        }
        c.call(tool, args);
        assert_eq!(c.call("wait", json!({"name":"parent"}))["status"], "done");
        if tool == "round" {
            assert_eq!(c.call("wait", json!({"name":"first"}))["status"], "done");
        }
        fs::remove_file(d.join("codex.args")).unwrap();
    }
}

#[test]
fn legacy_panel_requires_selection_before_sending_or_starting_any_role() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let mut c = Client::new(d);
    c.bind("panel");
    c.call(
        "set_team",
        json!({"replace":[],"shared_role":"review","agents":[
        {"name":"one","backend":"codex","model":"fixture","effort":"high"},
        {"name":"two","backend":"codex","model":"fixture","effort":"medium"}]}),
    );
    drop(c);
    let path = d.join(".local/state/parley/teams/panel.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let p = old["jobs"][1]["profile"].as_object_mut().unwrap();
    p.remove("model");
    p.remove("explicit_model");
    p.remove("effort");
    old["jobs"][1]["activity"]["effort"] = json!("historical");
    fs::write(path, old.to_string()).unwrap();
    let mut c = Client::new(d);
    assert_eq!(c.bind("panel")["agents"][1]["choice_required"], true);
    let brief = json!({"phase":"independent","brief":"check"});
    for (tool, args) in [
        ("send", json!({"name":"two","message":"check"})),
        ("round", brief.clone()),
    ] {
        c.send(1, "tools/call", json!({"name":tool,"arguments":args}));
        let reply = c.read();
        let msg = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            reply["result"]["isError"] == true
                && msg.contains("fixture (medium, high)")
                && msg.contains("two"),
            "{msg}"
        );
        assert!(!d.join("codex.args").exists());
    }
    c.reject("update", json!({"name":"two","model":"fixture"}));
    assert_eq!(
        c.call("list", json!({}))["agents"][1]["choice_required"],
        true
    );
    c.reject("round", brief.clone());
    c.call(
        "update",
        json!({"name":"two","model":"fixture","effort":"medium"}),
    );
    c.call("round", brief);
    for name in ["one", "two"] {
        assert_eq!(c.call("wait", json!({"name":name}))["status"], "done");
    }
}

#[test]
fn legacy_aliases_require_an_unambiguous_catalog_match() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    model_catalogs(d);
    let teams = d.join(".config/parley/teams");
    fs::create_dir_all(&teams).unwrap();
    fs::write(
        teams.join("roles.json"),
        json!([
            {"name":"a","backend":"agy","model":"wave","effort":"medium"},
            {"name":"b","backend":"claude","model":"flint-5.6","effort":"high"},
            {"name":"c","backend":"agy","model":"wave"},
            {"name":"d","backend":"claude","model":"unknown-1.3","effort":"low"}
        ])
        .to_string(),
    )
    .unwrap();
    let mut c = Client::new(d);
    let a = c.call("spawn", json!({"template":"roles"}));
    assert_eq!(a[0]["model"], "orbit-4-wave-medium");
    assert_eq!(a[1]["model"], "aurora-flint-5-6");
    for i in [2, 3] {
        assert!(a[i]["model"].is_null() && a[i]["choice_required"] == true);
    }
    let a = c.call(
        "spawn",
        json!({"agents":[{"name":"new","backend":"agy","model":"wave","effort":"medium"}]}),
    );
    assert_eq!(a[0]["model"], "wave");
}

#[test]
fn production_code_has_no_agent_model_families() {
    fn banned_word(path: &Path, line: &str) -> Option<&'static str> {
        let mut line = line
            .to_ascii_lowercase()
            .replace(".gemini/antigravity-cli/log", "")
            .replace(".gemini/antigravity-cli/settings.json", "")
            .replace(".gemini/config/mcp_config.json", "")
            .replace("potion-multilingual-128m", "")
            .replace("potion-38ebd7f", "");
        if path.ends_with(Path::new("src/team/quota.rs")) {
            line = line
                .replace("outside gemini are used only", "")
                .replace("eq_ignore_ascii_case(\"gemini\")", "");
        } else if path.ends_with(Path::new("src/team/mcp.rs")) {
            line = line.replace("from agy, use gemini by default", "");
        } else if path.ends_with(Path::new("src/team/help/entries.rs")) {
            line = line
                .replace("domyślnie z agy zarządca używa gemini", "")
                .replace("nazwane pule spoza gemini", "");
        }
        for word in line.split(|c: char| !c.is_ascii_alphanumeric()) {
            if let Some(&bad) = [
                "gemini", "neon", "carbon", "opus", "sonnet", "haiku", "gpt", "llama", "qwen",
                "mistral", "deepseek", "potion",
            ]
            .iter()
            .find(|&&w| w == word)
            {
                return Some(bad);
            }
        }
        None
    }
    // Hardcoded model IDs must still be caught even inside files with narrow phrase exceptions.
    for file in [
        "src/team/quota.rs",
        "src/team/mcp.rs",
        "src/team/help/entries.rs",
    ] {
        assert_eq!(
            banned_word(Path::new(file), "const DEFAULT: &str = \"gemini-3-pro\";"),
            Some("gemini"),
            "{file}"
        );
    }
    fn scan(dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path);
                continue;
            }
            if path.extension().is_none_or(|x| x != "rs") {
                continue;
            }
            let source = fs::read_to_string(&path).unwrap();
            let mut in_test = false;
            for (i, line) in source.lines().enumerate() {
                if line == "#[cfg(test)]" {
                    in_test = true;
                }
                if in_test {
                    if line == "}" {
                        in_test = false;
                    }
                    continue;
                }
                if let Some(word) = banned_word(&path, line) {
                    panic!("{}:{}: {word}", path.display(), i + 1);
                }
            }
        }
    }
    scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}

#[test]
fn quota_refresh_never_blocks_mcp_and_warns_once_across_roles() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut cmd = command(d);
    cmd.arg("serve");
    fs::write(
        d.join("agy"),
        r#"#!/bin/sh
case "$1" in
  models) echo orbit-4-wave-high ;;
  usage)
    touch "$HOME/reading"
    while ! test -f "$HOME/release"; do sleep 0.02; done
    echo '{"accountId":"HIDDEN","groups":[{"buckets":[{"remaining_fraction":0.04}]}]}' ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    let mut c = Client::start(cmd);
    until(|| d.join("reading").exists());
    c.send(2, "tools/call", json!({"name":"models","arguments":{}}));
    c.send(3, "ping", json!({}));
    assert_eq!(c.read()["id"], 3);
    c.call("spawn", json!({"agents":[{"name":"busy","backend":"claude","model":"lake","effort":"high","task":"check"}]}));
    assert_eq!(c.call("wait", json!({"name":"busy"}))["status"], "done");
    fs::write(d.join("release"), "").unwrap();
    let reply = c.read();
    assert_eq!(reply["id"], 2);
    let models: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(models["agy"]["quota"]["status"], "ok");
    assert_eq!(models["pi"]["quota"]["status"], "local");
    assert_eq!(models["codex"]["quota"]["status"], "unknown");
    let quota = &models["agy"]["quota"];
    assert_eq!(quota["windows"][0]["remaining_percent"].as_f64(), Some(4.0));
    assert!(quota["age_seconds"].is_u64() && quota["read_at_ms"].is_u64());
    assert!(!quota.to_string().contains("HIDDEN"));
    let jobs = c.call(
        "spawn",
        json!({"agents":[
            {"name":"one","backend":"agy","model":"orbit-4-wave-high","effort":"high"},
            {"name":"two","backend":"agy","model":"orbit-4-wave-high","effort":"high"}
        ]}),
    );
    assert_eq!(jobs[0]["quota_warning"]["backend"], "agy");
    assert_eq!(jobs[0]["backend"], "agy");
    assert!(jobs[1].get("quota_warning").is_none());
    assert!(
        !c.call("list", json!({}))
            .to_string()
            .contains("quota_warning")
    );
}

#[test]
fn claude_stream_quota_reaches_wait_and_models_without_repeating_or_leaking() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    fs::write(d.join("claude"), r#"#!/bin/sh
cat >/dev/null
echo '{"type":"system","subtype":"init","session_id":"fixture"}'
echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"five_hour","utilization":0.95,"resetsAt":4102444800,"accountId":"HIDDEN"}}'
echo '{"type":"result","is_error":false,"result":"done"}'
"#).unwrap();
    c.call("spawn",json!({"agents":[{"name":"worker","backend":"claude","model":"lake","effort":"high","task":"check"}]}));
    let answer = c.wait_with_alarm("wait", "worker", Value::Null, "quota");
    assert_eq!(answer["result"], "done");
    assert_eq!(answer["quota_warning"]["backend"], "claude", "{answer}");
    let models = c.call("models", json!({}));
    let quota = &models["claude"]["quota"];
    assert_eq!(quota["status"], "ok");
    assert_eq!(quota["windows"][0]["resets_at_ms"], 4102444800000_u64);
    assert!(quota["age_seconds"].is_u64());
    assert!(!models.to_string().contains("HIDDEN") && !answer.to_string().contains("HIDDEN"));
    for response in [
        c.wait_with_alarm("wait", "worker", Value::Null, "quota"),
        c.call("send", json!({"name":"worker","message":"again"})),
        c.wait_with_alarm("wait", "worker", Value::Null, "quota"),
    ] {
        assert!(response.get("quota_warning").is_none(), "{response}");
    }
}

#[test]
fn quota_warning_ignores_expired_windows_and_returns_after_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.call(
        "spawn",
        json!({"agents":[{"name":"worker","backend":"claude","model":"lake","effort":"high"}]}),
    );
    for (used, reset, state, warn) in [
        (0.99, 1, "stale", false),
        (0.99, 4102444800_u64, "ok", true),
        (0.98, 4102444800, "ok", false),
        (0.10, 4102444800, "ok", false),
        (0.99, 4102444800, "ok", true),
    ] {
        let event = json!({"type":"rate_limit_event","rate_limit_info":{
            "rateLimitType":"five_hour","status":"allowed","utilization":used,"resetsAt":reset
        }});
        fs::write(
            d.join("claude"),
            format!(
                r#"#!/bin/sh
echo '{{"type":"system","subtype":"init","session_id":"fixture"}}'
echo '{event}'
echo '{{"type":"result","is_error":false,"result":"done"}}'
"#
            ),
        )
        .unwrap();
        let sent = c.call("send", json!({"name":"worker","message":"check"}));
        assert!(sent.get("quota_warning").is_none());
        let reply = c.wait_with_alarm("wait", "worker", Value::Null, "quota");
        assert_eq!(reply["status"], "done");
        assert_eq!(reply.get("quota_warning").is_some(), warn, "{reply}");
        assert_eq!(
            c.call("models", json!({}))["claude"]["quota"]["status"],
            state
        );
    }
}

impl Client {
    fn ack_restored(&mut self) {
        let page = self.event_page(json!({}));
        let rows = page["events"].as_array().unwrap();
        assert!(
            rows.iter()
                .all(|e| matches!(e["kind"].as_str(), Some("interrupted" | "question"))),
            "{page}"
        );
        let ids: Vec<_> = rows.iter().map(|e| &e["id"]).collect();
        self.call("wait", json!({"name":rows[0]["agent"],"ack":ids}));
    }
    fn event_page(&mut self, args: Value) -> Value {
        self.send(58, "tools/call", json!({"name":"wait","arguments":args}));
        let reply = self.read();
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        serde_json::from_str(result["content"][1]["text"].as_str().expect("event page")).unwrap()
    }
}

#[test]
fn events_interrupt_another_agent_survive_resume_and_do_not_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("alarms");
    fs::write(d.join("pi"), r#"#!/bin/sh
cat >/dev/null
echo '{"type":"session","id":"worker"}'
for i in 1 2 3 4; do
  echo '{"type":"tool_execution_start","toolCallId":"'$i'","toolName":"read","args":{"path":"secret-path"}}'
done
exec sleep 15
"#).unwrap();
    fs::write(
        d.join("fixture"),
        r#"#!/bin/sh
case "$(tail -1)" in
 hold) exec sleep 15 ;;
 fail) exit 1 ;;
 ask) echo '{"parley":1,"confirm":"private question?"}' ;;
esac
"#,
    )
    .unwrap();
    let mut roles = vec![];
    for (name, task) in [("A", "hold"), ("B", "fail"), ("C", "ask")] {
        let mut p = profile(name);
        p["task"] = json!(task);
        roles.push(p);
    }
    roles.push(
        json!({"name":"D","backend":"pi","model":"sample/local","effort":"high","task":"repeat"}),
    );
    c.call("spawn", json!({"agents":roles}));
    until(|| {
        let rows = c.call("list", json!({}));
        let a = &rows["agents"];
        a[1]["status"] == "failed" && a[2]["question"] == true && a[3]["repeats"] == 4
    });
    let page = c.event_page(json!({"name":"A"}));
    let events = page["events"].as_array().unwrap();
    assert_eq!(events.len(), 3, "{page}");
    assert!(
        !page.to_string().contains("secret-path") && !page.to_string().contains("private question")
    );
    for (agent, kind) in [("B", "error"), ("C", "question"), ("D", "loop")] {
        assert!(
            events
                .iter()
                .any(|e| e["agent"] == agent && e["kind"] == kind),
            "{page}"
        );
    }
    drop(c);
    let mut c = fixture(d);
    let restored = c.bind("alarms");
    assert_eq!(restored["agents"][0]["status"], "paused");
    assert_eq!(restored["agents"][3]["status"], "paused");
    let again = c.event_page(json!({}));
    let all = again["events"].as_array().unwrap();
    assert_eq!(&all[..3], events);
    assert_eq!(all.len(), 5);
    assert!(all[3..].iter().all(|e| e["code"] == "session_interrupted"));
    let ids: Vec<_> = all.iter().map(|e| &e["id"]).collect();
    for _ in 0..2 {
        assert_eq!(c.call("wait", json!({"ack":ids}))["status"], "idle");
    }
    drop(c);
    let mut c = fixture(d);
    c.bind("alarms");
    let reopened = c.event_page(json!({}));
    assert_eq!(reopened["events"].as_array().unwrap().len(), 1);
    assert_eq!(reopened["events"][0]["kind"], "question");
    assert_eq!(
        c.call("wait", json!({"name":"C"}))["result"],
        "private question?"
    );
    assert_eq!(c.call("wait", json!({}))["status"], "idle");
}

#[test]
fn events_snapshot_failure_keeps_spawn_question_and_unacknowledged_alarm() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("fault");
    let teams = d.join(".local/state/parley/teams");
    fs::rename(&teams, d.join("backup")).unwrap();
    let mut p = profile("ask");
    p["task"] = json!("question");
    c.call("spawn", json!({"agents":[p]}));
    until(|| c.call("list", json!({}))["agents"][0]["question"] == true);
    let page = c.event_page(json!({}));
    assert_eq!(page["events"][0]["kind"], "save_error");
    assert_eq!(page["events"].as_array().unwrap().len(), 2);
    c.reject("wait", json!({"ack":[1,2]}));
    assert_eq!(c.event_page(json!({})), page);
    assert_eq!(c.call("wait", json!({"name":"ask"}))["question"], true);
    assert_eq!(c.event_page(json!({})), page);
    fs::rename(d.join("backup"), &teams).unwrap();
    c.call("update", json!({"max_depth":3}));
    let saved: Value =
        serde_json::from_slice(&fs::read(teams.join("fault.json")).unwrap()).unwrap();
    assert_eq!(saved["jobs"][0]["question"]["seen"], true);
    assert_eq!(saved["events"]["pending"].as_array().unwrap().len(), 2);
    assert_eq!(c.call("wait", json!({"ack":[1,2]}))["status"], "idle");
}

#[test]
fn events_stop_restored_child_never_starts_its_parent() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    drop(waiting_team(d));
    let mut c = fixture(d);
    c.bind("waiting");
    c.call("stop", json!({"name":"slow"}));
    let rows = c.call("list", json!({}));
    assert_eq!(rows["agents"][0]["status"], "paused");
    assert_eq!(rows["agents"][2]["status"], "stopped");
    assert!(
        !fs::read_to_string(d.join("parent.last"))
            .unwrap()
            .contains("Child results")
    );
}

#[test]
fn events_missing_adapter_disables_only_its_role_once() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("adapter");
    c.call("spawn",json!({"agents":[profile("custom"),{"name":"ok","backend":"codex","model":"test-gpt","effort":"high"}]}));
    drop(c);
    fs::remove_file(d.join(".config/parley/adapters.json")).unwrap();
    let mut c = Client::new(d);
    c.bind("adapter");
    let page = c.event_page(json!({}));
    assert_eq!(page["events"][0]["code"], "missing_adapter");
    for flags in [
        json!({}),
        json!({"restart":false}),
        json!({"clear_memory":false}),
    ] {
        let mut args = json!({"name":"custom","group":"  offline "});
        args.as_object_mut()
            .unwrap()
            .extend(flags.as_object().unwrap().clone());
        let updated = c.call("update", args);
        assert_eq!(updated["group"], "offline");
        assert_eq!(updated["code"], "missing_adapter");
        assert!(updated["next"].is_null());
    }
    c.reject("update", json!({"name":"custom","group":"bad\nname"}));
    c.reject(
        "update",
        json!({"name":"custom","group":"ok","restart":true}),
    );
    c.reject("send", json!({"name":"custom","message":"no"}));
    assert_eq!(c.call("wait", json!({"ack":[1]}))["status"], "idle");
    drop(c);
    let mut c = Client::new(d);
    assert_eq!(c.bind("adapter")["agents"][0]["group"], "offline");
    assert_eq!(c.call("wait", json!({}))["status"], "idle");
    c.call("send", json!({"name":"ok","message":"yes"}));
    assert_eq!(c.call("wait", json!({"name":"ok"}))["result"], "codex ok");
}

#[test]
fn events_migrate_open_questions_from_both_releases() {
    for data in [
        include_str!("fixtures/0.18.1/team.json"),
        include_str!("fixtures/0.19.0/team.json"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut c = Client::new(d);
        let teams = d.join(".local/state/parley/teams");
        fs::create_dir_all(&teams).unwrap();
        fs::set_permissions(&teams, fs::Permissions::from_mode(0o700)).unwrap();
        let mut old: Value = serde_json::from_str(data).unwrap();
        old["cwd"] = json!(d.canonicalize().unwrap());
        fs::write(teams.join("compatthread.json"), old.to_string()).unwrap();
        fs::set_permissions(
            teams.join("compatthread.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        c.bind("compatthread");
        let page = c.event_page(json!({}));
        assert_eq!(page["events"].as_array().unwrap().len(), 1);
        assert_eq!(page["events"][0]["code"], "confirmation_required");
        drop(c);
        let mut c = Client::new(d);
        c.bind("compatthread");
        assert_eq!(c.event_page(json!({})), page);
    }
}

#[test]
fn events_history_is_bounded_and_survives_reuse_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("turns");
    c.call("spawn", json!({"agents":[profile("role")]}));
    for _ in 0..21 {
        c.call("send", json!({"name":"role","message":"hello"}));
    }
    until(|| c.call("list", json!({}))["agents"][0]["status"] == "done");
    let first = c.call("wait", json!({"name":"role"}));
    assert_eq!(first["turn"], 1);
    drop(c);
    let mut c = fixture(d);
    c.bind("turns");
    let history = c.call(
        "inspect",
        json!({"name":"role","section":"turns","limit":20}),
    );
    let items = history["items"].as_array().unwrap();
    assert_eq!(items.len(), 20);
    assert_eq!(items[0]["turn"], 21);
    assert_eq!(items[19]["turn"], 2);
    let page = c.event_page(json!({}));
    assert_eq!(page["remaining"], 10);
    assert_eq!(page["events"][0]["turn"], 2);
    c.reject("remove", json!({"name":"role"}));
    c.call("remove", json!({"name":"role","force":true}));
    let mut p = profile("role");
    p["task"] = json!("forbidden");
    c.call("spawn", json!({"agents":[p]}));
    let failed = c.call("wait", json!({"name":"role"}));
    assert_eq!(failed["turn"], 22);
    assert_eq!(failed["code"], "invalid_action");
    assert_eq!(c.event_page(json!({})), page);
}

#[test]
fn events_denial_is_separate_from_completion_and_acked_only_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    fs::write(
        d.join("claude"),
        r#"#!/bin/sh
echo '{"type":"system","subtype":"init","session_id":"fixture"}'
echo '{"type":"result","permission_denials":[{},{}],"result":"ok"}'
echo '{"type":"result","permission_denials":[{}],"result":"ok"}'
"#,
    )
    .unwrap();
    c.call(
        "spawn_agent",
        json!({"name":"reader","backend":"claude","model":"sonnet","effort":"high","task":"work"}),
    );
    until(|| c.call("list", json!({}))["agents"][0]["status"] == "done");
    let page = c.event_page(json!({}));
    assert_eq!(page["events"].as_array().unwrap().len(), 2);
    assert_eq!(page["events"][0]["kind"], "permission_denied");
    assert_eq!(page["events"][1]["kind"], "result");
    assert_eq!(c.call("wait", json!({"name":"reader"}))["result"], "ok");
    let alarm = c.event_page(json!({}));
    assert_eq!(alarm["events"], json!([page["events"][0]]));
    assert_eq!(c.call("wait", json!({"ack":[1]}))["status"], "idle");
}

#[test]
fn events_changing_backend_clears_missing_adapter_code() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("custom");
    c.call("spawn", json!({"agents":[profile("role")]}));
    drop(c);
    fs::remove_file(d.join(".config/parley/adapters.json")).unwrap();
    let mut c = Client::new(d);
    assert_eq!(c.bind("custom")["agents"][0]["code"], "missing_adapter");
    c.call(
        "update",
        json!({"name":"role","backend":"codex","model":"test-gpt","effort":"high"}),
    );
    let row = &c.call("list", json!({}))["agents"][0];
    assert!(row["code"].is_null(), "{row}");
}

#[test]
fn events_missing_cli_survives_role_update_until_program_returns() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("missing");
    c.call("spawn", json!({"agents":[profile("reader")]}));
    drop(c);
    fs::rename(d.join("fixture"), d.join("absent")).unwrap();
    let mut c = Client::new(d);
    assert_eq!(c.bind("missing")["agents"][0]["code"], "missing_cli");
    c.call("wait", json!({"ack":[1]}));
    let change = c.call("update", json!({"name":"reader","role":"new"}));
    assert_eq!(change["code"], "missing_cli", "{change}");
    c.reject("send", json!({"name":"reader","message":"not ready"}));
    drop(c);
    let mut c = Client::new(d);
    assert_eq!(c.bind("missing")["agents"][0]["role"], "new");
    assert_eq!(c.call("wait", json!({}))["status"], "idle");
    fs::rename(d.join("absent"), d.join("fixture")).unwrap();
    let ready = c.call("update", json!({"name":"reader","role":"ready"}));
    assert!(ready["code"].is_null() && ready["unavailable"].is_null());
    c.call("send", json!({"name":"reader","message":"ok"}));
    assert_eq!(c.call("wait", json!({"name":"reader"}))["status"], "done");
}

#[test]
fn events_stopping_restored_branch_keeps_root_paused() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("block-leaf"), "").unwrap();
    let mut c = fixture(d);
    c.bind("three");
    let mut root = profile("chief");
    root["task"] = json!("delegate");
    root["delegate"] = json!(true);
    c.call("spawn", json!({"agents":[root]}));
    until(|| d.join("leaf.flags").exists());
    drop(c);
    let mut c = fixture(d);
    let state = c.bind("three");
    assert_eq!(state["agents"][2]["status"], "paused");
    c.ack_restored();
    c.call("stop", json!({"name":"branch","recursive":true}));
    let list = c.call("list", json!({}));
    assert_eq!(list["agents"][0]["status"], "paused", "{list}");
    assert_eq!(list["agents"][1]["status"], "stopped");
    assert_eq!(list["agents"][2]["status"], "stopped");
    assert!(
        !fs::read_to_string(d.join("chief.last"))
            .unwrap()
            .contains("Child results")
    );
    c.call("send", json!({"name":"chief","resume_pending":true}));
    assert_eq!(c.call("wait", json!({"name":"chief"}))["status"], "done");
}

#[test]
fn answering_a_child_read_before_its_alarm_keeps_only_the_parent_question() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = waiting_team(d);
    c.call("send", json!({"name":"kid","message":"later"}));
    asked(&c.call("wait", json!({"name":"kid"})), 1);
    // The parent synthesizes both reports only after the slow sibling finishes.
    fs::write(d.join("release"), "").unwrap();
    let before = c.event_page(json!({}));
    assert_eq!(before["events"].as_array().unwrap().len(), 2, "{before}");
    let answer = c.call("send", json!({"name":"kid","message":"hold"}));
    assert_eq!(answer["status"], "running");
    let after = c.event_page(json!({}));
    assert_eq!(after["events"].as_array().unwrap().len(), 1, "{after}");
    assert_eq!(after["events"][0]["agent"], "parent");
    assert_eq!(after["events"][0]["kind"], "question");
}

#[test]
fn closing_a_restored_question_clears_its_alarm_without_rereading() {
    for action in ["send", "stop", "remove"] {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut c = fixture(d);
        c.bind("seen");
        let mut a = profile("reader");
        a["task"] = json!("question");
        c.call("spawn", json!({"agents":[a]}));
        asked(&c.call("wait", json!({"name":"reader"})), 0);
        drop(c);
        let mut c = fixture(d);
        c.bind("seen");
        let page = c.event_page(json!({}));
        assert_eq!(page["events"][0]["kind"], "question");
        if action == "send" {
            c.call("send", json!({"name":"reader","message":"answer"}));
            let reply = c.call("wait", json!({"name":"reader"}));
            assert_eq!(reply["result"], "response-reader", "{reply}");
        } else if action == "remove" {
            c.reject("remove", json!({"name":"reader"}));
            c.call("remove", json!({"name":"reader","force":true}));
        } else {
            c.call(action, json!({"name":"reader"}));
        }
        assert_eq!(c.call("wait", json!({}))["status"], "idle", "{action}");
    }
}

#[test]
fn events_restored_child_question_stays_with_its_parent() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    drop(waiting_team(d));
    let mut c = fixture(d);
    c.bind("waiting");
    let page = c.event_page(json!({}));
    assert_eq!(page["events"].as_array().unwrap().len(), 1, "{page}");
    assert_eq!(page["events"][0]["agent"], "slow");
    c.ack_restored();
    let idle = c.call("wait", json!({}));
    assert_eq!(idle["status"], "idle");
    assert_eq!(idle["paused"], json!(["slow"]));
    c.call("stop", json!({"name":"slow"}));
    drop(c);
    // The parent's current turn has now moved to its inbox.
    let mut c = fixture(d);
    assert_eq!(c.bind("waiting")["agents"][0]["status"], "paused");
    assert_eq!(c.call("wait", json!({}))["status"], "idle");
    c.call("send", json!({"name":"parent","resume_pending":true}));
    assert_eq!(c.call("wait", json!({"name":"parent"}))["question"], true);
}

#[test]
fn events_coordinator_actions_do_not_emit_worker_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("actions");
    let mut a = profile("active");
    a["task"] = json!("hold");
    let mut b = a.clone();
    b["name"] = json!("removed");
    c.call("spawn", json!({"agents":[a,b]}));
    let restarted = c.call("update", json!({"name":"active","restart":true}));
    assert_eq!(restarted["status"], "running");
    c.reject("remove", json!({"name":"removed"}));
    c.call("remove", json!({"name":"removed","force":true}));
    c.call("stop", json!({"name":"active"}));
    assert_eq!(c.call("wait", json!({}))["status"], "idle");
    let saved: Value = serde_json::from_slice(
        &fs::read(d.join(".local/state/parley/teams/actions.json")).unwrap(),
    )
    .unwrap();
    assert!(saved["events"].get("next_id").is_none());
    assert_eq!(saved["events"]["next_turn"], 4);
    drop(c);
    let mut c = fixture(d);
    c.bind("actions");
    let history = c.call("inspect", json!({"name":"active","section":"turns"}));
    let turns = history["items"].as_array().unwrap();
    assert_eq!(turns.len(), 2, "{history}");
    for (row, turn, status) in [(&turns[0], 3, "stopped"), (&turns[1], 1, "restarted")] {
        assert_eq!(row["turn"], turn);
        assert_eq!(row["status"], status);
        assert_eq!(row["code"], status);
        assert!(row["duration_ms"].is_u64());
    }
}

#[test]
fn events_restore_uses_no_turn_for_queued_work() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("rights");
    c.call("update", json!({"max_parallel":2}));
    c.call("spawn",json!({"agents":[{"name":"later","backend":"codex","model":"test-gpt","effort":"high","task":"first"}]}));
    assert_eq!(c.call("wait", json!({"name":"later"}))["turn"], 1);
    let running = c.call("spawn",json!({"agents":[
        {"name":"write","backend":"codex","model":"test-gpt","effort":"high","task":"watch"},
        {"name":"ephemeral","backend":"pi","model":"sample/local","effort":"high","task":"block","persistent":false}
    ]}));
    assert_eq!(running[0]["permissions"], "workspace-write");
    assert_eq!(running[1]["status"], "running");
    assert_eq!(
        c.call("send", json!({"name":"later","message":"next"}))["status"],
        "queued"
    );
    drop(c);
    let mut c = Client::new(d);
    let list = c.bind("rights");
    assert_eq!(list["agents"][2]["status"], "idle");
    let page = c.event_page(json!({}));
    let rows = page["events"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{page}");
    for (name, turn, changed) in [("write", 2, true), ("later", 0, false)] {
        let e = rows.iter().find(|e| e["agent"] == name).unwrap();
        assert_eq!(e["kind"], "interrupted");
        assert_eq!(e["turn"], turn, "{e}");
        assert_eq!(e["may_have_changed_files"], changed, "{e}");
    }
}

fn remove_fixture_write_args(d: &Path) {
    let path = d.join(".config/parley/adapters.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    data["fixture"]
        .as_object_mut()
        .unwrap()
        .remove("write_args");
    fs::write(&path, data.to_string()).unwrap();
}

#[test]
fn an_adapter_without_write_arguments_keeps_reading() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("edits");
    c.call("spawn", json!({"agents":[profile("a")]}));
    drop(c);
    remove_fixture_write_args(d);
    let mut c = Client::new(d);
    let list = c.bind("edits");
    assert!(list["agents"][0]["code"].is_null(), "{list}");
    assert_eq!(list["agents"][0]["permissions"], "read-only");
    assert_eq!(c.call("models", json!({}))["fixture"]["write"], false);
    c.call("send", json!({"name":"a","message":"read"}));
    assert_eq!(c.call("wait", json!({"name":"a"}))["status"], "done");
    let flags = fs::read_to_string(d.join("a.flags")).unwrap();
    assert!(flags.starts_with("read\n"), "{flags}");
    // The manager is not read-only, so the prompt must not say so.
    let prompt = fs::read_to_string(d.join("a.last")).unwrap();
    assert!(prompt.contains("This task is read-only."), "{prompt}");
}

#[test]
fn events_unacknowledged_alarm_survives_server_sigkill() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("crash");
    let mut a = profile("reader");
    a["task"] = json!("question");
    c.call("spawn", json!({"agents":[a]}));
    let before = c.event_page(json!({}));
    assert_eq!(before["events"][0]["kind"], "question");
    c.child.kill().unwrap();
    c.killed = true;
    drop(c);
    let mut c = fixture(d);
    c.bind("crash");
    assert_eq!(c.event_page(json!({})), before);
    assert_eq!(
        c.call("wait", json!({"name":"reader"}))["result"],
        "Use option A?"
    );
    assert_eq!(c.call("wait", json!({}))["status"], "idle");
}

#[test]
fn grok_matrix_catalog_and_turns() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = grok::Server::new(d);
    let entry = &c.call("models", json!({}))["grok"];
    assert_eq!(entry["without_effort"], json!(["grok-4.7"]));
    assert_eq!(entry["models"][1]["available"], false);
    let task = "Zażółć\n\ndrugi wiersz";
    let profile = json!({"backend":"grok","name":"g","model":"grok-4.7","task":task});
    for (field, value) in [
        ("model", "default"),
        ("model", "experimental"),
        ("effort", "high"),
    ] {
        let mut bad = profile.clone();
        bad[field] = json!(value);
        c.reject("spawn", json!({"agents":[bad]}));
    }
    assert!(!d.join("turns").exists());
    c.call("spawn", json!({"agents":[profile]}));
    let first = c.call("wait", json!({"name":"g"}));
    assert_eq!(first["result"], "ok", "{first}");
    assert_eq!(first["turn_usage"]["total"], 13);
    let id = first["session_id"].as_str().unwrap();
    assert_eq!(id.len(), 36);
    let args = || fs::read_to_string(d.join("grok.args")).unwrap();
    assert!(args().contains(&format!("-s\n{id}\n")));
    assert!(!args().contains(task));
    let input = fs::read_to_string(d.join("grok.in")).unwrap();
    assert!(input.ends_with(task));
    assert!(input.contains("Return your answer to the coordinator"));
    assert!(!input.contains("parley_team") && !input.contains("Parley manager"));
    assert!(!args().contains("team serve") && !args().contains("--rules"));
    c.call("update", json!({"name":"g","role":"test"}));
    c.call("send", json!({"name":"g","message":"kolejna"}));
    let next = c.call("wait", json!({"name":"g"}));
    assert_eq!(next["session_id"], id);
    assert_eq!(next["usage"]["total"], 26);
    assert_eq!(next["turn_usage"]["total"], 13);
    assert!(args().contains(&format!("-r\n{id}\n")));
    assert!(
        !fs::read_to_string(d.join("grok.in"))
            .unwrap()
            .contains(task)
    );
    assert_eq!(
        c.call("list", json!({"name":"g"}))["agents"][0]["role"],
        "test"
    );
    c.call("remove", json!({"name":"g"}));
    assert_eq!(c.call("list", json!({}))["agents"], json!([]));
}

fn grok_client(d: &Path) -> Client {
    let mut cmd = grok::command(d);
    cmd.args(["team", "serve"]);
    Client::start(cmd)
}

#[test]
fn grok_matrix_first_choice_reads_the_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    grok::install(d);
    fs::copy(d.join("grok"), d.join("codex")).unwrap();
    let forget = || fs::remove_dir_all(d.join(".local/state/parley/catalog")).unwrap();
    let calls = || {
        let calls = fs::read_to_string(d.join("models.calls")).unwrap();
        calls.lines().count()
    };
    let g = |name: &str| json!({"name":name,"backend":"grok","model":"grok-4.7"});
    let mut c = grok_client(d);
    c.bind("first");
    c.send(1, "tools/list", json!({}));
    let list = c.read();
    let tools = list["result"]["tools"].as_array().unwrap();
    let spawn = tools.iter().find(|t| t["name"] == "spawn").unwrap();
    let choices = spawn["inputSchema"]["properties"]["agents"]["items"]["anyOf"].to_string();
    assert!(choices.contains("grok-4.7"), "{choices}");
    assert!(!d.join("models.calls").exists());
    let mut first = g("g");
    first["task"] = json!("check");
    c.call("spawn", json!({"agents":[first]}));
    assert_eq!(c.call("wait", json!({"name":"g"}))["result"], "ok");
    assert_eq!(calls(), 1);
    c.call("remove", json!({"name":"g"}));

    forget();
    let codex = json!({"name":"c","backend":"codex","model":"x","effort":"high"});
    c.call(
        "set_team",
        json!({"replace":[],"shared_role":"check","agents":[g("g"),codex]}),
    );
    assert_eq!(calls(), 2);
    forget();
    c.call("update", g("c"));
    assert_eq!(calls(), 3);
    drop(c);

    // The saved team starts its first turn without any catalog.
    forget();
    let mut c = grok_client(d);
    c.bind("first");
    assert_eq!(calls(), 3);
    c.call("send", json!({"name":"g","message":"check"}));
    assert_eq!(c.call("wait", json!({"name":"g"}))["result"], "ok");
    assert_eq!(calls(), 4);
}

#[test]
fn grok_matrix_refused_choice_names_the_cause() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    grok::install(d);
    let mut c = grok_client(d);
    let mut refused = |cause: &str| {
        let agent = json!({"name":"g","backend":"grok","model":"grok-4.7","task":"check"});
        c.send(
            1,
            "tools/call",
            json!({"name":"spawn","arguments":{"agents":[agent]}}),
        );
        let reply = c.read();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(cause), "{text}");
        assert!(!text.to_lowercase().contains("call models"), "{text}");
    };
    for (state, cause) in [
        ("logged-out", "brak logowania Groka"),
        ("hanging", "Grok nie odpowiedział w ciągu 5 s."),
    ] {
        fs::write(d.join(state), "").unwrap();
        refused(cause);
        fs::remove_file(d.join(state)).unwrap();
    }
    fs::rename(d.join("grok"), d.join("gone")).unwrap();
    refused("brak programu grok");
    fs::write(d.join("legacy"), "").unwrap();
    fs::copy(d.join("gone"), d.join("grok")).unwrap();
    refused("Parley wymaga Grok Build 2.x [unified].");
    assert!(!d.join("turns").exists());
}

#[test]
fn grok_matrix_unsupported_version_never_starts_an_agent() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    grok::install(d);
    fs::write(
        d.join("grok"),
        r#"#!/bin/sh
if test "$*" = --version; then echo 'grok 1.0.0'; exit; fi
echo "$*" >> "$HOME/unexpected"
exit 1
"#,
    )
    .unwrap();
    let other = d.join("other");
    fs::create_dir(&other).unwrap();
    let start_in = |dir: &Path| {
        let mut cmd = grok::command(d);
        grok::Server::start(cmd.args(["team", "serve"]).current_dir(dir))
    };
    let start = || start_in(d);
    // Later processes get the answer of the first one, also in another project.
    for dir in [d, d, &other] {
        let entry = &start_in(dir).call("models", json!({}))["grok"];
        assert_eq!(entry["installed"], true);
        assert_eq!(entry["available"], false);
        assert_eq!(entry["reason"], "unsupported_version");
    }
    let mut c = start();
    c.reject(
        "spawn",
        json!({"agents":[{"name":"g","backend":"grok","model":"grok-4.7","task":"check"}]}),
    );
    drop(c);
    assert!(!d.join("unexpected").exists());
}
