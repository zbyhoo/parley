use super::line::{ACCENT, ERROR, Line, OK, WARN, len, panel};
use super::{BOLD, DIM, Entry, NORMAL, SELECT, Snapshot, View, charts, details, fit, tokens};
use super::{Spot, groups, heading};

fn headings(spots: &[(usize, Spot)]) -> usize {
    let heading = |s: &&(usize, Spot)| matches!(s.1, Spot::Group(..));
    spots.iter().filter(heading).count()
}

fn show_actions(w: usize, view: &View) -> bool {
    w >= 62 && !view.models
}

impl Entry {
    pub(super) fn tone(&self, closed: bool) -> u8 {
        match self.field("status") {
            _ if self.asks() => WARN,
            "done" => OK,
            "timeout" | "failed" => ERROR,
            "paused" => WARN,
            "running" | "waiting" if !closed => ACCENT,
            _ => DIM,
        }
    }

    fn branch(&self, last: bool, room: usize) -> String {
        let indent = self.info["indent"].as_str().unwrap_or_default();
        let indent = if len(indent) > room { "… " } else { indent };
        let branch = if self.info["last"].as_bool().unwrap_or(last) {
            "└─"
        } else {
            "├─"
        };
        format!("{indent}{branch}")
    }

    fn tree_row(
        &self,
        w: usize,
        last: Option<bool>,
        t: u64,
        selected: bool,
        view: &View,
        depth: usize,
    ) -> Vec<Line> {
        let (_, mark, state) = self.state(view.closed);
        let mut row = Line::new(ACCENT, if selected { "▸" } else { " " });
        if let Some(last) = last {
            row.put(DIM, self.branch(last, w.saturating_sub(38).min(14)));
            row.put(DIM, " ");
        }
        row.put(self.tone(view.closed), format!("{mark} "));
        let start = row.cells;
        let name_w = (w / 5)
            .clamp(10, 14)
            .saturating_sub(start.saturating_sub(6))
            .max(8);
        let name = fit(self.field("name"), name_w);
        row.put(if selected { SELECT } else { BOLD }, name);
        row.put(NORMAL, if w < 60 { " " } else { "  " });
        // Reserve both totals before fitting any optional metadata.
        let used = tokens(self.usage);
        let time = self.work_time(t);
        let token_end = w.saturating_sub(len(&time).max(5) + 2);
        let middle = token_end.saturating_sub(len(&used).max(5) + 1);
        let cli = self.field("backend");
        let actions = show_actions(w, view);
        let text_end = middle.saturating_sub(if actions { 12 } else { 0 });
        if depth == 1 && text_end >= row.cells + 30 {
            row.put(DIM, fit(cli, 8));
        }
        let space = text_end.saturating_sub(row.cells);
        if view.models {
            let model = self.model();
            let effort = self.effort();
            let model = if depth == 1 && space <= len(model) + len(effort) {
                model.rsplit('/').next().unwrap_or(model)
            } else {
                model
            };
            if depth == 1
                && space > len(model) + len(effort)
                && !model.ends_with(&format!("-{effort}"))
            {
                row.put(NORMAL, model);
                row.right(middle, DIM, effort);
            } else {
                row.put(NORMAL, fit(model, space));
            }
        } else {
            let alert = self.alert(t, view.closed);
            let text = if !alert.is_empty() {
                alert.as_str()
            } else if let Some(cause) = self.cause() {
                cause
            } else if self.info["choice_required"] != true
                && matches!(self.field("status"), "done" | "idle")
                && self.role() != self.field("name")
            {
                self.role()
            } else {
                state
            };
            let style = match self.running() {
                true if !alert.is_empty() => WARN,
                true => BOLD,
                false => NORMAL,
            };
            row.put(style, fit(text, space));
        }
        if actions {
            row.resize(middle - 10);
            row.put(WARN, charts::actions(self, t, view.by_turn));
        }
        row.resize(middle);
        row.right(token_end, ACCENT, &used);
        row.right(w, if self.running() { BOLD } else { NORMAL }, &time);
        let mut rows = vec![row];
        if depth >= 2 {
            let mut meta = Line::default();
            meta.pad(start);
            meta.put(ACCENT, fit(cli, if w >= 44 { 8 } else { len(cli) + 1 }));
            let secondary = if !view.models {
                self.model()
            } else if self.running() {
                state
            } else {
                self.role()
            };
            let end = self.effort();
            meta.put(
                NORMAL,
                fit(secondary, w.saturating_sub(meta.cells + len(end) + 2)),
            );
            meta.right(w, DIM, end);
            rows.push(meta);
        }
        if depth >= 3 {
            let mut more = Line::default();
            more.pad(start);
            let activity = if self.running() {
                self.role().to_owned()
            } else if self.activity.tools > 0 {
                format!("Wywołania  {}", self.activity.tools)
            } else {
                String::new()
            };
            let used = format!("Tura  {}", self.turn_time(t));
            more.put(
                DIM,
                fit(&activity, w.saturating_sub(start + len(&used) + 2)),
            );
            more.right(w, DIM, &used);
            rows.push(more);
        }
        rows
    }
}

fn team_label(board: &Snapshot) -> String {
    format!("{}  #{}", board.root.trim_end_matches(" · MCP"), board.id)
}

impl View {
    fn roster(&mut self, w: usize, h: usize, t: u64) -> Vec<Line> {
        let inner = w - 4;
        let spots = self.spots();
        let headings = headings(&spots);
        let count = spots.len() - headings;
        let several = self.boards.len() > 1;
        let room = h - 2;
        let live = if !several && !self.closed && self.boards[0].shared {
            super::super::pages::live(&self.boards[0].id)
        } else {
            String::new()
        };
        let live = live.trim_start_matches(" · ").trim();
        let show_live = !live.is_empty() && room > spots.len();
        let headers = headings
            + if several {
                self.boards.len()
            } else {
                usize::from(show_live)
            };
        let depth = (room.saturating_sub(headers) / count.max(1)).clamp(1, 3);
        let mut items = vec![];
        let mut focus = 0;
        for (b, board) in self.boards.iter().enumerate() {
            if several {
                let mut row = Line::new(BOLD, team_label(board));
                row.right(inner, DIM, &tokens(board.usage));
                items.push(vec![row]);
            } else if show_live {
                items.push(vec![Line::new(ACCENT, format!("◆ {live}"))]);
            }
            // For flat model lists only, reclaim branch cells for the model ID.
            let flat = self.models
                && depth == 1
                && inner < 62
                && board.agents.iter().all(|j| j.info["parent"].is_null());
            for (idx, (_, spot)) in spots.iter().enumerate().filter(|(_, s)| s.0 == b) {
                let selected = idx == self.selected;
                if selected {
                    focus = items.len();
                }
                let i = match *spot {
                    Spot::Agent(i) => i,
                    Spot::Group(g, open) => {
                        let counts = board.counts(g, self.closed);
                        let name = &board.groups[g].name;
                        items.push(vec![heading::row(name, &counts, inner, selected, open)]);
                        continue;
                    }
                };
                let mut rows = board.agents[i].tree_row(
                    inner,
                    (!flat).then_some(i + 1 == board.agents.len()),
                    t,
                    selected,
                    self,
                    depth,
                );
                if depth >= 2 && count * (depth + 1) + headers <= room {
                    rows.push(Line::default());
                }
                items.push(rows);
            }
        }
        if spots.is_empty() && !several {
            items.push(vec![Line::new(DIM, "Czekam na pierwszego agenta…")]);
        }
        // Scroll by complete entries, so a child's model never hangs above its name.
        self.offset = self.offset.min(focus);
        let mut used = items[self.offset..=focus]
            .iter()
            .map(Vec::len)
            .sum::<usize>();
        while used > room && self.offset < focus {
            used -= items[self.offset].len();
            self.offset += 1;
        }
        let mut rest = items[self.offset..].iter().map(Vec::len).sum::<usize>();
        while self.offset > 0 && rest + items[self.offset - 1].len() <= room {
            self.offset -= 1;
            rest += items[self.offset].len();
        }
        let mut body = vec![];
        self.page = 0;
        for item in items.into_iter().skip(self.offset) {
            if body.len() + item.len() > room {
                break;
            }
            body.extend(item);
            self.page += 1;
        }
        let title = if several {
            format!("Sesje  {}", self.boards.len())
        } else {
            team_label(&self.boards[0])
        };
        let title = if self.closed {
            format!("Offline · {title}")
        } else {
            title
        };
        let columns = if show_actions(inner, self) {
            "NARZĘDZIA  TOKENY  CZAS"
        } else {
            "TOKENY  CZAS"
        };
        panel(
            w,
            h,
            &title,
            (if self.closed { WARN } else { DIM }, columns),
            body,
        )
    }

    pub(super) fn dashboard(&mut self, w: usize, h: usize, t: u64) -> Vec<Line> {
        let t = if self.closed { self.closed_at } else { t };
        let spots = self.spots();
        if self.boards.is_empty() {
            let rows = vec![
                Line::new(
                    BOLD,
                    self.message
                        .as_deref()
                        .unwrap_or("Czekam na zespół w tym katalogu."),
                ),
                Line::new(DIM, "Uruchom Parley w drugim panelu."),
            ];
            return panel(w, h, "Zespół", (DIM, ""), rows);
        }
        let Some(&(b, spot)) = spots.get(self.selected).or(spots.last()) else {
            return self.roster(w, h, t);
        };
        let side = w >= 105 && h >= 13 && !self.expanded;
        let tree_w = if side { (w * 55 / 100).min(w - 46) } else { w };
        let tree_h = if self.expanded {
            0
        } else if side {
            h
        } else {
            let headings = headings(&spots);
            let count = spots.len() - headings;
            let headers = headings
                + if self.boards.len() > 1 {
                    self.boards.len()
                } else {
                    0
                };
            let min_detail = if h >= 21 {
                11
            } else if h >= 14 {
                8
            } else {
                4
            };
            let room = h.saturating_sub(min_detail + 2 + headers).max(1);
            let depth = (room / count.max(1)).clamp(1, 3);
            (count * depth + headers + 2).min(h - min_detail)
        };
        let mut tree = if tree_h > 0 {
            self.roster(tree_w, tree_h, t)
        } else {
            vec![]
        };
        let board = &self.boards[b];
        let (dw, dh) = if side {
            (w - tree_w - 1, h)
        } else {
            (w, h - tree_h)
        };
        let profile = match spot {
            Spot::Agent(i) => details::agent(
                &board.agents[i],
                dw,
                dh,
                t,
                self.closed,
                self.expanded,
                self.by_turn,
            ),
            Spot::Group(g, _) => heading::details(
                &board.groups[g].name,
                &board.counts(g, self.closed),
                &board.agents[groups::range(&board.groups, g)],
                (dw, dh),
                self.closed,
            ),
        };
        if side {
            for (row, right) in tree.iter_mut().zip(profile) {
                row.put(NORMAL, " ");
                row.append(right);
            }
        } else {
            tree.extend(profile);
        }
        tree
    }
}
