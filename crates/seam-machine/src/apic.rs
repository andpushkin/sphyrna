//! The interrupt controllers of a processor (local APIC, with its timer) and of the board (I/O APIC).
use seam_mem::clock;

/// A set of vectors.
#[derive(Default, Clone, Copy)]
struct Set([u32; 8]);
impl Set {
    fn put(&mut self, v: u8) { self.0[v as usize / 32] |= 1 << (v % 32) }
    fn take(&mut self, v: u8) { self.0[v as usize / 32] &= !(1 << (v % 32)) }
    fn top(&self) -> Option<u8> { (0..8).rev().find(|k| self.0[*k] != 0).map(|k| (k * 32 + 31) as u8 - self.0[k].leading_zeros() as u8) }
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
    count: u32,
    divide: u32,
    /// When the timer goes off next, by the processor's counter; MAX if never.
    pub due: u64,
    /// The processor's counter minus the clock.
    pub ahead: u64,
}
impl Local {
    pub fn new() -> Local {
        Local { wanted: Set::default(), active: Set::default(), tpr: 0, ldr: 0, dfr: !0, spurious: 0xff, table: [1 << 16; 6], command: [0; 2],
            count: 0, divide: 0, due: u64::MAX, ahead: 0 }
    }
    pub fn request(&mut self, v: u8) { if v >= 16 { self.wanted.put(v) } }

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
        if self.table[0] >> 17 & 3 == 2 { self.due = if v == 0 { u64::MAX } else { v.wrapping_sub(self.ahead) } }
    }

    pub fn read(&self, at: u64) -> u32 {
        let set = |s: &Set| s.0[(at >> 4 & 7) as usize];
        match at & 0xff0 {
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
    pub fn write(&mut self, at: u64, v: u32) {
        match at & 0xff0 {
            0x80 => self.tpr = v & 0xff,
            0xb0 => if let Some(a) = self.active.top() { self.active.take(a) },
            0xd0 => self.ldr = v & 0xff00_0000,
            0xe0 => self.dfr = v | 0x0fff_ffff,
            0xf0 => self.spurious = v,
            0x300 => {
                self.command[0] = v & !(1 << 12);
                let to = self.command[1] >> 24;
                let me = match v >> 18 & 3 { 0 if v >> 11 & 1 == 0 => to == 0 || to == 0xff, 0 => to & self.ldr >> 24 != 0, n => n < 3 };
                // Fixed or lowest priority; the rest is for processors that are not there.
                if me && v >> 8 & 7 < 2 { self.request(v as u8) }
            }
            0x310 => self.command[1] = v,
            0x320 => { if (self.table[0] ^ v) >> 17 & 3 != 0 { self.due = u64::MAX } self.table[0] = v }
            0x330..=0x370 => self.table[(at >> 4 & 7) as usize - 2] = v,
            0x380 => { self.count = v; self.due = if v == 0 { u64::MAX } else { clock::now() + self.span() } }
            0x3e0 => self.divide = v,
            _ => {}
        }
    }
}

pub const PINS: usize = 24;
pub struct Board { select: u32, pins: [u64; PINS], missed: u32 }
impl Board {
    pub fn new() -> Board { Board { select: 0, pins: [1 << 16; PINS], missed: 0 } }
    /// A device signals an edge.
    pub fn raise(&mut self, pin: usize, l: &mut Local) {
        if self.pins[pin] >> 16 & 1 != 0 { self.missed |= 1 << pin } else { l.request(self.pins[pin] as u8) }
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
    pub fn write(&mut self, at: u64, v: u32, l: &mut Local) {
        if at & 0xff == 0 { self.select = v & 0xff; return }
        if let n @ 0x10..=0x3f = self.select {
            let (k, s) = ((n as usize - 0x10) / 2, 32 * (n & 1));
            self.pins[k] = self.pins[k] & !(0xffff_ffff << s) | (v as u64) << s;
            if self.pins[k] >> 16 & 1 == 0 && self.missed >> k & 1 != 0 { self.missed &= !(1 << k); self.raise(k, l) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities() {
        let mut l = Local::new();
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
        l.write(0x300, 1 << 18 | 0xf3);
        assert_eq!(l.accept(), Some(0xf3));
    }

    #[test]
    fn an_edge_on_a_masked_pin_comes_later() {
        let (mut l, mut b) = (Local::new(), Board::new());
        l.write(0xf0, 0x1ff);
        b.raise(4, &mut l);
        assert!(!l.waits());
        b.write(0, 0x18, &mut l);
        b.write(0x10, 0x34, &mut l);
        assert_eq!(l.accept(), Some(0x34));
    }

    #[test]
    fn timer() {
        let mut l = Local::new();
        l.write(0xf0, 0x1ff);
        l.write(0x320, 2 << 17 | 0x40);
        l.set_deadline(clock::now() + 1000);
        while clock::now() < l.due { std::hint::spin_loop() }
        l.tick();
        assert_eq!((l.accept(), l.due), (Some(0x40), u64::MAX));
    }
}
