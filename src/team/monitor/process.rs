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

#[cfg(target_os = "macos")]
fn alive(pid: i32, start: u64) -> bool {
    // PROC_PIDTBSDINFO reports ownership, process state and birth time,
    // without inspecting command arguments or the process environment.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of_val(&info) as i32;
        let n = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size);
        const ZOMBIE: u32 = 5;
        n == size
            && info.pbi_uid == libc::geteuid()
            && info.pbi_status != ZOMBIE
            && info.pbi_start_tvsec <= start
    }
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
fn rejects_stale_start_or_mismatched_pid() {
    let pid = std::process::id();
    let name = format!("{pid}.json");
    let path = Path::new(&name);
    assert!(matches(path, pid, super::now()));
    assert!(!matches(path, pid, 1));
    assert!(!matches(path, pid, super::now() + 600));
    assert!(!matches(Path::new("0.json"), pid, super::now()));
}
