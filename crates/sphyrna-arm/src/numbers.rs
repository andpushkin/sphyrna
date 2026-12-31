//! Functions of numbers only. What each of them does is proven for all arguments that are allowed: see `proofs/arm`.
//! That needs this file to use nothing else of the crate, and functions that do not call each other.

/// `n` bits of `i` from `at`.
#[inline(always)]
pub fn bits(i: u32, at: u32, n: u32) -> u32 { i >> at & ((1 << n) - 1) }
#[inline(always)]
pub fn bit(i: u32, at: u32) -> bool { i >> at & 1 != 0 }
/// The low `n` bits of `v`, as a signed number.
#[inline(always)]
pub fn signed(v: u64, n: u32) -> u64 { ((v << (64 - n)) as i64 >> (64 - n)) as u64 }

/// N, Z, C and V, which are the bits 3 to 0, as `lahf` and `seto al` leave them.
pub fn flags(v: u32) -> u64 { let v = v as u64; (v >> 3 & 1) << 15 | (v >> 2 & 1) << 14 | (v >> 1 & 1) << 8 | v & 1 }
/// The other way round.
pub fn nzcv(f: u64) -> u32 { ((f >> 15 & 1) << 3 | (f >> 14 & 1) << 2 | (f >> 8 & 1) << 1 | f & 1) as u32 }

pub fn cond_holds(c: u32, nzcv: u32) -> bool {
    let n = nzcv & 8 != 0;
    let z = nzcv & 4 != 0;
    let cc = nzcv & 2 != 0;
    let v = nzcv & 1 != 0;
    let r = match c >> 1 { 0 => z, 1 => cc, 2 => n, 3 => v, 4 => cc && !z, 5 => n == v, 6 => n == v && !z, _ => return true };
    r != (c & 1 != 0)
}

/// N and Z of a result; C and V are clear.
pub fn logic_flags(v: u64, wide: bool) -> u32 {
    let v = if wide { v } else { v << 32 };
    (v >> 63) as u32 * 8 + if v == 0 { 4 } else { 0 }
}

/// `lsl`, `lsr`, `asr` or `ror` by less than the width.
pub fn shift(v: u64, kind: u32, n: u32, wide: bool) -> u64 {
    if wide { match kind { 0 => v << n, 1 => v >> n, 2 => (v as i64 >> n) as u64, _ => v >> n | v << (64 - n & 63) } }
    else { let v = v as u32; (match kind { 0 => v << n, 1 => v >> n, 2 => (v as i32 >> n) as u32, _ => v >> n | v << (32 - n & 31) }) as u64 }
}
/// Extended as `uxtb` to `sxtx`, then shifted.
pub fn extend(v: u64, kind: u32, by: u32) -> u64 {
    let s = 64 - (8u32 << (kind & 3));
    (if kind & 4 != 0 { ((v << s) as i64 >> s) as u64 } else { v << s >> s }) << by
}

/// Element `k` of `1 << s` bytes.
pub fn el(v: u128, s: u32, k: u32) -> u64 { let n = 8 << s; (v >> (n * k)) as u64 & (u64::MAX >> (64 - n)) }
/// 32 bits of a vector.
pub fn word(v: u128, k: u32) -> u32 { (v >> (32 * k)) as u32 }

/// The number of a system register, as `mrs` and `msr` have it.
pub const fn key(op0: u32, op1: u32, crn: u32, crm: u32, op2: u32) -> u32 { op0 << 14 | op1 << 11 | crn << 7 | crm << 3 | op2 }
