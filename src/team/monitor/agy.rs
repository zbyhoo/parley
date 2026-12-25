//! Older Parley servers can omit the selected AGY model. Match the launch
//! diagnostic by both time and PID, never by the last-used conversation.
use super::Snapshot;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[derive(Default)]
pub(super) struct Models {
    cache: HashMap<(u64, u64), Option<String>>,
}

impl Models {
    pub fn fill(&mut self, boards: &mut [Snapshot]) {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let dir = Path::new(&home).join(".gemini/antigravity-cli/log");
        for j in boards.iter_mut().flat_map(|b| &mut b.agents) {
            if j.info["backend"] != "agy"
                || j.activity.model.is_some()
                || j.info["model"].is_string()
            {
                continue;
            }
            let Some(pid) = j.info["pid"]
                .as_u64()
                .or_else(|| j.info["last_pid"].as_u64())
            else {
                continue;
            };
            let start = j.activity.start;
            // A running process may not have flushed its selection yet.
            if j.running() && super::now().saturating_sub(start) < 3 {
                continue;
            }
            let model = self.cache.entry((start, pid)).or_insert_with(|| {
                (0..=2).find_map(|delta| diagnostic(&dir, start.checked_add(delta)?, pid))
            });
            j.activity.model.clone_from(model);
        }
    }
}

fn diagnostic(dir: &Path, time: u64, pid: u64) -> Option<String> {
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&(time as libc::time_t), &mut t) }.is_null() {
        return None;
    }
    let file = format!(
        "cli-{:04}{:02}{:02}_{:02}{:02}{:02}.log",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    );
    let log = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(file))
        .ok()?;
    if !log.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = vec![];
    log.take(65536).read_to_end(&mut bytes).ok()?;
    selected(&String::from_utf8_lossy(&bytes), pid)
}

fn selected(log: &str, pid: u64) -> Option<String> {
    let marker = format!("] Starting language server process with pid {pid}");
    if !log
        .lines()
        .any(|line| line.contains(" server.go:") && line.ends_with(&marker))
    {
        return None;
    }
    let mut candidates = log
        .lines()
        .filter(|s| s.contains(" model_resolver.go:"))
        .filter_map(|s| s.split_once("] Resolving model ").map(|(_, m)| m));
    let name = candidates.next()?;
    (!name.is_empty()
        && name.len() <= 200
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-:".contains(&b))
        && candidates.all(|m| m == name))
    .then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_unique_model_for_the_exact_process() {
        let log = "I1225 11:51:30.00 52 server.go:4119] Starting language server process with pid 123\nI1225 11:51:30.96 1 model_resolver.go:107] Resolving model gemini-4-neon-high\n";
        assert_eq!(selected(log, 123).as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(selected(log, 12), None);
        assert_eq!(
            selected(
                &format!("{log}I1225 1 model_resolver.go:107] Resolving model something-else"),
                123
            ),
            None
        );
    }
}
