//! Signals of 32-bit programs: the calls for them, and what a handler finds on its stack.
use crate::narrow::{get, put};
use crate::signal::{self, alt_stack, mask, raw, set_alt_stack, set_mask, svc, Action, Info, SA_NODEFER, SA_SIGINFO, SS_DISABLE, SS_ONSTACK};
use crate::syscall::six;
use sphyrna_x86::segments::{Segment, CS, DS, ES, FS, GS, SS, USER_CODE, USER_DATA};
use sphyrna_x86::Cpu;

const SA_RESTORER: u64 = 0x0400_0000;

/// What is known about a signal: three numbers, and then for each kind something else, which begins 4 bytes earlier than here.
pub(crate) fn info_out(i: &Info) -> [u32; 32] {
    let w = |k: usize| (i[k / 2] >> (32 * (k % 2))) as u32;
    let mut o = [0u32; 32];
    for (k, o) in o[..3].iter_mut().enumerate() { *o = w(k) }
    let from: &[usize] = match (w(0) as i32, w(2) as i32) {
        // A timer: number, how often it was missed, value. Another program: process, user, value.
        (_, ..=0) => &[4, 5, 6],
        // Process, user, how it ended, and times.
        (libc::SIGCHLD, _) => &[4, 5, 6, 8, 10],
        // What happened, and to which file.
        (libc::SIGIO, _) => &[4, 6],
        // The address, or what a signal without a code of its own has.
        _ => &[4],
    };
    for (k, f) in from.iter().enumerate() { o[3 + k] = w(*f) }
    o
}
fn info_in(a: u64) -> Info {
    let w: [u32; 32] = get(a);
    let mut i: Info = [0; 16];
    (i[0], i[1], i[2], i[3]) = (w[0] as u64 | (w[1] as u64) << 32, w[2] as u64, w[3] as u64 | (w[4] as u64) << 32, w[5] as u64);
    i
}

pub(crate) fn call(c: &mut Cpu, n: u32, [a, b, d, e]: [u64; 4]) -> i64 {
    match n {
        // Handler, flags, where to go afterwards, and the signals to block. The old form has only 32 of them, and in another order.
        67 | 174 => {
            let new = (b != 0).then(|| {
                let w: [u32; 5] = if n == 174 { get(b) } else { let [h, m, f, r]: [u32; 4] = get(b); [h, f, r, m, 0] };
                Action { handler: w[0] as u64, flags: w[1] as u64, restorer: w[2] as u64, mask: w[3] as u64 | (w[4] as u64) << 32 }
            });
            match signal::set_action(a, new) {
                Ok(o) => {
                    let (h, f, r, m) = (o.handler as u32, o.flags as u32, o.restorer as u32, o.mask);
                    if d != 0 { if n == 174 { put(d, [h, f, r, m as u32, (m >> 32) as u32]) } else { put(d, [h, m as u32, f, r]) } }
                    0
                }
                Err(e) => e,
            }
        }
        // Set the first 32 signals to block, and wait.
        72 => { let m = d; svc(libc::SYS_rt_sigsuspend, six(&[&raw const m as u64, 8])) }
        73 => { let mut m = 0u64; let r = raw(libc::SYS_rt_sigpending, &raw mut m as u64, 8, 0); if r == 0 { put(a, m as u32) } r }
        126 => {
            let old = mask();
            if b != 0 {
                let set = get::<u32>(b) as u64;
                set_mask(match a { 0 => old | set, 1 => old & !set, 2 => old & !0xffff_ffff | set, _ => return -(libc::EINVAL as i64) })
            }
            if d != 0 { put(d, old as u32) }
            0
        }
        177 | 421 => {
            let mut i: Info = [0; 16];
            let t: Option<[i64; 2]> = (d != 0).then(|| if n == 421 { get(d) } else { get::<[i32; 2]>(d).map(i64::from) });
            let r = svc(libc::SYS_rt_sigtimedwait, six(&[a, i.as_mut_ptr() as u64, t.as_ref().map_or(0, |t| t as *const _ as u64), e]));
            if r > 0 && b != 0 { put(b, info_out(&i)) }
            r
        }
        178 => { let i = info_in(d); raw(libc::SYS_rt_sigqueueinfo, a, b, i.as_ptr() as u64) }
        _ => {
            let now = alt_stack(c.gpr[4]);
            if a != 0 {
                if now.flags == SS_ONSTACK { return -(libc::EPERM as i64) }
                let [sp, flags, size]: [u32; 3] = get(a);
                set_alt_stack(if flags & SS_DISABLE != 0 { (0, 0) } else { (sp as u64, size as u64) });
            }
            if b != 0 { put(b, [now.sp as u32, now.flags, now.size as u32]) }
            0
        }
    }
}

/// The registers, in the order of the frame: GS, FS, ES, DS; EDI, ESI, EBP, ESP, EBX, EDX, ECX, EAX; number of the exception and what it
/// says, EIP, CS, flags, ESP again, SS; where the floating point registers are, blocked signals, and the address of a page fault.
type Context = [u32; 22];
const ORDER: [usize; 8] = [7, 6, 5, 4, 3, 2, 1, 0];

fn context(c: &Cpu, fp: u64, old: u64, trap: u32, address: u64) -> Context {
    let mut w = [0u32; 22];
    for (k, s) in [GS, FS, ES, DS].into_iter().enumerate() { w[k] = c.seg[s].sel as u32 }
    for (k, r) in ORDER.into_iter().enumerate() { w[4 + k] = c.gpr[r] as u32 }
    w[12..].copy_from_slice(&[trap, 0, c.rip as u32, c.seg[CS].sel as u32, c.rflags() as u32, c.gpr[4] as u32, c.seg[SS].sel as u32, fp as u32, old as u32, address as u32]);
    w
}

/// What `fnsave` writes, from what `fxsave` has written 112 bytes further on.
fn old_floats(at: u64) {
    let fx = at + 112;
    let (control, status, used): (u16, u16, u8) = (get(fx), get(fx + 2), get(fx + 4));
    let top = status >> 11 & 7;
    let mut tags = 0u32;
    for k in 0..8u16 {
        let tag = if used >> k & 1 == 0 { 3 } else {
            let v: u128 = get(fx + 32 + 16 * (k.wrapping_sub(top) & 7) as u64);
            let (number, exponent) = (v as u64, (v >> 64) as u16 & 0x7fff);
            if exponent == 0 && number == 0 { 1 } else if exponent == 0 || exponent == 0x7fff || number >> 63 == 0 { 2 } else { 0 }
        };
        tags |= tag << (2 * k);
    }
    put(at, [control as u32 | 0xffff_0000, status as u32 | 0xffff_0000, tags | 0xffff_0000, 0, 0, 0, 0xffff_0000]);
    for k in 0..8 { put(at + 28 + 10 * k, get::<[u8; 10]>(fx + 32 + 16 * k)) }
    // The second says that there is more behind it.
    put(at + 108, [status, 0]);
}

/// The frame for a handler, from `sp` down. Changes the registers for its start.
pub(crate) fn enter(c: &mut Cpu, sig: i32, info: &Info, a: &Action, old: u64, sp: u64, (trap, address): (u32, u64)) {
    let fx = (sp - sphyrna_x86::XSAVE_SIZE - 4) & !63;
    let fp = fx - 112;
    signal::save_floats(c, fx);
    old_floats(fp);
    let w = context(c, fp, old, trap, address);
    let stack = alt_stack(c.gpr[4]);
    let whole = a.flags & SA_SIGINFO != 0;
    // Return address, number of the signal, two pointers, information, flags, link, stack, registers, blocked signals, code to return.
    // The old one: return address, number of the signal, registers, room, the rest of the blocked signals, code to return.
    let size = if whole { 16 + 128 + 20 + 88 + 8 + 8 } else { 8 + 88 + 624 + 4 + 8 };
    let at = ((fp - size + 4) & !15) - 4;
    let (i, u) = (at + 16, at + 16 + 128);
    let code = at + size - 8;
    // mov eax, 173; int 0x80 or pop eax; mov eax, 119; int 0x80
    put(code, if whole { [0xb8u8, 173, 0, 0, 0, 0xcd, 0x80, 0] } else { [0x58, 0xb8, 119, 0, 0, 0, 0xcd, 0x80] });
    put(at, if a.flags & SA_RESTORER != 0 { a.restorer } else { code } as u32);
    put(at + 4, sig);
    if whole {
        put(at + 8, [i as u32, u as u32]);
        put(i, info_out(info));
        put(u, [1, 0, stack.sp as u32, stack.flags, stack.size as u32]);
        put(u + 20, w);
        put(u + 108, old);
        (c.gpr[2], c.gpr[1]) = (i, u);
    } else {
        put(at + 8, w);
        put(at + 8 + 88 + 624, (old >> 32) as u32);
        (c.gpr[2], c.gpr[1]) = (0, 0);
    }
    (c.gpr[0], c.gpr[4], c.rip, c.df) = (sig as u64, at, a.handler, 0);
    let data = Segment::flat(USER_DATA, 0xc0f3);
    (c.seg[ES], c.seg[SS], c.seg[DS], c.seg[CS]) = (data, data, data, Segment::flat(USER_CODE, 0xc0fb));
    c.update();
    set_mask(old | a.mask | if a.flags & SA_NODEFER != 0 { 0 } else { crate::numbers::bit(sig) });
}

/// Back to where the signal came, with what the handler changed.
pub(crate) fn sigreturn(c: &mut Cpu, whole: bool) {
    // The handler's `ret` has taken the return address off the stack, and the code for the old form the number as well.
    let at = c.gpr[4] - if whole { 4 } else { 8 };
    let (w, m): (Context, u64) = if whole { (get(at + 16 + 128 + 20), get(at + 16 + 128 + 108)) }
        else { let w: Context = get(at + 8); (w, w[20] as u64 | (get::<u32>(at + 8 + 88 + 624) as u64) << 32) };
    for (k, r) in ORDER.into_iter().enumerate() { c.gpr[r] = w[4 + k] as u64 }
    (c.rip, c.gpr[4]) = (w[14] as u64, w[7] as u64);
    c.set_rflags(w[16] as u64);
    c.load_segments([w[2] as u16, w[15] as u16 | 3, w[18] as u16 | 3, w[3] as u16, w[1] as u16, w[0] as u16]);
    if w[19] != 0 { signal::restore_floats(c, w[19] as u64 + 112) }
    set_mask(m);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_signals_say() {
        let words = |w: [u32; 12]| { let mut i: Info = [0; 16]; for (k, v) in w.into_iter().enumerate() { i[k / 2] |= (v as u64) << (32 * (k % 2)) } i };
        // A child: number, 0, code, room, process, user, status, room, two times.
        assert_eq!(info_out(&words([17, 0, 1, 0, 100, 1000, 7, 0, 11, 0, 12, 0]))[..8], [17, 0, 1, 100, 1000, 7, 11, 12]);
        assert_eq!(info_out(&words([11, 0, 1, 0, 0x1234_5678, 0, 0, 0, 0, 0, 0, 0]))[..5], [11, 0, 1, 0x1234_5678, 0]);
        // From `sigqueue`, there and back.
        let i = words([34, 0, -1i32 as u32, 0, 100, 1000, 42, 0, 0, 0, 0, 0]);
        let o = info_out(&i);
        assert_eq!(o[..6], [34, 0, -1i32 as u32, 100, 1000, 42]);
        assert_eq!(info_in(o.as_ptr() as u64), i);
    }

    /// Everything is as before after a handler that did nothing.
    #[test]
    fn there_and_back() {
        // SAFETY: a new mapping, below 4 GiB, where nothing of this program is.
        let p = unsafe { libc::mmap(0x2000_0000 as _, 0x4000, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE, -1, 0) };
        let room = p as u64;
        assert_eq!(room, 0x2000_0000);
        for flags in [0, SA_SIGINFO] {
            let mut c = Cpu::narrow_program();
            c.gpr[..8].copy_from_slice(&[1, 2, 3, 4, room + 0x3ff0, 6, 7, 8]);
            (c.rip, c.xmm[3], c.high[3]) = (0x1234, 5, 6);
            let before = c.clone();
            let m = mask();
            let a = Action { handler: 0x5678, flags, restorer: 0, mask: 0 };
            enter(&mut c, libc::SIGUSR1, &[libc::SIGUSR1 as u64; 16], &a, m, room + 0x3ff0, (0, 0));
            let sp = c.gpr[4];
            assert_eq!(((sp + 4) % 16, c.rip, get::<u32>(sp + 4), c.gpr[0]), (0, 0x5678, libc::SIGUSR1 as u32, libc::SIGUSR1 as u64));
            assert_eq!((c.gpr[2] != 0, get::<u8>(get::<u32>(sp) as u64)), (flags != 0, if flags != 0 { 0xb8 } else { 0x58 }));
            (c.xmm[3], c.high[3], c.gpr[3]) = (0, 0, 0);
            c.gpr[4] = sp + if flags != 0 { 4 } else { 8 };
            sigreturn(&mut c, flags != 0);
            assert_eq!((c.gpr, c.rip, c.xmm, c.high, c.seg, c.rflags(), mask()), (before.gpr, before.rip, before.xmm, before.high, before.seg, before.rflags(), m));
        }
    }
}
