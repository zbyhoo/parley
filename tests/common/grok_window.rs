//! Exercise the real launcher, generated profile, hooks, MCP server and helper.
//! The fake CLI execs this test binary in the window, keeping the launch PID.
use super::{grok, stdio::Client};
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

pub fn pty() -> (fs::File, fs::File) {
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
    (_master, slave)
}

pub fn window(root: &Path, args: &[&str], success: bool) -> String {
    let (mut master, slave) = pty();
    if args.is_empty() {
        writeln!(master, "grok").unwrap();
    }
    let log = root.join("window.log");
    let mut child = grok::command(root)
        .env("GROK_FIXTURE", env::current_exe().unwrap())
        .env("GROK_CASE", thread::current().name().unwrap())
        .env("GROK_AUTO_WAKE", "0")
        .args(args)
        .process_group(0)
        .stdin(slave.try_clone().unwrap())
        .stdout(slave)
        .stderr(fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let status = grok::finish_group(&mut child, Duration::from_secs(30));
    // SIGKILL is asynchronous. Let the OS reap any remaining group members.
    let until = Instant::now() + Duration::from_secs(2);
    while !(unsafe { libc::kill(-(child.id() as i32), 0) } == -1
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH))
    {
        assert!(Instant::now() < until, "window process group still alive");
        thread::sleep(Duration::from_millis(10));
    }
    let log = fs::read_to_string(log).unwrap();
    assert_eq!(status.success(), success, "{status}: {log}");
    assert!(status.code().is_some(), "{status}: {log}");
    log
}

fn home() -> PathBuf {
    PathBuf::from(env::var_os("GROK_HOME").unwrap())
}

pub fn server_command() -> Command {
    let config = fs::read_to_string(home().join("config.toml")).unwrap();
    let table: toml::Table = toml::from_str(&config).unwrap();
    let mcp = &table["mcp_servers"]["parley_team"];
    let mut cmd = Command::new(mcp["command"].as_str().unwrap());
    cmd.env_clear()
        .env("HOME", env::var_os("HOME").unwrap())
        .env(
            "TEST_PARLEY_RUNTIME",
            env::var_os("TEST_PARLEY_RUNTIME").unwrap(),
        )
        .args(
            mcp["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap()),
        );
    for (key, value) in mcp["env"].as_table().unwrap() {
        let name = value
            .as_str()
            .unwrap()
            .strip_prefix("${")
            .unwrap()
            .strip_suffix('}')
            .unwrap();
        cmd.env(
            key,
            env::var_os(name.trim_end_matches(":-")).unwrap_or_default(),
        );
    }
    cmd
}

pub fn hook(session: &str, event: &str, mut data: Value) -> Value {
    let hooks: Value =
        serde_json::from_slice(&fs::read(home().join("hooks/parley.json")).unwrap()).unwrap();
    // Only the patterns emitted by grok_handlers. A changed matcher must
    // be checked against Grok's rules before the fixture accepts it.
    let tool = data["tool_name"].as_str().unwrap_or_default();
    let team = tool.starts_with("parley_team__");
    let mut groups = hooks["hooks"][event]
        .as_array()
        .unwrap()
        .iter()
        .filter(|group| match group["matcher"].as_str() {
            None | Some("" | "*") => true,
            Some("^(mcp__)?parley_team__") => team,
            Some("^(?!parley_team__)") => !team,
            Some("^(mcp__)?parley_team__|^use_tool$") => team || tool == "use_tool",
            Some(other) => panic!("unexpected Grok matcher {other}"),
        });
    let handler = &groups.next().expect("missing Grok hook")["hooks"][0];
    assert!(groups.next().is_none(), "overlapping Grok hooks");
    assert_eq!(handler["failClosed"] == true, event == "PreToolUse" && team);
    let command = handler["command"].as_str().unwrap();
    if event == "Stop" {
        data["reason"] = json!("end_turn");
    }
    data["hook_event_name"] = json!(event);
    data["session_id"] = json!(session);
    if data["permission_mode"].is_null() {
        data["permission_mode"] = json!(if plan() { "plan" } else { "default" });
    }
    let mut child = Command::new("/bin/sh")
        .args(["-c", command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{data}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

pub fn plan() -> bool {
    fs::read_to_string("window.args")
        .unwrap()
        .contains("--permission-mode\nplan\n")
}

pub fn call(s: &mut Client, id: &str, name: &str, args: Value) -> (Value, Value) {
    let tool = format!("parley_team__{name}");
    let mut data = if name == "models" {
        json!({"tool_name":"use_tool","tool_input":{"tool_name":tool,"tool_input":args}})
    } else {
        json!({"tool_name":tool,"tool_input":args})
    };
    data["toolUseId"] = json!(format!("call-{name}"));
    let ack = hook(id, "PreToolUse", data.clone());
    assert_eq!(ack, json!({}));
    let reply = s.request("tools/call", json!({"name":name,"arguments":args}));
    hook(id, "PostToolUse", data);
    assert_eq!(reply["isError"], false, "{reply}");
    let block = |i: usize| {
        serde_json::from_str(reply["content"][i]["text"].as_str().unwrap_or("null")).unwrap()
    };
    (block(0), block(1))
}
