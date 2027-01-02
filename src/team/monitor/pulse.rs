//! How much an agent does, from what its CLI reports. Kept only in memory.
use super::ui::cards::{Period, Trail};
use std::collections::VecDeque;

const SLOT_MS: u64 = 500;
/// The load that stays after one slot.
const DECAY: f64 = 0.6;
/// Written characters that weigh as much as one tool call.
const CHARS: f64 = 250.0;
/// One slot never counts for more, so a text reported at once is no spike.
const BURST: f64 = 2.5;
const BEND: f64 = 0.6;
/// The lowest level while a tool works, and while only the turn lasts.
const HOLD: f64 = 0.27;
const FLOOR: f64 = 0.05;
/// After a longer gap nobody measured, probably the computer was asleep.
const BREAK: u64 = 20;
/// The clock went back too far to wait for it.
const REWIND: u64 = 40;

/// Mean and peak levels in bins of `step` slots.
struct Row {
    step: u64,
    cap: usize,
    /// Joins bins in pairs when full, instead of forgetting the oldest one.
    whole: bool,
    past: VecDeque<[u8; 2]>,
    /// The open bin. None before the first sample.
    bin: Option<u64>,
    count: u64,
    sum: u64,
    peak: u8,
}

impl Row {
    fn new(step: u64, cap: usize, whole: bool) -> Self {
        Self {
            step,
            cap,
            whole,
            past: VecDeque::new(),
            bin: None,
            count: 0,
            sum: 0,
            peak: 0,
        }
    }

    fn mean(&self) -> u8 {
        (self.sum + self.count / 2)
            .checked_div(self.count)
            .unwrap_or_default() as u8
    }

    fn open(&mut self, bin: u64) {
        self.bin = Some(bin);
        (self.count, self.sum, self.peak) = (0, 0, 0);
    }

    fn close(&mut self, bin: u64) {
        self.past.push_back([self.mean(), self.peak]);
        self.open(bin + 1);
        if self.past.len() > self.cap {
            if self.whole {
                self.join(bin + 1);
            } else {
                self.past.pop_front();
            }
        }
    }

    /// Two bins become one. Pairs start at an even bin.
    fn join(&mut self, bin: u64) {
        if bin % 2 == 1
            && let Some([mean, peak]) = self.past.pop_back()
        {
            self.sum += u64::from(mean) * self.step;
            self.count += self.step;
            self.peak = self.peak.max(peak);
        }
        let mut joined = VecDeque::with_capacity(self.past.len() / 2 + 1);
        while let Some(b) = self.past.pop_back() {
            let a = self.past.pop_back().unwrap_or(b);
            joined.push_front([
                (u16::from(a[0]) + u16::from(b[0])).div_ceil(2) as u8,
                a[1].max(b[1]),
            ]);
        }
        self.past = joined;
        self.bin = Some(bin / 2);
        self.step *= 2;
    }

    fn push(&mut self, slot: u64, level: u8) {
        let mut bin = *self.bin.get_or_insert(slot / self.step);
        while self.whole && slot / self.step > bin + self.cap as u64 {
            self.join(bin);
            bin /= 2;
        }
        if slot / self.step > bin + self.cap as u64 {
            self.past.clear();
            self.open(slot / self.step);
        }
        // Closing can join the bins and change the step.
        while let Some(bin) = self.bin
            && bin < slot / self.step
        {
            self.close(bin);
        }
        self.sum += u64::from(level);
        self.count += 1;
        self.peak = self.peak.max(level);
    }

    fn trail(&self) -> Trail {
        let open = (self.count > 0).then(|| [self.mean(), self.peak]);
        Trail {
            first: self.bin.unwrap_or_default() - self.past.len() as u64,
            step_ms: self.step * SLOT_MS,
            levels: self.past.iter().copied().chain(open).collect(),
        }
    }
}

pub(super) struct Pulse {
    slot: u64,
    /// The first tick, zero before it.
    pub(super) born_ms: u64,
    load: f64,
    points: f64,
    /// For Minute, Five, Thirty and All.
    rows: [Row; 4],
}

impl Default for Pulse {
    fn default() -> Self {
        Self {
            slot: 0,
            born_ms: 0,
            load: 0.0,
            points: 0.0,
            rows: [
                Row::new(1, 124, false),
                Row::new(2, 304, false),
                Row::new(10, 364, false),
                Row::new(2, 512, true),
            ],
        }
    }
}

impl Pulse {
    pub(super) fn add(&mut self, tools: u32, chars: usize) {
        self.points += f64::from(tools) + chars as f64 / CHARS;
    }

    /// `open`: a tool works now.
    pub(super) fn tick(&mut self, ms: u64, running: bool, open: bool) {
        let slot = ms / SLOT_MS;
        if self.slot == 0 || slot + REWIND < self.slot {
            *self = Self {
                slot,
                born_ms: ms,
                points: self.points,
                ..Self::default()
            };
            return;
        }
        if slot > self.slot + BREAK {
            self.slot = slot;
            (self.load, self.points) = (0.0, 0.0);
            self.push(0);
        }
        while self.slot < slot {
            self.slot += 1;
            // The last text comes together with the end of the process.
            let decay = if running { DECAY } else { 0.1 };
            self.load = self.load * decay + std::mem::take(&mut self.points).min(BURST);
            let level = 1.0 - (-self.load.powf(BEND)).exp();
            let level = match (running, open) {
                (true, true) => level.max(HOLD),
                (true, false) => level.max(FLOOR),
                _ if level > 0.04 => level,
                _ => 0.0,
            };
            self.push((level * 255.0).round() as u8);
        }
    }

    fn push(&mut self, level: u8) {
        for row in &mut self.rows {
            row.push(self.slot, level);
        }
    }

    pub(super) fn view(&self, period: Period) -> Trail {
        self.rows[match period {
            Period::Minute => 0,
            Period::Five => 1,
            Period::Thirty => 2,
            Period::All => 3,
        }]
        .trail()
    }

    /// The last 1.5 s. With fewer samples the oldest one repeats on the left.
    pub(super) fn now(&self) -> [u8; 3] {
        let row = &self.rows[0];
        let open = (row.count > 0).then(|| row.mean());
        let mut last = open.into_iter().chain(row.past.iter().rev().map(|l| l[0]));
        let (mut now, mut level) = ([0; 3], 0);
        for to in now.iter_mut().rev() {
            level = last.next().unwrap_or(level);
            *to = level;
        }
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::team::{monitor::Activity, stream::Stream};
    use std::io::Write;
    use std::time::{Duration, Instant};

    const START: u64 = 1_800_000_000_000;

    /// Ticks every 100 ms. `work` gets the number of the tick and returns
    /// whether the turn runs and whether a tool works.
    fn run(ticks: u64, mut work: impl FnMut(&mut Pulse, u64) -> (bool, bool)) -> Pulse {
        let mut p = Pulse::default();
        for i in 0..ticks {
            let (running, open) = work(&mut p, i);
            p.tick(START + (i + 1) * 100, running, open);
        }
        p
    }

    fn near(level: u8, expected: f64) -> bool {
        (f64::from(level) / 255.0 - expected).abs() < 0.01
    }

    #[test]
    fn levels_tell_kinds_of_work_apart() {
        let idle = run(200, |_, _| (false, false));
        assert_eq!(idle.now(), [0; 3]);
        for (rate, expected) in [(0, 0.05), (50, 0.35), (140, 0.55), (280, 0.71), (600, 0.85)] {
            let p = run(200, |p, _| {
                p.add(0, rate / 10);
                (true, false)
            });
            assert!(near(p.now()[2], expected), "{rate}: {:?}", p.now());
        }
        let command = run(200, |_, _| (true, true));
        assert!(command.now().iter().all(|l| near(*l, 0.27)));
        let tool = run(200, |p, i| {
            p.add(u32::from(i == 50), 0);
            (true, false)
        });
        let trail = tool.view(Period::Minute);
        let peak = trail.levels.iter().map(|l| l[1]).max().unwrap();
        assert!(near(peak, 0.63), "{peak}");
        assert!(near(tool.now()[2], 0.05));
    }

    #[test]
    fn a_few_samples_repeat_the_oldest_one() {
        let mut p = Pulse::default();
        assert_eq!(p.now(), [0; 3]);
        assert!(p.view(Period::All).levels.is_empty());
        p.tick(START, true, false);
        assert_eq!((p.now(), p.born_ms), ([0; 3], START));
        p.tick(START + 500, true, false);
        p.add(1, 0);
        p.tick(START + 1000, true, false);
        let [a, b, c] = p.now();
        assert!(a == b && near(b, 0.05) && near(c, 0.63));
    }

    #[test]
    fn the_right_edge_is_the_same_for_every_period_after_a_long_rest() {
        let mut p = run(30 * 3600 * 10, |_, _| (false, false));
        let at = START + 30 * 3600 * 1000 + 500;
        p.add(1, 0);
        p.tick(at, true, false);
        assert!(near(p.now()[2], 0.63));
        for period in [Period::Minute, Period::Five, Period::Thirty, Period::All] {
            let trail = p.view(period);
            let end = (trail.first + trail.levels.len() as u64) * trail.step_ms;
            assert!(end > at && end - at <= trail.step_ms, "{period:?}");
            assert_eq!(trail.levels.last().unwrap()[1], p.now()[2], "{period:?}");
        }
    }

    #[test]
    fn jumps_of_the_clock_are_cheap_and_rows_stay_small() {
        let mut p = run(700, |p, i| {
            p.add(u32::from(i % 30 == 0), 0);
            (true, false)
        });
        let day = 24 * 3600 * 1000;
        let begun = Instant::now();
        p.add(3, 0);
        p.tick(START + 14 * day, true, false);
        assert!(begun.elapsed() < Duration::from_millis(10));
        // Nobody measured, so the gap is empty and the old points are gone.
        assert_eq!(p.now(), [0; 3]);
        let mut at = START + 14 * day;
        for i in 0..400_000 {
            at += if i % 9973 == 0 { 3600 * 1000 } else { 500 };
            p.add(1, 0);
            p.tick(at, true, false);
            assert!(p.rows.iter().all(|r| r.past.len() <= r.cap));
        }
        let all = p.view(Period::All);
        assert!(all.levels.len() > 250);
        assert!(all.first * all.step_ms <= START && START < (all.first + 1) * all.step_ms);
        p.add(1, 0);
        p.tick(START, true, false);
        assert_eq!(p.born_ms, START);
        p.tick(START + 500, true, false);
        assert!(near(p.now()[2], 0.63));
    }

    #[test]
    fn the_history_survives_a_new_turn_and_stays_in_memory() {
        let mut a = Activity::new("first");
        a.worked(1, 0);
        for i in 0..20 {
            a.pulse.tick(START + i * 500, true, false);
        }
        let before = a.pulse.view(Period::Minute);
        assert_eq!(before.levels.len(), 19);
        a.worked(1, 0);
        a.next_turn("second");
        assert_eq!(a.pulse.view(Period::Minute), before);
        a.pulse.tick(START + 10_000, true, false);
        assert!(near(a.pulse.now()[2], 0.63));
        let json = serde_json::to_value(&a).unwrap();
        assert!(json.get("pulse").is_none());
    }

    #[test]
    fn recorded_turns_count_every_call_and_character_once() {
        for (name, chars) in [
            ("claude", 3980),
            ("codex", 1668),
            ("agy", 1497),
            ("pi", 3212),
        ] {
            let path = format!(
                "{}/tests/fixtures/pulse/{name}.jsonl",
                env!("CARGO_MANIFEST_DIR")
            );
            let events: Vec<serde_json::Value> = std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let mut file = tempfile::tempfile().unwrap();
            let (mut stream, mut a) = (Stream::default(), Activity::new("recorded"));
            let mut next = events.iter().peekable();
            let (mut points, mut band, mut best) = (0.0, 0, 0);
            let mut at = 0;
            while next.peek().is_some() {
                at += 100;
                while let Some(event) = next.next_if(|e| e["ms"].as_u64().unwrap() <= at) {
                    writeln!(file, "{}", event["event"]).unwrap();
                }
                let waiting = a.pulse.points;
                stream.read(&file, false, &mut a).unwrap();
                points += a.pulse.points - waiting;
                let open = a.trace.open();
                a.pulse.tick(START + at, true, open);
                let level = a.pulse.now()[2];
                assert!(level < 242, "{name}: ceiling");
                band = if near(level, 0.27) { band + 1 } else { 0 };
                best = best.max(band);
            }
            assert_eq!(a.tools, 5, "{name}");
            let counted = (points - 5.0) * CHARS;
            assert!(
                (counted - f64::from(chars)).abs() < 0.01,
                "{name}: {counted}"
            );
            // The command slept for 30 s.
            assert!((250..=300).contains(&best), "{name}: {best}");
            for i in 1..=30 {
                a.pulse.tick(START + at + i * 100, false, false);
            }
            assert_eq!(a.pulse.now(), [0; 3], "{name}");
        }
    }

    #[test]
    fn grok_pulse() {
        let path = format!(
            "{}/tests/fixtures/pulse/grok.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let events: Vec<serde_json::Value> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mut file = tempfile::tempfile().unwrap();
        let (mut stream, mut a) = (Stream::default(), Activity::new("grok-recorded"));
        stream
            .expect_grok("00000000-0000-4000-8000-000000000001")
            .unwrap();
        let mut next = events.iter().peekable();
        let mut points = 0.0;
        let mut at = 0;
        while next.peek().is_some() {
            at += 100;
            while let Some(event) = next.next_if(|e| e["ms"].as_u64().unwrap() <= at) {
                writeln!(file, "{}", event["event"]).unwrap();
            }
            let waiting = a.pulse.points;
            stream
                .read_from(&file, false, &mut a, Some("grok"))
                .unwrap();
            points += a.pulse.points - waiting;
            let open = a.trace.open();
            a.pulse.tick(START + at, true, open);
            assert!(a.pulse.now()[2] < 242);
        }
        stream.read_from(&file, true, &mut a, Some("grok")).unwrap();
        assert_eq!(a.tools, 2);
        let counted = (points - 2.0) * CHARS;
        assert!((counted - 7.0).abs() < 0.01, "{counted}");
        assert!(!a.trace.open());
        assert_eq!(stream.answer, "abcżółć");
        assert!(!stream.answer.contains("SECRET_THOUGHT"));
        let ops = serde_json::to_string(&a.trace.ops).unwrap();
        assert!(!ops.contains("SECRET_THOUGHT") && !ops.contains("SECRET_DENIAL"));
        for i in 1..=30 {
            a.pulse.tick(START + at + i * 100, false, false);
        }
        assert_eq!(a.pulse.now(), [0; 3]);
    }
}
