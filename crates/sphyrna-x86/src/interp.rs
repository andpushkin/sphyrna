use crate::numbers::{mask, sext};
use crate::{Cpu, C, N, V, Z};
use iced_x86::{Code, CodeSize, ConditionCode, Instruction, Mnemonic, OpKind, Register};
use crate::sys::Fault;
use std::sync::atomic::{fence, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering::SeqCst};

/// Why an instruction did not simply finish. `rip` is after a system call and
/// at the instruction for everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trap {
    Syscall,
    Breakpoint,
    Undefined,
    Divide,
    Privileged,
    /// A gap in this program, not a fault of the guest.
    Unsupported,
    /// Any other exception of the processor.
    Fault(crate::sys::Fault),
}

// For a Linux process, guest memory is host memory at the same address, so a bad guest pointer
// faults on the host, and the signal handler deals with it. In a whole machine, `sys::step` has
// made sure that the access is allowed, and here it only has to be found.
pub(crate) fn load(c: &Cpu, a: u64, size: usize) -> u64 {
    let a = match &c.sys { None => a, Some(s) => match s.host(a, size, false) { Some(a) => a, None => return s.load(a, size) } };
    let v = unsafe {
        match size {
            1 => (a as *const u8).read_volatile() as u64,
            2 => (a as *const u16).read_unaligned() as u64,
            4 => (a as *const u32).read_unaligned() as u64,
            _ => (a as *const u64).read_unaligned(),
        }
    };
    if c.ordered != 0 { fence(SeqCst) }
    v
}
pub(crate) fn store(c: &Cpu, a: u64, size: usize, v: u64) {
    let a = match &c.sys { None => a, Some(s) => match s.host(a, size, true) { Some(a) => a, None => return s.store(a, size, v) } };
    if c.ordered != 0 { fence(SeqCst) }
    unsafe {
        match size {
            1 => (a as *mut u8).write_volatile(v as u8),
            2 => (a as *mut u16).write_unaligned(v as u16),
            4 => (a as *mut u32).write_unaligned(v as u32),
            _ => (a as *mut u64).write_unaligned(v),
        }
    }
}

pub(crate) fn reg(c: &Cpu, r: Register) -> u64 {
    match r {
        Register::None => 0,
        Register::AH | Register::CH | Register::DH | Register::BH =>
            c.gpr[r as usize - Register::AH as usize] >> 8 & 0xff,
        Register::FS => c.fs,
        Register::GS => c.gs,
        _ if r.is_gpr() => c.gpr[r.full_register().number()] & mask(r.size()),
        _ => 0,
    }
}
pub(crate) fn set_reg(c: &mut Cpu, r: Register, v: u64) {
    if let Register::AH | Register::CH | Register::DH | Register::BH = r {
        let g = &mut c.gpr[r as usize - Register::AH as usize];
        *g = *g & !0xff00 | (v & 0xff) << 8;
        return;
    }
    let g = &mut c.gpr[r.full_register().number()];
    *g = match r.size() {
        8 => v,
        4 => v & 0xffff_ffff,
        s => *g & !mask(s) | v & mask(s),
    };
}

/// Is it an instruction of 32-bit code? Then the stack pointer and all addresses have 32 bits.
pub fn narrow(i: &Instruction) -> bool { i.code_size() != CodeSize::Code64 }
/// What the decoder has to be told about such code.
pub fn decoder_bits(i: &Instruction) -> u32 { match i.code_size() { CodeSize::Code16 => 16, CodeSize::Code32 => 32, _ => 64 } }

pub(crate) fn address(c: &Cpu, i: &Instruction) -> u64 {
    let a = offset(c, i);
    if narrow(i) { a.wrapping_add(c.base(i.memory_segment())) & 0xffff_ffff }
    else { match i.memory_segment() { Register::FS => a.wrapping_add(c.fs), Register::GS => a.wrapping_add(c.gs), _ => a } }
}
/// The address in its segment.
pub(crate) fn offset(c: &Cpu, i: &Instruction) -> u64 {
    let base = i.memory_base();
    let a = if base == Register::RIP || base == Register::EIP {
        i.memory_displacement64()
    } else {
        reg(c, base)
            .wrapping_add(reg(c, i.memory_index()).wrapping_mul(i.memory_index_scale() as u64))
            .wrapping_add(i.memory_displacement64())
    };
    let short = base.size() == 4 && base != Register::None
        || i.memory_index().size() == 4 && i.memory_index() != Register::None
        || base == Register::None && i.memory_index() == Register::None && i.memory_displ_size() == 4;
    if narrow(i) {
        let half = base.size() == 2 || i.memory_index().size() == 2 || base == Register::None && i.memory_index() == Register::None && i.memory_displ_size() == 2;
        return a & if half { 0xffff } else { 0xffff_ffff };
    }
    if short && !(base == Register::None && i.memory_index() == Register::None) { a & 0xffff_ffff } else { a }
}

pub(crate) fn op_size(i: &Instruction, n: u32) -> usize {
    match i.op_kind(n) {
        OpKind::Register => i.op_register(n).size(),
        OpKind::Memory => i.memory_size().size(),
        _ => 8,
    }
}
fn get(c: &Cpu, i: &Instruction, n: u32) -> u64 {
    match i.op_kind(n) {
        OpKind::Register => reg(c, i.op_register(n)),
        OpKind::Memory => load(c, address(c, i), i.memory_size().size()),
        _ => i.immediate(n),
    }
}
fn put(c: &mut Cpu, i: &Instruction, n: u32, v: u64) {
    match i.op_kind(n) {
        OpKind::Register => set_reg(c, i.op_register(n), v),
        _ => store(c, address(c, i), i.memory_size().size(), v),
    }
}

fn set_result(c: &mut Cpu, r: u64, size: usize) {
    c.set_flag(Z, r & mask(size) == 0);
    c.set_flag(N, sext(r, size) < 0);
    c.pf = r & 0xff;
}
fn add(c: &mut Cpu, a: u64, b: u64, carry: u64, size: usize) -> u64 {
    let (a, b) = (a & mask(size), b & mask(size));
    let wide = a as u128 + b as u128 + carry as u128;
    let r = wide as u64 & mask(size);
    set_result(c, r, size);
    c.set_flag(C, wide >> (size * 8) != 0);
    c.set_flag(V, sext((a ^ r) & (b ^ r), size) < 0);
    c.af = (a ^ b ^ r) & 0x10;
    r
}
fn sub(c: &mut Cpu, a: u64, b: u64, borrow: u64, size: usize) -> u64 {
    let (a, b) = (a & mask(size), b & mask(size));
    let r = a.wrapping_sub(b).wrapping_sub(borrow) & mask(size);
    set_result(c, r, size);
    c.set_flag(C, (a as u128) < b as u128 + borrow as u128);
    c.set_flag(V, sext((a ^ b) & (a ^ r), size) < 0);
    c.af = (a ^ b ^ r) & 0x10;
    r
}
fn logic(c: &mut Cpu, r: u64, size: usize) -> u64 {
    set_result(c, r, size);
    c.set_flag(C, false);
    c.set_flag(V, false);
    c.af = 0;
    r & mask(size)
}

pub fn cond(c: &Cpu, cc: ConditionCode) -> bool {
    use ConditionCode::*;
    match cc {
        None => true,
        o => c.of(),
        no => !c.of(),
        b => c.cf(),
        ae => !c.cf(),
        e => c.zf(),
        ne => !c.zf(),
        be => c.cf() || c.zf(),
        a => !c.cf() && !c.zf(),
        s => c.sf(),
        ns => !c.sf(),
        p => c.parity(),
        np => !c.parity(),
        l => c.sf() != c.of(),
        ge => c.sf() == c.of(),
        le => c.zf() || c.sf() != c.of(),
        g => !c.zf() && c.sf() == c.of(),
    }
}

fn shift(c: &mut Cpu, m: Mnemonic, a: u64, count: u64, size: usize) -> u64 {
    let bits = size as u64 * 8;
    let n = count & if size == 8 { 63 } else { 31 };
    let a = a & mask(size);
    if n == 0 { return a }
    let top = |v: u64| v >> (bits - 1) & 1 != 0;
    match m {
        Mnemonic::Shl | Mnemonic::Sal => {
            let r = if n < bits { a << n } else { 0 } & mask(size);
            set_result(c, r, size);
            let cf = n <= bits && a >> (bits - n) & 1 != 0;
            c.set_flag(C, cf);
            c.set_flag(V, top(r) != cf);
            c.af = 0;
            r
        }
        Mnemonic::Shr => {
            let r = if n < bits { a >> n } else { 0 };
            set_result(c, r, size);
            c.set_flag(C, n <= bits && a >> (n - 1) & 1 != 0);
            c.set_flag(V, top(a));
            c.af = 0;
            r
        }
        Mnemonic::Sar => {
            let s = sext(a, size);
            let r = (s >> n.min(63)) as u64 & mask(size);
            set_result(c, r, size);
            c.set_flag(C, s >> (n - 1).min(63) & 1 != 0);
            c.set_flag(V, false);
            c.af = 0;
            r
        }
        Mnemonic::Rol | Mnemonic::Ror => {
            let left = if m == Mnemonic::Rol { n % bits } else { (bits - n % bits) % bits };
            let r = if left == 0 { a } else { (a << left | a >> (bits - left)) & mask(size) };
            if m == Mnemonic::Rol {
                c.set_flag(C, r & 1 != 0);
                c.set_flag(V, top(r) != (r & 1 != 0));
            } else {
                c.set_flag(C, top(r));
                c.set_flag(V, top(r) != top(r << 1));
            }
            r
        }
        _ => {
            // RCL and RCR rotate through the carry: one bit at a time is enough here.
            let n = n % (bits + 1);
            let mut r = a;
            for _ in 0..n {
                let cf = c.cf();
                if m == Mnemonic::Rcl {
                    c.set_flag(C, top(r));
                    r = (r << 1 | cf as u64) & mask(size);
                } else {
                    c.set_flag(C, r & 1 != 0);
                    r = r >> 1 | (cf as u64) << (bits - 1);
                }
            }
            if n != 0 {
                let of = if m == Mnemonic::Rcl { top(r) != c.cf() } else { top(r) != top(r << 1) };
                c.set_flag(V, of);
            }
            r
        }
    }
}

/// Read, change and write memory as one step, for `lock` and `xchg`.
/// Unaligned locked accesses are not atomic; arm64 has no way to do them.
fn locked(c: &mut Cpu, a: u64, size: usize, mut f: impl FnMut(&mut Cpu, u64) -> u64) -> u64 {
    let place = match &c.sys { None => Some(a), Some(s) => s.host(a, size, true) };
    let Some(place) = place.filter(|a| a & (size as u64 - 1) == 0) else {
        // A page with code is not in the TLB for writing, and is changed by its physical address.
        let there = c.sys.as_ref().filter(|_| a & (size as u64 - 1) == 0).and_then(|s| Some((s.ram_at(a, true)?, s.ram.clone())));
        if let Some((at, ram)) = there {
            let old = match size {
                1 => ram.update(at, |v: u8| f(c, v as u64) as u8).map(u64::from),
                2 => ram.update(at, |v: u16| f(c, v as u64) as u16).map(u64::from),
                4 => ram.update(at, |v: u32| f(c, v as u64) as u32).map(u64::from),
                _ => ram.update(at, |v: u64| f(c, v)),
            };
            if let Some(old) = old { return old }
        }
        fence(SeqCst);
        let old = load(c, a, size);
        let new = f(c, old);
        store(c, a, size, new);
        fence(SeqCst);
        return old;
    };
    macro_rules! go { ($t:ty, $p:ty) => { unsafe {
        let p = &*(place as *const $t);
        let mut old = p.load(SeqCst);
        loop {
            let new = f(c, old as u64) as $p;
            match p.compare_exchange(old, new, SeqCst, SeqCst) { Ok(_) => break old as u64, Err(v) => old = v }
        }
    } } }
    match size {
        1 => go!(AtomicU8, u8),
        2 => go!(AtomicU16, u16),
        4 => go!(AtomicU32, u32),
        _ => go!(AtomicU64, u64),
    }
}

/// `op0 = f(op0)`, atomic if locked. Gives back the old value.
fn modify(c: &mut Cpu, i: &Instruction, mut f: impl FnMut(&mut Cpu, u64) -> u64) -> u64 {
    if i.op0_kind() == OpKind::Memory {
        let (a, size) = (address(c, i), i.memory_size().size());
        if i.has_lock_prefix() || i.mnemonic() == Mnemonic::Xchg { return locked(c, a, size, f) }
        let old = load(c, a, size);
        let new = f(c, old);
        store(c, a, size, new);
        old
    } else {
        let old = get(c, i, 0);
        let new = f(c, old);
        put(c, i, 0, new);
        old
    }
}

/// How much a near call or return, `enter` or `leave` puts on the stack or takes off it, without what `ret n` adds.
pub(crate) fn stack_size(i: &Instruction) -> usize {
    use Code::*;
    match i.code() {
        Call_rel16 | Call_rm16 | Retnw | Retnw_imm16 | Leavew | Enterw_imm16_imm8 => 2,
        _ => if narrow(i) { 4 } else { 8 },
    }
}
pub(crate) fn push(c: &mut Cpu, i: &Instruction, size: usize, v: u64) {
    let at = c.gpr[4].wrapping_sub(size as u64);
    store(c, c.stack_at(i, at), size, v);
    c.set_sp(i, at)
}
pub(crate) fn pop(c: &mut Cpu, i: &Instruction, size: usize) -> u64 {
    let v = load(c, c.stack_at(i, c.gpr[4]), size);
    c.set_sp(i, c.gpr[4].wrapping_add(size as u64));
    v
}

fn string(c: &mut Cpu, i: &Instruction, m: Mnemonic, size: usize) { while string_one(c, i, m, size) {} }
/// One element of a string instruction. Says whether there is more to do.
pub(crate) fn string_one(c: &mut Cpu, i: &Instruction, m: Mnemonic, size: usize) -> bool {
    use Mnemonic::*;
    let step = if c.df & 1 != 0 { (size as u64).wrapping_neg() } else { size as u64 };
    let rep = i.has_rep_prefix() || i.has_repne_prefix();
    let w = string_mask(i);
    // The registers that take part have 64, 32 or 16 bits. The upper half goes with 32, and the rest stays with 16.
    let keep = if w == 0xffff { !w } else { 0 };
    {
        if rep && c.gpr[1] & w == 0 { return false }
        let (si, di) = (c.gpr[6] & w, c.gpr[7] & w);
        let (from, to) = string_at(c, i, si, di);
        match m {
            Movsb => { let v = load(c, from, size); store(c, to, size, v) }
            Stosb => store(c, to, size, c.gpr[0]),
            Lodsb => { let v = load(c, from, size); set_reg(c, [Register::AL, Register::AX, Register::EAX, Register::RAX][size.trailing_zeros() as usize], v) }
            Scasb => { let v = load(c, to, size); sub(c, c.gpr[0], v, 0, size); }
            _ => { let (a, b) = (load(c, from, size), load(c, to, size)); sub(c, a, b, 0, size); }
        }
        if m != Stosb && m != Scasb { c.gpr[6] = c.gpr[6] & keep | si.wrapping_add(step) & w }
        if m != Lodsb { c.gpr[7] = c.gpr[7] & keep | di.wrapping_add(step) & w }
        if !rep { return false }
        c.gpr[1] = c.gpr[1] & keep | (c.gpr[1] & w) - 1;
        c.gpr[1] & w != 0 && !(matches!(m, Scasb | Cmpsb) && c.zf() != i.has_rep_prefix())
    }
}
/// The addresses for RSI and RDI: the first is in DS, if there is no prefix, and the second in ES.
pub(crate) fn string_at(c: &Cpu, i: &Instruction, si: u64, di: u64) -> (u64, u64) {
    let m = if narrow(i) { 0xffff_ffff } else { u64::MAX };
    (si.wrapping_add(c.base(i.memory_segment())) & m, di.wrapping_add(c.base(Register::ES)) & m)
}
/// The bits of RSI, RDI and RCX that a string instruction uses.
pub(crate) fn string_mask(i: &Instruction) -> u64 {
    (0..i.op_count()).map(|n| match i.op_kind(n) {
        OpKind::MemorySegESI | OpKind::MemoryESEDI => 0xffff_ffff,
        OpKind::MemorySegSI | OpKind::MemoryESDI => 0xffff,
        _ => u64::MAX,
    }).fold(u64::MAX, |a, b| a & b)
}
/// What kind of string instruction it is, by its byte form, and the size of an element.
pub(crate) fn string_kind(i: &Instruction) -> Option<(Mnemonic, usize)> {
    use Mnemonic::*;
    Some(match i.mnemonic() {
        Movsb => (Movsb, 1), Movsw => (Movsb, 2), Movsq => (Movsb, 8),
        Movsd if i.code() == Code::Movsd_m32_m32 => (Movsb, 4),
        Stosb => (Stosb, 1), Stosw => (Stosb, 2), Stosd => (Stosb, 4), Stosq => (Stosb, 8),
        Lodsb => (Lodsb, 1), Lodsw => (Lodsb, 2), Lodsd => (Lodsb, 4), Lodsq => (Lodsb, 8),
        Scasb => (Scasb, 1), Scasw => (Scasb, 2), Scasd => (Scasb, 4), Scasq => (Scasb, 8),
        Cmpsb => (Cmpsb, 1), Cmpsw => (Cmpsb, 2), Cmpsq => (Cmpsb, 8),
        Cmpsd if i.code() == Code::Cmpsd_m32_m32 => (Cmpsb, 4),
        _ => return None,
    })
}

static LEVEL: AtomicU8 = AtomicU8::new(3);
/// Offer the guest no more than x86-64-v1, v2 or v3.
pub fn limit(level: u8) { LEVEL.store(level.clamp(1, 3), SeqCst) }
pub fn level() -> u8 { LEVEL.load(std::sync::atomic::Ordering::Relaxed) }
const fn bits(b: &[u32]) -> u32 { let (mut r, mut k) = (0, 0); while k < b.len() { r |= 1 << b[k]; k += 1 } r }

/// An Intel processor: a Haswell, unless `limit` asks for less.
pub fn cpuid(leaf: u32, sub: u32) -> [u32; 4] {
    let v = level();
    // SSE3, PCLMULQDQ, SSSE3, SSE4.1, SSE4.2, POPCNT, AES.
    const V2: u32 = bits(&[0, 1, 9, 19, 20, 23, 25]);
    // FMA, MOVBE, XSAVE, OSXSAVE, AVX, F16C.
    const V3: u32 = bits(&[12, 22, 26, 27, 28, 29]);
    match leaf {
        0 => [if v > 2 { 13 } else { 7 }, 0x756e_6547, 0x6c65_746e, 0x4965_6e69], // GenuineIntel
        1 => [[0x0006_0f01, 0x0002_06c2, 0x0003_06c3][v as usize - 1], 0x0001_0800,
            1 << 13 | if v > 1 { V2 } else { 0 } | if v > 2 { V3 } else { 0 }, 0x0780_8111 | 1 << 13 | 1 << 19],
        2 => [0x0000_ff01, 0, 0, 0],
        // L1d 32K, L1i 32K, L2 1M, L3 4M: 64-byte lines.
        4 => match sub {
            0 => [0x121, 7 << 22 | 63, 63, 0],
            1 => [0x122, 7 << 22 | 63, 63, 0],
            2 => [0x143, 15 << 22 | 63, 1023, 0],
            3 => [0x163, 15 << 22 | 63, 4095, 0],
            _ => [0; 4],
        },
        // BMI1, AVX2, BMI2, fast `rep movsb`.
        7 if v > 2 && sub == 0 => [0, bits(&[3, 5, 8, 9]), 0, 0],
        13 if v > 2 => match sub {
            0 => [7, crate::XSAVE_SIZE as u32, crate::XSAVE_SIZE as u32, 0],
            1 => [3, crate::XSAVE_SIZE as u32, 0, 0],
            2 => [256, 576, 0, 0],
            _ => [0; 4],
        },
        0x8000_0000 => [0x8000_0008, 0, 0, 0],
        0x8000_0001 => [0, 0, 1 | if v > 2 { 1 << 5 } else { 0 }, 1 << 11 | 1 << 20 | 1 << 29],
        0x8000_0002 => [u32::from_le_bytes(*b"sphy"), u32::from_le_bytes(*b"rna\0"), 0, 0],
        0x8000_0008 => [0x3030, 0, 0, 0],
        _ => [0; 4],
    }
}

fn deposit(v: u64, mut mask: u64) -> u64 {
    let (mut r, mut k) = (0, 0);
    while mask != 0 { if v >> k & 1 != 0 { r |= mask & mask.wrapping_neg() } mask &= mask - 1; k += 1 }
    r
}
fn extract(v: u64, mut mask: u64) -> u64 {
    let (mut r, mut k) = (0, 0);
    while mask != 0 { r |= (v >> mask.trailing_zeros() & 1) << k; mask &= mask - 1; k += 1 }
    r
}
/// Those with the VEX encoding for general registers. False for the rest.
fn bmi(c: &mut Cpu, i: &Instruction, m: Mnemonic, size: usize) -> bool {
    use Mnemonic::*;
    let bits = size as u64 * 8;
    let r = match m {
        Andn => !get(c, i, 1) & get(c, i, 2),
        Blsi => { let v = get(c, i, 1); v & v.wrapping_neg() }
        Blsr => { let v = get(c, i, 1); v & v.wrapping_sub(1) }
        Blsmsk => { let v = get(c, i, 1); v ^ v.wrapping_sub(1) }
        Bextr => {
            let (v, k) = (get(c, i, 1), get(c, i, 2));
            let (from, n) = (k & 0xff, k >> 8 & 0xff);
            let v = if from < 64 { v >> from } else { 0 };
            if n < 64 { v & (1 << n) - 1 } else { v }
        }
        Bzhi => { let (v, n) = (get(c, i, 1), get(c, i, 2) & 0xff); if n < bits { v & (1 << n) - 1 } else { v } }
        Pdep => deposit(get(c, i, 1), get(c, i, 2)),
        Pext => extract(get(c, i, 1), get(c, i, 2)),
        Rorx => { let v = get(c, i, 1); let n = i.immediate(2) as u32; if size == 8 { v.rotate_right(n & 63) } else { (v as u32).rotate_right(n & 31) as u64 } }
        Shlx => get(c, i, 1) << (get(c, i, 2) & (bits - 1)),
        Shrx => get(c, i, 1) >> (get(c, i, 2) & (bits - 1)),
        Sarx => (sext(get(c, i, 1), size) >> (get(c, i, 2) & (bits - 1))) as u64,
        Mulx => {
            let r = (c.gpr[2] & mask(size)) as u128 * get(c, i, 2) as u128;
            // The low half first: both may name the same register.
            put(c, i, 1, r as u64);
            (r >> bits) as u64
        }
        _ => return false,
    };
    let from = if m == Andn { 0 } else { get(c, i, 1) };
    let last = if m == Bzhi { get(c, i, 2) & 0xff } else { 0 };
    put(c, i, 0, r);
    if matches!(m, Andn | Blsi | Blsr | Blsmsk | Bextr | Bzhi) {
        set_result(c, r, size);
        c.af = 0;
        c.set_flag(V, false);
        c.set_flag(C, match m { Blsi => from != 0, Blsr | Blsmsk => from == 0, Bzhi => last >= bits, _ => false });
    }
    true
}

/// Run one instruction. `i` was decoded at `c.rip`.
pub fn step(c: &mut Cpu, i: &Instruction) -> Result<(), Trap> {
    use Mnemonic::*;
    let next = i.next_ip();
    let m = i.mnemonic();
    let size = if i.op_count() > 0 { op_size(i, 0) } else { 0 };
    if crate::simd::is_vex(i) {
        if !bmi(c, i, m, size) { crate::simd::vex(c, i)? }
        c.rip = next;
        return Ok(());
    }
    if narrow(i) && c.sys.is_none() {
        // In a machine, `sys::step` has done this.
        if let Some(r) = crate::segments::step(c, i) { return r.map_err(Trap::Fault) }
        if !c.flat { crate::segments::probe(c, i).map_err(Trap::Fault)? }
    }
    if let Some((m, s)) = string_kind(i) {
        string(c, i, m, s);
        c.rip = next;
        return Ok(());
    }
    match m {
        Nop | Endbr64 | Endbr32 | Pause | Rdsspd | Rdsspq | Prefetchnta | Prefetcht0 | Prefetcht1 | Prefetcht2 | Prefetchw | Prefetch => {}
        Lfence | Mfence | Sfence => fence(SeqCst),
        Mov | Movnti => { let v = get(c, i, 1); put(c, i, 0, v) }
        Movzx => { let v = get(c, i, 1); put(c, i, 0, v) }
        Movsx | Movsxd => { let v = sext(get(c, i, 1), op_size(i, 1)); put(c, i, 0, v as u64) }
        Lea => {
            // The segment does not take part.
            let a = offset(c, i);
            put(c, i, 0, a)
        }
        Push => {
            let v = get(c, i, 0);
            push(c, i, -i.stack_pointer_increment() as usize, v)
        }
        Pop => {
            let v = pop(c, i, i.stack_pointer_increment() as usize);
            put(c, i, 0, v)
        }
        // All eight, with the stack pointer from before. It is not read back.
        Pushad | Pusha => { let (old, n) = (c.gpr, if m == Pusha { 2 } else { 4 }); for v in &old[..8] { push(c, i, n, *v) } }
        Popad => for k in (0..8).rev() { let v = pop(c, i, 4); if k != 4 { c.gpr[k] = v } },
        Popa => for k in (0..8).rev() { let v = pop(c, i, 2); if k != 4 { set_reg(c, Register::AX + k as u32, v) } },
        // Arithmetic with decimal digits, which 64-bit code does not have.
        Daa | Das => {
            let (al, cf) = (c.gpr[0] & 0xff, c.cf());
            let (low, high) = (al & 15 > 9 || c.af & 0x10 != 0, al > 0x99 || cf);
            let by = if low { 6 } else { 0 } + if high { 0x60 } else { 0 };
            let r = if m == Daa { al + by } else { al.wrapping_sub(by) };
            set_reg(c, Register::AL, r);
            set_result(c, r, 1);
            c.af = (low as u64) << 4;
            c.set_flag(C, high || m == Das && low && al < 6);
        }
        Aaa | Aas => {
            let over = c.gpr[0] & 15 > 9 || c.af & 0x10 != 0;
            let ax = c.gpr[0];
            let ax = match (over, m) { (false, _) => ax, (_, Aaa) => ax.wrapping_add(0x106), _ => ax.wrapping_sub(6).wrapping_sub(0x100) };
            set_reg(c, Register::AX, ax & 0xff0f);
            c.af = (over as u64) << 4;
            c.set_flag(C, over);
        }
        Aam => {
            let (al, by) = (c.gpr[0] & 0xff, i.immediate8() as u64);
            if by == 0 { return Err(Trap::Divide) }
            set_reg(c, Register::AX, al / by << 8 | al % by);
            logic(c, al % by, 1);
        }
        Aad => {
            let r = (c.gpr[0] & 0xff) + (c.gpr[0] >> 8 & 0xff) * i.immediate8() as u64 & 0xff;
            set_reg(c, Register::AX, r);
            logic(c, r, 1);
        }
        Add => { let b = get(c, i, 1); modify(c, i, |c, a| add(c, a, b, 0, size)); }
        Adc => { let b = get(c, i, 1); let cf = c.cf() as u64; modify(c, i, |c, a| add(c, a, b, cf, size)); }
        Sub => { let b = get(c, i, 1); modify(c, i, |c, a| sub(c, a, b, 0, size)); }
        Sbb => { let b = get(c, i, 1); let cf = c.cf() as u64; modify(c, i, |c, a| sub(c, a, b, cf, size)); }
        And => { let b = get(c, i, 1); modify(c, i, |c, a| logic(c, a & b, size)); }
        Or => { let b = get(c, i, 1); modify(c, i, |c, a| logic(c, a | b, size)); }
        Xor => { let b = get(c, i, 1); modify(c, i, |c, a| logic(c, a ^ b, size)); }
        Cmp => { let (a, b) = (get(c, i, 0), get(c, i, 1)); sub(c, a, b, 0, size); }
        Test => { let (a, b) = (get(c, i, 0), get(c, i, 1)); logic(c, a & b, size); }
        Inc | Dec => {
            let cf = c.cf();
            modify(c, i, |c, a| if m == Inc { add(c, a, 1, 0, size) } else { sub(c, a, 1, 0, size) });
            c.set_flag(C, cf);
        }
        Neg => { modify(c, i, |c, a| sub(c, 0, a, 0, size)); }
        Not => { modify(c, i, |_, a| !a & mask(size)); }
        Shl | Sal | Shr | Sar | Rol | Ror | Rcl | Rcr => {
            let n = get(c, i, 1);
            modify(c, i, |c, a| shift(c, m, a, n, size));
        }
        Shld | Shrd => {
            let bits = size as u32 * 8;
            let n = get(c, i, 2) as u32 & if size == 8 { 63 } else { 31 };
            let b = get(c, i, 1);
            if n != 0 && n <= bits {
                modify(c, i, |c, a| {
                    let (r, cf) = if m == Shld {
                        (a << (n - 1) << 1 | b >> (bits - n), a >> (bits - n) & 1)
                    } else {
                        (a >> (n - 1) >> 1 | if n == bits { b } else { b << (bits - n) }, a >> (n - 1) & 1)
                    };
                    let r = r & mask(size);
                    set_result(c, r, size);
                    c.set_flag(C, cf != 0);
                    c.set_flag(V, sext(r ^ a, size) < 0);
                    c.af = 0;
                    r
                });
            } else if size == 4 && i.op0_kind() == OpKind::Register {
                let v = get(c, i, 0);
                put(c, i, 0, v)
            }
        }
        Mul => {
            let (a, b) = (c.gpr[0] & mask(size), get(c, i, 0));
            let r = a as u128 * b as u128;
            wide_result(c, r, size);
            let over = r >> (size * 8) != 0;
            set_mul_flags(c, r as u64, over, size);
        }
        Imul if i.op_count() == 1 => {
            let r = sext(c.gpr[0], size) as i128 * sext(get(c, i, 0), size) as i128;
            wide_result(c, r as u128, size);
            set_mul_flags(c, r as u64, r != sext(r as u64, size) as i128, size);
        }
        Imul => {
            let (x, y) = if i.op_count() == 2 { (0, 1) } else { (1, 2) };
            let r = sext(get(c, i, x), size) as i128 * sext(get(c, i, y), size) as i128;
            put(c, i, 0, r as u64);
            set_mul_flags(c, r as u64, r != sext(r as u64, size) as i128, size);
        }
        Div | Idiv => {
            let d = get(c, i, 0);
            let bits = size * 8;
            let n = if size == 1 { c.gpr[0] as u128 & 0xffff } else {
                ((c.gpr[2] & mask(size)) as u128) << bits | (c.gpr[0] & mask(size)) as u128
            };
            if d == 0 { return Err(Trap::Divide) }
            let (q, r) = if m == Div {
                let (q, r) = (n / d as u128, n % d as u128);
                if q >> bits != 0 { return Err(Trap::Divide) }
                (q as u64, r as u64)
            } else {
                let s = 128 - 2 * bits as u32;
                let n = ((n << s) as i128) >> s;
                let d = sext(d, size) as i128;
                let q = n.checked_div(d).ok_or(Trap::Divide)?;
                if q != sext(q as u64, size) as i128 { return Err(Trap::Divide) }
                (q as u64, (n % d) as u64)
            };
            if size == 1 { set_reg(c, Register::AX, (r & 0xff) << 8 | q & 0xff) } else {
                set_reg(c, sized(0, size), q);
                set_reg(c, sized(2, size), r);
            }
        }
        Cbw => set_reg(c, Register::AX, c.gpr[0] as i8 as u64),
        Cwde => set_reg(c, Register::EAX, c.gpr[0] as i16 as u64),
        Cdqe => c.gpr[0] = c.gpr[0] as i32 as u64,
        Cwd => set_reg(c, Register::DX, ((c.gpr[0] as i16) >> 15) as u64),
        Cdq => set_reg(c, Register::EDX, ((c.gpr[0] as i32) >> 31) as u64),
        Cqo => c.gpr[2] = ((c.gpr[0] as i64) >> 63) as u64,
        Bswap => { let v = get(c, i, 0); put(c, i, 0, if size == 8 { v.swap_bytes() } else { (v as u32).swap_bytes() as u64 }) }
        Xchg => {
            // The register operand is read before it is written.
            let b = get(c, i, 1);
            let a = modify(c, i, |_, _| b);
            put(c, i, 1, a)
        }
        Xadd => {
            let b = get(c, i, 1);
            let a = modify(c, i, |c, a| add(c, a, b, 0, size));
            if i.op1_register() != i.op0_register() || i.op0_kind() == OpKind::Memory { put(c, i, 1, a) }
        }
        Cmpxchg => {
            let b = get(c, i, 1);
            let expected = c.gpr[0] & mask(size);
            // A 32-bit register is left whole, with its upper half, if the comparison fails.
            let a = if i.op0_kind() == OpKind::Register {
                let a = get(c, i, 0);
                if a == expected { put(c, i, 0, b) }
                a
            } else { modify(c, i, |_, a| if a == expected { b } else { a }) };
            sub(c, expected, a, 0, size);
            if a != expected { set_reg(c, sized(0, size), a) }
        }
        Cmpxchg8b | Cmpxchg16b => {
            let half = size / 2;
            let a = address(c, i);
            let ok = if half == 4 {
                let want = c.gpr[2] << 32 | c.gpr[0] & 0xffff_ffff;
                let new = c.gpr[1] << 32 | c.gpr[3] & 0xffff_ffff;
                let old = locked(c, a, 8, |_, v| if v == want { new } else { v });
                if old != want {
                    set_reg(c, Register::EAX, old);
                    set_reg(c, Register::EDX, old >> 32);
                }
                old == want
            } else {
                if a & 15 != 0 { return Err(Trap::Privileged) }
                let place = match &c.sys { None => Some(a), Some(s) => s.host(a, 16, true) };
                // A page with code is not in the TLB for writing.
                let there = || { let s = c.sys.as_ref()?; let at = s.ram_at(a, true)?; Some((s, at, s.ram.host(at, 16)?)) };
                let (lo, hi, ok) = if let Some(a) = place { cas16(a, c.gpr[0], c.gpr[2], c.gpr[3], c.gpr[1]) } else if let Some((s, at, host)) = there() {
                    let r = cas16(host as u64, c.gpr[0], c.gpr[2], c.gpr[3], c.gpr[1]);
                    if r.2 { s.ram.wrote(at, 16) }
                    r
                } else {
                    // What is no memory.
                    let (lo, hi) = (load(c, a, 8), load(c, a.wrapping_add(8), 8));
                    let ok = (lo, hi) == (c.gpr[0], c.gpr[2]);
                    if ok { store(c, a, 8, c.gpr[3]); store(c, a.wrapping_add(8), 8, c.gpr[1]) }
                    (lo, hi, ok)
                };
                if !ok { (c.gpr[0], c.gpr[2]) = (lo, hi) }
                ok
            };
            c.set_flag(Z, ok);
        }
        Bt | Bts | Btr | Btc => {
            let bits = size as u64 * 8;
            let n = get(c, i, 1);
            let flip = move |a: u64| {
                let b = 1u64 << (n & (bits - 1));
                match m { Bts => a | b, Btr => a & !b, Btc => a ^ b, _ => a }
            };
            let old = if i.op0_kind() == OpKind::Memory {
                // A register can point far outside the operand.
                let far = if i.op1_kind() == OpKind::Register { sext(n, size) >> bits.trailing_zeros() } else { 0 };
                let a = address(c, i).wrapping_add((far * size as i64) as u64);
                if m == Bt { load(c, a, size) }
                else if i.has_lock_prefix() { locked(c, a, size, |_, v| flip(v)) }
                else { let v = load(c, a, size); store(c, a, size, flip(v)); v }
            } else {
                let v = get(c, i, 0);
                if m != Bt { put(c, i, 0, flip(v)) }
                v
            };
            c.set_flag(C, old >> (n & (bits - 1)) & 1 != 0);
        }
        Popcnt => {
            let v = get(c, i, 1);
            put(c, i, 0, v.count_ones() as u64);
            c.nzcv = 0;
            c.set_flag(Z, v == 0);
            c.pf = 1;
            c.af = 0;
        }
        Movbe => { let v = get(c, i, 1); put(c, i, 0, v.swap_bytes() >> (64 - 8 * size)) }
        Tzcnt | Lzcnt if level() > 2 => {
            let (v, bits) = (get(c, i, 1), size as u32 * 8);
            let r = if m == Tzcnt { v.trailing_zeros().min(bits) } else { v.leading_zeros() - (64 - bits) };
            put(c, i, 0, r as u64);
            c.set_flag(C, v == 0);
            c.set_flag(Z, r == 0);
        }
        Xgetbv => {
            if c.gpr[1] as u32 > 1 { return Err(Trap::Privileged) }
            c.gpr[0] = 7;
            c.gpr[2] = 0;
        }
        // Without BMI1 in cpuid, the prefix of `tzcnt` is ignored, as on old processors.
        Bsf | Tzcnt | Bsr | Lzcnt => {
            let v = get(c, i, 1);
            c.set_flag(Z, v == 0);
            if v != 0 {
                let r = if matches!(m, Bsf | Tzcnt) { v.trailing_zeros() } else { 63 - v.leading_zeros() };
                put(c, i, 0, r as u64)
            } else if size == 4 { let v = get(c, i, 0); put(c, i, 0, v) }
        }
        Jmp => {
            c.rip = if i.is_jmp_near_indirect() { get(c, i, 0) } else { i.near_branch_target() };
            return Ok(());
        }
        Call => {
            let to = if i.is_call_near_indirect() { get(c, i, 0) } else { i.near_branch_target() };
            push(c, i, stack_size(i), next);
            c.rip = to;
            return Ok(());
        }
        Ret => {
            let to = pop(c, i, stack_size(i));
            if i.op_count() == 1 { c.set_sp(i, c.gpr[4].wrapping_add(i.immediate(0))) }
            c.rip = to;
            return Ok(());
        }
        Leave => {
            let n = stack_size(i);
            let v = load(c, c.stack_at(i, c.gpr[5]), n);
            c.set_sp(i, c.gpr[5].wrapping_add(n as u64));
            set_reg(c, sized(5, n), v)
        }
        // With room for variables, and with the addresses of the frames of outer functions if the language has some.
        Enter => {
            let n = stack_size(i);
            push(c, i, n, c.gpr[5]);
            let frame = c.gpr[4];
            let level = i.immediate8_2nd() as u64 % 32;
            for k in 1..level { let v = load(c, c.stack_at(i, c.gpr[5].wrapping_sub(k * n as u64)), n); push(c, i, n, v) }
            if level > 0 { push(c, i, n, frame) }
            set_reg(c, sized(5, n), frame);
            c.set_sp(i, c.gpr[4].wrapping_sub(i.immediate16() as u64))
        }
        Jrcxz | Jecxz | Jcxz => {
            let v = c.gpr[1] & match m { Jrcxz => u64::MAX, Jecxz => 0xffff_ffff, _ => 0xffff };
            c.rip = if v == 0 { i.near_branch_target() } else { next };
            return Ok(());
        }
        Loop | Loope | Loopne => {
            use Code::*;
            let w = match i.code() {
                Loop_rel8_16_CX | Loop_rel8_32_CX | Loope_rel8_16_CX | Loope_rel8_32_CX | Loopne_rel8_16_CX | Loopne_rel8_32_CX => 0xffff,
                Loop_rel8_16_RCX | Loop_rel8_64_RCX | Loope_rel8_16_RCX | Loope_rel8_64_RCX | Loopne_rel8_16_RCX | Loopne_rel8_64_RCX => u64::MAX,
                _ => 0xffff_ffff,
            };
            let n = c.gpr[1].wrapping_sub(1) & w;
            c.gpr[1] = if w == 0xffff { c.gpr[1] & !w | n } else { n };
            let go = n != 0 && match m { Loope => c.zf(), Loopne => !c.zf(), _ => true };
            c.rip = if go { i.near_branch_target() } else { next };
            return Ok(());
        }
        Cld => c.df = 0,
        Std => c.df = 1,
        Clc => c.set_flag(C, false),
        Stc => c.set_flag(C, true),
        Cmc => c.nzcv ^= C,
        Lahf => { let f = c.rflags() & 0xd5 | 2; set_reg(c, Register::AH, f) }
        Sahf => { let f = c.rflags() & !0xd5 | c.gpr[0] >> 8 & 0xd5; c.set_rflags(f) }
        Pushfq | Pushfd | Pushf => { let f = c.rflags(); push(c, i, -i.stack_pointer_increment() as usize, f) }
        Popfq | Popfd | Popf => { let f = pop(c, i, i.stack_pointer_increment() as usize); c.set_rflags(f) }
        // AL is all ones or zero, as the carry says. And a check of an index, which ends in an exception.
        Salc => { let v = if c.cf() { 0xff } else { 0 }; set_reg(c, Register::AL, v) }
        Bound => {
            let (a, n) = (address(c, i), size);
            let (k, low, high) = (sext(get(c, i, 0), n), sext(load(c, a, n), n), sext(load(c, a.wrapping_add(n as u64), n), n));
            if k < low || k > high { return Err(Trap::Fault(Fault { vector: 5, error: None, address: 0 })) }
        }
        Into => if c.of() { return Err(Trap::Fault(Fault { vector: 4, error: None, address: 0 })) },
        // The privilege in a selector, made no better than that of another.
        Arpl => {
            let (a, b) = (get(c, i, 0), get(c, i, 1));
            let low = a & 3 < b & 3;
            if low { put(c, i, 0, a & !3 | b & 3) }
            c.set_flag(Z, low)
        }
        // The way of a 32-bit program of Linux into the kernel.
        Int if c.sys.is_none() => {
            if !narrow(i) || i.immediate8() != 0x80 { return Err(Trap::Fault(Fault::general(i.immediate8() as u32 * 8 + 2))) }
            c.rip = next;
            return Err(Trap::Syscall)
        }
        Iret | Iretd if c.sys.is_none() => return c.iret(if m == Iret { 2 } else { 4 }, i.next_ip()).map_err(Trap::Fault),
        Cpuid => {
            let r = cpuid(c.gpr[0] as u32, c.gpr[1] as u32);
            for (g, v) in [0, 3, 1, 2].into_iter().zip(r) { c.gpr[g] = v as u64 }
        }
        Rdtsc => {
            let t = ticks();
            c.gpr[0] = t & 0xffff_ffff;
            c.gpr[2] = t >> 32;
        }
        Syscall if !narrow(i) => {
            c.rip = next;
            c.gpr[1] = next;
            c.gpr[11] = c.rflags();
            return Err(Trap::Syscall);
        }
        Int3 => return Err(Trap::Breakpoint),
        Ud2 | INVALID => return Err(Trap::Undefined),
        Hlt | Cli | Sti | In | Out => return Err(Trap::Privileged),
        // Their conditions are not those of `condition_code`.
        Fcmovb | Fcmove | Fcmovbe | Fcmovu | Fcmovnb | Fcmovne | Fcmovnbe | Fcmovnu => crate::x87::step(c, i)?,
        _ => match i.condition_code() {
            ConditionCode::None => match crate::sse::step(c, i) {
                Err(Trap::Unsupported) => crate::x87::step(c, i)?,
                r => r?,
            },
            cc => {
                let yes = cond(c, cc);
                if i.is_jcc_short_or_near() {
                    c.rip = if yes { i.near_branch_target() } else { next };
                    return Ok(());
                } else if i.op_count() == 1 { // SETcc
                    put(c, i, 0, yes as u64)
                } else {
                    // CMOVcc reads its source, and clears the upper half, in any case.
                    let (old, new) = (get(c, i, 0), get(c, i, 1));
                    put(c, i, 0, if yes { new } else { old })
                }
            }
        },
    }
    c.rip = next;
    Ok(())
}

fn sized(n: usize, size: usize) -> Register {
    let base = match size { 1 => Register::AL, 2 => Register::AX, 4 => Register::EAX, _ => Register::RAX };
    base + n as u32
}
fn wide_result(c: &mut Cpu, r: u128, size: usize) {
    if size == 1 { set_reg(c, Register::AX, r as u64) } else {
        set_reg(c, sized(0, size), r as u64);
        set_reg(c, sized(2, size), (r >> (size * 8)) as u64);
    }
}
/// SF, ZF, AF and PF are undefined after a multiplication; ZF and AF are cleared here.
fn set_mul_flags(c: &mut Cpu, r: u64, over: bool, size: usize) {
    set_result(c, r, size);
    c.set_flag(C, over);
    c.set_flag(V, over);
    c.af = 0;
}

#[cfg(target_arch = "aarch64")]
fn cas16(a: u64, lo: u64, hi: u64, new_lo: u64, new_hi: u64) -> (u64, u64, bool) {
    let (old_lo, old_hi): (u64, u64);
    unsafe {
        std::arch::asm!(".arch_extension lse", "caspal x0, x1, x2, x3, [{a}]", a = in(reg) a,
            inout("x0") lo => old_lo, inout("x1") hi => old_hi, in("x2") new_lo, in("x3") new_hi);
    }
    (old_lo, old_hi, old_lo == lo && old_hi == hi)
}
#[cfg(target_arch = "aarch64")]
fn ticks() -> u64 {
    let t: u64;
    unsafe { std::arch::asm!("mrs {t}, cntvct_el0", t = out(reg) t) }
    t
}
#[cfg(target_arch = "x86_64")]
fn cas16(a: u64, lo: u64, hi: u64, new_lo: u64, new_hi: u64) -> (u64, u64, bool) {
    let (old_lo, old_hi): (u64, u64);
    // rbx belongs to the compiler. An address in it would be lost, so it gets a register of its own.
    unsafe {
        std::arch::asm!("xchg {b}, rbx", "lock cmpxchg16b [rdi]", "mov rbx, {b}", b = inout(reg) new_lo => _,
            in("rdi") a, in("rcx") new_hi, inout("rax") lo => old_lo, inout("rdx") hi => old_hi);
    }
    (old_lo, old_hi, old_lo == lo && old_hi == hi)
}
#[cfg(target_arch = "x86_64")]
fn ticks() -> u64 { sphyrna_mem::clock::host() }

#[cfg(test)]
mod tests {
    use super::*;

    /// All pairs of bytes, and numbers of 64 bits at their edges.
    fn pairs() -> impl Iterator<Item = (u64, u64, usize)> {
        const EDGES: [u64; 8] = [0, 1, 0xf, 0x7fff_ffff, i64::MAX as u64, 1 << 63, u64::MAX - 1, u64::MAX];
        (0..65536).map(|k| (k >> 8, k & 255, 1)).chain((0..64).map(|k| (EDGES[k / 8], EDGES[k % 8], 8)))
    }
    fn signed(v: u64, size: usize) -> i128 { if size == 1 { v as i8 as i128 } else { v as i64 as i128 } }

    #[test]
    fn two_numbers_at_once() {
        #[repr(align(16))]
        struct Pair([u64; 2]);
        let mut p = Pair([1, u64::MAX]);
        let a = p.0.as_mut_ptr() as u64;
        assert_eq!(cas16(a, 1, 0, 5, 6), (1, u64::MAX, false));
        assert_eq!(cas16(a, 0, u64::MAX, 5, 6), (1, u64::MAX, false));
        assert_eq!(cas16(a, 1, u64::MAX, 5, 6), (1, u64::MAX, true));
        assert_eq!(unsafe { (a as *const [u64; 2]).read_volatile() }, [5, 6]);
    }

    #[test]
    fn sums_and_their_flags() {
        let mut c = Cpu::default();
        for (a, b, size) in pairs() { for carry in 0..2 {
            // Bits above the size do not matter.
            let dirt = if size == 1 { 0xabcd_0000 } else { 0 };
            let r = add(&mut c, a | dirt, b | dirt, carry, size);
            let exact = a as u128 + b as u128 + carry as u128;
            assert_eq!(r, exact as u64 & mask(size));
            let s = signed(a, size) + signed(b, size) + carry as i128;
            assert_eq!((c.cf(), c.of(), c.sf(), c.zf()), (exact > mask(size) as u128, s != signed(r, size), signed(r, size) < 0, r == 0), "{a:#x} + {b:#x} + {carry}");
            assert_eq!((c.af & 16 != 0, c.parity()), ((a & 15) + (b & 15) + carry > 15, (r as u8).count_ones() % 2 == 0));

            let r = sub(&mut c, a | dirt, b | dirt, carry, size);
            let s = signed(a, size) - signed(b, size) - carry as i128;
            assert_eq!(r, s as u64 & mask(size));
            assert_eq!((c.cf(), c.of(), c.sf(), c.zf()), ((a as u128) < b as u128 + carry as u128, s != signed(r, size), signed(r, size) < 0, r == 0), "{a:#x} - {b:#x} - {carry}");
            assert_eq!(c.af & 16 != 0, a & 15 < (b & 15) + carry);
        } }
    }

    /// After a comparison the conditions say what their names do.
    #[test]
    fn conditions() {
        use ConditionCode as K;
        let mut c = Cpu::default();
        for (a, b, size) in pairs() {
            sub(&mut c, a, b, 0, size);
            let (x, y) = (signed(a, size), signed(b, size));
            for (k, want) in [(K::b, a < b), (K::ae, a >= b), (K::be, a <= b), (K::a, a > b), (K::l, x < y), (K::ge, x >= y), (K::le, x <= y), (K::g, x > y), (K::e, a == b), (K::ne, a != b), (K::None, true)] {
                assert_eq!(cond(&c, k), want, "{k:?} {a:#x} {b:#x}")
            }
            for (k, not) in [(K::o, K::no), (K::s, K::ns), (K::p, K::np)] { assert_ne!(cond(&c, k), cond(&c, not)) }
        }
    }

    /// A shift by many is as many shifts by one.
    #[test]
    fn shifts() {
        use Mnemonic::*;
        for m in [Shl, Shr, Sar, Rol, Ror, Rcl, Rcr] { for a in 0..256u64 { for n in 0..64 { for carry in [false, true] {
            let mut c = Cpu { nzcv: if carry { C } else { 0 }, ..Cpu::default() };
            let r = shift(&mut c, m, a, n, 1);
            let (mut v, mut cf) = (a as u8, carry);
            for _ in 0..n & 31 {
                let (low, high) = (v & 1, v >> 7);
                (v, cf) = match m {
                    Shl => (v << 1, high != 0),
                    Shr => (v >> 1, low != 0),
                    Sar => (v >> 1 | high << 7, low != 0),
                    Rol => (v << 1 | high, high != 0),
                    Ror => (v >> 1 | low << 7, low != 0),
                    Rcl => (v << 1 | cf as u8, high != 0),
                    _ => (v >> 1 | (cf as u8) << 7, low != 0),
                }
            }
            assert_eq!((r, c.cf()), (v as u64, cf), "{m:?} {a:#x} by {n}, carry: {carry}");
            // Whether the sign changed, which has a meaning for one step only.
            if n == 1 { assert_eq!(c.of(), m != Sar && (v ^ a as u8) >> 7 != 0, "{m:?} {a:#x}") }
        } } } }
        let mut c = Cpu::default();
        assert_eq!((shift(&mut c, Shl, 1, 63, 8), shift(&mut c, Shl, 3, 64, 8), shift(&mut c, Ror, 1, 1, 4)), (1 << 63, 3, 1 << 31));
    }

    #[test]
    fn bits_moved_by_a_mask() {
        assert_eq!((deposit(0b101, 0b1101_0000), extract(0b1001_0000, 0b1101_0000)), (0b1001_0000, 0b101));
        for (v, m) in [(0x1234_5678_9abc_def0u64, 0xff00_ff00_1234_8001u64), (u64::MAX, 0), (u64::MAX, u64::MAX), (0xaaaa, 0x8000_0000_0000_0001)] {
            let n = m.count_ones();
            assert_eq!(deposit(v, m) & !m, 0);
            assert_eq!(extract(deposit(v, m), m), if n == 64 { v } else { v & ((1 << n) - 1) });
            assert_eq!(deposit(extract(v, m), m), v & m);
        }
    }

    #[test]
    fn flags_of_logic() {
        let mut c = Cpu::default();
        add(&mut c, u64::MAX, 1, 0, 8);
        assert_eq!(logic(&mut c, 0xff80, 1), 0x80);
        assert_eq!((c.cf(), c.of(), c.sf(), c.zf(), c.parity(), c.af), (false, false, true, false, false, 0));
    }
}
