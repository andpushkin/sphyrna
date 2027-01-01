//! A keyboard of a PC and its controller (i8042). What is typed in the terminal becomes the keys of an American keyboard.
use std::collections::VecDeque;

pub const DATA: u16 = 0x60;
pub const COMMAND: u16 = 0x64;

pub struct Keyboard {
    /// The controller's settings: bit 0 allows interrupts, bit 6 is the translation to the codes of the first PC.
    settings: u8,
    /// A command that waits for a byte: of the controller, or of the keyboard.
    waits: Option<u8>,
    half: Option<u8>,
    answers: VecDeque<u8>,
    codes: VecDeque<u8>,
    /// The keyboard sends keys. Before that they wait.
    on: bool,
}
impl Keyboard {
    pub fn new() -> Keyboard { Keyboard { settings: 0x45, waits: None, half: None, answers: VecDeque::new(), codes: VecDeque::new(), on: false } }
    fn ready(&self) -> bool { !self.answers.is_empty() || self.on && !self.codes.is_empty() }
    fn signal(&self) -> bool { self.settings & 1 != 0 && self.ready() }

    /// Keys as a terminal sends them. Like all that changes something, it says whether to signal an interrupt.
    pub fn typed(&mut self, b: &[u8]) -> bool {
        let before = self.ready();
        self.codes.extend(codes(b));
        !before && self.signal()
    }
    /// A byte, and whether there is one more to signal.
    pub fn read(&mut self, port: u16) -> (u8, bool) {
        if port == COMMAND { return (0x14 | self.ready() as u8, false) }
        let b = self.answers.pop_front().or_else(|| if self.on { self.codes.pop_front() } else { None });
        (b.unwrap_or(0), b.is_some() && self.signal())
    }
    pub fn write(&mut self, port: u16, v: u8) -> bool {
        if port == COMMAND {
            match v {
                0x20 => self.answers.push_back(self.settings),
                0xaa => self.answers.push_back(0x55),
                0xab => self.answers.push_back(0),
                0x60 | 0xd1..=0xd4 => self.waits = Some(v),
                _ => {}
            }
            // An answer of the controller itself comes without an interrupt: whoever asked is waiting.
            return false
        }
        match (self.waits.take(), self.half.take()) {
            (Some(0x60), _) => { self.settings = v; return self.signal() }
            (Some(_), _) => return false,
            (None, Some(_)) => self.answers.push_back(0xfa),
            (None, None) => match v {
                0xff => { self.on = true; self.answers.extend([0xfa, 0xaa]) }
                // What it is: a keyboard, with the second byte translated.
                0xf2 => self.answers.extend([0xfa, 0xab, 0x41]),
                0xee => self.answers.push_back(0xee),
                0xed | 0xf0 | 0xf3 => { self.half = Some(v); self.answers.push_back(0xfa) }
                _ => { if v == 0xf4 { self.on = true } else if v == 0xf5 { self.on = false } self.answers.push_back(0xfa) }
            },
        }
        self.signal()
    }
}

const SHIFT: u8 = 1;
const CONTROL: u8 = 2;
const ALT: u8 = 4;
/// The keys in their rows, without and with shift. The first key of each row has the code beside it.
const ROWS: [(u8, &str, &str); 4] = [(2, "1234567890-=", "!@#$%^&*()_+"), (0x10, "qwertyuiop[]", "QWERTYUIOP{}"), (0x1e, "asdfghjkl;'`", "ASDFGHJKL:\"~"), (0x2b, "\\zxcvbnm,./", "|ZXCVBNM<>?")];

fn character(c: u8) -> Option<(u8, u8)> {
    Some(match c {
        0x1b => (1, 0),
        0x7f | 8 => (0x0e, 0),
        b'\t' => (0x0f, 0),
        b'\r' | b'\n' => (0x1c, 0),
        b' ' => (0x39, 0),
        0 => (0x39, CONTROL),
        1..=26 => { let (k, _) = character(c + 0x60)?; (k, CONTROL) }
        0x1c..=0x1f => { let (k, _) = character(b"\\]6-"[c as usize - 0x1c])?; (k, CONTROL) }
        _ => ROWS.iter().find_map(|(first, plain, shifted)| {
            let at = |s: &str| s.bytes().position(|b| b == c).map(|n| first + n as u8);
            at(plain).map(|k| (k, 0)).or_else(|| at(shifted).map(|k| (k, SHIFT)))
        })?,
    })
}
/// The key at the beginning of this: its code, whether that is one of the later keys, which ones are held with it, and its length here.
fn key(b: &[u8]) -> (Option<(u8, bool, u8)>, usize) {
    if b[0] == 0x1b && b.len() > 2 && (b[1] == b'[' || b[1] == b'O') {
        let end = 2 + b[2..].iter().position(|c| !(c.is_ascii_digit() || *c == b';')).unwrap_or(b.len() - 2);
        let Some(last) = b.get(end) else { return (None, b.len()) };
        let text = std::str::from_utf8(&b[2..end]).unwrap_or("");
        let mut n = text.split(';').map(|n| n.parse::<u8>().unwrap_or(1));
        let (first, held) = (n.next().unwrap_or(1), n.next().unwrap_or(1).wrapping_sub(1));
        let held = held & 1 | (held & 2) << 1 | (held & 4) >> 1;
        // F1 to F10 follow each other, then there is a gap.
        let f = |n: u8| (if n <= 10 { 0x3a + n } else { 0x4c + n }, false);
        let k = match (last, first) {
            (b'A', _) => (0x48, true), (b'B', _) => (0x50, true), (b'C', _) => (0x4d, true), (b'D', _) => (0x4b, true),
            (b'H', _) | (b'~', 1 | 7) => (0x47, true), (b'F', _) | (b'~', 4 | 8) => (0x4f, true),
            (b'~', 2) => (0x52, true), (b'~', 3) => (0x53, true), (b'~', 5) => (0x49, true), (b'~', 6) => (0x51, true),
            (b'P'..=b'S', _) => f(last - b'P' + 1),
            (b'~', 11..=15) => f(first - 10), (b'~', 17..=21) => f(first - 11), (b'~', 23..=24) => f(first - 12),
            (b'Z', _) => return (Some((0x0f, false, SHIFT)), end + 1),
            _ => return (None, end + 1),
        };
        return (Some((k.0, k.1, held)), end + 1)
    }
    // Alt with a key comes as Escape and the key.
    if b[0] == 0x1b && b.len() > 1 && b[1] != 0x1b { return (character(b[1]).map(|(k, h)| (k, false, h | ALT)), 2) }
    (character(b[0]).map(|(k, h)| (k, false, h)), 1)
}
/// Each key goes down and up again, with those that are held.
fn codes(mut b: &[u8]) -> Vec<u8> {
    let mut v = vec![];
    while !b.is_empty() {
        let (k, n) = key(b);
        b = &b[n..];
        let Some((code, later, held)) = k else { continue };
        let with: Vec<u8> = [(SHIFT, 0x2a), (CONTROL, 0x1d), (ALT, 0x38)].into_iter().filter(|h| held & h.0 != 0).map(|h| h.1).collect();
        v.extend(&with);
        for up in [0, 0x80] { if later { v.push(0xe0) } v.push(code | up) }
        v.extend(with.iter().rev().map(|c| c | 0x80))
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(codes(b"aA1!\r"), [0x1e, 0x9e, 0x2a, 0x1e, 0x9e, 0xaa, 2, 0x82, 0x2a, 2, 0x82, 0xaa, 0x1c, 0x9c]);
        assert_eq!(codes(b"/\x03\x1bx"), [0x35, 0xb5, 0x1d, 0x2e, 0xae, 0x9d, 0x38, 0x2d, 0xad, 0xb8]);
        assert_eq!(codes(b"\x1b[A\x1b[3~\x1bOP\x1b[24~\x1b"), [0xe0, 0x48, 0xe0, 0xc8, 0xe0, 0x53, 0xe0, 0xd3, 0x3b, 0xbb, 0x58, 0xd8, 1, 0x81]);
        // Alt-F2 and Ctrl-Right.
        assert_eq!(codes(b"\x1b[1;3Q\x1b[1;5C"), [0x38, 0x3c, 0xbc, 0xb8, 0x1d, 0xe0, 0x4d, 0xe0, 0xcd, 0x9d]);
        for c in 0..=0x7f { assert!(character(c).is_some(), "{c}") }
        for a in 0..=255u8 { for b in 0..=255 { codes(&[0x1b, b'[', a, b]); } }
    }

    /// As Linux finds and uses it.
    #[test]
    fn controller() {
        let mut k = Keyboard::new();
        assert!(!k.typed(b"early"));
        assert_eq!(k.read(COMMAND).0 & 1, 0);
        k.write(COMMAND, 0x20);
        assert_eq!((k.read(COMMAND).0 & 1, k.read(DATA).0), (1, 0x45));
        k.write(COMMAND, 0x60);
        k.write(DATA, 0x44);
        assert!(!k.write(DATA, 0xf2));
        assert_eq!([0; 3].map(|_| k.read(DATA)), [(0xfa, false), (0xab, false), (0x41, false)]);
        k.write(COMMAND, 0x60);
        k.write(DATA, 0x45);
        // Lamps: both bytes are accepted, each with an interrupt.
        assert!(k.write(DATA, 0xed));
        assert_eq!(k.read(DATA), (0xfa, false));
        assert!(k.write(DATA, 2));
        k.read(DATA);
        // Now it is on, and the keys from before come after the answer, one interrupt each.
        assert!(k.write(DATA, 0xf4));
        assert_eq!([0; 3].map(|_| k.read(DATA)), [(0xfa, true), (0x12, true), (0x92, true)]);
    }
}
