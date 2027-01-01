//! The text screen of a PC (VGA), shown on the terminal. Its text is in the guest's memory, and nobody has to stop for it:
//! a thread looks at it now and then, and draws the lines that have changed.
use crate::terminal::Front;
use sphyrna_mem::Ram;
use std::fmt::Write as _;
use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

const TEXT: u64 = 0xb_8000;
const TEXT_SIZE: u64 = 0x8000;
/// Where a guest puts the shapes of the characters: 32 bytes for each.
const SHAPES: u64 = 0xa_0000;
pub const COLUMNS: usize = 80;

pub const FIRST: u16 = 0x3c0;
pub const LAST: u16 = 0x3df;

/// The registers that say what is shown. The guest's processor writes them, and the thread reads them.
#[derive(Default)]
struct Registers { control: [AtomicU8; 32], sequence: [AtomicU8; 8] }

/// The registers, which remember what they are told and do little else.
pub struct Screen {
    shared: Arc<Registers>,
    front: Arc<Front>,
    select: [u8; 4],
    graphics: [u8; 16],
    attributes: [u8; 32],
    /// The port for attributes takes a number and a value in turns.
    second: bool,
    other: u8,
    beam: u8,
}
impl Screen {
    pub fn new(ram: Arc<Ram>, front: Arc<Front>, lines: usize) -> std::io::Result<Screen> {
        let shared = Arc::new(Registers::default());
        let (r, f) = (shared.clone(), front.clone());
        std::thread::Builder::new().name("screen".into()).spawn(move || {
            let mut p = Painter { lines, ..Painter::default() };
            loop {
                std::thread::sleep(Duration::from_millis(30));
                if !f.on_screen() { p.shown.clear(); continue }
                let s = p.draw(&ram, &r);
                if !s.is_empty() { let mut o = std::io::stdout().lock(); let _ = o.write_all(s.as_bytes()).and_then(|_| o.flush()); }
            }
        })?;
        Ok(Screen { shared, front, select: [0; 4], graphics: [0; 16], attributes: [0; 32], second: false, other: 0x67, beam: 0 })
    }
    pub fn read(&mut self, port: u16) -> u8 {
        match port {
            0x3c0 => self.select[0],
            0x3c1 => self.attributes[self.select[0] as usize & 31],
            0x3c4 => self.select[1],
            0x3c5 => self.shared.sequence[self.select[1] as usize & 7].load(Relaxed),
            0x3cc => self.other,
            0x3ce => self.select[2],
            0x3cf => self.graphics[self.select[2] as usize & 15],
            0x3d4 => self.select[3],
            0x3d5 => self.shared.control[self.select[3] as usize & 31].load(Relaxed),
            // Some wait for the beam to be between two lines or pictures, and others for it not to be.
            0x3da => { self.second = false; self.beam ^= 9; self.beam }
            _ => 0xff,
        }
    }
    pub fn write(&mut self, port: u16, size: usize, v: u32) {
        let b = v as u8;
        match port {
            0x3c0 => { self.second = !self.second; if self.second { self.select[0] = b } else { self.attributes[self.select[0] as usize & 31] = b } }
            0x3c2 => self.other = b,
            0x3c4 => self.select[1] = b,
            0x3c5 => self.shared.sequence[self.select[1] as usize & 7].store(b, Relaxed),
            0x3ce => self.select[2] = b,
            0x3cf => self.graphics[self.select[2] as usize & 15] = b,
            0x3d4 => self.select[3] = b,
            // The place of the cursor is the first that anyone sets who shows something.
            0x3d5 => { self.shared.control[self.select[3] as usize & 31].store(b, Relaxed); if self.select[3] == 0xf { self.front.works() } }
            _ => {}
        }
        // A number and its value at once.
        if size == 2 && [0x3c4, 0x3ce, 0x3d4].contains(&port) { self.write(port + 1, 1, v >> 8) }
    }
}

#[derive(Default)]
struct Painter {
    lines: usize,
    /// The lines as they were drawn last, and the cursor.
    shown: Vec<String>,
    cursor: Option<(usize, usize)>,
}
impl Painter {
    /// What to send to the terminal so that it shows what the screen does.
    fn draw(&mut self, ram: &Ram, r: &Registers) -> String {
        let get = |n: usize| r.control[n].load(Relaxed) as u64;
        let pair = |n| get(n) << 8 | get(n + 1);
        let maps = r.sequence[3].load(Relaxed) as u64;
        // Two sets of shapes, which bit 3 of the colour chooses from if they are not the same.
        let map = |n: u64| SHAPES + (n & 3) * 0x4000 + (n >> 2) * 0x2000;
        let (a, b) = (map(maps >> 2 & 3 | maps >> 3 & 4), map(maps & 3 | maps >> 2 & 4));
        let shape = |set: u64, n: u8| std::array::from_fn(|k| ram.read::<u8>(set + 32 * n as u64 + k as u64));
        let own = shape(b, b'A') != [0; 16];
        // Without shapes of its own the guest has those of the first PC, and their order can also be that of its own.
        let old = !own || recognize(&shape(b, 0xdb)) == Some('█') && recognize(&shape(b, 0xc4)) == Some('─');
        let first = pair(0xc);
        let mut out = String::new();
        let new = self.shown.len() != self.lines;
        if new { out += "\x1b[0m\x1b[2J"; self.shown = vec![String::new(); self.lines]; self.cursor = None }
        for y in 0..self.lines {
            let mut line = String::new();
            let mut colour = 7;
            for x in 0..COLUMNS {
                let c: u16 = ram.read(TEXT + 2 * (first + (y * COLUMNS + x) as u64) % TEXT_SIZE);
                let two = a != b;
                let set = if two && c & 0x800 != 0 { a } else { b };
                let look = (c >> 8) as u8 & if two { 0xf7 } else { 0xff };
                if look != colour { colour = look; line += &colours(look) }
                let n = c as u8;
                line.push(if (0x20..0x7f).contains(&n) && set == b { n as char } else {
                    let known = if own { recognize(&shape(set, n)) } else { None };
                    known.unwrap_or_else(|| if set == b && old { OLD.chars().nth(n as usize).unwrap() } else { '?' })
                })
            }
            if colour != 7 { line += "\x1b[0m" }
            if line != self.shown[y] { let _ = write!(out, "\x1b[{};1H{line}", y + 1); self.shown[y] = line }
        }
        let at = (pair(0xe).wrapping_sub(first) & 0x3fff) as usize;
        let hidden = get(0xa) & 0x20 != 0 || get(0xa) & 31 > get(0xb) & 31;
        let cursor = (!hidden && at < self.lines * COLUMNS).then_some((at / COLUMNS + 1, at % COLUMNS + 1));
        if out.is_empty() && cursor == self.cursor { return out }
        match cursor { Some((y, x)) => { let _ = write!(out, "\x1b[{y};{x}H\x1b[?25h"); } None => out += "\x1b[?25l" }
        self.cursor = cursor;
        out
    }
}

/// The codes of a terminal for the colours of a character.
pub(crate) fn colours(c: u8) -> String {
    // Blue is 1 here and 4 on a terminal. Plain grey on black is whatever the terminal has.
    let swap = |c: u8| (c & 1) << 2 | c & 2 | (c & 4) >> 2;
    if c == 7 { return "\x1b[0m".to_string() }
    format!("\x1b[0;{};{}m", swap(c) + if c & 8 != 0 { 90 } else { 30 }, swap(c >> 4) + 40)
}

/// Frames, blocks and arrows, by their shape of 8 x 16 dots: programs bring characters of their own, and only the guest knows their names.
fn recognize(s: &[u8; 16]) -> Option<char> {
    let all = |r: std::ops::Range<usize>, v: u8| s[r].iter().all(|b| *b == v);
    for (c, top, bottom) in [(' ', 0, 0), ('█', 0xff, 0xff), ('▀', 0xff, 0), ('▄', 0, 0xff), ('▌', 0xf0, 0xf0), ('▐', 0xf, 0xf)] { if all(0..8, top) && all(8..16, bottom) { return Some(c) } }
    // Lines go from the middle to the edges.
    let thin = |r: std::ops::Range<usize>| s[r].iter().all(|b| *b != 0 && b & 0xc3 == 0);
    let arm = |r: std::ops::Range<usize>| if thin(r.clone()) { Some(true) } else if all(r, 0) { Some(false) } else { None };
    if let (Some(up), Some(down)) = (arm(0..6), arm(10..16)) {
        let side = |bit: u8| s[6..10].iter().any(|b| b & bit != 0);
        let n = up as usize | (down as usize) << 1 | (side(0x80) as usize) << 2 | (side(1) as usize) << 3;
        let c = ['x', 'x', 'x', '│', 'x', '┘', '┐', '┤', 'x', '└', '┌', '├', '─', '┴', '┬', '┼'][n];
        if c != 'x' { return Some(c) }
    }
    // Three dots at the bottom.
    let runs = |b: u8| (b & !(b << 1)).count_ones();
    if (1..=3).contains(&s[10..].iter().filter(|b| **b != 0).count()) && all(0..10, 0) && s[10..].iter().all(|b| *b == 0 || runs(*b) == 3) { return Some('…') }
    // A triangle has one straight side, and comes to a point on the other.
    let (from, to) = (s.iter().position(|b| *b != 0)?, s.iter().rposition(|b| *b != 0)?);
    let part = &s[from..=to];
    let wide: Vec<u32> = part.iter().map(|b| b.count_ones()).collect();
    let top = wide.iter().position(|w| w == wide.iter().max().unwrap())?;
    let one_point = wide[..=top].is_sorted() && wide[top..].is_sorted_by(|a, b| a >= b) && wide[top] >= 4 && wide[0] <= 2 && *wide.last()? <= 2;
    let one_run = part.iter().all(|b| b.count_ones() + b.leading_zeros() + b.trailing_zeros() == 8);
    let same = part.iter().eq(part.iter().rev());
    if part.len() >= 4 && part.len() <= 8 && one_run && same && wide[top] >= 4 && wide[0] >= 2 && wide[0] < wide[top] && part[0].leading_zeros() > part[top].leading_zeros() && part[0].trailing_zeros() > part[top].trailing_zeros() { return Some('●') }
    if part.len() < 5 || !one_point || !one_run { return None }
    if part.iter().all(|b| b.leading_zeros() == part[0].leading_zeros()) { return Some('▶') }
    if part.iter().all(|b| b.trailing_zeros() == part[0].trailing_zeros()) { return Some('◀') }
    None
}

/// The characters of the first PC.
const OLD: &str = concat!(" ☺☻♥♦♣♠•◘○◙♂♀♪♫☼►◄↕‼¶§▬↨↑↓→←∟↔▲▼", " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~⌂",
    "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■ ");

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(rows: [u8; 16]) -> Option<char> { recognize(&rows) }

    #[test]
    fn shapes() {
        assert_eq!(OLD.chars().count(), 256);
        let (up, line) = ([0x18u8; 16], |v: u8| { let mut s = [0; 16]; s[7] = v; s });
        assert_eq!((lit(up), lit(line(0xff)), lit([0; 16])), (Some('│'), Some('─'), Some(' ')));
        let mut corner = [0u8; 16];
        corner[7] = 0x1f;
        corner[8..].fill(0x18);
        assert_eq!(lit(corner), Some('┌'));
        let mut half = [0xffu8; 16];
        half[8..].fill(0);
        assert_eq!(lit(half), Some('▀'));
        let arrow = [0, 0, 0, 0x80, 0xc0, 0xe0, 0xf0, 0xf8, 0xf0, 0xe0, 0xc0, 0x80, 0, 0, 0, 0];
        assert_eq!((lit(arrow), lit(arrow.map(u8::reverse_bits))), (Some('▶'), Some('◀')));
        let mut dots = [0u8; 16];
        dots[10..12].fill(0xdb);
        assert_eq!(lit(dots), Some('…'));
        assert_eq!(lit([0, 0, 0, 0, 0, 0x3c, 0x7e, 0x7e, 0x7e, 0x3c, 0, 0, 0, 0, 0, 0]), Some('●'));
        // An A is none of these.
        assert_eq!(lit([0, 0, 0x10, 0x38, 0x6c, 0xc6, 0xc6, 0xfe, 0xc6, 0xc6, 0xc6, 0xc6, 0, 0, 0, 0]), None);
    }

    #[test]
    fn only_what_changed() {
        let (ram, r) = (Ram::new(2 << 20).unwrap(), Registers::default());
        let mut p = Painter { lines: 25, ..Painter::default() };
        let say = |at: u64, colour: u8, s: &str| for (k, b) in s.bytes().enumerate() { ram.write(TEXT + 2 * (at + k as u64), u16::from_le_bytes([b, colour])) };
        for k in 0..0x4000 { say(k, 7, " ") }
        let s = p.draw(&ram, &r);
        assert!(s.starts_with("\x1b[0m\x1b[2J\x1b[1;1H ") && s.ends_with("\x1b[1;1H\x1b[?25h"));
        assert_eq!(p.draw(&ram, &r), "");
        say(81, 0x14, "red");
        assert_eq!(p.draw(&ram, &r), format!("\x1b[2;1H \x1b[0;31;44mred\x1b[0m{}\x1b[1;1H\x1b[?25h", " ".repeat(76)));
        // One line further down, as a guest scrolls: the second line becomes the first.
        r.control[0xd].store(80, Relaxed);
        r.control[0xf].store(85, Relaxed);
        let s = p.draw(&ram, &r);
        assert!(s.starts_with("\x1b[1;1H \x1b[0;31;44mred") && s.ends_with("\x1b[1;6H\x1b[?25h"));
        r.control[0xa].store(0x20, Relaxed);
        assert_eq!(p.draw(&ram, &r), "\x1b[?25l");
        // A character of the guest's own from the second set.
        r.sequence[3].store(4, Relaxed);
        for k in 0..16 { ram.write(SHAPES + 32 * b'A' as u64 + k, 1u8); ram.write(SHAPES + 0x4000 + 32 * 5 + k, 0xffu8) }
        ram.write(TEXT + 160, 0x0f05u16);
        assert!(p.draw(&ram, &r).contains('█'));
    }
}
