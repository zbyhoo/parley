mod common;
use std::fs;
use std::path::Path;
use std::process::Command;

fn parley(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
    cmd.current_dir(root)
        .env_clear()
        .env("HOME", common::home(root))
        .env("PATH", format!("{}:/bin:/usr/bin", root.display()));
    cmd
}

#[test]
fn notify_status_distinguishes_default_without_creating_state() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let notify = |op| {
        let out = parley(p).args(["notify", op]).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let default = notify("status");
    assert!(
        default.contains("nie ustawiono")
            && default.contains("pilne")
            && default.contains("koniec pracy"),
        "{default}"
    );
    assert!(!p.join(".local").exists());
    for state in ["on", "off"] {
        notify(state);
        assert!(notify("status").trim().ends_with(state));
    }
}

#[test]
fn notify_off_stays_off_with_relocated_local_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    fs::create_dir(p.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(p.join("elsewhere"), p.join(".local")).unwrap();
    for op in ["off", "status"] {
        let out = parley(p).args(["notify", op]).output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).trim().ends_with("off"));
    }
}
