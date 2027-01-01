//! What a saved conversation is about and when it last moved, read from the
//! files of each CLI. Read-only: a missing or damaged file only means no answer.
use super::{db::Db, journal, memory, monitor, quota::timestamp};
use serde::Deserialize;
use serde_json::Value;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const CHUNK: u64 = 256 << 10;
/// How far from its end a file is searched.
const DEEP: u64 = 8 << 20;
/// CLIs repeat the title close to the end, so a name given by the user is not
/// searched for any further once there is a generated one.
const NEAR: u64 = 1 << 20;

#[derive(Default, Debug, PartialEq)]
pub struct Talk {
    pub title: Option<String>,
    /// Time of the last answer. Opening a conversation does not change it.
    pub active_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Entry {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    #[serde(rename = "aiTitle")]
    ai: Option<String>,
    #[serde(rename = "customTitle")]
    custom: Option<String>,
    name: Option<String>,
    message: Option<Message>,
    payload: Option<Message>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Message {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    model: Option<String>,
}

impl Entry {
    fn active(&self) -> Option<u64> {
        let payload = self.payload.as_ref();
        let answer = match self.kind.as_str() {
            // Claude adds a synthetic answer when it only opens a conversation.
            "assistant" => self
                .message
                .as_ref()
                .is_some_and(|m| m.model.as_deref() != Some("<synthetic>")),
            "message" => self
                .message
                .as_ref()
                .is_some_and(|m| m.role.as_deref() == Some("assistant")),
            // Codex repeats instructions with other roles.
            "response_item" => payload.is_some_and(|p| {
                p.role.as_deref().is_none_or(|r| r == "assistant") && p.kind.is_some()
            }),
            "event_msg" => payload.is_some_and(|p| p.kind.as_deref() == Some("task_complete")),
            _ => false,
        };
        answer.then(|| timestamp(self.timestamp.as_deref()?))?
    }
}

/// Safe to print in one row: no control characters, terminal sequences or secrets.
pub fn clean(text: &str) -> Option<String> {
    let text = &text[..text.floor_char_boundary(2048)];
    let text = monitor::trace::clean(text);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = line.chars().take(160).collect();
    (!short.is_empty()).then_some(short)
}

/// Lines from the end of a file, the newest first, until `each` returns false.
/// It also gets the number of bytes read so far.
fn backwards(file: &fs::File, limit: u64, mut each: impl FnMut(&[u8], u64) -> bool) {
    let Some(len) = file
        .metadata()
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
    else {
        return;
    };
    let mut end = len;
    // The beginning of the last chunk, whose line starts in an earlier one.
    let mut rest: Vec<u8> = vec![];
    while end > 0 && len - end < limit {
        let start = end.saturating_sub(CHUNK);
        let mut data = vec![0; (end - start) as usize];
        if file.read_exact_at(&mut data, start).is_err() {
            return;
        }
        data.append(&mut rest);
        end = start;
        let first = match data.iter().position(|&c| c == b'\n') {
            _ if start == 0 => 0,
            Some(i) => i + 1,
            None => {
                rest = data;
                continue;
            }
        };
        for line in data[first..].rsplit(|&c| c == b'\n') {
            if !line.is_empty() && !each(line, len - start) {
                return;
            }
        }
        data.truncate(first);
        rest = data;
    }
}

fn open(path: &Path) -> Option<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()
}

/// How a turn of Claude has started.
#[derive(Debug, PartialEq)]
pub(super) enum Start {
    /// The user typed a message while nothing else was waiting.
    Typed,
    /// With messages from the queue. Claude reported them under an earlier ID.
    Queued(Vec<String>),
    /// With something else, e.g. a shell command.
    Other,
    /// The transcript does not tell.
    Unknown,
}

/// How a turn has started and the messages passed to it while it was running,
/// from the end of the transcript. Its format is not documented. Without the
/// start of this very turn it gives no text, because the text could come from
/// another one.
pub(super) fn asked(path: &Path, turn: &str) -> (Start, Vec<String>) {
    let text = |v: &Value| match v {
        Value::Array(parts) => {
            let texts: Vec<_> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
            texts.join("\n")
        }
        v => v.as_str().unwrap_or_default().to_owned(),
    };
    let mut start = Start::Unknown;
    let mut joined = vec![];
    let mut found = false;
    let own = format!("\"{turn}\"");
    let Some(file) = open(path) else {
        return (start, joined);
    };
    backwards(&file, NEAR, |line, _| {
        // Most of a transcript are answers and results of tools.
        let Ok(line) = std::str::from_utf8(line) else {
            return !found;
        };
        let numbered = line.contains("\"promptId\"");
        if !found && numbered && !line.contains(&own) {
            // This is a turn that started later.
            joined.clear();
        }
        let mut marks = ["\"promptSource\"", "\"queued_command\"", "<bash-input>"].iter();
        if !marks.any(|mark| line.contains(mark)) {
            // Nothing of a turn comes between messages queued one after another.
            return !(found && (numbered || line.contains("\"assistant\"")));
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return !found;
        };
        if v["isMeta"] == true {
            return true;
        }
        let content = &v["message"]["content"];
        let source = v["promptSource"].as_str();
        let added = &v["attachment"];
        if let Start::Queued(texts) = &mut start {
            // Claude answers them at once. Only the last one has the right ID.
            if source == Some("queued") {
                texts.push(text(content));
            }
            return source == Some("queued");
        }
        if added["type"] == "queued_command" {
            if added["commandMode"] == "prompt" && added["origin"]["kind"] == "human" {
                joined.push(text(&added["prompt"]));
            }
        } else if v["type"] == "user" && (source.is_some() || content.is_string()) {
            if v["promptId"] == turn {
                found = true;
                start = match source {
                    Some("typed" | "suggestion_accepted") => Start::Typed,
                    // Claude gave the turn a message of its own, e.g. a signal.
                    Some("system" | "sdk") => Start::Unknown,
                    Some("queued") => Start::Queued(vec![text(content)]),
                    _ => Start::Other,
                };
                return matches!(start, Start::Queued(_));
            }
            joined.clear();
        }
        true
    });
    if !found {
        joined.clear();
    }
    if let Start::Queued(texts) = &mut start {
        texts.reverse();
    }
    joined.reverse();
    (start, joined)
}

fn transcript(path: &Path) -> Talk {
    let mut talk = Talk::default();
    let Some(file) = open(path) else {
        return talk;
    };
    let mut named = false;
    let mut untitled = false;
    backwards(&file, DEEP, |line, read| {
        // Titles are short. Other lines matter only until the last answer.
        let title = line.len() < 8192
            && std::str::from_utf8(line)
                .is_ok_and(|s| s.contains("-title\"") || s.contains("\"session_info\""));
        if (title || talk.active_ms.is_none())
            && let Ok(entry) = serde_json::from_slice::<Entry>(line)
        {
            if talk.active_ms.is_none() {
                talk.active_ms = entry.active();
            }
            match entry.kind.as_str() {
                "custom-title" if !named => {
                    if let Some(name) = entry.custom.as_deref().and_then(clean) {
                        talk.title = Some(name);
                        named = true;
                    }
                }
                "ai-title" if talk.title.is_none() => {
                    talk.title = entry.ai.as_deref().and_then(clean);
                }
                // An empty name of a Pi session removes the previous one.
                "session_info" if !untitled && talk.title.is_none() => {
                    talk.title = entry.name.as_deref().and_then(clean);
                    named = talk.title.is_some();
                    untitled = !named;
                }
                _ => {}
            }
        }
        let titled = named || (talk.title.is_some() && read > NEAR);
        !(titled && talk.active_ms.is_some())
    });
    talk
}

fn base(variable: &str, default: &str) -> Option<PathBuf> {
    match std::env::var_os(variable).filter(|v| !v.is_empty()) {
        Some(dir) => Some(dir.into()),
        None => Some(PathBuf::from(std::env::var_os("HOME")?).join(default)),
    }
}

fn ending(dir: &Path, end: &str) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().ends_with(end))
        .map(|e| e.path())
}

fn claude(id: &str, cwd: &Path) -> Option<PathBuf> {
    let projects = base("CLAUDE_CONFIG_DIR", ".claude")?.join("projects");
    let name: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let file = format!("{id}.jsonl");
    let path = projects.join(name).join(&file);
    if path.is_file() {
        return Some(path);
    }
    // Claude shortens the name of a long path.
    fs::read_dir(projects)
        .ok()?
        .flatten()
        .map(|e| e.path().join(&file))
        .find(|p| p.is_file())
}

/// Codex files conversations by the local day of their start, which is a part
/// of the ID. The start and the ID can fall on two sides of midnight.
fn codex(id: &str, home: &Path) -> Option<PathBuf> {
    let hex: String = id.chars().filter(|&c| c != '-').take(12).collect();
    let ms = u64::from_str_radix(&hex, 16).ok()?;
    const DAY: u64 = 86_400_000;
    [ms, ms.saturating_add(DAY), ms.saturating_sub(DAY)]
        .into_iter()
        .filter_map(local)
        .find_map(|t| {
            let day = format!(
                "sessions/{:04}/{:02}/{:02}",
                t.tm_year + 1900,
                t.tm_mon + 1,
                t.tm_mday
            );
            ending(&home.join(day), &format!("-{id}.jsonl"))
        })
}

fn pi(id: &str, cwd: &Path) -> Option<PathBuf> {
    let end = format!("_{id}.jsonl");
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_SESSION_DIR").filter(|v| !v.is_empty())
        && let Some(path) = ending(Path::new(&dir), &end)
    {
        return Some(path);
    }
    let cwd = cwd.to_string_lossy();
    let name = cwd.trim_start_matches('/').replace(['/', '\\', ':'], "-");
    let sessions = base("PI_CODING_AGENT_DIR", ".pi/agent")?.join("sessions");
    ending(&sessions.join(format!("--{name}--")), &end)
}

#[derive(Default)]
pub struct Topics {
    /// Names of all Codex conversations are in one file.
    codex: OnceCell<HashMap<String, String>>,
}

impl Topics {
    pub fn read(&self, host: &str, id: &str, cwd: &Path) -> Talk {
        let path = match host {
            "claude" => claude(id, cwd),
            "pi" => pi(id, cwd),
            "codex" => {
                let Some(home) = base("CODEX_HOME", ".codex") else {
                    return Talk::default();
                };
                let names = self
                    .codex
                    .get_or_init(|| index(&home.join("session_index.jsonl")));
                return Talk {
                    title: names.get(id).cloned(),
                    active_ms: codex(id, &home).and_then(|p| transcript(&p).active_ms),
                };
            }
            _ => None,
        };
        path.map(|p| transcript(&p)).unwrap_or_default()
    }
}

fn index(path: &Path) -> HashMap<String, String> {
    #[derive(Deserialize)]
    struct Name {
        id: String,
        thread_name: String,
    }
    let mut names = HashMap::new();
    let Some(file) = open(path) else {
        return names;
    };
    backwards(&file, DEEP, |line, _| {
        // The last entry of a conversation is its current name.
        if let Ok(row) = serde_json::from_slice::<Name>(line)
            && !names.contains_key(&row.id)
            && let Some(name) = clean(&row.thread_name)
        {
            names.insert(row.id, name);
        }
        true
    });
    names
}

/// The last work of agents in the log of a team, for teams saved without it.
pub fn worked(team: &str, native: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Row {
        ts_ms: u64,
        event: String,
        agent: Option<String>,
        coordinator_session_id: Option<String>,
    }
    if std::env::var("PARLEY_LOG").as_deref() == Ok("0") {
        return None;
    }
    let path = monitor::existing_project_dir("logs")?.join(format!("{team}.jsonl"));
    let mut last = None;
    backwards(&journal::open(&path, false).ok()?, DEEP, |line, _| {
        if let Ok(row) = serde_json::from_slice::<Row>(line)
            && row.agent.is_some()
            // Written for every agent when a team is only opened.
            && row.event != "agent_restored"
            && row.coordinator_session_id.is_none_or(|id| id == native)
        {
            last = Some(row.ts_ms);
        }
        last.is_none()
    });
    last
}

/// The first question to the manager and the time of its last answer, from the
/// memory of this project. An agent gets them only if the memory is shared.
pub fn remembered(id: &str) -> Talk {
    let agent = ["PARLEY_WORKER", "PARLEY_COORDINATOR"]
        .iter()
        .any(|key| std::env::var_os(key).is_some());
    if !memory::enabled() || (agent && !memory::share(None)) {
        return Talk::default();
    }
    let turn = |sql: &str| -> Option<Value> {
        let path = monitor::existing_project_dir("projects")?.join("memory.sqlite");
        Db::private_file(&path, false).ok()?;
        let db = Db::read_only(&path, 100).ok()?;
        db.version_v1().ok()?;
        serde_json::from_str(&db.rows(sql, &[id]).ok()?.pop()?).ok()
    };
    let first = turn(
        "SELECT json_object('question',substr(json_extract(data,'$.question'),1,2000)) FROM turns WHERE agent='coordinator' AND json_extract(data,'$.session')=? AND json_extract(data,'$.question')<>'' ORDER BY id LIMIT 1",
    )
    // The first answer can still be on its way.
    .or_else(|| turn("SELECT json_object('question',substr(json_extract(data,'$.question'),1,2000)) FROM pending WHERE native=? AND json_extract(data,'$.question')<>'' LIMIT 1"));
    let last = turn(
        "SELECT json_object('ms',json_extract(data,'$.ts_ms')+ifnull(json_extract(data,'$.duration_ms'),0)) FROM turns WHERE agent='coordinator' AND json_extract(data,'$.session')=? ORDER BY id DESC LIMIT 1",
    );
    Talk {
        title: first.and_then(|v| clean(v["question"].as_str()?)),
        active_ms: last.and_then(|v| v["ms"].as_u64()),
    }
}

fn local(ms: u64) -> Option<libc::tm> {
    let seconds = libc::time_t::try_from(ms / 1000).ok()?;
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    (!unsafe { libc::localtime_r(&seconds, &mut t) }.is_null()).then_some(t)
}

/// How long ago, for a person: the closer, the more exact.
pub fn when(ms: u64, now: u64) -> String {
    let (Some(t), Some(today)) = (local(ms), local(now)) else {
        return "—".into();
    };
    match now.checked_sub(ms).map(|d| d / 60_000) {
        Some(0) => return "przed chwilą".into(),
        Some(n @ 1..60) => return format!("{n} min temu"),
        _ => {}
    }
    let mut before = today;
    before.tm_mday -= 1;
    before.tm_hour = 12;
    before.tm_isdst = -1;
    // Normalizes the day before the first of a month.
    unsafe { libc::mktime(&mut before) };
    let day = |t: &libc::tm| (t.tm_year, t.tm_yday);
    let clock = format!("{:02}:{:02}", t.tm_hour, t.tm_min);
    if day(&t) == day(&today) {
        format!("dziś {clock}")
    } else if day(&t) == day(&before) {
        format!("wczoraj {clock}")
    } else if t.tm_year == today.tm_year {
        format!("{:02}.{:02} {clock}", t.tm_mday, t.tm_mon + 1)
    } else {
        format!(
            "{:02}.{:02}.{:04}",
            t.tm_mday,
            t.tm_mon + 1,
            t.tm_year + 1900
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_transcript_tells_how_a_turn_has_started() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("transcript");
        let user = |id: &str, source: Option<&str>, text: Value| {
            let mut v = json!({"type":"user","promptId":id,"message":{"content":text}});
            if let Some(source) = source {
                v["promptSource"] = json!(source);
            }
            v.to_string()
        };
        let result = user("t", None, json!([{"type":"tool_result"}]));
        let joined = json!({"type":"attachment","attachment":{"type":"queued_command",
            "commandMode":"prompt","prompt":"more","origin":{"kind":"human"}}})
        .to_string();
        let answer = json!({"type":"assistant","text":"x".repeat(1000)}).to_string();
        let asked = |lines: &[&str]| {
            fs::write(&path, lines.join("\n")).unwrap();
            let (start, joined) = asked(&path, "t");
            (start, joined.len())
        };
        let queued = |texts: &[&str]| Start::Queued(texts.iter().map(|t| t.to_string()).collect());
        let old = user("old", Some("queued"), json!("no"));
        let next = user("next", Some("typed"), json!("no"));
        for (source, text, expected) in [
            (Some("queued"), "text", queued(&["text"])),
            (Some("typed"), "text", Start::Typed),
            (Some("system"), "text", Start::Unknown),
            (Some("teleported"), "text", Start::Other),
            (None, "<bash-input>ls</bash-input>", Start::Other),
        ] {
            let line = user("t", source, json!(text));
            let lines = [&old, &answer, &line, &joined, &result, &answer];
            let lines = lines.map(String::as_str);
            let found = asked(&lines);
            assert_eq!(found, (expected, 1));
            // The end of a turn can come when the next one is already running.
            assert_eq!(asked(&[&lines[..], &[&next, &joined]].concat()), found);
        }
        assert_eq!(asked(&[&old]), (Start::Unknown, 0));
        assert_eq!(asked(&[]), (Start::Unknown, 0));
        // Messages queued one after another get one answer.
        let last = user("t", Some("queued"), json!("text"));
        assert_eq!(asked(&[&answer, &old, &last]), (queued(&["no", "text"]), 0));
        // A damaged line can be the start of a turn between them.
        let damaged = "{\"promptSource\":";
        assert_eq!(asked(&[&old, damaged, &last]), (queued(&["text"]), 0));
        // A message belongs to a turn only after its start, in any condition of
        // the starts of this turn and the next one.
        let (broken, bare) = (&last[..last.len() - 9], user("t", None, json!(["text"])));
        for start in [damaged, broken, &bare] {
            assert_eq!(asked(&[&old, &joined, start]), (Start::Unknown, 0));
            assert_eq!(asked(&[start, &joined, &answer]), (Start::Unknown, 0));
        }
        let (broken, bare) = (&next[..next.len() - 9], user("next", None, json!("no")));
        for start in [broken, &bare] {
            assert_eq!(asked(&[&last, start, &joined]), (queued(&["text"]), 0));
        }
        // Only the end is read, and a damaged file tells nothing.
        let lines = |n: usize| [&[last.as_str()][..], &vec![answer.as_str(); n]].concat();
        assert_eq!(asked(&lines(900)).0, queued(&["text"]));
        assert_eq!(asked(&lines(2000)).0, Start::Unknown);
        fs::write(&path, b"\xff\"promptSource\"\n{\"promptSource\"").unwrap();
        assert_eq!(super::asked(&path, "").0, Start::Unknown);
        fs::remove_file(&path).unwrap();
        assert_eq!(super::asked(&path, "t").0, Start::Unknown);
    }

    fn file(dir: &Path, lines: &[Value]) -> PathBuf {
        let path = dir.join("talk.jsonl");
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn a_name_given_by_the_user_wins_and_the_last_generated_title_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let ai = |t: &str| json!({"type":"ai-title","aiTitle":t,"sessionId":"a"});
        let own = |t: &str| json!({"type":"custom-title","customTitle":t,"sessionId":"a"});
        for (lines, expected) in [
            (vec![ai("one"), ai("two")], Some("two")),
            (vec![own("mine"), ai("two")], Some("mine")),
            (vec![own("old"), own("mine"), ai("two")], Some("mine")),
            (vec![own(""), ai("two")], Some("two")),
            (vec![json!({"type":"ai-title","aiTitle":7})], None),
            (vec![], None),
        ] {
            let talk = transcript(&file(tmp.path(), &lines));
            assert_eq!(talk.title.as_deref(), expected, "{lines:?}");
        }
        let name = |t: &str| json!({"type":"session_info","name":t});
        for (lines, expected) in [
            (vec![name("one"), name("two")], Some("two")),
            (vec![name("one"), name("")], None),
        ] {
            let talk = transcript(&file(tmp.path(), &lines));
            assert_eq!(talk.title.as_deref(), expected, "{lines:?}");
        }
    }

    #[test]
    fn activity_is_the_last_answer_and_not_an_opened_conversation() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |n: u64| format!("2026-12-28T10:00:{n:02}.000Z");
        let first = timestamp(&at(0)).unwrap();
        for lines in [
            vec![
                json!({"type":"assistant","timestamp":at(1),"message":{"role":"assistant","model":"claude"}}),
                json!({"type":"attachment","timestamp":at(5)}),
                json!({"type":"user","timestamp":at(6),"message":{"role":"user","content":"<command-name>/exit</command-name>"}}),
                json!({"type":"assistant","timestamp":at(7),"message":{"role":"assistant","model":"<synthetic>"}}),
                json!({"type":"last-prompt"}),
            ],
            vec![
                json!({"type":"response_item","timestamp":at(1),"payload":{"type":"message","role":"assistant"}}),
                json!({"type":"response_item","timestamp":at(5),"payload":{"type":"message","role":"developer"}}),
                json!({"type":"session_meta","timestamp":at(6),"payload":{}}),
            ],
            vec![
                json!({"type":"message","timestamp":at(1),"message":{"role":"assistant"}}),
                json!({"type":"message","timestamp":at(5),"message":{"role":"system"}}),
                json!({"type":"model_change","timestamp":at(6)}),
            ],
        ] {
            let talk = transcript(&file(tmp.path(), &lines));
            assert_eq!(talk.active_ms, Some(first + 1000), "{lines:?}");
        }
    }

    #[test]
    fn damaged_and_missing_files_give_no_answer_or_the_readable_part() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(transcript(&tmp.path().join("none")), Talk::default());
        assert_eq!(transcript(tmp.path()), Talk::default());
        let path = tmp.path().join("talk");
        fs::write(&path, b"\xff\x00{\n\n[1]\nnull\n").unwrap();
        assert_eq!(transcript(&path), Talk::default());
        fs::write(
            &path,
            b"\xff\n{\"type\":\"ai-title\",\"aiTitle\":\"ok\"}\n{\"type\":\"ai-title\",\"aiTi",
        )
        .unwrap();
        assert_eq!(transcript(&path).title.as_deref(), Some("ok"));
    }

    #[test]
    fn lines_longer_than_a_chunk_are_joined_and_the_beginning_is_left_unread() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("talk");
        let long = "x".repeat(CHUNK as usize * 2 + 7);
        fs::write(&path, format!("first\n{long}\nlast")).unwrap();
        let mut seen = vec![];
        backwards(&open(&path).unwrap(), DEEP, |line, _| {
            seen.push(line.len());
            true
        });
        assert_eq!(seen, [4, long.len(), 5]);
        // A sparse file far above the limit answers at once.
        let file = fs::File::create(&path).unwrap();
        file.set_len(1 << 40).unwrap();
        let end = b"\n{\"type\":\"ai-title\",\"aiTitle\":\"end\"}\n";
        file.write_all_at(end, 1 << 40).unwrap();
        assert_eq!(transcript(&path).title.as_deref(), Some("end"));
    }

    #[test]
    fn titles_cannot_control_the_terminal() {
        assert_eq!(
            clean("a\x1b[31mb\x1b]0;evil\x07c\r\nd\t\u{202e}e\u{9b}2Jf\x08").as_deref(),
            Some("abc d ef")
        );
        assert_eq!(clean(" \x1b[2J\n"), None);
        assert_eq!(clean(&"ż".repeat(5000)).unwrap().chars().count(), 160);
    }

    #[test]
    fn the_last_name_in_the_codex_index_is_current() {
        let tmp = tempfile::tempdir().unwrap();
        let path = file(
            tmp.path(),
            &[
                json!({"id":"a","thread_name":"old"}),
                json!({"id":"b","thread_name":"other"}),
                json!("damaged"),
                json!({"id":"a","thread_name":"new\u{1b}[2J"}),
            ],
        );
        let names = index(&path);
        assert_eq!((names["a"].as_str(), names["b"].as_str()), ("new", "other"));
    }

    #[test]
    fn times_get_less_exact_with_age() {
        let at = |year, month, day, hour, minute| {
            let mut t: libc::tm = unsafe { std::mem::zeroed() };
            (t.tm_year, t.tm_mon, t.tm_mday) = (year - 1900, month - 1, day);
            (t.tm_hour, t.tm_min, t.tm_isdst) = (hour, minute, -1);
            unsafe { libc::mktime(&mut t) as u64 * 1000 }
        };
        let now = at(2026, 3, 1, 14, 30);
        for (ms, expected) in [
            (now, "przed chwilą"),
            (now - 59_000, "przed chwilą"),
            (now - 5 * 60_000, "5 min temu"),
            (now - 59 * 60_000, "59 min temu"),
            (at(2026, 3, 1, 9, 5), "dziś 09:05"),
            (at(2026, 2, 28, 21, 3), "wczoraj 21:03"),
            (at(2026, 2, 27, 8, 0), "27.02 08:00"),
            (at(2025, 12, 31, 8, 0), "31.12.2025"),
            (at(2026, 3, 1, 18, 0), "dziś 18:00"),
        ] {
            assert_eq!(when(ms, now), expected);
        }
        let january = at(2026, 1, 1, 12, 0);
        assert_eq!(when(at(2025, 12, 31, 8, 0), january), "wczoraj 08:00");
    }
}
