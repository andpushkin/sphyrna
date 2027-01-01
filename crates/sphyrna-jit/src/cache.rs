use crate::block::{self, Block, N_GPR};
use crate::*;
use crate::zero::Zeros;
use sphyrna_a64::Asm;
use sphyrna_x86::iced_x86::{Decoder, DecoderOptions};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Jumps reach 128 MiB, so the cache is not larger.
pub const SIZE: usize = 128 << 20;

// An address where a write was tried again, and how often in a row.
thread_local! { static RETRY: std::cell::Cell<(u64, u32)> = const { std::cell::Cell::new((0, 0)) }; }

/// The same memory twice: written through one address, run through the other.
#[derive(Clone, Copy)]
pub struct Words { rw: *mut u32, pub rx: u64 }
// SAFETY: the mapping stays as long as the program. Single words are changed in one step, and all else only by the owner of `Memory`.
unsafe impl Send for Words {}
unsafe impl Sync for Words {}

/// Memory for translated code, and the pieces around all blocks.
pub struct Memory {
    pub words: Words,
    /// In instructions, as are all positions here.
    pub used: usize,
    pub stubs: Stubs,
    pub links: usize,
}
#[derive(Clone, Copy, Default)]
pub struct Stubs { pub enter_step: usize, pub exit: usize, pub step: usize, pub ret_miss: usize, pub leave: usize, pub miss: usize, pub look: usize, pub x87: x87::Routines }
impl std::ops::Deref for Memory { type Target = Words; fn deref(&self) -> &Words { &self.words } }

pub struct Cache {
    pub code: Memory,
    live: HashMap<u64, usize>,
    /// Translations for those who know something about XMM registers.
    special: HashMap<u64, Vec<(Zeros, usize)>>,
    knows: HashMap<usize, Zeros>,
    /// For `Source::stack`.
    pub stack: u32,
    by_place: BTreeMap<usize, Block>,
    /// Guest pages with translated code, and the blocks there.
    pages: BTreeMap<u64, Vec<usize>>,
    readable: HashSet<u64>,
    /// Ranges (from, to) that the guest can both write and run.
    writable: Vec<(u64, u64)>,
    /// Pages there that are write-protected for now.
    guarded: HashSet<u64>,
    /// Where native functions take the place of the guest's.
    pub patches: HashMap<u64, Patch>,
}

/// What an address stands for.
pub enum Special { No, Native, Return, Resolver(Patch) }

/// The instruction at `pc`, in a program with code of the usual size for its kind.
pub fn decode(pc: u64) -> Instruction { decode_as(WIDTH.load(Relaxed), pc, pc) }
/// `at` is where the instruction is, and `pc` its address in its segment.
pub fn decode_as(bits: u32, at: u64, pc: u64) -> Instruction {
    // Of the bytes there, those that can be read, up to 15.
    let here = 4096 - (at & 4095) as usize;
    let mut buf = [0u8; 15];
    let n = if here >= 15 || page_readable(at + here as u64) { 15 } else { here };
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, buf.as_mut_ptr(), n) }
    Decoder::with_ip(bits, &buf[..n], pc, DecoderOptions::NONE).decode()
}

/// Asks the kernel, so that a wild address is no fault.
pub fn page_readable(a: u64) -> bool {
    let mut b = 0u8;
    let to = libc::iovec { iov_base: &mut b as *mut u8 as _, iov_len: 1 };
    let from = libc::iovec { iov_base: a as _, iov_len: 1 };
    unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &from, 1, 0) == 1 }
}

/// Native code that the guest found a pointer to in some structure. All of the guest's memory is below 2^47.
fn is_code(pc: u64) -> bool {
    let mut i: libc::Dl_info = unsafe { std::mem::zeroed() };
    unsafe { libc::dladdr(pc as _, &mut i) != 0 }
}

impl Words {
    pub fn addr(&self, at: usize) -> u64 { self.rx + at as u64 * 4 }
    /// The position of an address in the code, or something that is none.
    pub fn place(&self, a: u64) -> usize { (a.wrapping_sub(self.rx) / 4) as usize }
    /// Make written instructions visible to the instruction fetch of all cores.
    fn sync(&self, at: usize, n: usize) {
        unsafe {
            let (w, x) = (self.rw.add(at) as u64, self.addr(at));
            let len = n as u64 * 4;
            use std::arch::asm;
            let mut a = w & !15;
            while a < w + len { asm!("dc cvau, {a}", a = in(reg) a); a += 16 }
            asm!("dsb ish");
            let mut a = x & !15;
            while a < x + len { asm!("ic ivau, {a}", a = in(reg) a); a += 16 }
            asm!("dsb ish", "isb");
        }
    }
    pub fn patch(&self, at: usize, v: u32) {
        unsafe { (*(self.rw.add(at) as *const std::sync::atomic::AtomicU32)).store(v, std::sync::atomic::Ordering::Release) }
        self.sync(at, 1);
    }
    pub fn read(&self, at: usize) -> u32 { unsafe { (*(self.rw.add(at) as *const std::sync::atomic::AtomicU32)).load(Relaxed) } }

    /// The access at host address `pc` was not aligned, which `ldapr` and `stlr` do not allow.
    /// Change it to a plain one with a fence, for good. Gives the address to go on at. Several threads can do this at once.
    pub fn fence_unaligned(&self, pc: u64) -> Option<u64> {
        let at = self.place(pc);
        let w = self.read(at);
        let (size, regs) = (w >> 30, w & 0x3ff);
        if w & 0x3fff_fc00 == 0x38bf_c000 {
            self.patch(at + 1, 0xd503_39bf);
            self.patch(at, 0x3940_0000 | size << 30 | regs);
            Some(pc)
        } else if w & 0x3fff_fc00 == 0x089f_fc00 {
            self.patch(at - 1, 0xd503_3bbf);
            // Another thread can be between the two: past the old `nop`, and about to do a store that
            // no longer orders itself. This is a barrier in all of them.
            barrier_everywhere();
            self.patch(at, 0x3900_0000 | size << 30 | regs);
            Some(pc - 4)
        } else if w & 0x3fff_fc00 == 0x3940_0000 {
            // Another thread came here first and has done it.
            Some(pc)
        } else { (w & 0x3fff_fc00 == 0x3900_0000 && self.read(at - 1) == 0xd503_3bbf).then_some(pc - 4) }
    }
}

impl Memory {
    pub fn new() -> Self {
        let (rw, rx) = unsafe {
            let fd = libc::memfd_create(c"sphyrna-code".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0 && libc::ftruncate(fd, SIZE as i64) == 0, "no memory for the code cache");
            let map = |p| libc::mmap(std::ptr::null_mut(), SIZE, p, libc::MAP_SHARED, fd, 0);
            let r = (map(libc::PROT_READ | libc::PROT_WRITE), map(libc::PROT_READ | libc::PROT_EXEC));
            assert!(r.0 != libc::MAP_FAILED && r.1 != libc::MAP_FAILED, "cannot map the code cache");
            libc::close(fd);
            r
        };
        RX.store(rx as u64, Relaxed);
        Memory { words: Words { rw: rw as _, rx: rx as u64 }, used: 0, stubs: Stubs::default(), links: 0 }
    }
    /// A copy of the code in memory of its own, for a new process.
    pub fn copy(&self) -> i32 {
        unsafe {
            let fd = libc::memfd_create(c"sphyrna-code".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0 && libc::ftruncate(fd, SIZE as i64) == 0, "no memory for the code cache");
            let (mut at, end) = (0, self.used * 4);
            while at < end {
                let n = libc::pwrite(fd, (self.rw as *const u8).add(at) as _, end - at, at as i64);
                assert!(n > 0, "cannot copy the code cache");
                at += n as usize;
            }
            fd
        }
    }
    /// Use that copy, at the same addresses.
    pub fn use_copy(&mut self, fd: i32) {
        unsafe {
            for (a, p) in [(self.rw as u64, libc::PROT_READ | libc::PROT_WRITE), (self.rx, libc::PROT_READ | libc::PROT_EXEC)] {
                let r = libc::mmap(a as _, SIZE, p, libc::MAP_SHARED | libc::MAP_FIXED, fd, 0);
                assert!(r != libc::MAP_FAILED, "cannot map the code cache");
            }
        }
        self.sync(0, self.used);
    }

    pub fn enter(&self) -> extern "C" fn(&mut Cpu, u64) { unsafe { std::mem::transmute(self.rx) } }

    pub fn write(&mut self, code: &[u32]) -> usize {
        let at = self.used;
        assert!(at + code.len() <= SIZE / 4, "the code cache is full");
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), self.rw.add(at), code.len()) }
        self.used += code.len();
        self.sync(at, code.len());
        at
    }
    /// The target of the jump at `site` is not always the same code: look for it each time without leaving.
    pub fn look(&mut self, site: u64) {
        let site = ((site - self.rx) / 4) as usize;
        let to = |at: usize, w: u32| (at as i64 + ((w << 6) as i32 >> 6) as i64) as usize;
        let start = to(site, self.read(site));
        for at in start..start + 12 {
            let w = self.read(at);
            if w >> 26 == 5 && to(at, w) == self.stubs.exit { return self.patch(at, 0x1400_0000 | (self.stubs.look as i64 - at as i64) as u32 & 0x03ff_ffff) }
        }
    }
    /// Let the jump at `site` go to `host` directly.
    pub fn link(&mut self, site: u64, cond: u64, host: u64) {
        self.links += 1;
        let at = ((site - self.rx) / 4) as usize;
        let d = (host as i64 - site as i64) / 4;
        self.patch(at, self.read(at) & 0xfc00_0000 | d as u32 & 0x03ff_ffff);
        if cond != 0 {
            let d = (host as i64 - cond as i64) / 4;
            if d.abs() < 1 << 18 {
                let at = ((cond - self.rx) / 4) as usize;
                self.patch(at, self.read(at) & !(0x7ffff << 5) | (d as u32 & 0x7ffff) << 5);
            }
        }
    }
}

/// For a jump where `zero` is known: what the translation to use relies on, and that, if there is one already.
/// Not every combination is worth one of its own.
pub fn choose(zero: Zeros, there: Option<&Vec<(Zeros, usize)>>) -> (Zeros, Option<usize>) {
    if zero == 0 { return (0, None) }
    let Some(v) = there else { return (zero, None) };
    if let Some(x) = v.iter().find(|x| x.0 == zero) { return (zero, Some(x.1)) }
    if v.len() < 4 { return (zero, None) }
    v.iter().filter(|x| x.0 & !zero == 0).max_by_key(|x| x.0.count_ones()).map_or((0, None), |x| (x.0, Some(x.1)))
}

impl block::Source for Cache {
    fn take(&mut self, pc: u64, first: bool) -> Option<Instruction> {
        if !first && !self.can_read(pc) { return None }
        self.guard(pc);
        Some(decode(pc))
    }
    fn peek(&mut self, pc: u64) -> Option<Instruction> {
        // What is there now can be replaced without a block that only looks at it being thrown away.
        if !self.can_read(pc) || !self.can_read(pc + 14) || self.is_writable(pc) { return None }
        Some(decode(pc)).filter(|i| !i.is_invalid())
    }
    fn special(&mut self, pc: u64) -> Special { self.what_is(pc) }
    fn patch(&self, pc: u64) -> Option<Patch> { self.patches.get(&pc).copied() }
    fn stubs(&self) -> Stubs { self.code.stubs }
    fn stack(&self) -> u32 { self.stack }
}

impl Cache {
    pub fn new() -> Self {
        let mut code = Memory::new();
        let mut a = Asm::default();
        runtime(&mut a, &mut code);
        code.write(&a.code);
        Cache { code, live: HashMap::new(), special: HashMap::new(), knows: HashMap::new(), stack: 0, by_place: BTreeMap::new(), pages: BTreeMap::new(), readable: HashSet::new(), writable: Vec::new(),
            guarded: HashSet::new(), patches: HashMap::new() }
    }
    /// Interpret one instruction in a way that a fault can leave.
    pub fn enter_step(&self) -> extern "C" fn(&mut Cpu, &Instruction) { unsafe { std::mem::transmute(self.code.addr(self.code.stubs.enter_step)) } }
    pub fn rx_exit(&self) -> u64 { self.code.addr(self.code.stubs.exit) }

    /// Can code be decoded there without a fault?
    pub fn can_read(&mut self, pc: u64) -> bool {
        let p = pc >> 12;
        self.readable.contains(&p) || page_readable(pc) && self.readable.insert(p)
    }

    pub fn set_writable(&mut self, from: u64, len: u64, yes: bool) {
        let to = from + len;
        self.patches.retain(|a, _| !(from..to).contains(a));
        self.writable = self.writable.iter().flat_map(|&(a, b)| [(a, b.min(from)), (a.max(to), b)]).filter(|(a, b)| a < b).collect();
        if yes { self.writable.push((from, to)) }
        WRITABLE.store(self.writable.len() as u64, Relaxed);
        // The system call that brought us here has set the protection anew.
        self.guarded.retain(|p| !(from..to).contains(&(p << 12)));
        GUARDED.store(self.guarded.len() as u64, Relaxed);
    }
    pub fn is_writable(&self, pc: u64) -> bool { self.writable.iter().any(|(a, b)| (*a..*b).contains(&pc)) }
    /// Before code at `pc` is read for translation: the next write to it must be seen.
    pub fn guard(&mut self, pc: u64) {
        if self.writable.is_empty() { return }
        for a in [pc, pc + 14] {
            if self.is_writable(a) && self.guarded.insert(a >> 12) {
                GUARDED.store(self.guarded.len() as u64, Relaxed);
                unsafe { libc::mprotect((a & !4095) as _, 4096, libc::PROT_READ) };
            }
        }
    }
    pub fn unguard(&mut self, a: u64) -> bool {
        if !self.guarded.remove(&(a >> 12)) {
            // Another thread can have lifted it since the fault, and a third one can guard it again before the next try. That can happen many
            // times in a row if all of them write to code that they run. But not for ever: then it is a fault of the guest.
            let n = match RETRY.get() { (at, n) if at == a => n + 1, _ => 0 };
            RETRY.set((a, n));
            return self.is_writable(a) && n < 1000;
        }
        RETRY.set((0, 0));
        self.invalidate(a & !4095, 4096);
        GUARDED.store(self.guarded.len() as u64, Relaxed);
        unsafe { libc::mprotect((a & !4095) as _, 4096, libc::PROT_READ | libc::PROT_WRITE) };
        true
    }
    pub fn unguard_all(&mut self) -> bool {
        let all: Vec<u64> = self.guarded.iter().copied().collect();
        for p in &all { self.unguard(p << 12); }
        !all.is_empty()
    }

    pub fn what_is(&mut self, pc: u64) -> Special {
        if let Some(p) = self.patches.get(&pc) { return if let Patch::Resolver(..) = p { Special::Resolver(*p) } else { Special::Native } }
        if pc >= 1 << 47 { return if is_code(pc) { Special::Native } else { Special::No } }
        if !self.can_read(pc) { return Special::No }
        match sphyrna_thunk::marked(pc) { None => Special::No, Some(sphyrna_thunk::RETURN) => Special::Return, Some(_) => Special::Native }
    }
    pub fn patch_at(&mut self, pc: u64, p: Option<Patch>) {
        self.invalidate(pc, 1);
        match p { Some(p) => self.patches.insert(pc, p), None => self.patches.remove(&pc) };
        CHANGES.fetch_add(1, Relaxed);
    }

    /// The translation for `pc`, and if it is only for those who come from the jump at `site`.
    pub fn find(&mut self, pc: u64, ordered: bool, site: u64) -> (u64, bool) {
        let zero = self.knows.get(&self.code.place(site)).copied().unwrap_or(0);
        let (zero, at) = choose(zero, self.special.get(&pc));
        if let Some(at) = at.or_else(|| self.live.get(&pc).copied().filter(|_| zero == 0)) { return (self.code.addr(at), zero != 0) }
        let (code, mut b) = { let at = self.code.used; block::translate(self, at, pc, ordered, zero) };
        let at = self.code.write(&code);
        b.len = code.len();
        if zero == 0 { self.live.insert(pc, at); } else { self.special.entry(pc).or_default().push((zero, at)) }
        for p in &b.pages { self.pages.entry(*p).or_default().push(at) }
        for (site, cond, to, zero) in std::mem::take(&mut b.exits) {
            // Whoever is not linked here comes to `find` the first time.
            if zero != 0 { self.knows.insert(at + site, zero); continue }
            if let Some(t) = self.live.get(&to) { self.code.link(self.code.addr(at + site), cond.map_or(0, |c| self.code.addr(at + c)), self.code.addr(*t)) }
        }
        self.by_place.insert(at, b);
        (self.code.addr(at), zero != 0)
    }

    pub fn invalidate(&mut self, from: u64, len: u64) {
        let (first, last) = (from >> 12, from.saturating_add(len - (len != 0) as u64) >> 12);
        if len > 1 << 32 { self.readable.clear() } else { for p in first..=last { self.readable.remove(&p); } }
        let hit: Vec<u64> = self.pages.range(first..=last).map(|(p, _)| *p).collect();
        for p in hit {
            for at in self.pages.remove(&p).unwrap() {
                let b = &self.by_place[&at];
                let special = self.special.get_mut(&b.pc).and_then(|v| Some(v.swap_remove(v.iter().position(|x| x.1 == at)?)));
                if special.is_some() || self.live.get(&b.pc) == Some(&at) {
                    if special.is_none() { self.live.remove(&b.pc); }
                    for n in &b.begins { self.code.patch(at + n, 0x1400_0000 | (b.again - n) as u32 & 0x03ff_ffff) }
                }
            }
        }
    }

    /// The access at host address `pc` was not aligned. Gives the address to go on at.
    pub fn fence_unaligned(&mut self, pc: u64) -> Option<u64> {
        self.code.fence_unaligned(pc).or_else(|| {
            // No other instruction can do an atomic operation there: interpret it.
            let at = self.code.place(pc);
            let (start, b) = self.by_place.range(..=at).next_back()?;
            b.atomics.iter().find(|(s, _)| *s as usize == at - start).map(|(_, to)| self.code.addr(start + *to as usize))
        })
    }

    pub fn guest_pc(&self, host: u64) -> Option<u64> {
        let at = ((host - self.code.rx) / 4) as usize;
        let (start, b) = self.by_place.range(..=at).next_back()?;
        let off = (at - start) as u32;
        let k = b.places.partition_point(|(o, _)| *o <= off);
        k.checked_sub(1).map(|k| b.places[k].1)
    }

    /// Upper halves of YMM registers that are only in registers of the host there.
    pub fn dirt(&self, host: u64) -> &[(u8, u8)] {
        let at = ((host - self.code.rx) / 4) as usize;
        let Some((start, b)) = self.by_place.range(..=at).next_back() else { return &[] };
        let k = b.dirt.partition_point(|(o, _)| *o as usize <= at - start);
        if k == 0 { &[] } else { &b.dirt[k - 1].1 }
    }

    /// Changes of the x87 stack that are not stored there.
    pub fn late(&self, host: u64) -> Option<x87::Late> {
        let at = ((host - self.code.rx) / 4) as usize;
        let (start, b) = self.by_place.range(..=at).next_back()?;
        let k = b.lates.partition_point(|(o, _)| *o as usize <= at - start);
        b.lates[..k].last()?.1
    }

    pub fn stats(&self) -> String {
        let guest: usize = self.by_place.values().map(|b| b.places.len()).sum();
        let mut left: HashMap<&str, usize> = HashMap::new();
        for b in self.by_place.values() { for n in &b.interpreted { *left.entry(n).or_default() += 1 } }
        let mut left: Vec<_> = left.into_iter().collect();
        left.sort_by_key(|x| std::cmp::Reverse(x.1));
        left.truncate(30);
        format!("{} blocks, {guest} instructions to {}, {} jumps linked, interpreted: {left:?}", self.by_place.len(), self.code.used, self.code.links)
    }
}

fn barrier_everywhere() {
    const EXPEDITED: i32 = 1 << 3;
    const REGISTER: i32 = 1 << 4;
    static KNOWN: std::sync::Once = std::sync::Once::new();
    unsafe {
        KNOWN.call_once(|| { libc::syscall(libc::SYS_membarrier, REGISTER, 0, 0); });
        if libc::syscall(libc::SYS_membarrier, EXPEDITED, 0, 0) != 0 { libc::syscall(libc::SYS_membarrier, 1, 0, 0); }
    }
}

/// The code around all blocks.
pub fn runtime(a: &mut Asm, c: &mut Memory) {
    use block::{gpr, AF, CPU, LUT, NZCV, PF, RAS};
    use sphyrna_a64::SP;
    let jit = |k: usize| 192 + 8 * k as i32;
    let state = |a: &mut Asm, load: bool| {
        for k in (0..N_GPR).step_by(2) { a.pair(load, 2, gpr(k), gpr(k + 1), CPU, 8 * k as i32) }
        a.pair(load, 2, NZCV, PF, CPU, 136);
        a.mem_i(load, 3, AF, CPU, 152);
        a.add_i(true, 4, CPU, 256);
        for k in (0..16).step_by(2) { a.vpair(load, 2, 16 + k, 17 + k, 4, 16 * k as i32) }
        a.mem_i(load, 3, RAS, CPU, jit(SHADOW) as i64);
        if load { a.mem_i(true, 3, LUT, CPU, jit(LOOKUP) as i64); }
    };
    let begin = |a: &mut Asm| {
        a.pair(false, 3, 29, 30, SP, -160);
        a.mov_sp(29, SP);
        for k in 0..5 { a.pair(false, 2, 19 + 2 * k, 20 + 2 * k, SP, 16 + 16 * k as i32) }
        for k in 0..4 { a.dpair(false, 8 + 2 * k, 9 + 2 * k, SP, 96 + 16 * k as i32) }
        a.mov(true, CPU, 0);
    };
    // enter(cpu, host)
    begin(a);
    a.mov(true, 30, 1);
    state(a, true);
    a.br(30);

    // x0: guest address to go on at, x1: why, x2: the conditional jump.
    c.stubs.exit = a.here();
    a.mem_i(false, 3, 0, CPU, 128);
    a.pair(false, 2, 1, RAS, CPU, jit(WHY)); // RETURN is free here
    a.mem_i(false, 3, 2, CPU, jit(COND) as i64);
    state(a, false);
    let leave = a.here();
    LEAVE.store(c.rx + leave as u64 * 4, Relaxed);
    for k in 0..5 { a.pair(true, 2, 19 + 2 * k, 20 + 2 * k, SP, 16 + 16 * k as i32) }
    for k in 0..4 { a.dpair(true, 8 + 2 * k, 9 + 2 * k, SP, 96 + 16 * k as i32) }
    a.pair(true, 1, 29, 30, SP, 160);
    a.ret(30);

    // Interpret the instruction at x0 (a pointer to it decoded), then return to x30.
    c.stubs.step = a.here();
    a.mem_i(false, 3, 30, CPU, jit(RETURN) as i64);
    a.mov(true, 1, 0);
    state(a, false);
    a.mov(true, 0, CPU);
    a.mem_i(true, 3, 2, CPU, jit(STEP) as i64);
    a.mov_sp(3, SP);
    a.mem_i(false, 3, 3, CPU, jit(STACK) as i64);
    a.blr(2);
    let bad = a.cbnz(true, 0);
    state(a, true);
    a.mem_i(true, 3, 30, CPU, jit(RETURN) as i64);
    a.ret(30);
    a.fix(bad);
    a.b_to(leave);

    c.stubs.enter_step = a.here();
    begin(a);
    a.mem_i(true, 3, 2, CPU, jit(STEP) as i64);
    a.mov_sp(3, SP);
    a.mem_i(false, 3, 3, CPU, jit(STACK) as i64);
    a.blr(2);
    a.b_to(leave);

    // A return to an address (x0) that no call expected.
    c.stubs.ret_miss = a.here();
    a.mem_i(true, 3, RAS, CPU, jit(SHADOW_TOP) as i64);
    block::lookup(a, false, c.stubs.exit, 0);
    c.stubs.x87 = x87::routines(a);
}
