//! Exercise the real MCP process with an isolated, scripted CLIs.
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
        .env("HOME", p)
        .env("REX_BLOCK", "block:manager")
        .env("PARLEY_WAKE", "fixture")
        .env("PARLEY_COORDINATOR", "fixture")
        .env("PARLEY_SCREEN", "fixture")
        .env("PARLEY_PENDING_REQUESTS", "fixture")
        .env("PARLEY_HOOK_TEST", "fixture")
        .env("PARLEY_HOOK_ANOTHER", "fixture")
        .env("CODEX_HOME", &home)
        .env("PATH", format!("{}:/bin:/usr/bin", p.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut wait = requests(&mut child);
    let spawned = wait(
        "spawn_agent",
        json!({"backend":"codex","model":"test-gpt","effort":"high","name":"worker","permissions":"read-only","group":"  Próby  ","task":"check"}),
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
            json!({"backend":"codex","model":"test-gpt","effort":"high","name":name,"permissions":"read-only","task":"check"}),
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
            json!({"backend":backend,"model":model,"effort":"high","name":backend,"permissions":"read-only","persistent":false,"task":"check"}),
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
            json!({"backend":backend,"model":model,"effort":"high","name":name,"permissions":"read-only","persistent":false,"task":"check"}),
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
    let many: Vec<_> = (0..4).map(|i| json!({"backend":"codex","model":"test-gpt","effort":"high","name":format!("batch{i}"),"permissions":"read-only","task":"check"})).collect();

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
            && flags.contains("--sandbox read-only"),
        "{flags}"
    );
    assert!(flags.contains(r#"mcp_servers={"fixture.test".enabled=false,"second".enabled=false}"#));
    assert!(!flags.contains("PRIVATE_MARKER"));

    assert_eq!(result["code"], "rate_limit", "{result}");
}

fn run_worker(backend: &str, events: &[Value], exit: u8) -> Value {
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
exit {exit}
"#
        ),
    )
    .unwrap();
    fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
    let mut file = fs::File::create(p.join("events")).unwrap();
    for event in events {
        writeln!(file, "{event}").unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_parley"))
        .args(["team", "serve"])
        .current_dir(p)
        .env_clear()
        .env("HOME", p)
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
    reply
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
