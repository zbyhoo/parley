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
fn alive(pid: i32, start: u64) -> bool {
    use std::os::unix::fs::MetadataExt;
    let file = format!("/proc/{pid}/stat");
    if !std::fs::metadata(&file).is_ok_and(|m| m.uid() == unsafe { libc::geteuid() }) {
        return false;
    }
    let Ok(stat) = std::fs::read(&file) else {
        return false;
    };
    let Some(end) = stat.iter().rposition(|b| *b == b')') else {
        return false;
    };
    let mut fields = stat[end + 1..]
        .split(|b| b.is_ascii_whitespace())
        .filter(|v| !v.is_empty());
    if matches!(fields.next(), None | Some(b"Z" | b"X")) {
        return false;
    }
    // Field 22 is the process start in clock ticks since boot.
    let Some(ticks) = fields
        .nth(18)
        .and_then(|v| std::str::from_utf8(v).ok()?.parse::<u64>().ok())
    else {
        return false;
    };
    let frequency = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let now = super::now_ms();
    let mut boot: libc::timespec = unsafe { std::mem::zeroed() };
    if frequency <= 0 || unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut boot) } != 0 {
        return false;
    }
    let elapsed = (boot.tv_sec as u64) * 1000 + boot.tv_nsec as u64 / 1_000_000;
    now.saturating_sub(elapsed)
        .saturating_add(ticks.saturating_mul(1000) / frequency as u64)
        / 1000
        <= start.saturating_add(1)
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
