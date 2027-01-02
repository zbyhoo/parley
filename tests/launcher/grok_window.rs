//! Exercise the real launcher, generated profile, hooks, MCP server and helper.
use super::{
    grok, run,
    stdio::Client,
    window::{call, hook, plan, server_command, window},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

fn start() -> (String, Client) {
    let args = fs::read_to_string("window.args").unwrap();
    assert!(!args.contains("--rules"));
    let id = args.lines().nth(1).unwrap().to_owned();
    assert_eq!(id.len(), 36);
    assert_eq!(env::var("GROK_SHARED_DAEMON").unwrap(), "0");
    assert_eq!(
        env::var("GROK_AUTO_WAKE").unwrap(),
        if plan() || env::var_os("PARLEY_PRIVATE").is_some() {
            "0"
        } else {
            "1"
        }
    );
    hook(&id, "SessionStart", json!({}));
    hook(
        &id,
        "UserPromptSubmit",
        json!({"prompt_id":"first","prompt":"project task"}),
    );
    // The launcher does not wait for the catalog. The first question reads it.
    assert_eq!(Path::new("models.calls").exists(), args.starts_with("-r\n"));
    let mut s = Client::start(&mut server_command());
    let (models, _) = call(&mut s, &id, "models", json!({}));
    assert_eq!(models["grok"]["coordinator"], true);
    assert_eq!(models["grok"]["available"], true);
    (id, s)
}

fn role() -> Value {
    json!({"name":"reader","backend":"grok","model":"grok-4.7"})
}

#[test]
fn grok_matrix_start_and_resume() {
    if env::var_os("GROK_FIXTURE").is_some() {
        let (id, mut s) = start();
        let args = fs::read_to_string("window.args").unwrap();
        if args.starts_with("-s\n") {
            call(&mut s, &id, "spawn", json!({"agents":[role()]}));
            fs::write("native", &id).unwrap();
            fs::write("team", env::var("PARLEY_RUN").unwrap()).unwrap();
        } else {
            assert!(args.starts_with("-r\n"));
            assert_eq!(id, fs::read_to_string("native").unwrap());
            assert_eq!(
                env::var("PARLEY_RUN").unwrap(),
                fs::read_to_string("team").unwrap()
            );
        }
        let (list, _) = call(&mut s, &id, "list", json!({}));
        assert_eq!(list["agents"][0]["name"], "reader");
        if plan() && args.starts_with("-r\n") {
            let (_, page) = call(
                &mut s,
                &id,
                "send",
                json!({"name":"reader","message":"GATED"}),
            );
            assert_eq!(page["wake"]["state"], "manual");
            fs::write("release", "").unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            while !Path::new("turns").exists() {
                assert!(Instant::now() < until);
                thread::sleep(Duration::from_millis(10));
            }
            let argv = fs::read_to_string("grok.args").unwrap();
            assert!(argv.contains("--sandbox\nread-only\n"));
            assert!(argv.contains("--permission-mode\ndontAsk\n"));
        }
        hook(
            &id,
            "Stop",
            json!({"prompt_id":"first","last_assistant_message":"done"}),
        );
        return;
    }
    for limited in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let d = temp.path();
        grok::install(d);
        let args = if limited {
            &["grok", "--permission-mode", "plan"][..]
        } else {
            &[]
        };
        window(d, args, true);
        let team = fs::read_to_string(d.join("team")).unwrap();
        let sessions = run(d, &["sessions"]);
        assert!(
            sessions.contains(&team) && sessions.contains("grok"),
            "{sessions}"
        );
        window(d, &["resume", &team, "--no-monitor"], true);
        assert_eq!(
            fs::read_to_string(d.join("window.args"))
                .unwrap()
                .contains("--permission-mode\nplan\n"),
            limited
        );
        let err = grok::command(d)
            .env("GROK_HOME", d.join("other"))
            .args(["resume", &team])
            .output()
            .unwrap();
        assert!(
            !err.status.success() && String::from_utf8_lossy(&err.stderr).contains("GROK_HOME")
        );
    }
}

#[test]
fn mail_does_not_hide_grok_helper_during_spawn_or_inbox() {
    if env::var_os("GROK_FIXTURE").is_none() {
        let temp = tempfile::tempdir().unwrap();
        grok::install(temp.path());
        window(temp.path(), &["grok", "--no-monitor"], true);
        return;
    }
    let (a, mut s) = start();
    let mut peer = Client::start(
        Command::new(env!("CARGO_BIN_EXE_parley"))
            .env_clear()
            .env("HOME", env::var_os("HOME").unwrap())
            .env(
                "TEST_PARLEY_RUNTIME",
                env::var_os("TEST_PARLEY_RUNTIME").unwrap(),
            )
            .env("PARLEY_RUN", "peer")
            .args(["team", "serve", "--id", "peer"]),
    );
    let target = env::var("PARLEY_RUN").unwrap();
    let mut send = || {
        let reply = peer.request(
            "tools/call",
            json!({"name":"message","arguments":{"session":target,"message":"CANARY"}}),
        );
        assert_eq!(reply["isError"], false, "{reply}");
    };
    send();
    let mut agent = role();
    agent["task"] = json!("GATED");
    let (_, page) = call(&mut s, &a, "spawn", json!({"agents":[agent]}));
    let command = page["wake"]["command"].as_str().expect("wake command");
    assert_eq!(page["mail"], 1);
    let (inbox, page) = call(&mut s, &a, "inbox", json!({}));
    assert_eq!(inbox["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["wake"]["command"], command);
    assert!(page["mail"].is_null());
    for _ in 0..10 {
        send();
    }
    let (inbox, page) = call(&mut s, &a, "inbox", json!({}));
    assert_eq!(inbox["remaining"], 1);
    assert_eq!(page["mail"], 1);
    assert_eq!(page["wake"]["command"], command);
    let (_, page) = call(&mut s, &a, "inbox", json!({"ack":1}));
    assert!(page["mail"].is_null());
    assert_eq!(page["wake"]["command"], command);
    hook(&a, "Stop", json!({"prompt_id":"first"}));
    send();
    let notice = hook(
        &a,
        "UserPromptSubmit",
        json!({"prompt_id":"wake","prompt":"PARLEY_READY"}),
    );
    assert!(
        notice["systemMessage"]
            .as_str()
            .unwrap()
            .contains("inbox()")
    );
    let (page, block) = call(&mut s, &a, "wait", json!({}));
    assert_eq!(page["status"], "events");
    assert_eq!(page["mail"], 11);
    assert_eq!(page["hint"], "inbox()");
    assert_eq!(block["wake"]["command"], command);
    fs::write("release", "").unwrap();
    call(&mut s, &a, "stop", json!({"name":"reader"}));
}

#[test]
fn grok_matrix_switch_and_wake() {
    if env::var_os("GROK_FIXTURE").is_none() {
        let temp = tempfile::tempdir().unwrap();
        grok::install(temp.path());
        window(temp.path(), &["grok", "--no-monitor"], true);
        return;
    }
    let (a, mut s) = start();
    let b = "00000000-0000-4000-8000-000000000002";
    let mut agent = role();
    agent["task"] = json!("GATED");
    let (_, page) = call(&mut s, &a, "spawn", json!({"agents":[agent]}));
    let command = page["wake"]["command"].as_str().expect("wake command");
    let words: Vec<_> = command.split_whitespace().collect();
    assert_eq!(words.len(), 7);
    assert_eq!(words[1..3], ["team", "wake-grok"]);
    assert_eq!(words[5], a);
    let data = json!({"tool_use_id":"bg","tool_name":"run_terminal_command","tool_input":{"command":command,"block_until_ms":0}});
    assert_eq!(hook(&a, "PreToolUse", data), json!({}));
    // Keep the actual shell alive between Grok and the waiting helper.
    let mut helper = Command::new("/bin/sh")
        .args([
            "-c",
            &format!(r#"{command} & pid=$!; printf %s "$pid" > shell.pid; wait "$pid""#),
        ])
        .stdin(Stdio::null())
        .stdout(fs::File::create("signal").unwrap())
        .spawn()
        .unwrap();
    let path = PathBuf::from(env::var_os("PARLEY_HOOK_ROUTE").unwrap())
        .with_extension(format!("{a}.wake"));
    let until = Instant::now() + Duration::from_secs(5);
    while !fs::read_to_string("shell.pid")
        .is_ok_and(|pid| !pid.is_empty() && fs::read_to_string(&path).as_ref().ok() == Some(&pid))
    {
        assert!(Instant::now() < until && helper.try_wait().unwrap().is_none());
        thread::sleep(Duration::from_millis(10));
    }
    hook(&a, "Stop", json!({"prompt_id":"first"}));
    hook(b, "SessionStart", json!({}));
    let notice = hook(
        b,
        "UserPromptSubmit",
        json!({"prompt_id":"second","prompt":"other"}),
    );
    assert!(
        notice["systemMessage"]
            .as_str()
            .is_some_and(|s| s.contains("w tym samym oknie Groka") && !s.contains("parley resume")),
        "{notice}"
    );
    let (other, _) = call(&mut s, b, "list", json!({}));
    assert_eq!(other["agents"], json!([]));
    let denied = hook(
        &a,
        "PreToolUse",
        json!({"tool_use_id":"late","tool_name":"parley_team__wait"}),
    );
    assert_eq!(denied["hookSpecificOutput"]["permissionDecision"], "deny");
    hook(b, "Stop", json!({"prompt_id":"second"}));
    hook(
        &a,
        "UserPromptSubmit",
        json!({"prompt_id":"third","prompt":"back"}),
    );
    let (back, page) = call(&mut s, &a, "list", json!({}));
    assert_eq!(back["agents"][0]["name"], "reader");
    assert_eq!(page["wake"]["state"], "armed");
    hook(&a, "Stop", json!({"prompt_id":"third"}));
    fs::write("release", "").unwrap();
    assert!(helper.wait().unwrap().success());
    assert_eq!(fs::read_to_string("signal").unwrap(), "PARLEY_READY\n");
    let (result, _) = call(&mut s, &a, "wait", json!({"name":"reader"}));
    assert_eq!(result["result"], "ok", "{result}");
    hook(&a, "Stop", json!({"prompt_id":"automatic"}));
}

#[test]
fn grok_matrix_private() {
    if env::var_os("GROK_FIXTURE").is_some() {
        let (id, mut s) = start();
        assert!(env::var_os("PARLEY_RUN").is_none());
        assert!(env::var_os("PARLEY_GROK_WAKE").is_none());
        call(&mut s, &id, "spawn", json!({"agents":[role()]}));
        drop(s);
        let snapshot: Value = serde_json::from_slice(
            &fs::read(format!(".local/state/parley/teams/{id}.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(snapshot["private"], true);
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    grok::install(temp.path());
    window(temp.path(), &["grok", "--private", "--no-monitor"], true);
    assert!(
        !temp
            .path()
            .join(".local/state/parley/requests/requests.sqlite")
            .exists()
    );
}

#[test]
fn grok_matrix_launch_errors_and_explicit_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    grok::install(d);
    assert!(run(d, &[]).contains("parley grok"));
    assert!(!d.join("models.calls").exists());
    for _ in 0..2 {
        let data = run(d, &["models", "--refresh"]);
        assert!(data.contains("grok-4.7  (effort: brak)") && data.contains("nieznany effort"));
    }
    assert_eq!(
        fs::read_to_string(d.join("models.calls"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(window(d, &["grok", "--sandbox", "workspace"], false).contains("sandboxie"));
    fs::write(d.join("legacy"), "").unwrap();
    assert!(window(d, &["grok"], false).contains("Grok Build 2.x"));
    assert!(!d.join("window.args").exists());
    assert!(run(d, &["models", "--refresh"]).contains("niedostępny · wymagany Grok Build"));
    fs::remove_file(d.join("legacy")).unwrap();
    fs::write(d.join("logged-out"), "").unwrap();
    let msg = window(d, &["grok", "--permission-mode=HIDDEN"], false);
    assert!(
        msg.contains("ograniczenia --permission-mode.") && !msg.contains("HIDDEN"),
        "{msg}"
    );
    assert!(!d.join("window.args").exists());
    // Any other option is up to Grok, even one that Parley does not know.
    assert!(window(d, &["grok", "--unknown-flag=x"], false).contains("Not logged in"));
    let args = fs::read_to_string(d.join("window.args")).unwrap();
    assert!(args.lines().any(|arg| arg == "--unknown-flag=x"), "{args}");
    assert!(!d.join(".grok/auth.json").exists());
}
