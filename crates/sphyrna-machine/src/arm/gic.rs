//! The interrupt controller GICv3, without message-based interrupts.
//!
//! Each processor has one of these, for its own interrupts and for those of devices that go to it. What the guest sets for interrupts of devices is the same in all.

/// Software and private interrupts come first, then those of devices.
pub const DEVICES: usize = 32;
pub const LINES: usize = 96;
const NONE: u64 = 1023;
const ALL: u128 = (1 << LINES) - 1;
const OWN: u128 = (1 << DEVICES) - 1;

#[derive(Default)]
pub struct Gic {
    enabled: u128,
    /// Told once, and not accepted yet.
    pending: u128,
    /// Still asking.
    pub lines: u128,
    active: u128,
    edge: u128,
    priority: Vec<u8>,
    control: u32,
    awake: bool,
    // The processor's side.
    mask: u8,
    group: bool,
    /// The end of an interrupt is told in two steps.
    split: bool,
    /// The interrupts in work, the most important last.
    running: Vec<u8>,
}

impl Gic {
    pub fn new() -> Gic { Gic { priority: vec![0; LINES], ..Gic::default() } }
    pub fn raise(&mut self, n: usize) { self.pending |= 1 << n }

    /// The most important interrupt that may come now.
    fn best(&self) -> Option<usize> {
        let mut v = self.enabled & (self.pending | self.lines) & !self.active;
        if v == 0 || !self.group || self.control & 2 == 0 { return None }
        let limit = self.mask.min(self.running.last().copied().unwrap_or(u8::MAX));
        let mut best: Option<usize> = None;
        while v != 0 {
            let n = v.trailing_zeros() as usize;
            v &= v - 1;
            if self.priority[n] < best.map_or(limit, |b| self.priority[b]) { best = Some(n) }
        }
        best
    }
    pub fn waits(&self) -> bool { self.best().is_some() }

    fn accept(&mut self) -> u64 {
        let Some(n) = self.best() else { return NONE };
        self.pending &= !(1 << n);
        self.active |= 1 << n;
        self.running.push(self.priority[n]);
        n as u64
    }

    /// Registers of the processor's side. `op`: CRm and op2 of those with CRn 12, or 0 for the priority mask.
    pub fn reg_read(&mut self, op: (u32, u32)) -> Option<u64> {
        Some(match op {
            (0, 0) => self.mask as u64,
            (12, 0) => self.accept(),
            (12, 2) => self.best().map_or(NONE, |n| n as u64),
            (12, 4) => (self.split as u64) << 1 | 4 << 8,
            (12, 5) => 7,
            (12, 7) => self.group as u64,
            (11, 3) => self.running.last().map_or(0xff, |p| *p as u64),
            (8, 0 | 2) => NONE,
            (8, 3..=7) | (9, 0..=3) | (12, 3 | 6) => 0,
            _ => return None,
        })
    }
    pub fn reg_write(&mut self, op: (u32, u32), v: u64) -> Option<()> {
        match op {
            // 32 levels of priority.
            (0, 0) => self.mask = v as u8 & 0xf8,
            (12, 1) if v < LINES as u64 => { self.running.pop(); if !self.split { self.active &= !(1 << v) } }
            (11, 1) if v < LINES as u64 => self.active &= !(1 << v),
            (12, 1) | (11, 1) => {}
            (12, 4) => self.split = v & 2 != 0,
            (12, 7) => self.group = v & 1 != 0,
            (8, 1 | 3..=7) | (9, 0..=3) | (12, 3 | 5 | 6) | (11, 6 | 7) => {}
            _ => return None,
        }
        Some(())
    }

    /// An interrupt of a device goes to another processor from now on. Says whether it waits.
    pub fn take(&mut self, n: usize) -> bool { let was = self.pending >> n & 1 != 0; self.pending &= !(1 << n); was }

    /// Registers with some bits for each interrupt, which the distributor and the redistributor have in common. `mine`: which interrupts they are for.
    fn common_read(&self, at: u64, size: usize, mine: u128) -> u64 {
        let k = (at & 0x7f) as usize * 8;
        let word = |v: u128| if k < 128 { ((v & mine) >> k) as u32 as u64 } else { 0 };
        let has = |n: usize| n < LINES && mine >> n & 1 != 0;
        match at {
            0x80..=0xff => word(ALL),
            0x100..=0x1ff => word(self.enabled),
            0x200..=0x2ff => word(self.pending | self.lines),
            0x300..=0x3ff => word(self.active),
            0x400..=0x7ff => (0..size).fold(0, |v, j| { let n = at as usize - 0x400 + j; v | if has(n) { (self.priority[n] as u64) << (8 * j) } else { 0 } }),
            0xc00..=0xcff => { let first = (at as usize & 0xff) * 4; (0..16).fold(0, |v, j| v | if has(first + j) { (self.edge >> (first + j) & 1) as u64 } else { 0 } << (2 * j + 1)) }
            _ => 0,
        }
    }
    fn common_write(&mut self, at: u64, size: usize, v: u64, mine: u128) {
        let k = (at & 0x7f) as usize * 8;
        let bits = if k < 128 { (v as u32 as u128) << k & mine } else { 0 };
        let has = |n: usize| n < LINES && mine >> n & 1 != 0;
        match at {
            0x100..=0x17f => self.enabled |= bits,
            0x180..=0x1ff => self.enabled &= !bits,
            0x200..=0x27f => self.pending |= bits,
            0x280..=0x2ff => self.pending &= !bits,
            0x300..=0x37f => self.active |= bits,
            0x380..=0x3ff => self.active &= !bits,
            0x400..=0x7ff => for j in 0..size { let n = at as usize - 0x400 + j; if has(n) { self.priority[n] = (v >> (8 * j)) as u8 & 0xf8 } },
            0xc00..=0xcff => { let first = (at as usize & 0xff) * 4; for j in 0..16 { if has(first + j) { let b = 1 << (first + j); if v >> (2 * j + 1) & 1 != 0 { self.edge |= b } else { self.edge &= !b } } } }
            _ => {}
        }
    }
    pub fn board_read(&self, at: u64, size: usize) -> u64 {
        match at {
            0 => (self.control | 1 << 4 | 1 << 6) as u64,
            4 => (LINES as u64 / 32 - 1) | 9 << 19 | 1 << 25,
            0xffe8 => 0x3b,
            _ => self.common_read(at, size, ALL & !OWN),
        }
    }
    /// `waits`: whether this processor gets what the guest declares as waiting.
    pub fn board_write(&mut self, at: u64, size: usize, v: u64, waits: impl Fn(usize) -> bool) {
        let was = self.pending;
        match at { 0 => self.control = v as u32 & 3, _ => self.common_write(at, size, v, ALL & !OWN) }
        let mut new = self.pending & !was;
        while new != 0 { let n = new.trailing_zeros() as usize; new &= new - 1; if !waits(n) { self.pending &= !(1 << n) } }
    }
    /// The part for one processor: 64 KiB about itself, and 64 KiB with its own interrupts.
    pub fn local_read(&self, at: u64, size: usize) -> u64 {
        match at {
            0x14 => if self.awake { 0 } else { 6 },
            0xffe8 | 0x1ffe8 => 0x3b,
            0x10000.. => self.common_read(at - 0x10000, size, OWN),
            _ => 0,
        }
    }
    pub fn local_write(&mut self, at: u64, size: usize, v: u64) {
        match at { 0x14 => self.awake = v & 2 == 0, 0x10000.. => self.common_write(at - 0x10000, size, v, OWN), _ => {} }
    }
}

#[test]
fn priorities_and_ends() {
    let mut g = Gic::new();
    g.board_write(0, 4, 2, |_| true);
    g.reg_write((0, 0), 0xf0);
    g.reg_write((12, 7), 1);
    g.board_write(0x104, 4, 3, |_| true);
    g.board_write(0x420, 2, 0x80a0, |_| true);
    assert!(!g.waits());
    g.raise(32);
    g.raise(33);
    assert_eq!(g.reg_read((12, 0)), Some(33));
    // The other is less important than what runs.
    assert!(!g.waits());
    g.reg_write((12, 1), 33);
    assert_eq!(g.reg_read((12, 0)), Some(32));
    assert_eq!(g.reg_read((12, 0)), Some(NONE));
    g.reg_write((12, 1), 32);
    g.lines = 1 << 32;
    g.reg_write((0, 0), 0x80);
    assert!(!g.waits());
    g.reg_write((0, 0), 0xf0);
    assert!(g.waits());
}
