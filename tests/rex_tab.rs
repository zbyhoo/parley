use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Fake(tempfile::TempDir);
impl Fake {
    fn new(label: &str) -> Self {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("rex");
        fs::write(&path,r#"#!/bin/sh
set -eu
cd "$HOME"
test "$1" = --autostart=false && test "$2" = --timeout=750ms || exit 1
shift 2
w=window:11111111-2222-3333-4444-555555555555
echo "$1 $2 $BLOCK" >> calls
if test -f down; then exit 1; fi
if test -f hang; then exec sleep 15; fi
if test -f fail; then rm fail; exit 1; fi
case "$1 $2" in
 'api call')
 test "$3" = target.resolve || exit 1
 case "$4" in *"$BLOCK"*) ;; *) exit 1;; esac
 if test -f detached; then echo "{\"results\":[{\"target\":{\"block_id\":\"$BLOCK\"}}]}"; exit; fi
 if test -f closed; then echo '{"results":[{"status":"not_found"}]}'; exit; fi
 if test -f moved; then w=window:11111111-2222-3333-4444-666666666666; fi
 echo "{\"results\":[{\"target\":{\"block_id\":\"$BLOCK\",\"window_id\":\"$w\"}}]}";;
'block call')
 test "$4" = "$BLOCK"
 if test -f title; then cat title; exit; fi
 echo '{"title":"Claude"}';;
'window inspect')
 test -z "${REX_BLOCK+x}" || exit 1
 w=$3
 file=label; case "$w" in *66666666) file=second;; esac
 label=$(cat "$file")
 if test -f race; then mv race label; fi
 if test -f closed; then BLOCK=other; fi
 echo "{\"label\":\"$label\",\"window_id\":\"$w\",\"layers\":[{\"blocks\":[{\"block_id\":\"$BLOCK\"}]}]}";;
'window rename')
 test -z "${REX_BLOCK+x}" || exit 1
 test "$3" = -- || exit 1
 file=label; case "$4" in *66666666) file=second;; esac
 echo "$5" >> writes
 printf '%s' "${5:-Window 55555555}" > "$file";;
*) exit 1;;
esac
"#).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(d.path().join("label"), label).unwrap();
        Self(d)
    }
    fn start(&self, id: u8) -> Child {
        self.cmd(id).spawn().unwrap()
    }
    fn cmd(&self, id: u8) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_parley"));
        cmd.args(["team", "rex-tab"])
            .env_clear()
            .env("TERM_PROGRAM", "rex")
            .env("PARLEY_TEST_REX_TAB", "1")
            .env(
                "BLOCK",
                format!("block:11111111-2222-3333-4444-55555555555{id}"),
            )
            .env("HOME", self.0.path())
            .env("PATH", format!("{}:/bin:/usr/bin", self.0.path().display()))
            .env(
                "REX_BLOCK",
                format!("block:11111111-2222-3333-4444-55555555555{id}"),
            )
            .stdin(Stdio::piped());
        cmd
    }
    fn expect(&self, want: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let got = fs::read_to_string(self.0.path().join("label")).unwrap();
            if got == want {
                return;
            }
            assert!(Instant::now() < deadline, "{got} != {want}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
fn send(c: &mut Child, n: usize) {
    writeln!(c.stdin.as_mut().unwrap(), "{n}").unwrap();
}
#[test]
fn automatic_and_one_owner() {
    let f = Fake::new("Window 55555555");
    let mut a = f.start(1);
    send(&mut a, 1);
    send(&mut a, 3);
    f.expect("⟳ 3 Claude");
    let mut b = f.start(2);
    send(&mut b, 4);
    std::thread::sleep(Duration::from_millis(600));
    assert!(b.try_wait().unwrap().is_none());
    // Repeated lock attempts must not spawn rex.
    let log = fs::read_to_string(f.0.path().join("calls")).unwrap();
    assert!(
        log.matches("api call block:11111111-2222-3333-4444-555555555552")
            .count()
            <= 2,
        "{log}"
    );
    f.expect("⟳ 3 Claude");
    send(&mut a, 0);
    f.expect("⟳ 4 Claude");
    b.wait().unwrap();
    a.wait().unwrap();
    f.expect("Window 55555555");
    assert_eq!(
        fs::read_to_string(f.0.path().join("writes")).unwrap(),
        "⟳ 3 Claude\n\n⟳ 4 Claude\n\n"
    );
}
#[test]
fn user_edit_and_crash_recovery() {
    let f = Fake::new("Moja");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 Moja");
    fs::write(f.0.path().join("label"), "Nowa").unwrap();
    a.wait().unwrap();
    f.expect("Nowa");
    let mut b = f.start(2);
    send(&mut b, 2);
    f.expect("⟳ 2 Nowa");
    b.kill().unwrap();
    b.wait().unwrap();
    f.start(3).wait().unwrap();
    f.expect("Nowa");
    fs::write(f.0.path().join("label"), "⟳ 1 Moja").unwrap();
    f.start(4).wait().unwrap();
    f.expect("⟳ 1 Moja");
}
#[test]
fn edit_between_reads_wins() {
    let f = Fake::new("Moja");
    fs::write(f.0.path().join("race"), "Nowa").unwrap();
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("Nowa");
    a.wait().unwrap();
    f.expect("Nowa");
    assert!(!f.0.path().join("writes").exists());
}
#[test]
fn closed_panel() {
    let f = Fake::new("-Żółć 🌤");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 -Żółć 🌤");
    fs::write(f.0.path().join("closed"), "").unwrap();
    f.expect("-Żółć 🌤");
    a.wait().unwrap();
}
#[test]
fn moved_panel() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 One");
    fs::write(f.0.path().join("second"), "Two").unwrap();
    fs::write(f.0.path().join("moved"), "").unwrap();
    f.expect("One");
    std::thread::sleep(Duration::from_millis(450));
    assert_eq!(
        fs::read_to_string(f.0.path().join("second")).unwrap(),
        "⟳ 1 Two"
    );
    a.wait().unwrap();
}
#[test]
fn retry_change_and_clear() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 One");
    for n in [2, 0] {
        fs::write(f.0.path().join("fail"), "").unwrap();
        send(&mut a, n);
        f.expect(if n == 0 { "One" } else { "⟳ 2 One" });
    }
    a.wait().unwrap();
}
#[test]
fn empty_title() {
    let f = Fake::new("Window 55555555");
    fs::write(f.0.path().join("title"), "{}").unwrap();
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1");
    a.wait().unwrap();
}
#[test]
fn gated() {
    for (k, v) in [
        ("PARLEY_REX_TAB", "0"),
        ("PARLEY_WORKER", "1"),
        ("TERM_PROGRAM", "vscode"),
        ("TERM", "screen-256color"),
        ("ZELLIJ", "0"),
    ] {
        let f = Fake::new("One");
        f.cmd(1).env(k, v).spawn().unwrap().wait().unwrap();
        assert!(!f.0.path().join("calls").exists(), "{k}");
    }
}
#[test]
fn signal_cleanup() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 One");
    unsafe {
        libc::kill(a.id() as i32, libc::SIGTERM);
    }
    f.expect("One");
    a.wait().unwrap();
}

#[test]
fn unavailable_rex_recovers() {
    for hang in [false, true] {
        let f = Fake::new("One");
        let d = f.0.path();
        if hang {
            fs::write(d.join("hang"), "").unwrap();
        } else {
            fs::rename(d.join("rex"), d.join("missing")).unwrap();
        }
        let mut a = f.start(1);
        send(&mut a, 1);
        std::thread::sleep(Duration::from_millis(650));
        f.expect("One");
        if hang {
            fs::remove_file(d.join("hang")).unwrap();
        } else {
            fs::rename(d.join("missing"), d.join("rex")).unwrap();
            std::thread::sleep(Duration::from_millis(650));
            assert!(!d.join("calls").exists());
            send(&mut a, 2);
        }
        f.expect(if hang { "⟳ 1 One" } else { "⟳ 2 One" });
        a.wait().unwrap();
        f.expect("One");
    }
}

#[test]
fn corrupt_record_and_idle() {
    let f = Fake::new("One");
    let d = f.0.path();
    let state = d.join(".local/state/parley/rex-tabs");
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&state)
        .unwrap();
    let p = state.join("11111111-2222-3333-4444-555555555555");
    fs::write(&p, "{").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 One");
    fs::write(d.join("label"), "New").unwrap();
    send(&mut a, 3);
    f.expect("⟳ 3 New");
    send(&mut a, 0);
    f.expect("New");
    let calls = fs::read(d.join("calls")).unwrap();
    std::thread::sleep(Duration::from_millis(1600));
    assert_eq!(calls, fs::read(d.join("calls")).unwrap());
    a.wait().unwrap();
}

#[test]
fn detached_panel() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 One");
    fs::write(f.0.path().join("detached"), "").unwrap();
    f.expect("One");
    a.wait().unwrap();
}

#[test]
fn final_restore_after_retries() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect("⟳ 1 One");
    let down = f.0.path().join("down");
    fs::write(&down, "").unwrap();
    send(&mut a, 0);
    std::thread::sleep(Duration::from_secs(3));
    f.expect("⟳ 1 One");
    fs::remove_file(down).unwrap();
    a.wait().unwrap();
    f.expect("One");
}
