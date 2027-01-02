//! Live reports for the screen of a team. Each server has its own thread, so a
//! slow or dead one delays neither the keys nor the other servers.
use super::super::{Entry, Snapshot, project_key, ui::cards::Period};
use super::{AgentReport, OtherProgram, Report, watch};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

/// How often to look for an answer, and how long it may take.
const LOOK: Duration = Duration::from_millis(100);
const PATIENCE: Duration = Duration::from_secs(1);
/// The last text of an agent can come after the snapshot says it ended.
const ECHO: Duration = Duration::from_secs(3);
/// A new period first leaves the chart empty for a moment.
const LOADING: Duration = Duration::from_millis(300);
/// Without news the chart goes on, then stands still, then disappears.
pub(in crate::team::monitor) const FRESH: Duration = Duration::from_secs(2);
const KEPT: Duration = Duration::from_secs(10);

/// Session, start and process.
type Server = (String, u64, u32);
type Fetch = Arc<dyn Fn(&Server, Period) -> Result<Report> + Send + Sync>;
type Answer = (Instant, Result<Report>);

/// What the chart of a running agent can show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::team::monitor) enum Phase {
    Live,
    Still,
    Lost,
    /// Too early to say that it loads.
    Empty,
    Loading,
    /// The server does not answer.
    Silent,
    OtherProgram,
}

pub(in crate::team::monitor) struct Link<'a> {
    pub report: Option<&'a Report>,
    /// Time since the report came.
    pub age: Duration,
    /// Nothing that the snapshot tells has changed since the report.
    pub sure: bool,
    pub phase: Phase,
}

impl Link<'_> {
    /// The same agent in the same turn as in the snapshot.
    pub fn agent(&self, j: &Entry) -> Option<&AgentReport> {
        found(self.report?.agents.as_ref()?, j)
    }
}

fn found<'a>(agents: &'a [AgentReport], j: &Entry) -> Option<&'a AgentReport> {
    agents
        .iter()
        .find(|a| a.name == j.field("name") && (a.generation, a.turn) == (j.generation, turn(j)))
}

fn turn(j: &Entry) -> u64 {
    j.info["turn"].as_u64().unwrap_or_default()
}

pub(in crate::team::monitor) fn pace(period: Period) -> Duration {
    Duration::from_millis(if period == Period::Minute { 500 } else { 1000 })
}

/// Generation, turn and status of every agent.
type Shape = Vec<(u64, u64, String)>;

struct Line {
    ask: Sender<Period>,
    answer: Receiver<Answer>,
    /// The request the thread works on, and whether it took too long.
    sent: Option<Instant>,
    late: bool,
    report: Option<(Instant, Report)>,
    fails: u32,
    other: bool,
    /// What the last request was for.
    wanted: Option<(Period, Shape)>,
    since: Instant,
    /// The last change in the snapshot.
    moved: Instant,
    /// A single answer is missing.
    need: bool,
    /// An agent works, or has just stopped.
    active: bool,
    busy: bool,
    busy_at: Option<Instant>,
    /// Not before this moment.
    due: Instant,
    phase: Phase,
}

fn connect(server: &Server, fetch: &Fetch) -> (Sender<Period>, Receiver<Answer>) {
    let (ask, requests) = channel();
    let (reply, answer) = channel();
    let (server, fetch) = (server.clone(), fetch.clone());
    // Without a thread both channels are closed, which counts as a failure.
    let _ = std::thread::Builder::new().spawn(move || {
        while let Ok(period) = requests.recv() {
            let report = fetch(&server, period);
            if reply.send((Instant::now(), report)).is_err() {
                break;
            }
        }
    });
    (ask, answer)
}

impl Line {
    fn new(server: &Server, fetch: &Fetch, now: Instant) -> Self {
        let (ask, answer) = connect(server, fetch);
        Self {
            ask,
            answer,
            sent: None,
            late: false,
            report: None,
            fails: 0,
            other: false,
            wanted: None,
            since: now,
            moved: now,
            need: true,
            active: false,
            busy: false,
            busy_at: None,
            due: now,
            phase: Phase::Empty,
        }
    }

    fn fail(&mut self, now: Instant) {
        let pause = Duration::from_millis(500 << self.fails.min(6));
        self.fails = self.fails.saturating_add(1);
        self.due = now + pause.min(Duration::from_secs(30));
        self.need = true;
    }

    /// Whether a new report came.
    fn collect(&mut self, server: &Server, fetch: &Fetch, now: Instant) -> bool {
        let answer = match self.answer.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Disconnected) => {
                (self.ask, self.answer) = connect(server, fetch);
                self.sent = None;
                self.fail(now);
                return false;
            }
            Err(TryRecvError::Empty) => {
                if self.sent.is_some_and(|at| now >= at + PATIENCE) && !self.late {
                    self.late = true;
                    self.fail(now);
                }
                return false;
            }
        };
        let sent = self.sent.take();
        // A failure by now, and already counted if it was seen as late.
        if std::mem::take(&mut self.late) {
            return false;
        }
        if sent.is_some_and(|sent| answer.0 > sent + PATIENCE) {
            self.fail(now);
            return false;
        }
        match answer {
            (at, Ok(report)) if report.agents.is_some() => {
                self.report = Some((at, report));
                self.fails = 0;
                self.other = false;
                true
            }
            (_, result) => {
                self.other |= result.is_err_and(|e| e.is::<OtherProgram>());
                self.fail(now);
                false
            }
        }
    }

    fn sync(&mut self, board: &Snapshot, period: Period, now: Instant) {
        self.busy = board.agents.iter().any(Entry::running);
        if self.busy {
            self.busy_at = Some(now);
        }
        let shape: Shape = board
            .agents
            .iter()
            .map(|j| (j.generation, turn(j), j.field("status").to_owned()))
            .collect();
        if let Some((_, old)) = &self.wanted
            && *old != shape
        {
            self.moved = now;
            // A whole turn can pass between two looks. Its text also comes late.
            let known = |new: &(u64, u64, String)| old.iter().any(|o| (o.0, o.1) == (new.0, new.1));
            if !shape.iter().all(known) {
                self.busy_at = Some(now);
            }
        }
        let wanted = Some((period, shape));
        if wanted != self.wanted {
            let pressed = self.wanted.as_ref().is_some_and(|(p, _)| *p != period);
            self.wanted = wanted;
            self.since = now;
            self.need = true;
            if self.fails == 0 || pressed {
                self.due = now;
            }
        }
        let link = self.link(now);
        let untold = board.agents.iter().any(|j| {
            j.field("status") == "done"
                && j.info["question"] == true
                && link.agent(j).is_none_or(|a| a.question.is_none())
        });
        self.active = untold || self.busy_at.is_some_and(|at| now < at + ECHO);
        if self.sent.is_none() && (self.need || self.active) && now >= self.due {
            if self.ask.send(period).is_ok() {
                self.sent = Some(now);
                self.late = false;
                self.need = false;
                self.due = now + pace(period);
            } else {
                self.fail(now);
            }
        }
    }

    fn phase(&self, now: Instant) -> Phase {
        let period = self.wanted.as_ref().map(|(period, _)| *period);
        match &self.report {
            Some((at, report)) if Some(report.period) == period => {
                match now.saturating_duration_since(*at) {
                    _ if !self.busy => Phase::Live,
                    age if age < FRESH => Phase::Live,
                    age if age < KEPT => Phase::Still,
                    _ => Phase::Lost,
                }
            }
            _ if self.other => Phase::OtherProgram,
            _ if self.fails >= 2 => Phase::Silent,
            _ if now < self.since + LOADING => Phase::Empty,
            _ => Phase::Loading,
        }
    }

    fn link(&self, now: Instant) -> Link<'_> {
        let (at, report) = self.report.as_ref().map(|(at, r)| (*at, r)).unzip();
        let age = now.saturating_duration_since(at.unwrap_or(now));
        Link {
            report,
            age,
            sure: age < FRESH || !self.busy && at.is_some_and(|at| at >= self.moved),
            phase: self.phase(now),
        }
    }

    fn deadline(&self, synced: Instant) -> Option<Instant> {
        let answer = match self.sent {
            Some(_) if !self.late => Some(synced + LOOK),
            None if self.need || self.active => Some(self.due),
            _ => None,
        };
        let change = match self.phase {
            Phase::Empty => Some(self.since + LOADING),
            Phase::Live if self.busy => self.report.as_ref().map(|(at, _)| *at + FRESH),
            Phase::Still => self.report.as_ref().map(|(at, _)| *at + KEPT),
            _ => None,
        };
        answer.into_iter().chain(change).min()
    }
}

pub(in crate::team::monitor) struct Links {
    lines: HashMap<Server, Line>,
    fetch: Fetch,
    synced: Option<Instant>,
}

impl Default for Links {
    fn default() -> Self {
        Self::new(|(id, start, pid), period| watch(&project_key()?, id, (*start, *pid), period))
    }
}

fn server(s: &Snapshot) -> Server {
    (s.id.clone(), s.start, s.pid)
}

impl Links {
    pub fn new(fetch: impl Fn(&Server, Period) -> Result<Report> + Send + Sync + 'static) -> Self {
        Self {
            lines: HashMap::new(),
            fetch: Arc::new(fetch),
            synced: None,
        }
    }

    /// Takes the answers that came and asks again where it is time. True if
    /// the screen should change.
    pub fn sync(&mut self, boards: &[Snapshot], period: Period, now: Instant) -> bool {
        self.synced = Some(now);
        self.lines
            .retain(|key, _| boards.iter().any(|b| server(b) == *key));
        let mut changed = false;
        for board in boards {
            let key = server(board);
            let line = self
                .lines
                .entry(key.clone())
                .or_insert_with(|| Line::new(&key, &self.fetch, now));
            changed |= line.collect(&key, &self.fetch, now);
            line.sync(board, period, now);
            let phase = line.phase(now);
            changed |= phase != line.phase;
            line.phase = phase;
        }
        changed
    }

    /// When to call `sync` again, if nothing else happens before.
    pub fn deadline(&self) -> Option<Instant> {
        let synced = self.synced?;
        self.lines.values().filter_map(|l| l.deadline(synced)).min()
    }

    /// Whether an answer can still come in time.
    pub fn pending(&self) -> bool {
        self.lines.values().any(|l| l.sent.is_some() && !l.late)
    }

    /// Whether a report that came after the snapshot knows other agents or turns.
    pub fn ahead(&self, boards: &[Snapshot], read: Instant) -> bool {
        boards.iter().any(|b| {
            let line = self.lines.get(&server(b));
            line.and_then(|l| l.report.as_ref())
                .filter(|(at, _)| *at > read)
                .and_then(|(_, report)| report.agents.as_ref())
                .is_some_and(|agents| {
                    agents.len() != b.agents.len()
                        || b.agents.iter().any(|j| found(agents, j).is_none())
                })
        })
    }

    pub fn find(&self, board: &Snapshot, now: Instant) -> Link<'_> {
        match self.lines.get(&server(board)) {
            Some(line) => line.link(now),
            None => Link {
                report: None,
                age: Duration::ZERO,
                sure: false,
                phase: Phase::Loading,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::monitor::Activity;
    use crate::team::monitor::ui::cards::Trail;
    use anyhow::{Context, bail};
    use serde_json::json;

    /// A server whose answers are given one by one. Time is only a number.
    struct Fake {
        links: Links,
        asked: Receiver<(Server, Period)>,
        answers: Sender<Result<Report>>,
        now: Instant,
    }

    impl Fake {
        fn new() -> Self {
            let (ask, asked) = channel();
            let (answers, next) = channel();
            let next = std::sync::Mutex::new(next);
            let links = Links::new(move |server, period| {
                ask.send((server.clone(), period))?;
                next.lock().unwrap().recv().context("gone")?
            });
            Self {
                links,
                asked,
                answers,
                now: Instant::now() + Duration::from_secs(1000),
            }
        }

        fn sync(&mut self, boards: &[Snapshot], period: Period, later: u64) -> bool {
            self.now += Duration::from_millis(later);
            self.links.sync(boards, period, self.now)
        }

        /// The thread got a request.
        fn request(&self) -> Option<Period> {
            let wait = Duration::from_millis(200);
            self.asked.recv_timeout(wait).ok().map(|(_, period)| period)
        }

        /// Answers and waits until the screen has it.
        fn reply(&mut self, boards: &[Snapshot], answer: Result<Report>) -> bool {
            let key = server(&boards[0]);
            self.answers.send(answer).unwrap();
            let begun = Instant::now();
            let mut changed = false;
            while self.links.lines[&key].sent.is_some() {
                assert!(begun.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(1));
                let line = self.links.lines.get_mut(&key).unwrap();
                let fetch = self.links.fetch.clone();
                let before = line.phase;
                let new = line.collect(&key, &fetch, self.now);
                if let Some((at, _)) = line.report.as_mut().filter(|_| new) {
                    *at = self.now;
                }
                let phase = line.phase(self.now);
                line.phase = phase;
                changed |= new || phase != before;
            }
            changed
        }

        fn phase(&self, boards: &[Snapshot]) -> Phase {
            self.links.find(&boards[0], self.now).phase
        }
    }

    fn board(pid: u32, status: &str, turn: u64) -> Snapshot {
        Snapshot {
            pid,
            agents: vec![Entry {
                generation: 1,
                usage: None,
                info: json!({"name":"ada","status":status,"turn":turn}),
                activity: Activity::idle(),
            }],
            id: "team".into(),
            parley_version: None,
            root: "test".into(),
            start: 0,
            launch: None,
            usage: None,
            private: None,
            shared: false,
        }
    }

    fn report(period: Period, turn: u64, question: Option<&str>) -> Report {
        Report {
            period,
            agents: Some(vec![AgentReport {
                name: "ada".into(),
                generation: 1,
                turn,
                measured: true,
                born_ms: 1,
                trail: Trail::default(),
                now: [0; 3],
                waiting: vec![],
                doing: None,
                question: question.map(Into::into),
                asked_ms: None,
                relay: None,
            }]),
        }
    }

    #[test]
    fn a_running_agent_is_asked_about_in_a_rhythm_and_an_idle_one_once() {
        let mut f = Fake::new();
        let busy = [board(1, "running", 1)];
        f.sync(&busy, Period::Minute, 0);
        assert_eq!(f.request(), Some(Period::Minute));
        assert_eq!(f.links.deadline(), Some(f.now + LOOK));
        assert!(f.reply(&busy, Ok(report(Period::Minute, 1, None))));
        f.sync(&busy, Period::Minute, 499);
        assert!(!f.links.pending());
        assert_eq!(f.links.deadline(), Some(f.now + Duration::from_millis(1)));
        f.sync(&busy, Period::Minute, 1);
        assert!(f.links.pending());
        f.request().unwrap();
        f.reply(&busy, Ok(report(Period::Minute, 1, None)));

        // The end asks at once and then for 3 s.
        let done = [board(1, "done", 1)];
        let mut asked = 0;
        for _ in 0..100 {
            f.sync(&done, Period::Minute, 100);
            if f.links.pending() {
                asked += 1;
                f.request().unwrap();
                f.reply(&done, Ok(report(Period::Minute, 1, None)));
            }
        }
        assert!((5..=7).contains(&asked), "{asked}");
        assert_eq!(f.links.deadline(), None);
        // A whole turn between two looks is asked about in the same way.
        let next = [board(1, "done", 2)];
        let mut asked = 0;
        for _ in 0..100 {
            f.sync(&next, Period::Minute, 100);
            if f.links.pending() {
                asked += 1;
                f.request().unwrap();
                f.reply(&next, Ok(report(Period::Minute, 2, None)));
            }
        }
        assert!((5..=7).contains(&asked), "{asked}");
    }

    #[test]
    fn a_late_answer_is_dropped_and_does_not_end_the_pauses() {
        let mut f = Fake::new();
        let busy = [board(1, "running", 1)];
        f.sync(&busy, Period::Minute, 0);
        for pause in [500, 1000, 2000] {
            f.request().unwrap();
            f.sync(&busy, Period::Minute, 1000);
            assert!(!f.links.pending());
            assert!(!f.reply(&busy, Ok(report(Period::Minute, 1, None))));
            assert!(f.links.find(&busy[0], f.now).report.is_none());
            f.sync(&busy, Period::Minute, pause - 1);
            assert!(!f.links.pending(), "{pause}");
            f.sync(&busy, Period::Minute, 1);
            assert!(f.links.pending(), "{pause}");
        }
    }

    #[test]
    fn a_report_is_sure_until_the_snapshot_changes() {
        let mut f = Fake::new();
        let mut rest = [board(1, "done", 1)];
        f.sync(&rest, Period::Minute, 0);
        f.request().unwrap();
        f.reply(&rest, Ok(report(Period::Minute, 1, None)));
        let sure = |f: &Fake, b: &[Snapshot]| f.links.find(&b[0], f.now).sure;
        f.sync(&rest, Period::Five, 60_000);
        assert!(sure(&f, &rest));
        rest[0].agents[0].info["status"] = json!("queued");
        f.sync(&rest, Period::Five, 1);
        assert!(!sure(&f, &rest));
        // While somebody works, only a fresh report counts.
        f.request().unwrap();
        f.reply(&rest, Ok(report(Period::Five, 1, None)));
        assert!(sure(&f, &rest));
        let busy = [board(1, "running", 1)];
        f.sync(&busy, Period::Five, 1);
        assert!(sure(&f, &busy));
        f.sync(&busy, Period::Five, 2000);
        assert!(!sure(&f, &busy));
    }

    #[test]
    fn an_answer_for_the_old_period_is_not_a_chart() {
        let mut f = Fake::new();
        let busy = [board(1, "running", 1)];
        f.sync(&busy, Period::Minute, 0);
        f.request().unwrap();
        assert!(f.sync(&busy, Period::Five, 50) || f.phase(&busy) == Phase::Empty);
        f.reply(&busy, Ok(report(Period::Minute, 1, None)));
        assert_eq!(f.phase(&busy), Phase::Empty);
        // The new period is asked for at once, not in the next rhythm.
        f.sync(&busy, Period::Five, 1);
        assert_eq!(f.request(), Some(Period::Five));
        assert!(f.sync(&busy, Period::Five, 300));
        assert_eq!(f.phase(&busy), Phase::Loading);
        assert!(f.reply(&busy, Ok(report(Period::Five, 1, None))));
        assert_eq!(f.phase(&busy), Phase::Live);
    }

    #[test]
    fn a_new_process_shows_nothing_of_the_old_one() {
        let mut f = Fake::new();
        let old = [board(1, "done", 1)];
        f.sync(&old, Period::Minute, 0);
        f.request().unwrap();
        f.reply(&old, Ok(report(Period::Minute, 1, None)));
        assert!(
            f.links
                .find(&old[0], f.now)
                .agent(&old[0].agents[0])
                .is_some()
        );
        let new = [board(2, "done", 1)];
        f.sync(&new, Period::Minute, 10);
        let link = f.links.find(&new[0], f.now);
        assert!(link.report.is_none());
        assert!(f.links.find(&old[0], f.now).report.is_none());
    }

    #[test]
    fn a_question_is_fetched_until_its_text_comes() {
        let asks = |turn| {
            let mut b = board(1, "done", turn);
            b.agents[0].info["question"] = json!(true);
            [b]
        };
        let text = |f: &Fake, b: &[Snapshot]| {
            let link = f.links.find(&b[0], f.now);
            link.agent(&b[0].agents[0]).and_then(|a| a.question.clone())
        };
        let mut f = Fake::new();
        let first = asks(1);
        f.sync(&first, Period::Minute, 0);
        f.request().unwrap();
        f.reply(&first, Ok(report(Period::Minute, 1, None)));
        f.sync(&first, Period::Minute, 500);
        f.request().unwrap();
        f.reply(&first, Ok(report(Period::Minute, 1, Some("A?"))));
        assert_eq!(text(&f, &first).as_deref(), Some("A?"));
        f.sync(&first, Period::Minute, 5000);
        assert!(!f.links.pending());

        // Answered and asked again between two looks.
        let second = asks(2);
        f.sync(&second, Period::Minute, 100);
        assert_eq!(text(&f, &second), None);
        f.request().unwrap();
        f.reply(&second, Ok(report(Period::Minute, 2, Some("B?"))));
        assert_eq!(text(&f, &second).as_deref(), Some("B?"));
    }

    #[test]
    fn failures_make_longer_pauses_and_never_blame_a_restart() {
        let mut f = Fake::new();
        let busy = [board(1, "running", 1)];
        f.sync(&busy, Period::Minute, 400);
        for (i, pause) in [500, 1000, 2000, 4000, 8000, 16_000, 30_000, 30_000]
            .into_iter()
            .enumerate()
        {
            f.request().unwrap();
            let empty = Report {
                period: Period::Minute,
                agents: None,
            };
            let answer = if i % 2 == 0 {
                Ok(empty)
            } else {
                Err(anyhow::anyhow!("timeout"))
            };
            f.reply(&busy, answer);
            let changed = f.sync(&busy, Period::Minute, pause - 1);
            assert!(!f.links.pending(), "{pause}");
            assert!(i < 2 || !changed, "a repeated failure changes nothing");
            f.sync(&busy, Period::Minute, 1);
            assert!(f.links.pending(), "{pause}");
            let expected = if i == 0 {
                Phase::Loading
            } else {
                Phase::Silent
            };
            assert_eq!(f.phase(&busy), expected);
        }
        f.request().unwrap();
        f.reply(&busy, Ok(report(Period::Minute, 1, None)));
        assert_eq!(f.phase(&busy), Phase::Live);
        f.sync(&busy, Period::Minute, 500);
        assert!(f.links.pending());
    }

    #[test]
    fn another_program_is_named_until_a_healthy_answer() {
        let mut f = Fake::new();
        let busy = [board(1, "running", 1)];
        f.sync(&busy, Period::Minute, 0);
        f.request().unwrap();
        assert!(f.reply(&busy, Err(OtherProgram.into())));
        assert_eq!(f.phase(&busy), Phase::OtherProgram);
    }

    #[test]
    fn a_stuck_server_delays_nobody_and_causes_no_wake_ups() {
        let (ask, asked) = channel();
        let (hold, held) = channel::<()>();
        let held = std::sync::Mutex::new(held);
        let mut links = Links::new(move |server, period| {
            ask.send(server.2)?;
            if server.2 == 1 {
                held.lock().unwrap().recv()?;
                bail!("late");
            }
            Ok(report(period, 1, None))
        });
        let boards = [board(1, "running", 1), board(2, "running", 1)];
        let begun = Instant::now();
        links.sync(&boards, Period::Minute, begun);
        asked.recv().unwrap();
        asked.recv().unwrap();
        while links.find(&boards[1], begun).report.is_none() {
            assert!(begun.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
            links.sync(&boards, Period::Minute, begun);
        }
        // Without a limit of its own, sync would wait here for the first server.
        assert!(begun.elapsed() < Duration::from_secs(1));
        let stuck = &boards[..1];
        links.sync(stuck, Period::Minute, begun + PATIENCE);
        assert!(!links.pending());
        assert_eq!(links.deadline(), None);
        for s in 2..60 {
            links.sync(stuck, Period::Minute, begun + Duration::from_secs(s));
            assert_eq!(links.deadline(), None);
        }
        assert!(asked.try_recv().is_err());
        drop(hold);
    }

    #[test]
    fn a_closed_channel_waits_like_a_failure() {
        let mut links = Links::new(|_, _| panic!("the thread ends"));
        let boards = [board(1, "running", 1)];
        let begun = Instant::now();
        let mut now = begun;
        let mut passes = 0;
        links.sync(&boards, Period::Minute, now);
        std::thread::sleep(Duration::from_millis(50));
        while now < begun + Duration::from_secs(10) {
            // As in the loop of the screen, which also wakes to read snapshots.
            let next = links.deadline().unwrap_or(now + Duration::from_secs(1));
            now = next.max(now + Duration::from_micros(1));
            std::thread::sleep(Duration::from_millis(5));
            links.sync(&boards, Period::Minute, now);
            passes += 1;
        }
        assert!(passes < 40, "{passes}");
    }
}
