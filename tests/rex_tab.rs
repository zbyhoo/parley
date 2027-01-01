use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "../src/team/rex_tab/counter.rs"]
mod counter;

fn marked(name: &str, count: usize) -> String {
    let tail = counter::text(count);
    let limit = 128 - 1 - tail.chars().count();
    let name: String = name.chars().take(limit).collect();
    format!("{name} {tail}")
}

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
    fn state(&self) -> std::path::PathBuf {
        self.0
            .path()
            .join(".local/state/parley/rex-tabs/11111111-2222-3333-4444-555555555555")
    }
    fn record(&self, data: &str) -> std::path::PathBuf {
        use std::os::unix::fs::DirBuilderExt;
        let path = self.state();
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path.parent().unwrap())
            .unwrap();
        fs::write(&path, data).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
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
    fn working(&self, name: &str, n: usize) {
        self.expect(&marked(name, n));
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
    f.working("Claude", 3);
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
    f.working("Claude", 3);
    send(&mut a, 0);
    f.working("Claude", 4);
    b.wait().unwrap();
    a.wait().unwrap();
    f.expect("Window 55555555");
    assert_eq!(
        fs::read_to_string(f.0.path().join("writes")).unwrap(),
        format!("{}\n\n{}\n\n", marked("Claude", 3), marked("Claude", 4))
    );
}
#[test]
fn user_edit_and_crash_recovery() {
    let f = Fake::new("Moja");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.working("Moja", 1);
    fs::write(f.0.path().join("label"), "Nowa").unwrap();
    a.wait().unwrap();
    f.expect("Nowa");
    let mut b = f.start(2);
    send(&mut b, 2);
    f.working("Nowa", 2);
    b.kill().unwrap();
    b.wait().unwrap();
    f.start(3).wait().unwrap();
    f.expect("Nowa");
    fs::write(f.0.path().join("label"), marked("Moja", 1)).unwrap();
    f.start(4).wait().unwrap();
    f.expect("Moja");
}
#[test]
fn restart_while_busy_preserves_full_name() {
    let name = "ż".repeat(128);
    let f = Fake::new(&name);
    let mut a = f.start(1);
    send(&mut a, 3);
    f.working(&name, 3);
    a.kill().unwrap();
    a.wait().unwrap();
    let mut b = f.start(2);
    send(&mut b, 12);
    f.working(&name, 12);
    send(&mut b, 2);
    f.working(&name, 2);
    b.wait().unwrap();
    f.expect(&name);
}
#[test]
fn legacy_record_recovers_either_side_of_a_rename() {
    let record = r#"{"original":"One","previous":"⟳ 1 One","next":"⟳ 3 One"}"#;
    let f = Fake::new("⟳ 1 One");
    f.record(record);
    f.start(1).wait().unwrap();
    f.expect("One");

    let f = Fake::new("⟳ 3 One");
    f.record(record);
    let mut a = f.start(1);
    send(&mut a, 2);
    f.working("One", 2);
    a.wait().unwrap();
    f.expect("One");

    let f = Fake::new("⟳ 3 Other");
    f.record(record);
    f.start(1).wait().unwrap();
    f.expect("⟳ 3 Other");
}
#[test]
fn legacy_owner_releases_its_lock_without_cleanup() {
    let f = Fake::new("⟳ 2 One");
    let path = f.record(r#"{"original":"One","previous":"⟳ 2 One","next":"⟳ 2 One"}"#);
    let lock = fs::File::create(path.with_extension("lock")).unwrap();
    lock.set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
    lock.lock().unwrap();
    let mut a = f.start(1);
    send(&mut a, 3);
    std::thread::sleep(Duration::from_millis(500));
    f.expect("⟳ 2 One");
    drop(lock);
    f.working("One", 3);
    a.wait().unwrap();
    f.expect("One");
    assert_eq!(
        fs::read_to_string(f.0.path().join("writes")).unwrap(),
        format!("{}\nOne\n", marked("One", 3))
    );
    assert!(!path.exists());
}
#[test]
fn legacy_automatic_label_restores_automatic_mode() {
    let f = Fake::new("⟳ 2 Claude");
    let path =
        f.record(r#"{"original":"Window 55555555","previous":"⟳ 2 Claude","next":"⟳ 2 Claude"}"#);
    f.start(1).wait().unwrap();
    f.expect("Window 55555555");
    assert_eq!(fs::read_to_string(f.0.path().join("writes")).unwrap(), "\n");
    assert!(!path.exists());
}
#[test]
fn late_edit_is_cleaned_at_idle_start() {
    let f = Fake::new("nowa (⅄ 3)");
    let mut a = f.start(1);
    f.expect("nowa");
    a.wait().unwrap();
    assert!(!f.state().exists());
}
#[test]
fn late_edit_is_updated_on_next_job() {
    let f = Fake::new("before");
    let mut a = f.start(1);
    send(&mut a, 3);
    f.working("before", 3);
    send(&mut a, 0);
    f.expect("before");
    let deadline = Instant::now() + Duration::from_secs(5);
    while f.state().exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::write(f.0.path().join("label"), "nowa (⅄ 3)").unwrap();
    send(&mut a, 2);
    f.expect("nowa (⅄ 2)");
    a.wait().unwrap();
    f.expect("nowa");
}
fn resubmit_unchanged(original: &str, title: &str, second: usize) {
    let f = Fake::new(original);
    fs::write(
        f.0.path().join("title"),
        serde_json::json!({"title":title}).to_string(),
    )
    .unwrap();
    let mut a = f.start(1);
    send(&mut a, 3);
    f.working(title, 3);
    send(&mut a, second);
    f.working(title, second);
    fs::write(f.0.path().join("label"), marked(title, 3)).unwrap();
    a.wait().unwrap();
    assert_eq!(
        fs::read_to_string(f.0.path().join("label")).unwrap(),
        original
    );
}
#[test]
fn stale_count_keeps_automatic_mode() {
    resubmit_unchanged("Window 55555555", "Claude", 2);
    resubmit_unchanged("Window 55555555", &"ż".repeat(128), 12);
}
#[test]
fn stale_count_keeps_full_name() {
    let name = "ż".repeat(128);
    resubmit_unchanged(&name, &name, 2);
    resubmit_unchanged(&name, &name, 12);
}
#[test]
fn automatic_title_can_be_renamed_without_a_counter() {
    let f = Fake::new("Window 55555555");
    let mut a = f.start(1);
    send(&mut a, 3);
    f.working("Claude", 3);
    fs::write(f.0.path().join("label"), "nowa").unwrap();
    send(&mut a, 2);
    f.working("nowa", 2);
    a.wait().unwrap();
    f.expect("nowa");
}
#[test]
fn edit_matches_the_next_count_without_another_rename() {
    let f = Fake::new("before");
    let mut a = f.start(1);
    send(&mut a, 3);
    f.working("before", 3);
    send(&mut a, 2);
    f.working("before", 2);
    fs::write(f.0.path().join("label"), "nowa (⅄ 3)").unwrap();
    send(&mut a, 3);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fs::read_to_string(f.state())
        .unwrap()
        .contains(r#""original":"nowa""#)
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    send(&mut a, 0);
    f.expect("nowa");
    a.wait().unwrap();
    assert_eq!(
        fs::read_to_string(f.0.path().join("writes")).unwrap(),
        "before (⅄ 3)\nbefore (⅄ 2)\nnowa\n"
    );
}
#[test]
fn plain_parentheses_belong_to_the_user() {
    let f = Fake::new("projekt (2)");
    let mut a = f.start(1);
    send(&mut a, 3);
    f.expect("projekt (2) (⅄ 3)");
    assert_eq!(counter::strip("projekt (2) (⅄ 3)"), Some("projekt (2)"));
    send(&mut a, 0);
    f.expect("projekt (2)");
    send(&mut a, 3);
    f.working("projekt (2)", 3);
    fs::write(f.0.path().join("label"), "edited (2)").unwrap();
    send(&mut a, 1);
    f.working("edited (2)", 1);
    a.wait().unwrap();
    f.expect("edited (2)");
}
#[test]
fn edit_keeps_a_stale_count_then_updates_and_restores() {
    let f = Fake::new("Window 55555555");
    let mut a = f.start(1);
    send(&mut a, 3);
    f.working("Claude", 3);
    send(&mut a, 2);
    f.working("Claude", 2);
    fs::write(f.0.path().join("label"), marked("edited (2)", 3)).unwrap();
    send(&mut a, 1);
    f.working("edited (2)", 1);
    a.wait().unwrap();
    f.expect("edited (2)");
}
#[test]
fn edited_counter_is_cleaned_even_without_another_update() {
    for race in [false, true] {
        let f = Fake::new("before");
        let mut a = f.start(1);
        send(&mut a, 3);
        f.working("before", 3);
        let file = if race { "race" } else { "label" };
        fs::write(f.0.path().join(file), marked("after", 3)).unwrap();
        a.wait().unwrap();
        f.expect("after");
    }
}
#[test]
fn restart_after_edit_with_stale_count() {
    let f = Fake::new("before");
    let mut a = f.start(1);
    send(&mut a, 3);
    f.working("before", 3);
    send(&mut a, 2);
    f.working("before", 2);
    fs::write(f.0.path().join("label"), marked("after", 3)).unwrap();
    a.kill().unwrap();
    a.wait().unwrap();
    f.start(2).wait().unwrap();
    f.expect("after");
}
#[test]
fn unowned_legacy_prefix_is_left_alone() {
    let label = "⟳ 2 nazwa";
    let f = Fake::new(label);
    let mut a = f.start(1);
    let calls = f.0.path().join("calls");
    let deadline = Instant::now() + Duration::from_secs(5);
    // Wait for both the idle inspection and the busy update.
    for (count, reads) in [(0, 1), (3, 2)] {
        send(&mut a, count);
        while fs::read_to_string(&calls)
            .unwrap_or_default()
            .matches("window inspect")
            .count()
            < reads
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    a.wait().unwrap();
    f.expect(label);
    assert!(!f.0.path().join("writes").exists());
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
    f.working("-Żółć 🌤", 1);
    fs::write(f.0.path().join("closed"), "").unwrap();
    f.expect("-Żółć 🌤");
    a.wait().unwrap();
}
#[test]
fn moved_panel() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.working("One", 1);
    fs::write(f.0.path().join("second"), "Two").unwrap();
    fs::write(f.0.path().join("moved"), "").unwrap();
    f.expect("One");
    std::thread::sleep(Duration::from_millis(450));
    assert_eq!(
        fs::read_to_string(f.0.path().join("second")).unwrap(),
        marked("Two", 1)
    );
    a.wait().unwrap();
    assert_eq!(
        fs::read_to_string(f.0.path().join("second")).unwrap(),
        "Two"
    );
}
#[test]
fn retry_change_and_clear() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.working("One", 1);
    for n in [2, 0] {
        fs::write(f.0.path().join("fail"), "").unwrap();
        send(&mut a, n);
        if n == 0 {
            f.expect("One");
        } else {
            f.working("One", n);
        }
    }
    a.wait().unwrap();
}
#[test]
fn empty_title() {
    let f = Fake::new("Window 55555555");
    fs::write(f.0.path().join("title"), "{}").unwrap();
    let mut a = f.start(1);
    send(&mut a, 1);
    f.expect(&counter::text(1));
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
    f.working("One", 1);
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
        f.working("One", if hang { 1 } else { 2 });
        a.wait().unwrap();
        f.expect("One");
    }
}

#[test]
fn corrupt_record_and_idle() {
    let f = Fake::new("One");
    let d = f.0.path();
    f.record("{");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.working("One", 1);
    fs::write(d.join("label"), "New").unwrap();
    send(&mut a, 3);
    f.working("New", 3);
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
    f.working("One", 1);
    fs::write(f.0.path().join("detached"), "").unwrap();
    f.expect("One");
    a.wait().unwrap();
}

#[test]
fn final_restore_after_retries() {
    let f = Fake::new("One");
    let mut a = f.start(1);
    send(&mut a, 1);
    f.working("One", 1);
    let down = f.0.path().join("down");
    fs::write(&down, "").unwrap();
    send(&mut a, 0);
    std::thread::sleep(Duration::from_secs(3));
    f.working("One", 1);
    fs::remove_file(down).unwrap();
    a.wait().unwrap();
    f.expect("One");
}
