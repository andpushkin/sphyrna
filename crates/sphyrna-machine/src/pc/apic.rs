//! The interrupt controllers of a processor (local APIC, with its timer) and of the board (I/O APIC).
use sphyrna_mem::{clock, Call};

/// A set of vectors.
#[derive(Default, Clone, Copy)]
struct Set([u32; 8]);
impl Set {
    fn put(&mut self, v: u8) { self.0[v as usize / 32] |= 1 << (v % 32) }
    fn take(&mut self, v: u8) { self.0[v as usize / 32] &= !(1 << (v % 32)) }
    fn top(&self) -> Option<u8> { (0..8).rev().find(|k| self.0[*k] != 0).map(|k| (k * 32 + 31) as u8 - self.0[k].leading_zeros() as u8) }
}

/// Something that a processor sends to others, as in the command register: what and how in the lower half, to whom in the upper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message(pub u64);
impl Message {
    fn kind(self) -> u32 { self.0 as u32 >> 8 & 7 }
    /// To one processor only, whichever.
    pub fn is_for_one(self) -> bool { self.kind() == 1 }
    /// Does it go to processor `k`? `own`: who sends it, if that is a processor.
    pub fn is_for(self, k: usize, own: Option<usize>, l: &Local) -> bool {
        let to = (self.0 >> 56) as u32;
        match self.0 >> 18 & 3 {
            0 if self.0 >> 11 & 1 == 0 => to == k as u32 || to == 0xff,
            // By a group, or by a cluster and a group in it.
            0 if l.dfr >> 28 == 0xf => to & l.ldr >> 24 != 0,
            0 => (to >> 4 == l.ldr >> 28 || to >> 4 == 0xf) && to & l.ldr >> 24 & 15 != 0,
            1 => own == Some(k),
            2 => true,
            _ => own != Some(k),
        }
    }
}

pub struct Local {
    wanted: Set,
    active: Set,
    tpr: u32,
    ldr: u32,
    dfr: u32,
    spurious: u32,
    /// Timer, thermal, performance, LINT0, LINT1, error.
    table: [u32; 6],
    command: [u32; 2],
    number: usize,
    /// What others want besides interrupts.
    nmi: bool,
    init: bool,
    start: Option<u8>,
    count: u32,
    divide: u32,
    /// When the timer goes off next, on the clock; MAX if never.
    pub due: u64,
}
impl Local {
    pub fn new(number: usize) -> Local {
        Local { number, nmi: false, init: false, start: None, wanted: Set::default(), active: Set::default(), tpr: 0, ldr: 0, dfr: !0, spurious: 0xff, table: [1 << 16; 6], command: [0; 2],
            count: 0, divide: 0, due: u64::MAX }
    }
    pub fn request(&mut self, v: u8) { if v >= 16 { self.wanted.put(v) } }

    /// Something has arrived that is for this processor.
    pub fn receive(&mut self, m: Message) {
        match m.kind() {
            0 | 1 => self.request(m.0 as u8),
            4 => self.nmi = true,
            // The end of INIT, which only old processors had to be told.
            5 if m.0 >> 14 & 1 == 0 && m.0 >> 15 & 1 != 0 => {}
            5 => { *self = Local { init: true, ..Local::new(self.number) } }
            6 => self.start = Some(m.0 as u8),
            _ => {}
        }
    }
    pub fn call(&mut self) -> Option<Call> {
        if std::mem::take(&mut self.init) { return Some(Call::Init) }
        if let Some(page) = self.start.take() { return Some(Call::Start(page)) }
        std::mem::take(&mut self.nmi).then_some(Call::Nmi)
    }

    /// The most important interrupt that may come now.
    fn ready(&self) -> Option<u8> {
        let v = self.wanted.top()?;
        let floor = (self.tpr >> 4 & 15).max(self.active.top().map_or(0, |a| a as u32 >> 4));
        (v as u32 >> 4 > floor && self.spurious & 0x100 != 0).then_some(v)
    }
    pub fn waits(&self) -> bool { self.ready().is_some() }
    pub fn accept(&mut self) -> Option<u8> {
        let v = self.ready()?;
        self.wanted.take(v);
        self.active.put(v);
        Some(v)
    }

    fn unit(&self) -> u64 { 1 << [1, 2, 3, 4, 5, 6, 7, 0][(self.divide & 3 | self.divide >> 1 & 4) as usize] }
    /// How long the timer counts, on the clock.
    fn span(&self) -> u64 { self.count as u64 * self.unit() * clock::RATIO.0 as u64 / clock::RATIO.1 as u64 }
    /// The timer has gone off, if it is due.
    pub fn tick(&mut self) {
        if clock::now() < self.due { return }
        self.due = if self.table[0] >> 17 & 3 == 1 { self.due.saturating_add(self.span().max(1)).max(clock::now()) } else { u64::MAX };
        if self.table[0] >> 16 & 1 == 0 { self.request(self.table[0] as u8) }
    }
    pub fn set_deadline(&mut self, v: u64) {
        if self.table[0] >> 17 & 3 == 2 { self.due = if v == 0 { u64::MAX } else { v } }
    }

    pub fn read(&self, at: u64) -> u32 {
        let set = |s: &Set| s.0[(at >> 4 & 7) as usize];
        match at & 0xff0 {
            0x20 => (self.number as u32) << 24,
            0x30 => 5 << 16 | 0x14,
            0x80 => self.tpr,
            0xa0 => (self.tpr & 0xf0).max(self.active.top().map_or(0, |a| a as u32 & 0xf0)),
            0xd0 => self.ldr,
            0xe0 => self.dfr,
            0xf0 => self.spurious,
            0x100..=0x170 => set(&self.active),
            0x200..=0x270 => set(&self.wanted),
            0x300 => self.command[0],
            0x310 => self.command[1],
            0x320 => self.table[0],
            0x330..=0x370 => self.table[(at >> 4 & 7) as usize - 2],
            0x380 => self.count,
            0x390 => {
                if self.due == u64::MAX || self.count == 0 { return 0 }
                let left = self.due.saturating_sub(clock::now()) * clock::RATIO.1 as u64 / clock::RATIO.0 as u64;
                (left / self.unit()) as u32
            }
            0x3e0 => self.divide,
            _ => 0,
        }
    }
    /// What is to be sent, if that is what was written.
    pub fn write(&mut self, at: u64, v: u32) -> Option<Message> {
        match at & 0xff0 {
            0x80 => self.tpr = v & 0xff,
            0xb0 => if let Some(a) = self.active.top() { self.active.take(a) },
            0xd0 => self.ldr = v & 0xff00_0000,
            0xe0 => self.dfr = v | 0x0fff_ffff,
            0xf0 => self.spurious = v,
            0x300 => {
                self.command[0] = v & !(1 << 12);
                return Some(Message((self.command[1] as u64) << 32 | v as u64))
            }
            0x310 => self.command[1] = v,
            0x320 => { if (self.table[0] ^ v) >> 17 & 3 != 0 { self.due = u64::MAX } self.table[0] = v }
            0x330..=0x370 => self.table[(at >> 4 & 7) as usize - 2] = v,
            0x380 => { self.count = v; self.due = if v == 0 { u64::MAX } else { clock::now() + self.span() } }
            0x3e0 => self.divide = v,
            _ => {}
        }
        None
    }
}

pub const PINS: usize = 24;
pub struct Board { select: u32, pins: [u64; PINS], missed: u32 }
impl Board {
    pub fn new() -> Board { Board { select: 0, pins: [1 << 16; PINS], missed: 0 } }
    /// A device signals an edge. Gives what is to be sent to the processors.
    pub fn raise(&mut self, pin: usize) -> Option<Message> {
        if self.pins[pin] >> 16 & 1 != 0 { self.missed |= 1 << pin; return None }
        // The same as a command, without words for groups of processors such as "all".
        Some(Message(self.pins[pin] & (0xff << 56 | 0xfff)))
    }
    pub fn read(&self, at: u64) -> u32 {
        if at & 0xff == 0 { return self.select }
        match self.select {
            0 => 1 << 24,
            1 => (PINS as u32 - 1) << 16 | 0x11,
            n @ 0x10..=0x3f => (self.pins[(n as usize - 0x10) / 2] >> (32 * (n & 1))) as u32,
            _ => 0,
        }
    }
    pub fn write(&mut self, at: u64, v: u32) -> Option<Message> {
        if at & 0xff == 0 { self.select = v & 0xff; return None }
        if let n @ 0x10..=0x3f = self.select {
            let (k, s) = ((n as usize - 0x10) / 2, 32 * (n & 1));
            self.pins[k] = self.pins[k] & !(0xffff_ffff << s) | (v as u64) << s;
            if self.pins[k] >> 16 & 1 == 0 && self.missed >> k & 1 != 0 { self.missed &= !(1 << k); return self.raise(k) }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities() {
        let mut l = Local::new(0);
        l.write(0xf0, 0x1ff);
        l.request(0x31);
        l.request(0x52);
        assert_eq!(l.accept(), Some(0x52));
        assert!(!l.waits());
        l.request(0x61);
        assert_eq!(l.accept(), Some(0x61));
        l.write(0xb0, 0);
        assert!(!l.waits());
        l.write(0xb0, 0);
        assert_eq!(l.accept(), Some(0x31));
        l.write(0xb0, 0);
        let m = l.write(0x300, 1 << 18 | 0xf3).unwrap();
        assert!(m.is_for(0, Some(0), &l) && !m.is_for(1, Some(0), &l));
        l.receive(m);
        assert_eq!(l.accept(), Some(0xf3));
    }

    #[test]
    fn an_edge_on_a_masked_pin_comes_later() {
        let mut b = Board::new();
        assert_eq!(b.raise(4), None);
        assert_eq!(b.write(0, 0x18), None);
        assert_eq!(b.write(0x10, 0x34), Some(Message(0x34)));
        assert_eq!(b.raise(4), Some(Message(0x34)));
    }

    #[test]
    fn who_gets_it() {
        let mut all: Vec<Local> = (0..4).map(Local::new).collect();
        for (k, l) in all.iter_mut().enumerate() { l.write(0xd0, 1 << (24 + k)); assert_eq!(l.read(0x20), (k as u32) << 24) }
        let to = |m: u64, own, all: &[Local]| (0..4).filter(|k| Message(m).is_for(*k, own, &all[*k])).collect::<Vec<_>>();
        assert_eq!(to(2 << 56 | 0x40, Some(0), &all), [2]);
        assert_eq!(to(0xff << 56 | 0x40, Some(0), &all), [0, 1, 2, 3]);
        assert_eq!(to(0b1010 << 56 | 1 << 11 | 0x40, None, &all), [1, 3]);
        assert_eq!(to(1 << 18 | 0x40, Some(3), &all), [3]);
        assert_eq!(to(2 << 18 | 0x40, Some(3), &all), [0, 1, 2, 3]);
        assert_eq!(to(3 << 18 | 0x40, Some(3), &all), [0, 1, 2]);
        // In clusters: the second of cluster 1.
        for (k, l) in all.iter_mut().enumerate() { l.write(0xe0, 0x0fff_ffff); l.write(0xd0, (k as u32 / 2) << 28 | 1 << (24 + k % 2)); }
        assert_eq!(to(0x12 << 56 | 1 << 11 | 0x40, None, &all), [3]);
        assert_eq!(to(0xf1 << 56 | 1 << 11 | 0x40, None, &all), [0, 2]);
    }

    /// INIT, its end, and the page where to begin; an NMI comes after all that.
    #[test]
    fn start() {
        let mut l = Local::new(1);
        l.write(0xf0, 0x1ff);
        for m in [4 << 8, 1 << 15 | 1 << 14 | 5 << 8, 1 << 15 | 5 << 8, 6 << 8 | 0x9a, 4 << 8] { l.receive(Message(m)) }
        assert_eq!([(); 4].map(|_| l.call()), [Some(Call::Init), Some(Call::Start(0x9a)), Some(Call::Nmi), None]);
        assert_eq!((l.read(0xf0), l.read(0x20)), (0xff, 1 << 24));
    }

    #[test]
    fn timer() {
        let mut l = Local::new(0);
        l.write(0xf0, 0x1ff);
        l.write(0x320, 2 << 17 | 0x40);
        l.set_deadline(clock::now() + 1000);
        while clock::now() < l.due { std::hint::spin_loop() }
        l.tick();
        assert_eq!((l.accept(), l.due), (Some(0x40), u64::MAX));
    }
}
