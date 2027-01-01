//! Page tables, and the software TLB in front of them.
//!
//! An entry is tagged with the page and, in the 12 bits below it, with the address space it belongs to.
//! So a change of address space or of privilege only changes the tag to look for, and nothing is thrown away.
use super::{Fault, Sys};
use crate::numbers::{canonical, tlb_slot, LUT_BITS, TLB_BITS};
use sphyrna_mem::Ram;

const PAGE: u64 = 4096;
/// The address space of supervisor code. Its entries for pages that are not global go when CR3 changes.
const SUPER: u64 = 1;

/// Tag and distance to host memory, for reads and for writes. Translated code reads it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Entry { pub read: u64, pub read_at: u64, pub write: u64, pub write_at: u64 }

/// What translated code looks things up in, all behind one pointer.
#[repr(C)]
pub struct Tables {
    pub tlb: [Entry; 1 << TLB_BITS],
    /// Guest address and address space, and translated code.
    pub lut: [[u64; 2]; 1 << LUT_BITS],
}
impl Tables {
    pub fn new() -> Box<Tables> { Box::new(Tables { tlb: [Entry::default(); 1 << TLB_BITS], lut: [[0; 2]; 1 << LUT_BITS] }) }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Read, Write, Fetch }

/// Where a page of 4 KiB is and what may be done with it.
#[derive(Clone, Copy, Debug)]
pub struct Page { pub at: u64, pub write: bool, pub global: bool, level: u8 }

const PRESENT: u64 = 1;
const WRITE: u64 = 2;
const USER: u64 = 4;
const ACCESSED: u64 = 0x20;
const DIRTY: u64 = 0x40;
const LARGE: u64 = 0x80;
const GLOBAL: u64 = 0x100;
const NX: u64 = 1 << 63;
const FRAME: u64 = 0x000f_ffff_ffff_f000;

impl Sys {
    /// The tag of the present address space and privilege.
    pub fn space(&self) -> u64 { if self.cpl == 3 { self.asid } else { SUPER } }

    /// Go through the page tables, and mark what is used there. If another processor changes an entry meanwhile, it begins again.
    fn walk(&self, a: u64, kind: Kind, user: bool) -> Result<Page, Fault> {
        // Without paging an address is a place in memory.
        if self.cr0 & 1 << 31 == 0 { return Ok(Page { at: a & 0xffff_f000, write: true, global: false, level: 0 }) }
        let long = self.efer & 1 << 10 != 0;
        if !long && self.cr4 & 1 << 5 == 0 { return self.walk_old(a & 0xffff_ffff, kind, user) }
        if long && !canonical(a) { return Err(Fault::general(0)) }
        let nxe = self.efer & 1 << 11 != 0;
        let code = (kind == Kind::Write) as u32 * 2 | user as u32 * 4 | (kind == Kind::Fetch && nxe) as u32 * 16;
        let ram: &Ram = &self.ram;
        let (mut table, mut level) = (self.cr3 & FRAME, 4);
        let (mut all, mut any) = (WRITE | USER, 0);
        if !long {
            // Three levels, and the first has four entries, which only say where the next is.
            let at = (self.cr3 & 0xffff_ffe0) + (a >> 30 & 3) * 8;
            let e = if ram.host(at, 8).is_some() { ram.read::<u64>(at) } else { 0 };
            if e & PRESENT == 0 { return Err(Fault::page(a, code)) }
            (table, level) = (e & FRAME, 2);
        }
        loop {
            level -= 1;
            let at = table + (a >> (12 + 9 * level) & 511) * 8;
            let e = if ram.host(at, 8).is_some() { ram.read::<u64>(at) } else { 0 };
            if e & PRESENT == 0 { return Err(Fault::page(a, code)) }
            all &= e;
            any |= e;
            let last = level == 0 || level < 3 && e & LARGE != 0;
            if !last {
                if e & ACCESSED == 0 && !ram.mark(at, e, e | ACCESSED) { return self.walk(a, kind, user) }
                table = e & FRAME;
                continue;
            }
            let protect = self.cr0 & 1 << 16 != 0;
            let write = all & WRITE != 0 || !user && !protect;
            let denied = user && all & USER == 0 || kind == Kind::Write && !write || kind == Kind::Fetch && nxe && any & NX != 0;
            if denied { return Err(Fault::page(a, code | 1)) }
            let marks = ACCESSED | if kind == Kind::Write { DIRTY } else { 0 };
            if e & marks != marks && !ram.mark(at, e, e | marks) { return self.walk(a, kind, user) }
            let size = PAGE << (9 * level);
            let frame = e & FRAME & !(size - 1) | a & (size - 1) & !(PAGE - 1);
            // Without the dirty bit the first write has to come here once more.
            return Ok(Page { at: frame, write: write && (e | marks) & DIRTY != 0, global: e & GLOBAL != 0 && self.cr4 & 1 << 7 != 0, level: level as u8 });
        }
    }

    /// The same with two levels, entries of 32 bits, and large pages of 4 MiB.
    fn walk_old(&self, a: u64, kind: Kind, user: bool) -> Result<Page, Fault> {
        let code = (kind == Kind::Write) as u32 * 2 | user as u32 * 4;
        let ram: &Ram = &self.ram;
        let read = |at: u64| if ram.host(at, 4).is_some() { ram.read::<u32>(at) as u64 } else { 0 };
        let set = |at: u64, e: u64, bits: u64| ram.mark(at, e as u32, (e | bits) as u32);
        let top = (self.cr3 & 0xffff_f000) + (a >> 22) * 4;
        let d = read(top);
        if d & PRESENT == 0 { return Err(Fault::page(a, code)) }
        let large = d & LARGE != 0 && self.cr4 & 1 << 4 != 0;
        let (at, e, all) = if large { (top, d, d) } else {
            let at = (d & 0xffff_f000) + (a >> 12 & 1023) * 4;
            let e = read(at);
            if e & PRESENT == 0 { return Err(Fault::page(a, code)) }
            (at, e, d & e)
        };
        let write = all & WRITE != 0 || !user && self.cr0 & 1 << 16 == 0;
        if user && all & USER == 0 || kind == Kind::Write && !write { return Err(Fault::page(a, code | 1)) }
        // A large page has one entry, which gets all marks at once.
        if !large && d & ACCESSED == 0 && !set(top, d, ACCESSED) { return self.walk_old(a, kind, user) }
        let marks = ACCESSED | if kind == Kind::Write { DIRTY } else { 0 };
        if e & marks != marks && !set(at, e, marks) { return self.walk_old(a, kind, user) }
        let frame = if large { d & 0xffc0_0000 | (d >> 13 & 0xff) << 32 | a & 0x3f_f000 } else { e & 0xffff_f000 };
        Ok(Page { at: frame, write: write && (e | marks) & DIRTY != 0, global: e & GLOBAL != 0 && self.cr4 & 1 << 7 != 0, level: large as u8 })
    }

    fn fill(&mut self, a: u64, kind: Kind, space: u64) -> Result<Page, Fault> {
        let p = self.walk(a, kind, space != SUPER)?;
        let Some(h) = self.ram.host(p.at, PAGE) else { return Ok(p) };
        let v = a & !(PAGE - 1);
        let (tag, to) = (v | space, (h as u64).wrapping_sub(v));
        if p.write { self.ram.writes(p.at >> 12, self.number) }
        let write = p.write && !self.ram.is_watched(p.at >> 12);
        let k = tlb_slot(a);
        self.tables.tlb[k] = Entry { read: tag, read_at: to, write: if write { tag } else { 0 }, write_at: to };
        if space == SUPER && !p.global { self.soft.push(k as u16) }
        match p.level {
            0 => {}
            1 => { self.large.insert(a >> 21); if !self.long() { self.large.insert(a >> 21 ^ 1); } }
            _ => { self.giant.insert(a >> 30); }
        }
        Ok(p)
    }

    /// Host address of a guest address that is known already.
    pub fn host(&self, a: u64, size: usize, write: bool) -> Option<u64> { self.host_in(self.space(), a, size, write) }
    fn host_in(&self, space: u64, a: u64, size: usize, write: bool) -> Option<u64> {
        let e = &self.tables.tlb[tlb_slot(a)];
        let (tag, to) = if write { (e.write, e.write_at) } else { (e.read, e.read_at) };
        (tag == a.wrapping_add(size as u64 - 1) & !(PAGE - 1) | space).then(|| a.wrapping_add(to))
    }

    /// Is this access allowed? Afterwards `load` and `store` can do it. Changes nothing that the guest sees otherwise.
    pub fn probe(&mut self, a: u64, size: usize, write: bool) -> Result<(), Fault> { self.probe_in(self.space(), a, size, write) }
    fn probe_in(&mut self, space: u64, a: u64, size: usize, write: bool) -> Result<(), Fault> {
        if self.host_in(space, a, size, write).is_some() { return Ok(()) }
        let last = a.wrapping_add(size as u64 - 1);
        let mut p = a;
        loop {
            self.fill(p, if write { Kind::Write } else { Kind::Read }, space)?;
            if p >> 12 == last >> 12 { return Ok(()) }
            p = (p & !(PAGE - 1)).wrapping_add(PAGE);
        }
    }
    /// What translated code asks for when the TLB does not have it: the distance to the host's memory.
    pub fn miss(&mut self, a: u64, size: usize, write: bool) -> Option<u64> {
        if a & (PAGE - 1) > PAGE - size as u64 { return None }
        self.fill(a, if write { Kind::Write } else { Kind::Read }, self.space()).ok()?;
        self.host(a, size, write).map(|h| h.wrapping_sub(a))
    }

    /// An access that the TLB does not cover: to a device, across pages, or a write to a page with code.
    pub fn load(&self, a: u64, size: usize) -> u64 { self.load_in(self.space(), a, size) }
    fn load_in(&self, space: u64, a: u64, size: usize) -> u64 {
        let find = |a| self.walk(a, Kind::Read, space != SUPER).map(|p: Page| p.at | a & (PAGE - 1));
        if a & (PAGE - 1) <= PAGE - size as u64 {
            let Ok(p) = find(a) else { return 0 };
            if self.ram.host(p, size as u64).is_none() { return self.device_read(p, size) }
            // Aligned numbers are read and written whole, as another processor could change or look at them.
            match size {
                2 if p % 2 == 0 => return self.ram.read::<u16>(p) as u64,
                4 if p % 4 == 0 => return self.ram.read::<u32>(p) as u64,
                8 if p % 8 == 0 => return self.ram.read(p),
                // So are those that lie in one aligned number of 8 bytes.
                _ if p % 8 + size as u64 <= 8 => return self.ram.read::<u64>(p & !7) >> (8 * (p % 8)) & crate::mask(size),
                _ => {}
            }
        }
        (0..size as u64).fold(0, |v, k| v | find(a.wrapping_add(k)).map_or(0, |p| self.ram.read::<u8>(p) as u64) << (8 * k))
    }
    pub fn store(&self, a: u64, size: usize, v: u64) { self.store_in(self.space(), a, size, v) }
    fn store_in(&self, space: u64, a: u64, size: usize, v: u64) {
        let find = |a| self.walk(a, Kind::Write, space != SUPER).map(|p: Page| p.at | a & (PAGE - 1));
        if a & (PAGE - 1) <= PAGE - size as u64 {
            let Ok(p) = find(a) else { return };
            if self.ram.host(p, size as u64).is_none() { return self.device_write(p, size, v) }
            match size {
                2 if p % 2 == 0 => return self.ram.write(p, v as u16),
                4 if p % 4 == 0 => return self.ram.write(p, v as u32),
                8 if p % 8 == 0 => return self.ram.write(p, v),
                1 => return self.ram.write(p, v as u8),
                _ if p % 8 + size as u64 <= 8 => {
                    let (m, shift) = (crate::mask(size), 8 * (p % 8));
                    self.ram.update(p & !7, |old: u64| old & !(m << shift) | (v & m) << shift);
                    return
                }
                _ => {}
            }
        }
        for k in 0..size as u64 { if let Ok(p) = find(a.wrapping_add(k)) { self.ram.write(p, (v >> (8 * k)) as u8) } }
    }
    fn device_read(&self, at: u64, size: usize) -> u64 {
        self.touched.set(true);
        self.bus.borrow_mut().read(at, size)
    }
    fn device_write(&self, at: u64, size: usize, v: u64) {
        self.touched.set(true);
        self.bus.borrow_mut().write(at, size, v)
    }

    /// What the processor itself reads and writes, whatever the present privilege.
    pub(super) fn read_super(&mut self, a: u64) -> Result<u64, Fault> { self.read_in(SUPER, a, 8) }
    pub(super) fn read_as(&mut self, a: u64, size: usize) -> Result<u64, Fault> { self.read_in(self.space(), a, size) }
    fn read_in(&mut self, space: u64, a: u64, size: usize) -> Result<u64, Fault> { self.probe_in(space, a, size, false)?; Ok(self.load_in(space, a, size)) }
    pub(super) fn write_super(&mut self, a: u64, v: u64) -> Result<(), Fault> { self.probe_in(SUPER, a, 8, true)?; self.store_in(SUPER, a, 8, v); Ok(()) }

    /// With the rights of this level.
    pub(super) fn read_at(&mut self, a: u64, size: usize) -> Result<u64, Fault> { self.read_in(SUPER, a, size) }
    pub(super) fn probe_at(&mut self, cpl: u8, a: u64, size: usize, write: bool) -> Result<(), Fault> { self.probe_in(if cpl == 3 { self.asid } else { SUPER }, a, size, write) }
    pub(super) fn write_at(&mut self, cpl: u8, a: u64, size: usize, v: u64) -> Result<(), Fault> {
        self.probe_at(cpl, a, size, true)?;
        self.store_in(if cpl == 3 { self.asid } else { SUPER }, a, size, v);
        Ok(())
    }

    /// Physical address of one byte, if it is allowed and RAM.
    pub fn ram_at(&self, a: u64, write: bool) -> Option<u64> {
        let p = self.walk(a, if write { Kind::Write } else { Kind::Read }, self.cpl == 3).ok()?;
        self.ram.host(p.at, 1).map(|_| p.at | a & (PAGE - 1))
    }
    /// Where the code at `a` is in physical memory.
    pub fn fetch(&mut self, a: u64) -> Result<u64, Fault> {
        let p = self.walk(a, Kind::Fetch, self.cpl == 3)?;
        if self.ram.host(p.at, PAGE).is_none() { return Err(Fault::general(0)) }
        self.executed.insert(a >> 12);
        if self.cpl != 3 && !p.global { self.soft_code = true }
        Ok(p.at | a & (PAGE - 1))
    }

    // Changes of the address space.
    pub fn flush_all(&mut self) {
        self.tables.tlb.fill(Entry::default());
        self.by_pcid.fill(0);
        self.soft.clear();
        self.large.clear();
        self.giant.clear();
        self.next_asid = 2;
        self.kinds.fill(0);
        self.forget_code();
        self.new_space();
    }
    /// Shortcuts from virtual addresses to translated code are no longer true.
    pub fn forget_code(&mut self) {
        self.tables.lut.fill([0; 2]);
        self.executed.clear();
        self.soft_code = false;
        self.forget = true;
    }
    fn pcid(&self) -> usize { if self.cr4 & 1 << 17 != 0 { self.cr3 as usize & 0xfff } else { 0 } }
    fn new_space(&mut self) {
        if self.next_asid == 4096 { return self.flush_all() }
        let k = self.pcid();
        self.asid = self.next_asid as u64;
        self.by_pcid[k] = self.next_asid;
        self.next_asid += 1;
    }
    /// Code of the same program at the same address is another one for 32 bits. So each kind has an address space of its own.
    #[inline]
    pub(super) fn settle(&mut self, bits: u8) {
        let kind = 1 + (bits != 64) as u8;
        let known = &mut self.kinds[self.asid as usize];
        if *known == kind { return }
        if *known != 0 { self.new_space() }
        self.kinds[self.asid as usize] = kind
    }
    fn flush_soft(&mut self) {
        for k in std::mem::take(&mut self.soft) { self.tables.tlb[k as usize] = Entry::default() }
        if self.soft_code { self.forget_code() }
    }
    pub fn set_cr3(&mut self, v: u64) {
        let keep = v >> 63 != 0 && self.cr4 & 1 << 17 != 0;
        self.cr3 = v & !(1 << 63);
        self.flush_soft();
        match self.by_pcid[self.pcid()] { 0 => self.new_space(), a if keep => self.asid = a as u64, _ => self.new_space() }
    }
    /// Forget one page in all address spaces: they share the slot.
    pub fn flush_page(&mut self, a: u64) {
        if self.giant.contains(&(a >> 30)) || self.large.contains(&(a >> 21)) { return self.flush_all() }
        self.tables.tlb[tlb_slot(a)] = Entry::default();
        if self.executed.contains(&(a >> 12)) { self.forget_code() }
    }
    pub(super) fn flush_pcid(&mut self, pcid: usize) {
        self.flush_soft();
        if pcid == self.pcid() { self.new_space() } else { self.by_pcid[pcid] = 0 }
    }
    pub(super) fn flush_not_global(&mut self) {
        self.flush_soft();
        self.by_pcid.fill(0);
        self.new_space();
    }
    /// This page of physical memory is watched from now on: writes must not go past `store` any more.
    pub fn protect(&mut self, page: u64) {
        if !self.ram.crew.many() {
            if !self.ram.is_watched(page) { self.ram.watch(page, true); self.forget_writes(page) }
            return
        }
        // Another processor may write there without asking, until it has forgotten the page too.
        if !self.ram.is_settled(page) { self.outside(|s| s.ram.settle(page, s.number)); self.forget_writes(page) }
    }
    /// Do this while others do not have to wait for this processor. It must not use the guest's memory by virtual addresses.
    pub fn outside<T>(&mut self, f: impl FnOnce(&mut Sys) -> T) -> T {
        if !self.ram.crew.many() { return f(self) }
        let (ram, me) = (self.ram.clone(), self.number);
        ram.crew.leave(me);
        let r = f(self);
        ram.crew.enter(me, |p| self.forget_writes(p));
        self.look_back();
        r
    }
    /// What other processors have asked for.
    pub fn serve(&mut self) { if self.ram.crew.many() { let ram = self.ram.clone(); ram.crew.serve(self.number, |p| self.forget_writes(p)); self.look_back() } }
    /// Somebody may have thrown away all translated code meanwhile.
    fn look_back(&mut self) { let n = self.ram.crew.times(); if n != self.times { self.times = n; self.forget_code() } }
    fn forget_writes(&mut self, page: u64) {
        let Some(h) = self.ram.host(page << 12, PAGE) else { return };
        for e in self.tables.tlb.iter_mut() { if e.write != 0 && (e.write & !(PAGE - 1)).wrapping_add(e.write_at) == h as u64 { e.write = 0 } }
    }
}
