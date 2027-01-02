use super::super::live::{Links, pace};
use super::super::{agy, fill_history, now_ms, scene};
use super::cards::canvas::{Theme, depth};
use super::cards::{self, Look, Pair, Period, Picture};
use super::{
    Input, Key, Scope, Screen, Snapshot, WorkLog, chooser, dimensions, read, step, stopped,
};
use crate::team::{config, quota};
use anyhow::Result;
use std::io::{self, Write};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(125);
/// A session answers within its tick, so a picture waits for it once.
const ANSWER: Duration = Duration::from_millis(250);

/// How long a picture waits after a read. None if it cannot differ: without
/// a session nothing on the screen gets older.
fn picture_after(had: bool, has: bool) -> Option<Duration> {
    match (had, has) {
        (false, false) => None,
        (false, true) => Some(Duration::ZERO),
        _ => Some(ANSWER),
    }
}

fn due_redraw(choosing: bool, draw_at: Option<Instant>, now: Instant) -> bool {
    draw_at.is_some_and(|at| choosing || now >= at)
}

/// Keeps chooser selection consistent with `boards` across refreshes.
#[derive(Default)]
struct Picker {
    index: usize,
    selected: Option<(u32, String)>,
    /// True after the previously selected session vanished until painted or moved.
    replaced: bool,
}

impl Picker {
    fn key(board: &Snapshot) -> (u32, String) {
        (board.pid, board.id.clone())
    }

    fn sync(&mut self, boards: &[Snapshot]) {
        if boards.is_empty() {
            self.index = 0;
            self.selected = None;
            self.replaced = false;
            return;
        }
        if let Some((pid, id)) = &self.selected {
            if let Some(pos) = boards.iter().position(|b| b.pid == *pid && b.id == *id) {
                self.index = pos;
                return;
            }
            self.replaced = true;
        }
        self.index = self.index.min(boards.len() - 1);
        self.selected = Some(Self::key(&boards[self.index]));
    }

    fn step(&mut self, key: u8, page: usize, boards: &[Snapshot]) -> bool {
        if boards.is_empty() {
            self.sync(boards);
            return false;
        }
        let before = (self.index, self.selected.clone());
        self.sync(boards);
        self.index = step(key, self.index, page, boards.len() - 1);
        self.selected = Some(Self::key(&boards[self.index]));
        if matches!(key, b'j' | b'k' | b'd' | b'u' | b'g' | b'G') {
            self.replaced = false;
        }
        before != (self.index, self.selected.clone())
    }

    fn painted(&mut self, boards: &[Snapshot]) -> usize {
        self.sync(boards);
        self.replaced = false;
        self.index
    }

    fn confirm(&mut self, boards: &[Snapshot]) -> Option<String> {
        self.sync(boards);
        if self.replaced {
            return None;
        }
        boards.get(self.index).map(|b| b.id.clone())
    }
}

fn paint(output: String) -> io::Result<()> {
    if !output.is_empty() {
        let mut out = io::stdout().lock();
        out.write_all(output.as_bytes())?;
        out.flush()?;
    }
    Ok(())
}

pub(super) fn run(mut scope: Scope, owner: Option<i32>) -> Result<()> {
    let mut agy = agy::Models::default();
    let mut history = WorkLog::default();
    let mut input = Input::default();
    let mut look = Look {
        pair: match config::monitor_colors().as_deref() {
            Some("ice") => Pair::Ice,
            Some("heather") => Pair::Heather,
            _ => Pair::Mint,
        },
        ..Look::default()
    };
    let depth = depth();
    let color = std::env::var_os("NO_COLOR").is_none();
    let mut boards = Vec::new();
    let mut closed_at_ms = None;
    let mut limits = Vec::new();
    let mut picker = Picker::default();
    let mut screen = Screen::default();
    let mut picture: Option<Picture> = None;
    let mut next_read = Instant::now();
    let mut next_limits = next_read;
    let mut next_frame = None;
    let mut redraw = true;
    // A picture that may wait, so that one shows the snapshot and the answer.
    let mut draw_at: Option<Instant> = None;
    let mut drawn = next_read;
    // The first chart and the one of a new period do not wait for the rhythm.
    let mut hurry = true;
    let mut links = Links::default();
    let mut read_at = next_read;
    let mut size = (0, 0);

    while !stopped(owner) {
        let now = Instant::now();
        let (w, h) = dimensions();
        if size != (w, h) {
            size = (w, h);
            redraw = true;
        }
        if now >= next_read {
            let mut fresh = read()?;
            if matches!(scope, Scope::Pick) && fresh.len() == 1 {
                scope = Scope::Id(fresh[0].id.clone());
            }
            scope.filter(&mut fresh);
            agy.fill(&mut fresh);
            fill_history(&mut fresh, &mut history);
            let busy = fresh.iter().flat_map(|b| &b.agents).any(|j| j.running());
            next_read = now + Duration::from_millis(if busy { 500 } else { 1000 });
            read_at = Instant::now();
            let wait = picture_after(!boards.is_empty(), !fresh.is_empty());
            if fresh.is_empty() && !boards.is_empty() && !matches!(scope, Scope::Pick) {
                closed_at_ms.get_or_insert_with(now_ms);
            } else {
                closed_at_ms = None;
                boards = fresh;
            }
            picker.sync(&boards);
            if let Some(at) = wait.map(|wait| now + wait) {
                draw_at = Some(draw_at.map_or(at, |old| old.min(at)));
            }
        }
        let choosing = matches!(scope, Scope::Pick) && boards.len() > 1;
        // Nobody answers for a closed session, and the chooser shows no charts.
        let asked = if choosing || closed_at_ms.is_some() {
            &[][..]
        } else {
            &boards
        };
        let changed = links.sync(asked, look.period, Instant::now());
        if changed || !links.pending() {
            // Leave some room for the jitter of the answers.
            let soon = if hurry {
                now
            } else {
                now.max(drawn + pace(look.period) * 4 / 5)
            };
            if changed || draw_at.is_some() {
                draw_at = Some(draw_at.map_or(soon, |at| at.min(soon)));
            }
        }
        if links.ahead(asked, read_at) {
            next_read = next_read.min(now + Duration::from_millis(30));
        }
        if due_redraw(choosing, draw_at, now) {
            redraw = true;
        }
        if now >= next_limits {
            limits = quota::cached();
            next_limits = now + Duration::from_secs(5);
            redraw = true;
        }
        let theme = Theme {
            pair: look.pair,
            depth,
        };
        let animate = next_frame.is_some_and(|t| now >= t);
        if animate {
            look.frame = look.frame.wrapping_add(1);
            next_frame = Some(now + FRAME);
        }
        if choosing && redraw {
            picture = None;
            next_frame = None;
            let pick = picker.painted(&boards);
            screen.paint(chooser(&boards, pick, w, h), size, color)?;
        } else if redraw {
            screen = Screen::default();
            let time = (now_ms(), Instant::now());
            let live = (&links, look.period);
            let mut scene = scene::build(&boards, closed_at_ms, &limits, live, time);
            if boards.is_empty() {
                scene.message = match &scope {
                    Scope::Id(id) => format!("Czekam na sesję {id}…"),
                    _ => "Czekam na zespół…".into(),
                };
            }
            let next = cards::draw(&scene, &look, w, h);
            look.scroll = look.scroll.min(next.max_scroll);
            if next.spinners.is_empty() {
                next_frame = None;
            } else {
                next_frame.get_or_insert(now + FRAME);
            }
            paint(theme.paint(picture.as_ref().map(|p| &p.canvas), &next.canvas))?;
            picture = Some(next);
        } else if animate && let Some(p) = &mut picture {
            p.spin(look.frame);
            paint(theme.paint_spinners(p))?;
        }
        if redraw {
            drawn = now;
            draw_at = None;
            hurry &= links.pending();
        }
        redraw = false;

        let wake = [links.deadline(), draw_at, next_frame]
            .into_iter()
            .flatten()
            .fold(next_read.min(next_limits), Instant::min);
        if !input.wait(wake)? {
            break;
        }
        for key in input.pressed.by_ref() {
            match key {
                Key::Byte(b'q' | b'Q' | 3 | 4) => return Ok(()),
                Key::Byte(27) if choosing => return Ok(()),
                Key::Byte(10 | 13) if choosing => {
                    redraw = true;
                    if let Some(id) = picker.confirm(&boards) {
                        scope = Scope::Id(id);
                        boards.clear();
                        picker = Picker::default();
                        next_read = Instant::now();
                        break;
                    }
                }
                Key::Nav(c) | Key::Byte(c) if choosing => {
                    let c = if c == 9 { b'j' } else { c };
                    redraw |= picker.step(c, h.saturating_sub(4) / 2, &boards);
                }
                Key::Nav(c) => {
                    let last = picture.as_ref().map_or(0, |p| p.max_scroll);
                    let pos = step(c, look.scroll, h / 2, last);
                    redraw |= pos != look.scroll;
                    look.scroll = pos;
                }
                Key::Byte(b'a') if picture.as_ref().is_some_and(|p| p.folds) => {
                    look.all = !look.all;
                    look.scroll = 0;
                    redraw = true;
                }
                Key::Byte(b'k') => {
                    let (pair, name) = match look.pair {
                        Pair::Mint => (Pair::Ice, "ice"),
                        Pair::Ice => (Pair::Heather, "heather"),
                        Pair::Heather => (Pair::Mint, "mint"),
                    };
                    look.pair = pair;
                    let _ = config::save_monitor_colors(name);
                    picture = None;
                    redraw = true;
                }
                Key::Byte(b't') => {
                    look.period = match look.period {
                        Period::Minute => Period::Five,
                        Period::Five => Period::Thirty,
                        Period::Thirty => Period::All,
                        Period::All => Period::Minute,
                    };
                    hurry = true;
                    redraw = true;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_screen_is_not_drawn_again_after_every_read() {
        assert_eq!(picture_after(false, false), None);
        assert_eq!(picture_after(false, true), Some(Duration::ZERO));
        for has in [false, true] {
            assert_eq!(picture_after(true, has), Some(ANSWER));
        }
    }

    fn board(pid: u32, id: &str) -> Snapshot {
        Snapshot {
            launch: None,
            shared: false,
            private: Some(false),
            id: id.into(),
            parley_version: None,
            usage: None,
            pid,
            root: "test".into(),
            start: u64::from(pid),
            agents: Vec::new(),
        }
    }

    #[test]
    fn chooser_selection_never_panics_or_opens_wrong_team_when_sessions_disappear() {
        let mut picker = Picker::default();
        let three = [board(1, "aaa"), board(2, "bbb"), board(3, "ccc")];
        assert_eq!(picker.painted(&three), 0);
        assert!(!picker.step(b'k', 5, &three));
        assert!(!picker.step(b'x', 5, &three));
        assert!(picker.step(b'j', 5, &three));
        assert!(picker.step(b'j', 5, &three));
        assert!(!picker.step(b'j', 5, &three));
        assert_eq!(picker.painted(&three), 2);
        assert_eq!(picker.confirm(&three).as_deref(), Some("ccc"));

        // Third session vanishes before the next paint: never panic and never open bbb unseen.
        let two = [board(1, "aaa"), board(2, "bbb")];
        picker.sync(&two);
        assert_eq!(picker.confirm(&two), None);
        // After repainting the fallback selection, Enter opens bbb.
        assert_eq!(picker.painted(&two), 1);
        assert_eq!(picker.confirm(&two).as_deref(), Some("bbb"));

        // Earlier session vanishes while bbb is selected: keep bbb instead of shifting to ccc.
        let mut picker = Picker::default();
        picker.painted(&three);
        picker.step(b'j', 5, &three);
        assert_eq!(picker.painted(&three), 1);
        let shifted = [board(2, "bbb"), board(3, "ccc")];
        picker.sync(&shifted);
        assert_eq!(picker.confirm(&shifted).as_deref(), Some("bbb"));
        assert_eq!(picker.painted(&shifted), 0);

        let now = Instant::now();
        let later = Some(now + ANSWER);
        assert!(due_redraw(true, later, now));
        assert!(!due_redraw(false, later, now));
        assert!(!due_redraw(true, None, now));
    }
}
