//! A 16550 serial port on the terminal.
use crate::kick::Kick;
use crate::terminal;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

pub struct Serial {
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
        let typed = Arc::new(Mutex::new(VecDeque::new()));
        let to = typed.clone();
        std::thread::Builder::new().name("terminal".into()).spawn(move || {
            let mut b = [0; 256];
            let mut keys = terminal::raw().then(terminal::Keys::default);
            while let Ok(n) = std::io::stdin().read(&mut b) {
                if n == 0 { break }
                match &mut keys {
                    None => to.lock().unwrap().extend(&b[..n]),
                    Some(k) => {
                        let Some(b) = k.typed(&b[..n]) else { terminal::restore(); std::process::exit(0) };
                        to.lock().unwrap().extend(b)
                    }
                }
                kick.now();
            }
        }).expect("cannot start a thread");
        Serial { typed, out: vec![], enable: 0, line: 0, modem: 0, scratch: 0, divisor: [1, 0], fifo: false, empty: false, told: false }
    }
    pub fn has_output(&self) -> bool { !self.out.is_empty() }
    fn has_input(&self) -> bool { !self.typed.lock().unwrap().is_empty() }

    /// Whether to signal an interrupt.
    pub fn poll(&mut self) -> bool {
        self.flush();
        let new = self.enable & 1 != 0 && !self.told && self.has_input();
        self.told |= new;
        new
    }
    fn flush(&mut self) {
        if self.out.is_empty() { return }
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(&self.out).and_then(|_| o.flush());
        self.out.clear();
    }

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
