//! The terminal of the person at the machine: every key goes to the guest at once.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;

pub use sphyrna_host::terminal::{lines, raw};

/// Call this before the program ends.
pub fn restore() {
    // Go on below the screen. Before the rest, as a console of Windows may not understand this afterwards.
    if DRAWN.swap(false, Relaxed) { let _ = sphyrna_host::terminal::write(b"\x1b[0m\x1b[?25h\x1b[999;1H\r\n"); }
    sphyrna_host::terminal::restore();
}
static DRAWN: AtomicBool = AtomicBool::new(false);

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
