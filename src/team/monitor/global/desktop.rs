//! Linked into the macOS UI only. No CLI command, filesystem export or IPC endpoint.
use super::{Agent, Catalog, Origin, Row};
use crate::team::{monitor, service};
use serde::Deserialize;
use serde_json::{Value, json};
use std::ffi::{CStr, CString, c_char};
use std::sync::{LazyLock, Mutex};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    history: bool,
    selection: Option<String>,
    person: Option<String>,
    folder: Option<String>,
}

fn identity(a: &Agent) -> String {
    let source = match &a.origin {
        Origin::Board((start, pid), gen_id) => format!("b{start}.{pid}.{gen_id}"),
        Origin::Saved(id, s) => format!(
            "s{id}.{}.{}.{}.{}.{}.{}.{}",
            s.0, s.1, s.2, s.3, s.4, s.5, s.6
        ),
        Origin::Coordinator => "coordinator".into(),
        Origin::Journal => "journal".into(),
        Origin::Service => "service".into(),
        Origin::Queue => "queue".into(),
    };
    format!("{source}:{}:{}", a.cli, a.name)
}

fn person(a: &Agent) -> Value {
    let m = &a.metrics;
    let end = if m.running {
        monitor::now_ms()
    } else {
        m.repeated_at.first().copied().unwrap_or_default()
    };
    json!({"id":identity(a),"name":a.name,"parent":a.parent,"role":a.role,
      "cli":a.cli,"model":a.model,"effort":a.effort,"state":a.state,"action":a.action,
      "total":m.total,"turn":m.turn,"work":m.work_ms,"duration":m.duration_ms,
      "last":m.last,"exit":m.exit,"tools":m.tools,"delta":m.delta(monitor::now()),
      "repeats":monitor::trace::repeats(&m.repeated_at,end),"samples":m.samples})
}

fn row(r: &Row) -> Value {
    let jobs: Vec<_> = r
        .jobs
        .iter()
        .map(|j| json!({"id":j.id,"ms":j.ms,"status":j.status}))
        .collect();
    json!({"key":r.key,"session":r.id,"project":r.project,"alias":r.alias,"host":r.host,
     "source":r.source,"start":r.start,"updated":r.updated,"count":r.agents,
     "status":r.summary(),"live":r.live,"hostPID":match r.host_pids.as_slice(){[pid]=>Some(*pid),_=>None},"active":r.active(),"state":r.state(),
     "queue":r.queue,"jobs":jobs,"turns":r.turns,"failures":r.failures})
}

static CACHE: LazyLock<Mutex<Catalog>> = LazyLock::new(Default::default);
fn read(q: Query) -> Option<Value> {
    let mut catalog = CACHE.lock().unwrap_or_else(|e| {
        let mut cache = e.into_inner();
        *cache = Catalog::default();
        CACHE.clear_poison();
        cache
    });
    let page = catalog.read(q.history, "");
    let rows: Vec<_> = page.rows.iter().map(row).collect();
    let mut out = json!({"rows":rows,"people":[],"incomplete":page.incomplete,
        "projectKey":q.folder.and_then(|s|monitor::key_for(s.as_ref()).ok())});
    if let Some(key) = q.selection
        && let Some(r) = page
            .rows
            .iter()
            .find(|r| format!("{}:{}", r.key, r.id) == key)
    {
        let roster = catalog.roster(r, q.history);
        out["partial"] = json!(roster.partial);
        out["people"] = Value::Array(roster.agents.iter().map(person).collect());
        if let [(id, _)] = r.saved.as_slice()
            && super::valid_id(id)
        {
            out["resume"] = json!(id);
        }
        if let Some(id) = q.person {
            let mut matching = roster.agents.iter().filter(|a| identity(a) == id);
            if let Some(a) = matching.next()
                && matching.next().is_none()
            {
                let c = r.content(a);
                let notes: Vec<_> = c
                    .notes
                    .into_iter()
                    .rev()
                    .map(|(ms, text)| json!({"ms":ms,"text":text}))
                    .collect();
                out["content"] = json!({"task":c.task,"answer":c.answer,"error":c.error,"question":c.question,"notes":notes,"limits":c.limits});
            }
        }
    }
    Some(out)
}

// SAFETY: Swift borrows one valid NUL-terminated string for the duration of
// the call and returns the owned result exactly once to parley_release.
#[unsafe(no_mangle)]
unsafe extern "C" fn parley_read(request: *const c_char) -> *mut c_char {
    std::panic::catch_unwind(|| {
        let bytes = unsafe { CStr::from_ptr(request) }.to_bytes();
        let data = if bytes == b"count" {
            // Diagnostics do not need a serialized index or any agent details.
            let page = Catalog::default().read(true, "");
            if page.incomplete {
                return None;
            }
            json!(page.rows.len())
        } else if bytes == b"plans" {
            service::desktop_plans().ok()?
        } else {
            read(serde_json::from_slice(bytes).ok()?)?
        };
        Some(
            CString::new(serde_json::to_vec(&data).ok()?)
                .ok()?
                .into_raw(),
        )
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn parley_release(p: *mut c_char) {
    drop(unsafe { CString::from_raw(p) })
}

#[test]
fn no_detail_in_index_and_no_raw_requests() {
    let r = Row {
        private: true,
        saved: vec![("hidden".into(), super::Stamp(0, 0, 0, 0, 0, 0, 0))],
        ..Row::default()
    };
    assert!(!row(&r).to_string().contains("hidden"));
    assert!(serde_json::from_str::<Query>(r#"{"history":true,"sql":"select"}"#).is_err());
}
