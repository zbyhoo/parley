//! Exercise the real CLI and shared cache with isolated HOME and fake providers.
mod common;
#[path = "common/grok.rs"]
pub mod grok;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CACHE: &str = ".local/state/parley/quota";

fn parley(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.env_clear()
        .envs(common::env(root))
        .env("PATH", root)
        .current_dir(root);
    cmd
}

fn cli(root: &Path, name: &str, body: &str) {
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn grok_probe(root: &Path, body: &str) {
    cli(
        root,
        "grok",
        &format!(
            r#"
if test "$*" = --version; then echo 'grok 2.0.31 [unified]'; exit; fi
test "$*" = 'usage --json'
{body}"#
        ),
    );
}

const GROK: &str = r#"
echo grok >> "$HOME/grok.calls"
echo '{"status":"ok","period":"weekly","usedPercent":10,"resetsAt":"2100-01-01T00:00:00Z"}'
"#;

fn run(root: &Path) -> Value {
    let out = parley(root).args(["quota", "--json"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    serde_json::from_slice(&out.stdout).unwrap()
}

fn provider<'a>(all: &'a Value, backend: &str) -> &'a Value {
    all.as_array()
        .unwrap()
        .iter()
        .find(|p| p["backend"] == backend)
        .unwrap()
}

fn check_cache(root: &Path) {
    for entry in fs::read_dir(root.join(CACHE)).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = fs::read_to_string(path).unwrap();
        for word in [
            "PRIVATE",
            "accountId",
            "session_id",
            "conversation_id",
            "usageScopes",
            "gemini-weekly",
            "3p-5h",
            "description",
            "credits",
            root.to_str().unwrap(),
        ] {
            assert!(!text.contains(word), "{text}");
        }
    }
}

const AGY: &str = r#"
test "$*" = "usage --json"
echo agy >> "$HOME/agy.calls"
echo '{"accountId":"PRIVATE","groups":[{"display_name":"PRIVATE","buckets":[{"disabled":true},{"remaining_fraction":0.1325,"description":"PRIVATE","reset_time":"2100-01-01T01:00:00.123+01:00"},{"remaining_amount":16}]}]}'
"#;

const CODEX: &str = r#"
test "$*" = "app-server"
echo codex >> "$HOME/codex.calls"
IFS= read -r init
case "$init" in *'"method":"initialize"'*) ;; *) exit 1 ;; esac
echo '{"id":1,"result":{"userAgent":"PRIVATE"}}'
IFS= read -r ready
test "$ready" = '{"method":"initialized"}'
IFS= read -r request
test "$request" = '{"id":2,"method":"account/rateLimits/read","params":{"excludeResetCreditDetails":true}}'
echo '{"method":"notice","params":{"text":"PRIVATE"}}'
echo '{"id":2,"result":{"accountId":"PRIVATE","rateLimits":{"credits":{"balance":"PRIVATE"},"limitName":"PRIVATE","primary":{"windowDurationMins":300,"usedPercent":94,"resetsAt":4102444800},"secondary":{"usedPercent":0,"resetsAt":null}}}}'
"#;

#[test]
fn probes_do_not_inherit_the_coordinators_wake_channel() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    let guard = r#"test -z "${PARLEY_WAKE+x}${PARLEY_COORDINATOR+x}${PARLEY_PENDING_REQUESTS+x}${PARLEY_HOOK_SESSION+x}${PARLEY_HOOK_BINDING+x}${PARLEY_HOOK_ACCESS+x}${PARLEY_HOOK_OPTIONS+x}${PARLEY_HOOK_FUTURE+x}""#;
    for (name, body) in [("agy", AGY), ("codex", CODEX)] {
        cli(d, name, &format!("{guard}\n{body}"));
    }
    grok_probe(d, &format!("{guard}\n{GROK}"));
    let out = parley(d)
        .env("PARLEY_WAKE", "PRIVATE")
        .env("PARLEY_COORDINATOR", "1")
        .env("PARLEY_PENDING_REQUESTS", "1")
        .env("PARLEY_HOOK_SESSION", "PRIVATE")
        .env("PARLEY_HOOK_BINDING", "PRIVATE")
        .env("PARLEY_HOOK_OPTIONS", "PRIVATE")
        .env("PARLEY_HOOK_ACCESS", "PRIVATE")
        .env("PARLEY_HOOK_FUTURE", "PRIVATE")
        .args(["quota", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let all: Value = serde_json::from_slice(&out.stdout).unwrap();
    for name in ["agy", "codex", "grok"] {
        assert_eq!(provider(&all, name)["status"], "ok");
    }
}

#[test]
fn cli_normalizes_limits_and_never_saves_account_data() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    cli(d, "agy", AGY);
    cli(d, "codex", CODEX);
    cli(d, "claude", ": > invoked");
    cli(d, "pi", ": > invoked");
    let all = run(d);
    assert!(!all.to_string().contains("PRIVATE"));
    assert_eq!(all.as_array().unwrap().len(), 5);
    assert_eq!(provider(&all, "grok")["status"], "unknown");
    assert_eq!(provider(&all, "grok")["reason"], "not_installed");
    let agy = provider(&all, "agy");
    assert_eq!(agy["status"], "ok");
    assert_eq!(agy["windows"].as_array().unwrap().len(), 2);
    assert_eq!(agy["windows"][0]["remaining_percent"], 13.25);
    assert_eq!(agy["windows"][0]["resets_at_ms"], 4102444800123u64);
    assert!(agy["windows"][1]["remaining_percent"].is_null());
    assert!(agy["windows"][1]["label"].as_str().unwrap().contains("16"));
    let codex = provider(&all, "codex");
    assert_eq!(codex["status"], "ok");
    assert_eq!(codex["windows"][0]["remaining_percent"], 6.0);
    assert_eq!(codex["windows"][0]["resets_at_ms"], 4102444800000u64);
    assert_eq!(codex["windows"][1]["remaining_percent"], 100.0);
    assert_eq!(provider(&all, "claude")["status"], "unknown");
    assert_eq!(provider(&all, "pi")["status"], "local");
    let out = parley(d).arg("quota").output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("13.25%") && text.contains("6%") && text.contains("16 jedn."));
    assert!(!d.join("invoked").exists());
    check_cache(d);
}

#[test]
fn missing_invalid_partial_and_oversized_data_stay_unknown() {
    for body in [
        "echo '{}'",
        "echo 'not JSON'",
        r#"echo '{"groups":[{"buckets":[{"remaining_fraction":0.5},{}]}]}'"#,
        r#"echo '{"groups":[{"buckets":[{"remaining_fraction":1.1}]}]}'"#,
        r#"echo '{"groups":[{"buckets":[{"remaining_amount":-1}]}]}'"#,
        r#"echo '{"groups":[{"buckets":[{"remaining_amount":5}]}]}'; exit 2"#,
        r#"printf '%300000s' ' '; echo '{"groups":[{"buckets":[{"remaining_fraction":0.5}]}]}'"#,
    ] {
        let root = tempfile::tempdir().unwrap();
        let d = root.path();
        cli(d, "agy", body);
        cli(
            d,
            "codex",
            &CODEX.replace("\"usedPercent\":94", "\"usedPercent\":101"),
        );
        let all = run(d);
        for name in ["agy", "codex"] {
            let p = provider(&all, name);
            assert_eq!(p["status"], "unknown", "{body}: {p}");
            assert!(p["read_at_ms"].is_null() && p["windows"] == json!([]));
        }
    }
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    for args in [["quota", "--refresh"], ["quota", "--no-monitor"]] {
        assert!(!parley(d).args(args).output().unwrap().status.success());
    }
    let all = run(d);
    assert_eq!(provider(&all, "agy")["status"], "unknown");
    assert_eq!(provider(&all, "codex")["status"], "unknown");
}

#[test]
fn independent_throttling_keeps_stale_values_after_failure() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    cli(d, "agy", AGY);
    cli(d, "codex", CODEX);
    run(d);
    let path = d.join(CACHE).join("agy.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["read_at_ms"] = json!(1);
    record["attempted_at_ms"] = json!(1);
    fs::write(path, record.to_string()).unwrap();
    cli(d, "agy", "echo failed >> agy.calls; exit 1");
    for _ in 0..2 {
        let all = run(d);
        let agy = provider(&all, "agy");
        assert_eq!(agy["status"], "stale");
        assert_eq!(agy["windows"][0]["remaining_percent"], 13.25);
        assert_eq!(provider(&all, "codex")["status"], "ok");
    }
    assert_eq!(
        fs::read_to_string(d.join("agy.calls")).unwrap(),
        "agy\nfailed\n"
    );
    assert_eq!(
        fs::read_to_string(d.join("codex.calls")).unwrap(),
        "codex\n"
    );
}

#[test]
fn parallel_sessions_share_a_single_read_per_provider() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    cli(d, "agy", &format!("/bin/sleep 0.1\n{AGY}"));
    cli(d, "codex", CODEX);
    grok_probe(d, GROK);
    let sessions: Vec<_> = (0..6)
        .map(|i| {
            let project = d.join(format!("project{i}"));
            fs::create_dir(&project).unwrap();
            parley(d)
                .current_dir(project)
                .args(["quota", "--json"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for session in sessions {
        let out = session.wait_with_output().unwrap();
        let all = serde_json::from_slice(&out.stdout).unwrap();
        for name in ["agy", "codex", "grok"] {
            assert_eq!(provider(&all, name)["status"], "ok");
        }
    }
    for name in ["agy", "codex", "grok"] {
        assert_eq!(
            fs::read_to_string(d.join(format!("{name}.calls"))).unwrap(),
            format!("{name}\n")
        );
    }
    check_cache(d);
}

const HANG: &str = r#"
trap '' TERM INT HUP
/bin/sleep 30 &
echo "$$ $!" > "$0.pids"
wait
"#;

#[track_caller]
fn until(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "deadline exceeded"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Starting a fixture can involve several execs. Only count cleanup time
// after the mock has published its PIDs and received the test signal.
#[track_caller]
fn started(child: &mut std::process::Child, markers: &[impl AsRef<Path> + std::fmt::Debug]) {
    let start = Instant::now();
    while !markers
        .iter()
        .all(|p| fs::read_to_string(p).is_ok_and(|s| s.ends_with('\n')))
    {
        assert!(
            child.try_wait().unwrap().is_none(),
            "early exit before {markers:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "missing {markers:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_gone(path: &Path) {
    let pids = fs::read_to_string(path).unwrap();
    for pid in pids.split_whitespace() {
        let pid = pid.parse::<i32>().unwrap();
        until(|| unsafe { libc::kill(pid, 0) } == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH));
    }
}

#[test]
fn timeout_bounds_both_probes_and_kills_descendants() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    cli(d, "agy", HANG);
    cli(d, "codex", HANG);
    let start = Instant::now();
    let all = run(d);
    assert!(start.elapsed() < Duration::from_secs(5));
    for name in ["agy", "codex"] {
        assert_eq!(provider(&all, name)["status"], "unknown");
        assert_eq!(provider(&all, name)["reason"], "timeout");
        assert_gone(&d.join(format!("{name}.pids")));
    }
}

#[test]
fn grok_matrix_interrupt_terminate_and_hangup_cancel_all_groups() {
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let root = tempfile::tempdir().unwrap();
        let d = root.path();
        cli(d, "agy", HANG);
        cli(d, "codex", HANG);
        grok_probe(d, HANG);
        let mut cmd = parley(d)
            .arg("quota")
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let paths = [
            d.join("agy.pids"),
            d.join("codex.pids"),
            d.join("grok.pids"),
        ];
        started(&mut cmd, &paths);
        assert_eq!(unsafe { libc::kill(cmd.id() as i32, sig) }, 0);
        until(|| cmd.try_wait().unwrap().is_some());
        assert!(!cmd.wait().unwrap().success());
        for path in paths {
            assert_gone(&path);
        }
    }
}

#[test]
fn successful_leader_does_not_leave_a_detached_pipe_writer() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    cli(
        d,
        "agy",
        &format!(
            r#"
        /bin/sleep 30 >/dev/null &
        echo "$!" > child.pid
        {AGY}
    "#
        ),
    );
    assert_eq!(provider(&run(d), "agy")["status"], "ok");
    assert_gone(&d.join("child.pid"));
}

#[test]
fn only_structured_claude_events_reach_other_sessions() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    cli(d, "agy", "exit 1");
    cli(d, "codex", "exit 1");
    cli(
        d,
        "claude",
        r#"
        /bin/cat >/dev/null
        echo '{"type":"system","subtype":"init","session_id":"PRIVATE"}'
        echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"seven_day","utilization":0.93,"resetsAt":4102444800,"accountId":"PRIVATE"}}'
        echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","utilization":-1}}'
        echo '{"type":"result","is_error":false,"result":"PRIVATE","rate_limit_info":{"status":"rejected"}}'
    "#,
    );
    let mut server = parley(d)
        .env("PATH", format!("{}:/bin:/usr/bin", d.display()))
        .args(["team", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(server.stdout.take().unwrap());
    for (name, args) in [
        (
            "spawn",
            json!({"agents":[{"name":"worker","backend":"claude","model":"fixture","effort":"high","task":"PRIVATE"}]}),
        ),
        ("wait", json!({"name":"worker"})),
    ] {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(server.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }
    drop(server.stdin.take());
    assert!(server.wait().unwrap().success());
    let all = run(d);
    let claude = provider(&all, "claude");
    assert_eq!(claude["status"], "behind");
    assert_eq!(claude["headroom"], -93);
    assert_eq!(claude["windows"][0]["remaining_percent"], 7.0);
    assert_eq!(claude["windows"][0]["scope"], "seven_day");
    assert_eq!(claude["windows"][0]["resets_at_ms"], 4102444800000u64);
    check_cache(d);
}

#[test]
fn monitor_is_a_read_only_consumer_even_before_the_first_probe() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    cli(d, "agy", AGY);
    cli(d, "codex", CODEX);
    let monitor = || parley(d).args(["monitor", "--once"]).output().unwrap();
    assert!(monitor().status.success());
    assert!(!d.join(".local").exists());
    for name in ["agy.calls", "codex.calls"] {
        assert!(!d.join(name).exists());
    }
    run(d);
    let out = monitor();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("zostało 14%  limit 1.2"), "{text}");
    assert!(text.contains("zostało 6% mało  5 h"), "{text}");
    assert_eq!(text.matches("mało").count(), 1, "{text}");
    assert!(!text.contains("PRIVATE"));
}

#[test]
fn protocol_errors_and_large_unterminated_replies_are_not_measurements() {
    for script in [
        CODEX.replace(r#""id":2,"result""#, r#""id":3,"result""#),
        CODEX.replace(r#""id":2,"result""#, r#""id":2,"error":{},"result""#),
        format!("{CODEX}\nexit 1"),
        "printf '%300000s' ' '".into(),
    ] {
        let root = tempfile::tempdir().unwrap();
        let d = root.path();
        cli(d, "codex", &script);
        assert_eq!(provider(&run(d), "codex")["status"], "unknown");
    }
}

#[test]
fn catalog_refresh_is_detached_and_reaped_while_the_host_lives() {
    for host in ["codex", "claude", "pi"] {
        let root = tempfile::tempdir().unwrap();
        let d = root.path();
        cli(d, host, "echo ready > host; read -r line || exit 0");
        cli(
            d,
            "agy",
            r#"
            test "$1" = models
            echo "$PPID" > supervisor
            while ! test -f release; do /bin/sleep 0.02; done
            echo fixture-2
        "#,
        );
        let mut child = parley(d)
            .args([host, "--private"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = d.join("supervisor");
        started(&mut child, &[&d.join("host"), &pid]);
        let supervisor = fs::read_to_string(&pid)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap();
        let group = unsafe { libc::getpgid(supervisor) };
        fs::write(d.join("release"), "").unwrap();
        until(|| d.join(".config/parley/agy-models.json").exists());
        assert_eq!(group, supervisor);
        assert_ne!(group, unsafe { libc::getpgid(child.id() as i32) });
        assert_gone(&pid);
        assert!(child.try_wait().unwrap().is_none());
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn catalog_interrupts_clean_up_the_entire_probe_group() {
    for args in [
        &["models"][..],
        &["models", "--refresh"],
        &["team", "refresh-agy"],
    ] {
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let root = tempfile::tempdir().unwrap();
            let d = root.path();
            cli(d, "agy", HANG);
            let mut child = parley(d)
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let pids = d.join("agy.pids");
            started(&mut child, &[&pids]);
            assert_eq!(unsafe { libc::kill(child.id() as i32, sig) }, 0);
            until(|| child.try_wait().unwrap().is_some());
            assert!(!child.wait().unwrap().success());
            assert_gone(&pids);
            assert!(!d.join(".config/parley/agy-models.json").exists());
        }
    }
}

#[test]
fn background_quota_stops_when_its_mcp_owner_exits() {
    for signal in [None, Some(libc::SIGTERM), Some(libc::SIGKILL)] {
        let root = tempfile::tempdir().unwrap();
        let d = root.path();
        let probe = format!("echo \"$PPID\" > \"$0.owner\"\n{HANG}");
        cli(d, "agy", &probe);
        cli(d, "codex", &probe);
        grok_probe(d, &probe);
        let mut server = parley(d)
            .args(["team", "serve"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let paths = [
            d.join("agy.pids"),
            d.join("codex.pids"),
            d.join("grok.pids"),
            d.join("agy.owner"),
        ];
        started(&mut server, &paths);
        if let Some(sig) = signal {
            assert_eq!(unsafe { libc::kill(server.id() as i32, sig) }, 0);
        } else {
            drop(server.stdin.take());
        }
        until(|| server.try_wait().unwrap().is_some());
        for path in paths {
            assert_gone(&path);
        }
    }
}

#[test]
fn quota_helper_never_starts_probes_for_a_missing_server() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    cli(d, "agy", ": > attempted");
    cli(d, "codex", ": > attempted");
    cli(d, "grok", ": > attempted");
    let status = parley(d)
        .args(["team", "refresh-quota", "0"])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!d.join("attempted").exists());
    assert!(!d.join(CACHE).exists());
}

fn wrapped_usage() -> Value {
    json!({
        "conversation_id":"PRIVATE", "status":"SUCCESS",
        "response":"Gemini Models\tWeekly Limit Remaining\t89%",
        "duration_seconds":0, "num_turns":0, "usage":{"input_tokens":0},
        "command":{"name":"usage","data":{"description":"PRIVATE","groups":[
            {"name":"Gemini Models","description":"PRIVATE","buckets":[
                {"id":"gemini-weekly","name":"Weekly Limit Remaining","description":"PRIVATE",
                 "window":"weekly","remaining_fraction":0.893,"reset_time":"2100-01-08T00:00:00Z"},
                {"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h",
                 "remaining_fraction":0.937,"reset_time":"2100-01-01T00:00:00Z"}
            ]},
            {"name":"Claude and GPT models","description":"PRIVATE","buckets":[
                {"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1},
                {"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1}
            ]}
        ]}}
    })
}

fn usage_cli(root: &Path, data: Value) {
    cli(
        root,
        "agy",
        &format!(
            r#"
        if test "$1" = models; then echo fixture-2; echo gemini-4-neon-high; echo claude-opus-5-5-high; exit 0; fi
        test "$*" = "usage --json"
        printf '%s\n' '{data}'
    "#
        ),
    );
}

#[test]
fn wrapped_agy_usage_keeps_named_groups_and_full_windows_without_resets() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    usage_cli(d, wrapped_usage());
    let all = run(d);
    let windows = provider(&all, "agy")["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 4);
    for (w, (scope, label, left, reset)) in windows.iter().zip([
        ("Gemini Models", "7 dni", 89.3, Some(4103049600000u64)),
        ("Gemini Models", "5 h", 93.7, Some(4102444800000)),
        ("Claude and GPT models", "7 dni", 100.0, None),
        ("Claude and GPT models", "5 h", 100.0, None),
    ]) {
        assert_eq!(
            *w,
            json!({"scope":scope, "label":label, "remaining_percent":left, "resets_at_ms":reset})
        );
    }
    let text = String::from_utf8(parley(d).arg("quota").output().unwrap().stdout).unwrap();
    assert!(
        text.contains("Gemini Models · 5 h  93.7%")
            && text.contains("Claude and GPT models · 7 dni  100%"),
        "{text}"
    );
    check_cache(d);
}

#[test]
fn agy_optional_nulls_do_not_hide_active_buckets() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut data = wrapped_usage();
    data["error"] = Value::Null;
    data["command"]["data"]["error"] = Value::Null;
    let buckets = &mut data["command"]["data"]["groups"][0]["buckets"];
    buckets[0]["remaining_amount"] = Value::Null;
    buckets[0]["reset_time"] = Value::Null;
    buckets[0]["disabled"] = Value::Null;
    buckets[1]["remaining_fraction"] = Value::Null;
    buckets[1]["remaining_amount"] = json!(17);
    usage_cli(d, data);
    let all = run(d);
    let windows = &provider(&all, "agy")["windows"];
    assert_eq!(windows[0]["remaining_percent"], 89.3);
    assert_eq!(windows[0]["resets_at_ms"], Value::Null);
    assert_eq!(windows[1]["label"], "5 h · 17 jedn.");
    assert_eq!(windows[1]["remaining_percent"], Value::Null);
}

#[test]
fn wrapped_agy_rejects_wrong_command_failure_or_one_incomplete_bucket() {
    for case in 0..4 {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let mut data = wrapped_usage();
        match case {
            0 => data["command"]["name"] = json!("other"),
            1 => data["status"] = json!("ERROR"),
            2 => {
                let bucket = &mut data["command"]["data"]["groups"][1]["buckets"][1];
                bucket["remaining_fraction"] = Value::Null;
                bucket["remaining_amount"] = Value::Null;
            }
            _ => {
                data["command"]["data"]["groups"][1]["buckets"][1]
                    .as_object_mut()
                    .unwrap()
                    .remove("remaining_fraction");
            }
        }
        usage_cli(d, data);
        let all = run(d);
        let agy = provider(&all, "agy");
        assert_eq!(agy["status"], "unknown");
        assert_eq!(agy["windows"], json!([]));
        assert_eq!(
            agy["reason"],
            if case == 1 {
                "failed"
            } else {
                "invalid_format"
            }
        );
        check_cache(d);
    }
}

#[test]
fn named_limits_reach_monitor_models_and_both_low_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut usage = wrapped_usage();
    let buckets = &mut usage["command"]["data"]["groups"][0]["buckets"];
    // Keep this test independent of the dates of the original sample.
    buckets[0]["reset_time"] = json!("2100-01-01T00:00:00Z");
    buckets[1]["reset_time"] = json!("2100-01-01T01:00:00Z");
    buckets[1]["remaining_fraction"] = json!(0.001);
    // Each pool gets an alarm and warns the agent that uses it.
    usage["command"]["data"]["groups"][1]["buckets"][1]["remaining_fraction"] = json!(0.095);
    usage_cli(d, usage);
    cli(d, "codex", "exit 1");
    cli(
        d,
        "claude",
        r#"
        /bin/cat >/dev/null
        echo '{"type":"system","subtype":"init","session_id":"PRIVATE"}'
        echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":4102444800,"rateLimitType":"five_hour","overageStatus":"rejected","isUsingOverage":false,"unifiedWindows":{"five_hour":{"utilization":0.07,"resetsAt":4102444800,"status":"allowed"},"seven_day":{"utilization":0.06,"resetsAt":4102450000,"status":"allowed"}},"usageScopes":{"accountId":"PRIVATE"}}}'
        echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","unifiedWindows":{"seven_day":{"utilization":0.998,"resetsAt":4102450000,"status":"allowed_warning"}}}}'
        echo '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":4102444800,"rateLimitType":"five_hour"}}'
        echo '{"type":"result","is_error":false,"result":"done"}'
    "#,
    );
    let all = run(d);
    let mut server = parley(d)
        .env("PATH", format!("{}:/bin:/usr/bin", d.display()))
        .args(["team", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(server.stdout.take().unwrap());
    writeln!(
        server.stdin.as_mut().unwrap(),
        "{}",
        json!({"id":2,"method":"initialize","params":{}})
    )
    .unwrap();
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let init: Value = serde_json::from_str(&line).unwrap();
    let guide = init["result"]["instructions"].as_str().unwrap();
    let pools: Vec<_> = guide
        .lines()
        .filter(|l| l.starts_with("Quota agy "))
        .collect();
    assert_eq!(pools.len(), 2);
    for pool in ["Gemini Models", "Claude and GPT models"] {
        assert!(
            pools
                .iter()
                .any(|line| line.contains(pool) && line.contains("\"low\""))
        );
    }
    assert!(!guide.contains("PRIVATE"));
    let mut call = |name: &str, args: Value| -> Value {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        writeln!(server.stdin.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        if name == "spawn" {
            let page: Value =
                serde_json::from_str(reply["result"]["content"][1]["text"].as_str().unwrap())
                    .unwrap();
            let events = page["events"].as_array().unwrap();
            assert_eq!(events.len(), 2);
            for pool in ["Gemini Models", "Claude and GPT models"] {
                assert!(
                    events
                        .iter()
                        .any(|e| e["summary"].as_str().unwrap().contains(pool))
                );
            }
        }
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let jobs = call(
        "spawn",
        json!({"agents":[
            {"name":"a","backend":"agy","model":"gemini-4-neon-high","effort":"high"},
            {"name":"b","backend":"agy","model":"claude-opus-5-5-high","effort":"high"},
            {"name":"c","backend":"claude","model":"fixture","effort":"high","task":"check"}
        ]}),
    );
    let rows = jobs[0]["quota"]["agy"]["pools"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r["status"] == "low"));
    assert!(jobs[0]["quota"]["agy"].get("status").is_none());
    assert!(jobs[1].get("quota").is_none());
    // Claude can also report a change before its turn ends.
    let mut answer = call("wait", json!({"name":"c","ack":[1,2]}));
    if answer["interrupted"] == true {
        answer = call("wait", json!({"name":"c","ack":[3]}));
    }
    assert_eq!(answer["status"], "done");
    let models = call("models", json!({}));
    // Simulate five minutes with only five-hour updates. The weekly
    // measurement is still low. Refreshing it must not warn a second time.
    let path = d.join(CACHE).join("claude.json");
    let original = fs::read(&path).unwrap();
    let mut partial: Value = serde_json::from_slice(&original).unwrap();
    partial["observed"]["seven_day"] = json!(partial["read_at_ms"].as_u64().unwrap() - 300_000);
    fs::write(&path, partial.to_string()).unwrap();
    let stale = &call("models", json!({}))["claude"]["quota"];
    assert_eq!(stale["status"], "stale");
    assert!(stale["age_seconds"].as_u64().unwrap() >= 300);
    assert_eq!(stale["windows"], models["claude"]["quota"]["windows"]);
    assert!(
        call("wait", json!({"name":"c"}))
            .get("quota_warning")
            .is_none()
    );
    fs::write(&path, original).unwrap();
    let same_limit = call("wait", json!({"name":"c"}));
    assert_eq!(same_limit["backend"], "claude");
    assert!(same_limit.get("quota_warning").is_none());
    drop(server.stdin.take());
    assert!(server.wait().unwrap().success());
    let agy = &jobs[0]["quota_warning"]["window"];
    assert_eq!(agy["scope"], "Gemini Models");
    assert_eq!(agy["remaining_percent"], 0.1);
    let other = &jobs[1]["quota_warning"]["window"];
    assert_eq!(other["scope"], "Claude and GPT models");
    let claude = &answer["quota_warning"]["window"];
    assert_eq!(claude["scope"], "seven_day");
    assert_eq!(claude["remaining_percent"], 0.2);
    assert_eq!(
        models["agy"]["quota"]["windows"],
        provider(&all, "agy")["windows"]
    );
    let windows = &models["claude"]["quota"]["windows"];
    assert_eq!(windows.as_array().unwrap().len(), 2);
    assert_eq!(windows[0]["remaining_percent"], 93.0);
    assert_eq!(windows[1], *claude);
    let quota = run(d);
    assert_eq!(provider(&quota, "claude")["windows"], *windows);
    assert_eq!(provider(&quota, "codex")["reason"], "failed");
    let text = String::from_utf8(parley(d).arg("quota").output().unwrap().stdout).unwrap();
    assert!(
        text.contains("błąd odczytu") && text.contains("7 dni  0.2%") && text.contains("5 h  93%"),
        "{text}"
    );
    let monitor = parley(d).args(["monitor", "--once"]).output().unwrap();
    assert!(monitor.status.success());
    let text = String::from_utf8(monitor.stdout).unwrap();
    for row in [
        "zostało 90%  7 dni · Gemini Models",
        "zostało <1% mało  5 h · Gemini Models",
        "zostało 100%  7 dni · Claude and GPT models",
        "zostało 10% mało  5 h · Claude and GPT models",
        "zostało 93%  5 h",
        "zostało <1% mało  7 dni",
    ] {
        assert!(text.contains(row), "missing {row:?} in {text}");
    }
    assert_eq!(text.matches("<1% mało").count(), 2, "{text}");
    assert_eq!(text.matches("mało").count(), 3, "{text}");
    check_cache(d);
}

#[test]
fn an_expired_claude_login_is_explained_and_never_leaves_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Requests with a valid login are covered by unit tests with stand-ins.
    // An expired one never reaches the network. Tools from PATH are ignored.
    for name in ["claude", "curl", "security"] {
        cli(d, name, ": > \"$HOME/invoked\"");
    }
    let config = d.join("config");
    fs::create_dir(&config).unwrap();
    let login = config.join(".credentials.json");
    let text = r#"{"claudeAiOauth":{"accessToken":"PRIVATE","expiresAt":1}}"#;
    fs::write(&login, text).unwrap();
    let quota = |args: &[&str]| {
        let out = parley(d)
            .env("CLAUDE_CONFIG_DIR", &config)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let all: Value = serde_json::from_str(&quota(&["quota", "--json"])).unwrap();
    assert_eq!(provider(&all, "claude")["status"], "unknown");
    assert_eq!(provider(&all, "claude")["reason"], "expired");
    let shown = quota(&["quota"]);
    assert!(shown.contains("logowanie Claude Code wygasło"), "{shown}");
    assert!(!shown.contains("PRIVATE") && !all.to_string().contains("PRIVATE"));
    assert!(!d.join("invoked").exists());
    assert_eq!(fs::read_to_string(&login).unwrap(), text);
    check_cache(d);
}

#[test]
fn models_give_no_hint_for_a_missing_cli_and_its_login_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    cli(d, "agy", "exit 1");
    fs::create_dir(d.join(".claude")).unwrap();
    fs::write(
        d.join(".claude/.credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"PRIVATE","expiresAt":1}}"#,
    )
    .unwrap();
    // Reading the login would give "expired" or "consent" here.
    assert_eq!(provider(&run(d), "claude")["reason"], "not_installed");
    let mut server = parley(d)
        .args(["team", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut out = BufReader::new(server.stdout.take().unwrap());
    let mut line = String::new();
    for (method, params) in [
        ("initialize", json!({})),
        ("tools/call", json!({"name":"models","arguments":{}})),
    ] {
        let request = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        writeln!(input, "{request}").unwrap();
        line.clear();
        out.read_line(&mut line).unwrap();
    }
    drop(input);
    assert!(server.wait().unwrap().success());
    let reply: Value = serde_json::from_str(&line).unwrap();
    let models: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    for name in ["claude", "codex", "grok"] {
        let quota = &models[name]["quota"];
        assert_eq!(quota["reason"], "not_installed");
        assert!(quota.get("hint").is_none(), "{quota}");
    }
    assert_eq!(models["agy"]["quota"]["reason"], "failed");
    assert_eq!(models["agy"]["quota"]["hint"], "błąd odczytu");
}

#[test]
fn quota_explains_unknown_without_repeating_provider_output() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    cli(d, "agy", "echo PRIVATE");
    let all = run(d);
    assert_eq!(provider(&all, "agy")["reason"], "invalid_format");
    assert_eq!(provider(&all, "codex")["reason"], "not_installed");
    let text = String::from_utf8(parley(d).arg("quota").output().unwrap().stdout).unwrap();
    assert!(
        text.contains("nieznany format")
            && text.contains("brak programu")
            && !text.contains("PRIVATE"),
        "{text}"
    );
    check_cache(d);
}

#[test]
fn grok_matrix_plan_and_cache() {
    let root = tempfile::tempdir().unwrap();
    let d = root.path();
    grok::install(d);
    let mut c = grok::Server::start(
        parley(d)
            .args(["team", "serve"])
            .env("GROK_HOME", d.join("overlay"))
            .env("PARLEY_GROK_SOURCE", d.join("personal"))
            .env("PARLEY_GROK_HOME_SET", "1")
            .env("PARLEY_GROK_AUTH_PATH", d.join("personal/auth.json"))
            .env("PARLEY_GROK_AUTH_SET", "0"),
    );
    let mut models = c.call("models", json!({}));
    until(|| {
        if models["grok"]["quota"]["status"] == "ok" {
            return true;
        }
        models = c.call("models", json!({}));
        false
    });
    let quota = &models["grok"]["quota"];
    assert_eq!(quota["source"], "grok usage --json");
    assert!(quota["headroom"].is_null());
    assert_eq!(quota["windows"][0]["remaining_percent"], 87.5);
    assert_eq!(quota["windows"][0]["resets_at_ms"], 4102444800000u64);
    drop(c);
    let all = run(d);
    assert_eq!(
        all.as_array()
            .unwrap()
            .iter()
            .filter(|p| p["backend"] == "grok")
            .count(),
        1
    );
    assert!(!all.to_string().contains("PRIVATE"));
    assert_eq!(
        fs::read_to_string(d.join("usage.calls")).unwrap(),
        format!("{}/personal\n", d.display())
    );
    check_cache(d);

    // Even an exhausted plan must no longer raise an alarm after a failed refresh.
    let path = d.join(CACHE).join("grok.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["windows"][0]["remaining_percent"] = json!(0);
    record["failure"] = json!("failed");
    fs::write(path, record.to_string()).unwrap();
    let mut c = grok::Server::start(parley(d).args(["team", "serve"]));
    let list = c.call("list", json!({}));
    assert_eq!(list["quota"]["grok"]["status"], "stale", "{list}");
    assert!(list["quota"]["grok"]["headroom"].is_null());
}

#[test]
fn grok_matrix_no_login_partial_and_malformed() {
    for (body, reason) in [
        ("echo 'Not logged in PRIVATE' >&2; exit 1", "grok_no_login"),
        (
            r#"echo '{"status":"ok","partialFailure":"PRIVATE","usedPercent":1}'"#,
            "failed",
        ),
        ("echo 'PRIVATE'", "invalid_format"),
        (r#"echo '{"status":"apiKey"}'"#, "grok_no_usage"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let d = root.path();
        grok_probe(d, body);
        let all = run(d);
        let row = provider(&all, "grok");
        assert_eq!(row["status"], "unknown");
        assert_eq!(row["reason"], reason, "{row}");
        assert_eq!(row["windows"], json!([]));
        assert!(!row.to_string().contains("PRIVATE"));
        check_cache(d);
    }
}
