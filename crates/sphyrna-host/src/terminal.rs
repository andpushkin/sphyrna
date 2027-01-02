//! The terminal of the person at the machine.
use std::io::{Read, Result, Write};

#[cfg(unix)]
mod system {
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
    /// The settings from before `raw`.
    pub fn restore() {
        // SAFETY: a valid setting from `raw`.
        if let Some(t) = BEFORE.get() { unsafe { libc::tcsetattr(0, libc::TCSANOW, t); } }
    }
    /// How many lines the terminal has, if it is one.
    pub fn lines() -> Option<usize> {
        // SAFETY: the call fills in the size, for which all zeros are valid too.
        let s: libc::winsize = unsafe { let mut s = std::mem::zeroed(); if libc::ioctl(1, libc::TIOCGWINSZ, &mut s) != 0 { return None } s };
        (s.ws_row > 0).then_some(s.ws_row as usize)
    }
}
#[cfg(windows)]
mod system {
    pub fn raw() -> bool { false }
    pub fn restore() {}
    pub fn lines() -> Option<usize> { None }
}
pub use system::{lines, raw, restore};

/// What was typed. 0 is the end.
pub fn read(b: &mut [u8]) -> Result<usize> { std::io::stdin().read(b) }
/// Shows all of it, at once.
pub fn write(b: &[u8]) -> Result<()> {
    let mut o = std::io::stdout().lock();
    o.write_all(b)?;
    o.flush()
}
