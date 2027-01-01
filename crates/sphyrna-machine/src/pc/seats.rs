//! What each of the processors sees of the machine.
use super::apic::{Local, Message};
use super::{Machine, LOCAL};
use crate::kick::Kick;
use crate::seats::Own;
use sphyrna_mem::{clock, Bus, Call, End, PcBus};
use std::sync::{Arc, Mutex, MutexGuard};

pub type Seats = crate::seats::Seats<Local>;
impl Own for Local { fn due(&self) -> u64 { self.due } }
pub fn seats(processors: usize) -> Seats { Seats::new(processors, clock::until, Local::new) }

impl Seats {
    /// Bring this to all it is for. `from`: on whose thread, who will look by itself. `own`: whether that processor sends it, and not a device.
    pub fn send(&self, m: Message, from: usize, own: bool) {
        for k in 0..self.count() {
            let mut l = self.local(k);
            if !m.is_for(k, own.then_some(from), &l) { continue }
            l.receive(m);
            drop(l);
            if k != from { self.call(k) }
            if m.is_for_one() { return }
        }
    }
}

/// The machine as one of its processors sees it.
pub struct Processor { id: usize, seats: Arc<Seats>, board: Arc<Mutex<Machine>>, used: bool }

impl Processor {
    pub(super) fn new(id: usize, seats: Arc<Seats>, board: Arc<Mutex<Machine>>) -> Processor { Processor { id, seats, board, used: false } }
    pub fn kick(&self) -> Arc<Kick> { self.seats.kick(self.id) }
    /// To stop the machine from elsewhere.
    pub fn seats(&self) -> Arc<Seats> { self.seats.clone() }
    fn local(&self) -> MutexGuard<'_, Local> { self.seats.local(self.id) }
    fn with<T>(&self, f: impl FnOnce(&mut Local) -> T) -> T { self.seats.with(self.id, f) }
    fn board<T>(&mut self, f: impl FnOnce(&mut Machine) -> T) -> T {
        self.used = true;
        let mut b = self.board.lock().unwrap();
        b.user = self.id;
        let r = f(&mut b);
        if let Some(how) = b.over { self.seats.end(how) }
        r
    }
}

impl Bus for Processor {
    fn read(&mut self, at: u64, size: usize) -> u64 { if at & !0xfff == LOCAL { self.local().read(at & 0xfff) as u64 } else { self.board(|b| b.read(at, size)) } }
    fn write(&mut self, at: u64, _size: usize, v: u64) {
        if at & !0xfff != LOCAL { return self.board(|b| b.write(at, v)) }
        if let Some(m) = self.with(|l| l.write(at & 0xfff, v as u32)) { self.seats.send(m, self.id, true) }
    }
    fn over(&self) -> Option<End> { self.seats.over() }
    fn poll(&mut self) -> bool {
        // The first one looks after the devices, and whoever has just used one.
        if self.id == 0 || self.used { self.board(|b| b.poll()); self.used = false }
        self.with(|l| { l.tick(); l.waits() })
    }
    fn sleep(&mut self) { self.seats.sleep(self.id) }
}

impl PcBus for Processor {
    fn port_in(&mut self, port: u16, _size: usize) -> u32 { self.board(|b| b.port_in(port)) }
    fn port_out(&mut self, port: u16, size: usize, v: u32) { self.board(|b| b.port_out(port, size, v)) }
    fn msr_read(&mut self, n: u32) -> Option<u64> { match n { 0x1b => Some(LOCAL | 0x800 | if self.id == 0 { 0x100 } else { 0 }), 0x6e0 => Some(0), _ => None } }
    fn msr_write(&mut self, n: u32, v: u64) -> Option<()> {
        match n { 0x1b => {} 0x6e0 => self.with(|l| l.set_deadline(v)), _ => return None }
        Some(())
    }
    fn interrupt(&mut self) -> Option<u8> { self.local().accept() }
    fn call(&mut self) -> Option<Call> { self.local().call() }
    fn number(&self) -> (usize, usize) { (self.id, self.seats.count()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::SeqCst;

    /// The first processor starts the second, which sends an interrupt back. Then it switches the machine off for both.
    #[test]
    fn two() {
        let mut all = Machine::new(2 << 20, 2).unwrap().processors();
        let (mut b, mut a) = (all.pop().unwrap(), all.pop().unwrap());
        assert_eq!((a.number(), b.number()), ((0, 2), (1, 2)));
        assert_eq!((a.msr_read(0x1b), b.msr_read(0x1b)), (Some(0xfee0_0900), Some(0xfee0_0800)));
        static FLAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        b.kick().attach(&FLAG);
        let t = std::thread::spawn(move || {
            b.sleep();
            while FLAG.swap(0, SeqCst) == 0 { std::thread::yield_now() }
            while b.call() != Some(Call::Init) {}
            loop { if let Some(c) = b.call() { assert_eq!(c, Call::Start(0x9a)); break } }
            b.write(LOCAL + 0x310, 4, 0);
            b.write(LOCAL + 0x300, 4, 0x41);
            b
        });
        a.write(LOCAL + 0xf0, 4, 0x1ff);
        a.write(LOCAL + 0x310, 4, 1 << 24);
        a.write(LOCAL + 0x300, 4, 0x4500);
        a.write(LOCAL + 0x300, 4, 0x469a);
        while !a.poll() { a.sleep() }
        assert_eq!((a.interrupt(), a.interrupt()), (Some(0x41), None));
        let b = t.join().unwrap();
        assert!(a.over().is_none() && b.over().is_none());
        b.seats().end(End::Off);
        b.seats().end(End::Reset);
        assert_eq!((a.over(), b.over()), (Some(End::Off), Some(End::Off)));
    }

    /// An interrupt of a device goes where the board's controller was told.
    #[test]
    fn a_device() {
        let mut all = Machine::new(2 << 20, 3).unwrap().processors();
        for p in &mut all { p.write(LOCAL + 0xf0, 4, 0x1ff) }
        let io = |p: &mut Processor, n: u64, v: u64| { p.write(0xfec0_0000, 4, n); p.write(0xfec0_0010, 4, v) };
        io(&mut all[1], 0x10 + 2 * 4 + 1, 2 << 24);
        io(&mut all[1], 0x10 + 2 * 4, 0x35);
        // The serial port has room to send.
        all[1].port_out(0x3f9, 1, 2);
        assert_eq!([0, 1, 2].map(|k: usize| all[k].poll()), [false, false, true]);
        assert_eq!(all[2].interrupt(), Some(0x35));
    }
}
