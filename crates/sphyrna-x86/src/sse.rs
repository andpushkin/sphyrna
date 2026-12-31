//! SSE and SSE2. x86 differs from the host in which NaN comes out of an
//! operation, in min/max, and in what an impossible conversion gives.
use crate::interp::{address, load, op_size, reg, set_reg, store, Trap};
use crate::{Cpu, C, N, V, Z};
use iced_x86::{Instruction, Mnemonic, OpKind};
use std::mem::transmute;

pub(crate) fn load128(c: &Cpu, a: u64) -> u128 {
    load(c, a, 8) as u128 | (load(c, a.wrapping_add(8), 8) as u128) << 64
}
pub(crate) fn store128(c: &Cpu, a: u64, v: u128) {
    store(c, a, 8, v as u64);
    store(c, a.wrapping_add(8), 8, (v >> 64) as u64);
}

/// The operand as 128 bits. A smaller one in memory is extended with zeros.
pub(crate) fn get(c: &Cpu, i: &Instruction, n: u32) -> u128 {
    match i.op_kind(n) {
        OpKind::Register => {
            let r = i.op_register(n);
            if r.is_xmm() { c.xmm[r.number()] } else { reg(c, r) as u128 }
        }
        OpKind::Memory => {
            let a = address(c, i);
            match i.memory_size().size() { 16 => load128(c, a), s => load(c, a, s) as u128 }
        }
        _ => i.immediate(n) as u128,
    }
}

const NAN32: u32 = 0xffc0_0000;
const NAN64: u64 = 0xfff8_0000_0000_0000;
pub(crate) fn nan32(a: u32, b: u32, r: f32) -> u32 {
    if !r.is_nan() { r.to_bits() }
    else if f32::from_bits(a).is_nan() { a | 1 << 22 }
    else if f32::from_bits(b).is_nan() { b | 1 << 22 }
    else { NAN32 }
}
pub(crate) fn nan64(a: u64, b: u64, r: f64) -> u64 {
    if !r.is_nan() { r.to_bits() }
    else if f64::from_bits(a).is_nan() { a | 1 << 51 }
    else if f64::from_bits(b).is_nan() { b | 1 << 51 }
    else { NAN64 }
}

#[derive(Clone, Copy)]
pub(crate) enum Fp { Add, Sub, Mul, Div, Min, Max, Sqrt }
pub(crate) fn fp32(op: Fp, a: u32, b: u32) -> u32 {
    let (x, y) = (f32::from_bits(a), f32::from_bits(b));
    match op {
        Fp::Add => nan32(a, b, x + y),
        Fp::Sub => nan32(a, b, x - y),
        Fp::Mul => nan32(a, b, x * y),
        Fp::Div => nan32(a, b, x / y),
        Fp::Min => if x < y { a } else { b },
        Fp::Max => if x > y { a } else { b },
        Fp::Sqrt => nan32(b, b, y.sqrt()),
    }
}
pub(crate) fn fp64(op: Fp, a: u64, b: u64) -> u64 {
    let (x, y) = (f64::from_bits(a), f64::from_bits(b));
    match op {
        Fp::Add => nan64(a, b, x + y),
        Fp::Sub => nan64(a, b, x - y),
        Fp::Mul => nan64(a, b, x * y),
        Fp::Div => nan64(a, b, x / y),
        Fp::Min => if x < y { a } else { b },
        Fp::Max => if x > y { a } else { b },
        Fp::Sqrt => nan64(b, b, y.sqrt()),
    }
}
pub(crate) fn compare(x: f64, y: f64, how: u128) -> bool {
    // From 8 on for VEX only. From 16 on the same again: only the exceptions differ.
    match how & 15 {
        8 => return x == y || x.is_nan() || y.is_nan(),
        9 => return !(x >= y),
        10 => return !(x > y),
        11 => return false,
        12 => return x < y || x > y,
        13 => return x >= y,
        14 => return x > y,
        15 => return true,
        _ => {}
    }
    let r = match how & 3 {
        0 => x == y,
        1 => x < y,
        2 => x <= y,
        _ => x.is_nan() || y.is_nan(),
    };
    r != (how & 4 != 0)
}

macro_rules! lanes {
    ($name:ident, $t:ty, $n:literal) => {
        #[allow(unnecessary_transmutes)] // for bytes only
        pub(crate) fn $name(a: u128, b: u128, f: impl Fn($t, $t) -> $t) -> u128 {
            let (a, b): ([$t; $n], [$t; $n]) = unsafe { (transmute(a), transmute(b)) };
            let r: [$t; $n] = std::array::from_fn(|k| f(a[k], b[k]));
            unsafe { transmute(r) }
        }
    };
}
lanes!(l8, u8, 16);
lanes!(l16, u16, 8);
lanes!(l32, u32, 4);
lanes!(l64, u64, 2);

pub(crate) fn round(c: &Cpu, v: f64) -> f64 {
    match c.mxcsr >> 13 & 3 { 0 => v.round_ties_even(), 1 => v.floor(), 2 => v.ceil(), _ => v.trunc() }
}
fn to_i32(v: f64) -> u32 {
    if v > -2147483649.0 && v < 2147483648.0 { v as i32 as u32 } else { 0x8000_0000 }
}
fn to_i64(v: f64) -> u64 {
    if (-9223372036854775808.0..9223372036854775808.0).contains(&v) { v as i64 as u64 } else { 1 << 63 }
}
fn widen(a: u32) -> u64 {
    let x = f32::from_bits(a);
    if x.is_nan() { (a as u64 >> 31) << 63 | 0x7ff8 << 48 | (a as u64 & 0x7f_ffff) << 29 } else { (x as f64).to_bits() }
}
fn narrow(a: u64) -> u32 {
    let x = f64::from_bits(a);
    if x.is_nan() { ((a >> 63) << 31) as u32 | 0x7fc0_0000 | (a >> 29) as u32 & 0x7f_ffff } else { (x as f32).to_bits() }
}

pub(crate) fn step(c: &mut Cpu, i: &Instruction) -> Result<(), Trap> { with(c, i, i.mnemonic()) }

/// `m` is the name without the V if this has the VEX encoding.
pub(crate) fn with(c: &mut Cpu, i: &Instruction, m: Mnemonic) -> Result<(), Trap> {
    use Mnemonic::*;
    let to_mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
    // MMX registers are not implemented.
    for n in 0..i.op_count() {
        if i.op_kind(n) == OpKind::Register && i.op_register(n).is_mm() { return Err(Trap::Unsupported) }
    }
    if let Some(r) = crate::simd::special(c, i, m) { return r }
    const LOW32: u128 = 0xffff_ffff;
    const LOW64: u128 = u64::MAX as u128;

    match m {
        Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu | Movntdq | Movntps | Movntpd => {
            let v = get(c, i, 1);
            if to_mem { store128(c, address(c, i), v) } else { c.xmm[i.op0_register().number()] = v }
            return Ok(());
        }
        Movss | Movsd => {
            let low = if m == Movss { LOW32 } else { LOW64 };
            let v = get(c, i, 1);
            if to_mem { store(c, address(c, i), if m == Movss { 4 } else { 8 }, v as u64) } else {
                let d = &mut c.xmm[i.op0_register().number()];
                *d = if i.op1_kind() == OpKind::Memory { v } else { *d & !low | v & low };
            }
            return Ok(());
        }
        Movd | Movq => {
            let size = op_size(i, 0).min(op_size(i, 1));
            let v = get(c, i, 1) as u64;
            let v = if size == 4 { v & 0xffff_ffff } else { v };
            if to_mem { store(c, address(c, i), size, v) }
            else if i.op0_register().is_xmm() { c.xmm[i.op0_register().number()] = v as u128 }
            else { set_reg(c, i.op0_register(), v) }
            return Ok(());
        }
        Movlps | Movlpd => {
            if to_mem { let v = get(c, i, 1); store(c, address(c, i), 8, v as u64) } else {
                let v = get(c, i, 1);
                let d = &mut c.xmm[i.op0_register().number()];
                *d = *d & !LOW64 | v & LOW64;
            }
            return Ok(());
        }
        Movhps | Movhpd | Movlhps => {
            if to_mem { let v = get(c, i, 1); store(c, address(c, i), 8, (v >> 64) as u64) } else {
                let v = get(c, i, 1);
                let d = &mut c.xmm[i.op0_register().number()];
                *d = *d & LOW64 | v << 64;
            }
            return Ok(());
        }
        Ldmxcsr => { c.mxcsr = get(c, i, 0) as u32; return Ok(()) }
        Stmxcsr => { store(c, address(c, i), 4, c.mxcsr as u64); return Ok(()) }
        Ucomiss | Comiss | Ucomisd | Comisd => {
            let (a, b) = (get(c, i, 0), get(c, i, 1));
            let (x, y) = if matches!(m, Ucomiss | Comiss) {
                (f32::from_bits(a as u32) as f64, f32::from_bits(b as u32) as f64)
            } else { (f64::from_bits(a as u64), f64::from_bits(b as u64)) };
            let un = x.is_nan() || y.is_nan();
            c.set_flag(Z, un || x == y);
            c.set_flag(C, un || x < y);
            c.set_flag(N, false);
            c.set_flag(V, false);
            c.pf = !un as u64;
            c.af = 0;
            return Ok(());
        }
        // To general registers.
        Pmovmskb => {
            let v: [u8; 16] = get(c, i, 1).to_le_bytes();
            let r = v.iter().enumerate().fold(0, |r, (k, b)| r | (*b as u64 >> 7) << k);
            set_reg(c, i.op0_register(), r);
            return Ok(());
        }
        Movmskps | Movmskpd => {
            let v = get(c, i, 1);
            let r = if m == Movmskps { (0..4).fold(0, |r, k| r | (v >> (k * 32 + 31) & 1) << k) }
                else { v >> 63 & 1 | (v >> 127) << 1 };
            set_reg(c, i.op0_register(), r as u64);
            return Ok(());
        }
        Cvttsd2si | Cvtsd2si | Cvttss2si | Cvtss2si => {
            let v = get(c, i, 1);
            let v = if matches!(m, Cvttsd2si | Cvtsd2si) { f64::from_bits(v as u64) } else { f32::from_bits(v as u32) as f64 };
            let v = if matches!(m, Cvttsd2si | Cvttss2si) { v.trunc() } else { round(c, v) };
            let r = if op_size(i, 0) == 8 { to_i64(v) } else { to_i32(v) as u64 };
            set_reg(c, i.op0_register(), r);
            return Ok(());
        }
        _ => {}
    }

    // Everything else is xmm = f(xmm, xmm/m, imm).
    if i.op_count() < 2 || i.op0_kind() != OpKind::Register || !i.op0_register().is_xmm() {
        return Err(Trap::Unsupported);
    }
    let d = i.op0_register().number();
    let imm = if i.op_count() > 2 { i.immediate(2) as u128 & 0xff } else { 0 };
    // Eight comparisons only.
    let imm = if matches!(m, Cmpps | Cmppd | Cmpss | Cmpsd) { imm & 7 } else { imm };
    let b = get(c, i, 1);
    if m == Movddup || m == Movntdqa || m == Lddqu { c.xmm[d] = if m == Movddup { b << 64 | b & LOW64 } else { b }; return Ok(()) }
    c.xmm[d] = lane(c, m, op_size(i, 1), c.xmm[d], b, imm).ok_or(Trap::Unsupported)?;
    Ok(())
}

/// What most instructions do with 128 bits, or with half of a 256-bit register. `size` is that of `b`.
pub(crate) fn lane(c: &Cpu, m: Mnemonic, size: usize, a: u128, b: u128, imm: u128) -> Option<u128> {
    use Mnemonic::*;
    const LOW32: u128 = 0xffff_ffff;
    const LOW64: u128 = u64::MAX as u128;
    let ss = |op| a & !LOW32 | fp32(op, a as u32, b as u32) as u128;
    let sd = |op| a & !LOW64 | fp64(op, a as u64, b as u64) as u128;
    let ps = |op| l32(a, b, |x, y| fp32(op, x, y));
    let pd = |op| l64(a, b, |x, y| fp64(op, x, y));
    // A shift count is 64 bits wide in a register, 8 in the instruction.
    let n = b as u64;

    let r = match m {
        Addss => ss(Fp::Add), Subss => ss(Fp::Sub), Mulss => ss(Fp::Mul), Divss => ss(Fp::Div),
        Minss => ss(Fp::Min), Maxss => ss(Fp::Max), Sqrtss => ss(Fp::Sqrt),
        Addsd => sd(Fp::Add), Subsd => sd(Fp::Sub), Mulsd => sd(Fp::Mul), Divsd => sd(Fp::Div),
        Minsd => sd(Fp::Min), Maxsd => sd(Fp::Max), Sqrtsd => sd(Fp::Sqrt),
        Addps => ps(Fp::Add), Subps => ps(Fp::Sub), Mulps => ps(Fp::Mul), Divps => ps(Fp::Div),
        Minps => ps(Fp::Min), Maxps => ps(Fp::Max), Sqrtps => ps(Fp::Sqrt),
        Addpd => pd(Fp::Add), Subpd => pd(Fp::Sub), Mulpd => pd(Fp::Mul), Divpd => pd(Fp::Div),
        Minpd => pd(Fp::Min), Maxpd => pd(Fp::Max), Sqrtpd => pd(Fp::Sqrt),

        Cmpss => { let k = compare(f32::from_bits(a as u32) as f64, f32::from_bits(b as u32) as f64, imm);
            a & !LOW32 | if k { LOW32 } else { 0 } }
        Cmpsd => { let k = compare(f64::from_bits(a as u64), f64::from_bits(b as u64), imm);
            a & !LOW64 | if k { LOW64 } else { 0 } }
        Cmpps => l32(a, b, |x, y| if compare(f32::from_bits(x) as f64, f32::from_bits(y) as f64, imm) { !0 } else { 0 }),
        Cmppd => l64(a, b, |x, y| if compare(f64::from_bits(x), f64::from_bits(y), imm) { !0 } else { 0 }),

        Pand | Andps | Andpd => a & b,
        Pandn | Andnps | Andnpd => !a & b,
        Por | Orps | Orpd => a | b,
        Pxor | Xorps | Xorpd => a ^ b,

        Cvtsi2sd => {
            let v = if size == 8 { b as u64 as i64 as f64 } else { b as u32 as i32 as f64 };
            a & !LOW64 | v.to_bits() as u128
        }
        Cvtsi2ss => {
            let v = if size == 8 { b as u64 as i64 as f32 } else { b as u32 as i32 as f32 };
            a & !LOW32 | v.to_bits() as u128
        }
        Cvtss2sd => a & !LOW64 | widen(b as u32) as u128,
        Cvtsd2ss => a & !LOW32 | narrow(b as u64) as u128,
        Cvtps2pd => widen(b as u32) as u128 | (widen((b >> 32) as u32) as u128) << 64,
        Cvtpd2ps => narrow(b as u64) as u128 | (narrow((b >> 64) as u64) as u128) << 32,
        Cvtdq2ps => l32(b, 0, |x, _| (x as i32 as f32).to_bits()),
        Cvtdq2pd => (b as u32 as i32 as f64).to_bits() as u128
            | (((b >> 32) as u32 as i32 as f64).to_bits() as u128) << 64,
        Cvttps2dq => l32(b, 0, |x, _| to_i32((f32::from_bits(x) as f64).trunc())),
        Cvtps2dq => l32(b, 0, |x, _| to_i32(round(c, f32::from_bits(x) as f64))),
        Cvttpd2dq | Cvtpd2dq => {
            let f = |v: u64| { let v = f64::from_bits(v); to_i32(if m == Cvttpd2dq { v.trunc() } else { round(c, v) }) as u128 };
            f(b as u64) | f((b >> 64) as u64) << 32
        }

        Movhlps => a & !LOW64 | b >> 64,
        Unpcklpd | Punpcklqdq => a & LOW64 | b << 64,
        Unpckhpd | Punpckhqdq => a >> 64 | b & !LOW64,
        Unpcklps | Punpckldq => interleave(a, b, 4),
        Unpckhps | Punpckhdq => interleave(a >> 64, b >> 64, 4),
        Punpcklbw => interleave(a, b, 1),
        Punpckhbw => interleave(a >> 64, b >> 64, 1),
        Punpcklwd => interleave(a, b, 2),
        Punpckhwd => interleave(a >> 64, b >> 64, 2),
        Shufps => {
            let p = |v: u128, k: u32| v >> (32 * (imm >> (2 * k) & 3)) & LOW32;
            p(a, 0) | p(a, 1) << 32 | p(b, 2) << 64 | p(b, 3) << 96
        }
        Shufpd => a >> (64 * (imm & 1)) & LOW64 | (b >> (64 * (imm >> 1 & 1))) << 64,
        Pshufd => (0..4).fold(0, |r, k| r | (b >> (32 * (imm >> (2 * k) & 3)) & LOW32) << (32 * k)),
        Pshuflw => (0..4).fold(b & !LOW64, |r, k| r | (b >> (16 * (imm >> (2 * k) & 3)) & 0xffff) << (16 * k)),
        Pshufhw => (0..4).fold(b & LOW64, |r, k| r | (b >> (64 + 16 * (imm >> (2 * k) & 3)) & 0xffff) << (64 + 16 * k)),

        Packsswb => pack16(a, b, |v| v.clamp(-128, 127) as u8),
        Packuswb => pack16(a, b, |v| v.clamp(0, 255) as u8),
        Packssdw => {
            let (x, y): ([i32; 4], [i32; 4]) = unsafe { (transmute(a), transmute(b)) };
            let r: [i16; 8] = std::array::from_fn(|k| (if k < 4 { x[k] } else { y[k - 4] }).clamp(-32768, 32767) as i16);
            unsafe { transmute(r) }
        }

        Paddb => l8(a, b, u8::wrapping_add), Paddw => l16(a, b, u16::wrapping_add),
        Paddd => l32(a, b, u32::wrapping_add), Paddq => l64(a, b, u64::wrapping_add),
        Psubb => l8(a, b, u8::wrapping_sub), Psubw => l16(a, b, u16::wrapping_sub),
        Psubd => l32(a, b, u32::wrapping_sub), Psubq => l64(a, b, u64::wrapping_sub),
        Paddusb => l8(a, b, u8::saturating_add), Paddusw => l16(a, b, u16::saturating_add),
        Psubusb => l8(a, b, u8::saturating_sub), Psubusw => l16(a, b, u16::saturating_sub),
        Paddsb => l8(a, b, |x, y| (x as i8).saturating_add(y as i8) as u8),
        Paddsw => l16(a, b, |x, y| (x as i16).saturating_add(y as i16) as u16),
        Psubsb => l8(a, b, |x, y| (x as i8).saturating_sub(y as i8) as u8),
        Psubsw => l16(a, b, |x, y| (x as i16).saturating_sub(y as i16) as u16),
        Pmullw => l16(a, b, u16::wrapping_mul),
        Pmulhw => l16(a, b, |x, y| (x as i16 as i32 * y as i16 as i32 >> 16) as u16),
        Pmulhuw => l16(a, b, |x, y| (x as u32 * y as u32 >> 16) as u16),
        Pmuludq => l64(a, b, |x, y| (x & 0xffff_ffff) * (y & 0xffff_ffff)),
        Pmaddwd => l32(a, b, |x, y| {
            let p = |s: u32| (x >> s) as i16 as i32 * (y >> s) as i16 as i32;
            p(0).wrapping_add(p(16)) as u32
        }),
        Psadbw => l64(a, b, |x, y| x.to_le_bytes().iter().zip(y.to_le_bytes()).map(|(p, q)| p.abs_diff(q) as u64).sum()),
        Pavgb => l8(a, b, |x, y| ((x as u16 + y as u16 + 1) >> 1) as u8),
        Pavgw => l16(a, b, |x, y| ((x as u32 + y as u32 + 1) >> 1) as u16),
        Pminub => l8(a, b, u8::min), Pmaxub => l8(a, b, u8::max),
        Pminsw => l16(a, b, |x, y| (x as i16).min(y as i16) as u16),
        Pmaxsw => l16(a, b, |x, y| (x as i16).max(y as i16) as u16),
        Pcmpeqb => l8(a, b, |x, y| if x == y { !0 } else { 0 }),
        Pcmpeqw => l16(a, b, |x, y| if x == y { !0 } else { 0 }),
        Pcmpeqd => l32(a, b, |x, y| if x == y { !0 } else { 0 }),
        Pcmpgtb => l8(a, b, |x, y| if x as i8 > y as i8 { !0 } else { 0 }),
        Pcmpgtw => l16(a, b, |x, y| if x as i16 > y as i16 { !0 } else { 0 }),
        Pcmpgtd => l32(a, b, |x, y| if x as i32 > y as i32 { !0 } else { 0 }),

        Psllw => l16(a, 0, |x, _| if n < 16 { x << n } else { 0 }),
        Pslld => l32(a, 0, |x, _| if n < 32 { x << n } else { 0 }),
        Psllq => l64(a, 0, |x, _| if n < 64 { x << n } else { 0 }),
        Psrlw => l16(a, 0, |x, _| if n < 16 { x >> n } else { 0 }),
        Psrld => l32(a, 0, |x, _| if n < 32 { x >> n } else { 0 }),
        Psrlq => l64(a, 0, |x, _| if n < 64 { x >> n } else { 0 }),
        Psraw => l16(a, 0, |x, _| (x as i16 >> n.min(15)) as u16),
        Psrad => l32(a, 0, |x, _| (x as i32 >> n.min(31)) as u32),
        Pslldq => if n & 0xff < 16 { a << (8 * (n & 0xff)) } else { 0 },
        Psrldq => if n & 0xff < 16 { a >> (8 * (n & 0xff)) } else { 0 },
        _ => return crate::simd::newer(c, m, a, b, imm),
    };
    Some(r)
}

fn interleave(a: u128, b: u128, size: u32) -> u128 {
    let bits = size * 8;
    let m = (1u128 << bits) - 1;
    (0..8 / size).fold(0, |r, k| {
        r | (a >> (k * bits) & m) << (2 * k * bits) | (b >> (k * bits) & m) << ((2 * k + 1) * bits)
    })
}
fn pack16(a: u128, b: u128, f: impl Fn(i16) -> u8) -> u128 {
    let (x, y): ([i16; 8], [i16; 8]) = unsafe { (transmute(a), transmute(b)) };
    let r: [u8; 16] = std::array::from_fn(|k| f(if k < 8 { x[k] } else { y[k - 8] }));
    u128::from_le_bytes(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a comparison gives for: greater, less, equal, and no numbers. From the table in Intel's manual.
    #[test]
    fn comparisons() {
        const T: bool = true;
        const F: bool = false;
        let table = [
            [F, F, T, F], [F, T, F, F], [F, T, T, F], [F, F, F, T], [T, T, F, T], [T, F, T, T], [T, F, F, T], [T, T, T, F],
            [F, F, T, T], [F, T, F, T], [F, T, T, T], [F, F, F, F], [T, T, F, F], [T, F, T, F], [T, F, F, F], [T, T, T, T],
        ];
        for how in 0..32 { for (k, (x, y)) in [(2.0, 1.0), (1.0, 2.0), (1.0, 1.0), (1.0, f64::NAN)].into_iter().enumerate() {
            assert_eq!(compare(x, y, how), table[how as usize % 16][k], "{x} {y} by {how}")
        } }
    }

    #[test]
    fn numbers_that_are_none() {
        let (one, quiet, signals) = (1f64.to_bits(), 0x7ff8_0000_0000_0007, 0x7ff0_0000_0000_0005);
        assert_eq!(fp64(Fp::Add, quiet, signals), quiet);
        assert_eq!(fp64(Fp::Add, signals, quiet), signals | 1 << 51);
        assert_eq!(fp64(Fp::Mul, one, signals), signals | 1 << 51);
        // New ones are negative on x86.
        assert_eq!(fp64(Fp::Div, 0, 0), NAN64);
        assert_eq!(fp32(Fp::Sub, f32::INFINITY.to_bits(), f32::INFINITY.to_bits()), NAN32);
        assert_eq!(fp64(Fp::Sqrt, 0, (-1f64).to_bits()), NAN64);
        // The second one, if they cannot be compared or are both zero.
        for op in [Fp::Min, Fp::Max] {
            assert_eq!((fp64(op, quiet, one), fp64(op, one, quiet)), (one, quiet));
            assert_eq!((fp64(op, 0, 1 << 63), fp64(op, 1 << 63, 0)), (1 << 63, 0));
        }
    }

    #[test]
    fn conversions() {
        for (v, want) in [(1.0, 1), (-1.0, u32::MAX), (2147483647.0, i32::MAX as u32), (2147483648.0, 1 << 31), (-2147483648.0, 1 << 31), (-2147483649.0, 1 << 31), (f64::NAN, 1 << 31)] { assert_eq!(to_i32(v), want, "{v}") }
        for (v, want) in [(1e18, 10u64.pow(18)), (9223372036854775808.0, 1 << 63), (-1.0, u64::MAX), (f64::NAN, 1 << 63)] { assert_eq!(to_i64(v), want, "{v}") }
        for v in [0f32, -0.0, 1.5, 1e-45, f32::MAX, f32::INFINITY] { assert_eq!((widen(v.to_bits()), narrow((v as f64).to_bits())), ((v as f64).to_bits(), v.to_bits())) }
        // What is left of a payload survives, and it is quiet then.
        assert_eq!((widen(0xff80_0001), narrow(0xfff8_0000_2000_0000)), (0xfff8_0000_2000_0000, 0xffc0_0001));
    }

    #[test]
    fn elements() {
        let (a, b) = (0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100, 0x1f1e_1d1c_1b1a_1918_1716_1514_1312_1110);
        assert_eq!(interleave(a, b, 1), 0x1707_1606_1505_1404_1303_1202_1101_1000);
        assert_eq!(interleave(a, b, 4), 0x1716_1514_0706_0504_1312_1110_0302_0100);
        assert_eq!(interleave(a, b, 8), 0x1716_1514_1312_1110_0706_0504_0302_0100);
        assert_eq!(pack16(0x0100_0002_0001, 0xffff_0003, |x| x.clamp(0, 255) as u8), 3 << 64 | 0xff_0201);
        assert_eq!(l16(0x1_ffff, 0x2_0001, u16::wrapping_add), 0x3_0000);
    }
}
