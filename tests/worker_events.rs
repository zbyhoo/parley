//! Exercise the real MCP process with an isolated, scripted CLIs.
mod common;
#[path = "common/grok.rs"]
pub mod grok;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};

fn requests(child: &mut Child) -> impl FnMut(&str, Value) -> Value {
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut ack = Vec::<u64>::new();
    let mut call = move |name: &str, mut args: Value| {
        if name == "wait_agent" && !ack.is_empty() {
            args["ack"] = json!(std::mem::take(&mut ack));
        }
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(child.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{reply}");
        let reply =
            serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap();
        if reply["interrupted"] == true {
            let block: Value =
                serde_json::from_str(result["content"][1]["text"].as_str().unwrap()).unwrap();
            ack.extend(
                block["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|e| e["id"].as_u64()),
            );
            assert!(!ack.is_empty(), "{reply}");
        }
        reply
    };
    move |name: &str, args: Value| {
        let reply = call(name, args.clone());
        if name != "wait_agent" || reply["interrupted"] != true {
            return reply;
        }
        for _ in 0..5 {
            let answer = call(name, args.clone());
            if answer["interrupted"] != true {
                return answer;
            }
        }
        panic!("wait repeatedly interrupted")
    }
}

#[test]
fn worker_flags_and_structured_errors() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let cli = p.join("codex");
    fs::write(
        &cli,
        r#"#!/bin/sh
test "$1" != app-server || exit 1
for opt in "$@"; do test "$opt" != mcp || exit 81; done
test "$PARLEY_WORKER" = 1 || exit 51
test -z "${REX_BLOCK+x}" || exit 53
test -z "${PARLEY_WAKE+x}${PARLEY_COORDINATOR+x}${PARLEY_SCREEN+x}${PARLEY_PENDING_REQUESTS+x}${PARLEY_HOOK_TEST+x}${PARLEY_HOOK_ANOTHER+x}" || exit 52
echo "$@" >> flags
cat >/dev/null
cat events
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        p.join("events"),
        r#"{"type":"thread.started","thread_id":"abc"}
{"type":"turn.started"}
{"type":"error","code":"rate_limit_error"}
{"type":"turn.failed","error":{"message":"failed"}}"#,
    )
    .unwrap();
    for backend in ["agy", "claude", "pi"] {
        let path = p.join(backend);
        fs::write(
            &path,
            "#!/bin/sh\ntest \"$1\" != models || exit 1\ncat >/dev/null\ncat events\n",
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let home = p.join("custom-codex");
    fs::create_dir(&home).unwrap();
    let config = home.join("config.toml");
    let sample = r#"model_provider="fixture"
[mcp_servers."fixture.test"]
command="false"
[mcp_servers.'second']
command="true"
"#;
    fs::write(&config, sample).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_parley"))
        .args(["team", "serve"])
        .current_dir(p)
        .env_clear()
        .envs(common::env(p))
        .env("REX_BLOCK", "block:manager")
        .env("PARLEY_WAKE", "fixture")
        .env("PARLEY_COORDINATOR", "fixture")
        .env("PARLEY_SCREEN", "fixture")
        .env("PARLEY_PENDING_REQUESTS", "fixture")
        .env("PARLEY_HOOK_TEST", "fixture")
        .env("PARLEY_HOOK_ANOTHER", "fixture")
        .env("CODEX_HOME", &home)
        // Agents of a read-only manager get no MCP servers.
        .env(
            "PARLEY_HOOK_ACCESS",
            r#"{"host":"codex","mode":"read-only"}"#,
        )
        .env("PATH", format!("{}:/bin:/usr/bin", p.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut wait = requests(&mut child);
    let spawned = wait(
        "spawn_agent",
        json!({"backend":"codex","model":"test-gpt","effort":"high","name":"worker","group":"  Próby  ","task":"check"}),
    );
    let result = wait("wait_agent", json!({"name":"worker"}));
    for (name, events, code, denied) in [
        (
            "access",
            r#"{"type":"thread.started","thread_id":"a"}
{"type":"turn.started"}
{"type":"item.completed","item":{"type":"mcp_tool_call","error":{"code":"permission_denied"}}}
{"type":"item.completed","item":{"type":"agent_message","text":"usable"}}
{"type":"turn.completed"}"#,
            "completed",
            true,
        ),
        (
            "blocked",
            r#"{"type":"turn.failed","error":{"code":"permission_denied","message":"failed"}}"#,
            "permission_denied",
            true,
        ),
        (
            "missing",
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}
{"type":"turn.completed"}"#,
            "session_mismatch",
            false,
        ),
        (
            "changed",
            r#"{"type":"thread.started","thread_id":"first"}
{"type":"thread.started","thread_id":"second"}
{"type":"turn.completed"}"#,
            "session_mismatch",
            false,
        ),
    ] {
        fs::write(p.join("events"), events).unwrap();
        wait(
            "spawn_agent",
            json!({"backend":"codex","model":"test-gpt","effort":"high","name":name,"task":"check"}),
        );
        let answer = wait("wait_agent", json!({"name":name}));
        assert_eq!(answer["code"], code, "{answer}");
        assert_eq!(answer["denied"], denied, "{answer}");
    }
    for (backend, model, events, action, code) in [
        (
            "agy",
            "orbit-4-wave-high",
            r#"{"event":"result","result":{"status":"SUCCESS","response":"","denied_actions":[{"action":"read_file"}]}}"#,
            "read_file",
            "permission_denied",
        ),
        (
            "claude",
            "fixture",
            r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash"}
{"type":"result","result":"ok","permission_denials":[{"tool_name":"Bash"}]}"#,
            "Bash",
            "completed",
        ),
    ] {
        fs::write(p.join("events"), events).unwrap();
        wait(
            "spawn_agent",
            json!({"backend":backend,"model":model,"effort":"high","name":backend,"persistent":false,"task":"check"}),
        );
        let answer = wait("wait_agent", json!({"name":backend}));
        assert_eq!(answer["code"], code, "{answer}");
        assert_eq!(answer["denied_action"], action, "{answer}");
    }
    for (name, backend, model, events, code) in [
        (
            "shortpi",
            "pi",
            "sample/local",
            r#"{"type":"message_end","message":{"role":"assistant","stopReason":"length","content":[{"type":"text","text":"PARTIAL"}]}}"#,
            "output_limit",
        ),
        (
            "shortclaude",
            "claude",
            "fixture",
            r#"{"type":"result","stop_reason":"max_tokens","result":"PARTIAL"}"#,
            "output_limit",
        ),
        (
            "lostpi",
            "pi",
            "sample/local",
            r#"{"type":"session","version":3,"id":"local","cwd":"/fixture"}"#,
            "stream_error",
        ),
        (
            "lostclaude",
            "claude",
            "fixture",
            r#"{"type":"system","subtype":"init"}"#,
            "stream_error",
        ),
        (
            "lostagy",
            "agy",
            "orbit-4-wave-high",
            r#"{"event":"init"}"#,
            "stream_error",
        ),
    ] {
        fs::write(p.join("events"), events).unwrap();
        wait(
            "spawn_agent",
            json!({"backend":backend,"model":model,"effort":"high","name":name,"persistent":false,"task":"check"}),
        );
        let answer = wait("wait_agent", json!({"name":name}));
        assert_eq!(answer["code"], code, "{answer}");
        if code == "output_limit" {
            assert!(
                answer["result"].as_str().unwrap().contains("PARTIAL"),
                "{answer}"
            );
        }
    }
    fs::write(
        p.join("events"),
        r#"{"type":"thread.started","thread_id":"a"}
{"type":"turn.started"}
{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}
{"type":"turn.completed"}"#,
    )
    .unwrap();
    wait("send", json!({"name":"access","message":"again"}));
    let resumed = wait("wait_agent", json!({"name":"access"}));
    assert_eq!(resumed["code"], "completed", "{resumed}");
    let resume_flags = fs::read_to_string(p.join("flags")).unwrap();
    assert!(
        resume_flags
            .lines()
            .any(|line| line.contains("resume a") && line.starts_with("-c mcp_servers="))
    );
    let many: Vec<_> = (0..4).map(|i| json!({"backend":"codex","model":"test-gpt","effort":"high","name":format!("batch{i}"),"task":"check"})).collect();

    wait("spawn", json!({"agents":many}));
    for i in 0..4 {
        let reply = wait("wait_agent", json!({"name":format!("batch{i}")}));
        assert_eq!(reply["code"], "completed", "{reply}");
    }
    let flags_before = fs::read(p.join("flags")).unwrap();
    // The scripted CLI aborts if the manager tries an MCP network probe.
    assert!(
        String::from_utf8_lossy(&flags_before)
            .lines()
            .filter(|line| line.contains("mcp_servers="))
            .count()
            >= 5
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), sample);
    fs::write(&config, "key = ['PRIVATE_MARKER'").unwrap();
    wait(
        "spawn_agent",
        json!({"backend":"codex","model":"test-gpt","effort":"high","name":"badconfig","task":"check"}),
    );
    let failure = wait("wait_agent", json!({"name":"badconfig"}));
    assert_eq!(failure["code"], "launch_failed", "{failure}");
    assert!(failure.to_string().contains("config.toml"));
    assert!(!failure.to_string().contains("PRIVATE_MARKER"));
    assert_eq!(fs::read(p.join("flags")).unwrap(), flags_before);
    drop(wait);
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    assert_eq!(spawned["group"], "Próby");
    let flags = fs::read_to_string(p.join("flags")).unwrap();
    assert!(
        !flags.contains("--ignore-user-config")
            && flags.contains("--disable plugins")
            && flags.contains("--disable apps")
            && flags.contains("--ignore-rules")
            && flags.contains("--sandbox read-only"),
        "{flags}"
    );
    assert!(flags.contains(r#"mcp_servers={"fixture.test".enabled=false,"second".enabled=false}"#));
    assert!(!flags.contains("PRIVATE_MARKER"));

    assert_eq!(result["code"], "rate_limit", "{result}");
}

fn run_worker(backend: &str, events: &[Value], exit: u8) -> Value {
    run_worker_with_stderr(backend, events, exit, "")
}

fn run_worker_with_stderr(backend: &str, events: &[Value], exit: u8, stderr: &str) -> Value {
    run_logged(backend, events, exit, stderr).0
}

fn run_logged(backend: &str, events: &[Value], exit: u8, stderr: &str) -> (Value, Vec<Value>) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let model = match backend {
        "pi" => "sample/local",
        "agy" => "orbit-4-wave-high",
        _ => "fixture",
    };
    let cli = p.join(backend);
    fs::write(
        &cli,
        format!(
            r#"#!/bin/sh
test "$PARLEY_WORKER" = 1 || exit 1
/bin/cat >/dev/null
/bin/cat events
/bin/cat diagnostic >&2
exit {exit}
"#
        ),
    )
    .unwrap();
    fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(p.join("diagnostic"), stderr).unwrap();
    let mut file = fs::File::create(p.join("events")).unwrap();
    for event in events {
        writeln!(file, "{event}").unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_parley"))
        .args(["team", "serve"])
        .current_dir(p)
        .env_clear()
        .envs(common::env(p))
        .env("PATH", p)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let reply = {
        let mut call = requests(&mut child);
        call(
            "spawn_agent",
            json!({"backend":backend,"model":model,"effort":"high","name":"worker","persistent":false,"task":"check"}),
        );
        call("wait_agent", json!({"name":"worker"}))
    };
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    // Raw stderr must not outlive the turn in the journal or saved state.
    if stderr.contains("STDERR_CANARY") {
        let saved = Command::new("grep")
            .env("LC_ALL", "C")
            .args(["-r", "-l", "STDERR_CANARY"])
            .arg(p.join(".local"))
            .output()
            .unwrap();
        assert_eq!(saved.status.code(), Some(1), "{saved:?}");
    }
    let first = |path| fs::read_dir(path).unwrap().next().unwrap().unwrap().path();
    let log = fs::read_to_string(first(first(p.join(".local/state/parley/logs")))).unwrap();
    let denials = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["event"] == "permission_denied")
        .collect();
    (reply, denials)
}

#[test]
fn codex_refusals_are_logged_per_attempt_without_command_or_path() {
    let patch_failed = json!({"type":"item.completed","item":{"type":"file_change","status":"failed","changes":[{"path":"/PRIVATE_VALUE/secret"}]}});
    let patch_declined = json!({"type":"item.completed","item":{"type":"file_change","status":"declined","changes":[{"path":"/PRIVATE_VALUE/secret"}]}});
    let err = "2026-12-30 ERROR codex_core::tools::router: error=patch rejected: writing outside of the project; rejected by user approval settings /STDERR_CANARY";
    let err_twice = format!("{err}\n{err}");
    let cmd = "exec_command failed: CreateProcess approval request failed: STDERR_CANARY";
    for (mut events, stderr, tools) in [
        // Plain failed file_change without approval rejection in stderr is a normal write error, not a denial.
        (
            vec![patch_failed.clone()],
            "apply_patch failed: hunk did not match",
            vec![],
        ),
        // Two patch rejections in stderr with failed file_change events log 2 denials without double counting.
        (
            vec![patch_failed.clone(), patch_failed],
            err_twice.as_str(),
            vec!["apply_patch", "apply_patch"],
        ),
        // Explicit declined file_change deduplicates against the matching stderr line.
        (vec![patch_declined], err, vec!["apply_patch"]),
        (vec![], err, vec!["apply_patch"]),
        (vec![], cmd, vec!["command_execution"]),
        (
            vec![],
            "build failed: permission denied /STDERR_CANARY",
            vec![],
        ),
    ] {
        events.push(json!({"type":"item.completed","item":{"type":"agent_message","text":"ok"}}));
        events.push(json!({"type":"turn.completed"}));
        let (reply, log) = run_logged("codex", &events, 0, stderr);
        assert_eq!(reply["result"], "ok", "{reply}");
        assert_eq!(reply["denied"], !tools.is_empty(), "{reply}");
        assert_eq!(log.len(), tools.len(), "{log:?}");
        for (row, tool) in log.iter().zip(tools) {
            assert_eq!(reply["denied_action"], tool);
            assert_eq!(row["agent"], "worker");
            assert_eq!(row["backend"], "codex");
            assert!(row["mode"].as_str().is_some_and(|s| !s.is_empty()));
            assert_eq!(row["tool"], tool);
            assert!(!row.to_string().contains("PRIVATE_VALUE"));
        }
    }
}

#[test]
fn builtin_cli_failure_reports_its_cause_without_raw_stderr() {
    for backend in ["claude", "codex", "agy", "pi"] {
        for (stderr, cause) in [
            (
                "Error: Not logged in. Run login STDERR_CANARY",
                "not logged in",
            ),
            ("error: unknown option '--STDERR_CANARY'", "unknown option"),
            (
                "OAuth token has expired. STDERR_CANARY",
                "token has expired",
            ),
            ("You've hit your usage limit STDERR_CANARY", "usage limit"),
            (
                "STDERR_CANARY\nAuthorization: Bearer short\nhttps://host/STDERR_CANARY\nModel sample is not supported",
                "Model sample is not supported",
            ),
            (
                "Model sample is not supported\nnext = STDERR_CANARY",
                "Model sample is not supported",
            ),
            (
                "password=STDERR_CANARY\n{\"token\": \"STDERR_CANARY\"}",
                "Uruchom to CLI w terminalu",
            ),
            (
                "Error loading config.toml: STDERR_CANARY\n  token = STDERR_CANARY1",
                "error loading config",
            ),
        ] {
            let reply = run_worker_with_stderr(backend, &[], 2, stderr);
            assert_eq!(reply["status"], "failed", "{reply}");
            let text = reply.to_string();
            assert!(text.contains("exit status: 2"), "{backend}: {text}");
            assert!(text.contains(cause), "{backend}: {text}");
            assert!(!text.contains("STDERR_CANARY"), "{backend}: {text}");
        }
    }
}

fn pi_message(reason: &str, text: &str) -> Value {
    json!({"role":"assistant","stopReason":reason,"content":[{"type":"text","text":text}]})
}

#[test]
fn pi_tool_call_is_not_an_answer() {
    let mut msg = pi_message("toolUse", "Intermediate");
    msg["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"toolCall","id":"one","name":"read","arguments":{"path":"file"}}));
    let reply = run_worker(
        "pi",
        &[
            json!({"type":"agent_start"}),
            json!({"type":"turn_start"}),
            json!({"type":"message_end","message":msg}),
            json!({"type":"tool_execution_start","toolCallId":"one","toolName":"read","args":{"path":"file"}}),
        ],
        0,
    );
    assert_eq!(reply["code"], "stream_error", "{reply}");
    assert!(!reply["result"].as_str().unwrap().contains("Intermediate"));
}

#[test]
fn pi_requires_a_final_stop_and_honors_abort() {
    for reason in ["error", "aborted", "pending", "deferred", "toolUse", "stop"] {
        let msg = pi_message(reason, "Partial");
        let reply = run_worker(
            "pi",
            &[
                json!({"type":"agent_start"}),
                json!({"type":"message_end","message":msg}),
                json!({"type":"turn_end","message":msg,"toolResults":[]}),
                json!({"type":"agent_end","messages":[msg],"willRetry":false}),
                json!({"type":"agent_settled","aborted":reason=="stop"}),
            ],
            0,
        );
        assert_eq!(reply["code"], "stream_error", "{reason} {reply}");
    }
}

#[test]
fn pi_retry_does_not_reuse_the_previous_text() {
    let first = pi_message("error", "Old text");
    for restart in [
        json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,"delayMs":10,"errorMessage":"interrupted"}),
        json!({"type":"agent_start"}),
    ] {
        let reply = run_worker(
            "pi",
            &[
                json!({"type":"message_end","message":first}),
                json!({"type":"agent_end","messages":[first],"willRetry":true}),
                restart,
            ],
            0,
        );
        assert_eq!(reply["code"], "stream_error", "{reply}");
        assert!(!reply["result"].as_str().unwrap().contains("Old text"));
    }
}

#[test]
fn claude_error_envelope_keeps_preceding_limit() {
    let reply = run_worker(
        "claude",
        &[
            json!({"type":"error","error":{"type":"rate_limit_error","message":"busy"}}),
            json!({"type":"result","subtype":"error_during_execution","is_error":true}),
        ],
        1,
    );
    assert_eq!(reply["code"], "rate_limit", "{reply}");
}

#[test]
fn claude_assistant_reports_structured_limits() {
    for (error, expected) in [
        ("rate_limit", "rate_limit"),
        ("billing_error", "budget_limit"),
    ] {
        let reply = run_worker(
            "claude",
            &[
                json!({"type":"assistant","error":error,"message":{"role":"assistant","content":[{"type":"text","text":"unavailable"}]}}),
                json!({"type":"result","subtype":"success","is_error":true,"result":"unavailable"}),
            ],
            1,
        );
        assert_eq!(reply["code"], expected, "{reply}");
    }
}

#[test]
fn claude_rate_limit_belongs_to_one_assistant_message() {
    for (id, expected) in [("msg_a", "rate_limit"), ("msg_b", "exit_nonzero")] {
        let reply = run_worker(
            "claude",
            &[
                json!({"type":"assistant","error":"rate_limit","message":{"id":"msg_a","role":"assistant","content":[{"type":"text","text":"busy"}]}}),
                json!({"type":"assistant","message":{"id":id,"role":"assistant","stop_reason":"tool_use","content":[{"type":"tool_use","name":"Read","input":{}}]}}),
                json!({"type":"result","subtype":"error_during_execution","is_error":true}),
            ],
            1,
        );
        assert_eq!(reply["code"], expected, "{id} {reply}");
    }
}

#[test]
fn claude_partial_answer_belongs_to_one_assistant_message() {
    for (id, expected) in [("msg_a", "output_limit"), ("msg_b", "exit_nonzero")] {
        let reply = run_worker(
            "claude",
            &[
                json!({"type":"assistant","message":{"id":"msg_a","role":"assistant","stop_reason":"max_tokens","content":[{"type":"text","text":"OLD_PARTIAL"}]}}),
                json!({"type":"assistant","message":{"id":id,"role":"assistant","content":[{"type":"text","text":"another block"}]}}),
                json!({"type":"result","subtype":"error_during_execution","is_error":true}),
            ],
            1,
        );
        assert_eq!(reply["code"], expected, "{id} {reply}");
        assert_eq!(
            reply["result"].as_str().unwrap().contains("OLD_PARTIAL"),
            id == "msg_a",
            "{reply}"
        );
    }
}

#[test]
fn codex_failed_completion_keeps_preceding_limit() {
    for (completion, expected) in [
        (
            json!({"type":"turn.completed","status":"failed"}),
            "rate_limit",
        ),
        (
            json!({"type":"turn.completed","error":{"message":"failed"}}),
            "rate_limit",
        ),
        (
            json!({"type":"turn.completed","stop_reason":"max_tokens"}),
            "output_limit",
        ),
        (
            json!({"type":"turn.completed","status":"completed"}),
            "completed",
        ),
    ] {
        let reply = run_worker(
            "codex",
            &[
                json!({"type":"turn.started"}),
                json!({"type":"item.completed","item":{"type":"agent_message","text":"answer"}}),
                json!({"type":"error","code":"rate_limit_error","message":"busy"}),
                completion,
            ],
            0,
        );
        assert_eq!(reply["code"], expected, "{reply}");
    }
}

#[test]
fn rejected_window_without_result_is_a_limit_regardless_of_exit_code() {
    for exit in [1, 0] {
        let reply = run_worker(
            "claude",
            &[
                json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour"}}),
            ],
            exit,
        );
        assert_eq!(reply["code"], "usage_limit", "{exit} {reply}");
    }
}

#[test]
fn allowed_overage_does_not_turn_other_failures_into_limits() {
    for status in ["allowed", "allowed_warning"] {
        let window = json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","overageStatus":status}});
        let failure = json!({"type":"result","subtype":"error_during_execution","is_error":true});
        for events in [vec![window.clone(), failure], vec![window]] {
            let reply = run_worker("claude", &events, 1);
            assert_eq!(reply["code"], "exit_nonzero", "{status} {reply}");
        }
    }
}

#[test]
fn codex_later_failure_supersedes_denial_but_keeps_warning() {
    let reply = run_worker(
        "codex",
        &[
            json!({"type":"error","code":"permission_denied","message":"blocked"}),
            json!({"type":"turn.failed","error":{"code":"server_error","message":"unavailable"}}),
        ],
        1,
    );
    assert_eq!(reply["code"], "exit_nonzero", "{reply}");
    assert_eq!(reply["denied"], true, "{reply}");
    assert!(reply["result"].as_str().unwrap().contains("unavailable"));
}

#[test]
fn agy_error_preserves_detail_and_partial_output() {
    let reply = run_worker(
        "agy",
        &[
            json!({"event":"result","result":{"status":"ERROR","response":"PARTIAL","error":{"code":"max_output_tokens","message":"truncated by provider"}}}),
        ],
        0,
    );
    assert_eq!(reply["code"], "output_limit", "{reply}");
    let result = reply["result"].as_str().unwrap();
    assert!(
        result.contains("truncated by provider") && result.contains("PARTIAL"),
        "{reply}"
    );
}

#[test]
fn claude_blank_result_does_not_replace_partial_output() {
    let reply = run_worker(
        "claude",
        &[
            json!({"type":"assistant","message":{"role":"assistant","stop_reason":"max_tokens","content":[{"type":"text","text":"PARTIAL"}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"stop_reason":"max_tokens","result":"  \n "}),
        ],
        0,
    );
    assert_eq!(reply["code"], "output_limit", "{reply}");
    assert!(
        reply["result"].as_str().unwrap().contains("PARTIAL"),
        "{reply}"
    );
}

#[test]
fn pi_finishes_after_successful_retry() {
    let mut first = pi_message("error", "Old text");
    first["errorMessage"] = json!("connection lost");
    let last = pi_message("stop", "Fresh");
    let reply = run_worker(
        "pi",
        &[
            json!({"type":"agent_start"}),
            json!({"type":"turn_start"}),
            json!({"type":"message_end","message":first}),
            json!({"type":"turn_end","message":first,"toolResults":[]}),
            json!({"type":"agent_end","messages":[first],"willRetry":true}),
            json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,"delayMs":10,"errorMessage":"connection lost"}),
            json!({"type":"agent_start"}),
            json!({"type":"turn_start"}),
            json!({"type":"message_end","message":last}),
            json!({"type":"auto_retry_end","attempt":1,"success":true}),
            json!({"type":"turn_end","message":last,"toolResults":[]}),
            json!({"type":"agent_end","messages":[last],"willRetry":false}),
            json!({"type":"agent_settled","aborted":false}),
        ],
        0,
    );
    assert_eq!(reply["code"], "completed", "{reply}");
    assert_eq!(reply["result"], "Fresh");
}

#[test]
fn pi_started_run_needs_agent_end() {
    let reply = run_worker(
        "pi",
        &[
            json!({"type":"agent_start"}),
            json!({"type":"message_end","message":pi_message("stop","Early")}),
        ],
        0,
    );
    assert_eq!(reply["code"], "stream_error", "{reply}");
}

#[test]
fn pi_agent_end_without_messages_preserves_the_assistant_stop() {
    for (reason, expected) in [("stop", "completed"), ("toolUse", "stream_error")] {
        let reply = run_worker(
            "pi",
            &[
                json!({"type":"agent_start"}),
                json!({"type":"message_end","message":pi_message(reason,"Candidate")}),
                json!({"type":"agent_end"}),
            ],
            0,
        );
        assert_eq!(reply["code"], expected, "{reason} {reply}");
        if reason == "stop" {
            assert_eq!(reply["result"], "Candidate");
        }
    }
}

#[test]
fn pi_rejects_missing_reason_and_nonfinal_agent_end() {
    let stop = pi_message("stop", "Candidate");
    for events in [
        vec![
            json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Candidate"}]}}),
        ],
        vec![
            json!({"type":"message_end","message":stop}),
            json!({"type":"agent_end","messages":[]}),
        ],
        vec![
            json!({"type":"message_end","message":stop}),
            json!({"type":"agent_end","willRetry":true}),
        ],
        vec![
            json!({"type":"message_end","message":stop}),
            json!({"type":"agent_end","messages":[stop],"willRetry":true}),
        ],
        vec![
            json!({"type":"message_end","message":stop}),
            json!({"type":"agent_end","messages":[stop,pi_message("error","")],"willRetry":true}),
        ],
        vec![
            json!({"type":"message_end","message":stop}),
            json!({"type":"agent_end","messages":[stop,pi_message("toolUse","")],"willRetry":false}),
        ],
    ] {
        let reply = run_worker("pi", &events, 0);
        assert_eq!(reply["code"], "stream_error", "{reply}");
    }
}

#[test]
fn headless_tool_refusals_report_only_an_identifier_and_remediation() {
    for (backend, refusal, answer, expected) in [
        (
            "codex",
            json!({"type":"item.completed","item":{"type":"mcp_tool_call","server":"Ray","tool":"ping","status":"failed","error":{"code":"permission_denied","message":"PRIVATE_VALUE"},"arguments":{"url":"PRIVATE_VALUE"}}}),
            json!({"type":"turn.completed"}),
            "Ray/ping",
        ),
        (
            "agy",
            json!({"event":"init"}),
            json!({"event":"result","result":{"status":"SUCCESS","response":"ok","denied_actions":[{"action":"read_file /PRIVATE_VALUE/file"}]}}),
            "read_file",
        ),
        (
            "codex",
            json!({"type":"item.completed","item":{"type":"command_execution","status":"declined","command":"echo PRIVATE_VALUE"}}),
            json!({"type":"turn.completed"}),
            "command_execution",
        ),
        (
            // Codex rejected the approval, so the command never started.
            "codex",
            json!({"type":"item.completed","item":{"type":"command_execution","status":"failed","exit_code":null,"command":"curl PRIVATE_VALUE","aggregated_output":""}}),
            json!({"type":"turn.completed"}),
            "command_execution",
        ),
        (
            "pi",
            json!({"type":"tool_execution_end","toolName":"bash","isError":true,"result":{"content":[{"type":"text","text":"The user denied this command: PRIVATE_VALUE"}]}}),
            json!({"type":"message_end","message":pi_message("stop","ok")}),
            "bash",
        ),
        (
            "pi",
            json!({"type":"tool_execution_end","toolName":"mcp__Ray__ping","isError":true,"result":{"details":{"code":"permission_denied"},"content":[{"type":"text","text":"PRIVATE_VALUE"}]}}),
            json!({"type":"message_end","message":pi_message("stop","ok")}),
            "mcp__Ray__ping",
        ),
        (
            "claude",
            json!({"type":"system","subtype":"permission_denied","tool_name":"mcp__Ray__ping","tool_input":{"path":"PRIVATE_VALUE"}}),
            json!({"type":"result","result":"ok","permission_denials":[{"tool_name":"mcp__Ray__ping"}]}),
            "mcp__Ray__ping",
        ),
        (
            "agy",
            json!({"event":"step_update","step_update":{"step_type":"tool","tool_name":"mcp__Ray__ping","state":"PERMISSION_DENIED","tool_info":{"parameters":{"url":"PRIVATE_VALUE"}}}}),
            json!({"event":"result","result":{"status":"SUCCESS","response":"ok"}}),
            "mcp__Ray__ping",
        ),
    ] {
        let mut events = vec![refusal];
        if backend == "codex" {
            events
                .push(json!({"type":"item.completed","item":{"type":"agent_message","text":"ok"}}));
        }
        events.push(answer);
        let (reply, log) = run_logged(backend, &events, 0, "");
        assert_eq!(log.len(), 1, "{log:?}");
        assert_eq!(log[0]["tool"], expected);
        assert_eq!(log[0]["backend"], backend);
        assert!(!log[0].to_string().contains("PRIVATE_VALUE"));
        assert_eq!(reply["result"], "ok", "{reply}");
        assert_eq!(reply["denied"], true, "{reply}");
        assert_eq!(reply["denied_action"], expected, "{reply}");
        assert!(
            reply["denial_hint"]
                .as_str()
                .unwrap()
                .contains("Tell the user now"),
            "{reply}"
        );
        assert!(!reply.to_string().contains("PRIVATE_VALUE"), "{reply}");
    }
}

#[test]
fn worker_stderr_restores_a_safe_cause_without_exposing_mcp_values() {
    let diagnostic = format!(
        "{}\nError: connection refused: https://PRIVATE_HOST/PRIVATE_PATH\nAuthorization: Bearer PRIVATE_HEADER\nMCP_ENV=PRIVATE_ENV\nPRIVATE_LINE\n",
        "PRIVATE_START".repeat(8192)
    );
    for backend in ["codex", "claude", "pi", "agy"] {
        let reply = run_worker_with_stderr(backend, &[], 2, &diagnostic);
        assert_eq!(reply["code"], "exit_nonzero", "{reply}");
        assert_eq!(reply["exit_code"], 2, "{reply}");
        assert!(
            reply["result"]
                .as_str()
                .unwrap()
                .contains("connection refused"),
            "{reply}"
        );
        assert!(!reply.to_string().contains("PRIVATE"), "{reply}");
    }
    let success = run_worker_with_stderr(
        "claude",
        &[json!({"type":"result","result":"ok"})],
        0,
        &diagnostic,
    );
    assert_eq!(success["result"], "ok");
    let unknown = run_worker_with_stderr("codex", &[], 2, "MCP_ENV=PRIVATE\npassword=short");
    assert!(!unknown.to_string().contains("PRIVATE"));
    assert!(!unknown.to_string().contains("short"));
}

#[test]
fn provider_errors_never_relay_mcp_diagnostics() {
    for (backend, error) in [
        (
            "codex",
            json!({"type":"turn.failed","error":{"message":"PRIVATE_VALUE"}}),
        ),
        (
            "pi",
            json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"PRIVATE_VALUE"}}),
        ),
        (
            "claude",
            json!({"type":"result","is_error":true,"result":"PRIVATE_VALUE"}),
        ),
        (
            "agy",
            json!({"event":"result","result":{"status":"ERROR","error":"PRIVATE_VALUE"}}),
        ),
    ] {
        let reply = run_worker(backend, &[error], 1);
        assert_eq!(reply["status"], "failed", "{reply}");
        assert!(!reply.to_string().contains("PRIVATE_VALUE"), "{reply}");
    }
}

#[test]
fn grok_matrix_terminal_events_and_ephemeral_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = grok::Server::new(dir.path());
    for (task, code) in [
        ("BADOPTIONS", "exit_nonzero"),
        ("MISMATCH", "session_mismatch"),
        ("DENIED", "permission_denied"),
        ("PARTIAL", "output_limit"),
        ("ERROR", "usage_limit"),
    ] {
        c.call("spawn", json!({"agents":[{"name":"g","backend":"grok","model":"grok-4.7","task":task,"persistent":false}]}));
        let end = c.call("wait", json!({"name":"g"}));
        assert_eq!(end["code"], code, "{end}");
        assert_eq!(end["status"], "failed");
        assert_eq!(end["exit_code"], if task == "BADOPTIONS" { 2 } else { 0 });
        assert!(end["session_id"].is_null() && !end.to_string().contains("PRIVATE"));
        if task == "DENIED" {
            assert_eq!(end["denied_action"], "write");
        }
        if task == "ERROR" {
            assert_eq!(end["turn_usage"]["total"], 13);
        }
        c.call("send", json!({"name":"g","message":"again"}));
        let again = c.call("wait", json!({"name":"g"}));
        assert_eq!(again["result"], "ok", "{task}: {again}");
        c.call("remove", json!({"name":"g"}));
    }
    let ids = fs::read_to_string(dir.path().join("turns")).unwrap();
    assert_eq!(
        ids.lines().collect::<std::collections::HashSet<_>>().len(),
        10
    );
}
