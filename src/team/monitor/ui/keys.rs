//! Terminal input shared by both monitors. A sequence may arrive in pieces, and
//! its bytes must never act as separate shortcuts.

#[derive(Debug, PartialEq, Eq)]
pub(in crate::team::monitor) enum Key {
    Byte(u8),
    /// A navigation key, named by its letter shortcut. Never text for a filter.
    Nav(u8),
}

/// Waits without input, 150 ms each, after which an unfinished sequence is lost.
const EXPIRE: u8 = 4;
/// Bytes of a filter.
const QUERY: usize = 160;

#[derive(Default)]
pub(in crate::team::monitor) struct Reader {
    seq: Vec<u8>,
    quiet: u8,
}

impl Reader {
    pub fn read(&mut self, bytes: &[u8]) -> Vec<Key> {
        self.quiet = 0;
        let mut keys = vec![];
        for &c in bytes {
            if c == 27 {
                if self.seq == [27] {
                    keys.push(Key::Byte(27));
                }
                self.seq = vec![27];
                continue;
            }
            if self.seq == [27] {
                if matches!(c, b'[' | b'O') {
                    self.seq.push(c);
                    continue;
                }
                keys.push(Key::Byte(27));
                self.seq.clear();
            }
            // Control and non-ASCII bytes cannot continue a sequence.
            if self.seq.is_empty() || !(0x20..=0x7e).contains(&c) {
                self.seq.clear();
                keys.push(Key::Byte(c));
                continue;
            }
            // ESC O takes exactly one byte.
            let last = c >= 0x40 || self.seq == [27, b'O'];
            // Drop the excess of an overlong sequence, but still find its end.
            if self.seq.len() < 32 {
                self.seq.push(c);
            }
            if !last {
                continue;
            }
            let key = match std::mem::take(&mut self.seq).as_slice() {
                b"\x1b[A" | b"\x1bOA" => b'k',
                b"\x1b[B" | b"\x1bOB" => b'j',
                b"\x1b[5~" => b'u',
                b"\x1b[6~" => b'd',
                b"\x1b[H" | b"\x1bOH" | b"\x1b[1~" | b"\x1b[7~" => b'g',
                b"\x1b[F" | b"\x1bOF" | b"\x1b[4~" | b"\x1b[8~" => b'G',
                _ => continue,
            };
            keys.push(Key::Nav(key));
        }
        keys
    }

    pub fn pending(&self) -> bool {
        !self.seq.is_empty()
    }

    /// No more input for now. Only a lone ESC is a key press. An unfinished
    /// sequence gets some time for its end, then it must not swallow other keys.
    pub fn timeout(&mut self) -> bool {
        let pressed = self.seq == [27];
        self.quiet = self.quiet.saturating_add(1);
        if pressed || self.quiet >= EXPIRE {
            self.seq.clear();
        }
        pressed
    }
}

/// Backspace or a typed byte of a filter. Only whole characters fit the limit.
pub(in crate::team::monitor) fn edit(query: &mut Vec<u8>, c: u8) {
    let partial = |query: &[u8]| std::str::from_utf8(query).is_err();
    match c {
        8 | 127 => {
            query.pop();
            while partial(query) {
                query.pop();
            }
        }
        // The rest of a character whose first byte was accepted.
        0x80..=0xbf => {
            if partial(query) && query.len() < QUERY {
                query.push(c);
            }
        }
        32.. => {
            while partial(query) {
                query.pop();
            }
            let size = match c {
                0xf0.. => 4,
                0xe0.. => 3,
                0xc0.. => 2,
                _ => 1,
            };
            if query.len() + size <= QUERY {
                query.push(c);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequences_split_anywhere_are_one_key_or_nothing() {
        let cases: [(&[u8], Option<u8>); 11] = [
            (b"\x1b[A", Some(b'k')),
            (b"\x1bOB", Some(b'j')),
            (b"\x1b[5~", Some(b'u')),
            (b"\x1b[6~", Some(b'd')),
            (b"\x1b[1~", Some(b'g')),
            (b"\x1bOF", Some(b'G')),
            (b"\x1b[2~", None),
            (b"\x1b[3~", None),
            (b"\x1b[3;5~", None),
            (b"\x1b[1;5A", None),
            (b"\x1b[15~", None),
        ];
        for (seq, expected) in cases {
            for cut in 1..=seq.len() {
                let mut r = Reader::default();
                let mut keys = r.read(&seq[..cut]);
                // The pause after a lone ESC is the one ambiguous case.
                if cut > 1 {
                    assert!(!r.timeout(), "{seq:?} at {cut}");
                }
                keys.extend(r.read(&seq[cut..]));
                keys.extend(r.read(b"x"));
                let mut wanted: Vec<_> = expected.map(Key::Nav).into_iter().collect();
                wanted.push(Key::Byte(b'x'));
                assert_eq!(keys, wanted, "{seq:?} at {cut}");
            }
        }
    }

    #[test]
    fn escape_alone_and_interrupted_sequences_do_not_lose_keys() {
        let mut r = Reader::default();
        assert!(r.read(b"\x1b").is_empty());
        assert!(r.timeout() && !r.timeout());
        assert_eq!(r.read(b"\x1bq"), [Key::Byte(27), Key::Byte(b'q')]);
        assert_eq!(r.read(b"\x1b\x1b[A"), [Key::Byte(27), Key::Nav(b'k')]);
        assert_eq!(r.read(b"\x1b[\x03"), [Key::Byte(3)]);
        let mut long = b"\x1b[".to_vec();
        long.extend([b'1'; 80]);
        long.extend(b"~3");
        assert_eq!(r.read(&long), [Key::Byte(b'3')]);
    }

    #[test]
    fn unfinished_sequences_expire_and_escape_o_takes_one_byte() {
        let cases: [&[u8]; 4] = [b"\x1b[", b"\x1b[3", b"\x1b[1;5", b"\x1bO"];
        for start in cases {
            let mut r = Reader::default();
            assert!(r.read(start).is_empty());
            for _ in 0..EXPIRE {
                assert!(!r.timeout(), "{start:?}");
            }
            assert_eq!(r.read(b"q"), [Key::Byte(b'q')], "{start:?}");
        }
        let mut r = Reader::default();
        assert_eq!(r.read(b"\x1bO5q"), [Key::Byte(b'q')]);
        assert_eq!(r.read(b"\x1bOPq"), [Key::Byte(b'q')]);
    }

    #[test]
    fn a_full_filter_never_ends_inside_a_character() {
        for (free, text, added) in [
            (1, "ż", 0),
            (2, "żż", 2),
            (2, "測a", 1),
            (3, "🦀b", 1),
            (4, "🦀b", 4),
        ] {
            let mut query = vec![b'a'; QUERY - free];
            for c in text.bytes() {
                edit(&mut query, c);
            }
            assert!(std::str::from_utf8(&query).is_ok(), "{free} {text}");
            assert_eq!(query.len(), QUERY - free + added, "{free} {text}");
        }
        // Damaged input does not stay in the filter either.
        let mut query = vec![];
        for c in [0xc5, b'a', 0xbc, 0xe6, 127] {
            edit(&mut query, c);
        }
        assert_eq!(query, b"a");
    }
}
