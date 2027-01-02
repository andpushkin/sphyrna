//! Page tables of the host for address spaces of the guest. They are filled when something is not there yet, from the guest's own,
//! and cleared when the guest says that it changed those.
use super::vm::{self, ADDRESS, LARGE, NX, P, U, USED, W, WINDOW_SLOT};
use super::{Map, Quick};
use crate::numbers::{index, CALL_SLOTS, PAGE_SLOTS};
use sphyrna_arm::mmu::{EL0, READ, RUN, WRITE};
use sphyrna_arm::mmu::Leaf;
use sphyrna_arm::Sys;
use std::collections::HashSet;
use std::hash::BuildHasherDefault;

/// What is added to an address of the guest: for its kernel, whose addresses begin with ones, and for all others.
/// It moves both halves of the kernel's addresses, 0xffff_0000... and 0xffff_8000..., to where x86-64 has some. There it cannot be 2^47 itself:
/// the kernel's first 2 MiB get no place. Those are left to the interpreter, and hold no memory.
pub const HIGH: u64 = 0x0000_7fff_ffe0_0000;
pub const LOW: u64 = 0xffff_8000_0000_0000;

pub struct Space {
    /// The highest page table, and the number that the host's processor knows this address space by.
    pub root: u64,
    pub pcid: u64,
    /// For the kernel: none.
    pub asid: Option<u16>,
    /// The guest's tables that this comes from.
    pub from: u64,
    /// Pages that code was translated from, and where they are in the guest's memory.
    pub code: Map<u64, u64>,
    /// Large pages of the guest that something here, or in the table of pages of programs, comes from: the size and the number.
    /// One `tlbi` is for all of such a page.
    pub large: HashSet<(u32, u64), BuildHasherDefault<Quick>>,
    /// What tells this space from others in the table of jumps, and in that of pages of programs.
    pub tag: u64,
    pub user_tag: u64,
    pub used: u64,
}

/// How many address spaces have different tags. After so many, all tables that have tags must be emptied.
pub const TAGS: u64 = 1 << 12;
/// The part of a tag that is different in each space and with each mode. Bits 2 to 5 are for the mode, see `place`.
/// The place of an entry in `CALLS` and `PAGES` comes from these bits of an address, or more. So if the sum of address and tag is that in the entry, the
/// tag is, too: no program can find or make an entry of another space, whatever addresses it uses. Only `far` can be told a place that is not the start
/// of a page; it compares the number of the page as well, which says what code it is and with what rights.
pub const DISTINCT: u64 = (1 << 18) - 1;
const _: () = assert!(TAGS << 6 == DISTINCT + 1 && 4 * CALL_SLOTS as u64 == DISTINCT + 1 && 4096 * PAGE_SLOTS as u64 > DISTINCT);

/// For the space with this number. The upper bits are not known before.
pub fn tag(n: &mut u64, number: u64) -> u64 {
    // SplitMix64
    *n = n.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *n;
    z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ z >> 31) & !DISTINCT | (number % TAGS) << 6 | 1
}

impl Space {
    pub fn cr3(&self) -> u64 { vm::cr3(self.root, self.pcid) }

    /// Give back all page tables but the first.
    pub fn clear(&mut self) {
        fn below(t: u64, level: u32) {
            for e in vm::table(t).iter() { if *e & P != 0 && *e & LARGE == 0 { if level > 2 { below(e & ADDRESS, level - 1) } vm::free_table(*e) } }
        }
        let t = vm::table(self.root);
        for (k, e) in t.iter_mut().enumerate() {
            if k != WINDOW_SLOT && *e & P != 0 { below(*e & ADDRESS, 3); vm::free_table(*e); *e = 0 }
        }
        vm::forget_space(self.pcid)
    }

    /// Forget everything that comes from the guest's page tables.
    pub fn forget(&mut self) { self.clear(); self.code.clear(); self.large.clear() }

    pub fn note(&mut self, va: u64, l: &Leaf) { if l.size > 12 { self.large.insert((l.size, va >> l.size)); } }
    /// Is this address in a large page that something comes from?
    pub fn is_large(&self, va: u64) -> bool { [21, 30].iter().any(|s| self.large.contains(&(*s, va >> s))) }

    /// Forget one page.
    pub fn clear_page(&mut self, at: u64) {
        let mut t = self.root;
        for level in (1..=4).rev() {
            if level == 4 && index(at, 4) == WINDOW_SLOT { return }
            let e = &mut vm::table(t)[index(at, level)];
            if *e & P == 0 { return }
            if level == 1 || *e & LARGE != 0 { *e = 0; break }
            t = *e & ADDRESS
        }
        vm::forget_page(self.pcid, at)
    }

    /// The place of an entry. `level`: 1 for 4 KiB, 2 for 2 MiB.
    fn entry(&mut self, at: u64, level: u32) -> Option<&'static mut u64> {
        let mut t = self.root;
        for l in (level + 1..=4).rev() {
            let e = &mut vm::table(t)[index(at, l)];
            if *e & LARGE != 0 && l < 4 { *e = 0; vm::forget_page(self.pcid, at) }
            if *e & P == 0 { *e = vm::new_table()? | P | W | U | USED }
            t = *e & ADDRESS
        }
        Some(&mut vm::table(t)[index(at, level)])
    }

    /// Something was not there, or could not be written. `bias` is what was added to the address.
    /// `Some(true)`: it is there now. `Some(false)`: the guest has to know, or it is a device. None: no more page tables.
    pub fn fill(&mut self, sys: &Sys, at: u64, bias: u64, write: bool) -> Option<bool> {
        if index(at, 4) == WINDOW_SLOT { return Some(false) }
        let va = at.wrapping_sub(bias);
        let el0 = self.asid.is_some();
        if !sys.paging() {
            let pa = va & !0x1f_ffff;
            if sys.ram.host(pa, 1 << 21).is_none() { return Some(false) }
            *self.entry(at, 2)? = vm::ram_at(pa) | P | W | U | USED | LARGE | NX;
            return Some(true)
        }
        let Ok(l) = sys.walk(va) else { return Some(false) };
        self.note(va, &l);
        let rights = |may: u8| if el0 { may >> EL0 } else if may & READ << EL0 != 0 { 0 } else { may };
        let r = rights(l.may);
        if r & if write { WRITE } else { READ } == 0 || r & READ == 0 { return Some(false) }
        let flags = |r: u8| P | U | USED | NX | if r & WRITE != 0 { W } else { 0 };
        if l.size >= 21 && sys.ram.host(l.page & !0x1f_ffff, 1 << 21).is_some() {
            let e = self.entry(at, 2)?;
            if *e & P != 0 && *e & LARGE == 0 { vm::free_table(*e); *e = 0; vm::forget_page(self.pcid, at) }
            *e = vm::ram_at(l.page & !0x1f_ffff) | flags(r) | LARGE;
            return Some(true)
        }
        if sys.ram.host(l.page, 4096).is_none() { return Some(false) }
        let e = self.entry(at, 1)? as *mut u64;
        // SAFETY: the entry, and below its neighbours in the same table.
        unsafe { *e = vm::ram_at(l.page) | flags(r) }
        if l.size == 12 {
            // Those next to it will probably be needed too.
            let k = index(at, 1) as i64;
            for j in (k & !15)..(k & !15) + 16 {
                // SAFETY: as above, since the 16 do not cross the end of a table.
                let e = unsafe { &mut *e.offset((j - k) as isize) };
                if *e & P != 0 { continue }
                let Some(n) = sys.neighbour(va, &l, j - k) else { continue };
                let r = rights(n.may);
                if r & READ != 0 && sys.ram.host(n.page, 4096).is_some() { *e = vm::ram_at(n.page) | flags(r) }
            }
        }
        Some(true)
    }

    /// Where code at `va` is in the guest's memory, if it may run.
    pub fn code_at(&mut self, sys: &Sys, va: u64) -> Option<u64> {
        if let Some(p) = self.code.get(&(va >> 12)) { return Some(*p | va & 4095) }
        let l = runs(sys, va, self.asid.is_some())?;
        self.note(va, &l);
        self.code.insert(va >> 12, l.page);
        Some(l.page | va & 4095)
    }
}

pub fn runs(sys: &Sys, va: u64, el0: bool) -> Option<Leaf> {
    let l = sys.walk(va).ok()?;
    if l.may >> if el0 { EL0 } else { 0 } & RUN == 0 { return None }
    sys.ram.host(l.page, 4096)?;
    Some(l)
}
