//! A few requests per publisher tick, no worker thread or stored transcript.
//! Only the same local Parley executable can request a selected job.
mod links;

use super::{
    Job, label,
    trace::{Operation, clean},
    ui::cards::{Period, Trail},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) use links::{FRESH, Link, Links, Phase, pace};

/// The longest answer and the time for all of it.
const MOST: usize = 4 << 20;
const WHOLE: Duration = Duration::from_millis(900);
/// Levels in one answer, shared by its agents.
const LEVELS: usize = 48_000;

/// The session runs another Parley program, so it cannot answer this one.
#[derive(Debug)]
pub(super) struct OtherProgram;

impl std::fmt::Display for OtherProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("another Parley program")
    }
}

impl std::error::Error for OtherProgram {}

#[cfg(target_os = "macos")]
fn executable(pid: i32) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0u8; 4096];
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as _) };
    ensure!(len > 0, "peer");
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(
        &buf[..len as usize],
    )))
}

#[cfg(target_os = "linux")]
fn executable(pid: i32) -> Result<PathBuf> {
    Ok(fs::read_link(format!("/proc/{pid}/exe"))?)
}

fn verify(stream: &UnixStream, expected: Option<u32>) -> Result<()> {
    use std::os::fd::AsRawFd;
    let fd = stream.as_raw_fd();
    #[cfg(target_os = "macos")]
    let (uid, pid) = unsafe {
        let (mut uid, mut gid, mut pid) = (0, 0, 0i32);
        let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
        ensure!(
            libc::getpeereid(fd, &mut uid, &mut gid) == 0
                && libc::getsockopt(
                    fd,
                    libc::SOL_LOCAL,
                    libc::LOCAL_PEERPID,
                    (&raw mut pid).cast(),
                    &mut len
                ) == 0,
            "peer"
        );
        (uid, pid)
    };
    #[cfg(target_os = "linux")]
    let (uid, pid) = unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
        ensure!(
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len
            ) == 0,
            "peer"
        );
        (cred.uid, cred.pid)
    };
    ensure!(
        uid == unsafe { libc::geteuid() } && pid > 0 && expected.is_none_or(|p| p == pid as u32),
        "peer"
    );
    ensure!(
        executable(pid)? == executable(std::process::id() as i32)?,
        OtherProgram
    );
    let timeout = Some(Duration::from_millis(if expected.is_some() {
        350
    } else {
        20
    }));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    Ok(())
}

#[derive(Default, Deserialize)]
pub(super) struct Detail {
    pub task: String,
    pub result: String,
    pub ops: Vec<Operation>,
    pub clipped: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Request {
    Watch {
        watch: Period,
        key: String,
        id: String,
        start: u64,
    },
    /// Key, team, start, agent and its generation.
    Detail(String, String, u64, String, u64),
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Report {
    pub period: Period,
    /// None if this server does not run the requested session.
    pub agents: Option<Vec<AgentReport>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct AgentReport {
    pub name: String,
    pub generation: u64,
    pub turn: u64,
    /// False for an adapter, which reports nothing while it works.
    pub measured: bool,
    pub born_ms: u64,
    pub trail: Trail,
    pub now: [u8; 3],
    /// The children it still waits for.
    pub waiting: Vec<String>,
    pub doing: Option<String>,
    /// Only an open question, never another result.
    pub question: Option<String>,
    pub asked_ms: Option<u64>,
    /// The agent that will pass the question on. Without it the user answers.
    pub relay: Option<String>,
}

/// Joins neighbouring bins until at most `most` are left.
fn thin(mut trail: Trail, most: usize) -> Trail {
    while trail.levels.len() > most {
        let odd = (trail.first % 2) as usize;
        let (lone, pairs) = trail.levels.split_at(odd);
        let pairs = pairs.chunks(2).map(|pair| {
            let (a, b) = (pair[0], pair[pair.len() - 1]);
            let mean = (u16::from(a[0]) + u16::from(b[0])).div_ceil(2);
            [mean as u8, a[1].max(b[1])]
        });
        trail.levels = lone.iter().copied().chain(pairs).collect();
        trail.first /= 2;
        trail.step_ms *= 2;
    }
    trail
}

impl AgentReport {
    fn new(j: &Job, jobs: &[Job], period: Period, now: u64) -> Self {
        let (a, backend) = (&j.activity, j.profile.backend.as_str());
        let most = (LEVELS / jobs.len()).max(16);
        Self {
            name: j.profile.name.clone(),
            generation: j.generation,
            turn: j.turn,
            measured: super::super::config::BUILTINS.contains(&backend)
                || backend == super::super::grok::BACKEND,
            born_ms: a.pulse.born_ms,
            trail: thin(a.pulse.view(period), most),
            now: a.pulse.now(),
            waiting: j.waiting().to_vec(),
            doing: j
                .running
                .as_ref()
                .and_then(|_| a.trace.doing(now))
                .map(|brief| label(brief, 220)),
            question: j.asked().then(|| label(&clean(&j.result), 599)),
            asked_ms: j.asked_at(),
            relay: j.relay(jobs).map(Into::into),
        }
    }
}

fn reports(jobs: &[Job], period: Period, now: u64) -> Vec<AgentReport> {
    let report = |j| AgentReport::new(j, jobs, period, now);
    jobs.iter().map(report).collect()
}

pub(super) struct Server(UnixListener, PathBuf);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.1);
    }
}

impl Server {
    pub fn bind(board: &Path, start: u64) -> Result<Self> {
        let path = board.with_extension(format!("{start}.sock"));
        let sock = Self(UnixListener::bind(&path)?, path);
        fs::set_permissions(&sock.1, fs::Permissions::from_mode(0o600))?;
        sock.0.set_nonblocking(true)?;
        Ok(sock)
    }

    /// Answers the clients that wait now, but never holds the session for long.
    pub fn serve(&self, jobs: &[Job], team: &str, start: u64) {
        let begun = Instant::now();
        for _ in 0..8 {
            let Ok((client, _)) = self.0.accept() else {
                return;
            };
            let _ = Self::answer(client, jobs, team, start);
            if begun.elapsed() >= Duration::from_millis(40) {
                return;
            }
        }
    }

    fn answer(mut client: UnixStream, jobs: &[Job], team: &str, start: u64) -> Result<()> {
        client.set_nonblocking(false)?;
        verify(&client, None)?;
        let mut data = Vec::new();
        (&client).take(1024).read_to_end(&mut data)?;
        let (key, id, birth, name, generation) = match serde_json::from_slice(&data)? {
            Request::Detail(key, id, birth, name, generation) => (key, id, birth, name, generation),
            Request::Watch {
                watch,
                key,
                id,
                start: birth,
            } => {
                let found =
                    id == team && birth == start && super::project_key().is_ok_and(|k| k == key);
                let now = super::now_ms();
                let agents = found.then(|| reports(jobs, watch, now));
                client.write_all(&serde_json::to_vec(&Report {
                    period: watch,
                    agents,
                })?)?;
                return Ok(());
            }
        };
        ensure!(
            id == team && birth == start && key == super::project_key()?,
            "team"
        );
        let j = jobs
            .iter()
            .find(|j| j.profile.name == name && j.generation == generation)
            .context("job")?;
        let t = &j.activity.trace;
        let reply = serde_json::to_vec(&(
            clean(
                j.monitor_task()
                    .unwrap_or(if j.activity.preview_task.is_empty() {
                        &j.activity.task
                    } else {
                        &j.activity.preview_task
                    }),
            ),
            clean(&j.result),
            &t.ops,
            t.clipped,
        ))?;
        client.write_all(&reply)?;
        Ok(())
    }
}

pub(super) fn fetch(
    key: &str,
    id: &str,
    (start, pid): (u64, u32),
    name: &str,
    generation: u64,
) -> Result<Detail> {
    let request = Request::Detail(key.into(), id.into(), start, name.into(), generation);
    Ok(serde_json::from_slice(&ask(key, (start, pid), &request)?)?)
}

/// The state of all agents of a session. Fails with OtherProgram if the
/// session was started by another Parley program.
pub(super) fn watch(
    key: &str,
    id: &str,
    (start, pid): (u64, u32),
    period: Period,
) -> Result<Report> {
    let request = Request::Watch {
        watch: period,
        key: key.into(),
        id: id.into(),
        start,
    };
    Ok(serde_json::from_slice(&ask(key, (start, pid), &request)?)?)
}

fn ask(key: &str, (start, pid): (u64, u32), request: &Request) -> Result<Vec<u8>> {
    let dir = super::runtime(key)?;
    ensure!(super::global::private_dir(&dir)?, "directory");
    let path = dir.join(format!("{pid}.{start}.sock"));
    let m = fs::symlink_metadata(&path)?;
    ensure!(
        m.file_type().is_socket() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "socket"
    );
    exchange(&path, pid, &serde_json::to_vec(request)?)
}

fn exchange(path: &Path, pid: u32, request: &[u8]) -> Result<Vec<u8>> {
    let end = Instant::now() + WHOLE;
    let mut client = UnixStream::connect(path)?;
    verify(&client, Some(pid))?;
    client.write_all(request)?;
    client.shutdown(std::net::Shutdown::Write)?;
    let pause = client.read_timeout()?.unwrap_or(WHOLE);
    let (mut data, mut part) = (Vec::new(), vec![0; 64 * 1024]);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero() && data.len() <= MOST, "too long");
        // macOS refuses this once the server closed, but then nothing waits.
        let _ = client.set_read_timeout(Some(left.min(pause)));
        match client.read(&mut part) {
            Ok(0) => return Ok(data),
            Ok(n) => data.extend_from_slice(&part[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn job(name: &str, status: &str, question: bool, result: &str) -> Job {
        let task = serde_json::from_value(json!({"name":name,"backend":"claude"})).unwrap();
        let mut j = serde_json::to_value(Job::new(task)).unwrap();
        j["info"]["status"] = json!(status);
        j["info"]["question"] = json!(question);
        j["result"] = json!(result);
        j["question"] = json!({"id":1234,"seen":false});
        serde_json::from_value(j).unwrap()
    }

    /// Sends the requests at once and serves them all in one tick.
    fn replies(jobs: &[Job], requests: &[Value]) -> Vec<Vec<u8>> {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let server = Server::bind(&dir.path().join("1.json"), 7).unwrap();
        let clients: Vec<_> = requests
            .iter()
            .map(|request| {
                let mut client = UnixStream::connect(&server.1).unwrap();
                client.write_all(request.to_string().as_bytes()).unwrap();
                client.shutdown(std::net::Shutdown::Write).unwrap();
                std::thread::spawn(move || {
                    let mut data = vec![];
                    client.read_to_end(&mut data).unwrap();
                    data
                })
            })
            .collect();
        server.serve(jobs, "team", 7);
        clients.into_iter().map(|c| c.join().unwrap()).collect()
    }

    fn request(period: Period, key: &str, id: &str, start: u64) -> Value {
        json!(Request::Watch {
            watch: period,
            key: key.into(),
            id: id.into(),
            start,
        })
    }

    #[test]
    fn a_tick_answers_several_clients_and_the_old_request() {
        let key = super::super::project_key().unwrap();
        let jobs = [job("ada", "done", false, "answer")];
        let generation = jobs[0].generation;
        let found = replies(
            &jobs,
            &[
                json!([key, "team", 7, "ada", generation]),
                request(Period::Five, &key, "team", 7),
                request(Period::All, &key, "team", 7),
                json!([key, "other", 7, "ada", generation]),
                json!("unknown"),
            ],
        );
        let detail: Detail = serde_json::from_slice(&found[0]).unwrap();
        assert_eq!(detail.result, "answer");
        for (data, period) in [(&found[1], Period::Five), (&found[2], Period::All)] {
            let report: Report = serde_json::from_slice(data).unwrap();
            assert_eq!(report.period, period);
            let agents = report.agents.unwrap();
            assert_eq!((agents.len(), agents[0].generation), (1, generation));
            assert!(agents[0].measured);
        }
        assert!(found[3].is_empty() && found[4].is_empty());
    }

    #[test]
    fn another_session_is_named_as_such() {
        let key = super::super::project_key().unwrap();
        let jobs = [job("ada", "done", false, "answer")];
        for (key, id, start) in [("bad", "team", 7), (&*key, "bad", 7), (&*key, "team", 8)] {
            let data = replies(&jobs, &[request(Period::Thirty, key, id, start)]);
            let report: Report = serde_json::from_slice(&data[0]).unwrap();
            assert_eq!(report.period, Period::Thirty);
            assert!(report.agents.is_none(), "{key} {id} {start}");
        }
    }

    #[test]
    fn a_dripping_answer_has_one_limit_for_all_of_it() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("slow.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            while client.write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let begun = Instant::now();
        assert!(exchange(&path, std::process::id(), b"{}").is_err());
        // Without the limit the server would never stop.
        assert!(begun.elapsed() < WHOLE * 10);
        server.join().unwrap();
    }

    #[test]
    fn a_joined_history_keeps_its_time_and_peaks() {
        for first in [100, 101] {
            let levels: Vec<_> = (0..500)
                .map(|i| [(i / 2) as u8, u8::from(i == 321)])
                .collect();
            let trail = Trail {
                first,
                step_ms: 1000,
                levels,
            };
            assert_eq!(thin(trail.clone(), 500), trail);
            let short = thin(trail.clone(), 200);
            assert!((100..=200).contains(&short.levels.len()));
            assert_eq!(short.step_ms, 4000);
            let start = short.first * 4;
            assert!(start <= first && first < start + 4);
            let end = start + short.levels.len() as u64 * 4;
            assert!(end >= first + 500 && end < first + 504);
            let peak = short.levels.iter().position(|l| l[1] == 1).unwrap();
            assert_eq!(short.first + peak as u64, (first + 321) / 4);
            let level = i32::from(short.levels[peak][0]);
            assert!((level - 160).abs() <= 2, "{level}");
        }
    }

    fn crowd(count: usize, question: &str) -> Vec<Job> {
        let now = super::super::now_ms();
        let job = |i: usize| {
            let asks = !question.is_empty();
            let mut j = job(&format!("agent-{i}"), "done", asks, question);
            for slot in 0..2000 {
                j.activity.pulse.add(1 + i as u32 % 2, slot as usize % 90);
                let at = now - (2000 - slot) * 500;
                j.activity.pulse.tick(at, true, slot % 3 == 0);
            }
            j
        };
        (0..count).map(job).collect()
    }

    #[test]
    fn a_large_team_keeps_every_question() {
        let jobs = crowd(330, &"\u{1f980}".repeat(700));
        for period in [Period::Minute, Period::Five, Period::Thirty, Period::All] {
            let agents = reports(&jobs, period, super::super::now_ms());
            assert_eq!(agents.len(), 330);
            assert!(agents.iter().all(|a| a.question.is_some()));
            let levels: usize = agents.iter().map(|a| a.trail.levels.len()).sum();
            assert!(levels > 330 * 30 && levels <= LEVELS, "{levels}");
            let report = Report {
                period,
                agents: Some(agents),
            };
            assert!(serde_json::to_vec(&report).unwrap().len() < MOST / 2);
        }
    }

    /// Run in release: cargo test --release --lib serve_cost -- --ignored --nocapture
    #[test]
    #[ignore = "a measurement"]
    fn serve_cost() {
        let key = super::super::project_key().unwrap();
        for count in [8, 30, 330] {
            let jobs = crowd(count, "");
            let dir = tempfile::tempdir_in("/tmp").unwrap();
            let server = Server::bind(&dir.path().join("1.json"), 7).unwrap();
            for period in [Period::Minute, Period::All] {
                let (path, request) = (server.1.clone(), request(period, &key, "team", 7));
                let client = std::thread::spawn(move || {
                    let ask = |_| {
                        let body = request.to_string();
                        exchange(&path, std::process::id(), body.as_bytes()).map_or(0, |d| d.len())
                    };
                    (0..200).map(ask).collect::<Vec<_>>()
                });
                let mut times = vec![];
                while !client.is_finished() {
                    let begun = Instant::now();
                    server.serve(&jobs, "team", 7);
                    let spent = begun.elapsed();
                    if spent > Duration::from_micros(50) {
                        times.push(spent);
                    }
                    std::thread::sleep(Duration::from_micros(200));
                }
                let sizes = client.join().unwrap();
                times.sort();
                println!(
                    "{count} {period:?}: {} bytes, {} answers, median {:?}, 95% {:?}, max {:?}, failed {}",
                    sizes[0],
                    times.len(),
                    times[times.len() / 2],
                    times[times.len() * 95 / 100],
                    times[times.len() - 1],
                    sizes.iter().filter(|s| **s == 0).count()
                );
            }
        }
    }

    #[test]
    fn only_an_open_question_is_shown() {
        let key = super::super::project_key().unwrap();
        let long = format!("Usunąć\n\ttabelę? \u{1b}[31m{}", "ż".repeat(900));
        let jobs = [
            job("result", "done", false, "private result"),
            job("failed", "failed", true, "private result"),
            job("asks", "done", true, &long),
        ];
        let data = replies(&jobs, &[request(Period::Minute, &key, "team", 7)]);
        let agents = serde_json::from_slice::<Report>(&data[0])
            .unwrap()
            .agents
            .unwrap();
        for a in &agents[..2] {
            assert_eq!((&a.question, a.asked_ms), (&None, None), "{}", a.name);
        }
        assert!(!String::from_utf8_lossy(&data[0]).contains("private"));
        let text = agents[2].question.as_deref().unwrap();
        assert!(text.starts_with("Usunąć  tabelę? ż"), "{text}");
        assert!(text.chars().count() <= 600 && !text.contains(char::is_control));
        assert_eq!(agents[2].asked_ms, Some(1234));
    }
}
