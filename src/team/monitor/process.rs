//! PID existence alone is insufficient after a crash or a reboot.
use std::path::Path;

// Skip abandoned files before opening any snapshot contents. Ownership,
// birth time and zombie state are verified separately after decoding.
pub(super) fn candidate(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.parse::<i32>().ok())
        .is_some_and(|pid| pid > 0 && unsafe { libc::kill(pid, 0) } == 0)
}

pub(super) fn matches(path: &Path, pid: u32, start: u64) -> bool {
    pid > 0
        && pid <= i32::MAX as u32
        && path.file_stem().and_then(|s| s.to_str()) == Some(&pid.to_string())
        && start <= super::now()
        && alive(pid as i32, start)
}

// PROC_PIDTBSDINFO reports ownership, process state and birth time,
// without inspecting command arguments or the process environment.
#[cfg(target_os = "macos")]
fn info(pid: i32) -> Option<libc::proc_bsdinfo> {
    const ZOMBIE: u32 = 5;
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of_val(&info) as i32;
        let n = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size);
        (n == size && info.pbi_uid == libc::geteuid() && info.pbi_status != ZOMBIE).then_some(info)
    }
}

#[cfg(target_os = "macos")]
fn alive(pid: i32, start: u64) -> bool {
    info(pid).is_some_and(|info| info.pbi_start_tvsec <= start)
}

/// Process birth time in UNIX milliseconds, read from the OS without spawning a subprocess.
#[cfg(target_os = "macos")]
pub(super) fn started_ms(pid: u32) -> Option<u64> {
    let pid: i32 = pid.try_into().ok().filter(|&p| p > 0)?;
    let info = info(pid)?;
    (info.pbi_start_tvsec > 0).then(|| {
        info.pbi_start_tvsec
            .saturating_mul(1000)
            .saturating_add(info.pbi_start_tvusec / 1000)
    })
}

/// Parent PID and program name of our own running process.
#[cfg(target_os = "macos")]
pub(in crate::team) fn parent(pid: u32) -> Option<(u32, String)> {
    let info = info(pid.try_into().ok()?)?;
    let name = info
        .pbi_comm
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8 as char)
        .collect();
    Some((info.pbi_ppid, name))
}

#[cfg(target_os = "linux")]
pub(in crate::team) fn parent(pid: u32) -> Option<(u32, String)> {
    use std::os::unix::fs::MetadataExt;
    let file = format!("/proc/{pid}/stat");
    if std::fs::metadata(&file).ok()?.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let stat = String::from_utf8_lossy(&std::fs::read(&file).ok()?).into_owned();
    let (head, tail) = stat.rsplit_once(')')?;
    let mut fields = tail.split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    let name = head.split_once('(')?.1.to_owned();
    Some((fields.next()?.parse().ok()?, name))
}

#[cfg(target_os = "linux")]
fn raw_started_ms(pid: i32) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let file = format!("/proc/{pid}/stat");
    if std::fs::metadata(&file).ok()?.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    let stat = std::fs::read(&file).ok()?;
    let end = stat.iter().rposition(|b| *b == b')')?;
    let mut fields = stat[end + 1..]
        .split(|b| b.is_ascii_whitespace())
        .filter(|v| !v.is_empty());
    if matches!(fields.next(), None | Some(b"Z" | b"X")) {
        return None;
    }
    // Field 22 is the process start in clock ticks since boot.
    let ticks = fields
        .nth(18)
        .and_then(|v| std::str::from_utf8(v).ok()?.parse::<u64>().ok())?;
    let frequency = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let now = super::now_ms();
    let mut boot: libc::timespec = unsafe { std::mem::zeroed() };
    if frequency <= 0 || unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut boot) } != 0 {
        return None;
    }
    let elapsed = (boot.tv_sec as u64) * 1000 + boot.tv_nsec as u64 / 1_000_000;
    Some(
        now.saturating_sub(elapsed)
            .saturating_add(ticks.saturating_mul(1000) / frequency as u64),
    )
}

#[cfg(target_os = "linux")]
fn alive(pid: i32, start: u64) -> bool {
    raw_started_ms(pid).is_some_and(|ms| ms / 1000 <= start.saturating_add(1))
}

/// Process birth time in UNIX milliseconds, floored to whole seconds to cover
/// clock-tick quantization and wall/boottime sampling jitter on Linux.
#[cfg(target_os = "linux")]
pub(super) fn started_ms(pid: u32) -> Option<u64> {
    let pid: i32 = pid.try_into().ok().filter(|&p| p > 0)?;
    let ms = raw_started_ms(pid)?;
    (ms >= 1000).then_some((ms / 1000).saturating_mul(1000))
}

/// Lower bound in UNIX ms for journal rows belonging to a live server process.
/// Prefers the OS process birth time (survives `hide()`/`show()` recreations of `Publisher`)
/// and falls back to `snapshot_start_sec * 1000` if the birth time cannot be read.
pub(super) fn live_since_ms(pid: u32, snapshot_start_sec: u64) -> u64 {
    match started_ms(pid) {
        Some(born_ms) if born_ms > 0 => born_ms,
        _ => snapshot_start_sec.saturating_mul(1000),
    }
}

/// When this process was started, on a clock that never goes back. Only good for
/// comparing processes. The value survives exec.
#[cfg(target_os = "macos")]
pub(in crate::team) fn born() -> Option<u64> {
    unsafe {
        let mut info: libc::rusage_info_v0 = std::mem::zeroed();
        let pid = libc::getpid();
        let n = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, (&raw mut info).cast());
        (n == 0).then_some(info.ri_proc_start_abstime)
    }
}

#[cfg(target_os = "linux")]
pub(in crate::team) fn born() -> Option<u64> {
    let stat = String::from_utf8_lossy(&std::fs::read("/proc/self/stat").ok()?).into_owned();
    let (_, tail) = stat.rsplit_once(')')?;
    tail.split_ascii_whitespace().nth(19)?.parse().ok()
}

#[test]
fn processes_are_ordered_by_their_start() {
    if std::env::var_os("TEST_PARLEY_BORN").is_some() {
        println!("born={}", born().unwrap());
        return;
    }
    // Claude starts a hook with a shell that is replaced by the program.
    let started: Vec<u64> = (0..3)
        .map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", "exec \"$0\" --nocapture processes_are_ordered"])
                .arg(std::env::current_exe().unwrap())
                .env("TEST_PARLEY_BORN", "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let born = text.split_once("born=").unwrap().1;
            born.split_whitespace().next().unwrap().parse().unwrap()
        })
        .collect();
    assert!(born().unwrap() < started[0] && started.is_sorted());
    assert!(started[0] < started[1] && started[1] < started[2]);
}

#[test]
fn parent_of_a_live_process_is_known() {
    let (ppid, name) = parent(std::process::id()).unwrap();
    assert_eq!(ppid, unsafe { libc::getppid() } as u32);
    assert!(!name.is_empty());
    assert!(parent(u32::MAX).is_none());
}

#[test]
fn rejects_stale_start_or_mismatched_pid() {
    let pid = std::process::id();
    let name = format!("{pid}.json");
    let path = Path::new(&name);
    assert!(matches(path, pid, super::now()));
    assert!(!matches(path, pid, 1));
    assert!(!matches(path, pid, super::now() + 600));
    assert!(!matches(Path::new("0.json"), pid, super::now()));
}

#[test]
fn started_ms_reads_current_process_and_live_since_falls_back_to_snapshot_start() {
    let pid = std::process::id();
    let born_ms = started_ms(pid).expect("current process birth time");
    assert!(born_ms > 0 && born_ms <= super::now_ms());
    // Recreated Publisher (later snapshot.start after hide()/show()) still uses process birth time.
    let later_start = super::now() + 600;
    assert_eq!(live_since_ms(pid, later_start), born_ms);
    // Unreadable PID falls back to snapshot.start * 1000.
    assert_eq!(live_since_ms(u32::MAX, 2000), 2_000_000);
}
