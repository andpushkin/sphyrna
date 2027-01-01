//! Signals of the guest.
//!
//! The host's handler only notes that a signal came. It is delivered where the
//! guest's state is whole: between blocks, or after a system call.
use crate::mem::{errno, narrow};
use crate::numbers::bit;
use sphyrna_x86::Cpu;
use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Mutex;

pub(crate) const SA_SIGINFO: u64 = 4;
const SA_ONSTACK: u64 = 0x0800_0000;
const SA_RESTART: u64 = 0x1000_0000;
pub(crate) const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;
const DFL: u64 = 0;
const IGN: u64 = 1;

/// As x86-64 programs give it to the kernel.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Action { pub handler: u64, pub flags: u64, pub restorer: u64, pub mask: u64 }

static ACTIONS: Mutex<[Action; 65]> = Mutex::new([Action { handler: 0, flags: 0, restorer: 0, mask: 0 }; 65]);

/// Caused by instructions. This program needs them itself, so the host never blocks or ignores them.
const OWN: u64 = bit(libc::SIGSEGV) | bit(libc::SIGBUS) | bit(libc::SIGILL);
const XSTATE: u32 = 0x4650_5853;
const XSTATE_END: u32 = 0x4650_5845;
pub(crate) type Info = [u64; 16];

thread_local! {
    static CPU: Cell<*mut Cpu> = const { Cell::new(std::ptr::null_mut()) };
    static CAME: AtomicU64 = const { AtomicU64::new(0) };
    static INFO: UnsafeCell<[Info; 65]> = const { UnsafeCell::new([[0; 16]; 65]) };
    /// Which of `OWN` the guest believes to be blocked.
    static BLOCKED: Cell<u64> = const { Cell::new(0) };
    static ALT: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

/// Tell the signal handler where this thread's state is.
pub fn attach(c: &mut Cpu) {
    CPU.set(c);
    // One can have come while the thread started.
    if CAME.with(|p| p.load(SeqCst)) != 0 { c.pending = 1 }
}

// A signal that comes after the last look at `pending` and before the kernel is
// entered must still end the call. The handler sees that from the address.
std::arch::global_asm!(
    ".hidden sphyrna_svc_start", ".hidden sphyrna_svc_end", ".hidden sphyrna_svc_stop", ".hidden sphyrna_svc",
    ".globl sphyrna_svc", ".globl sphyrna_svc_start", ".globl sphyrna_svc_end", ".globl sphyrna_svc_stop",
    "sphyrna_svc:", // (args: *const [u64; 6], nr, pending: *const u64)
    "mov x8, x1", "mov x9, x2", "mov x10, x0",
    "ldp x0, x1, [x10]", "ldp x2, x3, [x10, #16]", "ldp x4, x5, [x10, #32]",
    "sphyrna_svc_start:",
    "ldr x9, [x9]", "cbnz x9, sphyrna_svc_stop",
    "svc #0",
    "sphyrna_svc_end:",
    "ret",
    "sphyrna_svc_stop:",
    "mov x0, #-4", // EINTR
    "ret",
);
extern "C" {
    fn sphyrna_svc(args: *const [u64; 6], nr: i64, pending: *const u64) -> i64;
    fn sphyrna_svc_start();
    fn sphyrna_svc_end();
    fn sphyrna_svc_stop();
}
/// A system call that a signal of the guest ends. Gives a negative error as the kernel does.
pub(crate) fn svc(nr: i64, args: [u64; 6]) -> i64 {
    static NEVER: u64 = 0;
    let c = CPU.get();
    let p = if c.is_null() { &NEVER as *const u64 } else { unsafe { &raw const (*c).pending } };
    let r = unsafe { sphyrna_svc(&args, nr, p) };
    // The kernel does not write to a page that is protected because code there is translated.
    if r == -(libc::EFAULT as i64) && (crate::process().unguard)() { return unsafe { sphyrna_svc(&args, nr, p) } }
    r
}

extern "C" fn on_signal(sig: i32, info: *mut libc::siginfo_t, ctx: *mut libc::c_void) {
    unsafe {
        INFO.with(|i| (*i.get())[sig as usize] = *(info as *const Info));
        CAME.with(|p| p.fetch_or(bit(sig), SeqCst));
        let c = CPU.get();
        if !c.is_null() { (&raw mut (*c).pending).write_volatile(1) }
        let m = &mut (*(ctx as *mut libc::ucontext_t)).uc_mcontext;
        // The kernel sets the address back to the `svc` if it means to restart the call.
        if m.pc >= sphyrna_svc_start as *const () as u64 && m.pc < sphyrna_svc_end as *const () as u64 { m.pc = sphyrna_svc_stop as *const () as u64 }
    }
}

pub(crate) fn raw(nr: i64, a: u64, b: u64, c: u64) -> i64 {
    let r = unsafe { libc::syscall(nr, a, b, c, 8) };
    if r == -1 { -(errno() as i64) } else { r as i64 }
}

pub(crate) fn sigaction(sig: u64, new: u64, old: u64) -> i64 {
    match set_action(sig, (new != 0).then(|| unsafe { (new as *const Action).read_unaligned() })) {
        Ok(before) => { if old != 0 { unsafe { (old as *mut Action).write_unaligned(before) } } 0 }
        Err(e) => e,
    }
}
/// Gives back what it was before.
pub(crate) fn set_action(sig: u64, new: Option<Action>) -> Result<Action, i64> {
    if sig == 0 || sig > 64 || new.is_some() && (sig == libc::SIGKILL as u64 || sig == libc::SIGSTOP as u64) { return Err(-(libc::EINVAL as i64)) }
    let mut t = ACTIONS.lock().unwrap();
    let before = t[sig as usize];
    if let Some(a) = new {
        if OWN & bit(sig as i32) == 0 {
            // As the arm64 kernel wants it. No SA_RESTART: calls end, and are repeated here if need be.
            #[repr(C)]
            struct Host { handler: u64, flags: u64, restorer: u64, mask: u64 }
            let handler = match a.handler { DFL | IGN => a.handler, _ => on_signal as *const () as u64 };
            let h = Host { handler, flags: SA_SIGINFO | a.flags & 3, restorer: 0, mask: u64::MAX & !OWN };
            let r = raw(libc::SYS_rt_sigaction, sig, &h as *const _ as u64, 0);
            if r < 0 { return Err(r) }
        }
        t[sig as usize] = a;
    }
    Ok(before)
}

pub(crate) fn sigprocmask(how: u64, new: u64, old: u64) -> i64 {
    let mine = BLOCKED.get();
    let mut set = 0u64;
    if new != 0 {
        set = unsafe { (new as *const u64).read_unaligned() };
        BLOCKED.set(match how as i32 { libc::SIG_BLOCK => mine | set & OWN, libc::SIG_UNBLOCK => mine & !set, _ => set & OWN });
    }
    let host = set & !OWN;
    let mut was = 0u64;
    let r = raw(libc::SYS_rt_sigprocmask, how, if new != 0 { &host as *const _ as u64 } else { 0 }, &raw mut was as u64);
    if r == 0 && old != 0 { unsafe { (old as *mut u64).write_unaligned(was | mine) } }
    r
}
pub(crate) fn mask() -> u64 { let mut m = 0u64; sigprocmask(0, 0, &raw mut m as u64); m }
pub(crate) fn set_mask(m: u64) { sigprocmask(libc::SIG_SETMASK as u64, &raw const m as u64, 0); }

pub(crate) const SS_ONSTACK: u32 = 1;
pub(crate) const SS_DISABLE: u32 = 2;
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Stack { pub sp: u64, pub flags: u32, pad: u32, pub size: u64 }

pub(crate) fn set_alt_stack(s: (u64, u64)) { ALT.set(s) }
pub(crate) fn alt_stack(sp: u64) -> Stack {
    let (base, size) = ALT.get();
    let flags = if size == 0 { SS_DISABLE } else if sp.wrapping_sub(base) < size { SS_ONSTACK } else { 0 };
    Stack { sp: base, flags, pad: 0, size }
}
pub(crate) fn sigaltstack(c: &Cpu, new: u64, old: u64) -> i64 {
    let now = alt_stack(c.gpr[4]);
    if new != 0 {
        if now.flags == SS_ONSTACK { return -(libc::EPERM as i64) }
        let s = unsafe { (new as *const Stack).read_unaligned() };
        ALT.set(if s.flags & SS_DISABLE != 0 { (0, 0) } else { (s.sp, s.size) });
    }
    if old != 0 { unsafe { (old as *mut Stack).write_unaligned(now) } }
    0
}

#[repr(C)]
struct Context {
    r8_15: [u64; 8], di: u64, si: u64, bp: u64, bx: u64, dx: u64, ax: u64, cx: u64, sp: u64, ip: u64, flags: u64,
    segments: [u16; 4], err: u64, trap: u64, old_mask: u64, cr2: u64, fp: u64, reserved: [u64; 8],
}
#[repr(C)]
struct Frame { ret: u64, uc_flags: u64, link: u64, stack: Stack, mc: Context, mask: u64, info: Info }
const _: () = assert!(std::mem::size_of::<Context>() == 256);

/// Deliver what came, if anything. Call it when `pending` is set and the state is whole.
/// `restart` is the number of a system call that a signal ended.
pub fn deliver(c: &mut Cpu, mut restart: Option<u64>) {
    c.pending = 0;
    loop {
        let came = CAME.with(|p| p.load(SeqCst));
        if came == 0 { return }
        let sig = came.trailing_zeros() as i32 + 1;
        CAME.with(|p| p.fetch_and(!bit(sig), SeqCst));
        let info = INFO.with(|i| unsafe { (*i.get())[sig as usize] });
        handle(c, sig, &info, &mut restart, 0);
    }
}

/// An instruction of the guest caused a signal.
pub fn fault(c: &mut Cpu, sig: i32, code: i32, address: u64) {
    let mut info: Info = [0; 16];
    info[0] = sig as u64;
    info[1] = code as u32 as u64;
    info[2] = address;
    if BLOCKED.get() & bit(sig) != 0 || ACTIONS.lock().unwrap()[sig as usize].handler <= IGN { die(sig) }
    handle(c, sig, &info, &mut None, address)
}

/// End as if the signal had not been caught.
pub fn die(sig: i32) -> ! {
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        let m = bit(sig);
        raw(libc::SYS_rt_sigprocmask, libc::SIG_UNBLOCK as u64, &m as *const _ as u64, 0);
        libc::raise(sig);
        libc::_exit(128 + sig)
    }
}

fn handle(c: &mut Cpu, sig: i32, info: &Info, restart: &mut Option<u64>, address: u64) {
    let a = {
        let mut t = ACTIONS.lock().unwrap();
        let a = t[sig as usize];
        if a.handler > IGN && a.flags & SA_RESETHAND != 0 { t[sig as usize].handler = DFL }
        a
    };
    // It can have been changed since the signal came.
    if a.handler == IGN { return }
    if a.handler == DFL { if [libc::SIGCHLD, libc::SIGURG, libc::SIGWINCH, libc::SIGCONT].contains(&sig) { return } die(sig) }

    if let Some(nr) = restart.take() {
        if a.flags & SA_RESTART != 0 { c.gpr[0] = nr; c.rip -= 2 }
    }
    let old = mask();
    let stack = alt_stack(c.gpr[4]);
    // Below the 128 bytes that a function may use without moving RSP.
    let red = if narrow() { 0 } else { 128 };
    let mut sp = if a.flags & SA_ONSTACK != 0 && stack.flags == 0 { stack.sp + stack.size } else { c.gpr[4] - red };
    if narrow() {
        // What the processor says of a fault: a page that is not there, or something that is not allowed.
        let trap = match sig { libc::SIGSEGV if info[1] as i32 == 128 => 13, libc::SIGSEGV => 14, libc::SIGILL => 6, libc::SIGTRAP => 3, _ => 0 };
        return crate::narrow_signal::enter(c, sig, info, &a, old, sp, (trap, address))
    }
    // As `xsave` leaves it, with a note of that where programs look for it.
    sp = (sp - sphyrna_x86::XSAVE_SIZE - 4) & !63;
    let fp = sp;
    save_floats(c, fp);
    let at = ((sp - std::mem::size_of::<Frame>() as u64) & !15) - 8;
    let g = &c.gpr;
    let frame = Frame {
        ret: a.restorer, uc_flags: 1, link: 0, stack,
        mc: Context { r8_15: g[8..16].try_into().unwrap(), di: g[7], si: g[6], bp: g[5], bx: g[3], dx: g[2], ax: g[0], cx: g[1], sp: g[4],
            ip: c.rip, flags: c.rflags(), segments: [0x33, 0, 0, 0x2b], err: 0, trap: if sig == libc::SIGSEGV { 14 } else { 0 }, old_mask: old,
            cr2: address, fp, reserved: [0; 8] },
        mask: old, info: *info,
    };
    unsafe { (at as *mut Frame).write_unaligned(frame) }
    set_mask(old | a.mask | if a.flags & SA_NODEFER != 0 { 0 } else { bit(sig) });
    c.gpr[7] = sig as u64;
    c.gpr[6] = at + std::mem::offset_of!(Frame, info) as u64;
    c.gpr[2] = at + 8;
    c.gpr[0] = 0;
    c.gpr[4] = at;
    c.df = 0;
    c.rip = a.handler;
}

/// `rt_sigreturn`: back to where the signal came, with what the handler changed.
pub(crate) fn sigreturn(c: &mut Cpu) {
    // The handler's `ret` has taken `ret` off the stack.
    let f = unsafe { ((c.gpr[4] - 8) as *const Frame).read_unaligned() };
    let m = &f.mc;
    c.gpr = [m.ax, m.cx, m.dx, m.bx, m.sp, m.bp, m.si, m.di, m.r8_15[0], m.r8_15[1], m.r8_15[2], m.r8_15[3], m.r8_15[4], m.r8_15[5], m.r8_15[6], m.r8_15[7]];
    c.rip = m.ip;
    c.set_rflags(m.flags);
    if m.fp != 0 { restore_floats(c, m.fp) }
    set_mask(f.mask);
}

/// The floating point and vector registers, with room for `XSAVE_SIZE` and 4 bytes.
pub(crate) fn save_floats(c: &mut Cpu, fp: u64) {
    unsafe {
        std::ptr::write_bytes(fp as *mut u8, 0, 576);
        sphyrna_x86::xsave(c, fp, 7, false);
        let note = (fp + 464) as *mut u32;
        for (k, v) in [XSTATE, sphyrna_x86::XSAVE_SIZE as u32 + 4, 7, 0, sphyrna_x86::XSAVE_SIZE as u32].into_iter().enumerate() { note.add(k).write_unaligned(v) }
        ((fp + sphyrna_x86::XSAVE_SIZE) as *mut u32).write_unaligned(XSTATE_END);
    }
}
pub(crate) fn restore_floats(c: &mut Cpu, fp: u64) {
    let whole = unsafe { ((fp + 464) as *const u32).read_unaligned() == XSTATE && ((fp + sphyrna_x86::XSAVE_SIZE) as *const u32).read_unaligned() == XSTATE_END };
    if whole { sphyrna_x86::xrestore(c, fp, 7) } else { sphyrna_x86::restore_fp(c, fp); c.high = [0; 16] }
}
