//! The terminal of the person at the machine: every key goes to the guest at once.
use std::collections::VecDeque;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// How the terminal was before.
static BEFORE: OnceLock<libc::termios> = OnceLock::new();

/// Key by key and without echo, if standard input is a terminal.
pub fn raw() -> bool {
    let mut t = MaybeUninit::uninit();
    // SAFETY: plain calls; `t` is only used if the first one filled it in.
    unsafe {
        if libc::tcgetattr(0, t.as_mut_ptr()) != 0 { return false }
        let mut t = t.assume_init();
        let _ = BEFORE.set(t);
        libc::cfmakeraw(&mut t);
        libc::tcsetattr(0, libc::TCSANOW, &t) == 0
    }
}
/// Call this before the program ends.
pub fn restore() {
    // SAFETY: a valid setting from `raw`.
    if let Some(t) = BEFORE.get() { unsafe { libc::tcsetattr(0, libc::TCSANOW, t); } }
    // Go on below the screen.
    if DRAWN.load(Relaxed) { print!("\x1b[0m\x1b[?25h\x1b[999;1H\r\n"); let _ = std::io::Write::flush(&mut std::io::stdout()); }
}
static DRAWN: AtomicBool = AtomicBool::new(false);
/// How many lines the terminal has, if it is one.
pub fn lines() -> Option<usize> {
    // SAFETY: the call fills in the size, for which all zeros are valid too.
    let s: libc::winsize = unsafe { let mut s = std::mem::zeroed(); if libc::ioctl(1, libc::TIOCGWINSZ, &mut s) != 0 { return None } s };
    (s.ws_row > 0).then_some(s.ws_row as usize)
}

/// A machine can have a screen beside its serial port, and the terminal is for one of them at a time.
#[derive(Default)]
pub struct Front {
    /// The screen is to come to the front as soon as it works.
    wanted: AtomicBool,
    works: AtomicBool,
    screen: AtomicBool,
    /// What was typed for the keyboard that belongs to the screen.
    pub typed: Mutex<VecDeque<u8>>,
}
impl Front {
    pub fn want_screen(&self) { self.wanted.store(true, Relaxed) }
    pub fn on_screen(&self) -> bool { self.screen.load(Relaxed) }
    /// The guest uses the screen.
    pub fn works(&self) {
        self.works.store(true, Relaxed);
        if self.wanted.swap(false, Relaxed) { self.show(true) }
    }
    fn show(&self, screen: bool) {
        self.screen.store(screen, Relaxed);
        DRAWN.fetch_or(screen, Relaxed);
    }
    /// To the other one, if there is one.
    pub fn switch(&self) { if self.works.load(Relaxed) { self.show(!self.on_screen()) } }
}

/// Finds Ctrl-A x (stop the machine) and Ctrl-A s (screen or serial port) in what was typed. Ctrl-A twice sends one.
#[derive(Default)]
pub struct Keys { escape: bool, pub switch: bool }
impl Keys {
    /// What the guest gets, or `None` to stop.
    pub fn typed(&mut self, b: &[u8]) -> Option<Vec<u8>> {
        let mut to = Vec::with_capacity(b.len());
        for b in b {
            match (std::mem::take(&mut self.escape), *b) {
                (false, 1) => self.escape = true,
                (true, b'x' | b'X') => return None,
                (true, b's' | b'S') => self.switch = true,
                (true, 1) => to.push(1),
                (true, b) => to.extend([1, b]),
                (false, b) => to.push(b),
            }
        }
        Some(to)
    }
}

#[test]
fn keys() {
    let mut k = Keys::default();
    assert_eq!(k.typed(b"ab\x01"), Some(b"ab".to_vec()));
    assert_eq!(k.typed(b"\x01c\x01d"), Some(b"\x01c\x01d".to_vec()));
    assert!(!k.switch && k.typed(b"\x01s") == Some(vec![]) && k.switch);
    assert_eq!(k.typed(b"\x01x"), None);
}
