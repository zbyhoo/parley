//! Generic terminal status reporting via Program Status Protocol (OSC 7501).
//!
//! Uses only standard escape sequences (never multiplexer-specific APIs).
//! Reports only the Parley record (`id=parley/<pid>`) with generic agent counts,
//! never task text, prompts, agent names, or secrets. A small pipe-EOF guard
//! guarantees the status is cleared even if the MCP server dies with SIGKILL.
use super::{Team, monitor, wake::Phase};
use std::fs::{self, File};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Base64 of "Parley" (6 bytes -> exact 8-char RFC 4648 encoding).
const TITLE_B64: &str = "UGFybGV5";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Clear,
    Working(usize),
    Blocked(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transport {
    Off,
    Direct,
    Tmux,
}

struct ClearGuard {
    writer: std::io::PipeWriter,
    child: Child,
}

impl ClearGuard {
    fn spawn(tty: File, clear_seq: &str) -> Option<Self> {
        // The guard has nothing else to do, so it can wait for a full terminal.
        // The server has its own descriptor and never waits.
        unsafe {
            let fd = tty.as_raw_fd();
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) < 0 {
                return None;
            }
        }
        let (reader, writer) = std::io::pipe().ok()?;
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "if read -r x && test \"$x\" = ok; then exit 0; fi; printf '%s' \"$1\"",
            "parley-status-guard",
            clear_seq,
        ])
        .env_clear()
        .stdin(Stdio::from(reader))
        .stdout(Stdio::from(tty))
        .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                for sig in [
                    libc::SIGHUP,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                ] {
                    libc::signal(sig, libc::SIG_IGN);
                }
                Ok(())
            });
        }
        let child = cmd.spawn().ok()?;
        Some(Self { writer, child })
    }

    fn disarm(mut self) {
        let _ = self.writer.write_all(b"ok\n");
        drop(self.writer);
        // Someone can have stopped it with SIGSTOP. Never wait for that.
        let deadline = Instant::now() + Duration::from_millis(500);
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Let the guard clear the status now, through its own descriptor.
    fn fire(self) {
        let Self { writer, mut child } = self;
        drop(writer);
        std::thread::spawn(move || child.wait());
    }
}

/// Ends a sequence cut in the middle. The second one is for a cut right after
/// an ESC. A terminal ignores both outside of a sequence.
const CLOSE: &str = "\x1b\\\x1b\\";

fn close(transport: Transport) -> String {
    match transport {
        // The first pair ends the passthrough. tmux then hands the cut content
        // to the outer terminal, which needs an end of its own.
        Transport::Tmux => format!("{CLOSE}{}", wrap(CLOSE, transport)),
        _ => CLOSE.to_owned(),
    }
}

/// Run without SIGTTOU: with `stty tostop` a write from a background process
/// group would stop the whole server. The kernel allows it when blocked.
fn without_ttou<T>(run: impl FnOnce() -> T) -> T {
    unsafe {
        let mut mask = std::mem::zeroed();
        let mut previous = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGTTOU);
        let blocked = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut previous) == 0;
        let out = run();
        if blocked {
            libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        }
        out
    }
}

/// Write to a nonblocking terminal. True only after the whole text went out.
/// Another program can write after a part of it, so finish it at once, but
/// the MCP server must never wait for a stopped terminal.
fn send(out: &mut impl Write, text: &str, cut: &mut bool, close: &str) -> bool {
    send_with(out, text, cut, close, std::thread::sleep)
}

fn send_with(
    out: &mut impl Write,
    text: &str,
    cut: &mut bool,
    close: &str,
    mut sleep: impl FnMut(Duration),
) -> bool {
    const RETRY_WINDOW: Duration = Duration::from_millis(50);
    // Timer coalescing or preemption can exhaust the time window in one pause;
    // still retry a few times without sleeping again once the window has passed.
    const MIN_RETRIES: u8 = 3;
    let mut bytes = text.as_bytes().to_vec();
    if *cut {
        bytes.splice(0..0, close.bytes());
    }
    let mut left = &bytes[..];
    let mut deadline = None;
    let mut retries = 0u8;
    while !left.is_empty() {
        match out.write(left) {
            Ok(n) if n > 0 => {
                left = &left[n..];
                *cut = !left.is_empty();
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && left.len() < bytes.len() => {
                let now = Instant::now();
                let until = *deadline.get_or_insert_with(|| now + RETRY_WINDOW);
                if retries >= MIN_RETRIES && now >= until {
                    return false;
                }
                retries = retries.saturating_add(1);
                if let Some(remaining) = until.checked_duration_since(now)
                    && !remaining.is_zero()
                {
                    sleep(Duration::from_millis(2).min(remaining));
                }
            }
            _ => return false,
        }
    }
    true
}

/// A CLI can clear the records of the whole terminal, also ours, around the
/// start and the end of its turn. Repeat ours a moment later.
const REPEAT: Duration = Duration::from_secs(1);

pub(super) struct Reporter {
    /// What the terminal shows. A failed write leaves it unchanged, so the
    /// next turn of the server loop tries again.
    state: State,
    transport: Option<Transport>,
    phase: Phase,
    repeat: Option<Instant>,
    guard: Option<ClearGuard>,
    last_tty: Option<PathBuf>,
    last_pid: Option<u32>,
    cut: bool,
}

impl Default for Reporter {
    fn default() -> Self {
        Self {
            state: State::Clear,
            transport: None,
            phase: Phase::Unknown,
            repeat: None,
            guard: None,
            last_tty: None,
            last_pid: None,
            cut: false,
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        // A guard that stays armed clears the status after the server is gone.
        self.clear();
    }
}

impl Reporter {
    fn open(&self) -> Option<File> {
        open_tty(self.last_tty.as_deref(), self.last_pid)
    }

    fn send(&mut self, out: &mut impl Write, state: State, transport: Transport) -> bool {
        let text = wrap(&osc7501(state), transport);
        without_ttou(|| send(out, &text, &mut self.cut, &close(transport)))
    }

    fn update_active<W: Write>(
        &mut self,
        state: State,
        transport: impl FnOnce(&mut Option<Transport>) -> Transport,
        open: impl FnOnce(Transport) -> Option<W>,
    ) {
        if !self.cut && state == self.state && self.repeat.is_none_or(|at| Instant::now() < at) {
            return;
        }
        let transport = transport(&mut self.transport);
        if transport == Transport::Off {
            self.state = state;
            self.repeat = None;
            return;
        }
        let Some(mut out) = open(transport) else {
            return;
        };
        if self.send(&mut out, state, transport) {
            self.state = state;
            // Keep a repeat that is still ahead: the CLI may not be done yet.
            self.repeat = self.repeat.filter(|at| Instant::now() < *at);
        }
    }

    pub(super) fn update(
        &mut self,
        state: State,
        phase: Phase,
        tty: Option<&Path>,
        coordinator_pid: Option<u32>,
    ) {
        if let Some(path) = tty {
            self.last_tty = Some(path.to_path_buf());
        }
        if coordinator_pid.is_some() {
            self.last_pid = coordinator_pid;
        }
        if phase != self.phase {
            self.phase = phase;
            self.repeat = Some(Instant::now() + REPEAT);
        }
        if state == State::Clear {
            self.clear();
            return;
        }
        let mut guard = self.guard.take();
        let last_tty = self.last_tty.clone();
        let last_pid = self.last_pid;
        self.update_active(
            state,
            |cached| {
                if suppressed() {
                    Transport::Off
                } else {
                    *cached.get_or_insert_with(detect_live_transport)
                }
            },
            |transport| {
                let file = open_tty(last_tty.as_deref(), last_pid)?;
                if guard.is_none() {
                    // Its own open(), because a duplicate would share O_NONBLOCK. The
                    // server can die in the middle of a sequence, so end that first.
                    let text = close(transport) + &wrap(&osc7501(State::Clear), transport);
                    guard = open_tty(last_tty.as_deref(), last_pid)
                        .and_then(|tty| ClearGuard::spawn(tty, &text));
                }
                Some(file)
            },
        );
        self.guard = guard;
    }

    pub(super) fn clear(&mut self) {
        // After a failed first report only the guard or a cut sequence is there.
        if self.state == State::Clear && self.guard.is_none() && !self.cut {
            return;
        }
        if let Some(t) = self.transport.filter(|t| *t != Transport::Off) {
            match self.open() {
                Some(mut file) => {
                    if !self.send(&mut file, State::Clear, t) {
                        return;
                    }
                }
                // The guard still has the terminal open.
                None => {
                    if let Some(guard) = self.guard.take() {
                        guard.fire();
                    }
                    self.cut = false;
                }
            }
        }
        if let Some(guard) = self.guard.take() {
            guard.disarm();
        }
        self.state = State::Clear;
    }
}

/// Summarize active work and open questions across the current team and any
/// parked teams still finishing in this window.
pub(super) fn team_state<'a>(teams: impl IntoIterator<Item = &'a Team>) -> (State, usize) {
    let mut asked = 0usize;
    let mut working = 0usize;
    for team in teams {
        for j in &team.jobs {
            if j.asked() {
                asked += 1;
            } else if matches!(j.info["status"].as_str(), Some("running" | "queued")) {
                working += 1;
            }
        }
    }
    let state = if asked > 0 {
        State::Blocked(asked)
    } else if working > 0 {
        State::Working(working)
    } else {
        State::Clear
    };
    (state, working)
}

/// Capture the controlling terminal path at launcher startup so detached MCP
/// servers (such as Pi, which starts MCP with `setsid()`) can still reach the
/// coordinator's PTY after verifying ownership.
pub(super) fn current_tty() -> Option<PathBuf> {
    let mut buf = [0 as libc::c_char; 256];
    for fd in [0, 1, 2] {
        let rc = unsafe { libc::ttyname_r(fd, buf.as_mut_ptr(), buf.len()) };
        if rc == 0 {
            let name = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
                .to_str()
                .ok()?;
            if name.starts_with("/dev/") {
                return Some(PathBuf::from(name));
            }
        }
    }
    None
}

fn suppressed() -> bool {
    if std::env::var("PARLEY_TEST_STATUS_TTY").as_deref() == Ok("1") {
        return false;
    }
    cfg!(test)
        || std::env::var_os("HOME").is_some_and(|home| {
            let home = Path::new(&home);
            !home.is_absolute() || !home.is_dir() || super::test_marker(home).is_some()
        })
}

fn open_tty(fallback: Option<&Path>, coordinator_pid: Option<u32>) -> Option<File> {
    let test_override = std::env::var("PARLEY_TEST_STATUS_TTY").as_deref() == Ok("1");
    if !test_override && let Ok(file) = open_verified_tty(Path::new("/dev/tty")) {
        return Some(file);
    }
    let path = fallback.filter(|p| p.is_absolute() && p.starts_with("/dev/"))?;
    if !test_override
        && let Some(pid) = coordinator_pid
        && monitor::process::parent(pid).is_none()
    {
        return None;
    }
    open_verified_tty(path).ok()
}

fn open_verified_tty(path: &Path) -> std::io::Result<File> {
    let file = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(path)?;
    let meta = file.metadata()?;
    let fd = file.as_raw_fd();
    if !meta.file_type().is_char_device() || unsafe { libc::isatty(fd) } != 1 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    if path != Path::new("/dev/tty") && meta.uid() != unsafe { libc::geteuid() } {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

pub(super) fn lineage() -> Vec<(u32, String)> {
    let mut pid = std::process::id();
    let mut chain = Vec::new();
    for _ in 0..48 {
        let Some((parent, name)) = monitor::process::parent(pid) else {
            break;
        };
        chain.push((pid, name));
        if parent <= 1 || parent == pid {
            break;
        }
        pid = parent;
    }
    chain
}

fn detect_live_transport() -> Transport {
    let chain = if std::env::var("PARLEY_TEST_STATUS_TTY").as_deref() == Ok("1") {
        Vec::new()
    } else {
        lineage()
    };
    detect_transport(
        &chain,
        |k| std::env::var(k).unwrap_or_default(),
        |pane| {
            let mut cmd = Command::new("tmux");
            cmd.args(["show-options", "-Apqv", "-t", pane, "allow-passthrough"]);
            super::quota::read_catalog(&mut cmd, Duration::from_millis(300))
                .is_ok_and(|out| matches!(out.trim_ascii(), b"on" | b"all"))
        },
    )
}

/// Every terminal ignores an unknown OSC (ECMA-48). Only tmux needs a wrapper,
/// so find out what is nearer: tmux or a terminal that inherited its variables.
fn detect_transport(
    chain: &[(u32, String)],
    env: impl Fn(&str) -> String,
    passthrough: impl Fn(&str) -> bool,
) -> Transport {
    let pane = env("TMUX_PANE");
    let known = !env("TMUX").is_empty()
        && pane
            .strip_prefix('%')
            .is_some_and(|s| s.parse::<u32>().is_ok());
    let tmux = || {
        if known && passthrough(&pane) {
            Transport::Tmux
        } else {
            Transport::Off
        }
    };
    for (_, name) in chain {
        match name.to_ascii_lowercase().as_str() {
            "tmux" | "tmux: server" => return tmux(),
            "rex" | "rex server" | "itermserver" | "iterm2" | "terminal" | "herdr" | "screen"
            | "zellij" | "zellij-server" | "ghostty" | "wezterm-gui" | "wezterm-mux-ser" => {
                return Transport::Direct;
            }
            _ => {}
        }
    }
    // tmux sets its own TERM_PROGRAM and TERM. REX_BLOCK stays inside of it.
    let term = env("TERM").to_ascii_lowercase();
    if known
        && !env("TERM_PROGRAM").eq_ignore_ascii_case("rex")
        && (term.starts_with("tmux") || term.starts_with("screen"))
    {
        return tmux();
    }
    Transport::Direct
}

fn wrap(seq: &str, transport: Transport) -> String {
    if transport == Transport::Tmux {
        format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
    } else {
        seq.to_owned()
    }
}

fn message(state: State) -> Option<String> {
    match state {
        State::Clear => None,
        State::Working(1) => Some("1 agent pracuje".into()),
        State::Working(n) => Some(format!("{n} agentów pracuje")),
        State::Blocked(1) => Some("1 agent czeka na odpowiedź".into()),
        State::Blocked(n) => Some(format!("{n} agentów czeka na odpowiedź")),
    }
}

// Two servers can share a window for a while, e.g. when a host reconnects. Each
// one owns a separate child of `parley` and never clears the other.
fn osc7501(state: State) -> String {
    let id = format!("parley/{}", std::process::id());
    match state {
        State::Clear => format!("\x1b]7501;id={id}:state=clear\x1b\\"),
        State::Working(_) => {
            let msg = base64_encode(message(state).unwrap().as_bytes());
            format!("\x1b]7501;id={id}:state=working:app=parley:title={TITLE_B64}:msg={msg}\x1b\\")
        }
        State::Blocked(_) => {
            let msg = base64_encode(message(state).unwrap().as_bytes());
            format!(
                "\x1b]7501;id={id}:state=blocked:kind=question:app=parley:title={TITLE_B64}:msg={msg}\x1b\\"
            )
        }
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_osc7501_match_program_status_protocol() {
        assert_eq!(base64_encode(b"Parley"), TITLE_B64);
        assert_eq!(base64_encode(b"1 agent pracuje"), "MSBhZ2VudCBwcmFjdWpl");
        let id = format!("parley/{}", std::process::id());
        assert_eq!(
            osc7501(State::Working(1)),
            format!(
                "\x1b]7501;id={id}:state=working:app=parley:title=UGFybGV5:msg=MSBhZ2VudCBwcmFjdWpl\x1b\\"
            )
        );
        let blocked = osc7501(State::Blocked(1));
        assert!(blocked.starts_with(&format!(
            "\x1b]7501;id={id}:state=blocked:kind=question:app=parley:title=UGFybGV5:msg="
        )));
        assert!(blocked.ends_with("\x1b\\"));
        assert!(blocked.len() < 256);
        assert_eq!(
            osc7501(State::Clear),
            format!("\x1b]7501;id={id}:state=clear\x1b\\")
        );
    }

    /// Accepts the given number of bytes in turn, 0 for a full terminal.
    struct Tty(Vec<u8>, Vec<usize>);
    impl Write for Tty {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let room = if self.1.is_empty() {
                buf.len()
            } else {
                self.1.remove(0)
            };
            if room == 0 {
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            let n = room.min(buf.len());
            self.0.extend(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_full_terminal_gets_a_whole_sequence_or_a_closed_one() {
        let text = "\x1b]abc\x1b\\";
        let mut cut = false;
        // Nothing went out: not delivered, nothing to close.
        let mut tty = Tty(vec![], vec![0]);
        assert!(!send(&mut tty, text, &mut cut, CLOSE));
        assert!(!cut && tty.0.is_empty());
        // The rest follows at once.
        let mut tty = Tty(vec![], vec![3, 0, 0, 2]);
        assert!(send(&mut tty, text, &mut cut, CLOSE));
        assert!(!cut);
        assert_eq!(tty.0, text.as_bytes());
        // A stopped terminal cannot hold the server. The next write closes
        // the cut sequence and repeats the whole one.
        let mut stopped = vec![0; 1000];
        stopped[0] = 4;
        let mut tty = Tty(vec![], stopped);
        let start = Instant::now();
        assert!(!send(&mut tty, text, &mut cut, CLOSE));
        assert!(cut && start.elapsed() < Duration::from_secs(1));
        tty.1 = vec![0];
        assert!(!send(&mut tty, text, &mut cut, CLOSE));
        assert!(cut);
        assert!(send(&mut tty, text, &mut cut, CLOSE));
        assert!(!cut);
        assert_eq!(tty.0, format!("\x1b]ab{CLOSE}{text}").as_bytes());
    }

    #[test]
    fn a_delayed_retry_still_finishes_a_cut_sequence() {
        struct Delayed(Tty, u8);
        impl Write for Delayed {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let res = self.0.write(buf);
                if res.is_err() {
                    self.1 += 1;
                    // Simulate a coalesced sleep overrunning the 50 ms window
                    // between the first and second WouldBlock.
                    if self.1 == 2 {
                        std::thread::sleep(Duration::from_millis(60));
                    }
                }
                res
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let text = "\x1b]abc\x1b\\";
        let mut cut = false;
        let mut tty = Delayed(Tty(vec![], vec![3, 0, 0, 2]), 0);
        assert!(send(&mut tty, text, &mut cut, CLOSE));
        assert!(!cut);
        assert_eq!(tty.0.0, text.as_bytes());
    }

    #[test]
    fn permanent_block_after_window_retries_without_extra_sleeps() {
        struct Counting(Tty, usize);
        impl Write for Counting {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.1 += 1;
                self.0.write(buf)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let text = "\x1b]abc\x1b\\";
        let mut cut = false;
        let mut tty = Counting(Tty(vec![], vec![3, 0, 0, 0, 0, 0, 0]), 0);
        let mut sleeps = 0usize;
        assert!(!send_with(&mut tty, text, &mut cut, CLOSE, |_| {
            sleeps += 1;
            if sleeps == 1 {
                std::thread::sleep(Duration::from_millis(60));
            }
        }));
        assert!(cut);
        assert_eq!(sleeps, 1);
        // 1 partial write + 1 initial WouldBlock + 3 retries.
        assert_eq!(tty.1, 5);
    }

    #[test]
    fn returning_to_previous_state_still_closes_a_cut_sequence() {
        let mut reporter = Reporter::default();
        let mut tty = Tty(vec![], vec![]);
        reporter.update_active(State::Working(1), |_| Transport::Direct, |_| Some(&mut tty));
        assert_eq!(reporter.state, State::Working(1));
        assert!(!reporter.cut);

        // Partial write of Working(2) leaves an unclosed OSC while state stays Working(1).
        let mut blocked = vec![0; 100];
        blocked[0] = 4;
        tty.0.clear();
        tty.1 = blocked;
        reporter.update_active(State::Working(2), |_| Transport::Direct, |_| Some(&mut tty));
        assert_eq!(reporter.state, State::Working(1));
        assert!(reporter.cut);

        // Returning to Working(1) must not be skipped: it closes the cut OSC and writes Working(1).
        tty.1.clear();
        reporter.update_active(State::Working(1), |_| Transport::Direct, |_| Some(&mut tty));
        assert!(!reporter.cut);
        let want = format!(
            "{}{CLOSE}{}",
            &osc7501(State::Working(2))[..4],
            osc7501(State::Working(1))
        );
        assert_eq!(tty.0, want.as_bytes());
    }

    #[test]
    fn a_cut_sequence_is_closed_in_tmux_and_in_the_outer_terminal() {
        assert_eq!(close(Transport::Direct), CLOSE);
        assert_eq!(
            close(Transport::Tmux),
            format!("{CLOSE}\x1bPtmux;\x1b\x1b\\\x1b\x1b\\\x1b\\")
        );
        assert_eq!(
            wrap("\x1b]7501;id=parley/1:state=clear\x1b\\", Transport::Tmux),
            "\x1bPtmux;\x1b\x1b]7501;id=parley/1:state=clear\x1b\x1b\\\x1b\\"
        );
    }

    #[test]
    fn only_the_nearest_tmux_with_passthrough_gets_a_wrapper() {
        let env = |vars: &'static [(&str, &str)]| {
            move |key: &str| {
                let found = vars.iter().find(|(k, _)| *k == key);
                found.map_or(String::new(), |(_, v)| (*v).to_owned())
            }
        };
        let tmux: &[_] = &[
            ("TMUX", "/tmp/tmux,1,0"),
            ("TMUX_PANE", "%5"),
            ("TERM", "tmux-256color"),
            ("TERM_PROGRAM", "tmux"),
            ("REX_BLOCK", "outer"),
        ];
        let inherited: &[_] = &[
            ("TMUX", "/tmp/tmux,1,0"),
            ("TMUX_PANE", "%5"),
            ("TERM", "screen"),
            ("TERM_PROGRAM", "rex"),
        ];
        let on = |pane: &str| {
            assert_eq!(pane, "%5");
            true
        };
        let chain =
            |names: &[&str]| -> Vec<_> { names.iter().map(|n| (1, n.to_string())).collect() };
        for (names, vars, passthrough, expected) in [
            (&["zsh", "tmux", "rex"][..], tmux, true, Transport::Tmux),
            (&["tmux: server"], tmux, true, Transport::Tmux),
            (&["tmux: server"], tmux, false, Transport::Off),
            (&["tmux"], &[], true, Transport::Off),
            (&[], tmux, true, Transport::Tmux),
            (&[], tmux, false, Transport::Off),
            // macOS reports "rex", Linux the whole title. Both keep old
            // variables of a tmux they were started from.
            (&["zsh", "rex", "tmux"], tmux, true, Transport::Direct),
            (&["rex server"], tmux, true, Transport::Direct),
            (&[], inherited, true, Transport::Direct),
            (&["ghostty"], &[], false, Transport::Direct),
            (&[], &[], false, Transport::Direct),
        ] {
            let found = detect_transport(&chain(names), env(vars), |p| on(p) && passthrough);
            assert_eq!(found, expected, "{names:?} {vars:?}");
        }
    }

    #[test]
    fn a_stopped_guard_cannot_hold_the_server() {
        let tty = fs::OpenOptions::new()
            .write(true)
            .open("/dev/null")
            .unwrap();
        let guard = ClearGuard::spawn(tty, "x").unwrap();
        let pid = guard.child.id() as i32;
        unsafe { libc::kill(pid, libc::SIGSTOP) };
        let start = Instant::now();
        guard.disarm();
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }

    #[test]
    fn tostop_cannot_stop_a_background_server() {
        const STEP: &str = "TEST_PARLEY_TOSTOP";
        let test = |step: &str| {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "team::status::tests::tostop_cannot_stop_a_background_server",
            ])
            .env(STEP, step)
            .stdout(Stdio::null());
            cmd
        };
        match std::env::var(STEP).as_deref() {
            // The background process group of the terminal.
            Ok("write") => {
                let mut tty = open_verified_tty(Path::new("/dev/tty")).unwrap();
                assert!(without_ttou(|| send(&mut tty, "ok", &mut false, CLOSE)));
            }
            // The foreground process: a session with its own terminal.
            Ok("session") => unsafe {
                let mut attrs = std::mem::zeroed();
                assert_eq!(libc::tcgetattr(0, &mut attrs), 0);
                attrs.c_lflag |= libc::TOSTOP;
                assert_eq!(libc::tcsetattr(0, libc::TCSANOW, &attrs), 0);
                let mut child = test("write").process_group(0).spawn().unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut status = None;
                while status.is_none() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                    status = child.try_wait().unwrap();
                }
                let _ = child.kill();
                let _ = child.wait();
                // Nobody reads the terminal, and macOS drains it on exit.
                libc::tcflush(0, libc::TCOFLUSH);
                assert!(status.is_some_and(|s| s.success()));
            },
            _ => {
                let (mut master, mut slave) = (0, 0);
                let null = std::ptr::null_mut();
                let opened = unsafe {
                    libc::openpty(&mut master, &mut slave, null, null.cast(), null.cast())
                };
                assert_eq!(opened, 0);
                use std::os::fd::FromRawFd;
                let (_master, slave) =
                    unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
                let mut cmd = test("session");
                cmd.stdin(slave);
                unsafe {
                    cmd.pre_exec(|| {
                        if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                assert!(cmd.status().unwrap().success());
            }
        }
    }
}
