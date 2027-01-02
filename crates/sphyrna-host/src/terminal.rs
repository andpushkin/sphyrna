//! The terminal of the person at the machine.
#[cfg(unix)]
use std::io::Result;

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
#[cfg(unix)]
pub use system::{lines, raw, restore};
/// What was typed. 0 is the end.
#[cfg(unix)]
pub fn read(b: &mut [u8]) -> Result<usize> { std::io::Read::read(&mut std::io::stdin(), b) }
/// Shows all of it, at once.
#[cfg(unix)]
pub fn write(b: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut o = std::io::stdout().lock();
    o.write_all(b)?;
    o.flush()
}

/// The same with a console. Rust's own functions take Ctrl-Z for the end, and refuse what is no whole character.
#[cfg(windows)]
mod system {
    use super::whole;
    use std::io::{Error, Result};
    use std::sync::{Mutex, Once};
    use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::Console::*;

    const UTF8: u32 = 65001;
    /// The modes of the input and the output, and the output's code page, as far as `raw` has changed them.
    static BEFORE: Mutex<(Option<u32>, Option<(u32, u32)>)> = Mutex::new((None, None));
    /// The first half of a character that takes two numbers; and the beginning of one that was not shown yet.
    static TYPED: Mutex<Option<u16>> = Mutex::new(None);
    static SHOWN: Mutex<Vec<u8>> = Mutex::new(vec![]);

    // SAFETY, for all below: plain calls with handles of this program, and memory that is there until they end.
    fn input() -> HANDLE { unsafe { GetStdHandle(STD_INPUT_HANDLE) } }
    fn output() -> HANDLE { unsafe { GetStdHandle(STD_OUTPUT_HANDLE) } }
    /// Only a console has a mode.
    fn mode(h: HANDLE) -> Option<u32> { let mut m = 0; (unsafe { GetConsoleMode(h, &mut m) } != 0).then_some(m) }

    /// Key by key and without echo, if standard input is a console. If the output is one, it understands what programs send to terminals.
    pub fn raw() -> bool {
        let mut before = BEFORE.lock().unwrap();
        if let Some(m) = mode(output()) {
            unsafe {
                if before.1.is_none() { before.1 = Some((m, GetConsoleOutputCP())) }
                SetConsoleMode(output(), m | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN);
                SetConsoleOutputCP(UTF8);
            }
        }
        let typed = mode(input()).is_some_and(|m| {
            if before.0.is_none() { before.0 = Some(m) }
            unsafe { SetConsoleMode(input(), m & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT) | ENABLE_VIRTUAL_TERMINAL_INPUT) != 0 }
        });
        // When the window is closed, this program ends after that.
        unsafe extern "system" fn closed(_: u32) -> i32 { restore(); 0 }
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe { SetConsoleCtrlHandler(Some(closed), 1); });
        typed
    }
    /// The settings from before `raw`.
    pub fn restore() {
        let (i, o) = std::mem::take(&mut *BEFORE.lock().unwrap());
        unsafe {
            if let Some(m) = i { SetConsoleMode(input(), m); }
            if let Some((m, page)) = o { SetConsoleMode(output(), m); SetConsoleOutputCP(page); }
        }
    }
    /// How many lines the window has, if it is a console. What one can scroll back to does not count.
    pub fn lines() -> Option<usize> {
        let mut i = CONSOLE_SCREEN_BUFFER_INFO::default();
        (unsafe { GetConsoleScreenBufferInfo(output(), &mut i) } != 0).then(|| (i.srWindow.Bottom - i.srWindow.Top + 1).max(1) as usize)
    }
    /// What was typed. 0 is the end.
    pub fn read(b: &mut [u8]) -> Result<usize> {
        if mode(input()).is_none() {
            let mut n = 0;
            if unsafe { ReadFile(input(), b.as_mut_ptr(), b.len() as u32, &mut n, std::ptr::null_mut()) } != 0 { return Ok(n as usize) }
            let e = Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) { Ok(0) } else { Err(e) }
        }
        let mut half = TYPED.lock().unwrap();
        loop {
            // A number becomes three bytes at most, and two of them four.
            let (mut w, mut n) = ([0u16; 256], 0);
            let most = (b.len() / 3 - 1).min(w.len());
            if unsafe { ReadConsoleW(input(), w.as_mut_ptr() as _, most as u32, &mut n, std::ptr::null()) } == 0 { return Err(Error::last_os_error()) }
            if n == 0 { return Ok(0) }
            let t = characters(&mut half, &w[..n as usize]);
            b[..t.len()].copy_from_slice(t.as_bytes());
            if !t.is_empty() { return Ok(t.len()) }
        }
    }
    /// Text from UTF-16. Half a character at the end waits in `half`.
    pub(super) fn characters(half: &mut Option<u16>, w: &[u16]) -> String {
        let mut w: Vec<u16> = half.take().into_iter().chain(w.iter().copied()).collect();
        if matches!(w.last(), Some(0xd800..=0xdbff)) { *half = w.pop() }
        String::from_utf16_lossy(&w)
    }
    /// Shows all of it, at once. Only a console has to wait for the rest of a character.
    pub fn write(b: &[u8]) -> Result<()> {
        let mut all = SHOWN.lock().unwrap();
        all.extend(b);
        let n = if mode(output()).is_some() { whole(&all) } else { all.len() };
        let now: Vec<u8> = all.drain(..n).collect();
        let mut rest = &now[..];
        while !rest.is_empty() {
            let mut n = 0;
            if unsafe { WriteFile(output(), rest.as_ptr(), rest.len() as u32, &mut n, std::ptr::null_mut()) } == 0 { return Err(Error::last_os_error()) }
            rest = &rest[n as usize..]
        }
        Ok(())
    }
}
#[cfg(windows)]
pub use system::{lines, raw, read, restore, write};

/// How many bytes from the front are no unfinished character of UTF-8.
#[cfg(any(windows, test))]
fn whole(b: &[u8]) -> usize {
    for k in 1..=b.len().min(3) {
        let needs = match b[b.len() - k] { 0x80..=0xbf => continue, 0xc2..=0xdf => 2, 0xe0..=0xef => 3, 0xf0..=0xf4 => 4, _ => 1 };
        return if needs > k { b.len() - k } else { b.len() }
    }
    b.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_are_not_cut() {
        for (b, n) in [(&b"ab"[..], 2), ("aü".as_bytes(), 3), (&"aü".as_bytes()[..2], 1), (&"─".as_bytes()[..2], 0), ("a😀".as_bytes(), 5), (&"a😀".as_bytes()[..4], 1), (b"\xff\xfe", 2), (b"\x80\x80\x80\x80", 4), (b"", 0)] {
            assert_eq!(whole(b), n, "{b:?}")
        }
    }
    #[cfg(windows)]
    #[test]
    fn halves_wait() {
        let mut half = None;
        let w: Vec<u16> = "ü😀".encode_utf16().collect();
        assert_eq!((system::characters(&mut half, &w[..2]), half), ("ü".into(), Some(w[1])));
        assert_eq!((system::characters(&mut half, &w[2..]), half), ("😀".into(), None));
    }
    /// What the other test runs.
    #[test]
    #[ignore]
    fn bytes_go_through() { for k in 0..=255 { write(&[k]).unwrap() } }
    /// A pipe is no terminal, so every byte arrives as it is.
    #[test]
    fn pipes() {
        let o = std::process::Command::new(std::env::current_exe().unwrap()).args(["terminal::tests::bytes_go_through", "--exact", "--ignored", "--nocapture"]).output().unwrap();
        let all: Vec<u8> = (0..=255).collect();
        assert!(o.stdout.windows(256).any(|w| w == all), "{:?}", String::from_utf8_lossy(&o.stdout));
    }
}
