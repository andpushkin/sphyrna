//! Runs an arm64 machine on an arm64 computer that has no KVM for it.
//!
//! The guest's registers are in the registers of the same name for as long as translated code runs, and most instructions are
//! those of the guest. Its addresses are looked up in a table in front of every access. All that is rare comes back here, where
//! the interpreter does it.
//!
//! Each processor of a machine has its own translated code. To make it is cheap here, and so nobody changes code that somebody else may be running.
mod translate;

use crate::cache::{Memory, SIZE};
use sphyrna_a64::{Asm, Sh, SP, ZR};
use sphyrna_arm::mmu::{EL0, READ, RUN, WRITE};
use sphyrna_arm::{attend, finish, step, Cpu, Note, Sys, Trap};
use sphyrna_mem::End;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::offset_of;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use translate::{field, jit, make, Mode, Site, BASE, T0, T1, T2};

/// How many pages the tables have, as powers of two.
const KERNEL_BITS: u32 = 10;
const USER_BITS: u32 = 9;
/// How many addresses of code.
const LUT_BITS: u32 = 16;
/// Of these there is one for each kind of pages.
const LARGE_BITS: u32 = 12;

// Slots of `Cpu::jit`.
const ADDRESS: usize = 0;
/// The page of the program that runs.
const PAGE: usize = 1;
/// The number of its address space, in the upper 16 bits.
const SPACE: usize = 2;
const TABLE: usize = 3;
/// Which `Site` translated code left from.
const WHY: usize = 4;
const STACK: usize = 5;
const FLAGS: usize = 6;
/// The larger tables for the kernel and for programs, and what valid entries of that for the kernel have as the last number. (For
/// programs it is `SPACE`.)
const LARGE: usize = 7;
const TIME: usize = 9;
/// Not 0: there is something in the table for programs.
const FILLED: usize = 10;
const SPILL: usize = 11;
/// Not a site: the instruction at the host's address in `ADDRESS` does not exist.
const ILLEGAL: u64 = u64::MAX;

/// A page: the address divided by 4096 if it can be read, how far the host's address is from the guest's, and the first again if
/// it can be written. The last number is for the larger tables.
type Entry = [u64; 4];
const NO_PAGE: Entry = [u64::MAX, 0, u64::MAX, u64::MAX];
/// The place in a larger table.
fn large(va: u64) -> usize { let k = va >> 12; (k ^ k >> LARGE_BITS) as usize & ((1 << LARGE_BITS) - 1) }

/// What translated code reaches from its base register, which points to `user`.
#[repr(C)]
struct Hot {
    /// For EL1, from the last to the first.
    kernel: [Entry; 1 << KERNEL_BITS],
    /// For what has the rights of EL0.
    user: [Entry; 1 << USER_BITS],
    cpu: Cpu,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key { User(u64), Kernel(u64) }
struct Block { key: Key, again: usize, marks: Vec<u32>, pc: u64 }

/// An address space: what TTBR0 and the number in use were.
struct Space { table: u64, asid: u16, number: u64 }

/// What was translated before.
struct Cache {
    code: Memory,
    start: usize,
    exit: usize,
    misses: [usize; 4],
    sites: Vec<Site>,
    /// Code of programs by physical address: it works wherever it is mapped.
    user: HashMap<u64, usize>,
    /// That of the kernel by virtual address, which it contains.
    kernel: HashMap<u64, usize>,
    /// Where the kernel's pages with code are.
    kernel_pages: HashMap<u64, (u64, Vec<usize>)>,
    /// There may be some at the addresses of programs.
    low: bool,
    /// By physical page.
    pages: HashMap<u64, Vec<usize>>,
    /// Virtual pages that programs ran code on, by any address space.
    ran: HashSet<u64>,
    blocks: BTreeMap<usize, Block>,
    /// Address of the guest (for the kernel plus 1, for programs with the number of the address space), and the host's.
    table: Box<[[u64; 2]; 1 << LUT_BITS]>,
    /// Instructions that this computer could not run, or what stands for them here. The interpreter does them from then on.
    absent: HashSet<u32>,
    dropped: usize,
    emptied: usize,
}

/// What a page may be used for.
fn page(s: &Sys, va: u64, user: bool) -> Option<(u64, *const u32)> {
    let l = s.walk(va).ok()?;
    if l.may >> if user { EL0 } else { 0 } & RUN == 0 { return None }
    Some((l.page, s.ram.host(l.page, 4096)? as _))
}

/// Reads the guest's code. In a program all of it is on the page where the guest is.
struct Reader<'a> { c: &'a mut Cpu, pages: Vec<(u64, u64, *const u32)>, absent: &'a HashSet<u32> }
impl Reader<'_> {
    fn page(&mut self, at: u64) -> Option<*const u32> {
        let va = at & !4095;
        if let Some(p) = self.pages.last().filter(|p| p.0 == va || self.c.el == 0) { return Some(p.2) }
        let (pa, host) = page(&self.c.sys, at, self.c.el == 0)?;
        self.pages.push((va, pa, host));
        Some(host)
    }
}
impl translate::Source for Reader<'_> {
    fn read(&mut self, at: u64) -> Option<u32> {
        // SAFETY: inside of a page of the guest's memory. Others may change it at any time.
        self.page(at).map(|p| unsafe { p.add((at & 4095) as usize / 4).read_volatile() })
    }
    fn absent(&self, i: u32) -> bool { self.absent.contains(&i) }
    fn exists(&mut self, i: u32) -> bool { sphyrna_arm::exists(self.c, i) }
}

impl Cache {
    fn new() -> Cache {
        let mut code = Memory::new();
        let mut a = Asm::default();
        let (exit, misses) = runtime(&mut a);
        code.write(&a.code);
        Cache { start: code.used, code, exit, misses, sites: vec![], user: HashMap::new(), kernel: HashMap::new(), kernel_pages: HashMap::new(), low: false, pages: HashMap::new(), ran: HashSet::new(),
            blocks: BTreeMap::new(), table: vec![[u64::MAX, 0]; 1 << LUT_BITS].try_into().expect("the size of the table"), absent: HashSet::new(), dropped: 0, emptied: 0 }
    }
    /// The code for where the guest is, which was translated before or is now. None: it cannot run there.
    fn find(&mut self, c: &mut Cpu, mode: Mode) -> Option<u64> {
        let (pc, user) = (c.pc, c.el == 0);
        if pc & 3 != 0 || user && pc >> 48 != 0 { return None }
        let key = if user { Key::User(page(&c.sys, pc, true)?.0 | pc & 4095) } else { Key::Kernel(pc) };
        let known = match key { Key::User(a) => self.user.get(&a), Key::Kernel(a) => self.kernel.get(&a) };
        let at = match known { Some(at) => *at, None => {
            self.room();
            let mut r = Reader { c, pages: vec![], absent: &self.absent };
            r.page(pc)?;
            let from = if user { pc & 4095 } else { pc };
            let m = make(&mut r, from, user, mode, self.code.used, self.exit, self.misses, &mut self.sites);
            let at = self.code.write(&m.code);
            self.blocks.insert(at, Block { key, again: m.again, marks: m.marks, pc: from });
            for (va, pa, _) in r.pages {
                self.pages.entry(pa).or_default().push(at);
                if !user { self.low |= va >> 55 & 1 == 0; self.kernel_pages.entry(va).or_insert((pa, vec![])).1.push(at) }
            }
            match key { Key::User(a) => self.user.insert(a, at), Key::Kernel(a) => self.kernel.insert(a, at) };
            at
        } };
        let host = self.code.addr(at);
        if user { self.ran.insert(pc >> 12); }
        self.table[(pc >> 2) as usize & ((1 << LUT_BITS) - 1)] = [if user { c.jit[SPACE] | pc } else { pc | 1 }, host];
        Some(host)
    }
    /// Jumps reach all of the memory for code. When it is full, begin again.
    fn room(&mut self) { if self.code.used + (64 << 10) > SIZE / 4 { self.empty() } }
    fn empty(&mut self) {
        self.emptied += 1;
        self.code.used = self.start;
        self.sites.clear();
        self.user.clear();
        self.kernel.clear();
        self.kernel_pages.clear();
        self.low = false;
        self.pages.clear();
        self.blocks.clear();
        self.ran.clear();
        self.table.fill([u64::MAX, 0])
    }

    fn drop_block(&mut self, at: usize) {
        let Some(b) = self.blocks.get(&at) else { return };
        let live = match b.key {
            Key::User(a) => self.user.get(&a) == Some(&at) && self.user.remove(&a).is_some(),
            Key::Kernel(a) => self.kernel.get(&a) == Some(&at) && self.kernel.remove(&a).is_some(),
        };
        if live { self.dropped += 1; self.code.patch(at, 0x1400_0000 | b.again as u32) }
    }
    fn drop_page(&mut self, page: u64) { for at in self.pages.remove(&page).unwrap_or_default() { self.drop_block(at) } }
    /// Is the kernel's code, or that on one of its pages, still where it was?
    fn check(&mut self, s: &Sys, which: impl Fn(u64) -> bool) {
        let moved: Vec<u64> = self.kernel_pages.iter().filter(|(v, (p, _))| which(**v) && page(s, **v, false).map(|x| x.0) != Some(*p)).map(|(v, _)| *v).collect();
        for v in moved { for at in self.kernel_pages.remove(&v).expect("a page").1 { self.drop_block(at) } }
    }
    /// The same for one virtual page.
    fn check_page(&mut self, s: &Sys, va: u64) {
        let gone = self.kernel_pages.get(&va).is_some_and(|p| page(s, va, false).map(|x| x.0) != Some(p.0));
        if gone { for at in self.kernel_pages.remove(&va).expect("a page").1 { self.drop_block(at) } }
        // The entries for a page are next to each other.
        if self.ran.remove(&(va >> 12)) {
            let from = (va >> 2) as usize & ((1 << LUT_BITS) - 1);
            for e in &mut self.table[from..from + 1024] { if e[0] & 1 == 0 && e[0] << 16 >> 28 == va << 16 >> 28 { *e = [u64::MAX, 0] } }
        }
    }
    /// There is no such instruction at a host address. Gives the place of the guest's, whose block is not to be used any more.
    fn illegal(&mut self, c: &Cpu, host: u64) -> u64 {
        let at = (host - self.code.rx) as usize / 4;
        let (start, b) = self.blocks.range(..=at).next_back().expect("a block");
        let n = b.marks.partition_point(|m| *m as usize <= at - start) as u64 - 1;
        let (start, pc) = (*start, b.pc.wrapping_add(4 * n));
        let va = if c.el == 0 { c.jit[PAGE] | pc } else { pc };
        // SAFETY: as in `Reader`.
        if let Some((_, p)) = page(&c.sys, va, c.el == 0) { self.absent.insert(unsafe { p.add((va & 4095) as usize / 4).read_volatile() }); }
        self.drop_block(start);
        pc
    }
}

/// The code around all blocks: a function to enter one, at the beginning. Gives the places of the way out, and of those for addresses
/// that are not in the table.
fn runtime(a: &mut Asm) -> (usize, [usize; 4]) {
    let state = |a: &mut Asm, load: bool| {
        // `T2` is the processor.
        for k in (0..14).step_by(2) { a.pair(load, 2, k, k + 1, T2, 8 * k as i32) }
        a.mem_i(load, 3, 14, T2, 8 * 14);
        for k in (19..31).step_by(2) { a.pair(load, 2, k, k + 1, T2, 8 * k as i32) }
        a.add_i(true, T1, T2, offset_of!(Cpu, v) as u64);
        for k in (0..32).step_by(2) { a.vpair(load, 2, k, k + 1, T1, 16 * k as i32) }
    };
    let at = |f: usize| f as i64;
    // enter(base, host)
    a.pair(false, 3, 29, 30, SP, -160);
    for k in 0..5 { a.pair(false, 2, 19 + 2 * k, 20 + 2 * k, SP, 16 + 16 * k as i32) }
    for k in 0..4 { a.dpair(false, 8 + 2 * k, 9 + 2 * k, SP, 96 + 16 * k as i32) }
    a.mov(true, BASE, 0);
    a.mov(true, T0, 1);
    a.mov_sp(T1, SP);
    a.mem_i(false, 3, T1, BASE, jit(STACK));
    a.add_i(true, T2, BASE, field(0) as u64);
    // FPCR is 0 here.
    a.mem_i(true, 2, T1, T2, at(offset_of!(Cpu, fpcr)));
    let plain = a.cbz(true, T1);
    a.w(0xd51b_4400 | T1 as u32);
    a.fix(plain);
    a.mem_i(true, 2, T1, T2, at(offset_of!(Cpu, fpsr)));
    a.w(0xd51b_4420 | T1 as u32);
    a.mem_i(true, 3, T1, BASE, jit(FLAGS));
    a.msr_nzcv(T1);
    a.mem_i(true, 3, T1, T2, 8 * 31);
    a.mov_sp(SP, T1);
    state(a, true);
    a.br(T0);

    let exit = a.here();
    a.mem_i(false, 3, T0, BASE, jit(ADDRESS));
    a.mem_i(false, 3, T1, BASE, jit(WHY));
    a.add_i(true, T2, BASE, field(0) as u64);
    state(a, false);
    a.mov_sp(T0, SP);
    a.mem_i(false, 3, T0, T2, 8 * 31);
    a.mrs_nzcv(T0);
    a.mem_i(false, 3, T0, BASE, jit(FLAGS));
    a.w(0xd53b_4420 | T0 as u32);
    a.mem_i(false, 2, T0, T2, at(offset_of!(Cpu, fpsr)));
    a.w(0xd53b_4400 | T0 as u32);
    a.mem_i(false, 2, T0, T2, at(offset_of!(Cpu, fpcr)));
    let plain = a.cbz(true, T0);
    a.w(0xd51b_4400 | ZR as u32);
    a.fix(plain);
    a.mem_i(true, 3, T0, BASE, jit(STACK));
    a.mov_sp(SP, T0);
    for k in 0..5 { a.pair(true, 2, 19 + 2 * k, 20 + 2 * k, SP, 16 + 16 * k as i32) }
    for k in 0..4 { a.dpair(true, 8 + 2 * k, 9 + 2 * k, SP, 96 + 16 * k as i32) }
    a.pair(true, 1, 29, 30, SP, 160);
    a.ret(30);
    (exit, [(false, false), (false, true), (true, false), (true, true)].map(|(user, write)| miss(a, user, write, exit)))
}

/// Takes an entry from the larger table. `T0` is the address, `T1` the site, `T2` where to try again. The flags stay.
fn miss(a: &mut Asm, user: bool, write: bool, exit: usize) -> usize {
    let begin = a.here();
    let tag = if write { 16 } else { 0 };
    let spill = |a: &mut Asm, load| for k in 0..5 { a.mem_i(load, 3, k, BASE, jit(SPILL + k as usize)); };
    spill(a, false);
    a.lsr_i(true, 0, T0, 12);
    if user { a.ubfx(true, 1, 0, 0, USER_BITS); a.add(true, 1, BASE, 1, Sh::Lsl, 5) }
    else { a.ubfx(true, 1, 0, 0, KERNEL_BITS); a.sub(true, 1, BASE, 1, Sh::Lsl, 5); a.sub_i(true, 1, 1, 32) }
    // If it is there, the access goes over the end of a page.
    a.mem_i(true, 3, 2, 1, tag);
    a.eor(true, 2, 2, 0, Sh::Lsl, 0);
    let there = a.cbz(true, 2);
    a.eor(true, 3, 0, 0, Sh::Lsr, LARGE_BITS);
    a.ubfx(true, 3, 3, 0, LARGE_BITS);
    a.mem_i(true, 3, 2, BASE, jit(LARGE + user as usize));
    a.add(true, 3, 2, 3, Sh::Lsl, 5);
    a.mem_i(true, 3, 2, 3, tag);
    a.eor(true, 2, 2, 0, Sh::Lsl, 0);
    a.mem_i(true, 3, 0, 3, 24);
    a.mem_i(true, 3, 4, BASE, jit(if user { SPACE } else { TIME }));
    a.eor(true, 4, 4, 0, Sh::Lsl, 0);
    a.orr(true, 2, 2, 4, Sh::Lsl, 0);
    let unknown = a.cbnz(true, 2);
    a.pair(true, 2, 2, 4, 3, 0);
    a.pair(false, 2, 2, 4, 1, 0);
    a.mem_i(true, 3, 2, 3, 16);
    a.mem_i(false, 3, 2, 1, 16);
    if user { a.mem_i(false, 3, BASE, BASE, jit(FILLED)); }
    spill(a, true);
    a.br(T2);
    a.fix(there);
    a.fix(unknown);
    spill(a, true);
    a.b_to(exit);
    begin
}

thread_local! {
    /// For the signal handler: where translated code of this thread is, and its way out.
    static RUNS: Cell<(u64, u64)> = const { Cell::new((u64::MAX, 0)) };
}

/// An instruction that this computer does not have is left to the interpreter.
extern "C" fn on_signal(sig: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    // SAFETY: the kernel's arguments.
    unsafe {
        let m = &mut (*(ctx as *mut libc::ucontext_t)).uc_mcontext;
        let (code, exit) = RUNS.get();
        if m.pc.wrapping_sub(code) < SIZE as u64 && sig == libc::SIGILL {
            m.regs[T0 as usize] = m.pc;
            m.regs[T1 as usize] = ILLEGAL;
            m.pc = exit;
            return
        }
        eprintln!("sphyrna: signal {sig} at address {:#x}, in this program itself (pc {:#x}, translated code from {:#x})", (*info).si_addr() as u64, m.pc, code);
        libc::_exit(128 + sig)
    }
}
/// The guest has the stack pointer, so signals need a stack of their own.
fn signals() {
    let stack = Box::leak(vec![0u8; 64 << 10].into_boxed_slice());
    // SAFETY: the stack stays, and the handler is a function for this.
    unsafe {
        let s = libc::stack_t { ss_sp: stack.as_mut_ptr() as _, ss_flags: 0, ss_size: stack.len() };
        libc::sigaltstack(&s, std::ptr::null_mut());
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_signal as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        for s in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL] { libc::sigaction(s, &sa, std::ptr::null_mut()); }
    }
}

/// A processor and what was translated for it.
pub struct Processor {
    hot: Box<Hot>,
    cache: Cache,
    spaces: Vec<Space>,
    last_space: u64,
    /// What the table for programs is for.
    now: (u64, u16),
    /// Larger tables for the kernel and for programs, where entries of other address spaces may stay.
    more: [Box<[Entry; 1 << LARGE_BITS]>; 2],
    /// The table of the kernel has pages below, or pages that PAN keeps it from.
    low: bool,
    unguarded: bool,
    /// Entries of the page tables for more than 4 KiB that are in our tables: address divided by size, and size.
    large: HashSet<(u64, u32)>,
    /// Where the kernel's page tables are.
    top: u64,
    /// What all translations depend on.
    how: (u64, u64, [bool; 3]),
    counts: [u64; 6],
}

impl Processor {
    pub fn new(cpu: Cpu) -> Processor {
        let mut hot = Box::new(Hot { kernel: [NO_PAGE; 1 << KERNEL_BITS], user: [NO_PAGE; 1 << USER_BITS], cpu });
        let cache = Cache::new();
        let more = [(); 2].map(|_| vec![NO_PAGE; 1 << LARGE_BITS].try_into().expect("the size of the table"));
        hot.cpu.jit[TABLE] = cache.table.as_ptr() as u64;
        for (k, m) in more.iter().enumerate() { let m: &Box<[Entry; 1 << LARGE_BITS]> = m; hot.cpu.jit[LARGE + k] = m.as_ptr() as u64 }
        Processor { hot, cache, spaces: vec![], last_space: 0, now: (u64::MAX, 0), more, low: false, unguarded: false, large: HashSet::new(), top: u64::MAX,
            how: Default::default(), counts: [0; 6] }
    }
    /// What other threads set to get the processor's attention. It is to be used for as long as the processor runs only.
    pub fn pending(&mut self) -> &'static AtomicU64 {
        // SAFETY: used as an atomic number only. `hot` does not move, and the process ends with the machine.
        unsafe { AtomicU64::from_ptr(&raw mut self.hot.cpu.pending) }
    }
    pub fn cpu(&mut self) -> &mut Cpu { &mut self.hot.cpu }

    fn clear_user(&mut self) { if std::mem::take(&mut self.hot.cpu.jit[FILLED]) != 0 { self.hot.user.fill(NO_PAGE) } }
    fn clear_kernel(&mut self) { self.hot.kernel.fill(NO_PAGE); self.low = false; self.unguarded = false }
    /// Nothing that is known of the kernel's pages is valid any more.
    fn new_kernel(&mut self) { self.clear_kernel(); self.hot.cpu.jit[TIME] += 1 }
    /// The same for all pages.
    fn clear_all(&mut self) { self.clear_user(); self.new_kernel(); self.large.clear(); self.spaces.clear(); self.number() }

    /// Make the address space that the guest has now the one that our tables are for.
    fn switch(&mut self) {
        let s = &self.hot.cpu.sys;
        let now = (s.ttbr[0] & 0xffff_ffff_fffe, s.asid());
        if now == self.now { return }
        self.now = now;
        self.clear_user();
        if self.low { self.clear_kernel() }
        self.number()
    }
    fn number(&mut self) {
        let (table, asid) = self.now;
        let n = match self.spaces.iter().find(|s| (s.table, s.asid) == (table, asid)) { Some(s) => s.number, None => {
            if self.spaces.len() == 256 { self.spaces.remove(0); }
            if self.last_space == 0xfff0 { self.spaces.clear(); self.cache.table.fill([u64::MAX, 0]); self.more[1].fill(NO_PAGE); self.last_space = 0 }
            self.last_space += 1;
            self.spaces.push(Space { table, asid, number: self.last_space });
            self.last_space
        } };
        self.hot.cpu.jit[SPACE] = n << 48
    }

    /// Do what the guest's instructions for page tables and code ask for.
    fn notes(&mut self) {
        for n in std::mem::take(&mut self.hot.cpu.sys.notes) {
            let s = &self.hot.cpu.sys;
            match n {
                Note::All => {
                    self.cache.check(s, |_| true);
                    self.clear_all()
                }
                // Linux may have two numbers for an address space, and the pages of programs are known by either.
                Note::Space(asid) => {
                    self.spaces.retain(|s| s.asid ^ asid > 1);
                    self.clear_user();
                    if self.low { self.clear_kernel() }
                    self.number()
                }
                Note::Page(va, _) => {
                    let va = va & !4095;
                    let wide = [16, 21, 30].iter().any(|n| self.large.contains(&(va << 8 >> 8 >> n, *n)));
                    self.cache.check_page(s, va);
                    if wide { self.cache.check(s, |_| true); self.clear_all(); continue }
                    let k = (va >> 12) as usize;
                    self.hot.user[k & ((1 << USER_BITS) - 1)] = NO_PAGE;
                    self.hot.kernel[!k & ((1 << KERNEL_BITS) - 1)] = NO_PAGE;
                    for m in &mut self.more { m[large(va)] = NO_PAGE }
                }
                Note::Code(pa) => self.cache.drop_page(pa & !4095),
                Note::AllCode => self.cache.empty(),
                Note::Switch => {
                    let top = s.ttbr[1] & 0xffff_ffff_fffe;
                    if top != self.top { self.top = top; self.cache.check(s, |_| true); self.new_kernel() } else if self.cache.low { self.cache.check(s, |v| v >> 55 & 1 == 0) }
                }
            }
        }
    }

    /// The table does not have an address. Put it there. False: that is not possible, or not allowed.
    fn fill(&mut self, va: u64, size: u8, write: bool, user: bool, aligned: bool) -> bool {
        let c = &self.hot.cpu;
        if (va & 4095) + size as u64 > 4096 || aligned && va & (size as u64 - 1) != 0 { return false }
        let Ok(l) = c.sys.walk(va) else { return false };
        let may = l.may >> if user { EL0 } else { 0 };
        // PAN: EL1 keeps its hands off pages of EL0.
        let theirs = !user && l.may & READ << EL0 != 0 && c.sys.paging();
        if may & if write { WRITE } else { READ } == 0 || theirs && c.pan != 0 { return false }
        let Some(host) = c.sys.ram.host(l.page, 4096) else { return false };
        let tag = |w| if may & w != 0 { va >> 12 } else { u64::MAX };
        let jit = &self.hot.cpu.jit;
        let e = [tag(READ), (host as u64).wrapping_sub(va & !4095), tag(WRITE), if user { jit[SPACE] } else { jit[TIME] }];
        let k = (va >> 12) as usize;
        // Entries of the kernel that hold for some time only are not for the larger table.
        if user || !theirs && va >> 55 & 1 != 0 { self.more[user as usize][large(va)] = e }
        if user { self.hot.cpu.jit[FILLED] = 1; self.hot.user[k & ((1 << USER_BITS) - 1)] = e } else {
            self.unguarded |= theirs;
            self.low |= va >> 55 & 1 == 0;
            self.hot.kernel[!k & ((1 << KERNEL_BITS) - 1)] = e
        }
        if l.size > 12 { self.large.insert((va << 8 >> 8 >> l.size, l.size)); }
        true
    }

    fn mode(&self) -> Mode {
        let (s, el) = (&self.hot.cpu.sys, self.hot.cpu.el);
        let on = |b: u32| el == 1 || s.sctlr >> b & 1 != 0;
        Mode { fp: s.fp_allowed(el), counter: el == 1 || s.counter_allowed(), zero: on(14), caches: on(26), cache_type: on(15), many: s.many() }
    }

    /// Until the guest switches off.
    pub fn run(&mut self) -> End {
        signals();
        RUNS.set((self.cache.code.rx, self.cache.code.addr(self.cache.exit)));
        let trace = std::env::var_os("SPHYRNA_TRACE").is_some();
        // SAFETY: `runtime` has put a function with these arguments there.
        let enter: extern "C" fn(*mut u8, u64) = unsafe { std::mem::transmute(self.cache.code.rx) };
        let pending = self.pending();
        // A jump that can go to the place where the guest is from now on: where that is, and when the code was emptied.
        let mut link: Option<(u64, u32, u32, usize)> = None;
        loop {
            let c = &mut self.hot.cpu;
            if c.sys.asked || pending.load(Relaxed) != 0 {
                if let Some(e) = attend(c, pending) { if trace { eprintln!("sphyrna: {}", self.stats()) } return e }
            }
            c.interrupt();
            let s = &c.sys;
            let how = (s.sctlr, s.tcr, [s.fp_allowed(0), s.fp_allowed(1), s.counter_allowed()]);
            if how != self.how {
                self.how = how;
                self.cache.empty();
                self.clear_all()
            }
            if !self.hot.cpu.sys.notes.is_empty() { self.notes() }
            self.switch();
            if self.unguarded && self.hot.cpu.pan != 0 { self.clear_kernel() }

            let mode = self.mode();
            let c = &mut self.hot.cpu;
            // Code of the kernel is made for the stack pointer of its own.
            let host = if c.el & !c.own_sp != 0 { None } else { self.cache.find(c, mode) };
            let Some(mut host) = host else { self.interpret(); link = None; continue };
            if let Some((to, jump, cond, emptied)) = link.take() { if to == c.pc && emptied == self.cache.emptied { self.link(jump, cond, host) } }
            let c = &mut self.hot.cpu;
            c.jit[FLAGS] = (c.nzcv() as u64) << 28;
            c.jit[PAGE] = c.pc & !4095;
            loop {
                self.counts[0] += 1;
                // SAFETY: the base is inside of `hot`, and translated code uses only that and the guest's memory.
                let base = unsafe { (&raw mut *self.hot as *mut u8).add(offset_of!(Hot, user)) };
                enter(base, host);
                let c = &mut self.hot.cpu;
                let why = c.jit[WHY];
                let (site, address) = if why == ILLEGAL { (Site::Interpret { pc: self.cache.illegal(c, c.jit[ADDRESS]) }, 0) }
                    else { (self.cache.sites[why as usize], c.jit[ADDRESS]) };
                let here = if c.el == 0 { c.jit[PAGE] } else { 0 };
                c.set_nzcv((c.jit[FLAGS] >> 28) as u32);
                match site {
                    Site::Go => c.pc = address,
                    Site::Again { pc } => c.pc = here | pc,
                    Site::Link { to, jump, cond } => { c.pc = here | to; link = Some((c.pc, jump, cond, self.cache.emptied)) }
                    Site::Call { pc, n } => { c.pc = here | pc; c.raise(Trap::Svc(n)) }
                    Site::Return => c.exception_return(),
                    Site::Interpret { pc } => { c.pc = here | pc; self.interpret() }
                    Site::Memory { pc, at, size, write, user, aligned } => {
                        c.pc = here | pc;
                        self.counts[1] += 1;
                        if self.fill(address, size, write, user, aligned) { host = self.cache.code.addr(at as usize); continue }
                        self.counts[2] += 1;
                        self.interpret()
                    }
                }
                break
            }
        }
    }
    fn interpret(&mut self) {
        self.counts[3] += 1;
        let c = &mut self.hot.cpu;
        if let Err(t) = step(c) { finish(c, t) }
    }
    fn link(&mut self, jump: u32, cond: u32, host: u64) {
        self.counts[4] += 1;
        let m = &self.cache.code;
        let to = (host - m.rx) as i64 / 4;
        let by = to - jump as i64;
        m.patch(jump as usize, 0x1400_0000 | by as u32 & 0x3ff_ffff);
        if cond == 0 { return }
        let (i, by) = (m.read(cond as usize), to - cond as i64);
        // `tbz` and `tbnz` reach less far.
        let bits = if i >> 25 & 0x3f == 0x1b { 14 } else { 19 };
        if by.abs() < 1 << (bits - 1) { let mask = (1u32 << bits) - 1; m.patch(cond as usize, i & !(mask << 5) | (by as u32 & mask) << 5) }
    }
    fn stats(&self) -> String {
        let c = &self.cache;
        format!("{} blocks ({} of the kernel, {} dropped, emptied {} times), {} KiB, entered {} times, {} addresses not in the tables ({} of them interpreted), {} instructions interpreted, {} links",
            c.blocks.len(), c.kernel.len(), c.dropped, c.emptied, c.code.used / 256, self.counts[0], self.counts[1], self.counts[2], self.counts[3], self.counts[4])
    }
}
