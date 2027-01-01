//! Tier 0: translates x86-64 blocks to arm64 and runs them.
//!
//! Guest registers stay in fixed host registers for as long as translated code
//! runs. Blocks jump to each other directly. Nothing in the code cache is ever
//! moved or freed, so return addresses in it stay valid: a block that is out of
//! date gets a jump to a fresh translation as its first instruction.
// It runs programs for x86-64 on arm64 only.
#![cfg(target_arch = "aarch64")]
pub mod arm;
mod block;
mod cache;
pub mod full;
mod int;
mod sse;
mod x87;
mod zero;

pub use cache::decode;
use cache::Cache;
pub use x87::INEXACT;
use sphyrna_x86::iced_x86::{Instruction, Mnemonic};
use sphyrna_x86::{Cpu, Trap};
use cache::{page_readable, Special};
use sphyrna_thunk::{Patch, ME};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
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
/// How many ranges there are that the guest can both write and run. Without any, a fault is nothing for the cache.
static WRITABLE: AtomicU64 = AtomicU64::new(0);
/// Counts changes of the memory map and of what is special in it. Counted after the change.
static CHANGES: AtomicU64 = AtomicU64::new(0);
/// What code the program has, 64 or 32 bits.
static WIDTH: AtomicU32 = AtomicU32::new(64);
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
            // Code that has segments or 16 bits is never translated.
            let odd = is_odd(c);
            if odd { c.jit[WHY] = 1 }
            let known = if self.interpret && !odd { self.known(c.rip) } else { None };
            // The lock must be free again before a resolver runs.
            let what = if c.jit[WHY] == 1 && known.is_none() && !odd { cache().lock().unwrap().what_is(c.rip) } else { Special::No };
            let special = match what {
                Special::No => false,
                Special::Native => true,
                Special::Return => return Exit::Return,
                Special::Resolver(p) => { resolve(c, p); continue }
            };
            if c.jit[WHY] == 1 && !special {
                // Not worth translating, or it cannot be.
                let i = match known.or_else(|| if odd { self.decode_odd(c) } else { self.decode(c.rip) }) { Some(i) => i, None => return Exit::Fault(libc::SIGSEGV, 1, c.code_at()) };
                if matches!(i.mnemonic(), Mnemonic::Syscall | Mnemonic::Int) {
                    if i.mnemonic() == Mnemonic::Int { return Exit::Trap(sphyrna_x86::step(c, &i).err().unwrap_or(Trap::Unsupported)) }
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
                // It may just have gone to such code, too.
                if self.interpret || odd || is_odd(c) { continue }
            }
            let host = {
                let mut k = cache().lock().unwrap();
                if !k.can_read(c.rip) { return Exit::Fault(libc::SIGSEGV, 1, c.rip) }
                k.stack = c.fpu.stack();
                let (host, special) = k.find(c.rip, c.ordered != 0, c.jit[WHY]);
                if c.jit[WHY] > 1 { k.code.link(c.jit[WHY], c.jit[COND], host) }
                if !special { self.lookup[c.rip as usize & ((1 << LOOKUP_BITS) - 1)] = [c.rip, host] }
                host
            };
            enter(c, host);
        }
    }

    /// The instruction at `pc` if this thread had it before and nothing changed since. Then nothing special is there.
    /// Without the lock: threads that wait for each other at every instruction are slower than one alone.
    fn known(&mut self, pc: u64) -> Option<Instruction> {
        let v = CHANGES.load(Relaxed);
        if v != self.version { self.decoded.clear(); self.version = v }
        self.decoded.get(&pc).copied()
    }

    /// The instruction at `pc`, if there is memory. After `known`, as a change between the two must be seen next time.
    fn decode(&mut self, pc: u64) -> Option<Instruction> {
        if !self.interpret { return cache().lock().unwrap().can_read(pc).then(|| cache::decode(pc)) }
        let mut k = cache().lock().unwrap();
        if !k.can_read(pc) { return None }
        let i = cache::decode(pc);
        if !k.is_writable(pc) { self.decoded.insert(pc, i); }
        Some(i)
    }
}
impl Thread {
    fn decode_odd(&mut self, c: &Cpu) -> Option<Instruction> {
        let at = c.code_at();
        cache().lock().unwrap().can_read(at).then(|| cache::decode_as(c.bits as u32, at, c.rip))
    }
}
impl Drop for Thread {
    fn drop(&mut self) { unsafe { libc::munmap(self.shadow as _, SHADOW_SIZE + 8192); } }
}

/// What code the program has, before any of it runs: 64 or 32 bits.
pub fn set_width(bits: u32) { WIDTH.store(bits, Relaxed) }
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
    CHANGES.fetch_add(1, Relaxed);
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

/// Does this code have segments or 16 bits?
fn is_odd(c: &Cpu) -> bool { c.bits == 16 || !c.flat }

/// Called from translated code for an instruction without a template.
extern "C" fn step(c: &mut Cpu, i: &Instruction) -> u64 {
    c.rip = i.ip();
    // On a fault the state is untouched, and the dispatcher runs it again to report it.
    c.outside = i.ip();
    let r = sphyrna_x86::step(c, i);
    c.outside = 0;
    if r.is_err() { c.rip = i.ip(); c.jit[WHY] = 1; return 1 }
    // What comes next may have another size, or segments that count, and then it is not for translated code.
    if c.bits == 64 || c.bits == 32 && c.flat && c.rip == i.next_ip() { 0 } else { c.jit[WHY] = 0; 1 }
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
        let mut k = if inside || sig == libc::SIGSEGV && WRITABLE.load(Relaxed) != 0 { cache().lock().ok() } else { None };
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
                if let Some(l) = k.late(m.pc) {
                    let v = vectors(&raw const *m);
                    l.store(&mut (*(m.regs[28] as *mut Cpu)).fpu, |r| v.add(r as usize).read_unaligned())
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A random number generator that adds to a table, with calls, flags, vectors and floating point:
    ///
    ///     mov ecx, 1000; mov eax, 1
    ///     1: imul rax, rax, 1664525; add rax, 1013904223; mov rdx, rax; shr rdx, 7; and edx, 15; add qword ptr [rdi+rdx*8], rax; adc rbx, 0; bt eax, 5; rcl r8, 1
    ///     cmp rax, r8; setl r9b; cmovb r10, rax; call 2f; movdqu xmm1, [rdi]; paddd xmm0, xmm1; punpcklwd xmm1, xmm0; pxor xmm4, xmm1; cvtsi2sd xmm2, ecx
    ///     sqrtsd xmm2, xmm2; addsd xmm3, xmm2; dec ecx; jnz 1b; mov rsi, rdi; lea rdi, [rdi+128]; mov ecx, 64; rep movsb; sar r8, 3; pushfq; pop r13; syscall
    ///     2: push rax; xor rax, rcx; add r12, rax; mul rcx; xor r14, rdx; div rcx; xor r15, rax; pop rax; ret
    const PROGRAM: [u8; 143] = [
        0xb9, 0xe8, 0x03, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x48, 0x69, 0xc0, 0x0d, 0x66, 0x19, 0x00, 0x48, 0x05, 0x5f,
        0xf3, 0x6e, 0x3c, 0x48, 0x89, 0xc2, 0x48, 0xc1, 0xea, 0x07, 0x83, 0xe2, 0x0f, 0x48, 0x01, 0x04, 0xd7, 0x48, 0x83, 0xd3,
        0x00, 0x0f, 0xba, 0xe0, 0x05, 0x49, 0xd1, 0xd0, 0x4c, 0x39, 0xc0, 0x41, 0x0f, 0x9c, 0xc1, 0x4c, 0x0f, 0x42, 0xd0, 0xe8,
        0x3a, 0x00, 0x00, 0x00, 0xf3, 0x0f, 0x6f, 0x0f, 0x66, 0x0f, 0xfe, 0xc1, 0x66, 0x0f, 0x61, 0xc8, 0x66, 0x0f, 0xef, 0xe1,
        0xf2, 0x0f, 0x2a, 0xd1, 0xf2, 0x0f, 0x51, 0xd2, 0xf2, 0x0f, 0x58, 0xda, 0xff, 0xc9, 0x75, 0xaa, 0x48, 0x89, 0xfe, 0x48,
        0x8d, 0xbf, 0x80, 0x00, 0x00, 0x00, 0xb9, 0x40, 0x00, 0x00, 0x00, 0xf3, 0xa4, 0x49, 0xc1, 0xf8, 0x03, 0x9c, 0x41, 0x5d,
        0x0f, 0x05, 0x50, 0x48, 0x31, 0xc8, 0x49, 0x01, 0xc4, 0x48, 0xf7, 0xe1, 0x49, 0x31, 0xd6, 0x48, 0xf7, 0xf1, 0x49, 0x31,
        0xc7, 0x58, 0xc3,
    ];

    /// Puts code where programs of the guest are: below 2^47, at an address that nothing else ever had. Code further up that belongs
    /// to a library or to this very program counts as native.
    fn place(code: &[u8]) -> *mut u8 {
        static NEXT: AtomicU64 = AtomicU64::new(0x10_0000_0000);
        let at = NEXT.fetch_add(1 << 16, Relaxed);
        // SAFETY: a new mapping, as long as the code needs.
        unsafe {
            let p = libc::mmap(at as _, 1 << 16, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE, -1, 0);
            assert_eq!(p as u64, at);
            std::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, code.len());
            p as *mut u8
        }
    }

    /// What a real x86-64 processor leaves behind, translated and interpreted.
    #[test]
    fn as_a_real_processor() {
        let code = place(&PROGRAM) as u64;
        for interpret in [false, true] {
            let mut table = [0u64; 32];
            let mut stack = [0u64; 64];
            let mut c = Cpu { rip: code, ..Cpu::default() };
            c.gpr[4] = &raw mut stack[60] as u64;
            c.gpr[7] = table.as_mut_ptr() as u64;
            let e = Thread::new(interpret).run(&mut c);
            assert!(matches!(e, Exit::Trap(Trap::Syscall)), "{e:?} at {:#x}", c.rip);
            assert_eq!(c.gpr[0], 0x9115_32c4_2679_9aa9);
            assert_eq!(c.gpr[2..4], [0, 0x1e9]);
            assert_eq!(c.gpr[8..11], [0xf3a6_a3d5_8c59_5c2a, 1, 0x9115_32c4_2679_9aa9]);
            assert_eq!(c.gpr[12..], [0x0234_1dba_13fb_3c30, 0x282, 0x144, 0xbc48_4973_02a4_29c0]);
            assert_eq!(c.xmm[..5], [0x4c20_df20_07f6_c5e9_644d_06ed_a3cf_6188, 0x644d_6692_06ed_f0de_a3cf_790f_6188_e468, 0x3ff0_0000_0000_0000,
                0x40d4_9a5d_2d42_af19, 0x2f33_de33_787e_7d19_d455_0c15_6abe_f9ac]);
            assert_eq!(table[..8], [0x6692_f0de_790f_e468, 0xfbd8_5f5b_2ada_3fe5, 0xbf6f_87cc_1a70_4971, 0xd13a_326a_3c0a_7383,
                0x6f10_2b16_0e15_4f67, 0x60d9_967a_168e_1c79, 0x3d67_2ea9_5b5a_b20a, 0x6122_1e67_f127_7c35]);
            assert_eq!(table[16..24], table[..8]);
            assert_eq!((c.gpr[4], c.gpr[6], c.gpr[7]), (&raw const stack[60] as u64, &raw const table[8] as u64, &raw const table[24] as u64));
        }
    }

    /// Code that changed is translated again, once somebody says so.
    #[test]
    fn changed_code() {
        for interpret in [false, true] {
            let at = place(&[0xb8, 1, 0, 0, 0, 0x0f, 0x05]); // mov eax, 1; syscall
            let mut t = Thread::new(interpret);
            let mut run = || {
                let mut c = Cpu { rip: at as u64, ..Cpu::default() };
                assert!(matches!(t.run(&mut c), Exit::Trap(Trap::Syscall)));
                (c.gpr[0], c.rip - at as u64)
            };
            assert_eq!(run(), (1, 7));
            // SAFETY: inside of the code, which nobody else uses.
            unsafe { at.add(1).write_volatile(2) }
            changed(at as u64, 7, false);
            assert_eq!(run(), (2, 7));
        }
    }

    /// The interpreter asks again what is at an address after something else was put in its place.
    #[test]
    fn known_until_patched() {
        let at = place(&[0x90, 0x0f, 0x05]) as u64; // nop; syscall
        let mut t = Thread::new(true);
        assert!(t.known(at).is_none());
        t.run(&mut Cpu { rip: at, ..Cpu::default() });
        // Tests that run at the same time change things too, so once is enough.
        assert!((0..1000).any(|_| { t.run(&mut Cpu { rip: at, ..Cpu::default() }); t.known(at).is_some() }));
        cache().lock().unwrap().patch_at(at, None);
        assert!(t.known(at).is_none());
    }

    #[test]
    fn faults() {
        let code = place(&[0x48, 0x8b, 0x03, 0x0f, 0x05]) as u64; // mov rax, [rbx]; syscall
        let zero = place(&[0x31, 0xc9, 0xf7, 0xf1]) as u64; // xor ecx, ecx; div ecx
        for interpret in [false, true] {
            let mut t = Thread::new(interpret);
            let mut c = Cpu { rip: code, ..Cpu::default() };
            (c.gpr[0], c.gpr[3]) = (5, 0x10);
            let e = t.run(&mut c);
            assert!(matches!(e, Exit::Fault(libc::SIGSEGV, 1, 0x10)), "{e:?}");
            assert_eq!((c.rip, c.gpr[0]), (code, 5));
            let mut c = Cpu { rip: zero, ..Cpu::default() };
            let e = t.run(&mut c);
            assert!(matches!(e, Exit::Trap(Trap::Divide)), "{e:?}");
            assert_eq!(c.rip, zero + 2);
            // Nothing to run there.
            let mut c = Cpu { rip: 0x20, ..Cpu::default() };
            assert!(matches!(t.run(&mut c), Exit::Fault(libc::SIGSEGV, 1, 0x20)));
        }
    }

    /// A signal ends every loop, whatever way it goes back. The loops are those of `tests/machine.rs`.
    #[test]
    fn signals_in_loops() {
        let loops: [&[u8]; 5] = [
            &[0xeb, 0xfe], // jmp to itself
            &[0x31, 0xc0, 0x74, 0x01, 0xf4, 0x90, 0xeb, 0xf8], // xor eax, eax; jz over hlt; hlt; nop; jmp back
            &[0x58, 0xe8, 0xfa, 0xff, 0xff, 0xff], // pop rax; call back
            &[0x48, 0x8d, 0x05, 0xf9, 0xff, 0xff, 0xff, 0xff, 0xe0], // lea rax, [back]; jmp rax
            &[0x48, 0x8d, 0x05, 0xf9, 0xff, 0xff, 0xff, 0x50, 0xc3], // lea rax, [back]; push rax; ret
        ];
        for (n, code) in loops.into_iter().enumerate() {
            let at = place(code) as u64;
            for interpret in [true, false] {
                let (done, over) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let mut stack = [0u64; 64];
                    let c = Box::leak(Box::new(Cpu { rip: at, ..Cpu::default() }));
                    c.gpr[4] = &raw mut stack[32] as u64;
                    // SAFETY: the state is never given back, and this field is only used as a flag.
                    let pending = unsafe { AtomicU64::from_ptr(&raw mut c.pending) };
                    std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(30)); pending.store(1, Relaxed) });
                    done.send(matches!(Thread::new(interpret).run(c), Exit::Pending))
                });
                assert_eq!(over.recv_timeout(std::time::Duration::from_secs(5)), Ok(true), "loop {n}, interpret: {interpret}");
            }
        }
    }
}
