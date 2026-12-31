//! Tier 0: translates x86-64 blocks to arm64 and runs them.
//!
//! Guest registers stay in fixed host registers for as long as translated code
//! runs. Blocks jump to each other directly. Nothing in the code cache is ever
//! moved or freed, so return addresses in it stay valid: a block that is out of
//! date gets a jump to a fresh translation as its first instruction.
// It runs programs for x86-64 on arm64 only.
#![cfg(target_arch = "aarch64")]
mod block;
mod cache;
pub mod full;
mod int;
mod sse;

pub use cache::decode;
use cache::Cache;
use sphyrna_x86::iced_x86::{Instruction, Mnemonic};
use sphyrna_x86::{Cpu, Trap};
use cache::{page_readable, Special};
use sphyrna_thunk::{Patch, ME};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

// Slots of `Cpu::jit`.
/// Why translated code came back: 0 to find `rip`, 1 to interpret one instruction,
/// otherwise the address of a jump that can go straight to `rip` from now on.
const WHY: usize = 0;
const RETURN: usize = 1;
const STEP: usize = 2;
const SHADOW: usize = 3;
const LOOKUP: usize = 4;
const SHADOW_TOP: usize = 5;
/// The conditional jump that leads to the jump in `WHY`, or 0.
const COND: usize = 6;
/// The host's stack pointer while the interpreter runs for translated code.
const STACK: usize = 7;

const LOOKUP_BITS: u32 = 14;
/// `Cpu::pending`
const PENDING: i64 = 520;
/// `Cpu::outside`
const OUTSIDE: i64 = 528;
const SHADOW_SIZE: usize = 1 << 20;

/// Where translated code runs, for the signal handler.
static RX: AtomicU64 = AtomicU64::new(u64::MAX);
/// How many pages are protected because there is translated code.
static GUARDED: AtomicU64 = AtomicU64::new(0);
/// Counts changes of the memory map.
static CHANGES: AtomicU64 = AtomicU64::new(0);
static LEAVE: AtomicU64 = AtomicU64::new(0);
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
fn cache() -> &'static Mutex<Cache> { CACHE.get_or_init(|| Mutex::new(Cache::new())) }

/// Why `run` came back.
#[derive(Debug, Clone, Copy)]
pub enum Exit {
    Trap(Trap),
    /// A bad access of the guest: signal, code, address.
    Fault(i32, i32, u64),
    /// `Cpu::pending` is set.
    Pending,
    /// A callback of a native function is over.
    Return,
}
thread_local! {
    static CURRENT: std::cell::Cell<*mut Thread> = const { std::cell::Cell::new(std::ptr::null_mut()) };
    static FAULT: std::cell::Cell<(i32, i32, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
}

/// What one thread of the guest needs to run translated code.
pub struct Thread {
    lookup: Vec<[u64; 2]>,
    shadow: *mut u8,
    started: bool,
    /// Only interpret, with instructions kept while nothing changes.
    interpret: bool,
    decoded: HashMap<u64, Instruction>,
    version: u64,
}

impl Thread {
    pub fn new(interpret: bool) -> Self {
        install_handlers();
        // [guard page][the stack, growing down][a page of zeros]
        let shadow = unsafe {
            let p = libc::mmap(std::ptr::null_mut(), SHADOW_SIZE + 8192, libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0);
            assert_ne!(p, libc::MAP_FAILED);
            libc::mprotect(p, 4096, libc::PROT_NONE);
            p as *mut u8
        };
        // Key 1 in slot 0 matches no address, as address 1 belongs to slot 1.
        Thread { lookup: vec![[1, 0]; 1 << LOOKUP_BITS], shadow, started: false, interpret, decoded: HashMap::new(), version: 0 }
    }

    /// Run until something needs help from outside: a system call or a fault.
    pub fn run(&mut self, c: &mut Cpu) -> Exit {
        let top = self.shadow as u64 + 4096 + SHADOW_SIZE as u64;
        c.jit[LOOKUP] = self.lookup.as_mut_ptr() as u64;
        c.jit[SHADOW_TOP] = top;
        // The state may be a copy of another thread's, with a pointer to its stack.
        if !self.started { c.jit[SHADOW] = top; self.started = true }
        c.jit[STEP] = step as *const () as u64;
        c.jit[WHY] = self.interpret as u64;
        let (enter, enter_step) = { let k = cache().lock().unwrap(); (k.code.enter(), k.enter_step()) };
        ME.set(c);
        CURRENT.set(self);
        loop {
            if self.interpret && c.jit[WHY] != 2 { c.jit[WHY] = 1 }
            if c.jit[WHY] == 2 { let (s, code, a) = FAULT.get(); return Exit::Fault(s, code, a) }
            if c.pending != 0 { return Exit::Pending }
            // The lock must be free again before a resolver runs.
            let what = if c.jit[WHY] == 1 { cache().lock().unwrap().what_is(c.rip) } else { Special::No };
            let special = match what {
                Special::No => false,
                Special::Native => true,
                Special::Return => return Exit::Return,
                Special::Resolver(p) => { resolve(c, p); continue }
            };
            if c.jit[WHY] == 1 && !special {
                // Not worth translating, or it cannot be.
                let i = match self.decode(c.rip) { Some(i) => i, None => return Exit::Fault(libc::SIGSEGV, 1, c.rip) };
                if matches!(i.mnemonic(), Mnemonic::Syscall) {
                    let _ = sphyrna_x86::step(c, &i);
                    return Exit::Trap(Trap::Syscall);
                }
                c.jit[WHY] = 0;
                enter_step(c, &i);
                match c.jit[WHY] {
                    1 => return Exit::Trap(sphyrna_x86::step(c, &i).err().unwrap_or(Trap::Unsupported)),
                    2 => continue,
                    _ => {}
                }
                if self.interpret { c.jit[WHY] = 1; continue }
            }
            let host = {
                let mut k = cache().lock().unwrap();
                if !k.can_read(c.rip) { return Exit::Fault(libc::SIGSEGV, 1, c.rip) }
                let host = k.find(c.rip, c.ordered != 0);
                if c.jit[WHY] > 1 { k.code.link(c.jit[WHY], c.jit[COND], host) }
                host
            };
            self.lookup[c.rip as usize & ((1 << LOOKUP_BITS) - 1)] = [c.rip, host];
            enter(c, host);
        }
    }

    /// The instruction at `pc`, if there is memory.
    fn decode(&mut self, pc: u64) -> Option<Instruction> {
        if !self.interpret { return cache().lock().unwrap().can_read(pc).then(|| cache::decode(pc)) }
        let v = CHANGES.load(Relaxed);
        if v != self.version { self.decoded.clear(); self.version = v }
        if let Some(i) = self.decoded.get(&pc) { return Some(*i) }
        let mut k = cache().lock().unwrap();
        if !k.can_read(pc) { return None }
        let i = cache::decode(pc);
        if !k.is_writable(pc) { self.decoded.insert(pc, i); }
        Some(i)
    }
}
impl Drop for Thread {
    fn drop(&mut self) { unsafe { libc::munmap(self.shadow as _, SHADOW_SIZE + 8192); } }
}

/// The guest changed its memory map or its code there.
/// `writable`: the guest can write there as well as run what is there, so watch for that.
pub fn changed(from: u64, len: u64, writable: bool) {
    let mut k = cache().lock().unwrap();
    k.invalidate(from, len);
    CHANGES.fetch_add(1, Relaxed);
    if len != u64::MAX { k.set_writable(from, len, writable) }
}
/// Let the kernel write to all pages of the guest again. Says if there was anything to do.
pub fn unguard() -> bool { GUARDED.load(Relaxed) != 0 && cache().lock().unwrap().unguard_all() }

/// `fork`, after which parent and child do not write into the same code cache.
pub fn fork() -> i32 {
    let Some(c) = CACHE.get() else { return unsafe { libc::fork() } };
    // Held across the fork, so that no other thread is in the middle of a change.
    let mut k = c.lock().unwrap();
    let fd = k.code.copy();
    let r = sphyrna_thunk::around_fork(|| unsafe { libc::fork() });
    if r == 0 { k.code.use_copy(fd) }
    unsafe { libc::close(fd) };
    r
}

/// A file with code was mapped. `patch`: put native functions in place of some of its own.
pub fn mapped(at: u64, len: u64, fd: i32, offset: u64) {
    changed(at, len, false);
    let mut k = cache().lock().unwrap();
    k.patches.extend(sphyrna_thunk::in_file(fd, at, offset).into_iter().filter(|(a, _)| (at..at + len).contains(a)));
}

/// At the start of a resolver: let the guest choose its function, and put the native one in its place.
fn resolve(c: &mut Cpu, p: Patch) {
    let Patch::Resolver(n, number) = p else { unreachable!() };
    let at = c.rip;
    cache().lock().unwrap().patch_at(at, None);
    let f = sphyrna_thunk::call_guest(c, at, &[]);
    cache().lock().unwrap().patch_at(f, Some(if number { Patch::Number(n) } else { Patch::Always(n) }));
    c.gpr[0] = f;
    c.rip = unsafe { (c.gpr[4] as *const u64).read_unaligned() };
    c.gpr[4] += 8;
    c.jit[WHY] = 0;
}

/// The guest's thread that runs here, for callbacks.
pub fn current() -> *mut Thread { CURRENT.get() }

/// Called from translated code for an instruction without a template.
extern "C" fn step(c: &mut Cpu, i: &Instruction) -> u64 {
    c.rip = i.ip();
    // On a fault the state is untouched, and the dispatcher runs it again to report it.
    c.outside = i.ip();
    let r = sphyrna_x86::step(c, i);
    c.outside = 0;
    if r.is_err() { c.rip = i.ip(); c.jit[WHY] = 1; 1 } else { 0 }
}

/// Counts for `SPHYRNA_STATS`.
pub fn stats() -> String { cache().lock().unwrap().stats() }

fn install_handlers() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        cache();
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_fault as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
        for s in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL] { libc::sigaction(s, &sa, std::ptr::null_mut()); }
    });
}

/// The vector registers in what the kernel saves for a signal.
unsafe fn vectors(m: *const libc::mcontext_t) -> *const u128 {
    // They are the record with this number, after the general registers and at a multiple of 16.
    let mut p = (m as u64 + 280).next_multiple_of(16) as *const u32;
    while *p != 0x4650_8001 {
        assert!(*p != 0, "no vector registers");
        p = p.byte_add(*p.add(1) as usize);
    }
    p.add(4) as *const u128
}

extern "C" fn on_fault(sig: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    unsafe {
        let m = &mut (*(ctx as *mut libc::ucontext_t)).uc_mcontext;
        let addr = (*info).si_addr() as u64;
        // Translated code never runs under the lock, so waiting for it is safe there.
        let inside = m.pc.wrapping_sub(RX.load(Relaxed)) < cache::SIZE as u64;
        let mut k = if inside || sig == libc::SIGSEGV && GUARDED.load(Relaxed) != 0 { cache().lock().ok() } else { None };
        // The guest writes over its code.
        if sig == libc::SIGSEGV && k.as_mut().is_some_and(|k| k.unguard(addr)) { return }
        if inside {
            let cpu = &mut *(m.regs[28] as *mut Cpu);
            // The stack of return addresses is full: start again. Old entries are only hints.
            if sig == libc::SIGSEGV && addr.wrapping_sub(cpu.jit[SHADOW_TOP] - SHADOW_SIZE as u64 - 4096) < 4096 {
                m.regs[27] = cpu.jit[SHADOW_TOP];
                return;
            }
            if sig == libc::SIGBUS && (*info).si_code == libc::BUS_ADRALN {
                if let Some(pc) = k.as_mut().unwrap().fence_unaligned(m.pc) { m.pc = pc; return }
            }
        }
        // A fault of the guest. All its registers are in place, as templates touch memory first.
        FAULT.set((sig, (*info).si_code, addr));
        if inside {
            let k = k.as_ref().unwrap();
            if let Some(p) = k.guest_pc(m.pc) {
                let dirt = k.dirt(m.pc);
                if !dirt.is_empty() {
                    let (cpu, v) = (&mut *(m.regs[28] as *mut Cpu), vectors(&raw const *m));
                    for (k, r) in dirt { cpu.high[*k as usize] = if *r == 0 { 0 } else { v.add(*r as usize).read_unaligned() } }
                }
                m.regs[0] = p;
                m.regs[1] = 2;
                m.regs[2] = 0;
                m.pc = k.rx_exit();
                return;
            }
        }
        // In the interpreter or a native library, on behalf of the guest: drop its frames and leave the same way.
        let cpu = ME.get();
        // Or native code calls a function of the guest that it found in some structure.
        if (cpu.is_null() || (*cpu).outside != 0) && m.pc == addr && addr < 1 << 47 && page_readable(addr) {
            m.regs[17] = sphyrna_thunk::universal_callback(addr);
            m.pc = sphyrna_thunk::callback_code();
            return;
        }
        if !cpu.is_null() && (*cpu).outside != 0 {
            (*cpu).rip = (*cpu).outside;
            (*cpu).outside = 0;
            (*cpu).jit[WHY] = 2;
            m.regs[28] = cpu as u64;
            m.sp = (*cpu).jit[STACK];
            m.pc = LEAVE.load(Relaxed);
            return;
        }
        eprintln!("sphyrna: signal {sig} at address {addr:#x}, in this program itself (pc {:#x})", m.pc);
        libc::_exit(128 + sig)
    }
}
