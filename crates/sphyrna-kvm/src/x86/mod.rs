//! arm64 machines on x86-64: the guest's code is translated, and what comes out runs in a KVM machine, where it has page tables of its
//! own. So the processor finds the guest's addresses, not the translated code.
//!
//! Each processor of the guest has a thread, a KVM machine and translated code of its own, and nobody changes anything that another one uses. What they
//! have to tell each other, that a page or code has changed, they do as `Cpu::settle` says.
mod asm;
mod simd;
mod space;
mod stats;
#[cfg(test)]
mod tests;
mod translate;
pub(crate) mod vm;

use crate::numbers::{control, page_slot, slot, CALL_SLOTS, JUMP_SLOTS, PAGE_SLOTS};
use space::{Space, HIGH, LOW};
use sphyrna_arm::{attend, bits, finish, signed, step, Cpu, Note, Sys};
use sphyrna_mem::{End, Ram};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU64, Ordering::*};
use translate::*;
use vm::{Vm, CALLS, CODE, CODE_SIZE, JUMPS, PAGES, PAGE_NUMBERS, PAGE_PLACES, STATE, USERS, WINDOW};

/// For numbers that nobody chooses to be difficult.
#[derive(Default)]
pub struct Quick(u64);
impl Hasher for Quick {
    fn finish(&self) -> u64 { self.0 ^ self.0 >> 32 }
    fn write(&mut self, b: &[u8]) { for b in b { self.write_u64(*b as u64) } }
    fn write_u8(&mut self, n: u8) { self.write_u64(n as u64) }
    fn write_u32(&mut self, n: u32) { self.write_u64(n as u64) }
    fn write_u64(&mut self, n: u64) { self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15) }
    fn write_usize(&mut self, n: usize) { self.write_u64(n as u64) }
}
pub type Map<K, V> = HashMap<K, V, BuildHasherDefault<Quick>>;

/// Something translated. Places are from the start of the memory for code.
struct Block {
    at: u32,
    entry: u32,
    /// The part that rarely runs.
    rare: u32,
    pa: u64,
    mode: Mode,
    /// The guest changed the code: whoever still jumps here is sent back.
    stale: bool,
    faults: Box<[Fault]>,
    links: Box<[Link]>,
}

/// The most programs of the guest whose page tables are kept.
const MOST_SPACES: usize = 200;

struct Engine {
    blocks: Vec<Block>,
    /// Blocks by the place in the guest's memory with the mode, and the page if they depend on it.
    known: Map<(u64, u64), u32>,
    /// Blocks by the page of the guest's memory that they come from.
    pages: Map<u64, Vec<u32>>,
    /// Where there is room for more, for both parts of a block.
    free: usize,
    free_rare: usize,
    /// How often everything was forgotten.
    generation: u64,
    /// The guest's kernel. It may have a second set of page tables, for the way to programs and back.
    kernels: [Space; 2],
    kernel: usize,
    /// The registers that say how to read page tables.
    how: (u64, u64),
    flat: Space,
    /// With paging, and the rights of a kernel at low addresses: boot loaders, what unpacks a kernel, and a kernel until it is where it wants to be.
    /// That is over soon and for good, so this is simple: whatever changes, it starts again with nothing. `used` is 0 as long as nothing is in it.
    low: Space,
    spaces: Vec<Space>,
    /// Which of them the guest uses now, and the time for finding the oldest.
    now: usize,
    /// What stands for the pages of programs that the kernel can use now.
    user: Option<u64>,
    time: u64,
    tags: u64,
    user_tags: u64,
    /// How many tags there were.
    tagged: u64,
    constants: Vec<u128>,
    fpcr: u32,
    /// Whether the base of `gs` moves the guest's addresses: `translate.rs` says why it may not.
    gs: bool,
}

/// What translated code runs with.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Place { root: u64, bias: u64, tag: u64, user: u64, mode: Mode }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Which { Kernel, Flat, Low, User }

fn key(pa: u64, m: &Mode) -> (u64, u64) { (pa | m.bits(), m.fixed.unwrap_or(0)) }
fn code(at: u32) -> u64 { WINDOW + CODE as u64 + at as u64 }
/// How many misses of `CALLS` it takes until one gets its entry. An exit takes about as long as 60 of them.
const AFTER: u64 = 128;
/// Where the parts of blocks begin that rarely run.
const RARE: usize = CODE_SIZE / 5 * 3 & !4095;
/// What stands for a page in jumps that look for it, or None if it has no such number.
fn page_number(pa: u64, m: &Mode) -> Option<u32> { (pa >> 32 == 0 && m.fixed.is_none()).then_some((pa >> 12) as u32 | (m.bits() >> 52) as u32 & 0x7f << 20 | 1 << 31) }
fn call_slot(va: u64) -> usize { va as usize >> 2 & (CALL_SLOTS - 1) }
/// The page of an address is not known any more.
fn forget(va: u64) {
    let n = page_slot(va);
    // SAFETY: entries of our tables.
    unsafe { (vm::window(PAGES + 8 * n) as *mut u64).write(0); (vm::window(PAGE_NUMBERS + 4 * n) as *mut u32).write(0) }
}
fn forget_pages() {
    // SAFETY: the tables are ours.
    unsafe { vm::window(PAGES).write_bytes(0, 8 * PAGE_SLOTS); vm::window(PAGE_NUMBERS).write_bytes(0, 4 * PAGE_SLOTS) }
    forget_calls(0, CALL_SLOTS)
}
/// Empty so many entries of the table of code by its address. They lead to the code that looks further.
fn forget_calls(first: usize, count: usize) {
    assert!(first + count <= CALL_SLOTS);
    // SAFETY: the table is ours.
    unsafe { std::slice::from_raw_parts_mut(vm::window(CALLS + 16 * first) as *mut [u64; 2], count) }.fill([0, code(0)])
}
fn patch(at: u32, b: &[u8]) {
    assert!(at as usize + b.len() <= CODE_SIZE);
    // SAFETY: inside of the memory for code, which does not run now.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), vm::window(CODE + at as usize), b.len()) }
}

impl Engine {
    fn space(&mut self, w: Which) -> &mut Space { match w { Which::Kernel => &mut self.kernels[self.kernel], Which::Flat => &mut self.flat, Which::Low => &mut self.low, Which::User => &mut self.spaces[self.now] } }

    fn which(&self, c: &Cpu) -> Which { if !c.sys.paging() { Which::Flat } else if c.el == 0 { Which::User } else if c.pc >> 55 & 1 != 0 { Which::Kernel } else { Which::Low } }

    fn new_space(&mut self, asid: Option<u16>, from: u64) -> Option<Space> {
        let (tag, user_tag) = (self.new_tag(), self.new_user_tag());
        Some(Space { root: vm::new_root()?, pcid: 0, asid, from, code: Map::default(), large: Default::default(), tag, user_tag, used: self.time })
    }
    /// A tag that no other space has, and nothing in the tables.
    fn new_tag(&mut self) -> u64 {
        self.tagged += 1;
        if self.tagged.is_multiple_of(space::TAGS) {
            forget_pages();
            for s in self.kernels.iter_mut().chain([&mut self.flat, &mut self.low]).chain(&mut self.spaces) { s.tag = space::tag(&mut self.tags, self.tagged); self.tagged += 1 }
        }
        space::tag(&mut self.tags, self.tagged)
    }
    fn new_user_tag(&mut self) -> u64 {
        self.user_tags += 1;
        if self.user_tags == NOBODY {
            self.user_tags = 1;
            // SAFETY: the table is ours.
            unsafe { vm::window(USERS).write_bytes(0, 32 * USER_SLOTS) }
            for k in 0..self.spaces.len() { self.spaces[k].user_tag = self.user_tags; self.user_tags += 1 }
        }
        self.user_tags
    }

    /// Find the page tables for the address space that the guest is in now.
    fn switch(&mut self, sys: &Sys) {
        let (asid, from) = (Some(sys.asid()), sys.ttbr[0] & 0xffff_ffff_fffe);
        self.time += 1;
        if self.spaces.get(self.now).is_some_and(|s| s.asid == asid && s.from == from) { self.spaces[self.now].used = self.time; return }
        self.user = None;
        self.now = match self.spaces.iter().position(|s| s.asid == asid) {
            Some(n) => { if self.spaces[n].from != from { self.reset(n, asid, from) } n }
            None if self.spaces.len() < MOST_SPACES => {
                let mut s = loop { match self.new_space(asid, from) { Some(s) => break s, None => self.scarce() } };
                s.pcid = 5 + self.spaces.len() as u64;
                self.spaces.push(s);
                self.spaces.len() - 1
            }
            None => {
                let n = (0..self.spaces.len()).min_by_key(|n| self.spaces[*n].used).unwrap();
                self.reset(n, asid, from);
                n
            }
        };
        self.spaces[self.now].used = self.time
    }
    /// Forget all about an address space, and use it for another.
    fn reset(&mut self, n: usize, asid: Option<u16>, from: u64) {
        let (tag, user_tag) = (self.new_tag(), self.new_user_tag());
        let s = &mut self.spaces[n];
        s.forget();
        (s.asid, s.from, s.tag, s.user_tag) = (asid, from, tag, user_tag)
    }
    /// There are no more page tables: start again with empty ones.
    fn scarce(&mut self) { for s in &mut self.spaces { s.clear() } self.low.clear(); self.kernel_clear() }
    fn low_clear(&mut self) {
        if self.low.used == 0 { return }
        let tag = self.new_tag();
        let s = &mut self.low;
        s.forget();
        (s.tag, s.used) = (tag, 0)
    }
    fn kernel_clear(&mut self) { for k in &mut self.kernels { k.clear() } }
    /// See whether code of the kernel is still where it was, or only that at one page. What was made of code that has gone is not used any more.
    fn kernel_moved(&mut self, sys: &Sys, only: Option<u64>) {
        let k = &mut self.kernels[self.kernel];
        let mut gone = vec![];
        let mut large = vec![];
        let mut stays = |v: &u64, p: &mut u64| match space::runs(sys, v << 12, false) {
            Some(l) if l.page == *p => { large.push((v << 12, l)); true }
            _ => { gone.push(*p); false }
        };
        match only {
            Some(v) => if let Some(p) = k.code.get_mut(&v) { if !stays(&v, p) { k.code.remove(&v); } },
            None => k.code.retain(stays),
        }
        for (va, l) in large { k.note(va, &l) }
        // Only the tables in use can be looked at. The others start again.
        let other = &mut self.kernels[self.kernel ^ 1];
        match only { Some(v) => gone.extend(other.code.remove(&v)), None => { gone.extend(other.code.values()); other.code.clear() } }
        for p in gone { self.stale(p) }
    }

    /// Forget all translated code.
    fn flush(&mut self) {
        stats::flushed();
        self.blocks.clear();
        self.known.clear();
        self.pages.clear();
        patch(0, &translate::shared());
        (self.free, self.free_rare) = (SHARED, RARE);
        self.generation += 1;
        // SAFETY: the table is ours.
        unsafe { vm::window(JUMPS).write_bytes(0, 16 * JUMP_SLOTS) }
        forget_pages()
    }
    /// The code of a page of the guest's memory changed.
    fn stale(&mut self, pa: u64) {
        let Some(l) = self.pages.remove(&pa) else { return };
        for n in l {
            let b = &mut self.blocks[n as usize];
            self.known.remove(&key(b.pa, &b.mode));
            b.stale = true;
            let (at, entry, off) = (b.at, b.entry, (b.pa & 4095) as u32);
            let mut s = vec![0xb8];
            s.extend((STALE | off << 8).to_le_bytes());
            s.extend([0x0f, 0x05]);
            patch(at, &s);
            patch(entry, &s)
        }
        self.generation += 1
    }

    /// Do what the guest's instructions for page tables and code ask for.
    fn notes(&mut self, sys: &mut Sys) {
        self.user = None;
        // Changed code alone is known by its place in memory.
        if sys.notes.iter().any(|n| !matches!(n, Note::Code(_) | Note::AllCode)) { self.low_clear() }
        for n in std::mem::take(&mut sys.notes) {
            if let Note::Page(va, _) = n {
                forget(va)
            }
            match n {
                Note::All => {
                    forget_pages();
                    self.kernel_clear();
                    for k in 0..self.spaces.len() { let s = &self.spaces[k]; let (a, f) = (s.asid, s.from); self.reset(k, a, f) }
                    self.kernel_moved(sys, None)
                }
                Note::Space(asid) => {
                    for k in 0..self.spaces.len() { if self.spaces[k].asid.is_some_and(|a| a ^ asid == 1) { self.spaces[k].user_tag = self.new_user_tag() } }
                    if let Some(k) = self.spaces.iter().position(|s| s.asid == Some(asid)) { let f = self.spaces[k].from; self.reset(k, Some(asid), f) }
                }
                Note::Page(va, _) if va >> 55 & 1 != 0 => {
                    if self.kernels.iter().any(|k| k.is_large(va)) {
                        for k in &mut self.kernels { k.clear(); k.large.clear() }
                        self.kernel_moved(sys, None)
                    } else {
                        for k in &mut self.kernels { k.clear_page(va.wrapping_add(HIGH)) }
                        self.kernel_moved(sys, Some(va >> 12))
                    }
                }
                // Linux may have two numbers for an address space, and the pages of programs are known by either.
                Note::Page(va, asid) if self.spaces.iter().any(|s| asid.is_none_or(|a| s.asid.is_some_and(|b| a ^ b < 2)) && s.is_large(va)) => {
                    for k in 0..self.spaces.len() {
                        let s = &self.spaces[k];
                        let (a, f) = (s.asid, s.from);
                        if asid.is_none_or(|n| a.is_some_and(|a| a ^ n < 2)) { self.reset(k, a, f) }
                    }
                }
                Note::Page(va, asid) => {
                    // SAFETY: an entry of our table.
                    unsafe { vm::window(USERS + 32 * ((va >> 12) as usize % USER_SLOTS)).write_bytes(0, 32) }
                    for s in self.spaces.iter_mut().filter(|s| asid.is_none() || s.asid == asid) {
                        s.clear_page(va.wrapping_add(LOW));
                        // The entries for this page are next to each other.
                        if s.code.remove(&(va >> 12)).is_some() { forget_calls(call_slot(va & !4095), 1024) }
                    }
                }
                Note::Code(pa) => self.stale(pa & !4095),
                Note::AllCode => self.flush(),
                Note::Switch => {
                    if self.how != (sys.sctlr, sys.tcr) {
                        self.how = (sys.sctlr, sys.tcr);
                        self.kernel_clear();
                        for k in 0..self.spaces.len() { let s = &self.spaces[k]; let (a, f) = (s.asid, s.from); self.reset(k, a, f) }
                        self.flat.code.clear();
                        for k in &mut self.kernels { k.code.clear() }
                        self.flush()
                    }
                    let from = sys.ttbr[1] & 0xffff_ffff_fffe;
                    if self.kernels[self.kernel].from != from {
                        self.kernel ^= 1;
                        if self.kernels[self.kernel].from != from {
                            self.kernels[self.kernel].clear();
                            self.kernels[self.kernel].from = from;
                            self.kernel_moved(sys, None)
                        }
                    }
                }
            }
        }
    }

    fn place(&mut self, c: &Cpu) -> Place {
        let w = self.which(c);
        if w == Which::User { self.switch(&c.sys) }
        let el1 = c.el != 0;
        let high = w == Which::Kernel;
        if w == Which::Low { self.low.used = 1 }
        let zero = el1 || c.sys.sctlr >> 14 & 1 != 0;
        let mode = Mode { el: c.el as u8, fp: c.sys.fp_allowed(c.el), slow: c.fpcr & !(3 << 22) != 0, counter: el1 || c.sys.counter_allowed(), zero, second: high && self.kernel == 1, many: c.sys.many(), fixed: high.then_some(c.pc & !4095) };
        // Linux may have two numbers for an address space, one for itself.
        let user = *self.user.get_or_insert_with(|| self.spaces.iter().find(|s| s.asid.is_some_and(|a| a ^ c.sys.asid() < 2) && s.from == c.sys.ttbr[0] & 0xffff_ffff_fffe).map_or(NOBODY, |s| s.user_tag));
        let s = self.space(w);
        // Code with other rights must not be found.
        const OTHER: [u64; 4] = [0x6a09_e667_f3bc_c908, 0xbb67_ae85_84ca_a73c, 0x3c6e_f372_fe94_f82c, 0xa54f_f53a_5f1d_36f0];
        let other = [mode.fp, mode.slow, mode.counter, mode.zero].iter().zip(OTHER).enumerate().fold(0, |v, (k, (b, o))| if *b { v ^ (o & !space::DISTINCT | 4 << k) } else { v });
        Place { root: s.cr3(), bias: if high { HIGH } else { LOW }, tag: if w == Which::Flat && el1 { 2 } else { s.tag ^ other }, user, mode }
    }

    /// Translated code for the guest's place. None: it cannot run there.
    fn find(&mut self, c: &Cpu, p: &Place) -> Option<u32> {
        if c.pc & 3 != 0 { return None }
        let w = self.which(c);
        let pa = self.space(w).code_at(&c.sys, c.pc)?;
        if let Some(n) = self.known.get(&key(pa, &p.mode)) { return Some(*n) }
        let base = c.sys.ram.host(pa & !4095, 4096)? as *const u32;
        // SAFETY: the page is in the guest's memory. That can change at any time, hence the volatile access.
        let page = |n: usize| (n < 1024).then(|| unsafe { base.add(n).read_volatile() });
        let t = stats::now();
        let out = translate::Block::translate(&page, (pa & 4095) as usize / 4, p.mode, self.gs, &mut self.constants);
        let (often, rarely) = out.code.split_at(out.rare as usize);
        if self.free + often.len() + 16 > RARE || self.free_rare + rarely.len() + 16 > CODE_SIZE { self.flush() }
        let (at, rare) = (self.free as u32, self.free_rare as u32);
        // Where a place in the code comes to be, and what that does to distances.
        let to = |k: u32| if k < out.rare { at + k } else { rare + k - out.rare };
        patch(at, often);
        patch(rare, rarely);
        for s in out.between.iter().copied() {
            let d = i32::from_le_bytes(out.code[s as usize..s as usize + 4].try_into().unwrap());
            patch(to(s), &(to((s as i32 + 4 + d) as u32) as i32 - to(s) as i32 - 4).to_le_bytes())
        }
        for s in out.shared { patch(to(s), &(-(to(s) as i32) - 4).to_le_bytes()) }
        self.free += often.len().next_multiple_of(16);
        self.free_rare += rarely.len();
        for (k, v) in self.constants.iter().enumerate() {
            // SAFETY: there is a place for each of them.
            unsafe { (vm::window(CONSTANTS + 16 * k) as *mut u128).write(*v) }
        }
        let (instructions, bytes) = (out.instructions, out.code.len());
        let n = self.blocks.len() as u32;
        let faults = out.faults.into_iter().map(|f| Fault { at: f.at + at, ..f }).collect();
        let links = out.links.into_iter().map(|l| Link { site: to(l.site), back: to(l.back), place: l.place.map(to), ..l }).collect();
        self.blocks.push(Block { at, entry: at + out.entry, rare, pa, mode: p.mode, stale: false, faults, links });
        self.known.insert(key(pa, &p.mode), n);
        self.pages.entry(pa & !4095).or_default().push(n);
        stats::translated(t, instructions, bytes);
        Some(n)
    }
    /// Tell translated code where the page of `va` is, for which there is the block `n`. Gives what stands for the page in the table of jumps.
    fn learn(&self, va: u64, p: &Place, n: u32) -> u64 {
        // Code of the kernel depends on its address too, other code only on its place in memory.
        let b = &self.blocks[n as usize];
        let page = match b.mode.fixed { Some(v) => v.wrapping_add(p.tag & !4095), None => b.pa & !4095 | b.mode.bits() };
        let k = page_slot(va);
        // SAFETY: entries of our tables.
        unsafe {
            (vm::window(PAGES + 8 * k) as *mut u64).write((va & !4095).wrapping_add(p.tag));
            (vm::window(PAGE_PLACES + 8 * k) as *mut u64).write(page);
            (vm::window(PAGE_NUMBERS + 4 * k) as *mut u32).write(page_number(b.pa, &b.mode).unwrap_or(0))
        }
        page
    }
    /// The block with this place in it.
    fn block_at(&self, at: u64) -> Option<&Block> { self.blocks[..self.blocks.partition_point(|b| if at < RARE as u64 { b.at } else { b.rare } as u64 <= at)].last() }

    /// The kernel used the memory of a program: remember where that is.
    fn remember(&mut self, c: &Cpu, va: u64, user: u64) {
        let Ok(l) = c.sys.walk(va) else { return };
        if user == NOBODY || va >> 55 != 0 || !c.sys.paging() || c.sys.ram.host(l.page, 4096).is_none() { return }
        if let Some(s) = self.spaces.iter_mut().find(|s| s.user_tag == user) { s.note(va, &l) }
        let page = va & !4095;
        let may = l.may >> sphyrna_arm::mmu::EL0;
        let tag = |r| if may & r != 0 { page | user } else { 0 };
        let e = [tag(sphyrna_arm::mmu::READ), tag(sphyrna_arm::mmu::WRITE), (vm::DIRECT + l.page).wrapping_sub(page), 0];
        // SAFETY: an entry of our table.
        unsafe { (vm::window(USERS + 32 * ((va >> 12) as usize % USER_SLOTS)) as *mut [u64; 4]).write(e) }
    }
}

/// The address of `ldtr` or `sttr`.
fn user_access(c: &Cpu, i: u32) -> Option<u64> {
    if i >> 21 & 0x1ff != 0x1c0 && i >> 21 & 0x1f9 != 0x1c0 || bits(i, 10, 2) != 2 || bits(i, 21, 1) != 0 { return None }
    Some(c.x[bits(i, 5, 5) as usize].wrapping_add(signed(bits(i, 12, 9) as u64, 9)))
}

/// Take in what the host's processor noted about calculations.
fn fold(c: &mut Cpu) {
    let m = vm::mxcsr();
    c.fpsr |= (*m & 1) | (*m >> 2 & 7) << 1 | (*m >> 5 & 1) << 4;
    *m &= !0x3f
}

/// A processor of the guest. The thread that makes it has to run it.
pub struct Processor { vm: Vm, cpu: *mut Cpu }

impl Processor {
    pub fn new(ram: &Ram, make: impl FnOnce() -> Cpu) -> std::io::Result<Processor> {
        let vm = Vm::new(ram)?;
        let cpu = vm::window(STATE) as *mut Cpu;
        // SAFETY: the window has a place for it. The memory stays as long as the program.
        unsafe { cpu.write(make()) }
        Ok(Processor { vm, cpu })
    }
    /// What other threads set when the guest should look around.
    pub fn pending(&self) -> &'static AtomicU64 {
        // SAFETY: as above, and it is only used as an atomic number.
        unsafe { AtomicU64::from_ptr(&raw mut (*self.cpu).pending) }
    }
    /// Until the guest switches off.
    pub fn run(&mut self) -> std::io::Result<End> {
        let mut end = None;
        // SAFETY: `Processor` is the only owner.
        let (c, pending) = (unsafe { &mut *self.cpu }, self.pending());
        stats::at_signal();
        self.vm.inside(|| end = Some(run(c, pending)))?;
        stats::show();
        Ok(end.unwrap())
    }
}

/// With nothing translated yet. Only inside of the machine.
fn engine() -> Engine {
    let kernel = |root: u64, pcid, tag| Space { root, pcid, asid: None, from: 0, code: Map::default(), large: Default::default(), tag, user_tag: 0, used: 0 };
    let mut tags = sphyrna_mem::clock::host();
    let high = || { let t = vm::new_table().unwrap(); vm::add_window(t, true).and_then(|_| vm::add_direct(t)).unwrap(); t };
    let flat = || { let t = vm::new_table().unwrap(); vm::add_window(t, true).unwrap(); t };
    let mut e = Engine {
        blocks: vec![], known: Map::default(), pages: Map::default(), free: 0, free_rare: 0, generation: 0,
        kernels: [kernel(high(), 1, space::tag(&mut tags, 1)), kernel(high(), 2, space::tag(&mut tags, 2))], kernel: 0, how: (0, 0),
        flat: kernel(flat(), 3, space::tag(&mut tags, 3)), low: kernel(flat(), 4, space::tag(&mut tags, 4)), tagged: 4,
        spaces: vec![], now: 0, user: None, time: 0, tags, user_tags: 0, constants: first_constants(), fpcr: 0, gs: gs_is_enough(),
    };
    e.flush();
    e
}
fn run(c: &mut Cpu, pending: &AtomicU64) -> End {
    let mut e = engine();
    *vm::mxcsr() = control(0);
    go(&mut e, c, pending)
}

/// `SPHYRNA_GS=0` is for tests of the other way on a processor that does not need it.
fn gs_is_enough() -> bool {
    // SAFETY: all processors of 64 bits have it.
    #[allow(unused_unsafe)]
    let c = unsafe { std::arch::x86_64::__cpuid(0) };
    (c.ebx, c.edx, c.ecx) == (u32::from_le_bytes(*b"Genu"), u32::from_le_bytes(*b"ineI"), u32::from_le_bytes(*b"ntel")) && std::env::var_os("SPHYRNA_GS").is_none_or(|v| v != "0")
}

fn go(e: &mut Engine, c: &mut Cpu, pending: &AtomicU64) -> End {
    loop {
        if c.sys.asked || pending.load(Relaxed) != 0 { if let Some(end) = attend(c, pending) { return end } }
        c.interrupt();
        if !c.sys.notes.is_empty() { e.notes(&mut c.sys) }
        let p = e.place(c);
        let Some(n) = e.find(c, &p) else { one(e, c, 0); continue };
        c.jit[HERE] = c.pc & !4095;
        c.tag = p.tag;
        c.jit[USER_TAG] = p.user;
        // Not in both places: what uses the wrong one would go unnoticed.
        let base = if e.gs { p.bias } else { c.jit[BIAS] = p.bias; 0 };
        let mut at = code(e.blocks[n as usize].entry);
        let mut all = false;
        // As long as the place stays the same.
        loop {
            #[cfg(test)]
            tests::ENTERED.set(tests::ENTERED.get() + 1);
            // SAFETY: translated code, with page tables that have it.
            let why = unsafe { let t = stats::before(p.mode.el); let why = vm::enter(at, p.root, base, all); stats::after(t, why, p.mode.el); why };
            all = false;
            let back = c.jit[vm::RIP];
            // Code of the kernel goes from page to page without saying so.
            if p.mode.fixed.is_some() && !matches!(why & 0xff, LOOKUP | MISSING) { if let Some(b) = e.block_at(back.wrapping_sub(code(1))) { c.jit[HERE] = b.mode.fixed.unwrap() } }
            let off = (why >> 8) as u64;
            if why & 0x80 != 0 {
                if exception(e, c, &p, why & 0x7f, back) { (at, all) = (back, true); continue }
                break
            }
            match why & 0xff {
                LOOKUP | MISSING => {
                    if why & 0xff == MISSING { c.pc = here(c) | c.pc & 4095 }
                    let Some(n) = same(e, c, &p) else { break };
                    let to = code(e.blocks[n as usize].at);
                    if p.tag != 2 {
                        let at = e.learn(c.pc, &p, n) | c.pc & 4095;
                        // SAFETY: entries of our tables.
                        unsafe {
                            (vm::window(JUMPS + 16 * slot(at)) as *mut [u64; 2]).write([at, to]);
                            (vm::window(CALLS + 16 * call_slot(c.pc)) as *mut [u64; 2]).write([c.pc.wrapping_add(p.tag), to])
                        }
                        c.jit[MISSES] = AFTER
                    }
                    at = to
                }
                INTERPRET => {
                    c.pc = here(c) + off;
                    let next = c.pc + 4;
                    let before = e.generation;
                    let i = e.block_at(back.wrapping_sub(code(1))).map_or(0, |b| c.sys.ram.read::<u32>((b.pa & !4095) + off));
                    if !one(e, c, i) { break }
                    if c.pc != next || c.sys.asked || c.waiting != 0 && c.daif & 0x80 == 0 { break }
                    if !c.sys.notes.is_empty() { e.notes(&mut c.sys) }
                    let mut q = e.place(c);
                    if q.mode.fixed.is_some() && p.mode.fixed.is_some() { q.mode.fixed = p.mode.fixed }
                    if e.generation != before || q != p { break }
                    at = back
                }
                LINK => {
                    let back = (back - code(0)) as u32;
                    let b = e.block_at(back as u64 - 1).unwrap();
                    let (l, from) = (*b.links.iter().find(|l| l.back == back).unwrap(), (b.pa, b.mode));
                    c.pc = here(c).wrapping_add_signed(l.to as i64);
                    let before = e.generation;
                    let Some(n) = same(e, c, &p) else { break };
                    let b = &e.blocks[n as usize];
                    let to = if l.backward { b.at } else { b.entry };
                    if e.generation == before && leads(from, l.to as i64, (b.pa, b.mode)) { patch(l.site, &(to as i32 - l.site as i32 - 4).to_le_bytes()) }
                    at = code(to)
                }
                FAR => {
                    let back = (back - code(0)) as u32;
                    let l = *e.block_at(back as u64 - 1).unwrap().links.iter().find(|l| l.back == back).unwrap();
                    c.pc = here(c).wrapping_add_signed(l.to as i64);
                    let before = e.generation;
                    let Some(n) = same(e, c, &p) else { break };
                    let b = &e.blocks[n as usize];
                    let to = if l.backward { b.at } else { b.entry };
                    if e.generation == before && p.tag != 2 {
                        // It looks for this page from now on, and jumps there, or looks for the code if there is another page.
                        if let Some(k) = page_number(b.pa, &b.mode) {
                            patch(l.place.unwrap(), &k.to_le_bytes());
                            patch(l.site, &(to as i32 - l.site as i32 - 4).to_le_bytes())
                        }
                        patch(back - 7, &[0x0f, 0x1f, 0x80, 0, 0, 0, 0]);
                        e.learn(c.pc, &p, n);
                    }
                    at = code(to)
                }
                STALE => {
                    c.pc = here(c) + off;
                    let (old, before) = ((back - code(0)) as u32, e.generation);
                    let from = e.block_at(old as u64 - 1).map(|b| (b.pa, b.mode));
                    let Some(n) = same(e, c, &p) else { break };
                    let b = &e.blocks[n as usize];
                    let to = b.at;
                    if e.generation == before && from.is_some_and(|f| leads(f, off as i64, (b.pa, b.mode))) {
                        // Who still jumps there finds the new one from now on.
                        let site = old - 7;
                        let mut j = vec![0xe9];
                        j.extend((to as i32 - site as i32 - 5).to_le_bytes());
                        patch(site, &j)
                    }
                    at = code(to)
                }
                _ => { c.pc = here(c) + off; pending.store(0, SeqCst); c.sys.asked = true; break }
            }
        }
    }
}

/// Which page the program is in, as it says itself.
fn here(c: &Cpu) -> u64 { c.jit[HERE] & !4095 }

/// May a jump in the block `from`, to `off` from the start of its page, lead to the block `to` from now on, for all who run it?
/// Blocks are given by their place in memory and their mode. Programs share them, and where one says that it is, `HERE`, may be
/// wrong. So `to` must be exactly where the jump goes: in the same page of the memory, or for code of the kernel, whose mode has its address, there.
fn leads(from: (u64, Mode), off: i64, to: (u64, Mode)) -> bool {
    let rights = |m: Mode| (Mode { fixed: None, ..m }, m.fixed.is_some());
    let page = |b: (u64, Mode)| b.1.fixed.unwrap_or(b.0 & !4095);
    rights(from.1) == rights(to.1) && page(from).wrapping_add_signed(off) == page(to) | to.0 & 4095
}

/// Go on at another place with the same rights.
fn same(e: &mut Engine, c: &mut Cpu, p: &Place) -> Option<u32> {
    // The kernel has other page tables for each half.
    if c.el != 0 && c.sys.paging() && (c.pc >> 55 & 1 != 0) != (p.bias == HIGH) { return None }
    let p = Place { mode: Mode { fixed: p.mode.fixed.map(|_| c.pc & !4095), ..p.mode }, ..*p };
    let n = e.find(c, &p)?;
    c.jit[HERE] = c.pc & !4095;
    Some(n)
}

/// Interpret one instruction, `i`, or 0 if it is not known. False: it did not end in the usual way.
fn one(e: &mut Engine, c: &mut Cpu, i: u32) -> bool {
    stats::interpreted(c, i);
    #[cfg(test)]
    tests::INTERPRETED.set(tests::INTERPRETED.get() + 1);
    fold(c);
    let user = if c.el == 1 { user_access(c, i) } else { None };
    let r = step(c);
    if c.fpcr != e.fpcr { e.fpcr = c.fpcr; *vm::mxcsr() = control(c.fpcr) }
    match r {
        Ok(()) => {
            if let Some(va) = user {
                // A program that has not run yet has no page tables here, but its memory is filled already.
                if e.user == Some(NOBODY) && va >> 55 == 0 && c.sys.paging() { e.switch(&c.sys); c.jit[USER_TAG] = e.spaces[e.now].user_tag }
                let u = c.jit[USER_TAG];
                e.remember(c, va, u)
            }
            true
        }
        Err(t) => { finish(c, t); false }
    }
}

/// An exception in translated code. True: go on where it was.
fn exception(e: &mut Engine, c: &mut Cpu, p: &Place, kind: u32, at: u64) -> bool {
    if kind == 14 {
        let w = e.which(c);
        let write = c.jit[vm::ERROR] & 2 != 0;
        loop {
            let r = e.space(w).fill(&c.sys, c.jit[vm::CR2], p.bias, write);
            match r { Some(true) => { stats::filled(); return true } Some(false) => break, None => e.scarce() }
        }
    }
    // The interpreter says better whether the operation is invalid.
    if kind == 19 { *vm::mxcsr() &= !1 }
    let at = at.wrapping_sub(code(0));
    assert!(at < CODE_SIZE as u64, "exception {kind} at {:#x} outside of translated code, address {:#x}", c.jit[vm::RIP], c.jit[vm::CR2]);
    let b = e.block_at(at).unwrap();
    let Ok(n) = b.faults.binary_search_by_key(&(at as u32), |f| f.at) else { panic!("exception {kind} (error {:x}) in translated code at {at:#x}, address {:#x}, block for {:#x}", c.jit[vm::ERROR], c.jit[vm::CR2], b.pa) };
    let f = b.faults[n];
    let page = b.pa & !4095;
    c.pc = here(c) + 4 * f.index as u64;
    let x = c.jit[vm::RFLAGS];
    let (n, z, v, carry) = (x >> 7 & 1, x >> 6 & 1, x >> 11 & 1, x & 1);
    match f.flags {
        IN_HOST | IN_HOST_INVERTED => c.set_nzcv((n << 3 | z << 2 | (carry ^ (f.flags == IN_HOST_INVERTED) as u64) << 1 | v) as u32),
        IN_HOST_FP => c.set_nzcv(match (z, x >> 2 & 1, carry) { (_, 1, _) => 3, (1, _, _) => 6, (_, _, 1) => 8, _ => 2 }),
        _ => {}
    }
    let i = c.sys.ram.read::<u32>(page + 4 * f.index as u64);
    // An address that this processor does not have: a kernel at low addresses uses high ones, to move itself to where it wants to be. No base of `gs` does for
    // both, and it will do that again at once. Then it is faster to interpret all of it than to stop each time.
    let more = kind == 13 && e.which(c) == Which::Low;
    if one(e, c, i) && more { for _ in 0..1000 { if !c.sys.notes.is_empty() || c.sys.asked || c.pc >> 55 & 1 != 0 || !one(e, c, 0) { break } } }
    false
}
