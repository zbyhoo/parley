//! Testy end-to-end prawdziwej binarki `parley` (PTY + plikowa skrzynka + CLI).

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_parley")
}

fn wait_until<F: Fn() -> bool>(timeout: Duration, cond: F) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn run_parley(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .current_dir(dir)
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .output()
        .expect("run parley")
}

#[test]
fn two_wrapped_agents_exchange_messages_and_rename() {
    let dir = tempfile::tempdir().unwrap();
    let bob_out = dir.path().join("bob_received.txt");
    let alice_peers = dir.path().join("alice_peers.txt");

    // Bob czeka na jedną linię z PTY (wstrzykniętą przez wrapper parley) i zapisuje ją do pliku.
    let bob_script = format!(
        "IFS= read -r line; printf '%s\\n' \"$line\" > '{}'",
        bob_out.display()
    );
    let mut bob = Command::new(bin())
        .args(["--as", "bob", "sh", "-c", &bob_script])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PARLEY_QUIET", "1")
        .env_remove("HERDR_ENV")
        .env("PARLEY_SUBMIT_DELAY_MS", "20")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bob");

    // Poczekaj aż bob zarejestruje się w .parley/peers
    assert!(
        wait_until(Duration::from_secs(3), || {
            let out = run_parley(dir.path(), &["peers"]);
            String::from_utf8_lossy(&out.stdout).contains("bob (sh)")
        }),
        "bob did not appear in `parley peers`"
    );

    // Alice uruchamia w środku swoje komendy CLI: peers → rename → send do boba.
    let alice_script = format!(
        "parley peers > '{}' && parley rename reviewer && parley send bob 'hello from reviewer'",
        alice_peers.display()
    );
    let alice_status = Command::new(bin())
        .args(["--as", "alice", "sh", "-c", &alice_script])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PARLEY_QUIET", "1")
        .env_remove("HERDR_ENV")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .env_remove("PARLEY_NO_SKILL")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run alice");
    assert!(alice_status.success(), "alice exited with {alice_status}");

    // Wrapper automatycznie zainstalował globalny skill w $HOME
    assert!(dir.path().join(".agents/skills/parley/SKILL.md").exists());
    assert!(dir.path().join(".claude/skills/parley/SKILL.md").exists());

    // Bob powinien dostać wstrzykniętą wiadomość na PTY i zakończyć się
    assert!(
        wait_until(Duration::from_secs(5), || bob_out.exists()),
        "bob did not receive injected message"
    );
    let bob_status = bob.wait().expect("wait bob");
    assert!(bob_status.success(), "bob exited with {bob_status}");

    let peers_text = fs::read_to_string(&alice_peers).unwrap();
    assert!(peers_text.contains("alice (sh) (you)"), "peers: {peers_text}");
    assert!(peers_text.contains("bob (sh)"), "peers: {peers_text}");

    let received = fs::read_to_string(&bob_out).unwrap();
    assert!(
        received.contains("[parley message from reviewer]"),
        "expected renamed sender, got: {received:?}"
    );
    assert!(received.contains("parley send reviewer"), "got: {received:?}");
    assert!(received.contains("hello from reviewer"), "got: {received:?}");

    // Po zakończeniu obu agentów lista peerów jest natychmiast pusta
    let after = run_parley(dir.path(), &["peers"]);
    assert!(String::from_utf8_lossy(&after.stdout).contains("no peers connected"));

    // Timeline zapisał wiadomość
    let tl = fs::read_to_string(dir.path().join(".parley/timeline.jsonl")).unwrap();
    assert!(tl.contains("\"from\":\"reviewer\""));
    assert!(tl.contains("\"to\":\"bob\""));
}

#[test]
fn sigkill_releases_flock_so_peer_name_is_reclaimed_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let mut victim = Command::new(bin())
        .args(["--as", "codex", "sh", "-c", "sleep 30"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PARLEY_QUIET", "1")
        .env_remove("HERDR_ENV")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn victim");

    assert!(wait_until(Duration::from_secs(3), || {
        let out = run_parley(dir.path(), &["peers"]);
        String::from_utf8_lossy(&out.stdout).contains("codex (sh)")
    }));

    // Kolizja gdy żyje
    let dup = Command::new(bin())
        .args(["--as", "codex", "sh", "-c", "true"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PARLEY_QUIET", "1")
        .env_remove("HERDR_ENV")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .output()
        .expect("spawn dup");
    assert!(!dup.status.success(), "duplicate --as should fail while live");
    assert!(String::from_utf8_lossy(&dup.stderr).contains("already in use"));

    // Brutalne SIGKILL bez cleanupu
    victim.kill().expect("kill victim");
    let _ = victim.wait();

    // Natychmiastowe odzyskanie nazwy (bez 60s TTL!)
    let after = run_parley(dir.path(), &["peers"]);
    assert!(String::from_utf8_lossy(&after.stdout).contains("no peers connected"));

    let reclaimed = Command::new(bin())
        .args(["--as", "codex", "sh", "-c", "true"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PARLEY_QUIET", "1")
        .env_remove("HERDR_ENV")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .status()
        .expect("spawn reclaimed");
    assert!(reclaimed.success(), "should immediately reclaim name after SIGKILL");
}

#[test]
fn send_via_stdin_delivers_from_external_shell() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("received.txt");
    let script = format!("IFS= read -r line; printf '%s\\n' \"$line\" > '{}'", out_file.display());

    let mut peer = Command::new(bin())
        .args(["--as", "claude", "sh", "-c", &script])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PARLEY_QUIET", "1")
        .env_remove("HERDR_ENV")
        .env("PARLEY_SUBMIT_DELAY_MS", "20")
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn peer");

    assert!(wait_until(Duration::from_secs(3), || {
        let out = run_parley(dir.path(), &["peers"]);
        String::from_utf8_lossy(&out.stdout).contains("claude (sh)")
    }));

    // Wysłanie ze zwykłego shella przez stdin z flagą --from
    let mut sender = Command::new(bin())
        .args(["send", "--from", "ci", "claude"])
        .current_dir(dir.path())
        .env_remove("PARLEY_DIR")
        .env_remove("PARLEY_SELF")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sender");
    sender
        .stdin
        .take()
        .unwrap()
        .write_all(b"line1 \"quoted\"\nline2 `tick`\n")
        .unwrap();
    let send_out = sender.wait_with_output().unwrap();
    assert!(send_out.status.success(), "stderr: {}", String::from_utf8_lossy(&send_out.stderr));
    assert!(String::from_utf8_lossy(&send_out.stdout).contains("delivered to claude"));

    assert!(wait_until(Duration::from_secs(5), || out_file.exists()));
    let _ = peer.wait();

    let got = fs::read_to_string(&out_file).unwrap();
    assert!(got.contains("from ci"), "got: {got:?}");
    assert!(got.contains("line1 \"quoted\""), "got: {got:?}");
    assert!(got.contains("line2 `tick`"), "got: {got:?}");
}
