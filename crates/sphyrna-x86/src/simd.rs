//! Vector instructions after SSE2: SSE3 to SSE4.2, AES, and all that use the VEX encoding.
//!
//! Most of AVX and AVX2 is the older instructions again, for both halves of a register and with
//! a destination of its own. So `base` gives the older name, and `shape` says how the halves go together.
use crate::interp::{address, load, op_size, reg, set_reg, store, Trap};
use crate::numbers::{element, times2};
use crate::sse::*;
use crate::{Cpu, C, Z};
use iced_x86::{EncodingKind, Instruction, Mnemonic, OpKind, Register};
use std::sync::OnceLock;

const LOW32: u128 = 0xffff_ffff;
const LOW64: u128 = u64::MAX as u128;

pub fn is_vex(i: &Instruction) -> bool { i.code().encoding() == EncodingKind::VEX }

/// `Paddd` for `Vpaddd`. Without an older form, the mnemonic itself.
pub fn base(m: Mnemonic) -> Mnemonic {
    static T: OnceLock<Vec<Mnemonic>> = OnceLock::new();
    T.get_or_init(|| {
        let names: std::collections::HashMap<String, Mnemonic> = Mnemonic::values().map(|m| (format!("{m:?}").to_lowercase(), m)).collect();
        Mnemonic::values().map(|m| {
            let n = format!("{m:?}").to_lowercase();
            n.strip_prefix('v').and_then(|n| names.get(n)).copied().unwrap_or(m)
        }).collect()
    })[m as usize]
}

/// How a 256-bit operation is made of two of 128 bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// Each half by itself.
    Halves,
    /// The source is smaller than the result: each half takes its part, of this many bytes.
    Widen(u32),
    /// The result is half as big as the source.
    Narrow,
    /// Shifts by a count in a register, the same for both.
    Count,
}
pub fn shape(m: Mnemonic) -> Shape {
    use Mnemonic::*;
    match m {
        Cvtps2pd | Cvtdq2pd | Pmovsxbw | Pmovsxwd | Pmovsxdq | Pmovzxbw | Pmovzxwd | Pmovzxdq | Vcvtph2ps => Shape::Widen(8),
        Pmovsxbd | Pmovsxwq | Pmovzxbd | Pmovzxwq => Shape::Widen(4),
        Pmovsxbq | Pmovzxbq => Shape::Widen(2),
        Cvtpd2ps | Cvtpd2dq | Cvttpd2dq => Shape::Narrow,
        Psllw | Pslld | Psllq | Psrlw | Psrld | Psrlq | Psraw | Psrad => Shape::Count,
        _ => Shape::Halves,
    }
}
/// The immediate operand as the upper half sees it.
pub fn high_imm(m: Mnemonic, imm: u32) -> u32 {
    use Mnemonic::*;
    match m { Shufpd | Blendpd | Vpermilpd => imm >> 2, Blendps | Vpblendd => imm >> 4, Mpsadbw => imm >> 3, _ => imm }
}

/// Operand `n` as two halves.
fn get2(c: &Cpu, i: &Instruction, n: u32) -> [u128; 2] {
    if i.op_kind(n) == OpKind::Register && i.op_register(n).is_ymm() { let k = i.op_register(n).number(); return [c.xmm[k], c.high[k]] }
    if i.op_kind(n) == OpKind::Memory && i.memory_size().size() == 32 {
        let a = address(c, i);
        return [load128(c, a), load128(c, a.wrapping_add(16))];
    }
    [get(c, i, n), 0]
}
/// Every write by a VEX instruction clears what is above it.
fn put2(c: &mut Cpu, r: Register, v: [u128; 2]) {
    let k = r.number();
    c.xmm[k] = v[0];
    c.high[k] = if r.is_ymm() { v[1] } else { 0 };
}

fn pairs(a: u128, b: u128, size: u32, f: impl Fn(i64, i64) -> i64) -> u128 {
    let n = 16 / size;
    let m = u128::MAX >> (128 - 8 * size);
    (0..n).fold(0, |r, k| {
        let (v, j) = if k < n / 2 { (a, k) } else { (b, k - n / 2) };
        r | (f(element(v, size, 2 * j, true), element(v, size, 2 * j + 1, true)) as u128 & m) << (8 * size * k)
    })
}
fn fp(size: u32, op: Fp, a: u128, b: u128) -> u128 { if size == 4 { fp32(op, a as u32, b as u32) as u128 } else { fp64(op, a as u64, b as u64) as u128 } }
fn fp_pairs(a: u128, b: u128, size: u32, op: Fp) -> u128 {
    let m = u128::MAX >> (128 - 8 * size);
    let n = 16 / size;
    (0..n).fold(0, |r, k| {
        let (v, j) = if k < n / 2 { (a, k) } else { (b, k - n / 2) };
        r | fp(size, op, v >> (16 * size * j) & m, v >> (16 * size * j + 8 * size) & m) << (8 * size * k)
    })
}
fn rounded(c: &Cpu, v: f64, imm: u128) -> f64 {
    if imm & 4 != 0 { return round(c, v) }
    match imm & 3 { 0 => v.round_ties_even(), 1 => v.floor(), 2 => v.ceil(), _ => v.trunc() }
}
fn round32(c: &Cpu, v: u32, imm: u128) -> u32 { let x = f32::from_bits(v); if x.is_nan() { v | 1 << 22 } else { (rounded(c, x as f64, imm) as f32).to_bits() } }
fn round64(c: &Cpu, v: u64, imm: u128) -> u64 { let x = f64::from_bits(v); if x.is_nan() { v | 1 << 51 } else { rounded(c, x, imm).to_bits() } }
fn select(a: u128, b: u128, size: u32, mask: impl Fn(u32) -> bool) -> u128 {
    let m = u128::MAX >> (128 - 8 * size);
    (0..16 / size).fold(0, |r, k| r | (if mask(k) { b } else { a }) & m << (8 * size * k))
}
fn carryless(a: u64, b: u64) -> u128 { (0..64).fold(0, |r, k| if b >> k & 1 != 0 { r ^ (a as u128) << k } else { r }) }

fn half_to_single(h: u16) -> u32 {
    let (s, e, m) = ((h as u32 >> 15) << 31, h as u32 >> 10 & 31, h as u32 & 0x3ff);
    match (e, m) {
        (0, 0) => s,
        (0, _) => s | (m as f32 / 16_777_216.0).to_bits(),
        (31, 0) => s | 0x7f80_0000,
        (31, _) => s | 0x7fc0_0000 | m << 13,
        _ => s | (e + 112) << 23 | m << 13,
    }
}
fn single_to_half(c: &Cpu, v: u32, imm: u128) -> u16 {
    let x = f32::from_bits(v);
    let s = (v >> 31 << 15) as u16;
    if x.is_nan() { return s | 0x7e00 | (v >> 13) as u16 & 0x3ff }
    let a = x.abs() as f64;
    if a.is_infinite() { return s | 0x7c00 }
    // The unit of the last place, at least that of the smallest numbers.
    let e = ((a.to_bits() >> 52) as i32 - 1023).max(-14);
    let unit = 2f64.powi(e - 10);
    let how = if imm & 4 != 0 { (c.mxcsr >> 13 & 3) as u128 } else { imm & 3 };
    let n = rounded(c, if v >> 31 != 0 { -a / unit } else { a / unit }, how).abs() as u32;
    let n = if e == -14 { n } else { n + ((e + 14) as u32) * 1024 };
    if n >= 0x7c00 { if how == 0 || how == 1 && s != 0 || how == 2 && s == 0 { s | 0x7c00 } else { s | 0x7bff } } else { s | n as u16 }
}

fn sbox() -> &'static [[u8; 256]; 2] {
    static T: OnceLock<[[u8; 256]; 2]> = OnceLock::new();
    T.get_or_init(|| {
        let (mut f, mut b) = ([0u8; 256], [0u8; 256]);
        let (mut p, mut q) = (1u8, 1u8);
        loop {
            p = p ^ times2(p);
            q ^= q << 1; q ^= q << 2; q ^= q << 4;
            if q & 0x80 != 0 { q ^= 9 }
            f[p as usize] = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
            if p == 1 { break }
        }
        f[0] = 0x63;
        for k in 0..256 { b[f[k] as usize] = k as u8 }
        [f, b]
    })
}
fn times(x: u8, n: u8) -> u8 { let (mut r, mut x) = (0, x); for k in 0..4 { if n >> k & 1 != 0 { r ^= x } x = times2(x) } r }
fn mix(v: u128, by: [u8; 4]) -> u128 {
    let v = v.to_le_bytes();
    u128::from_le_bytes(std::array::from_fn(|k| (0..4).fold(0, |r, j| r ^ times(v[k & !3 | j], by[(j + 4 - (k & 3)) & 3]))))
}
fn aes(v: u128, back: bool) -> u128 {
    let (v, t) = (v.to_le_bytes(), &sbox()[back as usize]);
    u128::from_le_bytes(std::array::from_fn(|k| t[v[(if back { k + 16 - 4 * (k & 3) } else { k + 4 * (k & 3) }) & 15] as usize]))
}

/// `sse::lane`, for what came after SSE2.
pub(crate) fn newer(c: &Cpu, m: Mnemonic, a: u128, b: u128, imm: u128) -> Option<u128> {
    use Mnemonic::*;
    let sat = |v: i64| v.clamp(-32768, 32767);
    let widen = |from: u32, to: u32, signed| (0..16 / to).fold(0u128, |r, k| r | (element(b, from, k, signed) as u128 & u128::MAX >> (128 - 8 * to)) << (8 * to * k));
    let ordered = |size: u32, signed: bool, max: bool| select(a, b, size, |k| {
        let (x, y) = (element(a, size, k, signed), element(b, size, k, signed));
        if max { y > x } else { y < x }
    });
    Some(match m {
        Movsldup => l64(b, 0, |x, _| x & 0xffff_ffff | x << 32),
        Movshdup => l64(b, 0, |x, _| x >> 32 | x & !0xffff_ffff),
        Movddup => b << 64 | b & LOW64,
        Haddps => fp_pairs(a, b, 4, Fp::Add), Haddpd => fp_pairs(a, b, 8, Fp::Add),
        Hsubps => fp_pairs(a, b, 4, Fp::Sub), Hsubpd => fp_pairs(a, b, 8, Fp::Sub),
        Addsubps => select(l32(a, b, |x, y| fp32(Fp::Sub, x, y)), l32(a, b, |x, y| fp32(Fp::Add, x, y)), 4, |k| k & 1 != 0),
        Addsubpd => select(l64(a, b, |x, y| fp64(Fp::Sub, x, y)), l64(a, b, |x, y| fp64(Fp::Add, x, y)), 8, |k| k & 1 != 0),

        Pshufb => { let v = a.to_le_bytes(); l8(b, 0, |k, _| if k & 0x80 != 0 { 0 } else { v[k as usize & 15] }) }
        Phaddw => pairs(a, b, 2, |x, y| x + y), Phaddd => pairs(a, b, 4, |x, y| x + y), Phaddsw => pairs(a, b, 2, |x, y| sat(x + y)),
        Phsubw => pairs(a, b, 2, |x, y| x - y), Phsubd => pairs(a, b, 4, |x, y| x - y), Phsubsw => pairs(a, b, 2, |x, y| sat(x - y)),
        Pmaddubsw => l16(a, b, |x, y| {
            let p = |s: u32| (x >> s) as u8 as i64 * (y >> s) as i8 as i64;
            sat(p(0) + p(8)) as u16
        }),
        Pmulhrsw => l16(a, b, |x, y| ((x as i16 as i32 * y as i16 as i32 >> 14) + 1 >> 1) as u16),
        Psignb => l8(a, b, |x, y| match (y as i8).signum() { 0 => 0, 1 => x, _ => x.wrapping_neg() }),
        Psignw => l16(a, b, |x, y| match (y as i16).signum() { 0 => 0, 1 => x, _ => x.wrapping_neg() }),
        Psignd => l32(a, b, |x, y| match (y as i32).signum() { 0 => 0, 1 => x, _ => x.wrapping_neg() }),
        Pabsb => l8(b, 0, |x, _| (x as i8).unsigned_abs()), Pabsw => l16(b, 0, |x, _| (x as i16).unsigned_abs()),
        Pabsd => l32(b, 0, |x, _| (x as i32).unsigned_abs()),
        Palignr => { let n = 8 * imm as u32; if n == 0 { b } else if n < 128 { b >> n | a << (128 - n) } else if n < 256 { a >> (n - 128) } else { 0 } }

        Pblendw => select(a, b, 2, |k| imm >> k & 1 != 0),
        Blendps | Vpblendd => select(a, b, 4, |k| imm >> k & 1 != 0), Blendpd => select(a, b, 8, |k| imm >> k & 1 != 0),
        Pmovsxbw => widen(1, 2, true), Pmovsxbd => widen(1, 4, true), Pmovsxbq => widen(1, 8, true),
        Pmovsxwd => widen(2, 4, true), Pmovsxwq => widen(2, 8, true), Pmovsxdq => widen(4, 8, true),
        Pmovzxbw => widen(1, 2, false), Pmovzxbd => widen(1, 4, false), Pmovzxbq => widen(1, 8, false),
        Pmovzxwd => widen(2, 4, false), Pmovzxwq => widen(2, 8, false), Pmovzxdq => widen(4, 8, false),
        Pmuldq => l64(a, b, |x, y| (x as i32 as i64 * y as i32 as i64) as u64),
        Pmulld => l32(a, b, u32::wrapping_mul),
        Pcmpeqq => l64(a, b, |x, y| if x == y { !0 } else { 0 }),
        Pcmpgtq => l64(a, b, |x, y| if x as i64 > y as i64 { !0 } else { 0 }),
        Packusdw => (0..8).fold(0, |r, k| r | (element(if k < 4 { a } else { b }, 4, k & 3, true).clamp(0, 65535) as u128) << (16 * k)),
        Pminsb => ordered(1, true, false), Pminsd => ordered(4, true, false), Pminuw => ordered(2, false, false), Pminud => ordered(4, false, false),
        Pmaxsb => ordered(1, true, true), Pmaxsd => ordered(4, true, true), Pmaxuw => ordered(2, false, true), Pmaxud => ordered(4, false, true),
        Phminposuw => { let k = (0..8).min_by_key(|k| (element(b, 2, *k, false), *k)).unwrap(); element(b, 2, k, false) as u128 | (k as u128) << 16 }
        Mpsadbw => {
            let (x, y) = (a >> (32 * (imm >> 2 & 1)), b >> (32 * (imm & 3)));
            (0..8).fold(0, |r, k| r | ((0..4).map(|j| element(x, 1, k + j, false).abs_diff(element(y, 1, j, false))).sum::<u64>() as u128) << (16 * k))
        }
        Roundps => l32(b, 0, |x, _| round32(c, x, imm)), Roundpd => l64(b, 0, |x, _| round64(c, x, imm)),
        Roundss => a & !LOW32 | round32(c, b as u32, imm) as u128, Roundsd => a & !LOW64 | round64(c, b as u64, imm) as u128,
        Dpps | Dppd => {
            let size = if m == Dpps { 4 } else { 8 };
            let (n, l) = (16 / size, u128::MAX >> (128 - 8 * size));
            let p: Vec<u128> = (0..n).map(|k| if imm >> (4 + k) & 1 != 0 { fp(size, Fp::Mul, a >> (8 * size * k) & l, b >> (8 * size * k) & l) } else { 0 }).collect();
            let s = if n == 4 { fp(4, Fp::Add, fp(4, Fp::Add, p[0], p[1]), fp(4, Fp::Add, p[2], p[3])) } else { fp(8, Fp::Add, p[0], p[1]) };
            (0..n).fold(0, |r, k| if imm >> k & 1 != 0 { r | s << (8 * size * k) } else { r })
        }

        Aesenc => mix(aes(a, false), [2, 3, 1, 1]) ^ b, Aesenclast => aes(a, false) ^ b,
        Aesdec => mix(aes(a, true), [14, 11, 13, 9]) ^ b, Aesdeclast => aes(a, true) ^ b,
        Aesimc => mix(b, [14, 11, 13, 9]),
        Aeskeygenassist => {
            let s = |x: u32| u32::from_le_bytes(x.to_le_bytes().map(|b| sbox()[0][b as usize]));
            let (x1, x3) = (s((b >> 32) as u32), s((b >> 96) as u32));
            let r = |x: u32| (x.rotate_right(8) ^ imm as u32) as u128;
            x1 as u128 | r(x1) << 32 | (x3 as u128) << 64 | r(x3) << 96
        }
        Pclmulqdq => carryless((a >> (64 * (imm & 1))) as u64, (b >> (64 * (imm >> 4 & 1))) as u64),

        // VEX only.
        Vpsllvd => l32(a, b, |x, n| if n < 32 { x << n } else { 0 }), Vpsllvq => l64(a, b, |x, n| if n < 64 { x << n } else { 0 }),
        Vpsrlvd => l32(a, b, |x, n| if n < 32 { x >> n } else { 0 }), Vpsrlvq => l64(a, b, |x, n| if n < 64 { x >> n } else { 0 }),
        Vpsravd => l32(a, b, |x, n| (x as i32 >> n.min(31)) as u32),
        Vpermilps => (0..4).fold(0, |r, k| r | (a >> (32 * (b >> (32 * k) & 3)) & LOW32) << (32 * k)),
        Vpermilpd => (0..2).fold(0, |r, k| r | (a >> (64 * (b >> (64 * k + 1) & 1)) & LOW64) << (64 * k)),
        Vcvtph2ps => (0..4).fold(0, |r, k| r | (half_to_single((b >> (16 * k)) as u16) as u128) << (32 * k)),
        _ => return None,
    })
}

/// Instructions with a third source, or with a result that is no vector register. For SSE and VEX.
pub(crate) fn special(c: &mut Cpu, i: &Instruction, m: Mnemonic) -> Option<Result<(), Trap>> {
    use Mnemonic::*;
    let last = i.op_count().wrapping_sub(1);
    // The first source: the destination itself in the old encoding.
    let first = |c: &Cpu, v: bool| if v { get2(c, i, 1) } else { [get(c, i, 0), 0] };
    let v = is_vex(i);
    let to_mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
    match m {
        Pblendvb | Blendvps | Blendvpd => {
            let size = match m { Pblendvb => 1, Blendvps => 4, _ => 8 };
            let (a, b) = (first(c, v), get2(c, i, if v { 2 } else { 1 }));
            let k = if v { get2(c, i, 3) } else { [c.xmm[0], 0] };
            let r = [0, 1].map(|h| select(a[h], b[h], size, |j| k[h] >> (8 * size * (j + 1) - 1) & 1 != 0));
            if v { put2(c, i.op0_register(), r) } else { c.xmm[i.op0_register().number()] = r[0] }
        }
        Ptest | Vtestps | Vtestpd => {
            let (a, b) = (get2(c, i, 0), get2(c, i, 1));
            let k = match m { Ptest => !0, Vtestps => 0x80000000_80000000_80000000_80000000, _ => 0x80000000_00000000_80000000_00000000 };
            c.nzcv = 0;
            c.set_flag(Z, (a[0] & b[0] | a[1] & b[1]) & k == 0);
            c.set_flag(C, (!a[0] & b[0] | !a[1] & b[1]) & k == 0);
            c.pf = 1;
            c.af = 0;
        }
        Pextrb | Pextrw | Pextrd | Pextrq | Extractps => {
            let size = match m { Pextrb => 1, Pextrw => 2, Pextrq => 8, _ => 4 };
            let n = i.immediate(2) as u32 & (16 / size - 1);
            let r = element(get(c, i, 1), size, n, false) as u64;
            if to_mem { store(c, address(c, i), size as usize, r) } else { set_reg(c, i.op0_register(), r) }
        }
        Pinsrb | Pinsrw | Pinsrd | Pinsrq => {
            let size = match m { Pinsrb => 1, Pinsrw => 2, Pinsrq => 8, _ => 4 };
            let (a, b) = (first(c, v)[0], get(c, i, last - 1));
            let s = 8 * size * (i.immediate(last) as u32 & (16 / size - 1));
            let l = u128::MAX >> (128 - 8 * size);
            let r = a & !(l << s) | (b & l) << s;
            if v { put2(c, i.op0_register(), [r, 0]) } else { c.xmm[i.op0_register().number()] = r }
        }
        Insertps => {
            let imm = i.immediate(last) as u32;
            let (a, b) = (first(c, v)[0], get(c, i, last - 1));
            let b = if i.op_kind(last - 1) == OpKind::Memory { b } else { b >> (32 * (imm >> 6 & 3)) } & LOW32;
            let s = 32 * (imm >> 4 & 3);
            let r = select(a & !(LOW32 << s) | b << s, 0, 4, |k| imm >> k & 1 != 0);
            if v { put2(c, i.op0_register(), [r, 0]) } else { c.xmm[i.op0_register().number()] = r }
        }
        Pcmpestri | Pcmpestrm | Pcmpistri | Pcmpistrm | Pcmpestri64 | Pcmpestrm64 => crate::strings::step(c, i, m),
        Crc32 => {
            let size = op_size(i, 1);
            let b = get(c, i, 1) as u64;
            let r = (0..8 * size).fold(reg(c, i.op0_register()) as u32, |r, k| { let x = r ^ (b >> k) as u32 & 1; x >> 1 ^ if x & 1 != 0 { 0x82f6_3b78 } else { 0 } });
            set_reg(c, i.op0_register().full_register(), r as u64)
        }
        _ => return None,
    }
    Some(Ok(()))
}

/// All with the VEX encoding that have to do with vectors.
pub(crate) fn vex(c: &mut Cpu, i: &Instruction) -> Result<(), Trap> {
    use Mnemonic::*;
    let old = i.mnemonic();
    let m = base(old);
    let to_mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
    if let Some(r) = special(c, i, m) { return r }
    let d = if i.op_count() > 0 { i.op0_register() } else { Register::None };
    match m {
        Vzeroupper => { c.high = [0; 16]; return Ok(()) }
        Vzeroall => { c.high = [0; 16]; c.xmm = [0; 16]; return Ok(()) }
        Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu | Movntdq | Movntps | Movntpd | Lddqu | Movntdqa => {
            let v = get2(c, i, 1);
            if to_mem {
                let a = address(c, i);
                let big = i.memory_size().size() == 32;
                // Both must work before either is done.
                if big { let x = load128(c, a.wrapping_add(16)); store128(c, a.wrapping_add(16), x); }
                store128(c, a, v[0]);
                if big { store128(c, a.wrapping_add(16), v[1]) }
            } else { put2(c, d, v) }
            return Ok(());
        }
        Movss | Movsd | Movlps | Movlpd | Movhps | Movhpd | Movlhps | Movhlps if i.op_count() == 3 => {
            let (a, b) = (get(c, i, 1), get(c, i, 2));
            let r = match m { Movss => a & !LOW32 | b & LOW32, Movhps | Movhpd | Movlhps => a & LOW64 | b << 64, Movhlps => a & !LOW64 | b >> 64, _ => a & !LOW64 | b & LOW64 };
            put2(c, d, [r, 0]);
            return Ok(());
        }
        // To memory or a general register, or compare: the same as before.
        Movss | Movsd | Movlps | Movlpd | Movhps | Movhpd | Movd | Movq | Ldmxcsr | Stmxcsr | Ucomiss | Ucomisd | Comiss | Comisd
        | Cvttss2si | Cvttsd2si | Cvtss2si | Cvtsd2si => {
            plain(c, i, m)?;
            if !to_mem && i.op_count() > 0 && d.is_xmm() && !matches!(m, Ucomiss | Ucomisd | Comiss | Comisd) { c.high[d.number()] = 0 }
            return Ok(());
        }
        Pmovmskb | Movmskps | Movmskpd => {
            let v = get2(c, i, 1);
            let (size, n) = match m { Pmovmskb => (1, 16), Movmskps => (4, 4), _ => (8, 2) };
            let r = (0..2 * n).fold(0u64, |r, k| r | ((v[(k / n) as usize] >> (8 * size * (k % n + 1) - 1) & 1) as u64) << k);
            set_reg(c, d, r);
            return Ok(());
        }
        Vbroadcastss | Vbroadcastsd | Vpbroadcastb | Vpbroadcastw | Vpbroadcastd | Vpbroadcastq => {
            let bits = match m { Vpbroadcastb => 8, Vpbroadcastw => 16, Vbroadcastss | Vpbroadcastd => 32, _ => 64 };
            let v = get(c, i, 1) & u128::MAX >> (128 - bits);
            let r = (0..128 / bits).fold(0, |r, k| r | v << (bits * k));
            put2(c, d, [r, r]);
            return Ok(());
        }
        Vbroadcastf128 | Vbroadcasti128 => { let v = get(c, i, 1); put2(c, d, [v, v]); return Ok(()) }
        Vextractf128 | Vextracti128 => {
            let v = get2(c, i, 1)[i.immediate(2) as usize & 1];
            if to_mem { store128(c, address(c, i), v) } else { put2(c, d, [v, 0]) }
            return Ok(());
        }
        Vinsertf128 | Vinserti128 => {
            let (mut a, b) = (get2(c, i, 1), get(c, i, 2));
            a[i.immediate(3) as usize & 1] = b;
            put2(c, d, a);
            return Ok(());
        }
        Vperm2f128 | Vperm2i128 => {
            let (a, b, k) = (get2(c, i, 1), get2(c, i, 2), i.immediate(3));
            let p = |k: u64| if k & 8 != 0 { 0 } else { [a[0], a[1], b[0], b[1]][k as usize & 3] };
            put2(c, d, [p(k), p(k >> 4)]);
            return Ok(());
        }
        Vpermq | Vpermpd => {
            let (a, k) = (get2(c, i, 1), i.immediate(2) as u32);
            let p = |n: u32| a[(k >> (2 * n + 1) & 1) as usize] >> (64 * (k >> (2 * n) & 1)) & LOW64;
            put2(c, d, [p(0) | p(1) << 64, p(2) | p(3) << 64]);
            return Ok(());
        }
        Vpermd | Vpermps => {
            let (k, a) = (get2(c, i, 1), get2(c, i, 2));
            let r = k.map(|k| (0..4).fold(0, |r, j| { let n = k >> (32 * j) & 7; r | (a[n as usize >> 2] >> (32 * (n & 3)) & LOW32) << (32 * j) }));
            put2(c, d, r);
            return Ok(());
        }
        Vmaskmovps | Vmaskmovpd | Vpmaskmovd | Vpmaskmovq => {
            let size = if matches!(m, Vmaskmovps | Vpmaskmovd) { 4 } else { 8u32 };
            let (k, a) = (get2(c, i, 1), address(c, i));
            let n = i.op_register(1).size() as u32 / size;
            let on = |j: u32| k[(j * size / 16) as usize] >> (8 * size * (j % (16 / size) + 1) - 1) & 1 != 0;
            let mut r = if to_mem { get2(c, i, 2) } else { [0, 0] };
            for j in (0..n).filter(|j| on(*j)) {
                let (h, s, p) = ((j * size / 16) as usize, 8 * size * (j % (16 / size)), a.wrapping_add((j * size) as u64));
                if to_mem { store(c, p, size as usize, element(r[h] >> s, size, 0, false) as u64) } else { r[h] |= (load(c, p, size as usize) as u128) << s }
            }
            if !to_mem { put2(c, d, r) }
            return Ok(());
        }
        Vpgatherdd | Vpgatherdq | Vpgatherqd | Vpgatherqq | Vgatherdps | Vgatherdpd | Vgatherqps | Vgatherqpd => return gather(c, i, m),
        Maskmovdqu => return Err(Trap::Unsupported),
        Vcvtps2ph => {
            let (v, k) = (get2(c, i, 1), i.immediate(2) as u128);
            let r = v.map(|v| (0..4).fold(0u128, |r, j| r | (single_to_half(c, (v >> (32 * j)) as u32, k) as u128) << (16 * j)));
            let r = r[0] | r[1] << 64;
            if to_mem {
                let a = address(c, i);
                if i.memory_size().size() == 16 { store128(c, a, r) } else { store(c, a, 8, r as u64) }
            } else { put2(c, d, [r, 0]) }
            return Ok(());
        }
        _ => {}
    }
    if to_mem || i.op_count() < 2 { return Err(Trap::Unsupported) }
    if let Some(r) = fused(c, i, old) { put2(c, d, r); return Ok(()) }

    // The rest: `lane` for one or two halves.
    let last = i.op_count() - 1;
    let has_imm = i.op_kind(last) == OpKind::Immediate8;
    let imm = if has_imm { i.immediate(last) as u32 & 0xff } else { 0 };
    let sources = i.op_count() - 1 - has_imm as u32;
    let shift = matches!(m, Psllw | Pslld | Psllq | Psrlw | Psrld | Psrlq | Psraw | Psrad | Pslldq | Psrldq);
    let vperm = matches!(m, Vpermilps | Vpermilpd);
    let b = get2(c, i, sources);
    let size = op_size(i, sources);
    let (a, mut b) = if shift && has_imm { (get2(c, i, 1), [imm as u128; 2]) }
        else if vperm && has_imm {
            let k = |imm: u32| if m == Vpermilps { (0..4).fold(0u128, |r, j| r | (imm as u128 >> (2 * j) & 3) << (32 * j)) } else { (imm as u128 & 1) << 1 | (imm as u128 >> 1 & 1) << 65 };
            (b, [k(imm), k(high_imm(m, imm))])
        }
        else if sources == 2 { (get2(c, i, 1), b) } else { ([0; 2], b) };
    let wide = i.op_register(0).is_ymm();
    match shape(m) {
        Shape::Widen(n) => b[1] = b[0] >> (8 * n),
        Shape::Count if !has_imm => b[1] = b[0],
        Shape::Narrow => {
            let lo = lane(c, m, size, 0, b[0], 0).ok_or(Trap::Unsupported)?;
            let hi = if size == 32 { lane(c, m, size, 0, b[1], 0).ok_or(Trap::Unsupported)? } else { 0 };
            put2(c, d, [lo | hi << 64, 0]);
            return Ok(());
        }
        _ => {}
    }
    let lo = lane(c, m, size, a[0], b[0], imm as u128).ok_or(Trap::Unsupported)?;
    let hi = if wide { lane(c, m, size, a[1], b[1], high_imm(m, imm) as u128).ok_or(Trap::Unsupported)? } else { 0 };
    put2(c, d, [lo, hi]);
    Ok(())
}

/// The old instruction with the same operands.
fn plain(c: &mut Cpu, i: &Instruction, m: Mnemonic) -> Result<(), Trap> { crate::sse::with(c, i, m) }

fn gather(c: &mut Cpu, i: &Instruction, m: Mnemonic) -> Result<(), Trap> {
    use Mnemonic::*;
    let size = if matches!(m, Vpgatherdd | Vpgatherqd | Vgatherdps | Vgatherqps) { 4u32 } else { 8 };
    let index = if matches!(m, Vpgatherdd | Vpgatherdq | Vgatherdps | Vgatherdpd) { 4u32 } else { 8 };
    let (d, k, x) = (i.op_register(0), i.op_register(2), i.memory_index());
    let n = (d.size() as u32 / size).min(x.size() as u32 / index);
    let xs = [c.xmm[x.number()], c.high[x.number()]];
    // The base without the index, which is no single number.
    let mut j = *i;
    j.set_memory_index(Register::None);
    let a = address(c, &j);
    let place = |k: u32, size: u32| ((k * size / 16) as usize, 8 * (k * size % 16));
    let l = u128::MAX >> (128 - 8 * size);
    for e in 0..n {
        let (h, s) = place(e, size);
        let mask = [c.xmm[k.number()], c.high[k.number()]][h];
        if mask >> (s + 8 * size - 1) & 1 != 0 {
            let (xh, xo) = place(e, index);
            let v = load(c, a.wrapping_add((element(xs[xh] >> xo, index, 0, true) as u64).wrapping_mul(i.memory_index_scale() as u64)), size as usize) as u128;
            let r = if h == 0 { &mut c.xmm[d.number()] } else { &mut c.high[d.number()] };
            *r = *r & !(l << s) | v << s;
        }
        // Done, also if a later one faults.
        let r = if h == 0 { &mut c.xmm[k.number()] } else { &mut c.high[k.number()] };
        *r &= !(l << s);
    }
    c.xmm[k.number()] = 0;
    c.high[k.number()] = 0;
    if n * size <= 16 { c.high[d.number()] = 0 }
    if n * size <= 8 { c.xmm[d.number()] &= LOW64 }
    Ok(())
}

/// `x * y + z` in its many spellings.
fn fused(c: &Cpu, i: &Instruction, m: Mnemonic) -> Option<[u128; 2]> {
    let name = format!("{m:?}");
    let f = Fused::of(&name)?;
    let (o0, o1, o2) = (get2(c, i, 0), get2(c, i, 1), get2(c, i, 2));
    let (x, y, z) = match f.order { 132 => (o0, o2, o1), 213 => (o1, o0, o2), _ => (o1, o2, o0) };
    let l = u128::MAX >> (128 - 8 * f.size);
    let r = [0, 1].map(|h| {
        let n = if f.scalar { 1 } else { 16 / f.size };
        (0..n).fold(if f.scalar { o0[h] & !l } else { 0 }, |r, k| {
            let s = 8 * f.size * k;
            let minus = if f.alternate { (k & 1 == 1) == f.minus } else { f.minus };
            let g = |v: [u128; 2]| (v[h] >> s & l) as u64;
            // Which NaN comes out depends on the order of the operands in the instruction.
            let q: u64 = if f.size == 4 {
                let (x, y, z) = (g(x) as u32, g(y) as u32, g(z) as u32);
                let (fx, fz) = (f32::from_bits(x), f32::from_bits(z));
                let v = (if f.negative { -fx } else { fx }).mul_add(f32::from_bits(y), if minus { -fz } else { fz });
                (if v.is_nan() && fz.is_nan() && !fx.is_nan() && !f32::from_bits(y).is_nan() { z | 1 << 22 } else { nan32(x, y, v) }) as u64
            } else {
                let (x, y, z) = (g(x), g(y), g(z));
                let (fx, fz) = (f64::from_bits(x), f64::from_bits(z));
                let v = (if f.negative { -fx } else { fx }).mul_add(f64::from_bits(y), if minus { -fz } else { fz });
                if v.is_nan() && fz.is_nan() && !fx.is_nan() && !f64::from_bits(y).is_nan() { z | 1 << 51 } else { nan64(x, y, v) }
            };
            r | (q as u128) << s
        })
    });
    Some(if f.scalar { [r[0], 0] } else { r })
}
/// What the name of a fused operation says.
#[derive(Clone, Copy, Debug)]
pub struct Fused { pub order: u32, pub size: u32, pub scalar: bool, pub negative: bool, pub minus: bool, pub alternate: bool }
impl Fused {
    pub fn of(name: &str) -> Option<Fused> {
        let s = name.strip_prefix("Vf")?;
        let (negative, s) = match s.strip_prefix('n') { Some(s) => (true, s), None => (false, s) };
        let (minus, alternate, s) = if let Some(s) = s.strip_prefix("maddsub") { (false, true, s) } else if let Some(s) = s.strip_prefix("msubadd") { (true, true, s) }
            else if let Some(s) = s.strip_prefix("madd") { (false, false, s) } else { (true, false, s.strip_prefix("msub")?) };
        Some(Fused { order: s.get(..3)?.parse().ok()?, size: if s.ends_with('s') { 4 } else { 8 }, scalar: s.as_bytes()[3] == b's', negative, minus, alternate })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Products of polynomials, and of bytes in the field of AES.
    #[test]
    fn products() {
        assert_eq!((carryless(3, 3), carryless(1 << 63, 1 << 63), carryless(0xff, 0xff)), (5, 1 << 126, 0x5555));
        for x in 0..256u32 { for n in 0..16u32 {
            // Divided by x^8 + x^4 + x^3 + x + 1.
            let mut r = carryless(x as u64, n as u64) as u32;
            for k in (8..12).rev() { if r >> k & 1 != 0 { r ^= 0x11b << (k - 8) } }
            assert_eq!(times(x as u8, n as u8) as u32, r);
        } }
    }

    #[test]
    fn boxes() {
        let [f, b] = sbox();
        assert_eq!((f[0], f[1], f[0x53], f[0xff]), (0x63, 0x7c, 0xed, 0x16));
        for k in 0..=255u8 { assert_eq!(b[f[k as usize] as usize], k) }
        let v = 0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100;
        assert_eq!(aes(aes(v, false), true), v);
        assert_eq!(mix(mix(v, [2, 3, 1, 1]), [14, 11, 13, 9]), v);
    }

    /// Every number of 16 bits survives the way to 32 bits and back, with every way to round.
    #[test]
    fn halves_survive() {
        let c = Cpu::default();
        for h in 0..=u16::MAX {
            let s = half_to_single(h);
            for how in 0..4 { assert_eq!(single_to_half(&c, s, how), if h & 0x7fff > 0x7c00 { h | 0x200 } else { h }) }
        }
    }

    #[test]
    fn rounded_to_halves() {
        let mut c = Cpu::default();
        let half = |c: &Cpu, v: f32, how| single_to_half(c, v.to_bits(), how);
        // Between 1 and the next: nearest, down, up, to zero.
        let (low, middle, high) = (1.0001f32, 1.0 + 1.0 / 2048.0, 1.0009f32);
        for (v, want) in [(low, [0, 0, 1, 0]), (middle, [0, 0, 1, 0]), (high, [1, 0, 1, 0]), (middle + 1.0 / 1024.0, [2, 1, 2, 1])] {
            for (how, want) in want.into_iter().enumerate() { assert_eq!(half(&c, v, how as u128), 0x3c00 + want, "{v} {how}") }
        }
        assert_eq!((half(&c, -low, 1), half(&c, -low, 2)), (0xbc01, 0xbc00));
        assert_eq!([65519.0, 65520.0, 1e9].map(|v| half(&c, v, 0)), [0x7bff, 0x7c00, 0x7c00]);
        assert_eq!((half(&c, 1e9, 3), half(&c, -1e9, 2), half(&c, -1e9, 1)), (0x7bff, 0xfbff, 0xfc00));
        // The smallest there is, and half of it.
        assert_eq!((half(&c, 2f32.powi(-24), 0), half(&c, 2f32.powi(-25), 0), half(&c, 2f32.powi(-25), 2)), (1, 0, 1));
        // As MXCSR says.
        c.mxcsr = 0x1f80 | 2 << 13;
        assert_eq!(half(&c, low, 4), 0x3c01);
    }
}
