//! Page tables with pages of 4 KiB, and the accesses that go through them.
use crate::sys::GLOBAL;
use crate::{Cpu, Trap, R};
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};

/// What may be done with a page: by EL1 in the low three bits, by EL0 in the next three.
pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const RUN: u8 = 4;
pub const EL0: u32 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access { Read, Write, Run }

/// Where a page is.
#[derive(Clone, Copy, Debug)]
pub struct Leaf {
    pub page: u64,
    pub may: u8,
    /// All address spaces have it.
    pub global: bool,
    /// The size of what one entry describes, as a power of two.
    pub size: u32,
    /// Where that entry is, and what the tables above it allow: writing, EL0, and running at EL0 and EL1.
    from: (u64, [bool; 4]),
}

/// A page that was found before, for accesses by the interpreter.
#[derive(Clone, Copy)]
pub struct Known { page: u64, space: u32, may: u8, size: u8, at: u64, host: *mut u8 }
// SAFETY: the pointer is into the guest's memory, which all threads may use.
unsafe impl Send for Known {}
pub const NOTHING: Known = Known { page: u64::MAX, space: 0, may: 0, size: 12, at: 0, host: std::ptr::null_mut() };
pub const KNOWN: usize = 256;

impl crate::Sys {
    pub fn paging(&self) -> bool { self.sctlr & 1 != 0 }
    pub fn asid(&self) -> u16 { ((if self.tcr >> 22 & 1 != 0 { self.ttbr[1] } else { self.ttbr[0] }) >> 48) as u16 }

    /// Look an address up in the guest's page tables. The error is the fault status without its reason: a level, plus 4 for
    /// a missing entry or 8 for one that was never used.
    pub fn walk(&self, va: u64) -> Result<Leaf, u32> {
        if !self.paging() {
            return if va >> 48 != 0 { Err(0) } else { Ok(Leaf { page: va & !4095, may: READ | WRITE | RUN | (READ | WRITE | RUN) << EL0, global: true, size: 30, from: (0, [false; 4]) }) }
        }
        let high = va >> 55 & 1 != 0;
        let (shift, off, ignore, table) = if high { (16, 1 << 23, 1 << 38, self.ttbr[1]) } else { (0, 1 << 7, 1 << 37, self.ttbr[0]) };
        let bits = 64 - (self.tcr >> shift & 63) as u32;
        let top = if self.tcr & ignore != 0 { va << 8 >> 8 | if high { 0xff << 56 } else { 0 } } else { va };
        if !(25..=48).contains(&bits) || self.tcr & off != 0 || top >> bits != if high { u64::MAX >> bits } else { 0 } { return Err(4) }
        let mut level = 4 - (bits - 12).div_ceil(9);
        let mut table = table & 0xffff_ffff_fffe;
        // What the tables above forbid.
        let (mut write, mut user, mut run) = (true, true, [true; 2]);
        let mut left = bits;
        loop {
            let s = 39 - 9 * level;
            let index = va >> s & ((1u64 << (left - s)) - 1);
            left = s;
            let Some(p) = self.ram.host((table & !7) + 8 * index, 8) else { return Err(level) };
            // SAFETY: aligned and inside of the guest's memory.
            let e = unsafe { (*(p as *const AtomicU64)).load(Relaxed) };
            if e & 1 == 0 || level == 3 && e & 2 == 0 || level == 0 && e & 2 == 0 { return Err(4 | level) }
            if level < 3 && e & 2 != 0 {
                table = e & 0xffff_ffff_f000;
                user &= e >> 61 & 1 == 0;
                write &= e >> 62 & 1 == 0;
                run[1] &= e >> 60 & 1 == 0;
                run[0] &= e >> 59 & 1 == 0;
                level += 1;
                continue
            }
            return self.leaf(e, va, high, s, ((table & !7) + 8 * index, [write, user, run[0], run[1]])).ok_or(8 | level)
        }
    }
    /// What an entry for `s` bits says. None: it was never used.
    fn leaf(&self, e: u64, va: u64, high: bool, s: u32, from: (u64, [bool; 4])) -> Option<Leaf> {
        if e >> 10 & 1 == 0 { return None }
        let [write, user, run1, run0] = from.1;
        let (user, write) = (user && e >> 6 & 1 != 0, write && e >> 7 & 1 == 0);
        let never = |by_write| by_write && self.sctlr >> 19 & 1 != 0;
        let mut may = READ;
        if write { may |= WRITE }
        if run1 && e >> 53 & 1 == 0 && !(user && write) && !never(write) { may |= RUN }
        if user { may |= READ << EL0; if write { may |= WRITE << EL0 } }
        if run0 && e >> 54 & 1 == 0 && !never(user && write) { may |= RUN << EL0 }
        Some(Leaf { page: (e & 0xffff_ffff_f000) & !((1 << s) - 1) | va & ((1 << s) - 1) & !4095, may, global: high || e >> 11 & 1 == 0, size: s, from })
    }
    /// The page `by` pages away from one of 4 KiB that `walk` found at `va`, if it is in the same table and in use.
    pub fn neighbour(&self, va: u64, l: &Leaf, by: i64) -> Option<Leaf> {
        let at = l.from.0.wrapping_add_signed(8 * by);
        if l.size != 12 || at >> 12 != l.from.0 >> 12 { return None }
        let e: u64 = self.ram.read(at);
        if e & 3 != 3 { return None }
        self.leaf(e, va.wrapping_add_signed(by << 12), va >> 55 & 1 != 0, 12, (at, l.from.1))
    }
    pub fn forget(&mut self) { self.known.fill(NOTHING) }
    /// Forget what the entry for this address says. If that is a large page, it says something about many of ours.
    pub fn forget_page(&mut self, va: u64) {
        self.known[(va >> 12) as usize % KNOWN] = NOTHING;
        for k in self.known.iter_mut().filter(|k| k.size > 12 && same_page(k.page << 12, va, k.size as u32)) { *k = NOTHING }
    }

    /// The last level that a walk for this address looks at.
    fn level(&self, va: u64) -> u32 {
        // Only for the syndrome of a permission fault.
        let mut n = 3;
        if !self.paging() { return n }
        let high = va >> 55 & 1 != 0;
        let bits = 64 - (self.tcr >> if high { 16 } else { 0 } & 63) as u32;
        let mut table = self.ttbr[high as usize] & 0xffff_ffff_fffe;
        let mut left = bits;
        for level in 4 - (bits - 12).div_ceil(9)..4 {
            let s = 39 - 9 * level;
            let e: u64 = self.ram.read((table & !7) + 8 * (va >> s & ((1u64 << (left - s)) - 1)));
            left = s;
            n = level;
            if e & 3 != 3 { break }
            table = e & 0xffff_ffff_f000;
        }
        n
    }
}

/// Are two addresses in one page of `size` bits? The highest byte may be a tag.
pub fn same_page(a: u64, b: u64, size: u32) -> bool { (a ^ b) << 8 >> (8 + size) == 0 }

/// Where a virtual address is: in memory, or at a device.
pub enum Place { Memory(*mut u8), Device(u64) }

impl Cpu {
    /// Find an address, or say why it cannot be used so. `user`: with the rights of EL0.
    pub fn find(&mut self, va: u64, how: Access, user: bool) -> R<Place> {
        let user = user || self.el == 0;
        let space = if va >> 55 & 1 != 0 || !self.sys.paging() { GLOBAL } else { self.sys.asid() as u32 };
        let slot = (va >> 12) as usize % KNOWN;
        let k = &self.sys.known[slot];
        let known = if k.page == va >> 12 && k.space == space { *k } else {
            let l = self.sys.walk(va).map_err(|s| self.fault(va, how, s))?;
            let host = self.sys.ram.host(l.page, 4096).unwrap_or(std::ptr::null_mut());
            let k = Known { page: va >> 12, space, may: l.may, size: l.size as u8, at: l.page, host };
            self.sys.known[slot] = k;
            k
        };
        let want = match how { Access::Read => READ, Access::Write => WRITE, Access::Run => RUN };
        // PAN: EL1 keeps its hands off pages of EL0.
        let guarded = !user && how != Access::Run && self.pan != 0 && known.may & READ << EL0 != 0 && self.sys.paging();
        if known.may >> if user { EL0 } else { 0 } & want == 0 || guarded { let s = 12 | self.sys.level(va); return Err(self.fault(va, how, s)) }
        let off = va & 4095;
        // SAFETY: the pointer is to a page of the guest's memory, which stays as long as the machine.
        Ok(if known.host.is_null() { Place::Device(known.at | off) } else { Place::Memory(unsafe { known.host.add(off as usize) }) })
    }
    fn fault(&self, va: u64, how: Access, status: u32) -> Trap {
        match how { Access::Run => Trap::Fetch(va, status), _ => Trap::Data(va, status | ((how == Access::Write) as u32) << 6) }
    }
    pub(crate) fn fetch(&mut self, pc: u64) -> R<u32> {
        match self.find(pc, Access::Run, false)? {
            // SAFETY: `pc` is a multiple of 4.
            Place::Memory(p) => Ok(unsafe { (*(p as *const AtomicU32)).load(Relaxed) }),
            Place::Device(_) => Err(Trap::Fetch(pc, 0x10)),
        }
    }
    /// Whether all of it can be written (or read), so that nothing is done if it cannot.
    pub(crate) fn check(&mut self, at: u64, n: usize, write: bool) -> R {
        let how = if write { Access::Write } else { Access::Read };
        self.find(at, how, false)?;
        if at & 4095 > 4096 - n as u64 { self.find((at + n as u64 - 1) & !4095, how, false)?; }
        Ok(())
    }
    pub fn load(&mut self, at: u64, n: usize, user: bool) -> R<u64> {
        if at & (n as u64 - 1) != 0 && at & 4095 > 4096 - n as u64 {
            let mut v = 0;
            for k in 0..n as u64 { v |= self.load(at.wrapping_add(k), 1, user)? << (8 * k) }
            return Ok(v)
        }
        match self.find(at, Access::Read, user)? {
            // SAFETY: `n` bytes of the guest's memory in one page.
            Place::Memory(p) => Ok(unsafe { get(p, n) }),
            Place::Device(a) => { self.sys.asked = true; let v = self.sys.bus.read(a, n); Ok(if n == 8 { v } else { v & ((1 << (8 * n)) - 1) }) }
        }
    }
    pub fn store(&mut self, at: u64, n: usize, v: u64, user: bool) -> R {
        if at & (n as u64 - 1) != 0 && at & 4095 > 4096 - n as u64 {
            self.find(at, Access::Write, user)?;
            self.find((at + n as u64 - 1) & !4095, Access::Write, user)?;
            for k in 0..n as u64 { self.store(at.wrapping_add(k), 1, v >> (8 * k), user)? }
            return Ok(())
        }
        match self.find(at, Access::Write, user)? {
            // SAFETY: as above.
            Place::Memory(p) => unsafe { put(p, n, v) },
            Place::Device(a) => { self.sys.asked = true; self.sys.bus.write(a, n, if n == 8 { v } else { v & ((1 << (8 * n)) - 1) }) }
        }
        Ok(())
    }
    pub(crate) fn load_v(&mut self, at: u64, n: usize) -> R<u128> {
        if n < 16 { return Ok(self.load(at, n, false)? as u128) }
        let low = self.load(at, 8, false)?;
        Ok(low as u128 | (self.load(at.wrapping_add(8), 8, false)? as u128) << 64)
    }
    pub(crate) fn store_v(&mut self, at: u64, n: usize, v: u128) -> R {
        if n < 16 { return self.store(at, n, v as u64, false) }
        self.check(at, 16, true)?;
        self.store(at, 8, v as u64, false)?;
        self.store(at.wrapping_add(8), 8, (v >> 64) as u64, false)
    }
    /// Change a number in one step: to what `f` says, if it says something. Gives what was there.
    pub(crate) fn update(&mut self, at: u64, n: usize, f: impl Fn(u64) -> Option<u64>) -> R<u64> {
        let p = match self.find(at, Access::Write, false)? {
            Place::Memory(p) => p,
            Place::Device(_) => { let old = self.load(at, n, false)?; if let Some(v) = f(old) { self.store(at, n, v, false)? } return Ok(old) }
        };
        macro_rules! of { ($number:ty, $atomic:ty) => { {
            // SAFETY: aligned, which the caller has checked, and in the guest's memory.
            let a = unsafe { &*(p as *const $atomic) };
            let mut old = a.load(Relaxed);
            while let Some(v) = f(old as u64) { match a.compare_exchange_weak(old, v as $number, Relaxed, Relaxed) { Ok(_) => break, Err(now) => old = now } }
            old as u64
        } } }
        Ok(match n { 1 => of!(u8, AtomicU8), 2 => of!(u16, AtomicU16), 4 => of!(u32, AtomicU32), _ => of!(u64, AtomicU64) })
    }
    /// The same for two numbers of `n` bytes each, from `old` to `new`.
    pub(crate) fn update_pair(&mut self, at: u64, n: usize, old: [u64; 2], new: [u64; 2]) -> R<[u64; 2]> {
        if n == 4 {
            let one = |v: [u64; 2]| v[0] as u32 as u64 | v[1] << 32;
            let was = self.update(at, 8, |v| (v == one(old)).then_some(one(new)))?;
            return Ok([was as u32 as u64, was >> 32])
        }
        if let Place::Memory(p) = self.find(at, Access::Write, false)? {
            // SAFETY: as above.
            return Ok(unsafe { sphyrna_mem::swap_pair(p, old, new) })
        }
        let was = [self.load(at, 8, false)?, self.load(at + 8, 8, false)?];
        if was == old { self.store(at, 8, new[0], false)?; self.store(at + 8, 8, new[1], false)? }
        Ok(was)
    }
}

/// SAFETY: `n` bytes must be in the guest's memory. Others may change them at any time, hence no Rust reference.
unsafe fn get(p: *mut u8, n: usize) -> u64 {
    match n {
        1 => p.read_volatile() as u64,
        2 => (p as *mut [u8; 2]).cast::<U<u16>>().read_volatile().0 as u64,
        4 => p.cast::<U<u32>>().read_volatile().0 as u64,
        _ => p.cast::<U<u64>>().read_volatile().0,
    }
}
/// SAFETY: as `get`.
unsafe fn put(p: *mut u8, n: usize, v: u64) {
    match n {
        1 => p.write_volatile(v as u8),
        2 => p.cast::<U<u16>>().write_volatile(U(v as u16)),
        4 => p.cast::<U<u32>>().write_volatile(U(v as u32)),
        _ => p.cast::<U<u64>>().write_volatile(U(v)),
    }
}
/// A number at any address.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct U<T: Copy>(T);
