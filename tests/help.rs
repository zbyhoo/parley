//! Help must teach the CLI to an agent without the source, and never act.
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROGRAMS: [&str; 15] = [
    "agy",
    "claude",
    "codex",
    "curl",
    "git",
    "grok",
    "herdr",
    "launchctl",
    "notify-send",
    "osascript",
    "pi",
    "rex",
    "screen",
    "security",
    "systemctl",
];

struct Fixture(tempfile::TempDir);

struct RuntimeGuard(PathBuf);

impl Drop for RuntimeGuard {
    fn drop(&mut self) {
        if let Ok(meta) = fs::symlink_metadata(&self.0)
            && meta.is_dir()
            && meta.uid() == unsafe { libc::geteuid() }
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        for dir in ["home", "bin", "project"] {
            fs::create_dir(f.path(dir)).unwrap();
        }
        for name in PROGRAMS {
            let path = f.path("bin").join(name);
            let marker = f.path("started");
            fs::write(
                &path,
                format!("#!/bin/sh\necho {name} \"$@\" >> '{}'\n", marker.display()),
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        f
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
        cmd.env_clear()
            .env("HOME", self.path("home"))
            .env("PATH", self.path("bin"))
            .current_dir(self.path("project"))
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    #[track_caller]
    fn text(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{args:?}: {out:?}"
        );
        String::from_utf8(out.stdout).unwrap()
    }

    #[track_caller]
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.text(args)).unwrap()
    }

    /// Kept outside HOME, keyed by the project directory.
    fn runtime(&self) -> PathBuf {
        let mut hash = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&self.path("project").canonicalize().unwrap(), &mut hash);
        let uid = unsafe { libc::geteuid() };
        let key = std::hash::Hasher::finish(&hash);
        format!("/tmp/parley-team-{uid}-{key:016x}").into()
    }

    fn guard_runtime(&self) -> RuntimeGuard {
        let path = self.runtime();
        assert_eq!(
            fs::symlink_metadata(&path).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        RuntimeGuard(path)
    }

    #[track_caller]
    fn untouched(&self) {
        let empty = |path: &Path| fs::read_dir(path).unwrap().next().is_none();
        assert!(empty(&self.path("home")) && empty(&self.path("project")));
        assert!(!self.runtime().exists());
        let started = fs::read_to_string(self.path("started")).unwrap_or_default();
        assert!(started.is_empty(), "{started}");
    }
}

fn names(doc: &Value) -> Vec<String> {
    doc["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn every_command_explains_itself_without_files_or_processes() {
    let f = Fixture::new();
    let doc = f.json(&["help", "--json"]);
    let all = names(&doc);
    assert!(
        ["notify", "resume"]
            .iter()
            .all(|n| all.iter().any(|x| x == n))
    );
    for name in all.iter().filter(|n| !n.is_empty() && !n.starts_with('-')) {
        let words: Vec<_> = name.split(' ').collect();
        let expected = f.text(&[&["help"], &words[..]].concat());
        assert!(expected.starts_with(&format!("parley {name}  ·  ")));
        for part in ["Składnia", "Zasięg", "Kto może wykonać", "Przykłady"] {
            assert!(expected.contains(part), "{name}: {part}");
        }
        if name == "help" {
            continue;
        }
        for flag in ["--help", "-h"] {
            assert_eq!(f.text(&[&words[..], &[flag]].concat()), expected, "{name}");
        }
    }
    for topic in doc["topics"].as_array().unwrap() {
        let name = topic["name"].as_str().unwrap();
        assert!(f.text(&["help", name]).starts_with(name));
        assert_eq!(f.json(&["help", name, "--json"])["topics"][0], *topic);
    }
    // The flag also works after other arguments, except in a search phrase.
    let resume = f.text(&["help", "resume"]);
    assert_eq!(f.text(&["resume", "abc", "--help"]), resume);
    assert_eq!(f.text(&["--no-monitor", "resume", "-h"]), resume);
    // Neither a project nor HOME is needed.
    let out = f
        .command(&["resume", "--help"])
        .env_remove("HOME")
        .output()
        .unwrap();
    assert!(out.status.success());
    f.untouched();
}

#[test]
fn the_short_list_names_every_command_and_topic() {
    let f = Fixture::new();
    let list = f.text(&["--help"]);
    assert_eq!(list, f.text(&["-h"]));
    assert_eq!(list, f.text(&["help"]));
    assert!(list.contains("parley help KOMENDA") && list.contains("parley help --json"));
    let doc = f.json(&["help", "--json"]);
    for name in names(&doc) {
        let shown = name.split(' ').next_back().unwrap();
        assert!(list.contains(shown), "{name}");
    }
    for topic in doc["topics"].as_array().unwrap() {
        assert!(list.contains(topic["name"].as_str().unwrap()));
    }
}

#[test]
fn json_has_one_versioned_shape_for_all_queries() {
    let f = Fixture::new();
    let all = f.json(&["help", "--json"]);
    let one = f.json(&["help", "requests", "--json"]);
    for doc in [&all, &one] {
        assert_eq!(doc["schema"], "parley-help");
        assert_eq!(doc["version"], 1);
        assert_eq!(doc["parley_version"], env!("CARGO_PKG_VERSION"));
        assert!(doc["topics"].is_array());
        for c in doc["commands"].as_array().unwrap() {
            let mut keys: Vec<_> = c.as_object().unwrap().keys().collect();
            keys.sort();
            assert_eq!(
                keys,
                [
                    "caller",
                    "defaults",
                    "description",
                    "errors",
                    "examples",
                    "name",
                    "options",
                    "output",
                    "parent",
                    "scope",
                    "see_also",
                    "summary",
                    "takes_effect",
                    "usage"
                ]
            );
        }
    }
    assert_eq!(
        names(&one),
        [
            "requests",
            "requests list",
            "requests link",
            "requests unlink",
            "requests block",
            "requests unblock"
        ]
    );
    let caller = |name: &str| {
        all["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap()["caller"]["kind"]
            .clone()
    };
    for name in [
        "requests link",
        "requests block",
        "notify on",
        "resume",
        "quota",
    ] {
        assert_eq!(caller(name), "user_terminal", "{name}");
    }
    for name in ["requests list", "notify status", "models"] {
        assert_eq!(caller(name), "anyone", "{name}");
    }
}

#[test]
fn groups_tell_reading_from_changing() {
    let f = Fixture::new();
    let doc = f.json(&["help", "--json"]);
    for (group, reads, change, kind, label) in [
        (
            "memory",
            &["status", "recent", "search", "read", "context"][..],
            "clear",
            "on_user_request",
            "tylko na jego wyraźne polecenie",
        ),
        (
            "requests",
            &["list"],
            "link",
            "user_terminal",
            "tylko użytkownik",
        ),
    ] {
        let all = doc["commands"].as_array().unwrap();
        let entry = all.iter().find(|c| c["name"] == group).unwrap();
        let rows = entry["caller"]["subcommands"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{group}");
        assert_eq!(rows[0]["access"], "read");
        assert_eq!(rows[0]["kind"], "anyone");
        assert_eq!(rows[0]["names"], serde_json::json!(reads));
        assert_eq!(rows[1]["access"], "change");
        assert_eq!(rows[1]["kind"], kind);
        let changes = rows[1]["names"].as_array().unwrap();
        assert!(changes.iter().any(|n| n == change));
        let text = f.text(&["help", group]);
        let read = format!("Odczyt ({}): agent lub użytkownik", reads.join(", "));
        assert!(text.contains(&read), "{text}");
        let line = text
            .lines()
            .find(|l| l.contains("Zmiany i uruchamianie ("))
            .unwrap();
        assert!(line.contains(change) && line.contains(label), "{line}");
    }
    let leaf = f.json(&["help", "quota", "--json"]);
    assert_eq!(
        leaf["commands"][0]["caller"]["subcommands"],
        serde_json::json!([])
    );
}

#[test]
fn unknown_commands_fail_with_a_hint_and_change_nothing() {
    let f = Fixture::new();
    for (args, hint) in [
        (vec!["quta"], "„quota”"),
        (vec!["help", "quta"], "„quota”"),
        (vec!["help", "quta", "--json"], "„quota”"),
        (vec!["requests", "lnk", "x"], "„requests link”"),
        (vec!["notify", "onn"], "„notify on”"),
        (vec!["frobnicate", "--help"], "parley --help"),
        // Used only by Parley itself.
        (vec!["serve"], "Nieznana komenda"),
    ] {
        let out = f.run(&args);
        assert!(!out.status.success() && out.stdout.is_empty(), "{args:?}");
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains(hint), "{args:?}: {error}");
    }
    f.untouched();
}

#[test]
fn removed_commands_only_allow_clean_daemon_exit() {
    let f = Fixture::new();
    for (args, ok) in [
        (&["schedule"][..], false),
        (&["service", "run", "--idle-seconds", "30"], true),
    ] {
        let out = f.run(args);
        assert_eq!(out.status.success(), ok);
        assert!(out.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("Ta funkcja została usunięta z Parley.")
        );
    }
    f.untouched();
}

#[test]
fn only_a_leading_flag_of_a_coordinator_belongs_to_parley() {
    for host in ["codex", "claude", "grok", "pi"] {
        let f = Fixture::new();
        fs::create_dir(f.path("home").join(".parley-test-no-notifications")).unwrap();
        // Its catalog is refreshed in a detached process.
        fs::remove_file(f.path("bin").join("agy")).unwrap();
        for args in [
            vec![host, "--help"],
            vec![host, "--private", "-h"],
            vec!["--no-monitor", host, "--private", "--help"],
        ] {
            let text = f.text(&args);
            assert!(text.contains("--private") && text.contains(&format!("{host} --help")));
        }
        assert!(!f.path("started").exists());
        if host != "grok" {
            fs::remove_file(f.path("bin/grok")).unwrap();
        }
        let runtime = f.guard_runtime();
        for args in [
            vec![host, "--", "--help"],
            vec![host, "--model", "--help"],
            vec![
                host,
                if host == "grok" { "models" } else { "exec" },
                "--help",
            ],
        ] {
            let out = f.run(&args);
            assert!(out.status.success(), "{args:?}: {out:?}");
            if host == "grok" {
                // With pipes the launcher hands control directly to Grok.
                assert!(!runtime.0.exists());
            } else {
                let meta = fs::symlink_metadata(&runtime.0).unwrap();
                assert!(meta.is_dir());
                assert_eq!(meta.mode() & 0o7777, 0o700);
            }
            let started = fs::read_to_string(f.path("started")).unwrap_or_default();
            assert!(
                started
                    .lines()
                    .any(|l| l.starts_with(host) && l.ends_with(&args[1..].join(" "))),
                "{args:?}: {started}"
            );
            fs::remove_file(f.path("started")).unwrap();
        }
        if host != "grok" {
            assert!(
                fs::read_dir(&runtime.0)
                    .unwrap()
                    .flatten()
                    .any(|entry| entry.path().extension().is_some_and(|ext| ext == "route"))
            );
        }
        drop(runtime);
        assert!(!f.runtime().exists());
    }
}

#[test]
fn ordinary_home_ignores_test_runtime() {
    let f = Fixture::new();
    fs::remove_file(f.path("bin").join("agy")).unwrap();
    let alternate = f.path("alternate");
    fs::create_dir(&alternate).unwrap();
    fs::set_permissions(&alternate, fs::Permissions::from_mode(0o700)).unwrap();
    for root in [Path::new(""), &alternate] {
        let runtime = f.guard_runtime();
        let out = f
            .command(&["codex", "--no-monitor"])
            .env("TEST_PARLEY_RUNTIME", root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(runtime.0.is_dir());
        assert!(fs::read_dir(&alternate).unwrap().next().is_none());
    }
}

#[test]
fn a_search_phrase_may_contain_the_flag() {
    let f = Fixture::new();
    assert_eq!(
        f.json(&["memory", "search", "option", "--help"]),
        serde_json::json!([])
    );
    let help = f.text(&["memory", "search", "--help"]);
    assert_eq!(help, f.text(&["help", "memory", "search"]));
}

#[test]
fn agents_topic_explains_new_agent_default_and_cleanup() {
    let f = Fixture::new();
    let text = f.text(&["help", "agenci"]);
    assert!(text.contains("nowego agenta (spawn)"));
    assert!(text.contains("update nie czyści rozmowy"));
    assert!(text.contains("zmiana backendu"));
    assert!(text.contains("remove"));
    assert!(text.contains("force: true"));
    assert!(text.contains("udane tury trwałych agentów"));
    assert!(text.contains("context_hint"));
    f.untouched();
}

#[test]
fn grok_matrix_help_has_no_side_effects() {
    let f = Fixture::new();
    let text = f.text(&["grok", "--help"]);
    assert!(text.contains("grok --help") && text.contains("--permission-mode plan"));
    let doc = f.json(&["help", "--json"]);
    assert!(names(&doc).contains(&"grok".into()));
    assert!(!doc.to_string().contains("wake-grok"));
    assert!(f.text(&["help", "models"]).contains("grok-4.7"));
    assert!(f.text(&["help", "quota"]).contains("grok usage --json"));
    f.untouched();
}
