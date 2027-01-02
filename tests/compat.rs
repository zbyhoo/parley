//! Read releases through the real CLI and stdio MCP. Only temporary copies are writable.
mod common;
#[path = "common/grok.rs"]
pub mod grok;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RELEASES: [&str; 2] = ["0.18.1", "0.19.0"];

fn sample(release: &str, file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(release)
        .join(file)
}

fn command(home: &Path) -> Command {
    program(home, Path::new(env!("CARGO_BIN_EXE_parley")))
}

fn program(home: &Path, binary: &Path) -> Command {
    let mut cmd = Command::new(binary);
    cmd.env_clear()
        .envs(common::env(home))
        .env("PATH", home)
        .current_dir(home);
    cmd
}

fn run(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn directory(path: &Path) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .unwrap();
}

fn write(path: &Path, data: impl AsRef<[u8]>) {
    directory(path.parent().unwrap());
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn project(home: &Path, cwd: &Path) -> PathBuf {
    run(command(home)
        .current_dir(cwd)
        .args(["memory", "enable", "--no-semantic"]));
    let mut dirs = fs::read_dir(home.join(".local/state/parley/projects")).unwrap();
    let path = dirs.next().unwrap().unwrap().path();
    assert!(dirs.next().is_none());
    path
}

#[test]
fn project_keys_match_both_releases() {
    // Measured via memory enable in both releases. Don't recompute with a copy of path_key.
    for (path, key) in [
        ("/", "bd60acb658c79e45"),
        ("/usr", "c8889bba1ca82b8d"),
        ("/usr/bin", "a4d14c7778497194"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let dir = project(home.path(), Path::new(path));
        assert_eq!(dir.file_name().unwrap(), key, "{path}");
    }
}

fn mcp(home: &Path, resume: bool, calls: &[(&str, Value)]) -> Vec<Value> {
    run_mcp(command(home), home, resume, calls)
}

fn run_mcp(mut cmd: Command, home: &Path, resume: bool, calls: &[(&str, Value)]) -> Vec<Value> {
    // Installed profiles pass validation, but no real provider can run.
    for cli in ["codex", "claude"] {
        let path = home.join(cli);
        if path.exists() {
            continue;
        }
        write(&path, "#!/bin/sh\nexit 1\n");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    cmd.args(["team", "serve"]);
    if resume {
        cmd.args(["--session", "compatthread", "--id", "compatteam"])
            .env("PARLEY_RUN", "compatteam")
            .env("PARLEY_PROJECT", home);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"compat","version":"1"}
    }});
    writeln!(input, "{init}").unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    for (i, (name, args)) in calls.iter().enumerate() {
        let req = json!({"jsonrpc":"2.0","id":i+1,"method":"tools/call",
            "params":{"name":name,"arguments":args}});
        writeln!(input, "{req}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let lines = String::from_utf8(output.stdout).unwrap();
    let replies: Vec<Value> = lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (1..=calls.len())
        .map(|id| {
            let msg = replies
                .iter()
                .find(|r| r["id"] == id)
                .unwrap_or_else(|| panic!("{lines}"));
            let result = &msg["result"];
            assert_eq!(result["isError"], false, "{msg}");
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
        })
        .collect()
}

fn database(dir: &Path, release: &str, name: &str) {
    let db = dir.join(format!("{name}.sqlite"));
    write(&db, []);
    run(Command::new("sqlite3")
        .arg("-bail")
        .arg(db)
        .stdin(fs::File::open(sample(release, &format!("{name}.sql"))).unwrap()));
}

fn version_one(dir: &Path, name: &str) {
    let version = run(Command::new("sqlite3")
        .arg(dir.join(format!("{name}.sqlite")))
        .arg("PRAGMA user_version"));
    assert_eq!(version.trim(), "1", "{name}");
}

fn team_snapshot(home: &Path, release: &str, version: u8) -> PathBuf {
    let mut data: Value =
        serde_json::from_slice(&fs::read(sample(release, "team.json")).unwrap()).unwrap();
    assert_eq!(data["version"], 1);
    assert_eq!(data["cwd"], "/fixture");
    data["cwd"] = json!(home.canonicalize().unwrap());
    data["version"] = json!(version);
    let path = home.join(".local/state/parley/teams/compatthread.json");
    write(&path, data.to_string());
    path
}

#[test]
fn restored_team_preserves_usage_sessions_question_and_mail() {
    for release in RELEASES {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let dir = project(home, home);
        database(&dir, release, "mail");
        team_snapshot(home, release, 1);
        let sessions = run(command(home).arg("sessions"));
        assert!(sessions.contains("compatteam") && sessions.contains("reader, review"));
        let replies = mcp(
            home,
            true,
            &[
                ("list", json!({})),
                ("wait_agent", json!({"name":"reader"})),
                ("wait", json!({"name":"review"})),
                ("inbox", json!({})),
            ],
        );
        let list = &replies[0];
        // The saved team was read-only. The manager now decides.
        assert_eq!(list["settings"]["mode"], "ask");
        assert_eq!(list["settings"]["max_depth"], 4);
        assert_eq!(list["settings"]["max_parallel"], 2);
        assert_eq!(list["usage"]["total"], 122);
        assert_eq!(list["agents"].as_array().unwrap().len(), 2);
        assert_eq!(replies[1]["result"], "fixture answer");
        assert_eq!(replies[1]["session_id"], "native-test");
        assert_eq!(replies[1]["usage"]["cached"], 10);
        assert_eq!(replies[1]["peers"], json!(["review"]));
        assert_eq!(replies[2]["parent"], "reader");
        assert_eq!(replies[2]["question"], true);
        assert_eq!(replies[2]["result"], "Continue test?");
        assert_eq!(replies[2]["session_id"], "fixture-claude");
        assert_eq!(replies[3]["messages"][0]["message"], "fixture note");
        assert_eq!(replies[3]["messages"][0]["from"], "fixturepeer");
        version_one(&dir, "mail");
        for _ in 0..2 {
            assert_eq!(mcp(home, true, &[("inbox", json!({}))])[0], replies[3]);
        }
        version_one(&dir, "mail");
    }
}

#[test]
fn templates_load_as_idle_roles_without_tasks() {
    for release in RELEASES {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        write(
            &home.join(".config/parley/teams/compat.json"),
            fs::read(sample(release, "template.json")).unwrap(),
        );
        let replies = mcp(
            home,
            false,
            &[
                ("spawn", json!({"template":"compat"})),
                ("list_agents", json!({})),
            ],
        );
        let roles = replies[1].as_array().unwrap();
        assert_eq!(roles.len(), 2);
        assert_eq!(roles[0]["name"], "reader");
        assert_eq!(roles[0]["delegate"], true);
        assert_eq!(roles[1]["parent"], "reader");
        assert!(
            roles
                .iter()
                .all(|role| role["status"] == "idle" && role["session_id"].is_null())
        );
    }
}

#[test]
fn future_team_format_is_refused_without_rewriting() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let path = team_snapshot(home, "0.19.0", 255);
    let mut snapshot: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    snapshot["jobs"] = json!({"future": true});
    write(&path, snapshot.to_string());
    let original = fs::read(&path).unwrap();
    let sessions = run(command(home).arg("sessions"));
    assert!(sessions.contains("compatteam") && sessions.contains("v255"));
    let out = command(home)
        .args(["team", "serve", "--session", "compatthread"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("newer Parley team snapshot"));
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn ephemeral_role_keeps_turn_but_no_history_or_conversation() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let path = team_snapshot(home, "0.19.0", 1);
    let mut snapshot: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let reader = &mut snapshot["jobs"][0];
    reader["profile"]["persistent"] = json!(false);
    reader["turn"] = json!(16);
    reader["history"] = json!([{"turn":16,"status":"done","code":"completed",
        "duration_ms":100,"tools":0,"total":122,"output":22}]);
    write(&path, snapshot.to_string());
    mcp(home, true, &[("update", json!({"max_depth":5}))]);
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let role = &saved["jobs"][0];
    assert_eq!(role["turn"], 16);
    assert_eq!(saved["events"]["next_turn"], 17);
    assert!(role.get("history").is_none());
    assert!(role["session_id"].is_null());
    assert!(!role.to_string().contains("fixture answer"));
}

#[test]
fn memory_and_journal_are_readable() {
    for release in RELEASES {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let dir = project(home, home);
        database(&dir, release, "memory");
        write(
            &dir.join("memory.json"),
            fs::read(sample(release, "memory.json")).unwrap(),
        );
        let logs = home
            .join(".local/state/parley/logs")
            .join(dir.file_name().unwrap());
        write(
            &logs.join("compatteam.jsonl"),
            fs::read(sample(release, "journal.jsonl")).unwrap(),
        );
        let turn: Value =
            serde_json::from_str(&run(command(home).args(["memory", "read", "1"]))).unwrap();
        assert_eq!(turn["question"], "fixture input");
        assert_eq!(turn["answer"], "fixture answer");
        assert_eq!(turn["usage"]["total"], 122);
        let matches: Value =
            serde_json::from_str(&run(command(home).args(["memory", "search", "Continue"])))
                .unwrap();
        assert_eq!(matches[0]["agent"], "review");
        version_one(&dir, "memory");
        let text = run(command(home).args(["logs", "compatteam", "--agent", "reader", "--json"]));
        let rows: Vec<Value> = text
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert!(
            rows.iter()
                .all(|row| row["agent"] == "reader" && row["parley_version"] == release)
        );
        assert!(
            rows.iter()
                .any(|row| row["event"] == "turn_finished" && row["usage"]["total"] == 122)
        );
    }
}

#[test]
fn ungrouped_snapshot_omits_defaults_and_remains_readable_by_019() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let path = team_snapshot(home, "0.19.0", 1);
    let mut empty: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    empty["jobs"] = json!([]);
    write(&path, empty.to_string());
    mcp(
        home,
        true,
        &[(
            "spawn",
            json!({"agents":[{"name":"idle","backend":"codex","model":"fixture","effort":"high"}]}),
        )],
    );
    let data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(data["version"], 1);
    assert!(data.get("events").is_none());
    let job = &data["jobs"][0];
    for key in ["turn", "history", "denied", "outcome_notified"] {
        assert!(job.get(key).is_none(), "{key}");
    }
    assert!(job["profile"].get("group").is_none());
    assert!(job["info"].get("group").is_none());
    // v0.19.0 Task denies unknown fields. Job and Snapshot tolerate extensions.
    for field in job["profile"].as_object().unwrap().keys() {
        assert!(
            matches!(
                field.as_str(),
                "name"
                    | "role"
                    | "backend"
                    | "model"
                    | "explicit_model"
                    | "effort"
                    | "effort_supported"
                    | "parent"
                    | "permissions"
                    | "persistent"
                    | "peers"
                    | "delegate"
            ),
            "{field}"
        );
    }
    // With an offline build of the tag, exercise its actual reader as well.
    if let Some(binary) = std::env::var_os("PARLEY_V019_BIN") {
        let binary = Path::new(&binary).canonicalize().unwrap();
        assert_eq!(
            run(program(home, &binary).arg("--version")).trim(),
            "parley 0.19.0"
        );
        let list = run_mcp(program(home, &binary), home, true, &[("list", json!({}))]);
        assert_eq!(list[0]["agents"][0]["name"], "idle");
        assert_eq!(list[0]["agents"][0]["status"], "idle");

        // Also check a non-empty event queue. The old reader must still
        // see the question even though it ignores the queue itself.
        team_snapshot(home, "0.19.0", 1);
        mcp(home, true, &[("list", json!({}))]);
        let upgraded: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(
            upgraded["events"]["pending"][0]["event"]["kind"],
            "question"
        );
        let old = run_mcp(
            program(home, &binary),
            home,
            true,
            &[("wait", json!({"name":"review"}))],
        );
        assert_eq!(old[0]["result"], "Continue test?");
    }
}

#[test]
fn hook_only_previews_a_matching_nonprivate_snapshot_with_safe_permissions() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let path = team_snapshot(home, "0.19.0", 1);
    let mut original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    original["private"] = json!(false);
    original["events"] = json!({"next_id":2,"pending":[{"event":{"id":1,"ts_ms":1,"agent":"reader","turn":1,"kind":"error","code":"exit_nonzero","summary":"error","hint":"wait()","may_have_changed_files":false}}]});
    let preview = || {
        let mut child = command(home)
            .args(["team", "hook", "claude"])
            .env("PARLEY_PROJECT", home)
            .env("PARLEY_RUN", "compatteam")
            .env("PARLEY_HOOK_SESSION", "compatthread")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "{}",
            json!({"session_id":"compatthread","hook_event_name":"SessionStart"})
        )
        .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("Pending events")
    };
    write(&path, original.to_string());
    assert!(preview());
    for (field, value) in [
        ("version", json!(2)),
        ("private", json!(true)),
        ("cwd", json!("/other")),
        ("id", json!("different")),
        ("parley_id", json!("other")),
    ] {
        let mut changed = original.clone();
        changed[field] = value;
        write(&path, changed.to_string());
        assert!(!preview(), "{field}");
    }
    write(&path, original.to_string());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(!preview());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let other = home.join("linked");
    fs::hard_link(&path, &other).unwrap();
    assert!(!preview());
    fs::remove_file(&path).unwrap();
    symlink(&other, &path).unwrap();
    assert!(!preview());
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(!preview());
}

#[test]
fn grok_matrix_reserved_adapter_and_historical_session() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let config = d.join(".config/parley/adapters.json");
    let original = r#"{"grok":{"command":"/old/adapter"}}"#;
    write(&config, original);
    let output = command(d).args(["models", "--json"]).output().unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        message.contains("grok")
            && message.contains("adapters.json")
            && message.contains("szablon")
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), original);
    fs::remove_file(config).unwrap();

    let path = team_snapshot(d, "0.19.0", 1);
    let mut snapshot: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    snapshot["jobs"][0]["profile"]["backend"] = json!("grok");
    snapshot["jobs"][0]["info"]["backend"] = json!("grok");
    write(&path, snapshot.to_string());
    grok::install(d);
    let mut c = grok::Server::start(
        command(d)
            .args([
                "team",
                "serve",
                "--session",
                "compatthread",
                "--id",
                "compatteam",
            ])
            .env("PARLEY_RUN", "compatteam")
            .env("PARLEY_PROJECT", d),
    );
    let first = &c.call("list", json!({"name":"reader"}))["agents"][0];
    assert_eq!(first["unavailable"], "grok_reselect", "{first}");
    assert_eq!(first["session_id"], "native-test");
    c.call("models", json!({}));
    c.reject("update", json!({"name":"reader","model":"grok-4.7"}));
    c.call(
        "update",
        json!({"name":"reader","model":"grok-4.7","clear_memory":true}),
    );
    let second = &c.call("list", json!({"name":"reader"}))["agents"][0];
    assert!(
        second["unavailable"].is_null() && second["session_id"].is_null(),
        "{second}"
    );
    assert!(!d.join("turns").exists());
}
