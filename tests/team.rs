//! Exercise the real stdio endpoint without a login or model calls.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::{fs, path::Path};

fn command(dir: &Path) -> Command {
    let pi = dir.join("pi");
    fs::write(
        &pi,
        r#"#!/bin/sh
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
     echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}' ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&pi, fs::Permissions::from_mode(0o700)).unwrap();
    fs::copy(&pi, dir.join("claude")).unwrap();
    let codex = dir.join("codex");
    fs::write(&codex,r#"#!/bin/sh
printf '%s\n' "$@" > "$0.args"
cat > "$0.in"
echo '{"type":"thread.started","thread_id":"test"}'
echo '{"type":"turn.started"}'
echo '{"type":"item.started","item":{"type":"command_execution","command":"/bin/zsh -lc rg secret"}}'
if grep -q watch "$0.in"; then exec sleep 15; fi
echo '{"type":"item.completed","item":{"type":"agent_message","text":"codex ok"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":1000,"output_tokens":123,"cached_input_tokens":200}}'
"#).unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
    let agy = dir.join("agy");
    fs::write(
        &agy,
        r#"#!/bin/sh
printf '%s\n' "$@" > "$0.args"
pwd > "$0.cwd"
cat > "$0.in"
echo '{"event":"init","conversation_id":"agy-native","init":{"model":"gemini-4-neon-high"}}'
echo '{"event":"step_update","step_update":{"text":"hidden"}}'
if grep -q FAIL_TASK "$0.in"; then
  echo '{"event":"result","result":{"status":"ERROR","error":"model unavailable"}}'
else
  echo '{"event":"result","result":{"status":"SUCCESS","response":"agy ok"}}'
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&agy, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        dir.join("settings.json"),
        r#"{"defaultProvider":"lmstudio","defaultModel":"sample/local"}"#,
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.arg("team")
        .current_dir(dir)
        .env("HOME", dir)
        .env("PI_CODING_AGENT_DIR", dir)
        .env("PATH", format!("{}:/bin:/usr/bin", dir.display()));
    cmd
}

struct Client {
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Client {
    fn new(dir: &Path) -> Self {
        Self::serve(dir, &[])
    }
    fn serve(dir: &Path, args: &[&str]) -> Self {
        let mut cmd = command(dir);
        cmd.arg("serve").args(args);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self { child, out }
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
}
impl Drop for Client {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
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
            {"name":"client","backend":"codex","task":"check"},
            {"name":"reviewer","role":"Review","task":"check"}
        ]}),
    );
    assert_eq!(c.call("list", json!({}))["agents"], json!([]));
    c.reject("spawn_agent", json!({"name":"unspecified","task":"check"}));
    let jobs = c.call(
        "spawn",
        json!({"agents":[
            {"name":"client","backend":"codex"},
            {"name":"reviewer","backend":"claude"},
            {"name":"local","backend":"pi"}
        ]}),
    );
    assert_eq!(jobs[0]["backend"], "codex");
    assert_eq!(jobs[1]["backend"], "claude");
    assert!(jobs[0]["model"].is_null() && jobs[1]["model"].is_null());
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
    assert_eq!(c.read()["result"]["tools"].as_array().unwrap().len(), 10);
    for name in ["one", "two"] {
        let job = c.call(
            "spawn_agent",
            json!({"backend":"pi","name":name,"task":"block"}),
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
        json!({"backend":"pi","name":"review","task":"$(touch unexpected)","effort":"high"}),
    );
    assert_eq!(job["backend"], "pi");
    let result = c.call("wait_agent", json!({"name":"review"}));
    assert_eq!(result["status"], "done");
    assert_eq!(result["result"], "ok");
    let args = fs::read_to_string(d.path().join("pi.args")).unwrap();
    assert!(args.contains("--provider\nlmstudio\n--model\nsample/local\n--thinking\nhigh"));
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
            json!({"name":"spawn_agent","arguments":{"backend":backend,"name":"bad","task":"x"}}),
        );
        assert_eq!(c.read()["result"]["isError"], true);
    }
    c.call(
        "spawn_agent",
        json!({"backend":"pi","name":"one","task":"error"}),
    );
    let result = c.call("wait_agent", json!({"name":"one"}));
    assert_eq!(result["status"], "failed");
    assert!(result["result"].as_str().unwrap().contains("test failure"));
    c.send(
        1,
        "tools/call",
        json!({"name":"spawn_agent","arguments":{"backend":"pi","name":"one","task":"again"}}),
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
    assert!(args.contains("Read,Grep,Glob,Edit,Write\n--model\nsonnet\n--effort\nhigh"));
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
    let output = Command::new(env!("CARGO_BIN_EXE_parley"))
        .args(["monitor", "--local", "--once"])
        .env("HOME", dir)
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
        json!({"backend":"pi","name":"mapa","task":"watch \u{1b}[2J"}),
    );
    c.call(
        "spawn_agent",
        json!({"backend":"pi","name":"testy","task":"block"}),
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
    let progress = c.call("list", json!({}));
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
        {"name":"przeplyw","role":"Analiza logiki","backend":"claude","model":"claude-opus-5-6","effort":"high"},
        {"name":"ux","role":"Projektant UX","backend":"agy","model":"neon","effort":"medium"},
        {"name":"lokalny","role":"Korekta","backend":"pi","effort":"off"}
    ]}));
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .all(|v| v["status"] == "idle" && v["pid"].is_null())
    );
    assert_eq!(list[2]["model"], "gemini-4-neon-medium");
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
        "claude-opus-5-6",
        "gemini-4-neon-medium",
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
    assert!(args.contains(
        "exec\n--json\n--disable\nmulti_agent\n--disable\nmulti_agent_v2\n--sandbox\nworkspace-write"
    ));
    assert!(args.contains("--model\ntest-gpt\n--effort\nxhigh\nresume\ntest\n-"));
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
        {"name":"x","backend":"agy","role":"Styl","model":"neon","task":"check","include_diff":true},
        {"name":"y","backend":"claude","role":"Testy","model":"sonnet","task":"check"},
        {"name":"z","backend":"codex","role":"Interfejs","task":"check","include_diff":true}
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
    assert!(args.contains("--model\ngemini-4-neon-high"));
    assert!(args.contains("--sandbox") && args.contains("command(*)"));
    assert!(!args.contains("write_file(*)"));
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
        json!({"backend":"pi","name":"b","effort":"bogus"}),
        json!({"name":"b","backend":"agy","model":"neon","effort":"max"}),
        json!({"name":"b","backend":"codex","model":"--help"}),
        json!({"backend":"pi","name":"b","role":"a\nb"}),
        json!({"backend":"pi","name":"a"}),
    ] {
        c.send(
            1,
            "tools/call",
            json!({"name":"spawn_agents","arguments":{"agents":[{"backend":"pi","name":"a","task":"block"},bad]}}),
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
            !Command::new(env!("CARGO_BIN_EXE_parley"))
                .current_dir(d)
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
            {"name":"mapa","backend":"agy","task":"check"},
            {"name":"kod","backend":"pi","task":"check"}
        ]}),
    );
    assert_eq!(jobs[0]["status"], "failed");
    assert_eq!(
        c.call("wait_agent", json!({"name":"kod"}))["status"],
        "done"
    );
    let tree = snapshot(dir.path());
    assert!(
        tree.contains("mapa") && tree.contains("błąd") && tree.contains("gotowe"),
        "{tree}"
    );
}

impl Client {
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
think"*) echo leaf-report;;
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
child-question"*) echo '{"parley":1,"confirm":"Use option A?"}';;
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
    let mut a = profile("writer");
    a["task"] = json!("first-secret");
    c.call("spawn", json!({"agents":[a]}));
    assert_eq!(
        c.call("wait", json!({"name":"writer"}))["result"],
        "response-writer"
    );
    c.call("update",json!({"name":"writer","permissions":"workspace-write","role":"Author","model":"second","effort":"fast"}));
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
    assert!(saved.contains("workspace-write"));
    // Older versions could save this value.
    fs::write(&path, saved.replace("workspace-write", "ask")).unwrap();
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
        "a saved ask role can edit"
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
    let input = fs::read_to_string(d.join("receiver.last")).unwrap();
    assert!(input.contains("one") && input.contains("two"), "{input}");
}

#[test]
fn permissions_map_to_cli_flags_and_default_to_workspace_write() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    for (backend, read, write) in [
        ("pi", "read,grep,find,ls\n", "read,grep,find,ls,edit,write"),
        (
            "codex",
            "--sandbox\nread-only",
            "--sandbox\nworkspace-write",
        ),
        ("agy", "--mode\nplan", "--mode\naccept-edits"),
        (
            "claude",
            "dontAsk\n--tools\nRead,Grep,Glob",
            "acceptEdits\n--tools\nRead,Grep,Glob,Edit,Write",
        ),
    ] {
        let job = c.call(
            "spawn",
            json!({"agents":[{"name":backend,"backend":backend,"task":"check"}]}),
        );
        assert_eq!(job[0]["permissions"], "workspace-write");
        c.call("wait", json!({"name":backend}));
        let flags = || fs::read_to_string(d.join(format!("{backend}.args"))).unwrap();
        assert!(flags().contains(write), "{backend}");
        assert!(!flags().contains("dangerously"));
        for (access, expected) in [("read-only", read), ("workspace-write", write)] {
            let settings = c.call("update", json!({"team_permissions":access}));
            assert_eq!(settings["team_permissions"], access);
            c.call("send", json!({"name":backend,"message":"check"}));
            c.call("wait", json!({"name":backend}));
            assert!(flags().contains(expected), "{backend} {access}");
        }
    }
}

#[test]
fn depth_and_outgoing_permissions_are_checked_before_start() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.call("update", json!({"max_depth":1}));
    let mut a = profile("chief");
    a["delegate"] = json!(true);
    a["task"] = json!("delegate");
    a["permissions"] = json!("read-only");
    let b = profile("receiver");
    a["peers"] = json!(["receiver"]);
    c.call("spawn", json!({"agents":[a,b]}));
    assert_eq!(c.call("wait", json!({"name":"chief"}))["status"], "failed");
    assert!(!d.join("branch.last").exists());
    c.call("send", json!({"name":"chief","message":"notify"}));
    assert_eq!(c.call("wait", json!({"name":"chief"}))["status"], "failed");
    assert!(!d.join("receiver.last").exists());
    c.reject("update", json!({"name":"chief","parent":"receiver"}));
    c.reject("update", json!({"max_parallel":0}));
    c.reject("update", json!({"name":"chief","backend":"/bin/sh"}));
    c.reject(
        "spawn",
        json!({"agents":[{"name":"rogue","backend":"fixture","command":"/bin/sh"}]}),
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
    a["permissions"] = json!("read-only");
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
    assert_eq!(state["permissions"], "read-only");
    assert_eq!(state["result"], "response-reader");
    let input = fs::read_to_string(d.join("reader.last")).unwrap();
    assert!(input.contains("Use option A?") && input.contains("The user chose B"));
}

impl Client {
    fn bind(&mut self, thread: &str) -> Value {
        self.send(
            98,
            "tools/call",
            json!({"_meta":{"threadId":thread},"name":"list","arguments":{}}),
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
            json!({"_meta":{"threadId":thread},"name":"list","arguments":{}}),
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
        {"name":"a","backend":"codex","task":"context-alpha","role":"Planner","delegate":true,"peers":["b"]},
        {"name":"b","backend":"pi","task":"context-beta","parent":"a"},
        {"name":"c","backend":"claude","task":"context-gamma","model":"sonnet","effort":"high"},
        {"name":"d","backend":"agy","task":"context-delta","model":"neon"}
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
    assert!(String::from_utf8_lossy(&list.stdout).contains("coordinator-A"));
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
    assert!(c.call("list", json!({}))["agents"][0]["session_id"].is_null());
    c.call("update", json!({"name":"c","backend":"codex"}));
    assert!(c.call("list", json!({}))["agents"][2]["session_id"].is_null());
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
fn team_resume_launches_the_exact_saved_coordinator_only_in_its_project() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    let saved = c.bind("saved-thread");
    let short = saved["settings"]["id"].as_str().unwrap();
    c.call("spawn", json!({"agents":[{"name":"lab","backend":"pi"}]}));
    drop(c);
    let mut resume = command(d);
    fs::write(d.join("codex"), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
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
    let from_short = Command::new(env!("CARGO_BIN_EXE_parley"))
        .current_dir(d)
        .env("HOME", d)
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
    c.call("spawn",json!({"agents":[{"name":"temporary","backend":"codex","persistent":false,"task":"private test input"}]}));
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

#[test]
fn usage_survives_followups_removal_and_restore_without_saving_ephemeral_history() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    c.bind("cost-test");
    c.call(
        "spawn",
        json!({"agents":[
            {"name":"first","backend":"codex","task":"one"},
            {"name":"temp","backend":"codex","task":"private task","persistent":false}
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
        let out = Command::new(env!("CARGO_BIN_EXE_parley"))
            .current_dir(d)
            .env("HOME", d)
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
            json!({"agents":[{"name":"review","role":role,"backend":"codex"}]}),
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
    let output = Command::new(env!("CARGO_BIN_EXE_parley"))
        .current_dir(d)
        .env("HOME", d)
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
        {"name":"design","parent":"review","backend":"agy","model":"neon","task":"FAIL_TASK"}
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
        json!({"agents":[{"name":"unrelated","backend":"codex"}]}),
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
            .any(|v| v["reported_model"] == "gemini-4-neon-high" && v["event"] == "model_reported")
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
            !Command::new(env!("CARGO_BIN_EXE_parley"))
                .current_dir(cwd)
                .env("HOME", d)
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
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"HIDDEN_OUTPUT"}]}}'
"#).unwrap();
    c.call("spawn",json!({"agents":[{"name":"pi-agent","backend":"pi","model":"chosen","task":"HIDDEN_REQUEST"}]}));
    assert_eq!(c.call("wait", json!({"name":"pi-agent"}))["status"], "done");
    fs::write(d.join("pi"),r#"#!/bin/sh
echo '{"type":"session","id":"pi-session"}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"{\"parley\":1,\"confirm\":\"HIDDEN_QUESTION?\"}"}]}}'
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
        let mut c = Client { child, out };
        c.bind("test");
        c.call(
            "spawn",
            json!({"agents":[{"name":"agent","backend":"codex","task":"test"}]}),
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
        json!({"agents":[{"name":"busy","backend":"pi","task":"block"}]}),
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
            {"name":"old","backend":"codex","task":"check"},
            {"name":"other","backend":"claude","task":"block"}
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
    let before = c.call("list", json!({}));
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
    assert_eq!(actual["agents"], c.call("list", json!({}))["agents"]);
    assert_eq!(before["usage"], c.call("list", json!({}))["usage"]);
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
    c.call("spawn", json!({"agents":[{"name":"extra","backend":"pi"}]}));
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
}

#[test]
fn stop_all_does_not_launch_waiting_workers() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.call("update", json!({"max_parallel":1}));
    c.call(
        "spawn",
        json!({"agents":[
            {"name":"one","backend":"claude","task":"block"},
            {"name":"two","backend":"codex","task":"pending"}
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
fn roster_resolves_models_from_the_local_catalog_and_respects_explicit_choices() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    fs::create_dir_all(d.join(".claude/cache/model-catalog")).unwrap();
    fs::create_dir_all(d.join(".codex")).unwrap();
    fs::write(d.join(".claude/cache/model-catalog/test.json"),json!({"catalog":{"config":{"models":[{"id":"claude-sonnet-5-6"},{"id":"claude-opus-5-6"}]}}}).to_string()).unwrap();
    fs::write(d.join(".codex/models_cache.json"),json!({"models":[{"slug":"fixture","supported_reasoning_levels":[{"effort":"medium"},{"effort":"high"}]}]}).to_string()).unwrap();
    let plan = json!({"replace":[],"shared_role":"Badacz","agents":[
        {"name":"one","backend":"claude"},
        {"name":"two","backend":"codex"},
        {"name":"three","backend":"agy"}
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
    for (i, id) in ["claude-opus-5-6", "fixture", "gemini-4-neon-high"]
        .iter()
        .enumerate()
    {
        assert_eq!(team["agents"][i]["model"], *id);
        assert_eq!(team["agents"][i]["effort"], "high");
    }
    let next=c.call("set_team",json!({"replace":["one","two","three"],"agents":[
        {"name":"expert","role":"Writer","backend":"claude","model":"claude-sonnet-5-6","effort":"medium"}
    ]}));
    assert_eq!(next["agents"][0]["model"], "claude-sonnet-5-6");
    assert_eq!(next["agents"][0]["effort"], "medium");
}

#[test]
fn agy_model_is_visible_before_launch_and_reported_model_wins() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = Client::new(d);
    let agent = c.call(
        "spawn",
        json!({"agents":[{"name":"research","backend":"agy","effort":"medium"}]}),
    );
    assert_eq!(agent[0]["model"], "gemini-4-neon-medium");
    assert!(snapshot(d).contains("gemini-4-neon-medium"));
    assert!(!d.join("agy.args").exists());
    c.call("send", json!({"name":"research","message":"check"}));
    let report = c.call("wait", json!({"name":"research"}));
    assert_eq!(report["reported_model"], "gemini-4-neon-high");
    assert_eq!(report["reported_effort"], "high");
    assert!(
        fs::read_to_string(d.join("agy.args"))
            .unwrap()
            .contains("--model\ngemini-4-neon-medium")
    );
    assert!(snapshot(d).contains("gemini-4-neon-high"));
    fs::create_dir_all(d.join(".config/parley")).unwrap();
    fs::write(
        d.join(".config/parley/agy-models.json"),
        r#"["other-model"]"#,
    )
    .unwrap();
    c.call(
        "spawn",
        json!({"agents":[{"name":"writer","backend":"codex"}]}),
    );
    let switched = c.call("update", json!({"name":"writer","backend":"agy"}));
    assert_eq!(switched["model"], "other-model");
    assert!(snapshot(d).contains("other-model"));
}

#[test]
fn team_write_is_inherited_narrowable_and_revocation_survives_resume() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    c.bind("rights");
    c.call(
        "spawn",
        json!({"agents":[
            {"name":"grandchild","parent":"child","backend":"pi"},
            {"name":"child","parent":"root","backend":"codex"},
            {"name":"root","backend":"claude"},
            {"name":"restricted","parent":"root","backend":"agy","permissions":"read-only"},
            {"name":"nested","parent":"restricted","backend":"pi","permissions":"workspace-write"}
        ]}),
    );
    let list = c.call("list", json!({}));
    for i in 0..3 {
        assert_eq!(list["agents"][i]["permissions"], "workspace-write");
    }
    for i in 3..5 {
        assert_eq!(list["agents"][i]["permissions"], "read-only");
    }
    c.call("update", json!({"name":"child","permissions":"read-only"}));
    assert_eq!(
        c.call("list", json!({}))["agents"][0]["permissions"],
        "read-only"
    );
    c.reject(
        "update",
        json!({"team_permissions":"read-only","name":"child"}),
    );
    c.reject("update", json!({"team_permissions":"ask"}));
    c.call("update", json!({"name":"child","permissions":"inherit"}));
    assert_eq!(
        c.call("list", json!({}))["agents"][0]["permissions"],
        "workspace-write"
    );
    for access in ["workspace-write", "read-only"] {
        c.call("update", json!({"team_permissions":access}));
        drop(c);
        c = Client::new(dir.path());
        let restored = c.bind("rights");
        assert_eq!(restored["settings"]["team_permissions"], access);
        assert_eq!(restored["agents"][0]["permissions"], access);
    }
    let new = c.call("spawn",json!({"agents":[{"name":"another","backend":"pi","permissions":"workspace-write","task":"write"}]}));
    assert_eq!(new[0]["permissions"], "read-only");
    c.call("wait", json!({"name":"another"}));
    let args = fs::read_to_string(dir.path().join("pi.args")).unwrap();
    assert!(args.contains("read,grep,find,ls\n"), "{args}");
}

#[test]
fn a_session_started_read_only_cannot_raise_its_team() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::serve(dir.path(), &["--read-only"]);
    let agent =
        |permissions: &str| json!({"name":permissions,"backend":"codex","permissions":permissions});
    let jobs = c.call(
        "spawn",
        json!({"agents":[agent("inherit"),agent("workspace-write")]}),
    );
    assert_eq!(jobs[0]["permissions"], "read-only");
    assert_eq!(jobs[1]["permissions"], "read-only");
    c.reject("update", json!({"team_permissions":"workspace-write"}));
    drop(c);
    // The former flag stays accepted, also from sessions opened before an upgrade.
    let mut c = Client::serve(dir.path(), &["--team-write"]);
    let settings = c.call("list", json!({}))["settings"].clone();
    assert_eq!(settings["team_permissions"], "workspace-write");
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
        json!({"agents":[{"name":"reader","backend":"fixture","task":"look"}]}),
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
    let mut a = profile("editor");
    a["permissions"] = json!("ask");
    assert_eq!(
        c.call("spawn", json!({"agents":[a]}))[0]["permissions"],
        "workspace-write"
    );
    drop(c);
    let path = d.join(".local/state/parley/teams/legacy-ask.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    state.as_object_mut().unwrap().remove("read_only");
    let job = &mut state["jobs"][0];
    job["profile"]["permissions"] = json!("ask");
    job["info"]["permissions"] = json!("ask");
    job["info"]["status"] = json!("needs_confirmation");
    job["info"]["approval"] = json!({"id":1,"question":"old form"});
    job["current"] = json!({"text":"write sample","from":"coordinator","patch":null});
    fs::write(&path, state.to_string()).unwrap();
    let mut c = fixture(d);
    let restored = c.bind("legacy-ask");
    assert_eq!(restored["settings"]["team_permissions"], "workspace-write");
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
        let mut p = json!({"name":format!("a{i}"),"backend":"pi"});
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
fn agy_carbon_effort_is_visible_and_can_be_changed() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::new(dir.path());
    let tasks = c.call(
        "spawn",
        json!({"agents":[{"name":"rev-gemini","backend":"agy","model":"gemini-4-carbon-high"}]}),
    );
    assert_eq!(tasks[0]["effort"], "high");
    assert!(
        snapshot(dir.path()).lines().any(
            |r| r.contains("gemini-4-carbon-high") && r.split_whitespace().any(|s| s == "high")
        )
    );
    let updated = c.call("update", json!({"name":"rev-gemini","effort":"medium"}));
    assert_eq!(updated["model"], "gemini-4-carbon-medium");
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
    let r = c.call("wait", json!({"name":"receiver"}));
    assert_eq!(r["result"].as_str().unwrap().len(), 70003);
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
        json!({"agents":[{"name":"old","backend":"codex","permissions":"read-only"}]}),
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
    assert_eq!(
        c.call("list", json!({}))["agents"][0]["permissions"],
        "read-only"
    );
    assert_eq!(
        c.call("update", json!({"name":"old","permissions":"inherit"}))["permissions"],
        "workspace-write"
    );
    c.call("update", json!({"max_parallel":4,"max_depth":3}));
    drop(c);
    let mut c = Client::new(d);
    let restored = c.bind("legacy");
    assert_eq!(restored["settings"]["max_parallel"], 4);
    assert_eq!(restored["settings"]["max_depth"], 3);
    assert_eq!(restored["agents"][0]["permissions"], "workspace-write");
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
    let pi = json!({"agents":[{"name":"local","role":"r","backend":"pi"}]});
    let roster = json!({"replace":[],"agents":pi["agents"]});
    assert_eq!(c.call("models", json!({}))["pi"]["available"], false);
    for (tool, args) in [("spawn", &pi), ("set_team", &roster)] {
        c.send(1, "tools/call", json!({"name":tool,"arguments":args}));
        let reply = c.read();
        assert!(reply.to_string().contains("LM Studio is off"), "{reply}");
    }
    c.call(
        "spawn",
        json!({"agents":[{"name":"cloud","backend":"codex"}]}),
    );
    c.send(
        1,
        "tools/call",
        json!({"name":"update","arguments":{"name":"cloud","backend":"pi"}}),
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
    c.reject("update", json!({"name":"editor","backend":"codex"}));
    c.reject(
        "set_team",
        json!({"replace":["editor","sender"],"agents":[{"name":"n","role":"r","backend":"codex"}]}),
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
    let state = c.call("wait", json!({"name":"editor"}));
    assert_eq!(state["result"], "response-editor");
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
    assert!(kid["question"].is_null(), "only one agent asks the user");
}

#[test]
fn work_from_a_read_only_agent_never_gains_write_access() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    let mut sender = profile("sender");
    sender["permissions"] = json!("read-only");
    sender["peers"] = json!(["receiver"]);
    sender["task"] = json!("slow-notify");
    let mut receiver = profile("receiver");
    receiver["permissions"] = json!("read-only");
    receiver["task"] = json!("slow-work");
    let mut parent = profile("parent");
    parent["permissions"] = json!("read-only");
    parent["delegate"] = json!(true);
    parent["task"] = json!("slow-spawn");
    c.call("spawn", json!({"agents":[sender,receiver,parent]}));
    // The change waits for the end of the turn, so both still look read-only.
    for name in ["receiver", "parent"] {
        c.call(
            "update",
            json!({"name":name,"permissions":"workspace-write"}),
        );
    }
    fs::write(d.join("release"), "").unwrap();
    assert_eq!(c.call("wait", json!({"name":"sender"}))["result"], "sent");
    let receiver = &c.call("list", json!({}))["agents"][1];
    assert_eq!(receiver["queued"], 1);
    fs::write(d.join("finish"), "").unwrap();
    let flags = |name: &str| fs::read_to_string(d.join(format!("{name}.flags"))).unwrap();
    assert_eq!(
        c.call("wait", json!({"name":"receiver"}))["result"],
        "response-receiver"
    );
    let input = fs::read_to_string(d.join("receiver.last")).unwrap();
    assert!(input.contains("from sender") && input.contains("Read-only."));
    assert!(flags("receiver").starts_with("read\n"));
    c.call("wait", json!({"name":"parent"}));
    assert!(flags("kid").starts_with("read\n"));
    // The coordinator's own work uses the new access.
    c.call("send", json!({"name":"receiver","message":"edit"}));
    c.call("wait", json!({"name":"receiver"}));
    assert!(flags("receiver").starts_with("edit\n"));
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
    c.call("wait", json!({"name":"editor"}));
    let input = fs::read_to_string(d.join("editor.last")).unwrap();
    let place = |text: &str| input.find(text).unwrap();
    assert!(place("the-answer") < place("early-one"));
    assert!(place("early-one") < place("early-two"));
}

#[test]
fn settings_can_change_during_a_read_only_turn_with_queued_messages() {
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
    for a in &mut agents {
        a["permissions"] = json!("read-only");
    }
    c.call("spawn", json!({"agents":agents}));
    c.call(
        "update",
        json!({"name":"receiver","permissions":"workspace-write"}),
    );
    c.call("send", json!({"name":"sender","message":"many-notes"}));
    assert_eq!(c.call("wait", json!({"name":"sender"}))["result"], "sent");
    // Write access is already scheduled here, so this does not raise it.
    c.call("update", json!({"name":"receiver","model":"second"}));
    // This one would raise the access of queued messages.
    c.reject(
        "update",
        json!({"name":"locked","permissions":"workspace-write"}),
    );
    c.call("update", json!({"name":"locked","model":"second"}));
    // Now a message from the read-only sender runs in a writable profile.
    fs::write(d.join("finish"), "").unwrap();
    until(|| {
        let state = &c.call("list", json!({}))["agents"][1];
        state["status"] == "running" && state["queued"] == 1
    });
    assert_eq!(
        c.call("list", json!({}))["agents"][1]["permissions"],
        "read-only"
    );
    c.call("update", json!({"name":"receiver","effort":"fast"}));
    // A scheduled restriction can be withdrawn before it takes effect.
    for permissions in ["read-only", "inherit"] {
        c.call(
            "update",
            json!({"name":"receiver","permissions":permissions}),
        );
    }
    fs::write(d.join("peer-release"), "").unwrap();
    c.call("wait", json!({"name":"receiver"}));
    assert_eq!(
        fs::read_to_string(d.join("receiver.flags")).unwrap(),
        "read
second
fast
"
    );
}

#[test]
fn unmarked_saved_work_from_another_agent_stays_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut c = fixture(d);
    c.bind("unmarked");
    let mut kid = profile("kid");
    kid["parent"] = json!("parent");
    c.call(
        "spawn",
        json!({"agents":[profile("current"),profile("queued"),profile("own"),profile("parent"),kid]}),
    );
    drop(c);
    let path = d.join(".local/state/parley/teams/unmarked.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // Version 0.17 saved turns without the sender's access.
    let turn = |from: &str| json!({"text":"work","from":from,"patch":null});
    let jobs = &mut state["jobs"];
    jobs[0]["current"] = turn("reader");
    jobs[1]["inbox"] = json!([turn("reader")]);
    jobs[2]["inbox"] = json!([turn("coordinator")]);
    jobs[3]["current"] = turn("reader");
    jobs[3]["waiting"] = json!(["kid"]);
    jobs[3]["info"]["status"] = json!("waiting");
    jobs[4]["current"] = turn("parent");
    fs::write(&path, state.to_string()).unwrap();
    let mut c = Client::new(d);
    c.bind("unmarked");
    for name in ["current", "queued", "own", "kid"] {
        c.call("send", json!({"name":name,"resume_pending":true}));
    }
    // The last turn of "parent" comes from the team, but continues the same work.
    for (name, mode) in [
        ("current", "read"),
        ("queued", "read"),
        ("own", "edit"),
        ("kid", "read"),
        ("parent", "read"),
    ] {
        assert_eq!(c.call("wait", json!({"name":name}))["status"], "done");
        let flags = fs::read_to_string(d.join(format!("{name}.flags"))).unwrap();
        assert!(
            flags.starts_with(&format!(
                "{mode}
"
            )),
            "{name}: {flags}"
        );
    }
}
