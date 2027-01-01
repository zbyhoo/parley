//! Cells with named inks. Only Theme turns them into escape sequences.
use super::{super::width, Pair};

const BACKGROUND: u32 = 0x0A0E1C;
/// Ink::Mark of Pair::Ice, whose high tones are as pale as the usual mark.
const ICE_MARK: u32 = 0x00C8FF;
const STILL: [u32; 11] = [
    0x9DA4B8, 0xA0A7BB, 0xA3AABE, 0xA6ADC0, 0xA9B0C3, 0xACB3C6, 0xB0B7C9, 0xB4BACC, 0xB7BED0,
    0xBBC1D3, 0xBFC5D6,
];
/// From low to high, in the order of Pair.
const TONES: [[u32; 41]; 3] = [
    [
        0x567AD9, 0x547ED9, 0x5281D9, 0x5184D8, 0x5087D8, 0x4F8AD8, 0x4E8DD7, 0x4E90D6, 0x4D93D6,
        0x4E96D5, 0x4E99D4, 0x4F9CD4, 0x509FD3, 0x52A1D2, 0x53A4D2, 0x55A7D1, 0x58A9D0, 0x5AACD0,
        0x5DAFCF, 0x60B1CF, 0x62B4CE, 0x66B7CE, 0x69B9CE, 0x6CBCCE, 0x6FBFCD, 0x72C1CD, 0x75C4CD,
        0x78C7CD, 0x7BC9CE, 0x7ECCCE, 0x81CFCE, 0x85D1CE, 0x88D4CE, 0x8BD7CE, 0x8ED9CE, 0x91DCCE,
        0x95DFCE, 0x98E1CE, 0x9CE4CE, 0x9FE7CE, 0xA3E9CD,
    ],
    [
        0x567AD9, 0x567EDA, 0x5781DB, 0x5884DD, 0x5988DE, 0x5A8BDF, 0x5B8EE0, 0x5D91E1, 0x5E94E2,
        0x6098E3, 0x629BE4, 0x649EE5, 0x66A1E6, 0x68A4E6, 0x6AA7E7, 0x6DAAE8, 0x6FADE9, 0x72B0EA,
        0x75B3EB, 0x77B6EB, 0x7AB9EC, 0x7EBCED, 0x81BFEE, 0x84C2EF, 0x87C5EF, 0x8BC7F0, 0x8FCAF1,
        0x92CDF2, 0x96D0F3, 0x9AD2F3, 0x9ED5F4, 0xA2D8F5, 0xA6DBF6, 0xAADDF7, 0xAEE0F8, 0xB2E3F9,
        0xB7E5FA, 0xBBE8FB, 0xBFEAFC, 0xC4EDFD, 0xC8EFFE,
    ],
    [
        0x567AD9, 0x5A7CDA, 0x5F7DDB, 0x647FDC, 0x6880DD, 0x6D82DE, 0x7183DF, 0x7584DF, 0x7986E0,
        0x7D88E1, 0x8189E2, 0x858BE2, 0x898CE3, 0x8D8EE4, 0x918FE5, 0x9591E6, 0x9993E6, 0x9C94E7,
        0xA096E8, 0xA497E9, 0xA799EA, 0xAB9BEA, 0xAE9CEB, 0xB29EEC, 0xB6A0ED, 0xB9A2EE, 0xBDA3EF,
        0xC0A5F0, 0xC4A7F1, 0xC7A9F2, 0xCBAAF3, 0xCEACF3, 0xD2AEF4, 0xD5B0F5, 0xD8B2F6, 0xDCB3F7,
        0xDFB5F8, 0xE3B7F9, 0xE6B9FA, 0xE9BBFB, 0xEDBDFC,
    ],
];
const ALERTS: [[u32; 21]; 3] = [
    [
        0xA3E9CD, 0xAEE4C3, 0xB9E0B8, 0xC2DBAC, 0xCBD6A1, 0xD3D095, 0xDBCB89, 0xE2C67C, 0xE9C06F,
        0xF0BA61, 0xF1B461, 0xF1AD62, 0xF2A664, 0xF29F65, 0xF29867, 0xF29168, 0xF28A69, 0xF2826A,
        0xF17B6A, 0xF1736B, 0xF06B6C,
    ],
    [
        0xC8EFFE, 0xCDEBEF, 0xD2E6E1, 0xD7E1D3, 0xDBDCC4, 0xDFD6B5, 0xE3D1A6, 0xE6CC96, 0xEAC686,
        0xEDC075, 0xF0BA62, 0xF1B361, 0xF1AC63, 0xF2A464, 0xF29C66, 0xF29567, 0xF28D68, 0xF28569,
        0xF17C6A, 0xF1746B, 0xF06B6C,
    ],
    [
        0xEDBDFC, 0xEDBDEF, 0xEDBDE1, 0xEDBED3, 0xEDBDC5, 0xEEBDB7, 0xEEBDA8, 0xEFBC99, 0xEFBC88,
        0xF0BB77, 0xF0BA63, 0xF1B461, 0xF1AC63, 0xF2A464, 0xF29D66, 0xF29567, 0xF28D68, 0xF28569,
        0xF17C6A, 0xF1746B, 0xF06B6C,
    ],
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::team::monitor) enum Ink {
    Frame,
    White,
    Text,
    Muted,
    Dim,
    Empty,
    Work,
    Ask,
    Fault,
    Done,
    AskFrame,
    FaultFrame,
    Glow,
    Spinner,
    Step,
    /// The time mark on a bar.
    Mark,
    /// 0–10
    Still(u8),
    /// 0–40
    Tone(u8),
    /// 0–20
    Alert(u8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::team::monitor) struct Cell {
    /// '\0' is the second half of a wide character.
    pub(in crate::team::monitor) ch: char,
    pub(in crate::team::monitor) mark: Option<char>,
    pub(in crate::team::monitor) ink: Ink,
    pub(in crate::team::monitor) bold: bool,
}

const BLANK: Cell = Cell {
    ch: ' ',
    mark: None,
    ink: Ink::Text,
    bold: false,
};

fn glyph(c: char) -> Option<(char, usize)> {
    match c {
        '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => Some((' ', 1)),
        c if c.is_control() => Some((' ', 1)),
        '\u{300}'..='\u{36f}' => Some((c, 0)),
        c => match width(c) {
            0 => None,
            n => Some((c, n)),
        },
    }
}

pub(in crate::team::monitor) fn cells(s: &str) -> usize {
    s.chars().filter_map(glyph).map(|(_, n)| n).sum()
}

pub(in crate::team::monitor) fn cut(s: &str, n: usize) -> String {
    if cells(s) <= n {
        return s.into();
    }
    if n == 0 {
        return String::new();
    }
    let mut left = n - 1;
    let mut out = String::new();
    for c in s.chars() {
        let w = glyph(c).map_or(0, |(_, w)| w);
        if w > left {
            break;
        }
        left -= w;
        out.push(c);
    }
    out.push('…');
    out
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::team::monitor) struct Canvas {
    w: usize,
    h: usize,
    cells: Vec<Cell>,
}

impl Canvas {
    pub(in crate::team::monitor) fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            cells: vec![BLANK; w * h],
        }
    }

    pub(in crate::team::monitor) fn width(&self) -> usize {
        self.w
    }

    pub(in crate::team::monitor) fn height(&self) -> usize {
        self.h
    }

    pub(in crate::team::monitor) fn row(&self, y: usize) -> &[Cell] {
        &self.cells[y * self.w..(y + 1) * self.w]
    }

    /// Returns the column after the text, also when it does not fit.
    pub(in crate::team::monitor) fn put(&mut self, x: usize, y: usize, s: &str, ink: Ink) -> usize {
        self.write(x, y, s, ink, false)
    }

    pub(in crate::team::monitor) fn bold(
        &mut self,
        x: usize,
        y: usize,
        s: &str,
        ink: Ink,
    ) -> usize {
        self.write(x, y, s, ink, true)
    }

    fn write(&mut self, mut x: usize, y: usize, s: &str, ink: Ink, bold: bool) -> usize {
        debug_assert!(y < self.h, "row {y} of {}", self.h);
        let mut last = None;
        for (ch, n) in s.chars().filter_map(glyph) {
            if n == 0 {
                if let Some(i) = last {
                    let cell: &mut Cell = &mut self.cells[i];
                    if cell.ch == ' ' {
                        cell.ink = ink;
                        cell.bold = bold;
                    }
                    cell.mark = cell.mark.or(Some(ch));
                }
                continue;
            }
            last = None;
            if y < self.h && x + n <= self.w {
                let i = y * self.w + x;
                if self.cells[i].ch == '\0' {
                    self.cells[i - 1] = BLANK;
                }
                if x + n < self.w && self.cells[i + n].ch == '\0' {
                    self.cells[i + n] = BLANK;
                }
                let cell = Cell {
                    ch,
                    mark: None,
                    ink,
                    bold,
                };
                self.cells[i] = if ch == ' ' { BLANK } else { cell };
                if n == 2 {
                    self.cells[i + 1] = Cell { ch: '\0', ..cell };
                }
                last = Some(i);
            }
            x += n;
        }
        x
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::team::monitor) enum Depth {
    True,
    /// The palette of 256 colors.
    Indexed,
    /// The colors of the terminal on its own background.
    Basic,
    Mono,
}

pub(in crate::team::monitor) fn depth() -> Depth {
    depth_of(|name| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned()))
}

fn depth_of(env: impl Fn(&str) -> Option<String>) -> Depth {
    let is = |name: &str, known: &[&str]| {
        env(name).is_some_and(|v| known.iter().any(|k| v.eq_ignore_ascii_case(k)))
    };
    if env("NO_COLOR").is_some() || is("TERM", &["dumb"]) {
        return Depth::Mono;
    }
    let programs = ["rex", "ghostty", "WezTerm", "iTerm.app", "kitty", "vscode"];
    if is("COLORTERM", &["truecolor", "24bit"]) || is("TERM_PROGRAM", &programs) {
        Depth::True
    } else if env("TERM").is_some_and(|term| term.contains("256color")) {
        Depth::Indexed
    } else {
        Depth::Basic
    }
}

const fn far(a: [u32; 3], b: [u32; 3]) -> u32 {
    let dr = a[0].abs_diff(b[0]);
    let dg = a[1].abs_diff(b[1]);
    let db = a[2].abs_diff(b[2]);
    dr * dr + dg * dg + db * db
}

const fn nearest_level(v: u32) -> usize {
    const LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
    let mut best = 0;
    let mut best_d = LEVELS[0].abs_diff(v);
    let mut i = 1;
    while i < 6 {
        let d = LEVELS[i].abs_diff(v);
        if d < best_d {
            best = i;
            best_d = d;
        }
        i += 1;
    }
    best
}

/// The nearest color of the 6×6×6 cube or of the gray ramp.
const fn indexed(rgb: u32) -> u8 {
    const LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
    let want = [rgb >> 16, rgb >> 8 & 255, rgb & 255];
    let cube = [
        nearest_level(want[0]),
        nearest_level(want[1]),
        nearest_level(want[2]),
    ];
    let mut gray = 0u8;
    let mut gray_d = far([8; 3], want);
    let mut i = 1u8;
    while i < 24 {
        let d = far([8 + 10 * (i as u32); 3], want);
        if d < gray_d {
            gray = i;
            gray_d = d;
        }
        i += 1;
    }
    let cube_d = far([LEVELS[cube[0]], LEVELS[cube[1]], LEVELS[cube[2]]], want);
    if gray_d < cube_d {
        232 + gray
    } else {
        (16 + 36 * cube[0] + 6 * cube[1] + cube[2]) as u8
    }
}

const fn indexed_table<const N: usize>(rgb: [u32; N]) -> [u8; N] {
    let mut out = [0; N];
    let mut i = 0;
    while i < N {
        out[i] = indexed(rgb[i]);
        i += 1;
    }
    out
}

const BACKGROUND_INDEXED: u8 = indexed(BACKGROUND);
const STILL_INDEXED: [u8; 11] = indexed_table(STILL);
const TONES_INDEXED: [[u8; 41]; 3] = [
    indexed_table(TONES[0]),
    indexed_table(TONES[1]),
    indexed_table(TONES[2]),
];
const ALERTS_INDEXED: [[u8; 21]; 3] = [
    indexed_table(ALERTS[0]),
    indexed_table(ALERTS[1]),
    indexed_table(ALERTS[2]),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::team::monitor) struct Theme {
    pub(in crate::team::monitor) pair: Pair,
    pub(in crate::team::monitor) depth: Depth,
}

impl Theme {
    /// Pass no `prev` after a change of the theme: cells know only the names of inks.
    pub(in crate::team::monitor) fn paint(&self, prev: Option<&Canvas>, next: &Canvas) -> String {
        let prev = prev.filter(|p| (p.width(), p.height()) == (next.width(), next.height()));
        let mut out = String::new();
        if prev.is_none() {
            out.push_str(&self.style(BLANK.ink, false));
            out.push_str("\x1b[2J");
        }
        for y in 0..next.h {
            let row = next.row(y);
            let Some(prev) = prev else {
                self.segment(&mut out, row, y, 0, next.w);
                continue;
            };
            let old = prev.row(y);
            let mut changed = (0..next.w).filter(|&x| old[x] != row[x]).peekable();
            while let Some(start) = changed.next() {
                let mut end = start;
                while let Some(x) = changed.next_if(|x| x - end <= 5) {
                    end = x;
                }
                let start = start - usize::from(row[start].ch == '\0');
                self.segment(&mut out, row, y, start, end + 1);
            }
        }
        Self::sync(out)
    }

    pub(in crate::team::monitor) fn paint_spinners(&self, picture: &super::Picture) -> String {
        let mut out = String::new();
        for spot in &picture.spinners {
            self.segment(
                &mut out,
                picture.canvas.row(spot.y),
                spot.y,
                spot.x,
                spot.x + 1,
            );
        }
        Self::sync(out)
    }

    fn sync(out: String) -> String {
        if out.is_empty() {
            return out;
        }
        format!("\x1b[?2026h{out}\x1b[0m\x1b[?2026l")
    }

    fn segment(&self, out: &mut String, row: &[Cell], y: usize, from: usize, to: usize) {
        out.push_str(&format!("\x1b[{};{}H", y + 1, from + 1));
        // Dim cannot tell an empty cell from a full one.
        let plain = matches!(self.depth, Depth::Basic | Depth::Mono);
        let mut last = None;
        for cell in &row[from..to] {
            if cell.ch == '\0' {
                continue;
            }
            let style = (cell.ink, cell.bold);
            // Only unmarked spaces look the same in every style.
            if last.is_none() || (cell.ch != ' ' || cell.mark.is_some()) && last != Some(style) {
                out.push_str(&self.style(cell.ink, cell.bold));
                last = Some(style);
            }
            out.push(match cell.ch {
                '■' if plain && cell.ink == Ink::Empty => '·',
                '▁'..='▅' if plain && cell.ink == Ink::Empty => ' ',
                ch => ch,
            });
            out.extend(cell.mark);
        }
    }

    fn style(&self, ink: Ink, bold: bool) -> String {
        let weight = if bold { "1;" } else { "" };
        let rgb = |c: u32| format!("{};{};{}", c >> 16, c >> 8 & 255, c & 255);
        match self.depth {
            Depth::True => format!(
                "\x1b[0;{weight}48;2;{};38;2;{}m",
                rgb(BACKGROUND),
                rgb(self.color(ink))
            ),
            Depth::Indexed => format!(
                "\x1b[0;{weight}48;5;{};38;5;{}m",
                BACKGROUND_INDEXED,
                self.indexed_color(ink)
            ),
            Depth::Basic => {
                let color = match ink {
                    Ink::Ask | Ink::AskFrame | Ink::Alert(0..=10) => ";33",
                    Ink::Fault | Ink::FaultFrame | Ink::Alert(_) => ";31",
                    Ink::Done => ";32",
                    Ink::Work | Ink::Glow | Ink::Spinner | Ink::Tone(_) => ";36",
                    _ => "",
                };
                let weight = match ink {
                    _ if bold => ";1",
                    Ink::White | Ink::Mark => ";1",
                    Ink::AskFrame | Ink::FaultFrame => ";2",
                    Ink::Frame | Ink::Muted | Ink::Dim | Ink::Empty | Ink::Still(_) => ";2",
                    _ => "",
                };
                format!("\x1b[0{weight}{color}m")
            }
            Depth::Mono => match ink {
                _ if bold => "\x1b[0;1m",
                Ink::White | Ink::Mark | Ink::Ask | Ink::Fault => "\x1b[0;1m",
                Ink::Frame | Ink::Muted | Ink::Dim | Ink::Empty | Ink::Still(_) => "\x1b[0;2m",
                _ => "\x1b[0m",
            }
            .into(),
        }
    }

    const fn fixed_color(ink: Ink) -> u32 {
        match ink {
            Ink::Frame => 0x4D5D94,
            Ink::White => 0xF4F6FF,
            Ink::Text => 0xCDD5EF,
            Ink::Muted => 0x9DA9D2,
            Ink::Dim => 0x7784BC,
            Ink::Empty => 0x232C50,
            Ink::Work => 0x4FD3F7,
            Ink::Ask => 0xFFC04A,
            Ink::Fault => 0xFF5C7A,
            Ink::Done => 0x4BE39A,
            Ink::AskFrame => 0xC2943E,
            Ink::FaultFrame => 0xA94159,
            Ink::Glow => 0x41ACCB,
            Ink::Spinner => 0x99E3FB,
            Ink::Step => 0xB0BBDE,
            Ink::Mark => 0xB4EEFF,
            Ink::Still(_) | Ink::Tone(_) | Ink::Alert(_) => 0,
        }
    }

    fn color(&self, ink: Ink) -> u32 {
        let at = |table: &[u32], i: u8| table[usize::from(i).min(table.len() - 1)];
        match ink {
            Ink::Still(i) => at(&STILL, i),
            Ink::Tone(i) => at(&TONES[self.pair as usize], i),
            Ink::Alert(i) => at(&ALERTS[self.pair as usize], i),
            Ink::Mark if self.pair == Pair::Ice => ICE_MARK,
            fixed => Self::fixed_color(fixed),
        }
    }

    fn indexed_color(&self, ink: Ink) -> u8 {
        let at = |table: &[u8], i: u8| table[usize::from(i).min(table.len() - 1)];
        match ink {
            Ink::Frame => const { indexed(Self::fixed_color(Ink::Frame)) },
            Ink::White => const { indexed(Self::fixed_color(Ink::White)) },
            Ink::Text => const { indexed(Self::fixed_color(Ink::Text)) },
            Ink::Muted => const { indexed(Self::fixed_color(Ink::Muted)) },
            Ink::Dim => const { indexed(Self::fixed_color(Ink::Dim)) },
            Ink::Empty => const { indexed(Self::fixed_color(Ink::Empty)) },
            Ink::Work => const { indexed(Self::fixed_color(Ink::Work)) },
            Ink::Ask => const { indexed(Self::fixed_color(Ink::Ask)) },
            Ink::Fault => const { indexed(Self::fixed_color(Ink::Fault)) },
            Ink::Done => const { indexed(Self::fixed_color(Ink::Done)) },
            Ink::AskFrame => const { indexed(Self::fixed_color(Ink::AskFrame)) },
            Ink::FaultFrame => const { indexed(Self::fixed_color(Ink::FaultFrame)) },
            Ink::Glow => const { indexed(Self::fixed_color(Ink::Glow)) },
            Ink::Spinner => const { indexed(Self::fixed_color(Ink::Spinner)) },
            Ink::Step => const { indexed(Self::fixed_color(Ink::Step)) },
            Ink::Mark if self.pair == Pair::Ice => const { indexed(ICE_MARK) },
            Ink::Mark => const { indexed(Self::fixed_color(Ink::Mark)) },
            Ink::Still(i) => at(&STILL_INDEXED, i),
            Ink::Tone(i) => at(&TONES_INDEXED[self.pair as usize], i),
            Ink::Alert(i) => at(&ALERTS_INDEXED[self.pair as usize], i),
        }
    }
}

#[cfg(test)]
pub(super) fn locale() {
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"C.UTF-8".as_ptr());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: Theme = Theme {
        pair: Pair::Mint,
        depth: Depth::True,
    };

    fn text(canvas: &Canvas, y: usize) -> String {
        let cells = canvas.row(y).iter().filter(|c| c.ch != '\0');
        cells.flat_map(|c| [Some(c.ch), c.mark]).flatten().collect()
    }

    #[test]
    fn length_and_position_agree() {
        locale();
        for (s, n) in [
            ("zażółć", 6),
            ("z\u{307}ołw", 4),
            ("日本語", 6),
            ("a\x1b[2Jb", 6),
            ("\u{202e}abc\u{2066}", 5),
            ("a\u{200d}b\u{fe0f}", 2),
            ("\u{301}", 0),
        ] {
            let mut canvas = Canvas::new(20, 1);
            assert_eq!(cells(s), n, "{s:?}");
            assert_eq!(canvas.put(3, 0, s, Ink::Text), 3 + n, "{s:?}");
            for room in 0..8 {
                assert!(cells(&cut(s, room)) <= room, "{s:?} {room}");
            }
        }
        assert_eq!(cut("日本語", 4), "日…");
        assert_eq!(cut("z\u{307}z\u{307}z\u{307}", 2), "z\u{307}…");
        assert_eq!(cut("abc", 3), "abc");
    }

    #[test]
    fn wide_characters_never_leave_a_half() {
        locale();
        let mut canvas = Canvas::new(6, 1);
        canvas.put(0, 0, "日本語", Ink::Text);
        canvas.put(1, 0, "x", Ink::Text);
        canvas.put(4, 0, "y", Ink::Text);
        assert_eq!(text(&canvas, 0), " x本y ");
        canvas.put(3, 0, "語", Ink::Text);
        assert_eq!(text(&canvas, 0), " x 語 ");
        assert_eq!(canvas.put(5, 0, "日z", Ink::Text), 8);
        assert_eq!(text(&canvas, 0), " x 語 ");
    }

    #[test]
    fn combining_mark_on_a_space_uses_its_own_style() {
        let mut canvas = Canvas::new(2, 1);
        canvas.bold(0, 0, "X", Ink::White);
        canvas.put(1, 0, " \u{301}", Ink::Dim);
        let expected = format!("X{} \u{301}", THEME.style(Ink::Dim, false));
        let blank = Canvas::new(2, 1);
        for prev in [None, Some(&blank)] {
            assert!(THEME.paint(prev, &canvas).contains(&expected));
        }
    }

    #[test]
    fn paints_only_what_changed() {
        locale();
        let mut old = Canvas::new(30, 3);
        old.put(0, 1, "日本 abcdefghijkl", Ink::Text);
        let full = THEME.paint(None, &old);
        assert!(full.starts_with("\x1b[?2026h") && full.contains("\x1b[2J"));
        assert!(full.ends_with("\x1b[0m\x1b[?2026l"));
        assert!(full.contains("日本 abcdefghijkl"));
        assert_eq!(THEME.paint(Some(&old), &old), "");
        assert!(THEME.paint(Some(&Canvas::new(29, 3)), &old) == full);

        let style = "\x1b[0;1;48;2;10;14;28;38;2;244;246;255m";
        let mut new = old.clone();
        new.bold(7, 1, "X", Ink::White);
        assert_eq!(
            THEME.paint(Some(&old), &new),
            format!("\x1b[?2026h\x1b[2;8H{style}X\x1b[0m\x1b[?2026l")
        );
        // Four equal cells join two changes, five do not.
        new.bold(12, 1, "X", Ink::White);
        assert_eq!(THEME.paint(Some(&old), &new).matches('H').count(), 1);
        new.bold(18, 1, "X", Ink::White);
        assert_eq!(THEME.paint(Some(&old), &new).matches('H').count(), 2);

        let mut first = Canvas::new(8, 1);
        first.put(0, 0, "a日", Ink::Text);
        let mut second = first.clone();
        second.cells[2].ink = Ink::Ask;
        assert!(THEME.paint(Some(&first), &second).contains("\x1b[1;2H"));
    }

    #[test]
    fn terminals_and_styles() {
        let of = |vars: &[(&str, &str)]| {
            depth_of(|name| {
                let found = vars.iter().find(|(key, _)| *key == name);
                found.map(|(_, value)| value.to_string())
            })
        };
        assert_eq!(of(&[("COLORTERM", "truecolor")]), Depth::True);
        assert_eq!(of(&[("TERM_PROGRAM", "rex")]), Depth::True);
        assert_eq!(of(&[("COLORTERM", "24bit"), ("NO_COLOR", "")]), Depth::Mono);
        assert_eq!(of(&[("COLORTERM", "24bit"), ("TERM", "dumb")]), Depth::Mono);
        assert_eq!(of(&[("TERM", "dumb")]), Depth::Mono);
        assert_eq!(of(&[("TERM", "xterm-256color")]), Depth::Indexed);
        assert_eq!(
            of(&[("TERM", "xterm-256color"), ("NO_COLOR", "1")]),
            Depth::Mono
        );
        assert_eq!(of(&[("TERM", "xterm")]), Depth::Basic);
        assert_eq!(of(&[]), Depth::Basic);

        let mono = Theme {
            depth: Depth::Mono,
            ..THEME
        };
        let mut canvas = Canvas::new(8, 1);
        canvas.put(0, 0, "■▅", Ink::Empty);
        canvas.put(2, 0, "■", Ink::Tone(3));
        canvas.put(3, 0, "▅", Ink::Step);
        let out = mono.paint(None, &canvas);
        assert!(out.contains("\x1b[0;2m· \x1b[0m■\x1b[0m▅"), "{out:?}");
        assert!(!out.contains("38;") && !out.contains("48;"));

        for (rgb, want) in [
            (0xFFFFFF, 231),
            (0x000000, 16),
            (0x808080, 244),
            (0xFF0000, 196),
            (BACKGROUND, 233),
        ] {
            assert_eq!(indexed(rgb), want, "{rgb:06X}");
        }
        let palette = Theme {
            depth: Depth::Indexed,
            ..THEME
        };
        assert_eq!(
            palette.style(Ink::White, true),
            "\x1b[0;1;48;5;233;38;5;231m"
        );
        assert!(palette.paint(None, &canvas).contains("■"));

        let basic = Theme {
            depth: Depth::Basic,
            ..THEME
        };
        for (ink, want) in [
            (Ink::Text, "\x1b[0m"),
            (Ink::White, "\x1b[0;1m"),
            (Ink::Frame, "\x1b[0;2m"),
            (Ink::Still(5), "\x1b[0;2m"),
            (Ink::Ask, "\x1b[0;33m"),
            (Ink::AskFrame, "\x1b[0;2;33m"),
            (Ink::FaultFrame, "\x1b[0;2;31m"),
            (Ink::Tone(40), "\x1b[0;36m"),
            (Ink::Alert(0), "\x1b[0;33m"),
            (Ink::Alert(20), "\x1b[0;31m"),
        ] {
            assert_eq!(basic.style(ink, false), want);
        }
        assert_eq!(basic.style(Ink::Fault, true), "\x1b[0;1;31m");
        assert!(basic.paint(None, &canvas).contains("\x1b[0;2m· "));

        for (pair, top) in [
            (Pair::Mint, "163;233;205"),
            (Pair::Ice, "200;239;254"),
            (Pair::Heather, "237;189;252"),
        ] {
            let theme = Theme { pair, ..THEME };
            assert!(theme.style(Ink::Tone(40), false).contains(top));
            assert!(theme.style(Ink::Alert(0), false).contains(top));
        }

        assert_eq!(BACKGROUND_INDEXED, indexed(BACKGROUND));
        let fixed = [
            Ink::Frame,
            Ink::White,
            Ink::Text,
            Ink::Muted,
            Ink::Dim,
            Ink::Empty,
            Ink::Work,
            Ink::Ask,
            Ink::Fault,
            Ink::Done,
            Ink::AskFrame,
            Ink::FaultFrame,
            Ink::Glow,
            Ink::Spinner,
            Ink::Step,
            Ink::Mark,
        ];
        for pair in [Pair::Mint, Pair::Ice, Pair::Heather] {
            let theme = Theme {
                pair,
                depth: Depth::Indexed,
            };
            for ink in fixed
                .into_iter()
                .chain((0..=12).map(Ink::Still))
                .chain((0..=45).map(Ink::Tone))
                .chain((0..=25).map(Ink::Alert))
            {
                assert_eq!(
                    theme.indexed_color(ink),
                    indexed(theme.color(ink)),
                    "{pair:?} {ink:?}"
                );
            }
        }
    }
}
