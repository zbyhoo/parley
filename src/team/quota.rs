//! Shared provider limits. Readers never start CLI processes.
use super::{Team, config, events::Events, journal, project::now, session};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

mod grok;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Stale,
    Unknown,
    Local,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Window {
    pub scope: String,
    pub label: String,
    pub remaining_percent: Option<f64>,
    pub resets_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Reading {
    pub(super) remaining_percent: f64,
    pub(super) at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) resets_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShortState {
    Ok,
    Unknown,
    Tight,
    Low,
    Exhausted,
}

impl ShortState {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Unknown => "unknown",
            Self::Tight => "tight",
            Self::Low => "low",
            Self::Exhausted => "exhausted",
        }
    }

    fn severity(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Unknown => 1,
            Self::Tight => 2,
            Self::Low => 3,
            Self::Exhausted => 4,
        }
    }

    fn order_tier(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Unknown => 1,
            Self::Tight => 2,
            Self::Low | Self::Exhausted => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BehindState {
    pub(super) at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) resets_at_ms: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Provider {
    pub backend: String,
    pub status: Status,
    pub windows: Vec<Window>,
    pub read_at_ms: Option<u64>,
    pub source: String,
    #[serde(skip)]
    pub(super) observed: BTreeMap<String, u64>,
    #[serde(skip)]
    pub(super) history: BTreeMap<String, Vec<Reading>>,
    #[serde(skip)]
    pub(super) expired_short: BTreeSet<String>,
    #[serde(skip)]
    pub(super) behind_latch: BTreeMap<String, BehindState>,
}

const INTERVAL_MS: u64 = 5 * 60 * 1000;
const FAST_INTERVAL_MS: u64 = 60 * 1000;
const SHORT_WINDOW_MAX_MS: u64 = 24 * 3_600_000;
const BEHIND_ENTER: i64 = -5;
const BEHIND_EXIT: i64 = 0;
pub(super) const MAX_QUOTA_REASON_CHARS: usize = 200;
const MIN_PREV_GAP_MS: u64 = 45_000;
const SUSTAINED_MIN_GAP_MS: u64 = 5 * 60_000;
const SUSTAINED_MIN_DROP_BP: i64 = 500;
const HISTORY_MAX_AGE_MS: u64 = 10 * 60_000;
const HISTORY_STEP_MS: u64 = 15_000;
const MAX_HISTORY: usize = 48;
const MAX_HISTORY_TOTAL: usize = 512;
const RESET_JITTER_MS: u64 = 60_000;
const TIGHT_RESET_MIN_MS: u64 = 15 * 60_000;
const TIGHT_FORECAST_MAX_MIN: f64 = 60.0;
const FAST_REFRESH_MAX_PERCENT: f64 = 60.0;
const TIMEOUT: Duration = Duration::from_secs(3);
const GROK_TIMEOUT: Duration = Duration::from_secs(12);
const GROK_VERSION_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BYTES: usize = 256 * 1024;
const DIAGNOSTIC_BYTES: usize = 8 * 1024;
const MAX_WINDOWS: usize = 256;
const BACKOFF_MS: u64 = 6 * INTERVAL_MS;
// Direct readings of Claude limits. Events have their own claude.json.
const USAGE: &str = "claude-usage";
const FAST_MODELS: [&str; 3] = ["agy", "codex", USAGE];
const ACTIVE: [&str; 4] = ["agy", "codex", super::grok::BACKEND, USAGE];
pub(super) const ACTION: &str = "Keep active turns running. Route new work to another suitable installed CLI, largest headroom first. Spawn if needed. Ask first if user choices, privacy or cost conflict. Otherwise act now and report afterward.";
const TIGHT_ACTION: &str = "Keep active turns running. Route queued and new work to another suitable provider, largest headroom first. Do not start new large tasks here.";
const BEHIND_ACTION: &str = "Prefer a higher-headroom alternative; use this provider only with quota_reason if its model is clearly better, user-named, or finishing work.";

fn same_reset(a: Option<u64>, b: Option<u64>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.abs_diff(b) <= RESET_JITTER_MS)
}

fn percent_bp(pct: f64) -> i64 {
    (pct * 100.0).round() as i64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    NotInstalled,
    NoCurl,
    InvalidFormat,
    Failed,
    Timeout,
    NoEvent,
    NoLogin,
    Consent,
    Expired,
    RateLimited,
    Rejected,
    GrokNoLogin,
    GrokNoUsage,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for Reason {}

impl Reason {
    fn classify(error: &anyhow::Error) -> Self {
        if let Some(&reason) = error.downcast_ref::<Self>() {
            return reason;
        }
        if let Some(kind) = error.downcast_ref::<io::Error>().map(io::Error::kind) {
            return match kind {
                io::ErrorKind::NotFound => Self::NotInstalled,
                io::ErrorKind::TimedOut => Self::Timeout,
                io::ErrorKind::InvalidData => Self::InvalidFormat,
                _ => Self::Failed,
            };
        }
        if error.is::<serde_json::Error>() {
            return Self::InvalidFormat;
        }
        for cause in error.chain() {
            if let Some(&reason) = cause.downcast_ref::<Self>() {
                return reason;
            }
            if let Some(io_err) = cause.downcast_ref::<io::Error>() {
                return match io_err.kind() {
                    io::ErrorKind::NotFound => Self::NotInstalled,
                    io::ErrorKind::TimedOut => Self::Timeout,
                    io::ErrorKind::InvalidData => Self::InvalidFormat,
                    _ => Self::Failed,
                };
            }
            if cause.is::<serde_json::Error>() {
                return Self::InvalidFormat;
            }
        }
        Self::Failed
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::NotInstalled => "brak programu w PATH",
            Self::NoCurl => "brak /usr/bin/curl potrzebnego do odczytu limitu",
            Self::InvalidFormat => "nieznany format odpowiedzi",
            Self::Failed => "błąd odczytu",
            Self::Timeout => "przekroczono czas odczytu",
            Self::NoEvent => "brak zdarzenia z danymi o limicie",
            Self::NoLogin => "brak danych logowania Claude Code",
            Self::Consent => "uruchom raz `parley quota` w swoim terminalu",
            Self::Expired => "logowanie Claude Code wygasło, uruchom Claude Code",
            Self::RateLimited => "serwer ogranicza zapytania, następna próba po 30 min",
            Self::Rejected => "serwer odrzucił zapytanie",
            Self::GrokNoLogin => "brak logowania Groka, uruchom grok",
            Self::GrokNoUsage => "konto Groka nie udostępnia pomiaru limitu planu",
        }
    }
}

impl Provider {
    // An older Claude or Grok reading also explains why it was not refreshed.
    pub(super) fn unknown_reason(&self) -> Option<Reason> {
        let stale_claude = self.backend == "claude" && self.status == Status::Stale;
        let stale_grok = self.backend == super::grok::BACKEND && self.status == Status::Stale;
        if self.status != Status::Unknown && !stale_claude && !stale_grok {
            return None;
        }
        match self.backend.as_str() {
            "claude" => cache_dir()
                .and_then(|dir| Record::load(&dir, USAGE)?.failure)
                .or((!stale_claude).then_some(Reason::NoEvent)),
            "agy" | "codex" | "grok" => Record::load(&cache_dir()?, &self.backend)?.failure,
            _ => None,
        }
    }
}

// Persist measurements, sanitized labels, timestamps, failure codes and an
// opaque, cycle-specific key for Grok. No raw account identifiers.
// Attempts (including failed reads) are throttled independently of successes.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Record {
    attempted_at_ms: u64,
    read_at_ms: Option<u64>,
    windows: Vec<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<Reason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grok_cycle: Option<grok::Cycle>,
    // Claude may update a single window without refreshing its siblings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    observed: BTreeMap<String, u64>,
    // Short bounded reading history per window (~10 min), for burst forecasts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    history: BTreeMap<String, Vec<Reading>>,
    // Active behind-pace hysteresis latches per pool ("" for single-pool, scope for AGY).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    behind: BTreeMap<String, BehindState>,
}

fn recent(ts: u64, at: u64) -> bool {
    at.checked_sub(ts).is_some_and(|age| age < INTERVAL_MS)
}

impl Record {
    fn load(dir: &Path, backend: &str) -> Option<Self> {
        let file = journal::open(&dir.join(format!("{backend}.json")), false).ok()?;
        if file.metadata().ok()?.len() > MAX_BYTES as u64 {
            return None;
        }
        let mut record: Self = serde_json::from_reader(file.take(MAX_BYTES as u64)).ok()?;
        if record.read_at_ms.is_none() != record.windows.is_empty()
            || record.windows.len() > MAX_WINDOWS
            || record.windows.iter().any(|w| {
                w.remaining_percent
                    .is_some_and(|n| !(0.0..=100.0).contains(&n))
                    || [&w.scope, &w.label]
                        .iter()
                        .any(|s| s.len() > 80 || s.chars().any(char::is_control))
            })
        {
            return None;
        }
        record.trim_history();
        record
            .behind
            .retain(|k, _| k.len() <= 80 && !k.chars().any(char::is_control));
        if record.behind.len() > MAX_WINDOWS {
            record.behind.clear();
        }
        Some(record)
    }

    fn trim_history(&mut self) {
        let short_keys: BTreeSet<String> = self
            .windows
            .iter()
            .filter(|w| w.is_short())
            .map(Window::key)
            .collect();
        self.history.retain(|k, list| {
            if !short_keys.contains(k) {
                return false;
            }
            list.retain(|r| (0.0..=100.0).contains(&r.remaining_percent));
            if list.len() > MAX_HISTORY {
                let drop = list.len() - MAX_HISTORY;
                list.drain(..drop);
            }
            !list.is_empty()
        });
        let mut total: usize = self.history.values().map(Vec::len).sum();
        while total > MAX_HISTORY_TOTAL {
            let Some(key) = self
                .history
                .iter()
                .max_by_key(|(_, list)| list.len())
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(list) = self.history.get_mut(&key) {
                if !list.is_empty() {
                    list.remove(0);
                    total -= 1;
                }
                if list.is_empty() {
                    self.history.remove(&key);
                }
            }
        }
    }

    fn save(&self, dir: &Path, backend: &str) -> Result<()> {
        let mut bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_BYTES && !self.history.is_empty() {
            let mut trimmed = self.clone();
            trimmed.trim_history();
            bytes = serde_json::to_vec(&trimmed)?;
            while bytes.len() > MAX_BYTES && !trimmed.history.is_empty() {
                let Some(key) = trimmed
                    .history
                    .iter()
                    .max_by_key(|(_, list)| list.len())
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                if let Some(list) = trimmed.history.get_mut(&key) {
                    let drop = (list.len() / 2).max(1);
                    list.drain(..drop);
                    if list.is_empty() {
                        trimmed.history.remove(&key);
                    }
                }
                bytes = serde_json::to_vec(&trimmed)?;
            }
        }
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        std::io::Write::write_all(&mut file, &bytes)?;
        file.persist(dir.join(format!("{backend}.json")))?;
        Ok(())
    }

    fn waiting(&self, at: u64) -> bool {
        self.waiting_with(at, INTERVAL_MS)
    }

    fn waiting_with(&self, at: u64, interval_ms: u64) -> bool {
        let pause = if self.failure == Some(Reason::RateLimited) {
            BACKOFF_MS
        } else if self.failure.is_some() {
            INTERVAL_MS
        } else {
            interval_ms
        };
        at.checked_sub(self.attempted_at_ms)
            .is_some_and(|age| age < pause)
    }

    fn merge_history(
        candidates: impl IntoIterator<Item = Reading>,
        reset: Option<u64>,
        new_at: u64,
    ) -> Vec<Reading> {
        let mut items: Vec<Reading> = candidates
            .into_iter()
            .filter(|r| {
                same_reset(r.resets_at_ms, reset)
                    && r.at_ms < new_at
                    && new_at - r.at_ms <= HISTORY_MAX_AGE_MS
            })
            .collect();
        items.sort_by_key(|r| r.at_ms);
        let mut kept: Vec<Reading> = Vec::new();
        for r in items {
            if kept
                .last()
                .is_none_or(|last| r.at_ms.saturating_sub(last.at_ms) >= HISTORY_STEP_MS)
            {
                kept.push(r);
            }
        }
        if kept.len() > MAX_HISTORY {
            let drop = kept.len() - MAX_HISTORY;
            kept.drain(..drop);
        }
        kept
    }

    fn record_history(&mut self, old: &Window, old_at: Option<u64>, new: &Window, new_at: u64) {
        let key = new.key();
        if !new.is_short() || !same_reset(old.resets_at_ms, new.resets_at_ms) {
            self.history.remove(&key);
            return;
        }
        let existing = self.history.remove(&key).unwrap_or_default();
        let added = old.remaining_percent.zip(old_at).map(|(pct, ts)| Reading {
            remaining_percent: pct,
            at_ms: ts,
            resets_at_ms: old.resets_at_ms,
        });
        let kept = Self::merge_history(existing.into_iter().chain(added), new.resets_at_ms, new_at);
        if !kept.is_empty() {
            self.history.insert(key, kept);
        }
    }

    fn update_behind(&mut self, backend: &str, at: u64) {
        let is_agy = backend == "agy";
        let is_grok = backend == super::grok::BACKEND;
        if is_grok && self.failure.is_some() {
            return;
        }
        let mut pools: BTreeSet<String> = BTreeSet::new();
        for w in &self.windows {
            pools.insert(if is_agy {
                w.scope.clone()
            } else {
                String::new()
            });
        }
        let observed = &self.observed;
        let read_at = self.read_at_ms;
        for pool_key in pools {
            let Some((w, h, seen)) = longest_window_in(
                &self.windows,
                |win| {
                    (!is_agy || win.scope == pool_key) && (!is_grok || win.time_left(at).is_some())
                },
                |win| observed.get(&win.scope).copied().or(read_at),
                at,
            ) else {
                if is_grok {
                    self.behind.remove(&pool_key);
                } else if let Some(prev) = self.behind.get(&pool_key)
                    && prev.resets_at_ms.is_some_and(|end| end <= at)
                {
                    self.behind.remove(&pool_key);
                }
                continue;
            };
            let reset = w.resets_at_ms;
            let seen = seen.unwrap_or(at);
            let rounded = h.round() as i64;
            let prev = self.behind.get(&pool_key).copied();
            if rounded <= BEHIND_ENTER {
                self.behind.insert(
                    pool_key,
                    BehindState {
                        at_ms: seen,
                        resets_at_ms: reset,
                    },
                );
            } else if rounded >= BEHIND_EXIT {
                self.behind.remove(&pool_key);
            } else if let Some(prev) = prev.filter(|p| same_reset(p.resets_at_ms, reset)) {
                self.behind.insert(
                    pool_key,
                    BehindState {
                        at_ms: seen.max(prev.at_ms),
                        resets_at_ms: reset.or(prev.resets_at_ms),
                    },
                );
            } else {
                self.behind.remove(&pool_key);
            }
        }
        self.behind
            .retain(|_, b| b.resets_at_ms.is_none_or(|end| end > at));
    }

    // Events and direct readings keep separate files, so a slow request never
    // makes a worker drop an event. Newer percentages win window by window.
    fn combine(&mut self, probe: Self) -> bool {
        let Some(latest) = probe.read_at_ms else {
            return false;
        };
        let probe_behind = probe.behind.get("").copied();
        let mut used = false;
        for mut new in probe.windows {
            let at = probe.observed.get(&new.scope).copied().unwrap_or(latest);
            let key = new.key();
            if let Some(i) = self.windows.iter().position(|w| w.scope == new.scope) {
                let old = self.windows[i].clone();
                let seen = self.observed.get(&old.scope).copied().or(self.read_at_ms);
                if old.remaining_percent.is_some() && seen >= Some(at) {
                    if !old.is_short() {
                        self.history.remove(&key);
                    } else if let Some(seen_at) = seen {
                        let kept = Self::merge_history(
                            self.history
                                .remove(&key)
                                .into_iter()
                                .flatten()
                                .chain(probe.history.get(&key).into_iter().flatten().copied())
                                .chain(new.remaining_percent.map(|pct| Reading {
                                    remaining_percent: pct,
                                    at_ms: at,
                                    resets_at_ms: new.resets_at_ms,
                                })),
                            old.resets_at_ms,
                            seen_at,
                        );
                        if !kept.is_empty() {
                            self.history.insert(key, kept);
                        }
                    }
                    continue;
                }
                new.resets_at_ms = new.resets_at_ms.or(old.resets_at_ms.filter(|&t| t > at));
                if !new.is_short() {
                    self.history.remove(&key);
                } else {
                    let kept = Self::merge_history(
                        self.history
                            .remove(&key)
                            .into_iter()
                            .flatten()
                            .chain(probe.history.get(&key).into_iter().flatten().copied())
                            .chain(old.remaining_percent.zip(seen).map(|(pct, t)| Reading {
                                remaining_percent: pct,
                                at_ms: t,
                                resets_at_ms: old.resets_at_ms,
                            })),
                        new.resets_at_ms,
                        at,
                    );
                    if !kept.is_empty() {
                        self.history.insert(key, kept);
                    }
                }
                self.windows.remove(i);
            } else if new.is_short()
                && let Some(list) = probe.history.get(&key)
            {
                let kept = Self::merge_history(list.iter().copied(), new.resets_at_ms, at);
                if !kept.is_empty() {
                    self.history.insert(key, kept);
                }
            }
            self.observed.insert(new.scope.clone(), at);
            self.windows.push(new);
            used = true;
        }
        self.read_at_ms = self.read_at_ms.or(Some(latest));
        if let Some(pb) = probe_behind {
            self.behind
                .entry(String::new())
                .and_modify(|cur| {
                    if same_reset(cur.resets_at_ms, pb.resets_at_ms) {
                        cur.at_ms = cur.at_ms.max(pb.at_ms);
                        cur.resets_at_ms = cur.resets_at_ms.or(pb.resets_at_ms);
                    } else if pb.at_ms > cur.at_ms {
                        *cur = pb;
                    }
                })
                .or_insert(pb);
        }
        let observed = &self.observed;
        let read_at = self.read_at_ms;
        if let Some(t) = self
            .windows
            .iter()
            .filter(|w| w.is_long())
            .filter_map(|w| observed.get(&w.scope).copied().or(read_at))
            .max()
        {
            self.update_behind("claude", t);
        }
        used
    }

    fn provider(mut self, backend: &str, source: &str, at: u64) -> Provider {
        let claude = backend == "claude";
        let read = self.read_at_ms;
        let observed = &self.observed;
        let seen = |w: &Window| observed.get(&w.scope).copied().or(read);
        // An unnamed limit may never be reported again. Do not let it
        // mark the regular windows as stale forever.
        if claude && self.windows.iter().any(|w| w.duration_ms().is_some()) {
            self.windows.retain(|w| {
                w.duration_ms().is_some()
                    || (!w.renewed(seen(w), at)
                        && seen(w).is_some_and(|t| {
                            recent(t, at) || (w.resets_at_ms.is_some() && w.is_low(t))
                        }))
            });
        }
        // Usage since a reset was never measured, so that window is unknown,
        // neither low nor full. Its siblings remain valid. AGY pools are
        // independent, so only a window of the same pool is a sibling.
        let pool = |w: &Window| (backend == "agy").then(|| w.scope.clone());
        let current: BTreeSet<_> = self
            .windows
            .iter()
            .filter(|w| w.remaining_percent.is_some() && !w.renewed(seen(w), at))
            .map(pool)
            .collect();
        let mut partial = false;
        let mut expired_short = BTreeSet::new();
        self.windows.retain_mut(|w| {
            if !w.renewed(seen(w), at) {
                return true;
            }
            let drop_sibling = current.contains(&pool(w));
            if drop_sibling && w.is_short() {
                expired_short.insert(pool(w).unwrap_or_default());
            }
            // Preserve the stale status of a previously measured provider
            // when all readings expired, without advertising old amounts.
            w.remaining_percent = None;
            w.resets_at_ms = None;
            w.label = w.period().to_owned(); // Without the old balance.
            partial |= current.is_empty();
            !drop_sibling
        });
        if claude {
            // Freshness belongs to the provider in the public API, so date
            // a mixed result by its oldest retained measurement.
            let known = || {
                self.windows
                    .iter()
                    .filter(|w| w.remaining_percent.is_some())
            };
            partial |= known().next().is_some() && known().count() < self.windows.len();
            let oldest = known().filter_map(seen).min();
            self.read_at_ms = oldest.or(read);
        }
        let failed_grok = backend == super::grok::BACKEND && self.failure.is_some();
        let status = match self.read_at_ms {
            _ if backend == "pi" => Status::Local,
            None => Status::Unknown,
            _ if self.windows.is_empty() => Status::Unknown,
            Some(ts) if partial || failed_grok || !recent(ts, at) => Status::Stale,
            _ => Status::Ok,
        };
        let keys: BTreeSet<_> = self.windows.iter().map(Window::key).collect();
        self.history.retain(|k, _| keys.contains(k));
        self.behind
            .retain(|_, b| b.resets_at_ms.is_none_or(|end| end > at));
        Provider {
            backend: backend.into(),
            status,
            windows: self.windows,
            read_at_ms: self.read_at_ms,
            source: source.into(),
            observed: self.observed,
            history: self.history,
            expired_short,
            behind_latch: self.behind,
        }
    }
}

// The monitor can start before the first measurement. Do not create state
// directories or acquire locks on the read path.
fn existing_dir(home: &Path) -> Option<PathBuf> {
    if !home.is_absolute() {
        return None;
    }
    let dir = home.join(".local/state/parley/quota");
    let meta = dir.symlink_metadata().ok()?;
    (meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0)
        .then_some(dir)
}

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .as_deref()
        .and_then(|home| existing_dir(Path::new(home)))
}

pub fn cached() -> Vec<Provider> {
    let dir = cache_dir();
    [
        ("agy", "agy usage --json"),
        ("codex", "account/rateLimits/read"),
        ("claude", "rate_limit_event"),
        (super::grok::BACKEND, "grok usage --json"),
        ("pi", "local"),
    ]
    .into_iter()
    .map(|(backend, mut source)| {
        let dir = dir.as_ref().filter(|_| backend != "pi");
        let mut record = dir
            .and_then(|d| Record::load(d, backend))
            .unwrap_or_default();
        if backend == "claude"
            && let Some(probe) = dir.and_then(|d| Record::load(d, USAGE))
            && record.combine(probe)
        {
            source = "api/oauth/usage";
        }
        record.provider(backend, source, now())
    })
    .collect()
}

#[test]
fn time_left_needs_a_known_length_and_a_coming_reset() {
    const AT: u64 = 1_800_000_000_000;
    const H: u64 = 3_600_000;
    let time_left = |label: &str, reset: Option<u64>| {
        let w = Window {
            scope: String::new(),
            label: label.into(),
            remaining_percent: None,
            resets_at_ms: reset,
        };
        w.time_left(AT)
    };
    assert_eq!(time_left("5 h", Some(AT + 5 * H)), Some(1.0));
    assert_eq!(time_left("5 h · 20 jedn.", Some(AT + 5 * H / 2)), Some(0.5));
    assert_eq!(time_left("5 h", Some(AT + 264 * H / 60)), Some(0.88));
    assert_eq!(time_left("7 dni", Some(AT + 42 * H)), Some(0.25));
    assert!(time_left("5 h", Some(AT + 1)).is_some_and(|n| n > 0.0 && n < 0.001));
    // Clocks may differ a little.
    assert_eq!(time_left("5 h", Some(AT + 5 * H + 30_000)), Some(1.0));
    // The longest window that fits in milliseconds.
    let huge = time_left("307445734561825 min", Some(AT + H));
    assert!(huge.is_some_and(|n| (0.0..=1.0).contains(&n)), "{huge:?}");
    for (label, reset) in [
        ("5 h", None),
        ("5 h", Some(AT)),
        ("5 h", Some(AT - H)),
        ("5 h", Some(AT + 6 * H)),
        ("główny", Some(AT + H)),
        ("limit 1.1", Some(AT + H)),
        ("bieżący limit", Some(AT + H)),
    ] {
        assert_eq!(time_left(label, reset), None, "{label} {reset:?}");
    }
}

#[test]
fn read_path_never_creates_a_directory_or_follows_a_link() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    assert!(existing_dir(root).is_none());
    assert!(!root.join(".local").exists());
    let state = root.join(".local/state/parley");
    std::fs::create_dir_all(&state).unwrap();
    std::os::unix::fs::symlink(root, state.join("quota")).unwrap();
    assert!(existing_dir(root).is_none());
}

impl Window {
    // All three readers store the period in this normalized cache format.
    // AGY may append a changing balance, which is not part of the window ID.
    pub(super) fn period(&self) -> &str {
        self.label.split(" · ").next().unwrap()
    }

    fn key(&self) -> String {
        format!("{}:{}", self.scope, self.period())
    }

    fn duration_ms(&self) -> Option<u64> {
        let (count, unit) = self.period().split_once(' ')?;
        let minutes = match unit {
            "min" => 1,
            "h" => 60,
            "dni" => 1440,
            _ => return None,
        };
        let n = count.parse::<u64>().ok()?;
        n.checked_mul(minutes * 60_000).filter(|&ms| ms > 0)
    }

    fn is_short(&self) -> bool {
        self.duration_ms()
            .is_some_and(|ms| ms <= SHORT_WINDOW_MAX_MS)
    }

    pub(super) fn is_long(&self) -> bool {
        self.duration_ms()
            .is_some_and(|ms| ms > SHORT_WINDOW_MAX_MS)
    }

    /// The part of the window left until the reset, 0 to 1. None when its length or
    /// reset time is unknown, already over, or does not fit the length.
    pub(super) fn time_left(&self, at: u64) -> Option<f64> {
        let length = self.duration_ms()?;
        let time = self.resets_at_ms?.checked_sub(at).filter(|&t| t > 0)?;
        (time <= length.saturating_add(RESET_JITTER_MS))
            .then(|| time.min(length) as f64 / length as f64)
    }

    // Without a known deadline a window still ends after its full length.
    fn renewed(&self, read: Option<u64>, at: u64) -> bool {
        match (self.resets_at_ms, read, self.duration_ms()) {
            (Some(end), ..) => end <= at,
            (None, Some(t), Some(length)) => at.saturating_sub(t) >= length,
            _ => false,
        }
    }

    /// Remaining quota minus the remaining time of the window, both in percent.
    /// Above zero the quota outlasts the window at an even pace. An unused long
    /// window (100% with no reset time) has headroom 0.
    fn headroom(&self, at: u64) -> Option<f64> {
        let left = self.remaining_percent?;
        let length = self.duration_ms()?;
        if self.is_long() && left == 100.0 && self.resets_at_ms.is_none() {
            return Some(0.0);
        }
        let time = self.resets_at_ms.filter(|&end| end > at)? - at;
        Some(left - time.min(length) as f64 * 100. / length as f64)
    }

    pub fn is_low(&self, at: u64) -> bool {
        let fraction = match (self.resets_at_ms, self.duration_ms()) {
            (Some(end), Some(length)) => end.saturating_sub(at).min(length) as f64 / length as f64,
            _ => 0.0,
        };
        self.remaining_percent
            .is_some_and(|n| (0.0..=10_f64.max(25.0 * fraction)).contains(&n))
    }
}

impl Provider {
    fn is_grok(&self) -> bool {
        self.backend == super::grok::BACKEND
    }

    fn grok_window_eligible(&self, w: &Window, at: u64) -> bool {
        self.status == Status::Ok
            && self
                .window_read_at(w)
                .is_some_and(|t| t <= at && recent(t, at))
            && w.remaining_percent
                .is_some_and(|n| n.is_finite() && (0.0..=100.0).contains(&n))
            && w.resets_at_ms.is_some_and(|end| end > at)
    }

    pub(crate) fn grok_eligible(&self, at: u64) -> bool {
        !self.is_grok()
            || (!self.windows.is_empty()
                && self
                    .windows
                    .iter()
                    .all(|w| self.grok_window_eligible(w, at)))
    }

    fn window_read_at(&self, w: &Window) -> Option<u64> {
        self.observed.get(&w.scope).copied().or(self.read_at_ms)
    }

    // A measured shortage remains relevant until a new reading or a reset.
    // For Grok, only a fresh eligible measurement may report low or exhausted.
    pub fn low_window(&self, w: &Window, at: u64) -> bool {
        if self.is_grok() {
            return self.grok_window_eligible(w, at)
                && self.window_read_at(w).is_some_and(|t| w.is_low(t));
        }
        let read = self.window_read_at(w);
        match w.resets_at_ms {
            Some(end) => end > at && read.is_some_and(|t| t <= at && w.is_low(t)),
            // A Claude window of known length is cleared once it must have ended.
            None => {
                (self.status == Status::Ok || (self.estimated(at) && w.duration_ms().is_some()))
                    && w.is_low(at)
            }
        }
    }

    fn has_known_long(&self, at: u64) -> bool {
        self.windows.iter().any(|w| {
            w.is_long() && w.remaining_percent.is_some() && !w.renewed(self.window_read_at(w), at)
        })
    }

    fn short_state_of(&self, w: &Window, at: u64) -> ShortState {
        if self.low_window(w, at) {
            return if w.remaining_percent == Some(0.0) {
                ShortState::Exhausted
            } else {
                ShortState::Low
            };
        }
        let Some(r) = w.remaining_percent else {
            return ShortState::Unknown;
        };
        let read = self.window_read_at(w);
        if w.renewed(read, at) {
            return if self.has_known_long(at) {
                ShortState::Ok
            } else {
                ShortState::Unknown
            };
        }
        let Some(length) = w.duration_ms() else {
            return ShortState::Unknown;
        };
        let Some(end) = w.resets_at_ms else {
            return if r < 100.0 {
                ShortState::Unknown
            } else {
                ShortState::Ok
            };
        };
        let Some(t) = read.filter(|&t| t <= at) else {
            return ShortState::Unknown;
        };
        if end <= t {
            return ShortState::Unknown;
        }
        let rem_ms = end.saturating_sub(t).min(length);
        let rem_min = rem_ms as f64 / 60_000.0;
        let t_pct = rem_ms as f64 * 100.0 / length as f64;
        let h = r - t_pct;
        if r <= 50.0 && h < 0.0 {
            return ShortState::Tight;
        }
        if r <= 20.0 && rem_ms >= TIGHT_RESET_MIN_MS {
            return ShortState::Tight;
        }
        let elapsed_ms = length.saturating_sub(rem_ms);
        let avg_rate = if 100.0 - r >= 10.0 && elapsed_ms > 0 {
            (100.0 - r) / (elapsed_ms as f64 / 60_000.0)
        } else {
            0.0
        };
        let r_bp = percent_bp(r);
        let burst_rate = self
            .history
            .get(&w.key())
            .and_then(|list| {
                let rate_from = |prev: &Reading| -> Option<f64> {
                    let dt_ms = t.checked_sub(prev.at_ms).filter(|&dt| dt > 0)?;
                    let drop_bp = percent_bp(prev.remaining_percent) - r_bp;
                    (drop_bp > 0).then_some((drop_bp as f64 / 100.0) / (dt_ms as f64 / 60_000.0))
                };
                // Above 50% remaining (and whenever h >= 0; r <= 50% with h < 0 already returned
                // Tight above), short dips must not trigger tight. Require sustained consumption
                // (>= 5 min, >= 5 pts) still confirmed by the newest reading in [45 s, 5 min).
                let sustained = list
                    .iter()
                    .filter(|prev| {
                        same_reset(prev.resets_at_ms, w.resets_at_ms)
                            && t.checked_sub(prev.at_ms)
                                .is_some_and(|dt| dt >= SUSTAINED_MIN_GAP_MS)
                    })
                    .max_by_key(|prev| prev.at_ms)?;
                if percent_bp(sustained.remaining_percent) - r_bp < SUSTAINED_MIN_DROP_BP {
                    return None;
                }
                let rate = rate_from(sustained)?;
                // If a newer reading exists between 45 s and 5 min ago, require it to still
                // confirm the burn so a flat/recovering reading clears tight immediately.
                if let Some(recent_prev) = list
                    .iter()
                    .filter(|prev| {
                        same_reset(prev.resets_at_ms, w.resets_at_ms)
                            && t.checked_sub(prev.at_ms).is_some_and(|dt| {
                                (MIN_PREV_GAP_MS..SUSTAINED_MIN_GAP_MS).contains(&dt)
                            })
                    })
                    .max_by_key(|prev| prev.at_ms)
                {
                    let recent_rate = rate_from(recent_prev).unwrap_or(0.0);
                    if recent_rate <= 0.0 || r / recent_rate > TIGHT_FORECAST_MAX_MIN {
                        return None;
                    }
                }
                Some(rate)
            })
            .unwrap_or(0.0);
        let rate = avg_rate.max(burst_rate);
        if rate > 0.0 {
            let mins_to_empty = r / rate;
            if mins_to_empty < rem_min && mins_to_empty <= TIGHT_FORECAST_MAX_MIN {
                return ShortState::Tight;
            }
        }
        ShortState::Ok
    }

    pub(super) fn short_window_state(&self, at: u64) -> Option<ShortState> {
        if !self.grok_eligible(at) {
            return None;
        }
        let state = self
            .windows
            .iter()
            .filter(|w| w.is_short())
            .map(|w| self.short_state_of(w, at))
            .max_by_key(|s| s.severity());
        let expired = self.scope().map_or(!self.expired_short.is_empty(), |s| {
            self.expired_short.contains(s)
        });
        if expired {
            let expired_state = if self.has_known_long(at) {
                ShortState::Ok
            } else {
                ShortState::Unknown
            };
            Some(match state {
                Some(s) if s.severity() > expired_state.severity() => s,
                _ => expired_state,
            })
        } else {
            state
        }
    }

    /// Named AGY pools outside Gemini are used only on explicit user request.
    pub(super) fn on_request(&self) -> bool {
        let Some(scope) = self.scope() else {
            return false;
        };
        if unnamed(scope) || !scope.chars().any(char::is_alphabetic) {
            return false;
        }
        !scope
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.eq_ignore_ascii_case("gemini"))
    }

    // Without a usable login nothing refreshes Claude between its turns.
    // Ignoring an older reading would keep work away from it, and the reading
    // would never be renewed.
    // For other providers a stale reading means that a refresh has failed.
    fn estimated(&self, at: u64) -> bool {
        self.backend == "claude"
            && self.status == Status::Stale
            && self.read_at_ms.is_some_and(|t| t <= at)
    }

    /// The smallest measured remainder, if this provider can take new work.
    /// It says nothing about the order of providers, see `alternatives`.
    fn spare(&self, at: u64) -> Option<f64> {
        if !self.grok_eligible(at) {
            return None;
        }
        let estimate = self.estimated(at);
        if self.status != Status::Ok && !estimate {
            return None;
        }
        let was_low = |w: &Window| estimate && self.window_read_at(w).is_some_and(|t| w.is_low(t));
        if self
            .windows
            .iter()
            .any(|w| was_low(w) || self.low_window(w, at))
        {
            return None;
        }
        self.windows
            .iter()
            .filter_map(|w| w.remaining_percent)
            .min_by(f64::total_cmp)
    }

    fn mention(&self, at: u64) -> String {
        let mut text = self.label();
        if let Some(t) = self.read_at_ms.filter(|_| self.estimated(at)) {
            text.push_str(&format!(" (szacunek sprzed {})", reset_in(at - t)));
        }
        if self.is_behind(at) {
            text.push_str(" (zużywany za szybko)");
        }
        if self.short_window_state(at) == Some(ShortState::Tight) {
            text.push_str(" (krótkie okno napięte)");
        }
        if self.headroom(at).is_none() {
            text.push_str(" (zapas nieznany)");
        }
        text
    }

    /// The scope of an AGY pool. Other providers have one shared limit.
    pub(super) fn scope(&self) -> Option<&str> {
        let window = self.windows.first().filter(|_| self.backend == "agy")?;
        Some(&window.scope)
    }

    /// The backend ID, for AGY with the name of the pool.
    pub(super) fn label(&self) -> String {
        match self.scope() {
            Some(scope) => format!("{} ({scope})", self.backend),
            None => self.backend.clone(),
        }
    }

    /// Whether an agent of this backend draws on this pool. A pool is named
    /// after model families and a model ID starts with its family. When the
    /// family has no pool in the reading, its quota is unknown and the other
    /// pools do not concern it. Any pool may be the right one only without
    /// a known family, or when the reading does not name the pools.
    pub(super) fn serves(&self, model: Option<&str>, pools: &[Self]) -> bool {
        let words = |text: &str| -> Vec<String> {
            text.split(|c: char| !c.is_alphanumeric())
                .map(str::to_lowercase)
                .collect()
        };
        let family = model
            .and_then(|m| words(m).into_iter().next())
            .filter(|word| word.contains(char::is_alphabetic));
        let (Some(scope), Some(family)) = (self.scope(), family) else {
            return true;
        };
        let named = |scope: &str| words(scope).contains(&family);
        named(scope) || (unnamed(scope) && !pools.iter().filter_map(Self::scope).any(named))
    }

    pub(super) fn pools(self) -> Vec<Self> {
        if self.scope().is_none() {
            return vec![self];
        }
        let mut pools = BTreeMap::new();
        for w in self.windows {
            pools
                .entry(w.scope.clone())
                .or_insert_with(Vec::new)
                .push(w);
        }
        pools
            .into_values()
            .map(|windows| {
                let keys: BTreeSet<_> = windows.iter().map(Window::key).collect();
                let history = self
                    .history
                    .iter()
                    .filter(|(k, _)| keys.contains(*k))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let scope = windows.first().map(|w| w.scope.as_str()).unwrap_or("");
                let expired_short = self
                    .expired_short
                    .contains(scope)
                    .then(|| scope.to_owned())
                    .into_iter()
                    .collect();
                let behind_latch = self
                    .behind_latch
                    .get(scope)
                    .copied()
                    .map(|b| (scope.to_owned(), b))
                    .into_iter()
                    .collect();
                Self {
                    backend: self.backend.clone(),
                    windows,
                    status: self.status,
                    read_at_ms: self.read_at_ms,
                    source: self.source.clone(),
                    observed: self.observed.clone(),
                    history,
                    expired_short,
                    behind_latch,
                }
            })
            .collect()
    }

    pub fn tightest(&self, at: u64) -> Option<&Window> {
        if !self.grok_eligible(at) {
            return None;
        }
        self.windows.iter().min_by_key(|w| {
            let percent = w.remaining_percent.unwrap_or(f64::INFINITY);
            let low = self.low_window(w, at);
            (!low, (percent * 100.).round() as u16)
        })
    }
}

/// Longest window (> 24 h) matching `include`, its headroom at `at`, and its observation time.
fn longest_window_in(
    windows: &[Window],
    include: impl Fn(&Window) -> bool,
    seen: impl Fn(&Window) -> Option<u64>,
    at: u64,
) -> Option<(&Window, f64, Option<u64>)> {
    let longest = windows
        .iter()
        .filter(|w| include(w) && w.is_long())
        .filter_map(Window::duration_ms)
        .max()?;
    let mut worst: Option<(&Window, f64, Option<u64>)> = None;
    for w in windows
        .iter()
        .filter(|w| include(w) && w.duration_ms() == Some(longest))
    {
        let obs = seen(w);
        if w.renewed(obs, at) {
            return None;
        }
        let n = w.headroom(at)?;
        if worst.is_none_or(|(_, m, _)| n < m) {
            worst = Some((w, n, obs));
        }
    }
    worst
}

impl Provider {
    fn exhausted_window(&self, at: u64) -> Option<&Window> {
        let w = self.tightest(at)?;
        (self.low_window(w, at) && w.remaining_percent == Some(0.0)).then_some(w)
    }

    /// Longest window (> 24 h) and its headroom at `at`, if valid and not renewed.
    fn longest_window(&self, at: u64) -> Option<(&Window, f64)> {
        if !self.grok_eligible(at) {
            return None;
        }
        let is_grok = self.is_grok();
        longest_window_in(
            &self.windows,
            |w| !is_grok || w.time_left(at).is_some(),
            |w| self.window_read_at(w),
            at,
        )
        .map(|(w, h, _)| (w, h))
    }

    /// Headroom of the longest window (> 24 h), null when missing or unknown.
    /// Short windows never change it. Split AGY into pools first.
    /// Rounded to whole percentage points.
    pub(super) fn headroom(&self, at: u64) -> Option<i64> {
        self.longest_window(at).map(|(_, n)| n.round() as i64)
    }

    /// Whether this provider (or single AGY pool) is behind pace:
    /// enters at headroom <= -5 on a reliable (Ok) reading and exits at >= 0
    /// or after the longest window resets. Decided strictly from shared quota state.
    pub fn is_behind(&self, at: u64) -> bool {
        if self.status != Status::Ok || !self.grok_eligible(at) {
            return false;
        }
        let Some((w, h_raw)) = self.longest_window(at) else {
            return false;
        };
        let h = h_raw.round() as i64;
        if h <= BEHIND_ENTER {
            return true;
        }
        if h >= BEHIND_EXIT {
            return false;
        }
        let reset = w.resets_at_ms;
        let pool_key = self.scope().unwrap_or("");
        let latched = self
            .behind_latch
            .get(pool_key)
            .is_some_and(|b| same_reset(b.resets_at_ms, reset));
        let at_read = self
            .window_read_at(w)
            .filter(|&t| t <= at)
            .and_then(|t| w.headroom(t))
            .is_some_and(|rh| (rh.round() as i64) <= BEHIND_ENTER);
        latched || at_read
    }

    /// For an unsplit provider (e.g. AGY in CLI/monitor), check whether the pool
    /// owning `scope` is behind pace and return its headroom.
    pub fn pool_behind(&self, scope: &str, at: u64) -> Option<i64> {
        if self.scope().is_none() {
            return self.is_behind(at).then(|| self.headroom(at)).flatten();
        }
        self.clone()
            .pools()
            .into_iter()
            .find(|p| p.scope() == Some(scope))
            .filter(|p| p.is_behind(at))
            .and_then(|p| p.headroom(at))
    }

    /// Every window with its own headroom, for the manager.
    pub(super) fn pace(&self, at: u64) -> Vec<Value> {
        if !self.grok_eligible(at) {
            return Vec::new();
        }
        let is_grok = self.is_grok();
        self.windows
            .iter()
            .map(|w| {
                let reset = w.resets_at_ms.and_then(|t| t.checked_sub(at));
                let headroom = if is_grok && w.time_left(at).is_none() {
                    None
                } else {
                    w.headroom(at).map(|n| n.round() as i64)
                };
                json!({"window":w.duration_ms().map(|_| w.period()),
                    "remaining_percent":w.remaining_percent,
                    "reset_in_s":reset.map(|ms| ms.div_ceil(1000)),
                    "headroom":headroom})
            })
            .collect()
    }

    pub(super) fn summary(&self, at: u64) -> Value {
        if self.is_grok() && !self.grok_eligible(at) {
            let status = match self.status {
                Status::Unknown => "unknown",
                _ if self.windows.iter().all(|w| w.remaining_percent.is_none()) => "unknown",
                _ => "stale",
            };
            return json!({"status": status});
        }
        let Some(w) = self.tightest(at) else {
            return json!({"status":self.status});
        };
        let status = match self.status {
            _ if self.low_window(w, at) && w.remaining_percent == Some(0.) => "exhausted",
            _ if self.low_window(w, at) => "low",
            Status::Ok if self.is_behind(at) => "behind",
            Status::Ok if self.windows.iter().all(|v| v.remaining_percent.is_some()) => "ok",
            Status::Stale if w.remaining_percent.is_some() => "stale",
            _ => "unknown",
        };
        let age = self.read_at_ms.and_then(|t| at.checked_sub(t));
        let reset = w.resets_at_ms.and_then(|t| t.checked_sub(at));
        let mut row = json!({"status":status,"window":w.duration_ms().map(|_| w.period()),"remaining_percent":w.remaining_percent,
               "reset_in_s":reset.map(|ms| ms.div_ceil(1000)),"age_s":age.map(|ms| ms/1000),
               "headroom":self.headroom(at)});
        if let Some(short) = self.short_window_state(at) {
            row["short_window"] = json!(short.as_str());
        }
        if self.on_request() {
            row["on_request"] = json!(true);
        }
        if self.windows.len() > 1 {
            row["pace"] = json!(self.pace(at));
        }
        if let Some(scope) = self.scope() {
            row["scope"] = json!(scope);
        }
        row
    }
}

pub(super) fn normalize_reason(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let mut out = String::new();
    let mut space = false;
    for ch in raw.chars() {
        if matches!(
            ch,
            '\u{61c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        ) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() {
                space = true;
            }
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
    }
    if out.is_empty() {
        return None;
    }
    if out.chars().count() > MAX_QUOTA_REASON_CHARS {
        let mut clipped: String = out.chars().take(MAX_QUOTA_REASON_CHARS - 1).collect();
        clipped.push('…');
        return Some(clipped);
    }
    Some(out)
}

pub(super) fn parse_reason(raw: Option<&Value>) -> Result<Option<String>> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(normalize_reason(Some(s))),
        Some(_) => anyhow::bail!("quota_reason must be text"),
    }
}

pub(super) fn behind_alert_key(p: &Provider) -> String {
    format!("{}:{}", p.backend, p.scope().unwrap_or(""))
}

/// Eligible alternatives when a target pool is behind pace: installed,
/// non-on_request, spare (reliable/estimated Claude and not low/exhausted),
/// weekly headroom >= 0, and short_window ok or absent. Ordered largest headroom first.
fn behind_alternatives<'a>(
    pools: &'a [Provider],
    target: &Provider,
    at: u64,
    installed: impl Fn(&str) -> bool,
) -> Vec<(&'a Provider, i64)> {
    let mut found: Vec<_> = pools
        .iter()
        .filter(|q| {
            q.label() != target.label()
                && installed(&q.backend)
                && !q.on_request()
                && q.spare(at).is_some()
                && matches!(q.short_window_state(at), None | Some(ShortState::Ok))
        })
        .filter_map(|q| {
            let h = q.headroom(at).filter(|&h| h >= 0)?;
            Some((q, h))
        })
        .collect();
    found.sort_by(|(a, ha), (b, hb)| {
        let partial = |p: &Provider| p.windows.iter().any(|w| w.remaining_percent.is_none());
        hb.cmp(ha)
            .then_with(|| partial(a).cmp(&partial(b)))
            .then_with(|| a.estimated(at).cmp(&b.estimated(at)))
            .then_with(|| a.label().cmp(&b.label()))
    });
    found
}

pub(super) struct ChoiceTarget<'a> {
    pub agent: &'a str,
    pub backend: &'a str,
    pub model: Option<&'a str>,
    pub reason: Option<&'a str>,
}

pub(super) enum ChoiceOutcome {
    Proceed { notes: Vec<(String, String)> },
    Choice(Value),
}

/// Single shared check for exhausted and behind-pace assignments across spawn,
/// set_team, update (model/backend change), send, round and templates.
/// Parley never judges a non-empty quota_reason and never counts exceptions.
pub(super) fn evaluate_choices(
    targets: &[ChoiceTarget<'_>],
    providers: &[Provider],
    registry: &config::Registry,
    at: u64,
) -> ChoiceOutcome {
    let pools = split(providers);
    let mut need_choice = Vec::new();
    let mut notes = Vec::new();
    for target in targets {
        if let Some((pool, ex_w)) = pools
            .iter()
            .filter(|p| p.backend == target.backend && p.serves(target.model, &pools))
            .find_map(|p| Some((p, p.exhausted_window(at)?)))
        {
            if normalize_reason(target.reason).is_some() {
                continue;
            }
            let alts: Vec<_> = alternatives(&pools, at, |b| config::installed(b, registry))
                .into_iter()
                .filter(|(q, _)| q.label() != pool.label())
                .collect();
            let reset = ex_w.resets_at_ms.and_then(|t| t.checked_sub(at));
            let mut entry = json!({
                "agent": target.agent,
                "backend": target.backend,
                "model": target.model,
                "pool": pool.label(),
                "status": "exhausted",
                "window": ex_w.duration_ms().map(|_| ex_w.period()),
                "remaining_percent": ex_w.remaining_percent,
                "reset_in_s": reset.map(|ms| ms.div_ceil(1000)),
                "headroom": pool.headroom(at),
            });
            if let Some(scope) = pool.scope() {
                entry["scope"] = json!(scope);
            }
            if let Some(short) = pool.short_window_state(at) {
                entry["short_window"] = json!(short.as_str());
            }
            let alt_rows: Vec<Value> = alts
                .iter()
                .map(|(q, _)| {
                    let qw = q
                        .longest_window(at)
                        .map(|(w, _)| w)
                        .or_else(|| q.tightest(at));
                    let mut row = json!({
                        "provider": q.label(),
                        "backend": q.backend,
                        "headroom": q.headroom(at),
                        "remaining_percent": qw.and_then(|w| w.remaining_percent),
                        "window": qw.and_then(|w| w.duration_ms().map(|_| w.period())),
                    });
                    if let Some(scope) = q.scope() {
                        row["scope"] = json!(scope);
                    }
                    if let Some(short) = q.short_window_state(at) {
                        row["short_window"] = json!(short.as_str());
                    }
                    if q.estimated(at) {
                        row["age_s"] = json!(q.read_at_ms.map(|t| at.saturating_sub(t) / 1000));
                    }
                    row
                })
                .collect();
            entry["alternatives"] = json!(alt_rows);
            need_choice.push(entry);
            continue;
        }
        let Some(pool) = pools
            .iter()
            .filter(|p| p.backend == target.backend && p.serves(target.model, &pools))
            .filter(|p| p.is_behind(at))
            .min_by_key(|p| p.headroom(at).unwrap_or(i64::MAX))
        else {
            continue;
        };
        let alts = behind_alternatives(&pools, pool, at, |b| config::installed(b, registry));
        let (long_w, h_raw) = pool.longest_window(at).unwrap();
        let h = h_raw.round() as i64;
        if alts.is_empty() {
            let pct = long_w
                .remaining_percent
                .map(|n| format!("{n}%"))
                .unwrap_or_else(|| "?".into());
            let note = format!(
                "{} is behind pace ({pct} left in {}, headroom {h}); no installed alternative with headroom >= 0 and ok short_window is available, proceeding normally.",
                pool.label(),
                long_w.period()
            );
            notes.push((target.agent.to_owned(), note));
            continue;
        }
        if normalize_reason(target.reason).is_some() {
            continue;
        }
        let reset = long_w.resets_at_ms.and_then(|t| t.checked_sub(at));
        let mut entry = json!({
            "agent": target.agent,
            "backend": target.backend,
            "model": target.model,
            "pool": pool.label(),
            "status": "behind",
            "window": long_w.period(),
            "remaining_percent": long_w.remaining_percent,
            "reset_in_s": reset.map(|ms| ms.div_ceil(1000)),
            "headroom": h,
        });
        if let Some(scope) = pool.scope() {
            entry["scope"] = json!(scope);
        }
        if let Some(short) = pool.short_window_state(at) {
            entry["short_window"] = json!(short.as_str());
        }
        let alt_rows: Vec<Value> = alts
            .iter()
            .map(|(q, qh)| {
                let qw = q.longest_window(at).map(|(w, _)| w);
                let mut row = json!({
                    "provider": q.label(),
                    "backend": q.backend,
                    "headroom": qh,
                    "remaining_percent": qw.and_then(|w| w.remaining_percent),
                    "window": qw.map(Window::period),
                });
                if let Some(scope) = q.scope() {
                    row["scope"] = json!(scope);
                }
                if let Some(short) = q.short_window_state(at) {
                    row["short_window"] = json!(short.as_str());
                }
                if q.estimated(at) {
                    row["age_s"] = json!(q.read_at_ms.map(|t| at.saturating_sub(t) / 1000));
                }
                row
            })
            .collect();
        entry["alternatives"] = json!(alt_rows);
        need_choice.push(entry);
    }
    if need_choice.is_empty() {
        return ChoiceOutcome::Proceed { notes };
    }
    ChoiceOutcome::Choice(json!({
        "code": "quota_choice",
        "action_taken": false,
        "entries": need_choice,
        "message": "Nothing started or changed. See entries for quota numbers and alternatives (largest headroom first). Either assign to an alternative (create an agent with a self-contained brief), or repeat this same call with a short generic quota_reason (no private data or task contents) if this model is clearly better for the task, the user named it, or the agent is finishing its own work.",
    }))
}

pub fn low(p: &Provider, at: u64) -> Option<&Window> {
    p.tightest(at).filter(|w| p.low_window(w, at))
}

/// Every provider, with each AGY pool as a separate entry.
pub(super) fn split(providers: &[Provider]) -> Vec<Provider> {
    providers
        .iter()
        .cloned()
        .flat_map(Provider::pools)
        .collect()
}

/// The row of a provider or an AGY pool in the report of `check`.
pub(super) fn row<'a>(report: &'a Value, p: &Provider) -> &'a Value {
    let row = &report[&p.backend];
    p.scope()
        .and_then(|scope| {
            row["pools"]
                .as_array()?
                .iter()
                .find(|r| r["scope"] == scope)
        })
        .unwrap_or(row)
}

// Installed providers that can take new work. Low, exhausted and on_request
// pools are excluded. Providers with non-negative weekly headroom come first
// (complete: ok/absent, unknown, tight; then partial with known headroom >= 0),
// so a behind provider never precedes a provider with known headroom >= 0.
// Negative/unknown headroom follows, with partial readings without headroom >= 0
// last. Within each group, larger headroom comes first.
fn alternatives(
    pools: &[Provider],
    at: u64,
    installed: impl Fn(&str) -> bool,
) -> Vec<(&Provider, f64)> {
    let mut found: Vec<_> = pools
        .iter()
        .filter(|q| installed(&q.backend) && !q.on_request())
        .filter_map(|q| Some((q, q.spare(at)?)))
        .collect();
    found.sort_by_key(|(q, _)| {
        let tier = q.short_window_state(at).map_or(0, ShortState::order_tier);
        let partial = q.windows.iter().any(|w| w.remaining_percent.is_none());
        let headroom = q.headroom(at);
        let group = if !q.is_behind(at) && headroom.is_some_and(|h| h >= 0) {
            if partial { 3 } else { tier } // 0: ok/absent, 1: unknown, 2: tight, 3: partial
        } else if partial {
            5
        } else {
            4
        };
        (group, tier, std::cmp::Reverse(headroom))
    });
    found
}

fn mention_alternatives(others: &[(&Provider, f64)], at: u64) -> Vec<String> {
    let has_non_behind = others.iter().any(|(q, _)| !q.is_behind(at));
    others
        .iter()
        .filter(|(q, _)| !has_non_behind || !q.is_behind(at))
        .map(|(q, _)| q.mention(at))
        .collect()
}

pub(super) fn check(team: &mut Team, providers: &[Provider], at: u64) -> Value {
    let pools = split(providers);
    let mut report = json!({});
    for j in &team.jobs {
        report[&j.profile.backend] = json!({"status":"unknown"});
    }
    let mut changed = false;
    let before_behind = team.events.quota_behind_alerts.len();
    team.events
        .quota_behind_alerts
        .retain(|_, end| end.is_none_or(|t| t > at));
    if team.events.quota_behind_alerts.len() != before_behind {
        changed = true;
    }
    for p in &pools {
        if report.get(&p.backend).is_none() && !config::installed(&p.backend, &team.registry) {
            continue;
        }
        let bkey = behind_alert_key(p);
        if p.status == Status::Ok
            && let Some((lw, h_raw)) = p.longest_window(at)
        {
            let h = h_raw.round() as i64;
            if h >= BEHIND_EXIT {
                changed |= team.events.quota_behind_alerts.remove(&bkey).is_some();
            } else if let Some(&prev_reset) = team.events.quota_behind_alerts.get(&bkey)
                && !same_reset(prev_reset, lw.resets_at_ms)
            {
                team.events.quota_behind_alerts.remove(&bkey);
                changed = true;
            }
        }
        let is_low = low(p, at).is_some();
        let is_tight = !is_low && p.short_window_state(at) == Some(ShortState::Tight);
        let is_behind = p.is_behind(at);
        let mut row = p.summary(at);
        if is_low || is_tight {
            let others: Vec<_> = alternatives(&pools, at, |b| config::installed(b, &team.registry))
                .into_iter()
                .filter(|(q, _)| q.label() != p.label())
                .collect();
            if is_low
                && team
                    .jobs
                    .iter()
                    .any(|j| j.profile.backend == p.backend && p.serves(j.model(), &pools))
            {
                let names = mention_alternatives(&others, at);
                for w in p.windows.iter().filter(|w| p.low_window(w, at)) {
                    changed |= alert(&mut team.events, p, w, at, &names);
                }
            }
            if is_tight
                && team.jobs.iter().any(|j| {
                    matches!(j.info["status"].as_str(), Some("running" | "queued"))
                        && j.profile.backend == p.backend
                        && p.serves(j.model(), &pools)
                })
            {
                let names = mention_alternatives(&others, at);
                for w in p
                    .windows
                    .iter()
                    .filter(|w| w.is_short() && p.short_state_of(w, at) == ShortState::Tight)
                {
                    changed |= alert_tight(&mut team.events, p, w, at, &names);
                }
            }
            // Names carry no notes. Estimates and headroom are given beside them.
            row["alternatives"] = json!([]);
            row["alternative_headroom"] = json!({});
            for (q, n) in others {
                let name = q.label();
                row["alternative_headroom"][&name] = json!(q.headroom(at));
                if q.estimated(at) {
                    let age = q.read_at_ms.map(|t| at.saturating_sub(t) / 1000);
                    row["estimates"][&name] = json!({"remaining_percent":n,"age_s":age});
                }
                row["alternatives"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(name));
            }
        } else if is_behind {
            let others =
                behind_alternatives(&pools, p, at, |b| config::installed(b, &team.registry));
            row["alternatives"] = json!([]);
            row["alternative_headroom"] = json!({});
            for (q, qh) in &others {
                let name = q.label();
                row["alternative_headroom"][&name] = json!(qh);
                if q.estimated(at) {
                    let age = q.read_at_ms.map(|t| at.saturating_sub(t) / 1000);
                    let rem = q.spare(at);
                    row["estimates"][&name] = json!({"remaining_percent":rem,"age_s":age});
                }
                row["alternatives"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(name));
            }
        }
        if !is_low
            && is_behind
            && (!p.on_request()
                || team
                    .jobs
                    .iter()
                    .any(|j| j.profile.backend == p.backend && p.serves(j.model(), &pools)))
            && let Some((lw, h_raw)) = p.longest_window(at)
        {
            let others =
                behind_alternatives(&pools, p, at, |b| config::installed(b, &team.registry));
            let names: Vec<String> = others
                .iter()
                .map(|(q, qh)| format!("{} (+{qh})", q.label()))
                .collect();
            changed |= alert_behind(&mut team.events, p, lw, h_raw.round() as i64, &names);
        }
        let entry = &mut report[&p.backend];
        if p.scope().is_none() {
            *entry = row;
        } else if let Some(rows) = entry["pools"].as_array_mut() {
            rows.push(row);
        } else {
            *entry = json!({"pools":[row]});
        }
    }
    if changed {
        team.checkpoint();
    }
    report
}

// Keep the first known deadline even when subsequent readings fluctuate.
fn alert(events: &mut Events, p: &Provider, w: &Window, at: u64, others: &[String]) -> bool {
    let left = w.remaining_percent.unwrap();
    let empty = left == 0.0;
    let key = format!("{}:{}:{}", p.backend, w.scope, w.period());
    let alerts = &mut events.quota_alerts;
    alerts.retain(|_, (end, _)| end.is_none_or(|t| t > at));
    let old = alerts.get(&key).copied();
    let end = old.and_then(|(end, _)| end).or(w.resets_at_ms);
    if let Some((previous, exhausted)) = old
        && (exhausted || !empty)
    {
        alerts.insert(key, (end, exhausted));
        return end != previous;
    }
    let code = if empty {
        "quota_exhausted"
    } else {
        "quota_low"
    };
    let Some(event) = events.push_with_notification(None, "quota", code, false) else {
        return false;
    };
    event.backend = Some(p.backend.clone());
    event.hint = ACTION.into();
    let mut summary = p.backend.clone();
    if p.backend == "agy" {
        summary.push_str(&format!(" {}", w.scope));
    }
    summary.push_str(&format!(" ({}): zostało {left}%", w.period()));
    if let Some(ms) = w.resets_at_ms.and_then(|t| t.checked_sub(at)) {
        summary.push_str(&format!(", odnowienie za {}", reset_in(ms)));
    }
    if !others.is_empty() {
        summary.push_str(&format!(". Do wyboru: {}", others.join(", ")));
    }
    event.summary = summary;
    events.quota_alerts.insert(key, (end, empty));
    true
}

// Early warning for a tight short window while agents work or wait on the pool.
// Delivered to the manager only (notified=true prevents user notifications).
fn alert_tight(events: &mut Events, p: &Provider, w: &Window, at: u64, others: &[String]) -> bool {
    let left = w.remaining_percent.unwrap();
    let key = format!("{}:{}:{}", p.backend, w.scope, w.period());
    let alerts = &mut events.quota_tight_alerts;
    alerts.retain(|_, end| end.is_none_or(|t| t > at));
    if let Some(&previous) = alerts.get(&key) {
        match (previous, w.resets_at_ms) {
            // A reset shift beyond same_reset() jitter marks a new window.
            (Some(old), Some(new)) if !same_reset(Some(old), Some(new)) => {
                alerts.remove(&key);
            }
            _ => {
                let end = previous.or(w.resets_at_ms);
                alerts.insert(key, end);
                return end != previous;
            }
        }
    }
    let end = w.resets_at_ms;
    let Some(event) = events.push_with_notification(None, "quota", "quota_tight", true) else {
        return false;
    };
    event.backend = Some(p.backend.clone());
    event.hint = TIGHT_ACTION.into();
    let mut summary = p.backend.clone();
    if p.backend == "agy" {
        summary.push_str(&format!(" {}", w.scope));
    }
    summary.push_str(&format!(" ({}): okno napięte, zostało {left}%", w.period()));
    if let Some(ms) = w.resets_at_ms.and_then(|t| t.checked_sub(at)) {
        summary.push_str(&format!(", odnowienie za {}", reset_in(ms)));
    }
    if !others.is_empty() {
        summary.push_str(&format!(". Do wyboru: {}", others.join(", ")));
    }
    event.summary = summary;
    events.quota_tight_alerts.insert(key, end);
    true
}

// Manager-only notice emitted once per behind-pace episode (including at startup).
// Survives ack and server restart; clears when headroom recovers to >= 0 or resets.
fn alert_behind(
    events: &mut Events,
    p: &Provider,
    w: &Window,
    headroom: i64,
    others: &[String],
) -> bool {
    let key = behind_alert_key(p);
    let alerts = &mut events.quota_behind_alerts;
    if let Some(&previous) = alerts.get(&key) {
        if same_reset(previous, w.resets_at_ms) || (previous.is_none() && w.resets_at_ms.is_none())
        {
            let end = previous.or(w.resets_at_ms);
            alerts.insert(key, end);
            return end != previous;
        }
        alerts.remove(&key);
    }
    let end = w.resets_at_ms;
    let Some(event) = events.push_with_notification(None, "quota", "quota_behind", true) else {
        return false;
    };
    event.backend = Some(p.backend.clone());
    event.hint = BEHIND_ACTION.into();
    let left = w
        .remaining_percent
        .map(|n| format!("{n}%"))
        .unwrap_or_else(|| "?".into());
    let mut summary = format!(
        "{} ({}): za szybko, zapas {headroom} (zostało {left})",
        p.label(),
        w.period()
    );
    if !others.is_empty() {
        let mut suffix = String::from(". Do wyboru: ");
        for (i, item) in others.iter().enumerate() {
            let sep = if i == 0 { "" } else { ", " };
            if summary.len() + suffix.len() + sep.len() + item.len() > 220 {
                break;
            }
            suffix.push_str(sep);
            suffix.push_str(item);
        }
        if suffix.len() > ". Do wyboru: ".len() {
            summary.push_str(&suffix);
        }
    }
    event.summary = summary;
    events.quota_behind_alerts.insert(key, end);
    true
}

pub(super) fn needs_fast_refresh(p: &Provider, at: u64) -> bool {
    matches!(p.backend.as_str(), "agy" | "codex" | "grok")
        && p.windows.iter().any(|w| {
            w.is_short()
                && !w.renewed(p.window_read_at(w), at)
                && (p.short_state_of(w, at) == ShortState::Tight
                    || w.remaining_percent
                        .is_some_and(|r| r <= FAST_REFRESH_MAX_PERCENT))
        })
}

pub(super) fn fast_backends(team: &Team, providers: &[Provider], at: u64) -> Vec<String> {
    let pools = split(providers);
    let mut fast = BTreeSet::new();
    for p in &pools {
        if !matches!(p.backend.as_str(), "agy" | "codex" | "grok") {
            continue;
        }
        let running = team
            .jobs
            .iter()
            .filter(|j| {
                (j.running.is_some() || j.info["status"] == "running")
                    && j.profile.backend == p.backend
                    && p.serves(j.model(), &pools)
            })
            .count();
        if running == 0 {
            continue;
        }
        if needs_fast_refresh(p, at) || (running >= 2 && p.short_window_state(at).is_some()) {
            fast.insert(p.backend.clone());
        }
    }
    fast.into_iter().collect()
}

fn interval_for(backend: &str, fast: &[String]) -> u64 {
    if matches!(backend, "agy" | "codex" | "grok") && fast.iter().any(|b| b == backend) {
        FAST_INTERVAL_MS
    } else {
        INTERVAL_MS
    }
}

pub(super) fn reset_in(ms: u64) -> String {
    let minutes = ms.div_ceil(60_000);
    let hours = minutes / 60;
    if hours >= 24 {
        let days = hours / 24;
        let unit = if days == 1 { "dzień" } else { "dni" };
        let mut text = format!("{days} {unit}");
        if !hours.is_multiple_of(24) {
            text.push_str(&format!(" {} godz.", hours % 24));
        }
        text
    } else if hours == 0 {
        format!("{minutes} min")
    } else if minutes.is_multiple_of(60) {
        format!("{hours} godz.")
    } else {
        format!("{hours} godz. {} min", minutes % 60)
    }
}

// A short-lived quota command owns signal handling and child cleanup. Never
// change signal handlers of a running MCP server, worker or monitor.
pub fn refresh_in_background() {
    refresh_in_background_for(&[]);
}

pub(super) fn refresh_in_background_for(fast: &[String]) {
    static LAST_CHECK: AtomicU64 = AtomicU64::new(0);
    let at = now();
    let last = LAST_CHECK.load(Ordering::Relaxed);
    if at.checked_sub(last).is_some_and(|age| age < 30_000)
        || LAST_CHECK
            .compare_exchange(last, at, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    let fast: Vec<String> = fast
        .iter()
        .filter(|b| matches!(b.as_str(), "agy" | "codex" | "grok"))
        .cloned()
        .collect();
    let _ = std::thread::Builder::new().spawn(move || {
        let Ok(dir) = session::private_dir("quota") else {
            return;
        };
        if ACTIVE.iter().all(|b| {
            Record::load(&dir, b).is_some_and(|r| r.waiting_with(now(), interval_for(b, &fast)))
        }) {
            return;
        }
        run_refresh(&fast);
    });
}

fn ready(dir: &Path, backend: &str, at: u64) -> bool {
    Record::load(dir, backend).is_some_and(|r| {
        r.waiting(at) && (r.failure.is_some() || r.read_at_ms >= Some(r.attempted_at_ms))
    })
}

// A probe saves its attempt before it has a result. In that case the
// helper waits on the existing writer lock and reuses the result.
// Slow Grok reads (3–6 s) never stall `models` once faster providers are ready.
pub(super) fn refresh_for_models() -> Option<std::sync::mpsc::Receiver<()>> {
    let dir = session::private_dir("quota").ok()?;
    refresh_for_models_with(dir, now(), || run_refresh(&[]))
}

fn refresh_for_models_with(
    dir: PathBuf,
    at: u64,
    start: impl FnOnce() + Send + 'static,
) -> Option<std::sync::mpsc::Receiver<()>> {
    let fast_ready = FAST_MODELS.iter().all(|b| ready(&dir, b, at));
    let grok_ready = ready(&dir, super::grok::BACKEND, at);
    if fast_ready {
        if !grok_ready {
            let _ = std::thread::Builder::new().spawn(start);
        }
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    if grok_ready {
        std::thread::Builder::new()
            .spawn(move || {
                start();
                let _ = tx.send(());
            })
            .ok()?;
        return Some(rx);
    }
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    std::thread::Builder::new()
        .spawn(move || {
            start();
            finished.store(true, Ordering::Release);
        })
        .ok()?;
    std::thread::Builder::new()
        .spawn(move || {
            let deadline = Instant::now() + TIMEOUT;
            while Instant::now() < deadline {
                if done.load(Ordering::Acquire) || FAST_MODELS.iter().all(|b| ready(&dir, b, at)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = tx.send(());
        })
        .ok()?;
    Some(rx)
}

fn run_refresh(fast: &[String]) {
    if let Ok(exe) = super::current_exe() {
        // Pass the owner's PID before spawn. The server may already be
        // gone by the time the helper initializes its first probe.
        let mut cmd = Command::new(&exe);
        if super::grok::original(&mut cmd).is_err() {
            cmd = Command::new(&exe);
        }
        super::strip_hook_env(&mut cmd);
        let _ = cmd
            .args(["team", "refresh-quota", &std::process::id().to_string()])
            .args(fast)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

static STOP: AtomicBool = AtomicBool::new(false);
pub(super) fn interrupted() -> bool {
    STOP.load(Ordering::Relaxed)
}

extern "C" fn interrupt(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

// Only standalone CLI commands install handlers. The MCP event loop keeps
// its own handlers even when it performs a short catalog lookup.
pub(super) fn guarded<T>(read: impl FnOnce() -> Result<T>) -> Result<T> {
    STOP.store(false, Ordering::Relaxed);
    let handlers = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP].map(|sig| {
        (sig, unsafe {
            libc::signal(sig, interrupt as *const () as libc::sighandler_t)
        })
    });
    let result = read();
    for (sig, previous) in handlers {
        if previous != libc::SIG_ERR {
            unsafe {
                libc::signal(sig, previous);
            }
        }
    }
    ensure!(!interrupted(), "Przerwano działanie CLI");
    result
}

#[derive(Clone, Copy)]
struct Budget {
    deadline: Instant,
    parent: Option<libc::pid_t>,
}

impl Budget {
    fn cancelled(self) -> bool {
        interrupted() || self.parent.is_some_and(|p| unsafe { libc::getppid() } != p)
    }

    fn within(self, limit: Duration) -> Self {
        Self {
            deadline: self.deadline.min(Instant::now() + limit),
            ..self
        }
    }

    fn check(self) -> io::Result<()> {
        if self.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}

/// The explicit `parley quota` command. Only a person at a terminal may be
/// asked for access to the keychain, never an agent that runs this command.
pub fn refresh() -> Vec<Provider> {
    let manual = io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && !session::private()
        && ["PARLEY_COORDINATOR", "PARLEY_WORKER", "PARLEY_RUN"]
            .iter()
            .all(|key| std::env::var_os(key).is_none());
    refresh_all(unsafe { libc::getppid() }, manual, &[]);
    cached()
}

pub(super) fn refresh_for(parent: libc::pid_t, fast: &[String]) {
    refresh_all(parent, false, fast);
}

fn refresh_all(parent: libc::pid_t, manual: bool, fast: &[String]) {
    // This process and curl hold the token in memory, so neither may leave a
    // core dump. Only `parley quota` and `team refresh-quota` get here, and
    // both exit right after the reading.
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe {
        libc::setrlimit(libc::RLIMIT_CORE, &none);
    }
    let long = Budget {
        deadline: Instant::now() + DIALOG + TIMEOUT,
        parent: Some(parent),
    };
    let budget = long.within(TIMEOUT);
    let grok_budget = long.within(GROK_TIMEOUT);
    if budget.check().is_ok()
        && let Ok(dir) = session::private_dir("quota")
    {
        std::thread::scope(|scope| {
            for backend in ACTIVE {
                let dir = &dir;
                let interval = interval_for(backend, fast);
                scope.spawn(move || {
                    let _ = if backend == USAGE {
                        let budget = if manual { long } else { budget };
                        update(dir, backend, manual, interval, budget, |_| {
                            claude_usage(dir, &Access::current(), manual, budget)
                        })
                    } else if backend == super::grok::BACKEND {
                        update(dir, backend, manual, interval, grok_budget, |record| {
                            fetch_grok(grok_budget, record)
                        })
                    } else {
                        update(dir, backend, manual, interval, budget, |_| {
                            fetch(backend, budget)
                        })
                    };
                });
            }
        });
    }
}

fn writer_lock(dir: &Path, backend: &str, budget: Budget) -> Result<std::fs::File> {
    // Lock a separate inode: the data file is atomically replaced. Concurrent
    // sessions wait only within the same budget, then read the shared result.
    let lock = journal::open(&dir.join(format!("{backend}.lock")), true)?;
    loop {
        budget.check()?;
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.into()),
        }
    }
}

fn update(
    dir: &Path,
    backend: &str,
    manual: bool,
    interval_ms: u64,
    budget: Budget,
    read: impl FnOnce(&mut Record) -> Result<(Vec<Window>, u64)>,
) -> Result<()> {
    let _lock = writer_lock(dir, backend, budget)?;
    let mut record = Record::load(dir, backend).unwrap_or_default();
    let at = now();
    // The advice to run `parley quota` must work right after a background try.
    let consent = manual && record.failure == Some(Reason::Consent);
    if record.waiting_with(at, interval_ms) && !consent {
        return Ok(());
    }
    record.attempted_at_ms = at;
    // Keep a failed Grok measurement stale while its replacement is in flight.
    if backend != super::grok::BACKEND {
        record.failure = None;
    }
    record.save(dir, backend)?;
    record.failure = None;
    match read(&mut record) {
        Ok((windows, read_at)) if backend == USAGE => record.merge_claude(windows, read_at),
        Ok((windows, read_at)) => {
            let old_windows = std::mem::take(&mut record.windows);
            let old_at = record.read_at_ms;
            for new in &windows {
                let key = new.key();
                if let Some(old) = old_windows.iter().find(|w| w.key() == key) {
                    record.record_history(old, old_at, new, read_at);
                } else {
                    record.history.remove(&key);
                }
            }
            record.windows = windows;
            record.read_at_ms = Some(read_at);
            record.trim_history();
            record.update_behind(backend, read_at);
        }
        Err(error) => {
            let reason = Reason::classify(&error);
            if matches!(reason, Reason::GrokNoLogin | Reason::GrokNoUsage) {
                record.grok_cycle = None;
            }
            record.failure = Some(reason);
        }
    }
    record.save(dir, backend)
}

pub fn observe(backend: &str, event: &Value) {
    if backend != "claude" || event["type"] != "rate_limit_event" {
        return;
    }
    let windows = claude(&event["rate_limit_info"]);
    if windows.is_empty() {
        return;
    }
    let at = now();
    let budget = Budget {
        deadline: Instant::now() + Duration::from_millis(100),
        parent: None,
    };
    if let Ok(dir) = session::private_dir("quota")
        && let Ok(_lock) = writer_lock(&dir, backend, budget)
    {
        let mut record = Record::load(&dir, backend).unwrap_or_default();
        record.merge_claude(windows, at);
        let _ = record.save(&dir, backend);
    }
}

impl Record {
    fn merge_claude(&mut self, windows: Vec<Window>, at: u64) {
        // Old cache entries only contain the time of the whole record.
        for w in &self.windows {
            self.observed
                .entry(w.scope.clone())
                .or_insert(self.read_at_ms.unwrap_or_default());
        }
        for mut new in windows {
            if let Some(i) = self.windows.iter().position(|w| w.scope == new.scope) {
                let old = self.windows[i].clone();
                let ts = self.observed[&old.scope];
                if ts > at {
                    continue;
                }
                if old.resets_at_ms.is_none_or(|t| t > at) && (recent(ts, at) || old.is_low(ts)) {
                    // A reset-only notification is not a new percentage.
                    if new.resets_at_ms.is_some_and(|t| t <= at)
                        || (new.remaining_percent.is_none() && old.remaining_percent.is_some())
                    {
                        continue;
                    }
                    new.resets_at_ms = new.resets_at_ms.or(old.resets_at_ms);
                }
                self.record_history(&old, Some(ts), &new, at);
                self.observed.insert(new.scope.clone(), at);
                self.windows[i] = new;
            } else {
                self.observed.insert(new.scope.clone(), at);
                self.windows.push(new);
            }
            self.read_at_ms = Some(at.max(self.read_at_ms.unwrap_or_default()));
            self.attempted_at_ms = self.read_at_ms.unwrap_or_default();
        }
        self.trim_history();
        self.update_behind("claude", at);
    }
}

fn seconds(value: &Value) -> Option<u64> {
    value.as_u64()?.checked_mul(1000).filter(|&t| t > 0)
}

fn optional<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|v| !v.is_null())
}

fn claude(info: &Value) -> Vec<Window> {
    let scope = match &info["rateLimitType"] {
        Value::Null => "",
        Value::String(scope) => scope.as_str(),
        _ => return vec![],
    };
    let Some(unified) = optional(info, "unifiedWindows") else {
        return claude_window(scope, info, false).into_iter().collect();
    };
    // Never copy arbitrary keys or usageScopes from the account envelope.
    let mut windows: Vec<_> = ["five_hour", "seven_day"]
        .into_iter()
        .filter_map(|scope| claude_window(scope, &unified[scope], true))
        .collect();
    // A rejected request is authoritative for the named window only.
    // overageStatus describes a separate allowance.
    if info["status"] == "rejected"
        && let Some(rejected) = claude_window(scope, info, false)
    {
        if let Some(w) = windows.iter_mut().find(|w| w.scope == rejected.scope) {
            w.remaining_percent = Some(0.0);
            w.resets_at_ms = rejected.resets_at_ms.or(w.resets_at_ms);
        } else {
            windows.push(rejected);
        }
    }
    windows
}

fn claude_window(scope: &str, info: &Value, unified: bool) -> Option<Window> {
    let status = info["status"].as_str();
    if !matches!(status, Some("allowed" | "allowed_warning" | "rejected"))
        && !(unified && info["status"].is_null())
    {
        return None;
    }
    let (scope, label) = match scope {
        "five_hour" => ("five_hour", "5 h"),
        "seven_day" => ("seven_day", "7 dni"),
        "" => ("current", "bieżący limit"),
        // A named model pool cannot exhaust all models.
        _ => return None,
    };
    let remaining_percent = if status == Some("rejected") {
        Some(0.0)
    } else if let Some(value) = optional(info, "utilization") {
        let used = value.as_f64().filter(|&n| n >= 0.0)?;
        Some(((1.0 - used).max(0.0) * 10000.0).round() / 100.0)
    } else {
        None
    };
    let resets_at_ms = match optional(info, "resetsAt") {
        Some(v) => Some(seconds(v)?),
        None => None,
    };
    (remaining_percent.is_some() || resets_at_ms.is_some()).then(|| Window {
        scope: scope.into(),
        label: label.into(),
        remaining_percent,
        resets_at_ms,
    })
}

// Here utilization is a used percentage (0-100), unlike in rate_limit_event.
// Other keys and the limits array cover single models. They must not change
// the assessment of Claude as a whole, so they are skipped.
fn usage(data: &Value, at: u64) -> Option<Vec<Window>> {
    let mut windows = Vec::new();
    for (scope, label) in [("five_hour", "5 h"), ("seven_day", "7 dni")] {
        let Some(used) = optional(&data[scope], "utilization") else {
            continue;
        };
        let used = used.as_f64().filter(|&n| n >= 0.0)?;
        let resets_at_ms = match optional(&data[scope], "resets_at") {
            Some(v) => Some(timestamp(v.as_str()?)?),
            None => None,
        };
        if resets_at_ms.is_some_and(|end| end <= at) {
            continue;
        }
        windows.push(Window {
            scope: scope.into(),
            label: label.into(),
            remaining_percent: Some(((100.0 - used).max(0.0) * 100.0).round() / 100.0),
            resets_at_ms,
        });
    }
    (!windows.is_empty()).then_some(windows)
}

const DIALOG: Duration = Duration::from_secs(60);
const SILENT: Duration = Duration::from_millis(1500);
#[cfg(target_os = "macos")]
mod keychain;
type Lookup = Box<dyn Fn(bool, Budget) -> Result<Vec<u8>, Reason>>;
// Empty file. It only says that the keychain answers without a dialog.
const CONSENT: &str = "claude-keychain-consent";

// Where Claude Code keeps its login. Parley only reads it: it never renews,
// stores or changes the token. System tools have fixed paths, so a program
// from PATH cannot receive the token.
struct Access {
    installed: bool,
    file: Option<PathBuf>,
    lookup: Option<Lookup>,
    curl: PathBuf,
}

impl Access {
    fn current() -> Self {
        let dir = |key: &str| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        // Claude Code adds a suffix to the keychain service of a custom
        // directory. Do not guess it.
        let custom = std::env::var_os("CLAUDE_CONFIG_DIR").is_some_and(|v| !v.is_empty());
        let config = if custom {
            dir("CLAUDE_CONFIG_DIR")
        } else {
            dir("HOME").map(|home| home.join(".claude"))
        };
        #[cfg(not(target_os = "macos"))]
        let lookup = None;
        #[cfg(target_os = "macos")]
        let lookup = (!custom).then(|| {
            let account = std::env::var("USER")
                .ok()
                .filter(|name| {
                    !name.is_empty()
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
                .unwrap_or_else(|| "claude-code-user".into());
            Box::new(move |interactive, budget| keychain::read(&account, interactive, budget))
                as Lookup
        });
        Self {
            installed: config::installed("claude", &config::Registry::new()),
            file: config.map(|dir| dir.join(".credentials.json")),
            lookup,
            curl: "/usr/bin/curl".into(),
        }
    }

    fn token(&self, dir: &Path, manual: bool, budget: Budget) -> Result<String, Reason> {
        let mut missing = Reason::NoLogin;
        if let Some(bytes) = self.file.as_deref().and_then(login_file) {
            match token(&bytes, now()) {
                Ok(token) => return Ok(token),
                Err(reason) => missing = reason,
            }
        }
        let Some(find) = &self.lookup else {
            return Err(missing);
        };
        let marker = dir.join(CONSENT);
        let consent = journal::open(&marker, false).is_ok();
        if !manual && !consent {
            return Err(Reason::Consent);
        }
        if manual && !consent {
            eprintln!(
                "Parley · Jeśli macOS zapyta o dostęp do logowania Claude Code, zgoda posłuży tylko do odczytu limitu, a „Zawsze pozwalaj” włączy go także w tle."
            );
        }
        let limit = if manual { DIALOG } else { SILENT };
        let secret = match find(manual, budget.within(limit)) {
            Ok(data) => data,
            Err(reason) => {
                if consent && reason == Reason::Consent && !budget.cancelled() {
                    let _ = std::fs::remove_file(&marker);
                }
                return Err(if reason == Reason::NoLogin {
                    missing
                } else {
                    reason
                });
            }
        };
        // Save the user's choice first. It stays valid when the login expired.
        if manual {
            match find(false, budget.within(SILENT)) {
                Ok(_) => {
                    let _ = journal::open(&marker, true);
                }
                // A one-time grant is sufficient for this command only.
                Err(Reason::Consent) if consent => {
                    let _ = std::fs::remove_file(&marker);
                }
                Err(_) => {}
            }
        }
        token(&secret, now())
    }
}

fn login_file(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.len() > MAX_BYTES as u64
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

// Errors carry only a reason, never a fragment of the login.
fn token(bytes: &[u8], at: u64) -> Result<String, Reason> {
    let data: Value = serde_json::from_slice(bytes).map_err(|_| Reason::InvalidFormat)?;
    let login = &data["claudeAiOauth"];
    let token = login["accessToken"].as_str().ok_or(Reason::NoLogin)?;
    if login["expiresAt"].as_f64().is_some_and(|t| t <= at as f64) {
        return Err(Reason::Expired);
    }
    // The token is quoted in a curl config. Refuse anything that could end
    // the quotes or add another option.
    if token.is_empty()
        || token.len() > 4096
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
    {
        return Err(Reason::InvalidFormat);
    }
    Ok(token.into())
}

// A plain request for limits, without a model. The token goes to curl only
// through its standard input. Redirects stay off.
fn claude_usage(
    dir: &Path,
    access: &Access,
    manual: bool,
    budget: Budget,
) -> Result<(Vec<Window>, u64)> {
    // A login left behind by a removed Claude Code is not ours to use.
    ensure!(access.installed, Reason::NotInstalled);
    let token = access.token(dir, manual, budget)?;
    let config = format!(
        r#"url = "https://api.anthropic.com/api/oauth/usage"
proto = "=https"
silent
max-time = {}
user-agent = "parley/{}"
header = "Authorization: Bearer {token}"
header = "anthropic-beta: oauth-2025-04-20"
write-out = "\n%{{http_code}}"
"#,
        TIMEOUT.as_secs(),
        env!("CARGO_PKG_VERSION"),
    );
    let mut cmd = Command::new(&access.curl);
    // -q has to come first. It ignores the user's curl configuration.
    cmd.args(["-q", "--config", "-"]).env_clear();
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let budget = budget.within(TIMEOUT);
    let started = ChildGroup::start(cmd.stdin(Stdio::piped()), budget);
    let (mut child, mut reader) = started.map_err(|error| match Reason::classify(&error) {
        Reason::NotInstalled => anyhow::Error::from(Reason::NoCurl),
        _ => error,
    })?;
    let mut input = child.0.stdin.take().context("missing stdin")?;
    input.write_all(config.as_bytes())?;
    drop(input);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    child.finish(budget, false)?;
    let end = bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .ok_or(Reason::InvalidFormat)?;
    match &bytes[end + 1..] {
        b"200" => {}
        b"401" => return Err(Reason::Expired.into()),
        b"429" => return Err(Reason::RateLimited.into()),
        _ => return Err(Reason::Rejected.into()),
    }
    let data: Value = serde_json::from_slice(&bytes[..end]).map_err(|_| Reason::InvalidFormat)?;
    let at = now();
    Ok((usage(&data, at).ok_or(Reason::InvalidFormat)?, at))
}

// AGY serializes a timestamp as RFC 3339. Accept UTC and numeric zone
// offsets. timegm normalizes invalid dates, so check the result as well.
pub(super) fn timestamp(text: &str) -> Option<u64> {
    let (date, time) = text.split_once('T')?;
    let (clock, offset) = if let Some(clock) = time.strip_suffix('Z') {
        (clock, 0)
    } else {
        let i = time.find(['+', '-'])?;
        let (clock, zone) = time.split_at(i);
        let (hours, minutes) = zone.get(1..)?.split_once(':')?;
        let h = digits(hours, 2)?;
        let m = digits(minutes, 2)?;
        if h >= 24 || m >= 60 {
            return None;
        }
        (
            clock,
            (h * 60 + m) * if zone.starts_with('-') { -60 } else { 60 },
        )
    };
    let (clock, ms) = if let Some((clock, frac)) = clock.split_once('.') {
        if frac.len() > 9 {
            return None;
        }
        (
            clock,
            digits(frac, frac.len())? as u64 * 1_000 / 10u64.pow(frac.len() as u32),
        )
    } else {
        (clock, 0)
    };
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let (hour, rest) = clock.split_once(':')?;
    let (minute, second) = rest.split_once(':')?;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    t.tm_year = digits(year, 4)? - 1900;
    t.tm_mon = digits(month, 2)? - 1;
    t.tm_mday = digits(day, 2)?;
    t.tm_hour = digits(hour, 2)?;
    t.tm_min = digits(minute, 2)?;
    t.tm_sec = digits(second, 2)?;
    let fields = |t: &libc::tm| {
        (
            t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec,
        )
    };
    let before = fields(&t);
    let seconds = unsafe { libc::timegm(&mut t) } - offset as libc::time_t;
    (fields(&t) == before && seconds > 0).then(|| seconds as u64 * 1000 + ms)
}

fn digits(s: &str, width: usize) -> Option<i32> {
    if s.len() != width || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

// The scope of an AGY pool that the reading does not name.
const UNNAMED: &str = "grupa ";

fn unnamed(scope: &str) -> bool {
    scope
        .strip_prefix(UNNAMED)
        .is_some_and(|n| n.parse::<usize>().is_ok())
}

fn agy(data: &Value) -> Option<Vec<Window>> {
    let data = match optional(data, "command") {
        Some(cmd) if cmd["name"] == "usage" && data["status"] == "SUCCESS" => &cmd["data"],
        Some(_) => return None,
        None => data, // Older CLI versions return the usage data directly.
    };
    if !data["error"].is_null() {
        return None;
    }
    let mut windows = Vec::new();
    for (i, group) in data["groups"].as_array()?.iter().enumerate() {
        // Keep only the public group title, never bucket IDs, descriptions
        // or the free-form response from the outer command.
        let scope = group["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 80
                    && s.chars()
                        .all(|c| c.is_alphanumeric() || " +&/()._-".contains(c))
            })
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{UNNAMED}{}", i + 1));
        for (j, bucket) in group["buckets"].as_array()?.iter().enumerate() {
            if let Some(disabled) = optional(bucket, "disabled")
                && disabled.as_bool()?
            {
                continue;
            }
            let mut label = match bucket["window"].as_str() {
                Some("weekly") => "7 dni".into(),
                Some("5h") => "5 h".into(),
                _ => format!("limit {}.{}", i + 1, j + 1),
            };
            let remaining_percent = if let Some(v) = optional(bucket, "remaining_fraction") {
                let fraction = v.as_f64().filter(|n| (0.0..=1.0).contains(n))?;
                Some((fraction * 10000.0).round() / 100.0)
            } else {
                None
            };
            if let Some(v) = optional(bucket, "remaining_amount") {
                label.push_str(&format!(" · {} jedn.", v.as_u64()?));
            } else if remaining_percent.is_none() {
                return None;
            }
            let resets_at_ms = match optional(bucket, "reset_time") {
                Some(v) => Some(timestamp(v.as_str()?)?),
                None => None,
            };
            if windows.len() >= MAX_WINDOWS {
                return None;
            }
            windows.push(Window {
                scope: scope.clone(),
                label,
                remaining_percent,
                resets_at_ms,
            });
        }
    }
    (!windows.is_empty()).then_some(windows)
}

fn codex(data: &Value) -> Option<Vec<Window>> {
    let limits = data["rateLimits"].as_object()?;
    let mut windows = Vec::new();
    for (scope, fallback) in [("primary", "główny"), ("secondary", "dodatkowy")] {
        let Some(v) = limits.get(scope).filter(|v| !v.is_null()) else {
            continue;
        };
        let used = v["usedPercent"].as_u64().filter(|&n| n <= 100)?;
        let label = match &v["windowDurationMins"] {
            Value::Null => fallback.into(),
            m => {
                let minutes = m.as_u64().filter(|&n| n > 0)?;
                if minutes % 1440 == 0 {
                    format!("{} dni", minutes / 1440)
                } else if minutes.is_multiple_of(60) {
                    format!("{} h", minutes / 60)
                } else {
                    format!("{minutes} min")
                }
            }
        };
        let resets_at_ms = match &v["resetsAt"] {
            Value::Null => None,
            v => Some(seconds(v)?),
        };
        windows.push(Window {
            scope: scope.into(),
            label,
            remaining_percent: Some((100 - used) as f64),
            resets_at_ms,
        });
    }
    (!windows.is_empty()).then_some(windows)
}

// Never reap the leader before killing its group: its PID pins the group ID.
pub(super) struct ChildGroup(Child);

impl Drop for ChildGroup {
    fn drop(&mut self) {
        self.0.stdin.take();
        self.signal(libc::SIGKILL);
        let _ = self.0.wait();
    }
}

impl ChildGroup {
    pub(super) fn group(&self) -> libc::pid_t {
        self.0.id() as libc::pid_t
    }

    pub(super) fn spawn(cmd: &mut Command) -> io::Result<Self> {
        cmd.process_group(0).spawn().map(Self)
    }

    pub(super) fn signal(&self, signal: libc::c_int) {
        unsafe {
            libc::kill(-self.group(), signal);
        }
    }

    pub(super) fn exited(&self) -> io::Result<Option<libc::siginfo_t>> {
        self.status(libc::WEXITED)
    }

    pub(super) fn terminal_status(&self) -> io::Result<Option<libc::siginfo_t>> {
        self.status(libc::WEXITED | libc::WSTOPPED)
    }

    fn status(&self, events: libc::c_int) -> io::Result<Option<libc::siginfo_t>> {
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        let flags = events | libc::WNOHANG | libc::WNOWAIT;
        if unsafe { libc::waitid(libc::P_PID, self.0.id() as libc::id_t, &mut info, flags) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(error);
        }
        Ok((unsafe { info.si_pid() } != 0).then_some(info))
    }

    fn start(cmd: &mut Command, budget: Budget) -> Result<(Self, BufReader<Output>)> {
        budget.check()?;
        super::strip_hook_env(cmd);
        let mut child = Self::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::null()))?;
        let reader = BufReader::new(Output {
            pipe: child.0.stdout.take().context("missing stdout")?,
            budget,
            remaining: MAX_BYTES,
        });
        Ok((child, reader))
    }

    fn finish(&mut self, budget: Budget, server: bool) -> Result<()> {
        self.0.stdin.take();
        let grace = Instant::now() + Duration::from_millis(150);
        loop {
            budget.check()?;
            if let Some(info) = self.exited()? {
                ensure!(
                    info.si_code == libc::CLD_EXITED && unsafe { info.si_status() } == 0,
                    "CLI failed"
                );
                return Ok(());
            }
            // An app-server can stay alive after a complete reply and stdin EOF.
            if server && Instant::now() >= grace {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Output {
    pipe: ChildStdout,
    budget: Budget,
    remaining: usize,
}

impl Read for Output {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut fd = libc::pollfd {
            fd: self.pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            self.budget.check()?;
            match unsafe { libc::poll(&mut fd, 1, 50) } {
                -1 => return Err(io::Error::last_os_error()),
                0 => continue,
                _ => break,
            }
        }
        let n = self.pipe.read(buf)?;
        self.remaining = self
            .remaining
            .checked_sub(n)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        Ok(n)
    }
}

fn reply(reader: &mut impl BufRead, id: u64) -> Result<Value> {
    loop {
        let mut line = String::new();
        ensure!(reader.read_line(&mut line)? > 0, "app-server closed");
        ensure!(
            line.ends_with('\n'),
            io::Error::from(io::ErrorKind::InvalidData)
        );
        let msg: Value = serde_json::from_str(&line)?;
        ensure!(msg.get("error").is_none(), "app-server error");
        if msg.get("id").is_none() && msg["method"].is_string() && msg.get("result").is_none() {
            continue;
        }
        ensure!(
            msg["id"] == id && msg.get("method").is_none() && msg["result"].is_object(),
            io::Error::from(io::ErrorKind::InvalidData)
        );
        return Ok(msg);
    }
}

pub(super) fn read_catalog(cmd: &mut Command, timeout: Duration) -> Result<Vec<u8>> {
    // A detached catalog refresh deliberately outlives its launching parent.
    capture(
        cmd,
        Budget {
            deadline: Instant::now() + timeout,
            parent: None,
        },
    )
}

fn capture(cmd: &mut Command, budget: Budget) -> Result<Vec<u8>> {
    let (mut child, mut reader) = ChildGroup::start(cmd.stdin(Stdio::null()), budget)?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    child.finish(budget, false)?;
    Ok(bytes)
}

fn capture_with_stderr(
    cmd: &mut Command,
    budget: Budget,
) -> Result<(Vec<u8>, Vec<u8>, Option<libc::c_int>)> {
    budget.check()?;
    super::strip_hook_env(cmd);
    let mut child = ChildGroup::spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let mut stdout_pipe = child.0.stdout.take().context("missing stdout")?;
    let mut stderr_pipe = child.0.stderr.take().context("missing stderr")?;
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut buf = [0u8; 4096];
    while stdout_open || stderr_open {
        budget.check()?;
        let mut fds = [
            libc::pollfd {
                fd: stdout_pipe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stderr_pipe.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let (ptr, len) = match (stdout_open, stderr_open) {
            (true, true) => (fds.as_mut_ptr(), 2),
            (true, false) => (fds.as_mut_ptr(), 1),
            (false, true) => (fds[1..].as_mut_ptr(), 1),
            (false, false) => break,
        };
        let ready = unsafe { libc::poll(ptr, len, 50) };
        if ready == -1 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.into());
        }
        if ready == 0 {
            continue;
        }
        if stdout_open && fds[0].revents != 0 {
            match stdout_pipe.read(&mut buf) {
                Ok(0) => stdout_open = false,
                Ok(n) => {
                    ensure!(
                        stdout.len().saturating_add(n) <= MAX_BYTES,
                        io::Error::from(io::ErrorKind::FileTooLarge)
                    );
                    stdout.extend_from_slice(&buf[..n]);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err.into()),
            }
        }
        if stderr_open && fds[1].revents != 0 {
            match stderr_pipe.read(&mut buf) {
                Ok(0) => stderr_open = false,
                Ok(n) => {
                    let keep = DIAGNOSTIC_BYTES.saturating_sub(stderr.len()).min(n);
                    if keep > 0 {
                        stderr.extend_from_slice(&buf[..keep]);
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err.into()),
            }
        }
    }
    drop(stdout_pipe);
    drop(stderr_pipe);
    let exit_code = loop {
        budget.check()?;
        if let Some(info) = child.exited()? {
            break (info.si_code == libc::CLD_EXITED).then(|| unsafe { info.si_status() });
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Ok((stdout, stderr, exit_code))
}

fn strip_parley_env(cmd: &mut Command) {
    for key in [
        "PARLEY_SELF",
        "PARLEY_DIR",
        "PARLEY_RUN",
        "PARLEY_PROJECT",
        "PARLEY_LAUNCH",
        "PARLEY_WAKE",
        "PARLEY_COORDINATOR",
        "PARLEY_PENDING_REQUESTS",
        "PARLEY_LOG",
        "PARLEY_WORKER",
    ] {
        cmd.env_remove(key);
    }
}

fn fetch_grok(budget: Budget, record: &mut Record) -> Result<(Vec<Window>, u64)> {
    budget.check()?;
    let exe = super::find_argv0(
        Some(std::ffi::OsStr::new(super::grok::BACKEND)),
        std::env::var_os("PATH").as_deref(),
        std::env::current_dir().ok().as_deref(),
    )
    .ok_or(Reason::NotInstalled)?;
    let version_budget = budget.within(GROK_VERSION_TIMEOUT);
    super::grok::version_with(|cmd| {
        strip_parley_env(cmd);
        capture(cmd, version_budget)
    })?;
    budget.check()?;
    let mut cmd = Command::new(&exe);
    strip_parley_env(&mut cmd);
    super::grok::original(&mut cmd)?;
    cmd.args(["usage", "--json"]);
    let auth = std::env::var_os("PARLEY_GROK_AUTH_PATH")
        .or_else(|| std::env::var_os("GROK_AUTH_PATH"))
        .map(PathBuf::from)
        .or_else(|| {
            super::grok::catalog::source()
                .ok()
                .map(|dir| dir.join("auth.json"))
        });
    let profile = || auth.as_deref().and_then(grok::profile);
    let before = profile();
    let sample = grok::run(&mut cmd, budget, now)?;
    Ok(sample.merge(record, before.filter(|key| Some(*key) == profile())))
}

// Returns the windows and the time when they were measured.
fn fetch(backend: &str, budget: Budget) -> Result<(Vec<Window>, u64)> {
    let mut cmd = Command::new(backend);
    strip_parley_env(&mut cmd);
    if backend == "agy" {
        let bytes = capture(cmd.args(["usage", "--json"]), budget)?;
        let data: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            data["error"].is_null() && optional(&data, "status").is_none_or(|s| s == "SUCCESS"),
            "usage failed"
        );
        let windows = agy(&data).context(io::Error::from(io::ErrorKind::InvalidData))?;
        return Ok((windows, now()));
    }
    cmd.arg("app-server").stdin(Stdio::piped());
    let (mut child, mut reader) = ChildGroup::start(&mut cmd, budget)?;
    let input = child.0.stdin.as_mut().context("missing stdin")?;
    let mut send = |msg: Value| writeln!(input, "{msg}");
    let info = json!({"name":"parley","version":env!("CARGO_PKG_VERSION")});
    send(json!({"id":1,"method":"initialize","params":{"clientInfo":info}}))?;
    reply(&mut reader, 1)?;
    send(json!({"method":"initialized"}))?;
    send(
        json!({"id":2,"method":"account/rateLimits/read","params":{"excludeResetCreditDetails":true}}),
    )?;
    let windows = codex(&reply(&mut reader, 2)?["result"])
        .context(io::Error::from(io::ErrorKind::InvalidData))?;
    child.finish(budget, true)?;
    Ok((windows, now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_percent_warns_with_four_hours_left_but_not_ten_minutes() {
        let end = 4_102_444_800_000;
        let early = end - 4 * 3_600_000;
        let late = end - 10 * 60_000;
        for mut w in [
            agy(
                &json!({"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.16,
                "remaining_amount":17,"reset_time":"2100-01-01T00:00:00Z"}]}]}),
            )
            .unwrap()
            .remove(0),
            codex(&json!({"rateLimits":{"primary":{"usedPercent":84,
                "windowDurationMins":300,"resetsAt":end/1000}}}))
            .unwrap()
            .remove(0),
            claude(&json!({"rateLimitType":"five_hour","status":"allowed",
                "utilization":0.84,"resetsAt":end/1000}))
            .remove(0),
        ] {
            assert!(w.is_low(early));
            assert!(!w.is_low(late));
            w.remaining_percent = Some(20.);
            assert!(w.is_low(early));
            w.remaining_percent = Some(20.01);
            assert!(!w.is_low(early));
            w.resets_at_ms = None;
            w.remaining_percent = Some(16.);
            assert!(!w.is_low(early));
            w.remaining_percent = Some(10.);
            assert!(w.is_low(early));
        }
    }

    #[test]
    fn the_urgent_window_wins_and_renews_independently() {
        let at = 1_798_400_000_000;
        let end = at + 240 * 60_000;
        let mut p = Record {
            windows: claude(&json!({"unifiedWindows":{
                "seven_day":{"utilization":0.88,"resetsAt":at/1000+600},
                "five_hour":{"utilization":0.84,"resetsAt":end/1000}
            }})),
            read_at_ms: Some(at),
            ..Default::default()
        }
        .provider("claude", "test", at);
        let mut events = Events::default();
        let mut w = low(&p, at).unwrap().clone();
        assert_eq!(w.scope, "five_hour");
        assert!(alert(&mut events, &p, &w, at, &[]));
        w.resets_at_ms = Some(end + 1_000);
        assert!(!alert(&mut events, &p, &w, at, &[]));
        w.resets_at_ms = Some(end + 300 * 60_000);
        assert!(alert(&mut events, &p, &w, end, &[]));
        assert_eq!(events.pending.len(), 2);
        p.status = Status::Stale;
        let late = end - 600_000;
        assert_eq!(p.summary(late)["status"], "low");
        assert_eq!(p.summary(late)["age_s"], (late - at) / 1000);
        p.windows
            .iter_mut()
            .find(|w| w.scope == "five_hour")
            .unwrap()
            .remaining_percent = Some(0.);
        assert_eq!(p.summary(late)["status"], "exhausted");
        assert!(low(&p, end).is_none());
        assert_eq!(p.summary(end)["status"], "stale");
    }

    #[test]
    fn claude_overage_and_rejection_are_exhausted_limits() {
        for info in [
            json!({"unifiedWindows":{"seven_day":{"utilization":1.12}}}),
            json!({"status":"rejected","rateLimitType":"seven_day","utilization":0.65}),
            json!({"status":"rejected","rateLimitType":"seven_day","unifiedWindows":{
                "five_hour":{"utilization":0.5},"seven_day":{"utilization":0.65}}}),
            json!({"status":"rejected","rateLimitType":"seven_day","unifiedWindows":{
                "five_hour":{"utilization":0.5}}}),
        ] {
            let windows = claude(&info);
            assert!(
                windows
                    .iter()
                    .any(|w| w.scope == "seven_day" && w.remaining_percent == Some(0.0)),
                "{info}"
            );
            if !info["unifiedWindows"]["five_hour"].is_null() {
                assert_eq!(windows.len(), 2);
                assert_eq!(windows[0].remaining_percent, Some(50.0));
            }
        }
    }

    #[test]
    fn claude_optional_nulls_are_absent() {
        let windows = claude(&json!({"unifiedWindows":{
            "five_hour":{"utilization":0.95,"status":null,"resetsAt":null},
            "seven_day":{"utilization":null,"resetsAt":1798830000}
        }}));
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining_percent, Some(5.0));
        assert_eq!(windows[1].remaining_percent, None);
        assert_eq!(windows[1].resets_at_ms, Some(1798830000000));
        let old = claude(
            &json!({"unifiedWindows":null,"status":"rejected","resetsAt":null,"utilization":null}),
        );
        assert_eq!(old[0].remaining_percent, Some(0.0));
    }

    #[test]
    fn partial_updates_do_not_imply_weekly_recovery() {
        let mut record = Record::default();
        let start = 1_798_400_000_000;
        record.merge_claude(
            claude(&json!({"unifiedWindows":{
                "seven_day":{"utilization":0.98,"resetsAt":1798830000}
            }})),
            start,
        );
        record.merge_claude(
            claude(&json!({"unifiedWindows":{
                "five_hour":{"utilization":0.2}
            }})),
            start + INTERVAL_MS,
        );
        let p = record.provider("claude", "rate_limit_event", start + INTERVAL_MS);
        assert_eq!(p.windows.len(), 2);
        assert_eq!(p.windows[0].remaining_percent, Some(2.0));
        assert_eq!(p.windows[1].remaining_percent, Some(80.0));
        assert!(p.status == Status::Stale);
        assert_eq!(p.read_at_ms, Some(start));
        assert_eq!(low(&p, start + INTERVAL_MS).unwrap().scope, "seven_day");
    }

    #[test]
    fn reset_time_uses_days_hours_and_minutes() {
        for (min, expected) in [
            (8988, "6 dni 5 godz."),
            (1440, "1 dzień"),
            (90, "1 godz. 30 min"),
            (60, "1 godz."),
            (5, "5 min"),
        ] {
            assert_eq!(reset_in(min * 60_000), expected);
        }
        assert_eq!(reset_in(1), "1 min");
    }

    #[test]
    fn claude_windows_have_independent_utilization_and_expiry() {
        let start = 1_798_400_000_000;
        let info = json!({
            "status":"allowed","resetsAt":1798406400,"rateLimitType":"five_hour",
            "overageStatus":"rejected","isUsingOverage":false,
            "unifiedWindows":{
                "five_hour":{"utilization":0.07,"resetsAt":1798406400,"status":"allowed"},
                "seven_day":{"utilization":0.06,"resetsAt":1798830000,"status":"allowed"},
                "PRIVATE":{"utilization":0.99,"status":"allowed"}
            },
            "usageScopes":{"id":"PRIVATE"}
        });
        let mut record = Record::default();
        record.merge_claude(claude(&info), start);
        assert_eq!(record.windows.len(), 2);
        assert_eq!(record.windows[0].remaining_percent, Some(93.0));
        assert_eq!(record.windows[1].remaining_percent, Some(94.0));
        assert_eq!(record.windows[0].resets_at_ms, Some(1798406400000));
        assert_eq!(record.windows[1].resets_at_ms, Some(1798830000000));
        let partial = json!({"unifiedWindows":{
            "five_hour":{"utilization":0.999,"status":"allowed_warning"},
            "seven_day":{"utilization":-0.1,"status":"allowed"}
        }});
        record.merge_claude(claude(&partial), start + 60_000);
        record.merge_claude(claude(&info), start - 1);
        assert_eq!(record.windows[0].remaining_percent, Some(0.1));
        assert_eq!(record.windows[0].resets_at_ms, Some(1798406400000));
        assert_eq!(record.windows[1].remaining_percent, Some(94.0));
        let saved = serde_json::to_string(&record).unwrap();
        assert!(!saved.contains("PRIVATE") && !saved.contains("usageScopes"));
        let p = record.provider("claude", "rate_limit_event", start + INTERVAL_MS);
        // The weekly reading is older than its sibling, but still counts.
        assert_eq!(p.windows.len(), 2);
        assert!(p.status == Status::Stale);
        assert_eq!(p.read_at_ms, Some(start));
        assert_eq!(low(&p, start + INTERVAL_MS).unwrap().scope, "five_hour");
    }

    const AT: u64 = 1_798_400_000_000;
    const AGE: u64 = 40 * 60_000;

    // Read 40 minutes ago. The five-hour window has been renewed since.
    fn older_claude(weekly_used: f64) -> Provider {
        let mut record = Record::default();
        record.merge_claude(
            claude(&json!({"unifiedWindows":{
                "five_hour":{"utilization":0.95,"resetsAt":AT/1000-600},
                "seven_day":{"utilization":weekly_used,"resetsAt":AT/1000+3*86_400}
            }})),
            AT - AGE,
        );
        record.provider("claude", "rate_limit_event", AT)
    }

    fn fresh_codex(used: u64) -> Provider {
        Record {
            windows: codex(&json!({"rateLimits":{"primary":{"usedPercent":used,
                "windowDurationMins":10080,"resetsAt":AT/1000+3*86_400}}}))
            .unwrap(),
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("codex", "test", AT)
    }

    fn names(providers: &[Provider]) -> Vec<String> {
        alternatives(&split(providers), AT, |_| true)
            .into_iter()
            .map(|(p, _)| p.label())
            .collect()
    }

    fn windows(rows: &[(&str, &str, f64, Option<u64>)]) -> Vec<Window> {
        rows.iter()
            .map(|&(scope, label, left, hours)| Window {
                scope: scope.into(),
                label: label.into(),
                remaining_percent: Some(left),
                resets_at_ms: hours.map(|n| AT + n * 3_600_000),
            })
            .collect()
    }

    fn reading(backend: &str, read: u64, rows: &[(&str, &str, f64, Option<u64>)]) -> Provider {
        Record {
            windows: windows(rows),
            read_at_ms: Some(read),
            ..Default::default()
        }
        .provider(backend, "test", AT)
    }

    const WEEK: &str = "7 dni";

    #[test]
    fn alternatives_follow_headroom_instead_of_the_raw_percentage() {
        let claude = |left| reading("claude", AT, &[("seven_day", WEEK, left, Some(101))]);
        let codex = |left, reset| reading("codex", AT, &[("primary", WEEK, left, reset)]);
        let all = [codex(96., Some(155)), claude(81.)];
        assert_eq!(names(&all), ["claude", "codex"]);
        let found = alternatives(&all, AT, |_| true);
        assert_eq!(found[0].0.headroom(AT), Some(21));
        assert_eq!(found[1].0.headroom(AT), Some(4));
        // An unused long window (100% without reset) has headroom 0.
        let unused = [codex(100., None), claude(50.)];
        assert_eq!(unused[0].headroom(AT), Some(0));
        assert_eq!(unused[1].headroom(AT), Some(-10));
        assert_eq!(names(&unused), ["codex", "claude"]);
        // A partly used window without reset has unknown headroom and comes last.
        let all = [codex(80., None), claude(50.)];
        assert_eq!(all[0].headroom(AT), None);
        assert_eq!(all[1].headroom(AT), Some(-10));
        assert_eq!(names(&all), ["claude", "codex"]);
        assert_eq!(all[0].mention(AT), "codex (zapas nieznany)");
        // Low and exhausted providers are rejected first.
        for left in [0., 9.] {
            assert_eq!(names(&[claude(left), codex(96., Some(155))]), ["codex"]);
        }
    }

    #[test]
    fn agy_pools_never_share_headroom_status_or_missing_data() {
        let (one, two) = ("Gemini Models", "Claude and GPT models");
        let p = reading(
            "agy",
            AT,
            &[
                (one, "5 h", 5., Some(4)),
                (one, WEEK, 60., Some(24)),
                (two, WEEK, 81., Some(101)),
            ],
        );
        let all = split(&[p]);
        assert_eq!(all[0].summary(AT)["scope"], two);
        assert_eq!(all[0].summary(AT)["status"], "ok");
        assert_eq!(all[0].summary(AT)["on_request"], true);
        assert_eq!(all[0].headroom(AT), Some(21));
        assert_eq!(all[1].summary(AT)["status"], "low");
        assert_eq!(all[1].summary(AT)["short_window"], "low");
        assert!(all[1].summary(AT).get("on_request").is_none());
        // Headroom comes from the long window even when the 5 h window is low.
        assert_eq!(all[1].headroom(AT), Some(46));
        // Non-Gemini named AGY pool is on_request and never an alternative.
        assert!(names(&all).is_empty());
        for (model, first, second) in [
            (Some("claude-opus-5-5-high"), true, false),
            (Some("gpt-oss-120b"), true, false),
            (Some("gemini-4-neon-high"), false, true),
            // A known family without a pool, then no known family.
            (Some("orbit-2"), false, false),
            (Some("4-2"), true, true),
            (None, true, true),
        ] {
            assert_eq!(all[0].serves(model, &all), first, "{model:?}");
            assert_eq!(all[1].serves(model, &all), second, "{model:?}");
        }
        // A pool without a deadline or a measurement leaves the other intact.
        for (read, row, expected_alt) in [
            (AT, (one, "5 h", 100., None), vec!["agy (Gemini Models)"]),
            (AT - 60_000, (one, "5 h", 5., Some(0)), vec![]),
        ] {
            let p = reading("agy", read, &[row, (two, WEEK, 81., Some(101))]);
            assert!(p.status == Status::Ok);
            let all = split(&[p]);
            assert_eq!(all[0].headroom(AT), Some(21));
            assert_eq!(all[1].headroom(AT), None);
            assert_eq!(names(&all), expected_alt);
        }
    }

    #[test]
    fn a_family_without_a_pool_is_not_judged_by_another_one() {
        let pools = |scope| split(&[reading("agy", AT, &[(scope, WEEK, 5., Some(101))])]);
        let other = pools("Claude and GPT models");
        assert!(!other[0].serves(Some("gemini-4-neon-high"), &other));
        assert!(other[0].serves(None, &other));
        // A reading without names cannot tell which pool it is.
        let plain = pools("grupa 1");
        assert!(plain[0].serves(Some("gemini-4-neon-high"), &plain));
    }

    #[test]
    fn an_incomplete_agy_pool_is_the_last_alternative_without_headroom() {
        let mut agy = reading(
            "agy",
            AT,
            &[
                ("Gemini Models", WEEK, 100., Some(1)),
                ("Gemini Models", "5 h", 0., Some(1)),
            ],
        );
        agy.windows[1].remaining_percent = None;
        assert_eq!(agy.summary(AT)["status"], "unknown");
        assert_eq!(agy.summary(AT)["short_window"], "unknown");
        let codex = reading("codex", AT, &[("primary", WEEK, 50., None)]);
        let claude_behind = reading("claude", AT, &[("seven_day", WEEK, 50., Some(101))]);
        let claude_ok = reading("claude", AT, &[("seven_day", WEEK, 80., Some(101))]);
        // Partial reading with known weekly headroom >= 0 precedes behind and unknown-headroom
        // providers, while still following a complete provider with headroom >= 0.
        assert_eq!(agy.headroom(AT), Some(99));
        assert!(claude_behind.is_behind(AT));
        assert_eq!(
            names(&[agy.clone(), codex.clone(), claude_behind.clone()]),
            ["agy (Gemini Models)", "claude", "codex"]
        );
        assert_eq!(
            names(&[agy, codex.clone(), claude_ok]),
            ["claude", "agy (Gemini Models)", "codex"]
        );
        // Without known weekly headroom >= 0, a partial AGY pool still comes last.
        let mut agy_no_headroom = reading(
            "agy",
            AT,
            &[
                ("Gemini Models", WEEK, 50., None),
                ("Gemini Models", "5 h", 0., Some(1)),
            ],
        );
        agy_no_headroom.windows[1].remaining_percent = None;
        assert_eq!(agy_no_headroom.headroom(AT), None);
        assert_eq!(
            names(&[agy_no_headroom, codex, claude_behind]),
            ["claude", "codex", "agy (Gemini Models)"]
        );
    }

    #[test]
    fn a_renewed_window_loses_its_old_balance() {
        let p = reading(
            "agy",
            AT - 60_000,
            &[("Pool", "5 h · 17 jedn.", 5., Some(0))],
        );
        assert_eq!(p.windows[0].label, "5 h");
        assert_eq!(p.windows[0].remaining_percent, None);
    }

    #[test]
    fn a_renewed_window_is_never_shown_with_its_old_usage() {
        for backend in ["codex", "claude", "agy"] {
            let rows = [("a", "5 h", 0., Some(0)), ("b", WEEK, 81., Some(101))];
            let rows = rows.map(|(s, l, n, t)| (if backend == "agy" { "a" } else { s }, l, n, t));
            let p = reading(backend, AT - 60_000, &rows);
            assert!(p.status == Status::Ok, "{backend}");
            assert_eq!(p.windows.len(), 1, "{backend}");
            assert_eq!(p.windows[0].remaining_percent, Some(81.));
            assert_eq!(p.headroom(AT), Some(21));
            // Without a deadline the window ends after its full length.
            for (read, reset) in [(AT - 60_000, Some(0)), (AT - 6 * 3_600_000, None)] {
                let p = reading(backend, read, &[("a", "5 h", 0., reset)]);
                assert!(p.status == Status::Stale);
                assert_eq!(p.windows[0].remaining_percent, None);
                assert_eq!(p.summary(AT)["status"], "unknown");
                assert!(low(&p, AT).is_none() && names(&[p]).is_empty());
            }
        }
    }

    #[test]
    fn headroom_compares_the_worst_window_with_the_time_left() {
        let hours = |n: u64| AT / 1000 + n * 3600;
        let claude = |five: Value| {
            Record {
                windows: claude(&json!({"unifiedWindows":{"five_hour":five,
                    "seven_day":{"utilization":0.19,"resetsAt":hours(4 * 24 + 5)}}})),
                read_at_ms: Some(AT),
                ..Default::default()
            }
            .provider("claude", "test", AT)
        };
        let codex = |minutes: Value, reset: Value| {
            Record {
                windows: codex(&json!({"rateLimits":{"primary":{"usedPercent":4,
                    "windowDurationMins":minutes,"resetsAt":reset}}}))
                .unwrap(),
                read_at_ms: Some(AT),
                ..Default::default()
            }
            .provider("codex", "test", AT)
        };
        // The lower percentage has the larger headroom.
        let week = codex(json!(10080), json!(hours(6 * 24 + 11)));
        assert_eq!(week.headroom(AT), Some(4));
        let spare = claude(json!({"utilization":0.1,"resetsAt":hours(1)}));
        assert_eq!(spare.headroom(AT), Some(21));
        // The summary names the window with the least quota, yet shows both.
        let row = spare.summary(AT);
        assert_eq!(row["window"], "7 dni");
        assert_eq!(row["headroom"], 21);
        assert_eq!(row["short_window"], "ok");
        assert_eq!(row["pace"][0]["window"], "5 h");
        assert_eq!(row["pace"][0]["headroom"], 70);
        assert_eq!(row["pace"][1]["window"], "7 dni");
        assert_eq!(row["pace"][1]["headroom"], 21);
        assert!(!row.to_string().contains("seven_day"));
        assert!(week.summary(AT).get("pace").is_none());
        assert!(week.summary(AT).get("short_window").is_none());
        // A tight short window does not change the weekly headroom.
        let busy = claude(json!({"utilization":0.6,"resetsAt":hours(4)}));
        let row = busy.summary(AT);
        assert_eq!(
            (&row["window"], &row["headroom"], &row["short_window"]),
            (&json!("5 h"), &json!(21), &json!("tight"))
        );
        assert_eq!(row["pace"][0]["headroom"], -40);
        // Nothing is guessed for a long window without deadline, length or measurement.
        for p in [
            codex(json!(10080), Value::Null),
            codex(Value::Null, json!(hours(1))),
            codex(json!(10080), json!(AT / 1000)),
        ] {
            assert_eq!(p.headroom(AT), None);
            assert!(p.summary(AT)["headroom"].is_null());
        }
        // Unused or missing 5 h window leaves weekly headroom intact.
        let unused_short = claude(json!({"utilization":0.0,"resetsAt":null})).summary(AT);
        assert_eq!(unused_short["headroom"], 21);
        assert_eq!(unused_short["short_window"], "ok");
        assert!(unused_short["pace"][0]["headroom"].is_null());
        assert_eq!(unused_short["pace"][1]["headroom"], 21);
        let missing_short = claude(json!({"utilization":null,"resetsAt":hours(1)})).summary(AT);
        assert_eq!(missing_short["headroom"], 21);
        assert_eq!(missing_short["short_window"], "unknown");
    }

    #[test]
    fn quota_cases_table_matches_blueprint() {
        const WEEK_MS: u64 = 7 * 24 * 3_600_000;
        const FIVE_H_MS: u64 = 5 * 3_600_000;
        enum LongSpec {
            Active(f64, f64), // R, T%
            Renewed,
            Unused,
            None,
        }
        enum ShortSpec {
            None,
            Active {
                r: f64,
                rem_ms: u64,
                prev: Option<(f64, u64)>, // (prev_r, ago_ms)
            },
            NoReset(f64),
        }
        let pct_ms = |length: u64, t_pct: f64| ((length as f64 * t_pct) / 100.0).round() as u64;
        let build = |backend: &str,
                     scope_long: &str,
                     scope_short: &str,
                     read_ago_ms: u64,
                     long: LongSpec,
                     short: ShortSpec|
         -> Provider {
            let read_at = AT - read_ago_ms;
            let mut ws = Vec::new();
            let mut history = BTreeMap::new();
            match long {
                LongSpec::Active(r, t_pct) => ws.push(Window {
                    scope: scope_long.into(),
                    label: WEEK.into(),
                    remaining_percent: Some(r),
                    resets_at_ms: Some(read_at + pct_ms(WEEK_MS, t_pct)),
                }),
                LongSpec::Renewed => ws.push(Window {
                    scope: scope_long.into(),
                    label: WEEK.into(),
                    remaining_percent: Some(85.0),
                    resets_at_ms: Some(AT - 60_000),
                }),
                LongSpec::Unused => ws.push(Window {
                    scope: scope_long.into(),
                    label: WEEK.into(),
                    remaining_percent: Some(100.0),
                    resets_at_ms: None,
                }),
                LongSpec::None => {}
            }
            match short {
                ShortSpec::None => {}
                ShortSpec::NoReset(r) => ws.push(Window {
                    scope: scope_short.into(),
                    label: "5 h".into(),
                    remaining_percent: Some(r),
                    resets_at_ms: None,
                }),
                ShortSpec::Active { r, rem_ms, prev } => {
                    let reset = read_at + rem_ms;
                    let w = Window {
                        scope: scope_short.into(),
                        label: "5 h".into(),
                        remaining_percent: Some(r),
                        resets_at_ms: Some(reset),
                    };
                    if let Some((prev_r, ago_ms)) = prev {
                        history.insert(
                            w.key(),
                            vec![Reading {
                                remaining_percent: prev_r,
                                at_ms: read_at - ago_ms,
                                resets_at_ms: Some(reset),
                            }],
                        );
                    }
                    ws.push(w);
                }
            }
            Record {
                windows: ws,
                read_at_ms: Some(read_at),
                history,
                ..Default::default()
            }
            .provider(backend, "test", AT)
        };

        type Case = (
            &'static str,
            LongSpec,
            ShortSpec,
            u64,
            Option<i64>,
            Option<ShortState>,
            bool,
        );
        let cases: &[Case] = &[
            (
                "Gemini today",
                LongSpec::Active(84.7, 32.3),
                ShortSpec::Active {
                    r: 93.1,
                    rem_ms: pct_ms(FIVE_H_MS, 85.0),
                    prev: None,
                },
                0,
                Some(52),
                Some(ShortState::Ok),
                false,
            ),
            (
                "Claude today",
                LongSpec::Active(60.0, 33.0),
                ShortSpec::Active {
                    r: 69.0,
                    rem_ms: pct_ms(FIVE_H_MS, 80.0),
                    prev: None,
                },
                0,
                Some(27),
                Some(ShortState::Ok),
                false,
            ),
            (
                "Codex today",
                LongSpec::Active(98.0, 94.0),
                ShortSpec::None,
                0,
                Some(4),
                None,
                false,
            ),
            (
                "Fresh 5 h",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 100.0,
                    rem_ms: FIVE_H_MS,
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Ok),
                false,
            ),
            (
                "Unused 5 h",
                LongSpec::Active(45.7, 63.4),
                ShortSpec::NoReset(100.0),
                0,
                Some(-18),
                Some(ShortState::Ok),
                false,
            ),
            (
                "5 h burns fast",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 40.0,
                    rem_ms: pct_ms(FIVE_H_MS, 80.0),
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Tight),
                false,
            ),
            (
                "5 h nearly gone",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 18.0,
                    rem_ms: pct_ms(FIVE_H_MS, 80.0),
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Low),
                true,
            ),
            (
                "5 h small, resets in 45 min",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 18.0,
                    rem_ms: 45 * 60_000,
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Tight),
                false,
            ),
            (
                "5 h small, resets in 10 min",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 18.0,
                    rem_ms: 10 * 60_000,
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Ok),
                false,
            ),
            (
                "5 h used evenly",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 45.0,
                    rem_ms: pct_ms(FIVE_H_MS, 40.0),
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Ok),
                false,
            ),
            (
                "Fast start",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 51.0,
                    rem_ms: pct_ms(FIVE_H_MS, 98.0),
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Tight),
                false,
            ),
            (
                "Sudden burst",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 60.0,
                    rem_ms: pct_ms(FIVE_H_MS, 40.0),
                    prev: Some((78.0, 5 * 60_000)),
                },
                0,
                Some(53),
                Some(ShortState::Tight),
                false,
            ),
            (
                "Exactly 15 min left",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::Active {
                    r: 18.0,
                    rem_ms: 15 * 60_000,
                    prev: None,
                },
                0,
                Some(53),
                Some(ShortState::Tight),
                false,
            ),
            (
                "Old reading",
                LongSpec::Active(60.0, 33.0),
                ShortSpec::Active {
                    r: 40.0,
                    rem_ms: pct_ms(FIVE_H_MS, 80.0),
                    prev: None,
                },
                135 * 60_000,
                Some(28),
                Some(ShortState::Tight),
                false,
            ),
            (
                "Week renewed",
                LongSpec::Renewed,
                ShortSpec::Active {
                    r: 18.0,
                    rem_ms: 45 * 60_000,
                    prev: None,
                },
                0,
                None,
                Some(ShortState::Tight),
                false,
            ),
            (
                "No reset, partly used",
                LongSpec::Active(85.0, 32.0),
                ShortSpec::NoReset(30.0),
                0,
                Some(53),
                Some(ShortState::Unknown),
                false,
            ),
            (
                "Weekly low, 5 h full",
                LongSpec::Active(8.0, 50.0),
                ShortSpec::Active {
                    r: 100.0,
                    rem_ms: pct_ms(FIVE_H_MS, 90.0),
                    prev: None,
                },
                0,
                Some(-42),
                Some(ShortState::Ok),
                true,
            ),
            (
                "Unused long window",
                LongSpec::Unused,
                ShortSpec::None,
                0,
                Some(0),
                None,
                false,
            ),
            (
                "Short window only",
                LongSpec::None,
                ShortSpec::Active {
                    r: 90.0,
                    rem_ms: pct_ms(FIVE_H_MS, 80.0),
                    prev: None,
                },
                0,
                None,
                Some(ShortState::Ok),
                false,
            ),
        ];

        for (name, long, short, read_ago, expected_headroom, expected_short, excluded) in cases {
            let p = build(
                "claude",
                "seven_day",
                "five_hour",
                *read_ago,
                match long {
                    LongSpec::Active(r, t) => LongSpec::Active(*r, *t),
                    LongSpec::Renewed => LongSpec::Renewed,
                    LongSpec::Unused => LongSpec::Unused,
                    LongSpec::None => LongSpec::None,
                },
                match short {
                    ShortSpec::None => ShortSpec::None,
                    ShortSpec::NoReset(r) => ShortSpec::NoReset(*r),
                    ShortSpec::Active { r, rem_ms, prev } => ShortSpec::Active {
                        r: *r,
                        rem_ms: *rem_ms,
                        prev: *prev,
                    },
                },
            );
            assert_eq!(p.headroom(AT), *expected_headroom, "{name}");
            assert_eq!(p.short_window_state(AT), *expected_short, "{name}");
            let row = p.summary(AT);
            assert_eq!(
                row.get("short_window").and_then(Value::as_str),
                expected_short.map(ShortState::as_str),
                "{name}"
            );
            assert_eq!(low(&p, AT).is_some(), *excluded, "{name}");
            assert_eq!(
                names(std::slice::from_ref(&p)).is_empty(),
                *excluded,
                "{name}"
            );
            if *name == "Old reading" {
                // Once the short reset passes while the long window has a known
                // reading, the fresh short window is ok (both on an already-loaded
                // Provider and when re-loaded from the Record). Without a known
                // long window it is unknown.
                let after_reset = AT + 106 * 60_000;
                assert_eq!(p.short_window_state(after_reset), Some(ShortState::Ok));
                let t = AT - *read_ago;
                let reloaded = Record {
                    windows: vec![
                        Window {
                            scope: "seven_day".into(),
                            label: WEEK.into(),
                            remaining_percent: Some(60.0),
                            resets_at_ms: Some(t + pct_ms(WEEK_MS, 33.0)),
                        },
                        Window {
                            scope: "five_hour".into(),
                            label: "5 h".into(),
                            remaining_percent: Some(40.0),
                            resets_at_ms: Some(t + pct_ms(FIVE_H_MS, 80.0)),
                        },
                    ],
                    read_at_ms: Some(t),
                    ..Default::default()
                }
                .provider("claude", "test", after_reset);
                assert_eq!(
                    reloaded.short_window_state(after_reset),
                    Some(ShortState::Ok)
                );
                let after_both = t + pct_ms(WEEK_MS, 33.0) + 60_000;
                assert_eq!(p.short_window_state(after_both), Some(ShortState::Unknown));
            }
        }

        // Readings less than 45 s apart do not trigger a burst forecast.
        let brief = build(
            "claude",
            "seven_day",
            "five_hour",
            0,
            LongSpec::Active(85.0, 32.0),
            ShortSpec::Active {
                r: 60.0,
                rem_ms: pct_ms(FIVE_H_MS, 40.0),
                prev: Some((78.0, 30_000)),
            },
        );
        assert_eq!(brief.short_window_state(AT), Some(ShortState::Ok));
    }

    #[test]
    fn alternatives_order_today_and_tight_gate() {
        const WEEK_MS: u64 = 7 * 24 * 3_600_000;
        const FIVE_H_MS: u64 = 5 * 3_600_000;
        let ms = |len: u64, pct: f64| ((len as f64 * pct) / 100.0).round() as u64;
        let mk = |backend: &str, windows: Vec<Window>| {
            Record {
                windows,
                read_at_ms: Some(AT),
                ..Default::default()
            }
            .provider(backend, "test", AT)
        };
        let gemini = mk(
            "agy",
            vec![
                Window {
                    scope: "Gemini Models".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(84.7),
                    resets_at_ms: Some(AT + ms(WEEK_MS, 32.3)),
                },
                Window {
                    scope: "Gemini Models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(93.1),
                    resets_at_ms: Some(AT + ms(FIVE_H_MS, 85.0)),
                },
            ],
        );
        let claude = mk(
            "claude",
            vec![
                Window {
                    scope: "seven_day".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(60.0),
                    resets_at_ms: Some(AT + ms(WEEK_MS, 33.0)),
                },
                Window {
                    scope: "five_hour".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(69.0),
                    resets_at_ms: Some(AT + ms(FIVE_H_MS, 80.0)),
                },
            ],
        );
        let codex = mk(
            "codex",
            vec![Window {
                scope: "primary".into(),
                label: WEEK.into(),
                remaining_percent: Some(98.0),
                resets_at_ms: Some(AT + ms(WEEK_MS, 94.0)),
            }],
        );
        assert_eq!(
            names(&[codex.clone(), claude.clone(), gemini.clone()]),
            ["agy (Gemini Models)", "claude", "codex"]
        );

        // Tight 5 h window puts Gemini (+53) after Codex (+4).
        let gemini_tight = mk(
            "agy",
            vec![
                Window {
                    scope: "Gemini Models".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(85.0),
                    resets_at_ms: Some(AT + ms(WEEK_MS, 32.0)),
                },
                Window {
                    scope: "Gemini Models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(40.0),
                    resets_at_ms: Some(AT + ms(FIVE_H_MS, 80.0)),
                },
            ],
        );
        assert_eq!(
            names(&[gemini_tight.clone(), codex.clone()]),
            ["codex", "agy (Gemini Models)"]
        );

        // Tier order: ok/absent -> unknown -> tight.
        let gemini_unknown_short = mk(
            "agy",
            vec![
                Window {
                    scope: "Gemini Models".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(85.0),
                    resets_at_ms: Some(AT + ms(WEEK_MS, 32.0)),
                },
                Window {
                    scope: "Gemini Models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(30.0),
                    resets_at_ms: None,
                },
            ],
        );
        let claude_tight = mk(
            "claude",
            vec![
                Window {
                    scope: "seven_day".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(90.0),
                    resets_at_ms: Some(AT + ms(WEEK_MS, 20.0)),
                },
                Window {
                    scope: "five_hour".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(40.0),
                    resets_at_ms: Some(AT + ms(FIVE_H_MS, 80.0)),
                },
            ],
        );
        assert_eq!(
            names(&[claude_tight, gemini_unknown_short, codex]),
            ["codex", "agy (Gemini Models)", "claude"]
        );
    }

    #[test]
    fn agy_on_request_marks_non_gemini_named_pools_only() {
        let p = reading(
            "agy",
            AT,
            &[
                ("Gemini Models", WEEK, 85., Some(54)),
                ("Claude and GPT models", WEEK, 95., Some(54)),
                ("grupa 1", WEEK, 80., Some(54)),
            ],
        );
        let pools = split(&[p]);
        let by = |scope: &str| pools.iter().find(|p| p.scope() == Some(scope)).unwrap();
        assert!(!by("Gemini Models").on_request());
        assert!(by("Gemini Models").summary(AT).get("on_request").is_none());
        assert!(by("Claude and GPT models").on_request());
        assert_eq!(by("Claude and GPT models").summary(AT)["on_request"], true);
        assert!(!by("grupa 1").on_request());
        assert!(by("grupa 1").summary(AT).get("on_request").is_none());
        // Even when only AGY is installed, Claude and GPT models is never an alternative.
        let found: Vec<_> = alternatives(&pools, AT, |b| b == "agy")
            .into_iter()
            .map(|(p, _)| p.label())
            .collect();
        assert_eq!(found, ["agy (Gemini Models)", "agy (grupa 1)"]);
    }

    #[test]
    fn quota_tight_event_fires_once_for_active_agents_without_notifying_user() {
        let end = AT + 4 * 3_600_000;
        let tight_agy = Record {
            windows: vec![
                Window {
                    scope: "Gemini Models".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(85.0),
                    resets_at_ms: Some(AT + 54 * 3_600_000),
                },
                Window {
                    scope: "Gemini Models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(40.0),
                    resets_at_ms: Some(end),
                },
                Window {
                    scope: "Claude and GPT models".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(95.0),
                    resets_at_ms: Some(AT + 54 * 3_600_000),
                },
            ],
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("agy", "test", AT);
        let codex = reading("codex", AT, &[("primary", WEEK, 98., Some(158))]);

        let mut team = Team::default();
        // Idle agent on Gemini: no quota_tight event.
        let mk_gemini_job = || {
            crate::team::manager::Job::new(crate::team::Task {
                name: "g".into(),
                backend: "agy".into(),
                model: Some("gemini-4-neon-high".into()),
                ..Default::default()
            })
        };
        team.jobs.push(mk_gemini_job());
        let report = check(&mut team, &[tight_agy.clone(), codex.clone()], AT);
        assert!(team.events.pending.is_empty());
        assert_eq!(report["agy"]["pools"][1]["short_window"], "tight");

        // Running agent on another pool: still no quota_tight event.
        team.jobs.clear();
        let mut other = crate::team::manager::Job::new(crate::team::Task {
            name: "c".into(),
            backend: "agy".into(),
            model: Some("claude-opus-5-5-high".into()),
            ..Default::default()
        });
        other.info["status"] = json!("running");
        team.jobs.push(other);
        check(&mut team, &[tight_agy.clone(), codex.clone()], AT);
        assert!(team.events.pending.is_empty());

        // Queued agent on Gemini: emits one quota_tight event, notified=true (no user alert).
        let mut job = mk_gemini_job();
        job.info["status"] = json!("queued");
        team.jobs.push(job);
        check(&mut team, &[tight_agy.clone(), codex.clone()], AT);
        assert_eq!(team.events.pending.len(), 1);
        let pending = &team.events.pending[0];
        assert!(pending.notified, "quota_tight must not notify the user");
        assert!(!pending.woken);
        assert_eq!(pending.event.kind, "quota");
        assert_eq!(pending.event.code, "quota_tight");
        assert_eq!(pending.event.backend.as_deref(), Some("agy"));
        assert!(pending.event.summary.contains("Gemini Models"));
        assert!(pending.event.hint.contains("Keep active turns running"));
        assert!(
            pending.event.hint.contains("no new large tasks")
                || pending.event.hint.contains("Do not start new large tasks")
        );
        assert!(json!(&pending.event).to_string().len() <= 576);

        // Second check in the same window does not repeat quota_tight.
        check(&mut team, &[tight_agy.clone(), codex.clone()], AT + 60_000);
        assert_eq!(team.events.pending.len(), 1);

        // Dropping into low later still emits quota_low.
        let mut low_agy = tight_agy.clone();
        low_agy.windows[1].remaining_percent = Some(15.0);
        check(&mut team, &[low_agy, codex.clone()], AT + 120_000);
        assert_eq!(team.events.pending.len(), 2);
        assert_eq!(team.events.pending[1].event.code, "quota_low");
        assert!(!team.events.pending[1].notified);

        // After reset, a new tight window can fire quota_tight again.
        let next_at = end + 60_000;
        let next_tight = Record {
            windows: vec![
                Window {
                    scope: "Gemini Models".into(),
                    label: WEEK.into(),
                    remaining_percent: Some(80.0),
                    resets_at_ms: Some(next_at + 50 * 3_600_000),
                },
                Window {
                    scope: "Gemini Models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(40.0),
                    resets_at_ms: Some(next_at + 4 * 3_600_000),
                },
            ],
            read_at_ms: Some(next_at),
            ..Default::default()
        }
        .provider("agy", "test", next_at);
        check(&mut team, &[next_tight, codex], next_at);
        assert_eq!(team.events.pending.len(), 3);
        assert_eq!(team.events.pending[2].event.code, "quota_tight");
    }

    #[test]
    fn fast_refresh_interval_applies_only_to_running_tight_or_below_60_non_claude() {
        let mk_provider = |backend: &str, scope: &str, r: f64| {
            Record {
                windows: vec![Window {
                    scope: scope.into(),
                    label: "5 h".into(),
                    remaining_percent: Some(r),
                    resets_at_ms: Some(AT + 4 * 3_600_000),
                }],
                read_at_ms: Some(AT),
                ..Default::default()
            }
            .provider(backend, "test", AT)
        };
        let agy_55 = mk_provider("agy", "Gemini Models", 55.0);
        let agy_70 = mk_provider("agy", "Gemini Models", 70.0);
        let claude_40 = mk_provider("claude", "five_hour", 40.0);

        let mut team = Team::default();
        let mut agy_job = crate::team::manager::Job::new(crate::team::Task {
            name: "g".into(),
            backend: "agy".into(),
            model: Some("gemini-4-neon-high".into()),
            ..Default::default()
        });
        let mut claude_job = crate::team::manager::Job::new(crate::team::Task {
            name: "c".into(),
            backend: "claude".into(),
            model: Some("claude-opus-5-6".into()),
            ..Default::default()
        });
        // Nothing running -> no fast refresh.
        agy_job.info["status"] = json!("queued");
        team.jobs.push(agy_job);
        assert!(fast_backends(&team, &[agy_55.clone(), claude_40.clone()], AT).is_empty());

        // Running on AGY <= 60% -> fast refresh for agy only; running on Claude never fast-probes.
        team.jobs[0].info["status"] = json!("running");
        claude_job.info["status"] = json!("running");
        team.jobs.push(claude_job);
        assert_eq!(
            fast_backends(&team, &[agy_55, claude_40.clone()], AT),
            ["agy"]
        );
        // Running on AGY > 60% and ok with 1 agent -> no fast refresh.
        assert!(fast_backends(&team, &[agy_70.clone(), claude_40.clone()], AT).is_empty());

        // 2 running agents on the same pool with a short window -> fast refresh even above 60%.
        let mut agy_job2 = crate::team::manager::Job::new(crate::team::Task {
            name: "g2".into(),
            backend: "agy".into(),
            model: Some("gemini-4-neon-high".into()),
            ..Default::default()
        });
        agy_job2.info["status"] = json!("running");
        team.jobs.push(agy_job2);
        assert_eq!(
            fast_backends(&team, &[agy_70.clone(), claude_40.clone()], AT),
            ["agy"]
        );

        // 2 running agents on Claude never fast-probe; 2 on Codex without a short window stay slow.
        let mut claude_job2 = crate::team::manager::Job::new(crate::team::Task {
            name: "c2".into(),
            backend: "claude".into(),
            model: Some("claude-opus-5-6".into()),
            ..Default::default()
        });
        claude_job2.info["status"] = json!("running");
        team.jobs.push(claude_job2);
        let codex_week = reading("codex", AT, &[("primary", WEEK, 80., Some(100))]);
        for name in ["x1", "x2"] {
            let mut j = crate::team::manager::Job::new(crate::team::Task {
                name: name.into(),
                backend: "codex".into(),
                model: Some("test-gpt".into()),
                ..Default::default()
            });
            j.info["status"] = json!("running");
            team.jobs.push(j);
        }
        assert!(fast_backends(&team, &[claude_40, codex_week], AT).is_empty());
        // 2 running agents on Codex WITH a short window > 60% -> fast refresh.
        let codex_short = mk_provider("codex", "primary", 61.0);
        assert_eq!(fast_backends(&team, &[codex_short], AT), ["codex"]);
        // 1 running agent on each of two separate AGY pools > 60% -> no fast refresh.
        let agy_two_pools = Record {
            windows: vec![
                Window {
                    scope: "Gemini Models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(65.0),
                    resets_at_ms: Some(AT + 4 * 3_600_000),
                },
                Window {
                    scope: "Claude and GPT models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(65.0),
                    resets_at_ms: Some(AT + 4 * 3_600_000),
                },
            ],
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("agy", "test", AT);
        team.jobs.clear();
        for (name, model) in [("g", "gemini-4-neon-high"), ("c", "claude-opus-5-5-high")] {
            let mut j = crate::team::manager::Job::new(crate::team::Task {
                name: name.into(),
                backend: "agy".into(),
                model: Some(model.into()),
                ..Default::default()
            });
            j.info["status"] = json!("running");
            team.jobs.push(j);
        }
        assert!(fast_backends(&team, &[agy_two_pools], AT).is_empty());
        let _ = agy_70;

        // Interval and failure backoff behavior.
        let mut rec = Record {
            attempted_at_ms: AT,
            read_at_ms: Some(AT),
            ..Default::default()
        };
        assert!(rec.waiting_with(AT + 59_000, FAST_INTERVAL_MS));
        assert!(!rec.waiting_with(AT + 60_000, FAST_INTERVAL_MS));
        // Failure keeps 5 min backoff even when fast interval is requested.
        rec.failure = Some(Reason::Failed);
        assert!(rec.waiting_with(AT + 60_000, FAST_INTERVAL_MS));
        assert!(!rec.waiting_with(AT + INTERVAL_MS, FAST_INTERVAL_MS));
        // RateLimited keeps 30 min backoff.
        rec.failure = Some(Reason::RateLimited);
        assert!(rec.waiting_with(AT + INTERVAL_MS, FAST_INTERVAL_MS));
        assert!(!rec.waiting_with(AT + BACKOFF_MS, FAST_INTERVAL_MS));
    }

    #[test]
    fn old_records_without_previous_load_and_new_updates_store_previous() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agy.json");
        let old_json = json!({
            "attempted_at_ms": AT - 5 * 60_000,
            "read_at_ms": AT - 5 * 60_000,
            "windows": [{
                "scope": "Gemini Models",
                "label": "5 h",
                "remaining_percent": 78.0,
                "resets_at_ms": AT + 2 * 3_600_000
            }]
        });
        std::fs::write(&path, old_json.to_string()).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let loaded = Record::load(dir.path(), "agy").unwrap();
        assert!(loaded.history.is_empty());

        let reset = AT + 2 * 3_600_000;
        let mut r = loaded;
        let old = r.windows[0].clone();
        let new = Window {
            scope: "Gemini Models".into(),
            label: "5 h".into(),
            remaining_percent: Some(60.0),
            resets_at_ms: Some(reset),
        };
        r.record_history(&old, r.read_at_ms, &new, AT);
        r.windows[0] = new;
        r.read_at_ms = Some(AT);
        r.save(dir.path(), "agy").unwrap();
        let reloaded = Record::load(dir.path(), "agy").unwrap();
        let p = reloaded.provider("agy", "test", AT);
        assert_eq!(p.short_window_state(AT), Some(ShortState::Tight));
    }

    #[test]
    fn merge_claude_dense_readings_detect_burst_even_after_long_idle() {
        let reset_s = (AT + 2 * 3_600_000) / 1000; // 40% of 5 h remaining at AT
        let week_reset_s = (AT + 3 * 86_400_000) / 1000;
        let event = |rem_pct: f64| {
            claude(&json!({"unifiedWindows": {
                "five_hour": {"utilization": (100.0 - rem_pct) / 100.0, "resetsAt": reset_s},
                "seven_day": {"utilization": 0.15, "resetsAt": week_reset_s}
            }}))
        };
        for idle in [false, true] {
            for step_s in [5_u64, 20, 60] {
                let mut rec = Record::default();
                let start = AT - 5 * 60_000;
                if idle {
                    // Long idle at 90% before the 5-minute burst.
                    rec.merge_claude(event(90.0), start - 60 * 60_000);
                    rec.merge_claude(event(90.0), start - 20 * 60_000);
                    rec.merge_claude(event(90.0), start - 2 * 60_000);
                }
                let steps = 300 / step_s;
                for k in 0..=steps {
                    let t = start + k * step_s * 1000;
                    let rem = 78.0 - 18.0 * (k * step_s) as f64 / 300.0;
                    rec.merge_claude(event(rem), t);
                }
                let p = rec.provider("claude", "rate_limit_event", AT);
                assert_eq!(
                    p.short_window_state(AT),
                    Some(ShortState::Tight),
                    "idle={idle}, step={step_s}s"
                );
            }
        }
    }

    #[test]
    fn small_wobble_is_not_tight_and_burst_recovers_once_stable() {
        let week_reset_s = (AT + 3 * 86_400_000) / 1000;
        let ev = |rem_pct: f64, r_s: u64| {
            claude(&json!({"unifiedWindows": {
                "five_hour": {"utilization": (100.0 - rem_pct) / 100.0, "resetsAt": r_s},
                "seven_day": {"utilization": 0.15, "resetsAt": week_reset_s}
            }}))
        };
        // Wobble 21.4 -> 21.0 -> 21.4% (1 min apart, 55 min left): stays ok throughout.
        let reset_s = (AT + 55 * 60_000) / 1000;
        let mut rec = Record::default();
        rec.merge_claude(ev(21.4, reset_s), AT - 2 * 60_000);
        rec.merge_claude(ev(21.0, reset_s), AT - 60_000);
        assert_eq!(
            rec.clone()
                .provider("claude", "rate_limit_event", AT - 60_000)
                .short_window_state(AT - 60_000),
            Some(ShortState::Ok)
        );
        rec.merge_claude(ev(21.4, reset_s), AT);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Ok)
        );

        // Real-world regression (Point 4): Claude at 53% with 30% time left (90 min, h=+23)
        // after a short 2-pt drop (55 -> 53% in 1 min) MUST stay ok, never false tight.
        let claude_30_reset_s = (AT + 90 * 60_000) / 1000;
        let mut rec = Record::default();
        rec.merge_claude(ev(55.0, claude_30_reset_s), AT - 60_000);
        rec.merge_claude(ev(53.0, claude_30_reset_s), AT);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Ok)
        );

        // Short 2-3 pt drops while h >= 0 (40% time left, 60-65% remaining) also stay ok.
        let surplus_reset_s = (AT + 2 * 3_600_000) / 1000;
        let mut rec = Record::default();
        rec.merge_claude(ev(65.1, surplus_reset_s), AT - 60_000);
        rec.merge_claude(ev(63.1, surplus_reset_s), AT);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Ok)
        );

        // Sustained burn while h >= 0 (>= 5 min, >= 10 pts) triggers tight, and clears
        // immediately on a newer flat reading that no longer confirms the burn.
        let mut rec = Record::default();
        for (min_ago, rem) in [
            (5, 78.0),
            (4, 74.0),
            (3, 70.0),
            (2, 66.0),
            (1, 63.0),
            (0, 60.0),
        ] {
            rec.merge_claude(ev(rem, surplus_reset_s), AT - min_ago * 60_000);
        }
        assert_eq!(
            rec.clone()
                .provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Tight)
        );
        rec.merge_claude(ev(59.5, surplus_reset_s), AT + 60_000);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT + 60_000)
                .short_window_state(AT + 60_000),
            Some(ShortState::Ok)
        );

        // Start of a 5 h window (h < 0): 97 -> 94% in 1 min must NOT trigger tight,
        // so Claude remains an eligible alternative for behind Codex.
        let fresh_reset_s = (AT + 297 * 60_000) / 1000;
        let mut rec = Record::default();
        rec.merge_claude(ev(97.0, fresh_reset_s), AT - 60_000);
        rec.merge_claude(ev(94.0, fresh_reset_s), AT);
        let claude_fresh = rec.provider("claude", "rate_limit_event", AT);
        assert_eq!(claude_fresh.short_window_state(AT), Some(ShortState::Ok));
        let codex_behind = reading("codex", AT, &[("primary", WEEK, 75.0, Some(146))]);
        assert!(codex_behind.is_behind(AT));
        assert_eq!(
            behind_alternatives(
                &[codex_behind, claude_fresh],
                &reading("codex", AT, &[]),
                AT,
                |_| true
            )
            .into_iter()
            .map(|(p, _)| p.label())
            .collect::<Vec<_>>(),
            ["claude"]
        );

        // Above 50% remaining, a 3-point drop even over 5 minutes stays ok (threshold is 5 pts).
        let deficit_reset_s = (AT + 4 * 3_600_000) / 1000;
        let mut rec = Record::default();
        rec.merge_claude(ev(58.0, deficit_reset_s), AT - 5 * 60_000);
        rec.merge_claude(ev(55.0, deficit_reset_s), AT);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Ok)
        );

        // Above 50% remaining with h < 0, a 2-min drop (63 -> 61.5 -> 60%) stays ok,
        // while sustained 5-min burn (67.5 -> ... -> 60%) triggers tight and clears once steady.
        let mut rec = Record::default();
        rec.merge_claude(ev(63.0, deficit_reset_s), AT - 2 * 60_000);
        rec.merge_claude(ev(61.5, deficit_reset_s), AT - 60_000);
        rec.merge_claude(ev(60.0, deficit_reset_s), AT);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Ok)
        );

        let mut rec = Record::default();
        for (min_ago, rem) in [
            (5, 67.5),
            (4, 66.0),
            (3, 64.5),
            (2, 63.0),
            (1, 61.5),
            (0, 60.0),
        ] {
            rec.merge_claude(ev(rem, deficit_reset_s), AT - min_ago * 60_000);
        }
        assert_eq!(
            rec.clone()
                .provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Tight)
        );
        rec.merge_claude(ev(59.5, deficit_reset_s), AT + 60_000);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT + 60_000)
                .short_window_state(AT + 60_000),
            Some(ShortState::Ok)
        );

        // Exact 5.0-point sustained boundary with f64-imprecise decimals: 60.1 -> 55.1% in 5 min.
        let mut rec = Record::default();
        rec.merge_claude(ev(60.1, deficit_reset_s), AT - 5 * 60_000);
        rec.merge_claude(ev(55.1, deficit_reset_s), AT);
        assert_eq!(
            rec.provider("claude", "rate_limit_event", AT)
                .short_window_state(AT),
            Some(ShortState::Tight)
        );
    }

    #[test]
    fn tight_alert_fires_again_when_reset_shifts_outside_jitter() {
        let mut events = Events::default();
        let make = |reset_ms: u64| {
            Record {
                windows: vec![Window {
                    scope: "five_hour".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(40.0),
                    resets_at_ms: Some(reset_ms),
                }],
                read_at_ms: Some(AT),
                ..Default::default()
            }
            .provider("claude", "test", AT)
        };
        // 16:00 (2 h after AT) -> first tight alert.
        let r1600 = AT + 2 * 3_600_000;
        let p1 = make(r1600);
        assert!(alert_tight(&mut events, &p1, &p1.windows[0], AT, &[]));
        assert_eq!(events.pending.len(), 1);
        // Minor jitter (+30 s) stays deduplicated.
        let p_jitter = make(r1600 + 30_000);
        assert!(!alert_tight(
            &mut events,
            &p_jitter,
            &p_jitter.windows[0],
            AT + 10_000,
            &[]
        ));
        assert_eq!(events.pending.len(), 1);
        // Reset shifted to 17:10 (+70 min, outside same_reset tolerance) -> new window, new alert.
        let r1710 = r1600 + 70 * 60_000;
        let p2 = make(r1710);
        assert!(alert_tight(
            &mut events,
            &p2,
            &p2.windows[0],
            AT + 20_000,
            &[]
        ));
        assert_eq!(events.pending.len(), 2);
        assert_eq!(events.pending[1].event.code, "quota_tight");
        assert!(events.pending[1].notified);
        // Same 17:10 window does not fire a third time.
        assert!(!alert_tight(
            &mut events,
            &p2,
            &p2.windows[0],
            AT + 30_000,
            &[]
        ));
        assert_eq!(events.pending.len(), 2);
    }

    #[test]
    fn history_keeps_short_windows_only_and_never_exceeds_max_bytes() {
        let dir = tempfile::tempdir().unwrap();
        // Long windows never accumulate history; short windows do.
        let mut rec = Record::default();
        let short_reset = (AT + 2 * 3_600_000) / 1000;
        let week_reset = (AT + 3 * 86_400_000) / 1000;
        let ev = |s_used: f64, w_used: f64| {
            claude(&json!({"unifiedWindows": {
                "five_hour": {"utilization": s_used, "resetsAt": short_reset},
                "seven_day": {"utilization": w_used, "resetsAt": week_reset}
            }}))
        };
        rec.merge_claude(ev(0.20, 0.10), AT - 2 * 60_000);
        rec.merge_claude(ev(0.25, 0.12), AT - 60_000);
        rec.merge_claude(ev(0.30, 0.14), AT);
        assert!(rec.history.contains_key("five_hour:5 h"));
        assert!(!rec.history.contains_key("seven_day:7 dni"));

        // Worst-case 256 max-length short windows with 48 readings each still save <= MAX_BYTES
        // and load back cleanly.
        let mut huge = Record {
            attempted_at_ms: AT,
            read_at_ms: Some(AT),
            ..Default::default()
        };
        let end = AT + 2 * 3_600_000;
        for i in 0..MAX_WINDOWS {
            let scope = format!("pool-{i:03}-{}", "x".repeat(71));
            assert_eq!(scope.len(), 80);
            let w = Window {
                scope: scope.clone(),
                label: "5 h".into(),
                remaining_percent: Some(50.0),
                resets_at_ms: Some(end),
            };
            let list: Vec<Reading> = (0..MAX_HISTORY)
                .map(|k| Reading {
                    remaining_percent: 90.0 - k as f64 * 0.5,
                    at_ms: AT - (MAX_HISTORY - k) as u64 * HISTORY_STEP_MS,
                    resets_at_ms: Some(end),
                })
                .collect();
            huge.history.insert(w.key(), list);
            huge.windows.push(w);
        }
        huge.save(dir.path(), "agy").unwrap();
        let size = std::fs::metadata(dir.path().join("agy.json"))
            .unwrap()
            .len() as usize;
        assert!(size <= MAX_BYTES, "saved {size} > {MAX_BYTES}");
        let loaded = Record::load(dir.path(), "agy").unwrap();
        assert_eq!(loaded.windows.len(), MAX_WINDOWS);
        assert!(!loaded.history.is_empty());
    }

    #[test]
    fn spare_uses_each_windows_own_read_time_not_the_oldest() {
        let mut rec = Record::default();
        // Weekly reading from 180 min ago; fresh 5 h reading at 15% with 10 min left.
        rec.merge_claude(
            claude(&json!({"unifiedWindows": {
                "seven_day": {"utilization": 0.40, "resetsAt": (AT + 3 * 86_400_000) / 1000}
            }})),
            AT - 180 * 60_000,
        );
        rec.merge_claude(
            claude(&json!({"unifiedWindows": {
                "five_hour": {"utilization": 0.85, "resetsAt": (AT + 10 * 60_000) / 1000}
            }})),
            AT,
        );
        let p = rec.provider("claude", "rate_limit_event", AT);
        assert!(p.status == Status::Stale);
        assert!(low(&p, AT).is_none());
        assert_eq!(p.short_window_state(AT), Some(ShortState::Ok));
        assert!(p.spare(AT).is_some());
        assert_eq!(names(&[p]), ["claude"]);
    }

    #[test]
    fn a_renewed_window_does_not_hide_the_older_weekly_reading() {
        let p = older_claude(0.12);
        assert!(p.status == Status::Stale);
        assert_eq!(p.windows.len(), 1);
        assert_eq!(p.windows[0].scope, "seven_day");
        assert!(low(&p, AT).is_none());
        let row = p.summary(AT);
        assert_eq!(row["status"], "stale");
        assert_eq!(row["window"], "7 dni");
        assert_eq!(row["remaining_percent"], 88.0);
        assert_eq!(row["age_s"], AGE / 1000);
    }

    #[test]
    fn an_older_claude_reading_is_offered_as_an_estimate() {
        let mut all = vec![fresh_codex(27), older_claude(0.12)];
        assert_eq!(names(&all), ["claude", "codex"]);
        let installed = alternatives(&all, AT, |b| b != "claude");
        assert_eq!(installed.len(), 1);
        assert_eq!(all[0].mention(AT), "codex");
        assert_eq!(all[1].mention(AT), "claude (szacunek sprzed 40 min)");
        let low_codex = fresh_codex(95);
        let mut events = Events::default();
        let w = low(&low_codex, AT).unwrap();
        assert!(alert(&mut events, &low_codex, w, AT, &[all[1].mention(AT)]));
        let summary = &events.pending[0].event.summary;
        assert!(
            summary.ends_with("Do wyboru: claude (szacunek sprzed 40 min)"),
            "{summary}"
        );
        // A failed refresh of an actively read provider is not an estimate.
        all[0].status = Status::Stale;
        assert_eq!(names(&all), ["claude"]);
    }

    #[test]
    fn missing_claude_measurements_are_never_offered_as_full() {
        let never = Record::default().provider("claude", "rate_limit_event", AT);
        assert!(never.status == Status::Unknown);
        assert_eq!(never.summary(AT), json!({"status":"unknown"}));
        let mut record = Record::default();
        record.merge_claude(
            claude(&json!({"unifiedWindows":{
                "five_hour":{"utilization":0.1,"resetsAt":AT/1000-600},
                "seven_day":{"utilization":0.1}
            }})),
            AT - 8 * 86_400_000,
        );
        let expired = record.provider("claude", "rate_limit_event", AT);
        let row = expired.summary(AT);
        assert_eq!(row["status"], "unknown");
        assert!(row["remaining_percent"].is_null());
        assert!(names(&[never, expired]).is_empty());
    }

    #[test]
    fn a_low_older_claude_reading_still_warns() {
        let p = older_claude(0.95);
        let w = low(&p, AT).unwrap();
        assert_eq!(w.scope, "seven_day");
        assert_eq!(p.summary(AT)["status"], "low");
        assert!(alert(&mut Events::default(), &p, w, AT, &[]));
        assert!(names(&[p]).is_empty());
        // An older sibling must not silence a fresh shortage without a deadline.
        let mut record = Record::default();
        let old = json!({"unifiedWindows":{"seven_day":{"utilization":0.12}}});
        record.merge_claude(claude(&old), AT - AGE);
        let new = json!({"unifiedWindows":{"five_hour":{"utilization":0.95}}});
        record.merge_claude(claude(&new), AT);
        let p = record.provider("claude", "rate_limit_event", AT);
        assert_eq!(low(&p, AT).unwrap().scope, "five_hour");
    }

    #[test]
    fn an_old_unnamed_claude_limit_does_not_make_regular_windows_stale() {
        let mut record = Record::default();
        let old = json!({"rateLimitType":"other","status":"allowed","utilization":0.4});
        record.merge_claude(claude(&old), AT - AGE);
        let new = json!({"unifiedWindows":{
            "five_hour":{"utilization":0.2},"seven_day":{"utilization":0.12}}});
        record.merge_claude(claude(&new), AT);
        let p = record.provider("claude", "rate_limit_event", AT);
        assert!(p.status == Status::Ok);
        assert_eq!(p.windows.len(), 2);
        assert_eq!(p.read_at_ms, Some(AT));
    }

    fn usage_sample() -> Value {
        json!({
            "five_hour":{"utilization":9.0,"resets_at":"2026-12-28T02:20:00.123456+00:00"},
            "seven_day":{"utilization":13,"resets_at":"2027-01-01T19:00:00+00:00"},
            "seven_day_fable":{"utilization":100,"resets_at":"2027-01-01T19:00:00+00:00"},
            "limits":[{"kind":"model","utilization":100,"account":"PRIVATE"}]
        })
    }

    fn usage_record(data: &Value) -> Record {
        Record {
            windows: usage(data, AT).unwrap(),
            read_at_ms: Some(AT),
            ..Default::default()
        }
    }

    #[test]
    fn usage_is_a_used_percentage_and_ignores_limits_of_single_models() {
        let record = usage_record(&usage_sample());
        assert_eq!(record.windows.len(), 2);
        assert_eq!(record.windows[0].remaining_percent, Some(91.0));
        assert_eq!(record.windows[0].resets_at_ms, Some(1_798_424_400_123));
        assert_eq!(record.windows[1].remaining_percent, Some(87.0));
        let p = record.provider("claude", "test", AT);
        assert!(p.status == Status::Ok);
        assert!(low(&p, AT).is_none());
        assert_eq!(p.spare(AT), Some(87.0));
        for (path, value) in [
            ("/five_hour/utilization", json!("9")),
            ("/five_hour/utilization", json!(-1)),
            ("/seven_day/resets_at", json!("soon")),
            ("/seven_day/resets_at", json!(1_798_830_000)),
        ] {
            let mut data = usage_sample();
            *data.pointer_mut(path).unwrap() = value;
            assert!(usage(&data, AT).is_none(), "{path}: {data}");
        }
        let mut data = usage_sample();
        data["five_hour"] = Value::Null;
        data["seven_day"]["utilization"] = json!(104);
        let windows = usage(&data, AT).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].remaining_percent, Some(0.0));
        data["seven_day"] = Value::Null;
        assert!(usage(&data, AT).is_none());
        assert!(usage(&json!([]), AT).is_none());
    }

    #[test]
    fn a_login_is_checked_before_it_reaches_curl() {
        let login = |token: Value, expires: Value| {
            let data = json!({"claudeAiOauth":{"accessToken":token,"expiresAt":expires}});
            super::token(data.to_string().as_bytes(), AT)
        };
        assert_eq!(login(json!("sk-a_1.b"), json!(AT + 1)).unwrap(), "sk-a_1.b");
        assert_eq!(login(json!("sk"), json!(AT)), Err(Reason::Expired));
        assert_eq!(login(Value::Null, Value::Null), Err(Reason::NoLogin));
        for bad in [
            "",
            "a\"b",
            "a\\b",
            "a\nb",
            "a b",
            "ą",
            "a\rurl=evil",
            "a#b",
            "a\0b",
            &"a".repeat(4097),
        ] {
            assert_eq!(
                login(json!(bad), Value::Null),
                Err(Reason::InvalidFormat),
                "invalid token accepted"
            );
        }
        assert_eq!(super::token(b"sk-CANARY", AT), Err(Reason::InvalidFormat));
    }

    // Stand-ins for the system tools. Production code has fixed paths.
    struct Fixture {
        dir: tempfile::TempDir,
        access: Access,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = |name: &str| dir.path().join(name);
            std::fs::create_dir(path("cache")).unwrap();
            let access = Access {
                installed: true,
                file: Some(path("login")),
                lookup: None,
                curl: path("curl"),
            };
            let fixture = Self { dir, access };
            fixture.script(
                "curl",
                r#"echo "$*" >> "$0.args"; /usr/bin/env > "$0.env"; /bin/cat > "$0.in"; /bin/cat "$0.out""#,
            );
            fixture
        }

        fn keychain(&mut self, once: bool) {
            let dir = self.dir.path().to_owned();
            self.access.lookup = Some(Box::new(move |interactive, _| {
                let mut calls = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("lookups"))
                    .unwrap();
                writeln!(calls, "{interactive}").unwrap();
                for (name, reason) in [
                    ("missing", Reason::NoLogin),
                    ("slow", Reason::Timeout),
                    ("locked", Reason::Failed),
                ] {
                    if dir.join(name).exists() {
                        return Err(reason);
                    }
                }
                if once && !interactive {
                    return Err(Reason::Consent);
                }
                std::fs::read(dir.join("security.out")).map_err(|_| Reason::Consent)
            }));
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn script(&self, name: &str, body: &str) {
            use std::os::unix::fs::PermissionsExt;
            let path = self.path(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.path(name), text).unwrap();
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.path(name)).unwrap_or_default()
        }

        fn login(expires: u64) -> String {
            json!({"claudeAiOauth":{"accessToken":"sk-CANARY","refreshToken":"CANARY",
                "expiresAt":expires}})
            .to_string()
        }

        // Dates of a live request are relative to the real clock.
        fn reply(status: &str) -> String {
            let body = json!({
                "five_hour":{"utilization":9,"resets_at":"2100-01-01T00:00:00Z"},
                "seven_day":{"utilization":13,"resets_at":"2100-01-01T00:00:00Z"},
                "limits":[{"utilization":100,"account":"PRIVATE"}]});
            format!("{body}\n{status}")
        }

        fn update(&self, manual: bool) -> Record {
            let budget = Budget {
                deadline: Instant::now() + Duration::from_secs(20),
                parent: None,
            };
            let cache = self.path("cache");
            update(&cache, USAGE, manual, INTERVAL_MS, budget, |_| {
                let result = claude_usage(&cache, &self.access, manual, budget);
                if let Err(error) = &result {
                    assert!(!format!("{error:?} {error:#}").contains("CANARY"));
                }
                result
            })
            .unwrap();
            for entry in std::fs::read_dir(&cache).unwrap() {
                let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
                assert!(!text.contains("CANARY") && !text.contains("PRIVATE"));
            }
            Record::load(&cache, USAGE).unwrap()
        }

        // Let the next update start at once, but keep everything else.
        fn rewind(&self) {
            let cache = self.path("cache");
            let mut record = Record::load(&cache, USAGE).unwrap();
            record.attempted_at_ms = 1;
            record.save(&cache, USAGE).unwrap();
        }
    }

    #[test]
    fn the_token_reaches_curl_only_through_stdin() {
        let f = Fixture::new();
        f.write("login", &Fixture::login(now() + 3_600_000));
        f.write("curl.out", &Fixture::reply("200"));
        for _ in 0..2 {
            let record = f.update(false);
            assert!(record.failure.is_none());
            assert_eq!(record.windows.len(), 2);
            assert_eq!(record.windows[0].remaining_percent, Some(91.0));
            assert_eq!(record.windows[1].remaining_percent, Some(87.0));
        }
        // The second reading is throttled.
        assert_eq!(f.read("curl.args"), "-q --config -\n");
        assert!(!f.read("curl.env").contains("CANARY"));
        let config = f.read("curl.in");
        for line in [
            "url = \"https://api.anthropic.com/api/oauth/usage\"",
            "proto = \"=https\"",
            "header = \"Authorization: Bearer sk-CANARY\"",
            "header = \"anthropic-beta: oauth-2025-04-20\"",
            concat!("user-agent = \"parley/", env!("CARGO_PKG_VERSION"), "\""),
            "write-out = \"\\n%{http_code}\"",
        ] {
            assert!(config.lines().any(|l| l == line), "missing {line}");
        }
        assert!(!config.contains("location") && !config.contains("refresh"));
        assert_eq!(f.read("login").matches("CANARY").count(), 2);
        assert!(f.read("lookups").is_empty());
    }

    #[test]
    fn failed_requests_keep_the_last_reading() {
        let f = Fixture::new();
        f.write("login", &Fixture::login(now() + 3_600_000));
        f.write("curl.out", &Fixture::reply("200"));
        let good = f.update(false);
        for (reply, reason) in [
            (Fixture::reply("401"), Reason::Expired),
            (Fixture::reply("403"), Reason::Rejected),
            (Fixture::reply("302"), Reason::Rejected),
            ("PRIVATE\n200".into(), Reason::InvalidFormat),
            ("{}\n200".into(), Reason::InvalidFormat),
            (String::new(), Reason::InvalidFormat),
            (Fixture::reply("429"), Reason::RateLimited),
        ] {
            f.rewind();
            f.write("curl.out", &reply);
            let record = f.update(false);
            assert_eq!(record.failure, Some(reason), "{reply}");
            assert_eq!(record.read_at_ms, good.read_at_ms);
            assert_eq!(record.windows[0].remaining_percent, Some(91.0));
        }
        let mut record = f.update(false);
        assert!(record.waiting(record.attempted_at_ms + INTERVAL_MS));
        assert!(!record.waiting(record.attempted_at_ms + BACKOFF_MS));
        record.failure = Some(Reason::Expired);
        assert!(!record.waiting(record.attempted_at_ms + INTERVAL_MS));
    }

    #[test]
    fn an_expired_login_is_neither_sent_nor_renewed() {
        let f = Fixture::new();
        let login = Fixture::login(now() - 1);
        f.write("login", &login);
        assert_eq!(f.update(false).failure, Some(Reason::Expired));
        assert!(f.read("curl.args").is_empty());
        assert_eq!(f.read("login"), login);
        f.rewind();
        std::fs::remove_file(f.path("login")).unwrap();
        assert_eq!(f.update(false).failure, Some(Reason::NoLogin));
        assert!(f.read("curl.args").is_empty());
    }

    #[test]
    fn the_keychain_is_read_in_the_background_only_after_consent() {
        let mut f = Fixture::new();
        f.keychain(false);
        f.write("curl.out", &Fixture::reply("200"));
        f.write("security.out", &Fixture::login(now() + 3_600_000));
        let marker = f.path("cache").join(CONSENT);
        assert_eq!(f.update(false).failure, Some(Reason::Consent));
        assert!(f.read("lookups").is_empty());
        assert!(f.read("curl.args").is_empty() && !marker.exists());
        // The manual command does not wait for the next interval.
        assert!(f.update(true).failure.is_none());
        assert_eq!(std::fs::read(&marker).unwrap(), b"");
        assert_eq!(f.read("lookups"), "true\nfalse\n");
        f.rewind();
        assert!(f.update(false).failure.is_none());
        // Revoked access is tried once and then waits for the user again.
        f.rewind();
        std::fs::remove_file(f.path("security.out")).unwrap();
        assert_eq!(f.update(false).failure, Some(Reason::Consent));
        assert!(!marker.exists());
        let calls = f.read("lookups").lines().count();
        f.rewind();
        assert_eq!(f.update(false).failure, Some(Reason::Consent));
        assert_eq!(f.read("lookups").lines().count(), calls);
        // A refused manual read does not count as consent.
        assert_eq!(f.update(true).failure, Some(Reason::Consent));
        assert!(!marker.exists());
        f.rewind();
        f.write("missing", "");
        assert_eq!(f.update(true).failure, Some(Reason::NoLogin));
    }

    #[test]
    fn access_granted_only_once_is_not_consent_for_the_background() {
        let mut f = Fixture::new();
        f.keychain(true);
        f.write("curl.out", &Fixture::reply("200"));
        f.write("security.out", &Fixture::login(now() + 3_600_000));
        assert!(f.update(true).failure.is_none());
        assert!(!f.path("cache").join(CONSENT).exists());
    }

    #[test]
    fn consent_is_saved_even_when_the_login_expired() {
        for once in [false, true] {
            let mut f = Fixture::new();
            f.keychain(once);
            f.write("security.out", &Fixture::login(now() - 1));
            let marker = f.path("cache").join(CONSENT);
            if once {
                // A one-time grant also withdraws an earlier consent.
                journal::open(&marker, true).unwrap();
            }
            assert_eq!(f.update(true).failure, Some(Reason::Expired));
            assert_eq!(marker.exists(), !once);
            assert_eq!(f.read("lookups"), "true\nfalse\n");
            assert!(f.read("curl.args").is_empty());
        }
    }

    #[test]
    fn only_a_refusal_withdraws_consent() {
        let mut f = Fixture::new();
        f.keychain(false);
        let marker = f.path("cache").join(CONSENT);
        journal::open(&marker, true).unwrap();
        for (name, reason) in [
            ("missing", Reason::NoLogin),
            ("slow", Reason::Timeout),
            ("locked", Reason::Failed),
        ] {
            f.write(name, "");
            for manual in [false, true] {
                assert_eq!(f.update(manual).failure, Some(reason));
                assert!(marker.exists(), "{name}, manual: {manual}");
                f.rewind();
            }
            std::fs::remove_file(f.path(name)).unwrap();
        }
        // Without security.out the stand-in refuses access.
        assert_eq!(f.update(false).failure, Some(Reason::Consent));
        assert!(!marker.exists());
    }

    #[test]
    fn missing_curl_is_not_reported_as_missing_claude() {
        let f = Fixture::new();
        f.write("login", &Fixture::login(now() + 3_600_000));
        std::fs::remove_file(f.path("curl")).unwrap();
        let reason = f.update(false).failure.unwrap();
        assert_eq!(reason, Reason::NoCurl);
        assert!(reason.message().contains("/usr/bin/curl"));
    }

    #[test]
    fn a_login_left_by_a_removed_claude_is_not_used() {
        let mut f = Fixture::new();
        f.keychain(false);
        f.access.installed = false;
        f.write("login", &Fixture::login(now() + 3_600_000));
        f.write("security.out", &Fixture::login(now() + 3_600_000));
        let marker = f.path("cache").join(CONSENT);
        journal::open(&marker, true).unwrap();
        for manual in [false, true] {
            assert_eq!(f.update(manual).failure, Some(Reason::NotInstalled));
            f.rewind();
        }
        assert!(f.read("lookups").is_empty() && f.read("curl.args").is_empty());
        assert!(marker.exists());
    }

    #[test]
    fn a_model_rejection_does_not_exhaust_claude() {
        let mut info = json!({"status":"rejected","rateLimitType":"seven_day_opus"});
        assert!(claude(&info).is_empty());
        info["unifiedWindows"] = json!({"seven_day":{"utilization":0.12},
            "seven_day_opus":{"utilization":1.0}});
        let mut r = Record::default();
        r.merge_claude(claude(&info), AT);
        let p = r.provider("claude", "test", AT);
        assert_eq!(p.spare(AT), Some(88.0));
        assert!(low(&p, AT).is_none());
    }

    #[test]
    fn a_reset_leaves_a_fresh_weekly_reading_available() {
        let mut r = Record::default();
        r.merge_claude(
            claude(&json!({"unifiedWindows":{
                "five_hour":{"utilization":1.0,"resetsAt":AT/1000-1},
                "seven_day":{"utilization":0.13}
            }})),
            AT - 60_000,
        );
        let p = r.provider("claude", "test", AT);
        assert!(p.status == Status::Ok);
        assert_eq!(p.summary(AT)["status"], "ok");
        assert_eq!(p.summary(AT)["window"], "7 dni");
        assert_eq!(p.spare(AT), Some(87.0));
        assert_eq!(names(&[p]), ["claude"]);
    }

    #[test]
    fn a_partial_api_update_keeps_the_weekly_reading_and_its_age() {
        let f = Fixture::new();
        f.write("login", &Fixture::login(now() + 3_600_000));
        f.write("curl.out", &Fixture::reply("200"));
        let original = f.update(false);
        f.rewind();
        f.write("curl.out", "{\"five_hour\":{\"utilization\":25}}\n200");
        let next = f.update(false);
        assert_eq!(next.observed["seven_day"], original.read_at_ms.unwrap());
        let mut r = Record::default();
        assert!(r.combine(next));
        assert_eq!(r.observed["seven_day"], original.read_at_ms.unwrap());
        assert_eq!(r.windows.len(), 2);
    }

    #[test]
    fn a_direct_reading_never_replaces_a_newer_event() {
        let events = |at| {
            let mut record = Record::default();
            let info = json!({"unifiedWindows":{
                "five_hour":{"utilization":0.95,"resetsAt":1_798_424_400}}});
            record.merge_claude(claude(&info), at);
            record
        };
        let later = AT + 60_000;
        for (event_at, expected) in [(later, 5.0), (AT - AGE, 91.0)] {
            let mut record = events(event_at);
            assert!(record.combine(usage_record(&usage_sample())));
            let p = record.provider("claude", "test", later);
            assert!(p.status == Status::Ok);
            assert_eq!(p.read_at_ms, Some(AT));
            let left = |scope: &str| {
                let w = p.windows.iter().find(|w| w.scope == scope).unwrap();
                w.remaining_percent.unwrap()
            };
            assert_eq!(left("five_hour"), expected);
            assert_eq!(left("seven_day"), 87.0);
        }
        // A failed first request leaves the events untouched.
        let mut record = events(AT);
        assert!(!record.combine(Record::default()));
        assert_eq!(record.windows.len(), 1);
    }

    #[test]
    fn behind_state_hysteresis_and_unreliable_readings() {
        const WEEK_MS: u64 = 7 * 24 * 3_600_000;
        let reset = AT + (WEEK_MS as f64 * 0.87).round() as u64; // 87% time left
        let make_rec = |left: f64, at: u64, res: u64, prev: Option<&Record>| -> Record {
            let mut r = prev.cloned().unwrap_or_default();
            r.windows = vec![Window {
                scope: "primary".into(),
                label: WEEK.into(),
                remaining_percent: Some(left),
                resets_at_ms: Some(res),
            }];
            r.read_at_ms = Some(at);
            r.update_behind("codex", at);
            r
        };
        // -4 does not enter behind (83% left at 87% time left -> headroom -4).
        let r0 = make_rec(83.0, AT, reset, None);
        let p0 = r0.clone().provider("codex", "test", AT);
        assert_eq!(p0.headroom(AT), Some(-4));
        assert!(!p0.is_behind(AT));
        assert_eq!(p0.summary(AT)["status"], "ok");

        // Exact scenario: Codex 75% at 87% time left -> headroom -12 -> enters behind.
        let r1 = make_rec(75.0, AT + 60_000, reset, Some(&r0));
        let p1 = r1.clone().provider("codex", "test", AT + 60_000);
        assert_eq!(p1.headroom(AT + 60_000), Some(-12));
        assert!(p1.is_behind(AT + 60_000));
        assert_eq!(p1.summary(AT + 60_000)["status"], "behind");

        // Hysteresis: recovers to -3 in same window -> stays behind.
        let r2 = make_rec(84.0, AT + 120_000, reset, Some(&r1));
        let p2 = r2.clone().provider("codex", "test", AT + 120_000);
        assert_eq!(p2.headroom(AT + 120_000), Some(-3));
        assert!(p2.is_behind(AT + 120_000));
        assert_eq!(p2.summary(AT + 120_000)["status"], "behind");

        // Reaches 0 -> exits behind.
        let r3 = make_rec(87.0, AT + 180_000, reset, Some(&r2));
        let p3 = r3.clone().provider("codex", "test", AT + 180_000);
        assert_eq!(p3.headroom(AT + 180_000), Some(0));
        assert!(!p3.is_behind(AT + 180_000));
        assert_eq!(p3.summary(AT + 180_000)["status"], "ok");

        // Drops back to -3 after exiting -> NOT behind (must hit <= -5 again).
        let r4 = make_rec(84.0, AT + 240_000, reset, Some(&r3));
        let p4 = r4.clone().provider("codex", "test", AT + 240_000);
        assert_eq!(p4.headroom(AT + 240_000), Some(-3));
        assert!(!p4.is_behind(AT + 240_000));
        assert_eq!(p4.summary(AT + 240_000)["status"], "ok");

        // Window reset clears behind even if new window starts at -3 (97% left at ~100% time left).
        let new_reset = reset + WEEK_MS;
        let r5 = make_rec(97.0, reset + 60_000, new_reset, Some(&r1));
        let p5 = r5.provider("codex", "test", reset + 60_000);
        assert_eq!(p5.headroom(reset + 60_000), Some(-3));
        assert!(!p5.is_behind(reset + 60_000));

        // Stale reading NEVER gives behind.
        let stale = r1
            .clone()
            .provider("codex", "test", AT + 60_000 + INTERVAL_MS);
        assert!(stale.status == Status::Stale);
        assert!(!stale.is_behind(AT + 60_000 + INTERVAL_MS));
        assert_eq!(stale.summary(AT + 60_000 + INTERVAL_MS)["status"], "stale");

        // Missing long window (headroom: null) NEVER gives behind.
        let short_only = reading("codex", AT, &[("primary", "5 h", 40.0, Some(4))]);
        assert_eq!(short_only.headroom(AT), None);
        assert!(!short_only.is_behind(AT));
    }

    #[test]
    fn evaluate_choices_orders_alternatives_respects_agy_pools_and_reason() {
        const WEEK_MS: u64 = 7 * 24 * 3_600_000;
        let mut reg = config::Registry::new();
        for b in ["codex", "claude", "agy"] {
            reg.insert(
                b.into(),
                serde_json::from_value(json!({"command": "/bin/sh"})).unwrap(),
            );
        }
        let mk_win = |scope: &str, label: &str, left: f64, frac: f64| Window {
            scope: scope.into(),
            label: label.into(),
            remaining_percent: Some(left),
            resets_at_ms: Some(AT + (WEEK_MS as f64 * frac).round() as u64),
        };
        let codex = Record {
            windows: vec![
                mk_win("primary", WEEK, 75.0, 0.87), // headroom -12
                Window {
                    scope: "short".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(90.0),
                    resets_at_ms: Some(AT + 3 * 3_600_000),
                },
            ],
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("codex", "test", AT);
        let claude_p = Record {
            windows: vec![
                mk_win("seven_day", WEEK, 70.0, 0.50), // headroom +20
                Window {
                    scope: "five_hour".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(90.0),
                    resets_at_ms: Some(AT + 3 * 3_600_000),
                },
            ],
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("claude", "test", AT);
        let agy_p = Record {
            windows: vec![
                mk_win("Gemini Models", WEEK, 90.0, 0.50), // headroom +40
                Window {
                    scope: "Gemini Models".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(95.0),
                    resets_at_ms: Some(AT + 3 * 3_600_000),
                },
                mk_win("Claude and GPT models", WEEK, 95.0, 0.45), // headroom +50, on_request!
            ],
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("agy", "test", AT);
        let providers = vec![codex.clone(), claude_p.clone(), agy_p.clone()];

        // Point 5: behind Codex (-12, 5h ok) NEVER precedes tight Claude (+20, 5h tight).
        let tight_claude_ok_week = Record {
            windows: vec![
                mk_win("seven_day", WEEK, 70.0, 0.50), // +20
                Window {
                    scope: "five_hour".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(40.0),
                    resets_at_ms: Some(AT + 4 * 3_600_000), // tight!
                },
            ],
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("claude", "test", AT);
        let alt_order: Vec<_> =
            alternatives(&[codex.clone(), tight_claude_ok_week.clone()], AT, |_| true)
                .into_iter()
                .map(|(p, _)| p.label())
                .collect();
        assert_eq!(alt_order, ["claude", "codex"]);
        // Event mention omits behind Codex when a non-behind alternative exists,
        // and marks it "(zużywany za szybko)" when it is the only alternative.
        let pool_set = [codex.clone(), tight_claude_ok_week.clone(), agy_p.clone()];
        let both = alternatives(&pool_set, AT, |_| true);
        let mentioned = mention_alternatives(&both, AT);
        assert!(
            mentioned.iter().all(|s| !s.contains("codex")),
            "{mentioned:?}"
        );
        let only_behind = alternatives(std::slice::from_ref(&codex), AT, |_| true);
        let mentioned_only = mention_alternatives(&only_behind, AT);
        assert_eq!(mentioned_only, ["codex (zużywany za szybko)"]);

        // Without quota_reason -> returns quota_choice with Gemini (+40) before Claude (+20),
        // excluding on_request Claude and GPT models (+50).
        let target = ChoiceTarget {
            agent: "worker",
            backend: "codex",
            model: Some("gpt-6"),
            reason: None,
        };
        let ChoiceOutcome::Choice(choice) = evaluate_choices(&[target], &providers, &reg, AT)
        else {
            panic!("expected quota_choice");
        };
        assert_eq!(choice["code"], "quota_choice");
        assert_eq!(choice["action_taken"], false);
        // Point 13: numbers appear once (in entries), not duplicated in message.
        assert!(!choice["message"].as_str().unwrap().contains("-12"));
        let entry = &choice["entries"][0];
        assert_eq!(entry["headroom"], -12);
        assert_eq!(entry["remaining_percent"], 75.0);
        let alts = entry["alternatives"].as_array().unwrap();
        assert_eq!(alts.len(), 2);
        assert_eq!(alts[0]["provider"], "agy (Gemini Models)");
        assert_eq!(alts[0]["headroom"], 40);
        assert_eq!(alts[1]["provider"], "claude");
        assert_eq!(alts[1]["headroom"], 20);

        // Whitespace-only reason still prompts.
        assert!(matches!(
            evaluate_choices(
                &[ChoiceTarget {
                    agent: "worker",
                    backend: "codex",
                    model: Some("gpt-6"),
                    reason: Some("   \n\t "),
                }],
                &providers,
                &reg,
                AT,
            ),
            ChoiceOutcome::Choice(_)
        ));

        // Any non-empty reason proceeds immediately with no notes.
        let ChoiceOutcome::Proceed { notes } = evaluate_choices(
            &[ChoiceTarget {
                agent: "worker",
                backend: "codex",
                model: Some("gpt-6"),
                reason: Some("lepiej zna ten moduł"),
            }],
            &providers,
            &reg,
            AT,
        ) else {
            panic!("expected proceed with reason");
        };
        assert!(notes.is_empty());

        // When no eligible alternative exists (Claude tight, Gemini behind, AGY Claude/GPT on_request),
        // proceeds with an informational note.
        let behind_gemini = Record {
            windows: vec![
                mk_win("Gemini Models", WEEK, 70.0, 0.85), // -15 behind
                mk_win("Claude and GPT models", WEEK, 95.0, 0.45), // on_request only
            ],
            read_at_ms: Some(AT),
            ..Default::default()
        }
        .provider("agy", "test", AT);
        let ChoiceOutcome::Proceed { notes } = evaluate_choices(
            &[ChoiceTarget {
                agent: "worker",
                backend: "codex",
                model: Some("gpt-6"),
                reason: None,
            }],
            &[codex, tight_claude_ok_week, behind_gemini],
            &reg,
            AT,
        ) else {
            panic!("expected proceed when no alternative");
        };
        assert_eq!(notes.len(), 1);
        assert!(notes[0].1.contains("headroom -12"), "{notes:?}");

        // Normalization strips control/bidi chars and caps at 200 chars.
        assert_eq!(
            normalize_reason(Some("  hello\u{202e}\n  world\t ")),
            Some("hello world".into())
        );
        let long = "ą".repeat(250);
        let clipped = normalize_reason(Some(&long)).unwrap();
        assert_eq!(clipped.chars().count(), MAX_QUOTA_REASON_CHARS);
        assert!(clipped.ends_with('…'));
    }
}

#[cfg(test)]
mod grok_quota {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const T0: u64 = 1_893_456_000_000; // 2030-01-01T00:00:00Z
    const WEEK_MS: u64 = 7 * 24 * 3_600_000;

    fn fixture_json() -> Value {
        json!({
            "status": "ok",
            "plan": "fixture",
            "period": null,
            "usedPercent": 42.25,
            "resetsAt": "2030-01-08T00:00:00Z",
            "payAsYouGo": {"mode": "disabled"},
            "partialFailure": null
        })
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn provider_from(window: Window, read_at: u64, at: u64, failure: Option<Reason>) -> Provider {
        let mut r = Record {
            attempted_at_ms: at,
            read_at_ms: Some(read_at),
            windows: vec![window],
            failure,
            ..Default::default()
        };
        r.update_behind("grok", read_at);
        r.provider("grok", "grok usage --json", at)
    }

    #[test]
    fn synthetic_fixture_weekly_timing_and_monthly_rollover() {
        assert_eq!(timestamp("2030-01-01T00:00:00Z"), Some(T0));
        let expected_reset = timestamp("2030-01-08T00:00:00Z").unwrap();
        let w = grok::parse(&fixture_json(), T0).unwrap();
        assert_eq!(w.scope, "plan");
        assert_eq!(w.label, "plan");
        assert_eq!(w.remaining_percent, Some(57.75));
        assert_eq!(w.resets_at_ms, Some(expected_reset));
        assert_eq!(w.duration_ms(), None);

        let p = provider_from(w.clone(), T0, T0, None);
        assert!(p.status == Status::Ok);
        assert!(p.grok_eligible(T0));
        assert_eq!(p.spare(T0), Some(57.75));
        assert_eq!(p.headroom(T0), None);
        assert_eq!(p.short_window_state(T0), None);
        assert!(!p.is_behind(T0));
        assert!(low(&p, T0).is_none());
        assert_eq!(p.summary(T0)["status"], "ok");
        assert_eq!(p.summary(T0)["headroom"], Value::Null);
        let serialized = serde_json::to_string(&p).unwrap();
        assert!(
            !serialized.contains("fixture")
                && !serialized.contains("payAsYouGo")
                && !serialized.contains("disabled")
        );

        // Weekly with usable timing supports headroom and behind-pace.
        let mut weekly_val = fixture_json();
        weekly_val["period"] = json!("weekly");
        weekly_val["usedPercent"] = json!(25.0);
        weekly_val["resetsAt"] = json!("2030-01-07T02:00:00Z"); // ~87% of week left
        let weekly_w = grok::parse(&weekly_val, T0).unwrap();
        assert_eq!(weekly_w.label, "7 dni");
        assert_eq!(weekly_w.duration_ms(), Some(WEEK_MS));
        let weekly_p = provider_from(weekly_w, T0, T0, None);
        assert!(weekly_p.headroom(T0).is_some_and(|h| h <= BEHIND_ENTER));
        assert!(weekly_p.is_behind(T0));
        assert_eq!(weekly_p.summary(T0)["status"], "behind");

        // Weekly with out-of-range reset (> 7 days + jitter) must not synthesize headroom or behind.
        let mut far_weekly = fixture_json();
        far_weekly["period"] = json!("weekly");
        far_weekly["usedPercent"] = json!(50.0);
        far_weekly["resetsAt"] = json!("2030-01-12T00:00:00Z"); // 11 days away
        let far_w = grok::parse(&far_weekly, T0).unwrap();
        assert_eq!(far_w.time_left(T0), None);
        let far_p = provider_from(far_w, T0, T0, None);
        assert_eq!(far_p.headroom(T0), None);
        assert!(!far_p.is_behind(T0));
        assert_eq!(far_p.pace(T0)[0]["headroom"], Value::Null);
        assert!(far_p.behind_latch.is_empty());

        // Monthly stays durationless (no invented 30-day cycle) and invalidates on rollover.
        let mut monthly_val = fixture_json();
        monthly_val["period"] = json!("monthly");
        monthly_val["resetsAt"] = json!("2030-02-01T00:00:00Z");
        let monthly_w = grok::parse(&monthly_val, T0).unwrap();
        assert_eq!(monthly_w.label, "miesiąc");
        assert_eq!(monthly_w.duration_ms(), None);
        let monthly_end = monthly_w.resets_at_ms.unwrap();
        let monthly_p = provider_from(monthly_w.clone(), T0, T0, None);
        assert_eq!(monthly_p.headroom(T0), None);
        assert!(!monthly_p.is_behind(T0));
        assert_eq!(monthly_p.spare(T0), Some(57.75));

        let rolled = provider_from(monthly_w, monthly_end - 60_000, monthly_end, None);
        assert!(rolled.status == Status::Stale);
        assert!(!rolled.grok_eligible(monthly_end));
        assert_eq!(rolled.windows[0].remaining_percent, None);
        assert_eq!(rolled.windows[0].resets_at_ms, None);
        assert!(low(&rolled, monthly_end).is_none());
        assert_eq!(rolled.spare(monthly_end), None);
        assert_eq!(rolled.summary(monthly_end)["status"], "unknown");

        // Unrecognized period stays durationless ("plan").
        let mut custom = fixture_json();
        custom["period"] = json!("quarterly");
        let custom_w = grok::parse(&custom, T0).unwrap();
        assert_eq!(custom_w.label, "plan");
        assert_eq!(custom_w.duration_ms(), None);
    }

    #[test]
    fn null_fields_status_only_partial_failure_and_malformed_values() {
        for status in [
            "managedByTeam",
            "apiKey",
            "modelEndpoint",
            "selfMetered",
            "noBillingData",
        ] {
            let err = grok::parse(&json!({"status": status}), T0).err().unwrap();
            let reason = Reason::classify(&err);
            assert_eq!(reason, Reason::GrokNoUsage, "{status}");
            assert!(!reason.message().contains("Claude"));
        }

        for missing in [
            json!({"status":"ok","usedPercent":null,"resetsAt":"2030-01-08T00:00:00Z"}),
            json!({"status":"ok","usedPercent":42.25,"resetsAt":null}),
            json!({"status":"ok"}),
        ] {
            let err = grok::parse(&missing, T0).err().unwrap();
            assert_eq!(Reason::classify(&err), Reason::GrokNoUsage, "{missing}");
        }

        for partial in [json!(true), json!("timeout"), json!({"part":"plan"})] {
            let mut v = fixture_json();
            v["partialFailure"] = partial;
            let err = grok::parse(&v, T0).err().unwrap();
            assert_eq!(Reason::classify(&err), Reason::Failed, "{v}");
        }

        for bad in [
            json!([]),
            json!(null),
            json!({}),
            json!({"status":"unexpected","usedPercent":10,"resetsAt":"2030-01-08T00:00:00Z"}),
            json!({"status":"ok","usedPercent":-0.1,"resetsAt":"2030-01-08T00:00:00Z"}),
            json!({"status":"ok","usedPercent":100.1,"resetsAt":"2030-01-08T00:00:00Z"}),
            json!({"status":"ok","usedPercent":"42","resetsAt":"2030-01-08T00:00:00Z"}),
            json!({"status":"ok","usedPercent":42,"resetsAt":"2030-01-01T00:00:00Z"}),
            json!({"status":"ok","usedPercent":42,"resetsAt":"2029-12-31T23:59:59Z"}),
            json!({"status":"ok","usedPercent":42,"resetsAt":"not-a-date"}),
            json!({"status":"ok","usedPercent":42,"resetsAt":1894060800}),
            json!({"status":"ok","period":7,"usedPercent":42,"resetsAt":"2030-01-08T00:00:00Z"}),
        ] {
            let err = grok::parse(&bad, T0).err().unwrap();
            assert_eq!(Reason::classify(&err), Reason::InvalidFormat, "{bad}");
        }
    }

    #[test]
    fn null_period_is_bound_to_the_confirmed_cycle_and_login() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path();
        let budget = Budget {
            deadline: Instant::now() + Duration::from_secs(8),
            parent: None,
        };
        let auth = cache.join("mock-profile");
        let probe = |period: Value, reset: &str, account: Option<&str>| {
            let mut data = fixture_json();
            data["period"] = period;
            data["resetsAt"] = json!(reset);
            if let Some(id) = account {
                data["accountId"] = json!(id);
            }
            let cli = script(cache, "grok", &format!("echo '{data}'"));
            update(cache, "grok", false, 0, budget, |record| {
                let sample = grok::run(&mut Command::new(cli), budget, || T0).unwrap();
                Ok(sample.merge(record, grok::profile(&auth)))
            })
            .unwrap();
            let saved = Record::load(cache, "grok").unwrap();
            assert!(!serde_json::to_string(&saved).unwrap().contains("PRIVATE"));
            saved.windows[0].label.clone()
        };
        let reset = "2030-01-08T00:00:00Z";
        let a = Some("PRIVATE-A");
        assert_eq!(probe(json!("weekly"), reset, a), "7 dni");
        assert_eq!(probe(Value::Null, "2030-01-08T00:01:00Z", a), "7 dni");
        // Drift is measured against the explicit reading, not the last null.
        assert_eq!(probe(Value::Null, "2030-01-08T00:01:01Z", a), "plan");
        probe(json!("weekly"), reset, a);
        assert_eq!(probe(Value::Null, reset, Some("PRIVATE-B")), "plan");
        probe(json!("monthly"), reset, a);
        assert_eq!(probe(Value::Null, reset, a), "miesiąc");
        assert_eq!(probe(Value::Null, "2030-02-08T00:00:00Z", a), "plan");
        probe(json!("weekly"), reset, None);
        assert_eq!(probe(Value::Null, reset, None), "plan");
        std::fs::write(&auth, "fixture").unwrap();
        probe(json!("weekly"), reset, None);
        assert_eq!(probe(Value::Null, reset, None), "7 dni");
        tempfile::NamedTempFile::new_in(cache)
            .unwrap()
            .persist(&auth)
            .unwrap();
        assert_eq!(probe(Value::Null, reset, None), "plan");
    }

    #[test]
    fn signed_out_stderr_never_leaks_and_mentions_grok_not_claude() {
        let dir = tempfile::tempdir().unwrap();
        let budget = Budget {
            deadline: Instant::now() + Duration::from_secs(5),
            parent: None,
        };
        let signed_out = script(
            dir.path(),
            "signed_out",
            "printf 'Error: Not logged in. SECRET_CANARY\\n' >&2\nexit 1",
        );
        let err = grok::run(&mut Command::new(&signed_out), budget, || T0)
            .err()
            .unwrap();
        let reason = Reason::classify(&err);
        assert_eq!(reason, Reason::GrokNoLogin);
        assert!(reason.message().contains("Grok") || reason.message().contains("grok"));
        assert!(!reason.message().contains("Claude"));
        assert!(!format!("{err:?} {err:#}").contains("SECRET_CANARY"));

        // Unrelated exit 1 with empty stdout stays generic Failed.
        let other = script(
            dir.path(),
            "other_err",
            "printf 'network unreachable\\n' >&2\nexit 1",
        );
        let err = grok::run(&mut Command::new(&other), budget, || T0)
            .err()
            .unwrap();
        assert_eq!(Reason::classify(&err), Reason::Failed);

        for (msg, expected) in [
            ("login service: network unreachable", Reason::Failed),
            ("login timed out after 401 ms", Reason::Failed),
            ("login failed after 429 ms", Reason::Failed),
            ("connection reset, try to sign in again", Reason::Failed),
            (
                "HTTP 429: too many requests during login",
                Reason::RateLimited,
            ),
            ("HTTP 401 Unauthorized", Reason::GrokNoLogin),
        ] {
            let cli = script(
                dir.path(),
                "diagnostic",
                &format!("echo '{msg}' >&2\nexit 1"),
            );
            let err = grok::run(&mut Command::new(cli), budget, || T0)
                .err()
                .unwrap();
            assert_eq!(Reason::classify(&err), expected, "{msg}");
        }

        // Exit 1 with non-empty stdout is not misclassified as signed-out.
        let noisy = script(
            dir.path(),
            "noisy",
            "printf '{\"status\":\"error\"}\\n'\nprintf 'not logged in\\n' >&2\nexit 1",
        );
        let err = grok::run(&mut Command::new(&noisy), budget, || T0)
            .err()
            .unwrap();
        assert_eq!(Reason::classify(&err), Reason::Failed);

        // Large stderr (> DIAGNOSTIC_BYTES) does not deadlock a successful read.
        let big_stderr = script(
            dir.path(),
            "big_stderr",
            &format!(
                "awk 'BEGIN {{ for (i=0; i<2000; i++) printf \"0123456789abcdef\" }}' >&2\nprintf '%s\\n' '{}'",
                fixture_json()
            ),
        );
        let sample = grok::run(&mut Command::new(&big_stderr), budget, || T0).unwrap();
        assert_eq!(sample.at, T0);
        assert_eq!(sample.window.remaining_percent, Some(57.75));
    }

    #[test]
    fn delayed_cold_success_timeout_and_parent_death() {
        let dir = tempfile::tempdir().unwrap();
        let delayed = script(
            dir.path(),
            "delayed",
            &format!("/bin/sleep 0.15\nprintf '%s\\n' '{}'", fixture_json()),
        );
        let ok_budget = Budget {
            deadline: Instant::now() + GROK_TIMEOUT,
            parent: Some(unsafe { libc::getppid() }),
        };
        let sample = grok::run(&mut Command::new(&delayed), ok_budget, || T0).unwrap();
        assert_eq!(sample.at, T0);
        assert_eq!(sample.window.remaining_percent, Some(57.75));

        // Timeout terminates both leader and grandchild in its process group.
        let pids_file = dir.path().join("hang.pids");
        let hang = script(
            dir.path(),
            "hang",
            &format!(
                "trap '' TERM INT HUP\n/bin/sleep 30 &\necho \"$$ $!\" > '{}'\nwait",
                pids_file.display()
            ),
        );
        let short_budget = Budget {
            deadline: Instant::now() + Duration::from_millis(250),
            parent: None,
        };
        let err = grok::run(&mut Command::new(&hang), short_budget, || T0)
            .err()
            .unwrap();
        assert_eq!(Reason::classify(&err), Reason::Timeout);
        if let Ok(text) = std::fs::read_to_string(&pids_file) {
            for pid in text.split_whitespace() {
                let pid = pid.parse::<i32>().unwrap();
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(2) {
                    if unsafe { libc::kill(pid, 0) } == -1
                        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
            }
        }

        // Parent death cancels immediately without launching the script.
        let marker = dir.path().join("should_not_exist");
        let never = script(
            dir.path(),
            "never",
            &format!(
                ": > '{}'\nprintf '%s\\n' '{}'",
                marker.display(),
                fixture_json()
            ),
        );
        let dead_parent = Budget {
            deadline: Instant::now() + Duration::from_secs(5),
            parent: Some(unsafe { libc::getppid() }.wrapping_add(1)),
        };
        assert!(grok::run(&mut Command::new(&never), dead_parent, || T0).is_err());
        assert!(!marker.exists());
    }

    #[test]
    fn cache_reload_after_initial_failure_and_stale_grok_neutrality() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path();
        let budget = Budget {
            deadline: Instant::now() + Duration::from_secs(5),
            parent: None,
        };

        // Initial failure preserves Record::load invariant (read_at_ms None, windows empty).
        update(cache, "grok", false, INTERVAL_MS, budget, |_| {
            Err(Reason::GrokNoLogin.into())
        })
        .unwrap();
        let first = Record::load(cache, "grok").unwrap();
        assert_eq!(first.read_at_ms, None);
        assert!(first.windows.is_empty());
        assert_eq!(first.failure, Some(Reason::GrokNoLogin));
        let p0 = first.provider("grok", "grok usage --json", T0);
        assert!(p0.status == Status::Unknown);
        assert!(!p0.grok_eligible(T0));

        // Rewind throttle and record a fresh exhausted reading (0%).
        let mut r = Record::load(cache, "grok").unwrap();
        r.attempted_at_ms = 1;
        r.save(cache, "grok").unwrap();
        let mut zero_val = fixture_json();
        zero_val["usedPercent"] = json!(100.0);
        let zero_w = grok::parse(&zero_val, T0).unwrap();
        update(cache, "grok", false, INTERVAL_MS, budget, |_| {
            Ok((vec![zero_w.clone()], T0))
        })
        .unwrap();
        let good = Record::load(cache, "grok").unwrap();
        assert_eq!(good.read_at_ms, Some(T0));
        assert_eq!(good.failure, None);
        assert_eq!(good.windows.len(), 1);

        // Subsequent failure while T0 is STILL RECENT must keep T0, keep window,
        // and mark the retained Grok reading Stale and completely neutral.
        let mut r = Record::load(cache, "grok").unwrap();
        r.attempted_at_ms = 1;
        r.save(cache, "grok").unwrap();
        update(cache, "grok", false, INTERVAL_MS, budget, |_| {
            Err(Reason::Timeout.into())
        })
        .unwrap();
        let failed = Record::load(cache, "grok").unwrap();
        assert_eq!(failed.read_at_ms, Some(T0)); // Age was NOT refreshed.
        assert_eq!(failed.failure, Some(Reason::Timeout));
        assert_eq!(failed.windows.len(), 1);
        let t_recent = T0 + 60_000;
        assert!(recent(T0, t_recent));
        let stale = failed.provider("grok", "grok usage --json", t_recent);
        assert!(stale.status == Status::Stale);
        assert!(!stale.grok_eligible(t_recent));
        assert!(!stale.low_window(&stale.windows[0], t_recent));
        assert!(low(&stale, t_recent).is_none());
        assert_eq!(stale.spare(t_recent), None);
        assert!(stale.tightest(t_recent).is_none());
        assert_eq!(stale.short_window_state(t_recent), None);
        assert_eq!(stale.headroom(t_recent), None);
        assert!(stale.pace(t_recent).is_empty());
        assert!(!stale.is_behind(t_recent));
        assert_eq!(stale.summary(t_recent)["status"], "stale");

        let mut retry = Record::load(cache, "grok").unwrap();
        retry.attempted_at_ms = 1;
        retry.save(cache, "grok").unwrap();
        update(cache, "grok", false, INTERVAL_MS, budget, |_| {
            let pending = Record::load(cache, "grok").unwrap();
            assert!(pending.provider("grok", "test", t_recent).status == Status::Stale);
            Err(Reason::RateLimited.into())
        })
        .unwrap();
        let limited = Record::load(cache, "grok").unwrap();
        assert_eq!(limited.read_at_ms, Some(T0));
        assert!(limited.waiting(limited.attempted_at_ms + BACKOFF_MS - 1));
        assert!(!limited.waiting(limited.attempted_at_ms + BACKOFF_MS));
        assert!(limited.provider("grok", "test", t_recent).status == Status::Stale);

        // Even an Ok-tagged Grok reading whose timestamp aged out at `at` is neutral.
        let mut aged = provider_from(zero_w, T0, T0, None);
        assert!(aged.status == Status::Ok);
        let t_old = T0 + INTERVAL_MS;
        assert!(!aged.grok_eligible(t_old));
        assert!(!aged.low_window(&aged.windows[0], t_old));
        assert_eq!(aged.summary(t_old)["status"], "stale");
        aged.status = Status::Ok;
        assert!(low(&aged, t_old).is_none());
    }

    #[test]
    fn zero_near_zero_and_healthy_routing_alongside_other_providers() {
        let mut reg = config::Registry::new();
        for b in ["codex", "claude", "grok"] {
            reg.insert(
                b.into(),
                serde_json::from_value(json!({"command": "/bin/sh"})).unwrap(),
            );
        }
        let codex_ok = Record {
            windows: vec![Window {
                scope: "primary".into(),
                label: "7 dni".into(),
                remaining_percent: Some(80.0),
                resets_at_ms: Some(T0 + WEEK_MS / 2), // headroom +30
            }],
            read_at_ms: Some(T0),
            ..Default::default()
        }
        .provider("codex", "test", T0);
        let claude_behind = Record {
            windows: vec![Window {
                scope: "seven_day".into(),
                label: "7 dni".into(),
                remaining_percent: Some(50.0),
                resets_at_ms: Some(T0 + WEEK_MS * 8 / 10), // headroom -30
            }],
            read_at_ms: Some(T0),
            ..Default::default()
        }
        .provider("claude", "test", T0);

        // Fresh 0% -> exhausted, excluded from alternatives, emits quota_exhausted.
        let mut z = fixture_json();
        z["usedPercent"] = json!(100.0);
        let grok_zero = provider_from(grok::parse(&z, T0).unwrap(), T0, T0, None);
        assert!(grok_zero.low_window(&grok_zero.windows[0], T0));
        assert_eq!(grok_zero.summary(T0)["status"], "exhausted");
        assert_eq!(grok_zero.spare(T0), None);
        let mut events = Events::default();
        assert!(alert(
            &mut events,
            &grok_zero,
            &grok_zero.windows[0],
            T0,
            &[]
        ));
        assert_eq!(events.pending[0].event.code, "quota_exhausted");
        assert!(
            events.pending[0]
                .event
                .summary
                .starts_with("grok (plan): zostało 0%")
        );

        // Fresh near-zero (99.5% and 99.9% used) -> low, NOT exhausted, excluded from alternatives.
        for used in [99.5, 99.9, 99.999, 100.0_f64.next_down()] {
            let mut nz = fixture_json();
            nz["usedPercent"] = json!(used);
            let gp = provider_from(grok::parse(&nz, T0).unwrap(), T0, T0, None);
            assert!(gp.windows[0].remaining_percent.unwrap() > 0.0);
            assert!(gp.low_window(&gp.windows[0], T0));
            assert_eq!(gp.summary(T0)["status"], "low");
            assert_eq!(gp.spare(T0), None);
            assert!(matches!(
                evaluate_choices(
                    &[ChoiceTarget {
                        agent: "g",
                        backend: "grok",
                        model: None,
                        reason: None
                    }],
                    &[gp],
                    &reg,
                    T0
                ),
                ChoiceOutcome::Proceed { .. }
            ));
        }

        // Fresh healthy durationless Grok participates in alternatives with unknown headroom,
        // ordered after providers with known headroom >= 0, serves all models,
        // and does not enter behind_alternatives in evaluate_choices.
        let grok_ok = provider_from(grok::parse(&fixture_json(), T0).unwrap(), T0, T0, None);
        assert!(grok_ok.serves(Some("grok-4.7"), std::slice::from_ref(&grok_ok)));
        assert!(grok_ok.serves(None, std::slice::from_ref(&grok_ok)));
        let pair = [grok_ok.clone(), codex_ok.clone()];
        let alts = alternatives(&pair, T0, |_| true);
        let labels: Vec<_> = alts.iter().map(|(p, _)| p.label()).collect();
        assert_eq!(labels, ["codex", "grok"]);
        assert_eq!(grok_ok.mention(T0), "grok (zapas nieznany)");

        // When Claude is behind and only durationless Grok is present -> no headroom>=0 alt -> Proceed with note.
        let ChoiceOutcome::Proceed { notes } = evaluate_choices(
            &[ChoiceTarget {
                agent: "a",
                backend: "claude",
                model: None,
                reason: None,
            }],
            &[claude_behind.clone(), grok_ok],
            &reg,
            T0,
        ) else {
            panic!("durationless grok must not trigger headroom-based choice");
        };
        assert_eq!(notes.len(), 1);

        // Weekly Grok with headroom >= 0 DOES participate in evaluate_choices alternatives.
        let mut weekly_ok = fixture_json();
        weekly_ok["period"] = json!("weekly");
        weekly_ok["usedPercent"] = json!(10.0); // 90% left
        weekly_ok["resetsAt"] = json!("2030-01-04T12:00:00Z"); // 50% time left -> headroom +40
        let grok_weekly_ok = provider_from(grok::parse(&weekly_ok, T0).unwrap(), T0, T0, None);
        assert_eq!(grok_weekly_ok.headroom(T0), Some(40));
        let ChoiceOutcome::Choice(choice) = evaluate_choices(
            &[ChoiceTarget {
                agent: "a",
                backend: "claude",
                model: None,
                reason: None,
            }],
            &[claude_behind, grok_weekly_ok],
            &reg,
            T0,
        ) else {
            panic!("weekly grok with headroom >= 0 should be offered as alternative");
        };
        assert_eq!(choice["entries"][0]["alternatives"][0]["provider"], "grok");
        assert_eq!(choice["entries"][0]["alternatives"][0]["headroom"], 40);
    }

    #[test]
    fn fresh_zero_blocks_new_work_while_stale_zero_does_not() {
        let mut reg = config::Registry::new();
        for b in ["codex", "grok"] {
            reg.insert(
                b.into(),
                serde_json::from_value(json!({"command": "/bin/sh"})).unwrap(),
            );
        }
        let codex_ok = Record {
            windows: vec![Window {
                scope: "primary".into(),
                label: "7 dni".into(),
                remaining_percent: Some(80.0),
                resets_at_ms: Some(T0 + WEEK_MS / 2),
            }],
            read_at_ms: Some(T0),
            ..Default::default()
        }
        .provider("codex", "test", T0);

        let mut z = fixture_json();
        z["usedPercent"] = json!(100.0);
        let zero_w = grok::parse(&z, T0).unwrap();
        let grok_fresh_zero = provider_from(zero_w.clone(), T0, T0, None);
        let target = ChoiceTarget {
            agent: "g",
            backend: "grok",
            model: Some("grok-4.7"),
            reason: None,
        };

        // Fresh 0% with period=null blocks new work and suggests healthy alternatives.
        let ChoiceOutcome::Choice(choice) =
            evaluate_choices(&[target], &[grok_fresh_zero.clone(), codex_ok], &reg, T0)
        else {
            panic!("fresh 0% grok must block new work");
        };
        assert_eq!(choice["code"], "quota_choice");
        assert_eq!(choice["action_taken"], false);
        assert_eq!(choice["entries"][0]["status"], "exhausted");
        assert_eq!(choice["entries"][0]["remaining_percent"], 0.0);
        assert_eq!(choice["entries"][0]["alternatives"][0]["provider"], "codex");

        // Fresh 0% also blocks when no alternative provider is available.
        let ChoiceOutcome::Choice(choice_solo) = evaluate_choices(
            &[ChoiceTarget {
                agent: "g",
                backend: "grok",
                model: Some("grok-4.7"),
                reason: None,
            }],
            std::slice::from_ref(&grok_fresh_zero),
            &reg,
            T0,
        ) else {
            panic!("fresh 0% grok must block even without alternatives");
        };
        assert_eq!(choice_solo["entries"][0]["status"], "exhausted");
        assert_eq!(choice_solo["entries"][0]["alternatives"], json!([]));

        // Explicit quota_reason allows proceeding.
        assert!(matches!(
            evaluate_choices(
                &[ChoiceTarget {
                    agent: "g",
                    backend: "grok",
                    model: Some("grok-4.7"),
                    reason: Some("użytkownik wskazał Groka"),
                }],
                std::slice::from_ref(&grok_fresh_zero),
                &reg,
                T0,
            ),
            ChoiceOutcome::Proceed { .. }
        ));

        // Stale 0% measurement must NOT block new work.
        let grok_stale_zero = provider_from(zero_w, T0, T0 + 60_000, Some(Reason::Timeout));
        assert!(grok_stale_zero.status == Status::Stale);
        assert!(matches!(
            evaluate_choices(
                &[ChoiceTarget {
                    agent: "g",
                    backend: "grok",
                    model: Some("grok-4.7"),
                    reason: None,
                }],
                &[grok_stale_zero],
                &reg,
                T0 + 60_000,
            ),
            ChoiceOutcome::Proceed { .. }
        ));

        // Option::context(io::Error::InvalidData) still classifies as InvalidFormat.
        let ctx_err: Result<()> = None.context(io::Error::from(io::ErrorKind::InvalidData));
        assert_eq!(
            Reason::classify(&ctx_err.unwrap_err()),
            Reason::InvalidFormat
        );
        let chained: Result<()> = Err(io::Error::from(io::ErrorKind::TimedOut)).context("wrapped");
        assert_eq!(Reason::classify(&chained.unwrap_err()), Reason::Timeout);
    }

    #[test]
    fn slow_grok_never_stalls_models_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path();
        let save_ok = |backend: &str, at: u64| {
            Record {
                attempted_at_ms: at,
                read_at_ms: Some(at),
                windows: vec![Window {
                    scope: "p".into(),
                    label: "5 h".into(),
                    remaining_percent: Some(90.0),
                    resets_at_ms: Some(at + 3_600_000),
                }],
                ..Default::default()
            }
            .save(cache, backend)
            .unwrap();
        };

        // Case 1: Only Grok is stale -> returns None immediately without blocking,
        // while still scheduling background refresh.
        for b in FAST_MODELS {
            save_ok(b, T0);
        }
        let (bg_tx, bg_rx) = std::sync::mpsc::channel();
        let rx = refresh_for_models_with(cache.to_path_buf(), T0, move || {
            let _ = bg_tx.send(());
        });
        assert!(rx.is_none());
        bg_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Case 2: Fast providers and Grok are all stale; fast providers finish quickly
        // while Grok is blocked on a gate -> rx returns immediately before Grok completes.
        let dir2 = tempfile::tempdir().unwrap();
        let cache2 = dir2.path().to_path_buf();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let cache_bg = cache2.clone();
        let rx = refresh_for_models_with(cache2, T0, move || {
            for b in FAST_MODELS {
                Record {
                    attempted_at_ms: T0,
                    read_at_ms: Some(T0),
                    windows: vec![Window {
                        scope: "p".into(),
                        label: "5 h".into(),
                        remaining_percent: Some(90.0),
                        resets_at_ms: Some(T0 + 3_600_000),
                    }],
                    ..Default::default()
                }
                .save(&cache_bg, b)
                .unwrap();
            }
            let _ = gate_rx.recv_timeout(Duration::from_secs(5));
            let _ = done_tx.send(());
        })
        .unwrap();
        let started = Instant::now();
        rx.recv_timeout(Duration::from_millis(800)).unwrap();
        assert!(started.elapsed() < Duration::from_millis(800));
        // Release slow Grok gate so the background thread exits cleanly.
        let _ = gate_tx.send(());
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn both_version_and_usage_commands_strip_parley_env() {
        let dir = tempfile::tempdir().unwrap();
        let guard = r#"test -z "${PARLEY_SELF+x}${PARLEY_DIR+x}${PARLEY_RUN+x}${PARLEY_PROJECT+x}${PARLEY_LAUNCH+x}${PARLEY_WAKE+x}${PARLEY_COORDINATOR+x}${PARLEY_PENDING_REQUESTS+x}${PARLEY_LOG+x}${PARLEY_WORKER+x}${PARLEY_HOOK_SESSION+x}${PARLEY_HOOK_ACCESS+x}""#;
        let fake = script(
            dir.path(),
            "grok",
            &format!(
                "{guard}\nif [ \"$1\" = \"--version\" ]; then\n  printf 'grok 2.0.31 [unified]\\n'\nelse\n  printf '%s\\n' '{}'\nfi",
                fixture_json()
            ),
        );
        let budget = Budget {
            deadline: Instant::now() + Duration::from_secs(5),
            parent: None,
        };
        let dirty = |cmd: &mut Command| {
            for key in [
                "PARLEY_SELF",
                "PARLEY_DIR",
                "PARLEY_RUN",
                "PARLEY_PROJECT",
                "PARLEY_LAUNCH",
                "PARLEY_WAKE",
                "PARLEY_COORDINATOR",
                "PARLEY_PENDING_REQUESTS",
                "PARLEY_LOG",
                "PARLEY_WORKER",
                "PARLEY_HOOK_SESSION",
                "PARLEY_HOOK_ACCESS",
            ] {
                cmd.env(key, "LEAK");
            }
        };

        // Version command path strips all PARLEY_* + PARLEY_HOOK_*.
        let mut ver_cmd = Command::new(&fake);
        dirty(&mut ver_cmd);
        strip_parley_env(&mut ver_cmd);
        ver_cmd.arg("--version");
        let out = capture(&mut ver_cmd, budget).unwrap();
        assert_eq!(out, b"grok 2.0.31 [unified]\n");

        // Usage command path strips all PARLEY_* + PARLEY_HOOK_*.
        let mut usage_cmd = Command::new(&fake);
        dirty(&mut usage_cmd);
        strip_parley_env(&mut usage_cmd);
        usage_cmd.args(["usage", "--json"]);
        let sample = grok::run(&mut usage_cmd, budget, || T0).unwrap();
        assert_eq!(sample.window.remaining_percent, Some(57.75));
    }
}
