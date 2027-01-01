//! One helper per Rex coordinator. Its stdin closes even on MCP SIGKILL.
//! Only the helper runs rex, and only the lock holder changes the window.
mod counter;

use super::{quota, session};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn valid(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|s| {
        s.len() == 36
            && s.bytes().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
    })
}

fn target() -> Option<String> {
    let b = std::env::var("REX_BLOCK").ok()?;
    (valid(&b, "block:")
        && std::env::var_os("PARLEY_WORKER").is_none()
        && std::env::var("PARLEY_REX_TAB").as_deref() != Ok("0"))
    .then_some(b)
}

pub(super) struct Tab {
    input: Option<ChildStdin>,
    count: usize,
}

impl Tab {
    pub(super) fn start() -> Self {
        Self {
            input: Self::spawn(),
            count: 0,
        }
    }

    fn spawn() -> Option<ChildStdin> {
        target()?;
        let mut child = Command::new(super::current_exe().ok()?)
            .args(["team", "rex-tab"])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let input = child.stdin.take()?;
        std::thread::Builder::new()
            .spawn(move || child.wait())
            .ok()?;
        // Each decimal count fits in PIPE_BUF, so writes are atomic.
        if unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return None;
        }
        Some(input)
    }

    pub(super) fn set(&mut self, n: usize) {
        if n != self.count
            && let Some(input) = &mut self.input
        {
            match input.write(format!("{n}\n").as_bytes()) {
                Ok(_) => self.count = n,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => self.input = None,
            }
        }
    }
}

fn rex(args: &[&str]) -> Result<Vec<u8>> {
    let mut cmd = Command::new("rex");
    // Full IDs resolve across sessions only without a caller block scope.
    cmd.env_remove("REX_BLOCK");
    quota::read_catalog(
        cmd.args(["--autostart=false", "--timeout=750ms"])
            .args(args),
        Duration::from_secs(1),
    )
}

fn inspect(args: &[&str]) -> Result<Value> {
    Ok(serde_json::from_slice(&rex(args)?)?)
}

// The three required fields also recover 2.7.0 prefixes.
#[derive(Serialize, Deserialize)]
struct Change {
    original: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    automatic_title: Option<String>,
    // Both sides of an interrupted rename must be recoverable.
    previous: String,
    next: String,
}

impl Change {
    fn matches(&self, label: &str) -> bool {
        if label == self.next || label == self.previous {
            return true;
        }
        // Rex can submit the unchanged title with an earlier count. Its
        // digit width may also have changed how much of the name fit.
        let Some((base, count)) = counter::parse(label) else {
            return false;
        };
        let source = self.automatic_title.as_deref().unwrap_or(&self.original);
        counter::strip(&self.next) == Some(base)
            || counter::strip(&self.previous) == Some(base)
            || display(count, source).as_deref() == Some(label.trim_end())
    }
}

struct Window {
    block: String,
    id: String,
    path: PathBuf,
    _lock: File,
    last: usize,
}

impl Window {
    fn locate(block: &str) -> Result<Option<String>> {
        let query = serde_json::json!({"kinds":["block"],"queries":[block]}).to_string();
        let data = inspect(&["api", "call", "target.resolve", &query])?;
        let result = &data["results"][0];
        if result["status"] == "not_found" {
            return Ok(None);
        }
        let target = &result["target"];
        ensure!(target["block_id"] == block);
        if target["window_id"].is_null() {
            return Ok(None);
        }
        let id = target["window_id"].as_str().context("window")?;
        ensure!(valid(id, "window:"));
        Ok(Some(id.to_owned()))
    }

    fn open(block: &str, id: String, path: PathBuf) -> Result<Self> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .write(true)
            .open(path.with_extension("lock"))?;
        check_file(&lock)?;
        lock.try_lock()?;
        Ok(Self {
            block: block.to_owned(),
            id,
            path,
            _lock: lock,
            last: 0,
        })
    }

    fn label(&self, assigning: bool) -> Result<String> {
        let data = inspect(&["window", "inspect", &self.id, "--json"])?;
        ensure!(
            data["window_id"] == self.id
                && (!assigning
                    || data["layers"]
                        .as_array()
                        .context("layers")?
                        .iter()
                        .filter_map(|l| l["blocks"].as_array())
                        .flatten()
                        .any(|b| b["block_id"] == self.block))
        );
        Ok(data["label"].as_str().context("label")?.to_owned())
    }

    fn save(&self, change: &Change) -> Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        serde_json::to_writer(&mut tmp, change)?;
        tmp.persist(&self.path)?;
        Ok(())
    }

    fn update(&self, count: usize) -> Result<()> {
        let saved: Option<Change> = match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
        {
            Ok(file) => {
                check_file(&file)?;
                let mut bytes = Vec::new();
                file.take(8192).read_to_end(&mut bytes)?;
                let saved = serde_json::from_slice(&bytes).ok();
                if saved.is_none() {
                    fs::remove_file(&self.path)?;
                }
                saved
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let current = self.label(count != 0)?;
        let original = match &saved {
            Some(c) if c.matches(&current) => c.original.clone(),
            // A late edit can outlive our recovery record.
            _ => counter::strip(&current).unwrap_or(&current).to_owned(),
        };
        let automatic =
            original.is_empty() || original == format!("Window {}", &self.id[self.id.len() - 8..]);
        let automatic_title = if automatic && count != 0 {
            let v = inspect(&["block", "call", "-b", &self.block, "title"])?;
            let title = v["title"].as_str().unwrap_or_default();
            Some(clean_title(title, 128))
        } else {
            None
        };
        let decorated = if count == 0 {
            None
        } else {
            display(count, automatic_title.as_deref().unwrap_or(&original))
        };
        let restoring = decorated.is_none();
        let next = decorated.unwrap_or_else(|| original.clone());
        let cleanup = restoring && (saved.is_some() || current != next);
        if current == next && !restoring {
            // The edit already includes the right count. Remember the new base.
            self.save(&Change {
                original,
                automatic_title,
                previous: current,
                next,
            })?;
        } else if current != next {
            let mut change = Change {
                original,
                automatic_title,
                previous: current.clone(),
                next: next.clone(),
            };
            self.save(&change)?;
            // Rex has no conditional rename. Keep the final check adjacent to it.
            let checked = self.label(count != 0)?;
            if checked != current {
                if counter::strip(&checked).is_some() {
                    anyhow::bail!("edited Rex label");
                }
                fs::remove_file(&self.path)?;
                return Ok(());
            }
            let label = if automatic && restoring { "" } else { &next };
            rex(&["window", "rename", "--", &self.id, label])?;
            if !restoring {
                // A later manual return to an earlier label is also a user edit.
                change.previous = next;
                self.save(&change)?;
            }
        }
        if cleanup {
            fs::remove_file(&self.path)?;
        }
        Ok(())
    }
}

fn check_file(file: &File) -> Result<()> {
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.nlink() == 1
            && m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o077 == 0
    );
    Ok(())
}

fn clean_title(base: &str, limit: usize) -> String {
    base.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

fn display(count: usize, base: &str) -> Option<String> {
    // Rex allows 128 characters, including the separator and the icon.
    let counter = counter::text(count);
    let title = clean_title(base, 128 - 1 - counter.chars().count());
    let title = title.trim();
    // The 2.7.0 prefix is independent of the current icon.
    if title.starts_with("⟳ ") || counter::strip(title).is_some() {
        return None;
    }
    Some(if title.is_empty() {
        counter
    } else {
        format!("{title} {counter}")
    })
}

fn direct(test: bool) -> bool {
    let env = |k| std::env::var(k).unwrap_or_default().to_ascii_lowercase();
    if !matches!(env("TERM_PROGRAM").as_str(), "" | "rex")
        || env("TERM").starts_with("screen")
        || env("TERM").starts_with("tmux")
        || ["STY", "ZELLIJ", "TMUX"].iter().any(|k| !env(k).is_empty())
    {
        return false;
    }
    if test {
        return env("TERM_PROGRAM") == "rex";
    }
    for (_, name) in super::status::lineage() {
        match name.to_ascii_lowercase().as_str() {
            "rex" | "rex server" => return true,
            "tmux"
            | "tmux: server"
            | "screen"
            | "zellij"
            | "zellij-server"
            | "ghostty"
            | "itermserver"
            | "iterm2"
            | "terminal"
            | "wezterm-gui"
            | "wezterm-mux-ser"
            | "herdr"
            | "code helper"
            | "code helper (plugin)" => return false,
            _ => {}
        }
    }
    env("TERM_PROGRAM") == "rex"
}

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn restore(window: &Window) -> Result<()> {
    for delay in [100, 350] {
        if window.update(0).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(delay));
    }
    window.update(0)
}

// Never hold a lock while idle. At a steady positive count only check
// whether the block has moved. A busy peer will release its lock on idle.
fn sync(
    block: &str,
    owner: &mut Option<Window>,
    waiting: &mut Option<(String, Instant)>,
    n: usize,
    interval: i32,
) -> Result<()> {
    if n == 0
        && let Some(old) = owner.take()
    {
        return restore(&old);
    }
    // While another panel owns the label, probe the file lock locally.
    // Revalidate the block after acquisition before using the cached window.
    let acquired = if n > 0
        && let Some((id, until)) = waiting
        && Instant::now() < *until
    {
        let path = session::private_dir("rex-tabs")?.join(&id[7..]);
        Some(Window::open(block, id.clone(), path)?)
    } else {
        None
    };
    *waiting = None;
    let Some(id) = Window::locate(block)? else {
        if let Some(old) = owner.take() {
            restore(&old)?;
        }
        return Ok(());
    };
    if owner.as_ref().is_some_and(|old| old.id != id)
        && let Some(old) = owner.take()
    {
        let _ = restore(&old);
    }
    if owner.is_none() {
        let path = session::private_dir("rex-tabs")?.join(&id[7..]);
        // Check once even at idle startup for edits submitted after cleanup.
        let window = match acquired {
            Some(w) if w.id == id => w,
            _ => {
                if n > 0 {
                    *waiting = Some((
                        id.clone(),
                        Instant::now() + Duration::from_millis(interval as u64),
                    ));
                }
                let window = Window::open(block, id, path)?;
                *waiting = None;
                window
            }
        };
        if n == 0 {
            return window.update(0);
        }
        *owner = Some(window);
    }
    let window = owner.as_mut().unwrap();
    if n != window.last {
        window.update(n)?;
        window.last = n;
    }
    Ok(())
}

pub(super) fn run() -> Result<()> {
    let block = target().context("block")?;
    let test = std::env::var("PARLEY_TEST_REX_TAB").as_deref() == Ok("1");
    let interval = if test { 1200 } else { 30_000 };
    if !direct(test) {
        return Ok(());
    }
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = stop as *const () as usize;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(sig, &action, std::ptr::null_mut());
        }
    }
    let mut owner = None;
    let mut waiting = None;
    let (mut n, mut failures) = (0, 0);
    let mut delay = 0;
    let mut input = String::new();
    let mut pipe = File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let mut fd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    while !STOP.load(Ordering::Relaxed) {
        match unsafe { libc::poll(&mut fd, 1, delay) } {
            -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {
                continue;
            }
            -1 => break,
            0 => {
                delay = match sync(&block, &mut owner, &mut waiting, n, interval) {
                    Ok(()) => {
                        failures = 0;
                        if owner.is_some() { interval } else { -1 }
                    }
                    Err(e)
                        if matches!(
                            e.downcast_ref::<fs::TryLockError>(),
                            Some(fs::TryLockError::WouldBlock)
                        ) =>
                    {
                        if n == 0 {
                            -1
                        } else if test {
                            100
                        } else {
                            1000
                        }
                    }
                    Err(_) if !super::config::installed("rex", &Default::default()) => -1,
                    Err(_) => {
                        failures += 1;
                        match failures {
                            1 => 500,
                            2 => 1200,
                            _ if n == 0 => -1,
                            3 => 3000.min(interval),
                            4 => 10_000.min(interval),
                            _ => interval,
                        }
                    }
                };
            }
            _ => {
                let mut buf = [0u8; 4096];
                let len = match pipe.read(&mut buf) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Ok(0) | Err(_) => break,
                    Ok(len) => len,
                };
                input.push_str(&String::from_utf8_lossy(&buf[..len]));
                if let Some(i) = input.rfind('\n') {
                    let Some(count) = input[..i].lines().last().and_then(|v| v.parse().ok()) else {
                        break;
                    };
                    n = count;
                    input.drain(..=i);
                    failures = 0;
                    delay = 250;
                }
                if input.len() > 20 {
                    break;
                }
            }
        }
    }
    sync(&block, &mut owner, &mut waiting, 0, interval)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sanitized_title() {
        let s = display(12, &format!("ż\r\n{}", "😸".repeat(150))).unwrap();
        assert_eq!(s.chars().count(), 128);
        assert!(s.starts_with("ż😸"));
        assert!(s.ends_with(&format!(" {}", counter::text(12))));
        assert_eq!(display(3, "").unwrap(), counter::text(3));
        assert_eq!(display(1, "⟳ 1 project"), None);
        assert_eq!(display(3, "\u{1b}⟳ 2 project"), None);
        assert_eq!(display(1, &counter::text(3)), None);
    }
    #[test]
    fn counter_is_reserved_even_after_whitespace() {
        assert_eq!(counter::text(3), "(⅄ 3)");
        assert_eq!(counter::strip("projekt (2)"), None);
        assert_eq!(counter::strip("nowa (⅄ 3) \t"), Some("nowa"));
    }
    #[test]
    fn filtering_cannot_expose_another_counter() {
        assert_eq!(display(3, "project (⅄\r 2)"), None);
    }
    #[test]
    fn truncation_cannot_expose_another_counter() {
        let title = format!("{} (⅄ 2) rest", "x".repeat(116));
        assert_eq!(display(3, &title), None);
    }
    #[test]
    fn only_a_complete_counter_matches() {
        let icon = counter::icon().map_or(String::new(), |i| format!("{i} "));
        let label = format!("project (2) ({icon}12)");
        assert_eq!(counter::strip(&label), Some("project (2)"));
        assert_eq!(counter::text(12), format!("({icon}12)"));
        for invalid in ["", "0", "03", "+3", "-3", " 3", "3 ", "three"] {
            assert_eq!(counter::strip(&format!("name ({icon}{invalid})")), None);
        }
        assert_eq!(counter::strip(&format!("{label} rest")), None);
        assert_eq!(counter::strip(&format!("name({icon}3)")), None);
    }
    #[test]
    fn only_full_ids() {
        assert!(valid(
            "block:11111111-2222-3333-4444-555555555555",
            "block:"
        ));
        for bad in [
            "",
            "active",
            "block:123",
            "block:11111111-2222-3333-4444-55555555555/",
            "window:11111111-2222-3333-4444-555555555555",
        ] {
            assert!(!valid(bad, "block:"));
        }
    }
}
