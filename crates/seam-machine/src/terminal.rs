//! The terminal of the person at the machine: every key goes to the guest at once.
use std::mem::MaybeUninit;
use std::sync::OnceLock;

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
}

/// Finds Ctrl-A x (stop the machine) in what was typed. Ctrl-A twice sends one.
#[derive(Default)]
pub struct Keys { escape: bool }
impl Keys {
    /// What the guest gets, or `None` to stop.
    pub fn typed(&mut self, b: &[u8]) -> Option<Vec<u8>> {
        let mut to = Vec::with_capacity(b.len());
        for b in b {
            match (std::mem::take(&mut self.escape), *b) {
                (false, 1) => self.escape = true,
                (true, b'x' | b'X') => return None,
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
    assert_eq!(k.typed(b"\x01x"), None);
}
