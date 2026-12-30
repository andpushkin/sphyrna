//! Tier 0: translates x86-64 blocks to arm64 and runs them.
//!
//! Guest registers stay in fixed host registers for as long as translated code
//! runs. Blocks jump to each other directly. Nothing in the code cache is ever
//! moved or freed, so return addresses in it stay valid: a block that is out of
//! date gets a jump to a fresh translation as its first instruction.
mod block;
mod cache;
mod int;
mod sse;

pub use cache::decode;
use cache::Cache;
use seam_x86::iced_x86::{Instruction, Mnemonic};
use seam_x86::{Cpu, Trap};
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
const SHADOW_SIZE: usize = 1 << 20;

/// Where translated code runs, for the signal handler.
static RX: AtomicU64 = AtomicU64::new(u64::MAX);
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
}
thread_local! {
    static FAULT: std::cell::Cell<(i32, i32, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
    /// The state, while the interpreter runs for translated code.
    static STEPPING: std::cell::Cell<*mut Cpu> = const { std::cell::Cell::new(std::ptr::null_mut()) };
}

/// What one thread of the guest needs to run translated code.
pub struct Thread { lookup: Vec<[u64; 2]>, shadow: *mut u8, started: bool }

impl Default for Thread { fn default() -> Self { Self::new() } }

impl Thread {
    pub fn new() -> Self {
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
        Thread { lookup: vec![[1, 0]; 1 << LOOKUP_BITS], shadow, started: false }
    }

    /// Run until something needs help from outside: a system call or a fault.
    pub fn run(&mut self, c: &mut Cpu) -> Exit {
        let top = self.shadow as u64 + 4096 + SHADOW_SIZE as u64;
        c.jit[LOOKUP] = self.lookup.as_mut_ptr() as u64;
        c.jit[SHADOW_TOP] = top;
        // The state may be a copy of another thread's, with a pointer to its stack.
        if !self.started { c.jit[SHADOW] = top; self.started = true }
        c.jit[STEP] = step as *const () as u64;
        c.jit[WHY] = 0;
        let (enter, enter_step) = { let k = cache().lock().unwrap(); (k.enter(), k.enter_step()) };
        loop {
            if c.jit[WHY] == 2 { let (s, code, a) = FAULT.get(); return Exit::Fault(s, code, a) }
            if c.pending != 0 { return Exit::Pending }
            if c.jit[WHY] == 1 {
                // Not worth translating, or it cannot be.
                let i = cache::decode(c.rip);
                if matches!(i.mnemonic(), Mnemonic::Syscall) {
                    let _ = seam_x86::step(c, &i);
                    return Exit::Trap(Trap::Syscall);
                }
                c.jit[WHY] = 0;
                enter_step(c, &i);
                match c.jit[WHY] {
                    1 => return Exit::Trap(seam_x86::step(c, &i).err().unwrap_or(Trap::Unsupported)),
                    2 => continue,
                    _ => {}
                }
            }
            let host = {
                let mut k = cache().lock().unwrap();
                let host = k.find(c.rip, c.ordered != 0);
                if c.jit[WHY] > 1 { k.link(c.jit[WHY], c.jit[COND], host) }
                host
            };
            self.lookup[c.rip as usize & ((1 << LOOKUP_BITS) - 1)] = [c.rip, host];
            enter(c, host);
        }
    }
}
impl Drop for Thread {
    fn drop(&mut self) { unsafe { libc::munmap(self.shadow as _, SHADOW_SIZE + 8192); } }
}

/// The guest changed its memory map or its code there.
pub fn changed(from: u64, len: u64) { cache().lock().unwrap().invalidate(from, len) }

/// `fork`, after which parent and child do not write into the same code cache.
pub fn fork() -> i32 {
    let Some(c) = CACHE.get() else { return unsafe { libc::fork() } };
    // Held across the fork, so that no other thread is in the middle of a change.
    let mut k = c.lock().unwrap();
    let fd = k.copy();
    let r = unsafe { libc::fork() };
    if r == 0 { k.use_copy(fd) }
    unsafe { libc::close(fd) };
    r
}

/// Called from translated code for an instruction without a template.
extern "C" fn step(c: &mut Cpu, i: &Instruction) -> u64 {
    c.rip = i.ip();
    // On a fault the state is untouched, and the dispatcher runs it again to report it.
    STEPPING.set(c);
    let r = seam_x86::step(c, i);
    STEPPING.set(std::ptr::null_mut());
    if r.is_err() { c.rip = i.ip(); c.jit[WHY] = 1; 1 } else { 0 }
}

/// Counts for `SEAM_STATS`.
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

extern "C" fn on_fault(sig: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    unsafe {
        let m = &mut (*(ctx as *mut libc::ucontext_t)).uc_mcontext;
        let addr = (*info).si_addr() as u64;
        // Translated code never runs under the lock, so waiting for it is safe there.
        let inside = m.pc.wrapping_sub(RX.load(Relaxed)) < cache::SIZE as u64;
        let mut k = if inside { cache().lock().ok() } else { None };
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
                m.regs[0] = p;
                m.regs[1] = 2;
                m.regs[2] = 0;
                m.pc = k.rx_exit();
                return;
            }
        }
        // In the interpreter, on behalf of the guest: drop its frames and leave the same way.
        let cpu = STEPPING.get();
        if !cpu.is_null() {
            STEPPING.set(std::ptr::null_mut());
            (*cpu).jit[WHY] = 2;
            m.regs[28] = cpu as u64;
            m.sp = (*cpu).jit[STACK];
            m.pc = LEAVE.load(Relaxed);
            return;
        }
        eprintln!("seam: signal {sig} at address {addr:#x}, in this program itself (pc {:#x})", m.pc);
        libc::_exit(128 + sig)
    }
}
