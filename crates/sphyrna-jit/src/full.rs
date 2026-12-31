//! Runs the processor of a whole machine: interrupts, exceptions, and the code in between.
use crate::block::{self, gpr, lookup_in, Block, Flags, Source, AF, CPU, HERE, LUT, NZCV, N_GPR, PF, RETURNS};
use crate::cache::{Memory, Stubs, SIZE};
use crate::{COND, LOOKUP, RETURN, SHADOW, SHADOW_TOP, STEP, WHY};
use sphyrna_a64::{Asm, SP};
use sphyrna_mem::End;
use std::collections::{BTreeMap, HashMap};
use std::mem::offset_of;
use sphyrna_x86::iced_x86::{Decoder, DecoderOptions, Instruction};
use sphyrna_x86::sys::{self, Fault};
use sphyrna_x86::Cpu;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// Decoded instructions by physical address, and the page that code comes from at present.
pub struct Decoded {
    all: Vec<(u64, Instruction)>,
    /// Virtual page with its address space, and where it is.
    here: (u64, u64),
}
const KEPT: usize = 1 << 16;
impl Default for Decoded { fn default() -> Self { Decoded { all: vec![(0, Instruction::default()); KEPT], here: (0, 0) } } }

impl Decoded {
    /// The physical address of `rip`.
    pub fn place(&mut self, c: &mut Cpu) -> Result<u64, Fault> {
        let rip = c.rip;
        let s = c.machine();
        let tag = rip & !4095 | s.space();
        if tag != self.here.0 { self.here = (tag, s.fetch(rip)? & !4095) }
        Ok(self.here.1 | rip & 4095)
    }
    pub fn moved(&mut self) { self.here = (0, 0) }
    pub fn drop_page(&mut self, page: u64) { for a in page << 12..(page + 1) << 12 { self.all[a as usize % KEPT].0 = 0 } }

    pub fn at(&mut self, c: &mut Cpu, place: u64) -> Result<Instruction, Fault> {
        let (at, i) = &self.all[place as usize % KEPT];
        if *at == place && i.ip() == c.rip { return Ok(*i) }
        let i = decode(c, place)?;
        // One that goes on in the next page depends on what is mapped there.
        if place >> 12 == (place + i.len() as u64 - 1) >> 12 {
            c.machine().protect(place >> 12);
            self.all[place as usize % KEPT] = (place, i);
        }
        Ok(i)
    }
}

/// The instruction at `c.rip`, which is at `place` in physical memory.
pub fn decode(c: &mut Cpu, place: u64) -> Result<Instruction, Fault> {
    let rip = c.rip;
    let s = c.machine();
    let mut b = [0u8; 15];
    let here = (4096 - (place & 4095) as usize).min(15);
    for (k, b) in b[..here].iter_mut().enumerate() { *b = s.ram.read(place + k as u64) }
    let one = |b: &[u8]| { let mut d = Decoder::with_ip(64, b, rip, DecoderOptions::NONE); let i = d.decode(); (i, d.last_error()) };
    let (i, e) = one(&b[..here]);
    if here == 15 || e != sphyrna_x86::iced_x86::DecoderError::NoMoreBytes { return Ok(i) }
    let next = s.fetch(rip + here as u64)?;
    for (k, b) in b[here..].iter_mut().enumerate() { *b = s.ram.read(next + k as u64) }
    Ok(one(&b).0)
}

/// What the kick of other threads sets.
pub fn flag(c: &'static mut Cpu) -> (&'static mut Cpu, &'static AtomicU64) {
    // SAFETY: the processor lives as long as the program, and this field is only used as a flag.
    let f = unsafe { AtomicU64::from_ptr(&raw mut c.pending) };
    (c, f)
}

// More values of `WHY`, besides 0 (find `rip`), 1 (interpret) and the address of a jump.
/// The TLB could not be filled; `spill` says where.
const ABSENT: u64 = 2;
/// An interpreted instruction caused `fault`.
const FAULT: u64 = 3;
/// `Cpu::jit`: what `HERE` was.
const PLACE: usize = 7;

/// Translated code of a machine.
///
/// Code of programs is found by its place in physical memory and works at any virtual address, so that
/// processes share the translations of a library. Code of the kernel is found by virtual address and
/// contains it. That holds as long as the kernel's pages stay where they are, which `check_kernel` finds out.
struct Cache {
    code: Memory,
    /// By physical address, and the page after it if the first instruction goes on there.
    shared: HashMap<(u64, u64), usize>,
    kernel: HashMap<u64, usize>,
    /// Where pages of kernel code are in physical memory.
    kernel_pages: HashMap<u64, (u64, Vec<usize>)>,
    pages: HashMap<u64, Vec<usize>>,
    by_place: BTreeMap<usize, (Block, Key)>,
    start: usize,
    dropped: u64,
    emptied: u64,
}
#[derive(Clone, Copy)]
enum Key { Shared(u64, u64), Kernel(u64) }

/// Reads code for one block through the guest's page tables.
struct Reader<'a> { c: &'a mut Cpu, relative: bool, start: u64, first: Option<Instruction>, pages: Vec<(u64, u64)>, stubs: Stubs }

impl Reader<'_> {
    fn place(&mut self, a: u64) -> Option<u64> {
        if let Some(p) = self.pages.iter().find(|p| p.0 == a >> 12) { return Some(p.1 << 12 | a & 4095) }
        let p = self.c.machine().fetch(a).ok()?;
        self.c.machine().protect(p >> 12);
        self.pages.push((a >> 12, p >> 12));
        Some(p)
    }
    fn read(&mut self, pc: u64) -> Option<Instruction> {
        if self.relative && pc >> 12 != self.start >> 12 { return None }
        let place = self.place(pc)?;
        let rip = std::mem::replace(&mut self.c.rip, pc);
        let i = decode(self.c, place).ok();
        self.c.rip = rip;
        let i = i.filter(|i| !i.is_invalid())?;
        let last = pc + i.len() as u64 - 1;
        if last >> 12 != pc >> 12 { if self.relative { return None } self.place(last)?; }
        Some(i)
    }
}
impl Source for Reader<'_> {
    fn take(&mut self, pc: u64, first: bool) -> Option<Instruction> {
        if first { return self.first }
        // The one that goes on in the next page is alone in its block.
        if self.relative && self.first.is_some_and(|i| (i.next_ip() - 1) >> 12 != self.start >> 12) { return None }
        self.read(pc)
    }
    fn peek(&mut self, pc: u64) -> Option<Instruction> { self.read(pc) }
    fn stubs(&self) -> Stubs { self.stubs }
    fn machine(&self) -> Option<bool> { Some(self.relative) }
}

impl Cache {
    fn new() -> Cache {
        let mut code = Memory::new();
        let mut a = Asm::default();
        runtime(&mut a, &mut code.stubs);
        code.write(&a.code);
        Cache { start: code.used, code, shared: HashMap::new(), kernel: HashMap::new(), kernel_pages: HashMap::new(), pages: HashMap::new(),
            by_place: BTreeMap::new(), dropped: 0, emptied: 0 }
    }

    /// The translation for `rip`, and whether jumps to that address can go there directly from now on.
    fn find(&mut self, c: &mut Cpu, d: &mut Decoded) -> Result<(u64, bool), Fault> {
        let rip = c.rip;
        let user = c.machine().cpl == 3;
        if !user { if let Some(at) = self.kernel.get(&rip) { return Ok((self.code.addr(*at), true)) } }
        let place = d.place(c)?;
        if user { if let Some(at) = self.shared.get(&(place, 0)) { return Ok((self.code.addr(*at), true)) } }
        let i = decode(c, place)?;
        let last = rip + i.len() as u64 - 1;
        let key = if !user { Key::Kernel(rip) } else if last >> 12 == rip >> 12 { Key::Shared(place, 0) } else {
            let next = c.machine().fetch(last)? & !4095;
            if let Some(at) = self.shared.get(&(place, next)) { return Ok((self.code.addr(*at), false)) }
            Key::Shared(place, next)
        };
        // Room for the longest block there can be.
        if self.code.used + (256 << 10) > SIZE / 4 { self.empty(c) }

        let mut r = Reader { c, relative: user, start: rip, first: Some(i), pages: vec![], stubs: self.code.stubs };
        r.place(rip);
        r.place(last);
        let (code, mut b) = block::translate(&mut r, self.code.used, rip, false);
        let pages = r.pages;
        let at = self.code.write(&code);
        b.len = code.len();
        for (v, p) in pages {
            self.pages.entry(p).or_default().push(at);
            if !user { self.kernel_pages.entry(v).or_insert((p, vec![])).1.push(at) }
        }
        match key { Key::Shared(p, n) => self.shared.insert((p, n), at), Key::Kernel(a) => self.kernel.insert(a, at) };
        for (site, cond, to) in std::mem::take(&mut b.exits) {
            let known = if user { self.shared.get(&(place & !4095 | to & 4095, 0)) } else { self.kernel.get(&to) };
            if let Some(t) = known { let t = self.code.addr(*t); self.code.link(self.code.addr(at + site), cond.map_or(0, |c| self.code.addr(at + c)), t) }
        }
        self.by_place.insert(at, (b, key));
        Ok((self.code.addr(at), !matches!(key, Key::Shared(_, 1..))))
    }

    fn drop_block(&mut self, at: usize) {
        let Some((b, key)) = self.by_place.get(&at) else { return };
        let live = match key {
            Key::Shared(p, n) => self.shared.get(&(*p, *n)) == Some(&at) && self.shared.remove(&(*p, *n)).is_some(),
            Key::Kernel(a) => self.kernel.get(a) == Some(&at) && self.kernel.remove(a).is_some(),
        };
        if live { self.dropped += 1; self.code.patch(at, 0x1400_0000 | b.again as u32 & 0x03ff_ffff) }
    }
    /// The contents of a physical page have changed.
    fn drop_page(&mut self, page: u64) { for at in self.pages.remove(&page).unwrap_or_default() { self.drop_block(at) } }

    /// After a change of the kernel's address space: is its code still where it was?
    fn check_kernel(&mut self, c: &mut Cpu) {
        let s = c.machine();
        let moved: Vec<u64> = self.kernel_pages.iter().filter(|(v, (p, _))| s.fetch(*v << 12) != Ok(*p << 12)).map(|(v, _)| *v).collect();
        for v in moved { for at in self.kernel_pages.remove(&v).unwrap().1 { self.drop_block(at) } }
    }

    /// Start again with nothing.
    fn empty(&mut self, c: &mut Cpu) {
        self.emptied += 1;
        self.code.used = self.start;
        for p in self.pages.keys() { c.machine().ram.watch(*p, false) }
        self.shared.clear();
        self.kernel.clear();
        self.kernel_pages.clear();
        self.pages.clear();
        self.by_place.clear();
        c.machine().forget_code();
        c.jit[WHY] = 0;
    }

    /// Translated code left at an address that the TLB does not have. Put the guest's state together.
    fn recover(&self, c: &mut Cpu) {
        let at = (c.spill.x[5] - self.code.rx) as usize / 4;
        let (start, (b, _)) = self.by_place.range(..=at).next_back().expect("a place in a block");
        let k = b.sites.binary_search_by_key(&(at - start), |s| s.at as usize).expect("a known place");
        let s = &b.sites[k];
        c.rip = if c.machine().cpl == 3 { c.jit[PLACE] & !4095 | s.pc & 4095 } else { s.pc };
        let host = c.spill.x[7];
        match s.flags {
            None | Some(Flags::Saved) => {}
            Some(Flags::Add) => c.nzcv = host,
            Some(Flags::Sub) => c.nzcv = host ^ sphyrna_x86::C,
            Some(Flags::Float) => {
                // After a comparison N: less, Z: equal, C: greater or equal or unordered, V: unordered.
                let (n, z, v) = (host & sphyrna_x86::N != 0, host & sphyrna_x86::Z != 0, host & sphyrna_x86::V != 0);
                c.nzcv = if n != v { sphyrna_x86::C } else { 0 } | if z || v { sphyrna_x86::Z } else { 0 };
            }
        }
        for (k, r) in &s.dirt { c.high[*k as usize] = if *r == 0 { 0 } else { c.spill.v[*r as usize] } }
    }
}

/// Fill the TLB for translated code. Gives the distance to host memory, or sets `WHY`.
extern "C" fn miss(c: &mut Cpu, a: u64, what: u64) -> u64 {
    match c.machine().miss(a, what as usize & 0xff, what >> 8 != 0) { Some(d) => d, None => { c.jit[WHY] = ABSENT; 0 } }
}

/// Interpret one instruction for translated code. Not 0: leave it.
extern "C" fn step(c: &mut Cpu, i: &Instruction) -> u64 {
    let mut i = *i;
    if c.machine().cpl == 3 {
        // It was decoded for the process that ran it first.
        let far = (c.jit[PLACE] & !4095).wrapping_sub(i.ip() & !4095);
        if far != 0 {
            i.set_ip(i.ip().wrapping_add(far));
            if i.is_ip_rel_memory_operand() { i.set_memory_displacement64(i.memory_displacement64().wrapping_add(far)) }
        }
    }
    c.rip = i.ip();
    let r = sys::step(c, &i);
    if c.machine().touched.get() || c.waiting != 0 && c.iflag != 0 { c.pending = 1 }
    match r {
        Ok(()) if c.rip == i.next_ip() => 0,
        Ok(()) => { c.jit[WHY] = 0; 1 }
        Err(f) => { c.machine().fault = Some(f); c.jit[WHY] = FAULT; 1 }
    }
}

/// The code around all blocks.
fn runtime(a: &mut Asm, s: &mut Stubs) {
    let jit = |k: usize| 192 + 8 * k as i32;
    let spill = offset_of!(Cpu, spill) as u64;
    let state = |a: &mut Asm, load: bool| {
        for k in (0..N_GPR).step_by(2) { a.pair(load, 2, gpr(k), gpr(k + 1), CPU, 8 * k as i32) }
        a.pair(load, 2, NZCV, PF, CPU, 136);
        a.mem_i(load, 3, AF, CPU, 152);
        a.add_i(true, 4, CPU, 256);
        for k in (0..16).step_by(2) { a.vpair(load, 2, 16 + k, 17 + k, 4, 16 * k as i32) }
        a.mem_i(load, 3, RETURNS, CPU, jit(SHADOW) as i64);
        a.mem_i(load, 3, HERE, CPU, jit(PLACE) as i64);
    };
    // enter(cpu, host)
    a.pair(false, 3, 29, 30, SP, -160);
    for k in 0..5 { a.pair(false, 2, 19 + 2 * k, 20 + 2 * k, SP, 16 + 16 * k as i32) }
    for k in 0..4 { a.dpair(false, 8 + 2 * k, 9 + 2 * k, SP, 96 + 16 * k as i32) }
    a.mov(true, CPU, 0);
    a.mov(true, 30, 1);
    state(a, true);
    a.mem_i(true, 3, LUT, CPU, jit(LOOKUP) as i64);
    a.br(30);

    // x0: guest address to go on at, x1: why, x2: the conditional jump.
    s.exit = a.here();
    a.mem_i(false, 3, 0, CPU, 128);
    a.mem_i(false, 3, 1, CPU, jit(WHY) as i64);
    a.mem_i(false, 3, 2, CPU, jit(COND) as i64);
    state(a, false);
    s.leave = a.here();
    for k in 0..5 { a.pair(true, 2, 19 + 2 * k, 20 + 2 * k, SP, 16 + 16 * k as i32) }
    for k in 0..4 { a.dpair(true, 8 + 2 * k, 9 + 2 * k, SP, 96 + 16 * k as i32) }
    a.pair(true, 1, 29, 30, SP, 160);
    a.ret(30);

    // Interpret the instruction at x0 (a pointer to it decoded), then return to x30.
    s.step = a.here();
    a.mem_i(false, 3, 30, CPU, jit(RETURN) as i64);
    a.mov(true, 1, 0);
    state(a, false);
    a.mov(true, 0, CPU);
    a.mem_i(true, 3, 2, CPU, jit(STEP) as i64);
    a.blr(2);
    let bad = a.cbnz(true, 0);
    state(a, true);
    a.mem_i(true, 3, 30, CPU, jit(RETURN) as i64);
    a.ret(30);
    a.fix(bad);
    a.b_to(s.leave);

    // The TLB does not have guest address x5; x18 says how much, and if it is a write. Gives the distance
    // to host memory in x30, and goes on where x30 pointed. All else stays, even the host's flags.
    s.miss = a.here();
    let x = |k: i64| spill as i64 + 256 + 8 * k;
    for k in 0..5 { a.mem_i(false, 3, k, CPU, x(k as i64)); }
    a.mem_i(false, 3, 30, CPU, x(5));
    a.mrs_nzcv(0);
    a.mem_i(false, 3, 0, CPU, x(7));
    state(a, false);
    a.add_i(true, 4, CPU, spill);
    for k in (0..16).step_by(2) { a.vpair(false, 2, k, 1 + k, 4, 16 * k as i32) }
    a.mov(true, 0, CPU);
    a.mov(true, 1, 5);
    a.mov(true, 2, 18);
    a.imm(3, miss as *const () as u64);
    a.blr(3);
    a.mem_i(true, 3, 1, CPU, jit(WHY) as i64);
    let bad = a.cbnz(true, 1);
    a.mem_i(false, 3, 0, CPU, x(6));
    state(a, true);
    a.add_i(true, 4, CPU, spill);
    for k in (0..16).step_by(2) { a.vpair(true, 2, k, 1 + k, 4, 16 * k as i32) }
    a.mem_i(true, 3, 0, CPU, x(7));
    a.msr_nzcv(0);
    for k in 0..5 { a.mem_i(true, 3, k, CPU, x(k as i64)); }
    a.mem_i(true, 3, 18, CPU, x(5));
    a.mem_i(true, 3, 30, CPU, x(6));
    a.br(18);
    a.fix(bad);
    a.b_to(s.leave);

    // To x0 in a program, by the table.
    s.look = a.here();
    lookup_in(a, false, s.exit, 0, true);

    // A return to an address (x0) that no call expected. x3: whether the code is that of a program.
    s.ret_miss = a.here();
    a.mem_i(true, 3, RETURNS, CPU, jit(SHADOW_TOP) as i64);
    let kernel = a.cbz(true, 3);
    lookup_in(a, false, s.exit, 0, true);
    a.fix(kernel);
    lookup_in(a, false, s.exit, 0, false);
}

/// Expected returns, 16 bytes each. Below it is a page that cannot be written, above it one of zeros.
const RETURNS_SIZE: usize = 1 << 16;
struct Returns(*mut u8);
impl Returns {
    fn new() -> Returns {
        // SAFETY: a new mapping, kept as long as the program runs.
        unsafe {
            let p = libc::mmap(std::ptr::null_mut(), RETURNS_SIZE + 8192, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
            assert_ne!(p, libc::MAP_FAILED, "no memory");
            libc::mprotect(p, 4096, libc::PROT_NONE);
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_fault as *const () as usize;
            sa.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
            for s in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL] { libc::sigaction(s, &sa, std::ptr::null_mut()); }
            Returns(p as _)
        }
    }
    fn top(&self) -> u64 { self.0 as u64 + 4096 + RETURNS_SIZE as u64 }
    fn clear(&self) { unsafe { self.0.add(4096).write_bytes(0, RETURNS_SIZE) } }
}

/// The only fault that is no mistake of this program: too many calls without a return.
extern "C" fn on_fault(sig: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    // SAFETY: the kernel's arguments; in translated code x28 is the processor.
    unsafe {
        let m = &mut (*(ctx as *mut libc::ucontext_t)).uc_mcontext;
        let addr = (*info).si_addr() as u64;
        if m.pc.wrapping_sub(crate::RX.load(Relaxed)) < SIZE as u64 {
            let c = &*(m.regs[CPU as usize] as *const Cpu);
            if addr.wrapping_sub(c.jit[SHADOW_TOP] - RETURNS_SIZE as u64 - 4096) < 4096 { m.regs[RETURNS as usize] = c.jit[SHADOW_TOP]; return }
            eprintln!("sphyrna: in translated code, rip near {:#x}, x27 {:#x}", c.rip, m.regs[27]);
        }
        eprintln!("sphyrna: signal {sig} at address {addr:#x}, in this program itself (pc {:#x}, translated code from {:#x})", m.pc, crate::RX.load(Relaxed));
        libc::_exit(128 + sig)
    }
}

/// Run until the guest asks for power off or a reset.
pub fn run(c: &mut Cpu, pending: &AtomicU64, interpret: bool) -> End {
    let trace = std::env::var_os("SPHYRNA_TRACE").is_some();
    let (mut d, mut k, returns) = (Decoded::default(), Cache::new(), Returns::new());
    c.jit = [0; 8];
    c.jit[LOOKUP] = &raw mut *c.machine().tables as u64;
    c.jit[SHADOW_TOP] = returns.top();
    c.jit[SHADOW] = returns.top();
    c.jit[STEP] = step as *const () as u64;
    let enter = k.code.enter();
    let (mut n, start) = (0u64, std::time::Instant::now());
    loop {
        if (pending.swap(0, Acquire) != 0) | c.machine().touched.take() {
            let b = c.machine().bus.get_mut();
            if let Some(e) = b.over() { b.poll(); if trace { eprintln!("sphyrna: {}", k.stats()) } return e }
            c.waiting = b.poll() as u64;
        }
        let shadow = std::mem::take(&mut c.machine().shadow);
        if c.waiting != 0 && c.iflag != 0 {
            c.machine().touched.set(true);
            pending.store(1, Relaxed);
            if !shadow {
                if let Some(vector) = c.machine().bus.get_mut().interrupt() {
                    if !c.raise(Fault { vector, error: None, address: 0 }) { return shut_down(c) }
                    c.jit[WHY] = 0;
                }
                continue;
            }
        }
        if c.machine().halted { c.machine().bus.get_mut().sleep(); c.machine().touched.set(true); continue }
        for p in c.machine().ram.take_changed() { d.drop_page(p); k.drop_page(p); c.machine().ram.watch(p, false) }
        if std::mem::take(&mut c.machine().forget) { d.moved(); returns.clear(); k.check_kernel(c) }

        n += 1;
        if trace && n & if interpret { 0xff_ffff } else { 0xf_ffff } == 0 { eprintln!("sphyrna: {n} rounds in {:?}, at {:#x}, {}", start.elapsed(), c.rip, k.stats()) }
        let mut r = Ok(());
        if interpret || c.jit[WHY] == 1 {
            c.jit[WHY] = 0;
            r = d.place(c).and_then(|p| d.at(c, p)).and_then(|i| sys::step(c, &i));
        } else {
            match k.find(c, &mut d) {
                Ok((host, fixed)) => {
                    let space = c.machine().space();
                    let rip = c.rip;
                    c.machine().tables.lut[sphyrna_x86::sys::lut_slot(rip)] = [rip ^ space << 52, host];
                    if c.jit[WHY] > 4096 { if fixed { k.code.link(c.jit[WHY], c.jit[COND], host) } else { k.code.look(c.jit[WHY]) } }
                    c.jit[PLACE] = c.rip & !4095 | space;
                    c.jit[WHY] = 0;
                    enter(c, host);
                    match c.jit[WHY] {
                        ABSENT => { k.recover(c); c.jit[WHY] = 1 }
                        FAULT => { c.jit[WHY] = 0; r = Err(c.machine().fault.take().expect("a fault")) }
                        _ => {}
                    }
                }
                Err(f) => r = Err(f),
            }
        }
        if let Err(f) = r {
            c.jit[WHY] = 0;
            if trace && f.vector != 14 { let level = c.machine().cpl; eprintln!("sphyrna: {f:x?} at {:#x}, level {level}", c.rip) }
            if !c.raise(f) { return shut_down(c) }
        }
    }
}

impl Cache {
    fn stats(&self) -> String {
        let mut left: HashMap<&str, usize> = HashMap::new();
        for (b, _) in self.by_place.values() { for n in &b.interpreted { *left.entry(n).or_default() += 1 } }
        let mut left: Vec<_> = left.into_iter().collect();
        left.sort_by_key(|x| std::cmp::Reverse(x.1));
        left.truncate(20);
        format!("{} blocks ({} of the kernel, {} dropped, emptied {} times), {} KiB, {} links, interpreted: {left:?}",
            self.by_place.len(), self.kernel.len(), self.dropped, self.emptied, self.code.used / 256, self.code.links)
    }
}

fn shut_down(c: &mut Cpu) -> End {
    let s = c.machine();
    eprintln!("sphyrna: the guest's processor has shut down after a fault that it could not handle");
    eprintln!("sphyrna: cr2 {:#x} cr3 {:#x} level {}", s.cr2, s.cr3, s.cpl);
    eprintln!("sphyrna: rip {:#x}, registers {:x?}", c.rip, c.gpr);
    End::Reset
}
