//! Parser and runner for `grok usage --json`.
use super::{Budget, Reason, Record, Window, same_reset};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

pub(super) fn parse(value: &Value, at: u64) -> Result<Window> {
    let Some(obj) = value.as_object() else {
        return Err(Reason::InvalidFormat.into());
    };
    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .ok_or(Reason::InvalidFormat)?;
    match status {
        "ok" => {}
        "managedByTeam" | "apiKey" | "modelEndpoint" | "selfMetered" | "noBillingData" => {
            return Err(Reason::GrokNoUsage.into());
        }
        _ => return Err(Reason::InvalidFormat.into()),
    }
    if obj.get("partialFailure").is_some_and(|v| !v.is_null()) {
        return Err(Reason::Failed.into());
    }
    let label = match obj.get("period") {
        None | Some(Value::Null) => "plan",
        Some(Value::String(period)) => match period.as_str() {
            "weekly" => "7 dni",
            "monthly" => "miesiąc",
            _ => "plan",
        },
        Some(_) => return Err(Reason::InvalidFormat.into()),
    };
    let used = match obj.get("usedPercent") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
                .ok_or(Reason::InvalidFormat)?,
        ),
    };
    let resets_at_ms = match obj.get("resetsAt") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let text = v.as_str().ok_or(Reason::InvalidFormat)?;
            let ts = super::timestamp(text).ok_or(Reason::InvalidFormat)?;
            ensure!(ts > at, Reason::InvalidFormat);
            Some(ts)
        }
    };
    let (Some(used), Some(resets_at_ms)) = (used, resets_at_ms) else {
        return Err(Reason::GrokNoUsage.into());
    };
    // Zero blocks assignments. Preserve positive fractions smaller than display precision.
    let remaining = 100.0 - used;
    let rounded = (remaining * 100.0).round() / 100.0;
    Ok(Window {
        scope: "plan".into(),
        label: label.into(),
        remaining_percent: Some(if rounded == 0.0 { remaining } else { rounded }),
        resets_at_ms: Some(resets_at_ms),
    })
}

fn failure(exit_code: Option<libc::c_int>, stdout: &[u8], stderr: &[u8]) -> Reason {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    // A standalone latency (e.g. "login timed out after 401 ms") is not HTTP status.
    let code = |n: &str| {
        text.trim() == n
            || text.match_indices(n).any(|(i, _)| {
                let prefix = text[..i].trim_end_matches([' ', ':', '=', '(', '"']);
                ["http", "http/1.1", "http/2", "status", "code", "error"]
                    .iter()
                    .any(|k| prefix.ends_with(k))
                    && !text[i + n.len()..].starts_with(|c: char| c.is_ascii_digit())
            })
    };
    if code("429")
        || ["too many requests", "rate limit exceeded", "rate limited"]
            .iter()
            .any(|s| text.contains(s))
    {
        return Reason::RateLimited;
    }
    if exit_code != Some(1) || !stdout.iter().all(u8::is_ascii_whitespace) {
        return Reason::Failed;
    }
    if code("401")
        || [
            "not logged in",
            "not signed in",
            "unauthenticated",
            "not authenticated",
            "authentication required",
            "unauthorized",
            "no credentials",
            "missing credentials",
            "auth required",
            "session expired",
            "invalid session",
        ]
        .iter()
        .any(|needle| text.contains(needle))
    {
        return Reason::GrokNoLogin;
    }
    Reason::Failed
}

// A null period can reuse only a confirmed cycle, never another inferred deadline.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Cycle {
    key: u64,
    reset_ms: u64,
}

fn fingerprint(value: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

// The native plan often omits accountId. Inspect only file metadata, never credentials.
pub(super) fn profile(path: &Path) -> Option<u64> {
    let m = path.metadata().ok()?;
    m.is_file().then(|| {
        fingerprint((
            path,
            m.dev(),
            m.ino(),
            m.size(),
            m.ctime(),
            m.ctime_nsec(),
            m.mtime(),
            m.mtime_nsec(),
        ))
    })
}

pub(super) struct Sample {
    pub(super) window: Window,
    pub(super) at: u64,
    account: Option<u64>,
    null_period: bool,
}

impl Sample {
    pub(super) fn merge(mut self, record: &mut Record, profile: Option<u64>) -> (Vec<Window>, u64) {
        let key = self.account.or(profile);
        let reset = self.window.resets_at_ms;
        let previous = record.grok_cycle.take().filter(|c| {
            key.is_some_and(|k| fingerprint((k, c.reset_ms)) == c.key)
                && c.reset_ms > self.at
                && same_reset(Some(c.reset_ms), reset)
        });
        if previous.is_none() {
            record.behind.clear();
        }
        if self.null_period {
            if let Some(cycle) = previous
                && let [old] = record.windows.as_slice()
                && matches!(old.label.as_str(), "7 dni" | "miesiąc")
            {
                self.window.label.clone_from(&old.label);
                record.grok_cycle = Some(cycle);
            }
        } else if let (Some(key), Some(reset_ms)) = (key, reset)
            && matches!(self.window.label.as_str(), "7 dni" | "miesiąc")
        {
            record.grok_cycle = Some(Cycle {
                key: fingerprint((key, reset_ms)),
                reset_ms,
            });
        }
        (vec![self.window], self.at)
    }
}

pub(super) fn run(cmd: &mut Command, budget: Budget, clock: impl Fn() -> u64) -> Result<Sample> {
    let (stdout, stderr, exit_code) = super::capture_with_stderr(cmd, budget)?;
    if exit_code != Some(0) {
        return Err(failure(exit_code, &stdout, &stderr).into());
    }
    let data: Value = serde_json::from_slice(&stdout).map_err(|_| Reason::InvalidFormat)?;
    let at = clock();
    Ok(Sample {
        window: parse(&data, at)?,
        at,
        account: match &data["accountId"] {
            Value::String(s) if !s.trim().is_empty() => Some(fingerprint(s)),
            Value::Number(id) => Some(fingerprint(id)),
            _ => None,
        },
        null_period: data.get("period").is_some_and(Value::is_null),
    })
}
