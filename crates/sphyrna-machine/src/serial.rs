//! A 16550 serial port on the terminal.
use crate::kick::Kick;
use crate::terminal;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

pub struct Serial {
    front: Arc<terminal::Front>,
    /// What nobody sees now, because the screen is in front.
    hidden: Vec<u8>,
    typed: Arc<Mutex<VecDeque<u8>>>,
    out: Vec<u8>,
    enable: u8,
    line: u8,
    modem: u8,
    scratch: u8,
    divisor: [u8; 2],
    fifo: bool,
    /// The port has room to send, and has not told so yet.
    empty: bool,
    /// Input that an interrupt was sent for.
    told: bool,
}
impl Serial {
    /// Takes input from standard input on a thread of its own.
    pub fn new(kick: Arc<Kick>) -> Serial {
        let s = Serial::quiet();
        let (to, front) = (s.typed.clone(), s.front.clone());
        std::thread::Builder::new().name("terminal".into()).spawn(move || {
            let mut b = [0; 256];
            let mut keys = terminal::raw().then(terminal::Keys::default);
            while let Ok(n) = std::io::stdin().read(&mut b) {
                if n == 0 { break }
                let give = |b: &[u8]| if front.on_screen() { front.typed.lock().unwrap().extend(b) } else { to.lock().unwrap().extend(b) };
                match &mut keys {
                    None => give(&b[..n]),
                    Some(k) => {
                        let Some(b) = k.typed(&b[..n]) else { terminal::restore(); std::process::exit(0) };
                        give(&b);
                        if std::mem::take(&mut k.switch) { front.switch() }
                    }
                }
                kick.now();
            }
        }).expect("cannot start a thread");
        s
    }
    /// Nobody types.
    pub(crate) fn quiet() -> Serial {
        Serial { front: Default::default(), hidden: vec![], typed: Default::default(), out: vec![], enable: 0, line: 0, modem: 0, scratch: 0, divisor: [1, 0], fifo: false, empty: false, told: false }
    }
    pub fn front(&self) -> Arc<terminal::Front> { self.front.clone() }
    pub fn has_output(&self) -> bool { !self.out.is_empty() }
    fn has_input(&self) -> bool { !self.typed.lock().unwrap().is_empty() }

    /// Whether to signal an interrupt.
    pub fn poll(&mut self) -> bool {
        self.flush();
        let new = self.enable & 1 != 0 && !self.told && self.has_input();
        self.told |= new;
        new
    }
    pub(crate) fn flush(&mut self) {
        if self.front.on_screen() {
            self.hidden.append(&mut self.out);
            let many = self.hidden.len().saturating_sub(1 << 16);
            self.hidden.drain(..many);
            return
        }
        if !self.hidden.is_empty() {
            // Back from the screen: everything since then.
            let new = std::mem::take(&mut self.out);
            self.out = [b"\x1b[0m\x1b[2J\x1b[H", &std::mem::take(&mut self.hidden)[..], &new].concat();
        }
        if self.out.is_empty() { return }
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(&self.out).and_then(|_| o.flush());
        self.out.clear();
    }

    /// For the firmware, which has the terminal to itself: what was typed, and text to show.
    pub(crate) fn take(&mut self) -> impl Iterator<Item = u8> { std::mem::take(&mut *self.typed.lock().unwrap()).into_iter() }
    pub(crate) fn print(&mut self, b: &[u8]) { self.out.extend(b); if self.out.len() > 200 { self.flush() } }

    pub fn read(&mut self, n: u16) -> u8 {
        match n {
            0 | 1 if self.line & 0x80 != 0 => self.divisor[n as usize],
            0 => { let mut t = self.typed.lock().unwrap(); let b = t.pop_front().unwrap_or(0); if t.is_empty() { self.told = false } b }
            1 => self.enable,
            2 => {
                let f = if self.fifo { 0xc0 } else { 0 };
                if self.enable & 1 != 0 && self.has_input() { return f | 4 }
                if self.enable & 2 != 0 && std::mem::take(&mut self.empty) { return f | 2 }
                f | 1
            }
            3 => self.line,
            4 => self.modem,
            5 => 0x60 | self.has_input() as u8,
            6 if self.modem & 0x10 != 0 => (self.modem & 2) << 3 | (self.modem & 1) << 5 | (self.modem & 0xc) << 4,
            6 => 0xb0,
            _ => self.scratch,
        }
    }
    /// Whether to signal an interrupt.
    pub fn write(&mut self, n: u16, v: u8) -> bool {
        match n {
            0 | 1 if self.line & 0x80 != 0 => self.divisor[n as usize] = v,
            0 => {
                if self.modem & 0x10 == 0 { self.out.push(v) }
                if v == b'\n' || self.out.len() > 200 { self.flush() }
                self.empty = true;
                return self.enable & 2 != 0;
            }
            1 => {
                let new = v & !self.enable;
                self.enable = v & 15;
                if new & 2 != 0 { self.empty = true }
                if new & 1 != 0 { self.told = false }
                return new & 2 != 0;
            }
            2 => self.fifo = v & 1 != 0,
            3 => self.line = v,
            4 => self.modem = v & 0x1f,
            7 => self.scratch = v,
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers() {
        let mut s = Serial::quiet();
        for (n, v) in [(3, 3), (4, 0xb), (7, 0x5a)] { s.write(n, v); assert_eq!(s.read(n), v) }
        // The divisor hides behind the data and interrupt registers.
        s.write(3, 0x83);
        s.write(0, 12);
        s.write(1, 1);
        assert_eq!((s.read(0), s.read(1)), (12, 1));
        s.write(3, 3);
        assert_eq!((s.read(0), s.read(1)), (0, 0));
        // In a loop, which drivers test: RTS comes back as CTS, DTR as DSR, and so on.
        for (out, seen) in [(0x11, 0x20), (0x12, 0x10), (0x14, 0x40), (0x18, 0x80)] { s.write(4, out); assert_eq!(s.read(6), seen) }
        s.write(0, b'x');
        assert!(!s.has_output());
        s.write(2, 1);
        assert_eq!(s.read(2), 0xc1);
    }

    #[test]
    fn input() {
        let mut s = Serial::quiet();
        s.typed.lock().unwrap().extend(b"ab");
        assert!(!s.poll());
        s.write(1, 1);
        // One interrupt for all of it.
        assert!(s.poll() && !s.poll());
        assert_eq!((s.read(5), s.read(2)), (0x61, 4));
        assert_eq!((s.read(0), s.read(5), s.read(0), s.read(5)), (b'a', 0x61, b'b', 0x60));
        assert_eq!((s.read(2), s.read(0)), (1, 0));
        s.typed.lock().unwrap().extend(b"c");
        assert!(s.poll());
    }

    #[test]
    fn output() {
        let mut s = Serial::quiet();
        assert!(!s.write(0, b' '));
        assert!(s.has_output());
        // An interrupt says that there is room, once.
        assert!(s.write(1, 2));
        assert_eq!((s.read(2), s.read(2)), (2, 1));
        assert!(s.write(0, b' '));
        assert_eq!((s.read(2), s.read(2)), (2, 1));
    }
}
