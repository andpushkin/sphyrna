//! What belongs to one processor: its side of the interrupt controller and its timers; and what it sees of the machine.
use super::gic::Gic;
use super::{number, Machine, LOCAL, TIMERS};
use crate::kick::Kick;
use crate::seats::Own;
use sphyrna_mem::{clock, ArmBus, Bus, End};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Default)]
pub struct Timer { control: u64, at: u64 }
impl Timer { fn due(&self) -> u64 { if self.control & 3 == 1 { self.at } else { u64::MAX } } }

pub struct Local {
    pub gic: Gic,
    timers: [Timer; 2],
    /// Switched off, and where to begin once somebody has started it.
    off: bool,
    start: Option<(u64, u64)>,
}
impl Own for Local { fn due(&self) -> u64 { self.timers[0].due().min(self.timers[1].due()) } }
impl Local {
    fn new(k: usize) -> Local { Local { gic: Gic::new(), timers: Default::default(), off: k != 0, start: None } }
    fn tick(&mut self) {
        if self.due() == u64::MAX && self.gic.lines == 0 { return }
        let now = clock::host();
        self.gic.lines = 0;
        for (t, n) in self.timers.iter().zip(TIMERS) { if t.due() <= now { self.gic.lines |= 1 << n } }
    }
    fn timer_read(&self, k: usize, n: u32) -> Option<u64> {
        let t = self.timers[k];
        match n {
            0 => Some(t.at.wrapping_sub(clock::host()) as u32 as u64),
            1 => Some(t.control | (t.control & 1 != 0 && t.at <= clock::host()) as u64 * 4),
            2 => Some(t.at),
            _ => None,
        }
    }
    fn timer_write(&mut self, k: usize, n: u32, v: u64) -> Option<()> {
        let t = &mut self.timers[k];
        match n {
            0 => t.at = clock::host().wrapping_add(v as i32 as u64),
            1 => t.control = v & 3,
            2 => t.at = v,
            _ => return None,
        }
        self.tick();
        Some(())
    }
}

pub type Seats = crate::seats::Seats<Local>;
pub fn seats(processors: usize) -> Seats { Seats::new(processors, clock::until_host, Local::new) }

/// The machine as one of its processors sees it.
pub struct Processor { id: usize, seats: Arc<Seats>, board: Arc<Mutex<Machine>>, used: bool }

impl Processor {
    pub(super) fn new(id: usize, seats: Arc<Seats>, board: Arc<Mutex<Machine>>) -> Processor { Processor { id, seats, board, used: false } }
    pub fn kick(&self) -> Arc<Kick> { self.seats.kick(self.id) }
    /// To stop the machine from elsewhere.
    pub fn seats(&self) -> Arc<Seats> { self.seats.clone() }
    fn board<T>(&mut self, f: impl FnOnce(&mut Machine) -> T) -> T {
        self.used = true;
        let mut b = self.board.lock().unwrap();
        b.user = self.id;
        let r = f(&mut b);
        if let Some(how) = b.over { self.seats.end(how) }
        r
    }
    /// Each processor has 128 KiB for its own interrupts: whose, and where in it.
    fn place(&self, at: u64) -> Option<(usize, u64)> {
        let (k, at) = ((at.wrapping_sub(LOCAL) >> 17) as usize, at & 0x1_ffff);
        (k < self.seats.count()).then_some((k, at))
    }
    /// An interrupt for others, as `ICC_SGI1R_EL1` says it: to all but this one, or to up to 16 of a group.
    fn send(&self, v: u64) {
        for k in 0..self.seats.count() {
            let n = number(k);
            if if v >> 40 & 1 != 0 { k == self.id } else { v >> 16 & 0xff != n as u64 >> 8 || v >> (n & 15) & 1 == 0 } { continue }
            self.seats.local(k).gic.raise((v >> 24 & 15) as usize);
            if k != self.id { self.seats.call(k) }
        }
    }
    /// The processor that has this number.
    fn find(&self, n: u64) -> Option<usize> { (0..self.seats.count()).find(|k| number(*k) as u64 == n) }
}

impl Bus for Processor {
    fn read(&mut self, at: u64, size: usize) -> u64 {
        let Some((k, at)) = self.place(at) else { return self.board(|b| b.read(at, size)) };
        // About the processor: its number, and whether it is the last one.
        if at & !7 == 8 { return ((number(k) as u64) << 32 | (k as u64) << 8 | ((k == self.seats.count() - 1) as u64) << 4) >> (8 * (at & 7)) }
        self.seats.local(k).gic.local_read(at, size)
    }
    fn write(&mut self, at: u64, size: usize, v: u64) {
        let Some((k, at)) = self.place(at) else { return self.board(|b| b.write(at, size, v)) };
        self.seats.local(k).gic.local_write(at, size, v);
        if k != self.id { self.seats.call(k) }
    }
    fn over(&self) -> Option<End> { self.seats.over() }
    fn poll(&mut self) -> bool {
        // The first one looks after the devices, and whoever has just used one.
        if self.id == 0 || self.used { self.board(|b| b.poll()); self.used = false }
        let mut l = self.seats.local(self.id);
        l.tick();
        l.gic.waits()
    }
    fn sleep(&mut self) { self.seats.sleep(self.id) }
}

impl ArmBus for Processor {
    fn reg_read(&mut self, name: (u32, u32, u32, u32)) -> Option<u64> {
        match name {
            (3, 14, 0, 0) => Some(clock::host_hz()),
            (3, 14, 0, 1 | 2) => Some(clock::host()),
            (0, 4, 6, 0) => self.seats.local(self.id).gic.reg_read((0, 0)),
            (0, 12, m, n) => self.seats.local(self.id).gic.reg_read((m, n)),
            (3, 14, m @ (2 | 3), n) => self.seats.local(self.id).timer_read(3 - m as usize, n),
            _ => None,
        }
    }
    fn reg_write(&mut self, name: (u32, u32, u32, u32), v: u64) -> Option<()> {
        match name {
            (0, 4, 6, 0) => self.seats.local(self.id).gic.reg_write((0, 0), v),
            (0, 12, 11, 5) => { self.send(v); Some(()) }
            (0, 12, m, n) => self.seats.local(self.id).gic.reg_write((m, n), v),
            (3, 14, m @ (2 | 3), n) => self.seats.with(self.id, |l| l.timer_write(3 - m as usize, n, v)),
            _ => None,
        }
    }
    fn call(&mut self, x: &mut [u64; 4]) {
        const UNKNOWN: u64 = -1i64 as u64;
        const WRONG: u64 = -2i64 as u64;
        let known = |n: u32| matches!(n, 0x8400_0000..=0x8400_0002 | 0x8400_0006 | 0x8400_0008..=0x8400_000a | 0xc400_0001 | 0xc400_0003 | 0xc400_0004 | 0x8000_0000);
        x[0] = match x[0] as u32 {
            0x8400_0000 => 0x1_0000,
            0x8000_0000 => 0x1_0001,
            0x8400_0001 | 0xc400_0001 => 0,
            // This processor switches itself off. It does not come back from that.
            0x8400_0002 => { self.seats.local(self.id).off = true; 0 }
            // Start another one.
            0xc400_0003 => self.find(x[1]).map_or(WRONG, |k| {
                let mut l = self.seats.local(k);
                if !l.off { return -4i64 as u64 }
                if l.start.is_some() { return -5i64 as u64 }
                l.start = Some((x[2], x[3]));
                drop(l);
                self.seats.call(k);
                0
            }),
            // Is it on (0), off (1), or about to start (2)?
            0xc400_0004 => self.find(x[1]).map_or(WRONG, |k| { let l = self.seats.local(k); if !l.off { 0 } else if l.start.is_none() { 1 } else { 2 } }),
            0x8400_0006 => 2,
            0x8400_0008 => { self.seats.end(End::Off); 0 }
            0x8400_0009 => { self.seats.end(End::Reset); 0 }
            0x8400_000a => if known(x[1] as u32) { 0 } else { UNKNOWN },
            _ => UNKNOWN,
        }
    }
    fn is_off(&self) -> bool { self.seats.local(self.id).off }
    fn start(&mut self) -> Option<(u64, u64)> {
        let mut l = self.seats.local(self.id);
        let s = l.start.take()?;
        // What it does with interrupts begins anew. What it was told of its own interrupts stays, as it does when it is off for a while only.
        l.off = false;
        Some(s)
    }
    fn number(&self) -> (usize, usize) { (self.id, self.seats.count()) }
    fn affinity(&self) -> u32 { number(self.id) }
}

#[cfg(test)]
mod tests {
    use super::super::tests::machine;
    use super::super::BOARD;
    use super::*;

    const CONTROL: (u32, u32, u32, u32) = (3, 14, 3, 1);

    #[test]
    fn timers() {
        let mut m = machine(1).processors().pop().unwrap();
        let (at, left) = ((3, 14, 3, 2), (3, 14, 3, 0));
        m.reg_write(at, 0).unwrap();
        assert_eq!(m.reg_read(CONTROL), Some(0));
        // On, and due long ago: bit 2 says so, and the line is up. Bit 1 keeps the line down.
        m.reg_write(CONTROL, 1).unwrap();
        assert_eq!(m.reg_read(CONTROL), Some(5));
        let lines = |m: &Processor| m.seats.local(0).gic.lines;
        assert_eq!(lines(&m), 1 << 27);
        m.reg_write(CONTROL, 3).unwrap();
        assert_eq!(lines(&m), 0);
        // An hour from now, by the register that counts down.
        let hour = 3600 * clock::host_hz();
        let v = hour.min(i32::MAX as u64);
        m.reg_write(left, v).unwrap();
        m.reg_write(CONTROL, 1).unwrap();
        assert_eq!((m.reg_read(CONTROL), lines(&m)), (Some(1), 0));
        let r = m.reg_read(left).unwrap();
        assert!(r <= v && r > v / 2);
        // The physical timer has a line of its own.
        m.reg_write((3, 14, 2, 1), 1).unwrap();
        assert_eq!(lines(&m), 1 << 30);
        assert_eq!(m.reg_read((3, 14, 5, 0)), None);
    }

    fn call(p: &mut Processor, f: u64, a: u64) -> i32 { let mut x = [f, a, 0x1234, 7]; p.call(&mut x); x[0] as i32 }

    #[test]
    fn firmware() {
        let mut m = machine(1).processors().pop().unwrap();
        let mut call = |f: u64, a: u64| (call(&mut m, f, a), m.over());
        assert_eq!(call(0x8400_0000, 0), (0x1_0000, None));
        assert_eq!(call(0x8400_000a, 0x8400_0008), (0, None));
        assert_eq!(call(0x8400_000a, 0x8400_00ff), (-1, None));
        assert_eq!(call(0xc400_0003, 1), (-2, None));
        assert_eq!(call(0x1234, 0), (-1, None));
        assert_eq!(call(0x8400_0009, 0), (0, Some(End::Reset)));
        // The first word counts.
        assert_eq!(call(0x8400_0008, 0), (0, Some(End::Reset)));
    }

    #[test]
    fn one_starts_another() {
        let mut all = machine(18).processors();
        assert_eq!((all[17].is_off(), all[17].start(), all[17].affinity(), all[0].is_off()), (true, None, 0x101, false));
        let a = &mut all[0];
        assert_eq!([1, 0x101, 0x102, 0].map(|k| call(a, 0xc400_0004, k)), [1, 1, -2, 0]);
        assert_eq!([0, 0x101, 0x101, 0x102].map(|k| call(a, 0xc400_0003, k)), [-4, 0, -5, -2]);
        assert_eq!(call(a, 0xc400_0004, 0x101), 2);
        assert_eq!((all[17].start(), all[17].is_off(), all[17].start()), (Some((0x1234, 7)), false, None));
        assert_eq!(call(&mut all[0], 0xc400_0003, 0x101), -4);
        call(&mut all[17], 0x8400_0002, 0);
        assert_eq!((all[17].is_off(), call(&mut all[0], 0xc400_0004, 0x101)), (true, 1));
    }

    /// Interrupts between processors, to some of a group and to all others; and that of a device, which goes where it was sent last.
    #[test]
    fn who_gets_an_interrupt() {
        let mut all = machine(18).processors();
        all[0].write(BOARD, 4, 2);
        for p in &mut all {
            p.reg_write((0, 4, 6, 0), 0xf0).unwrap();
            p.reg_write((0, 12, 12, 7), 1).unwrap();
            let own = LOCAL + 0x2_0000 * p.id as u64;
            p.write(own + 0x1_0100, 4, 0xffff);
            assert_eq!(p.read(own + 8, 8), (number(p.id) as u64) << 32 | (p.id as u64) << 8 | if p.id == 17 { 16 } else { 0 });
            assert_eq!(p.read(own + 12, 4), number(p.id) as u64);
        }
        let who = |all: &mut [Processor], n: u64| all.iter_mut().filter_map(|p| {
            let yes = p.poll();
            let got = p.reg_read((0, 12, 12, 0)).unwrap();
            assert_eq!(got, if yes { n } else { 1023 });
            p.reg_write((0, 12, 12, 1), got).unwrap();
            yes.then_some(p.id)
        }).collect::<Vec<_>>();
        let sgi = (0, 12, 11, 5);
        all[0].reg_write(sgi, 3 << 24 | 0b1010).unwrap();
        assert_eq!(who(&mut all, 3), [1, 3]);
        all[2].reg_write(sgi, 5 << 24 | 1 << 16 | 0b11).unwrap();
        assert_eq!(who(&mut all, 5), [16, 17]);
        all[17].reg_write(sgi, 1 << 40 | 7 << 24).unwrap();
        assert_eq!(who(&mut all, 7), (0..17).collect::<Vec<_>>());
        // Interrupt 40 is that of a device.
        let all = &mut all[..];
        all[1].write(BOARD + 0x104, 4, 1 << 8);
        let raise = |p: &mut Processor| p.write(BOARD + 0x204, 4, 1 << 8);
        raise(&mut all[1]);
        assert_eq!(all[0].read(BOARD + 0x204, 4), 1 << 8);
        assert_eq!(who(all, 40), [0]);
        all[1].write(BOARD + 0x6000 + 8 * 40, 8, 0x101);
        assert_eq!(all[2].read(BOARD + 0x6000 + 8 * 40, 8), 0x101);
        raise(&mut all[1]);
        assert_eq!(who(all, 40), [17]);
        // It waits, and goes on to somebody else.
        raise(&mut all[1]);
        all[1].write(BOARD + 0x6000 + 8 * 40, 8, 2);
        assert_eq!(who(all, 40), [2]);
    }
}
