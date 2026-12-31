//! Functions of numbers only. What each of them does is proven for all arguments that are allowed: see `proofs/x86`.
//! That needs this file to use nothing else of the crate, and functions that do not call each other.

/// The low `size` bytes.
pub fn mask(size: usize) -> u64 { if size >= 8 { u64::MAX } else { (1 << (size * 8)) - 1 } }
/// The low `size` bytes of `v`, as a signed number.
pub fn sext(v: u64, size: usize) -> i64 { (v << (64 - size * 8)) as i64 >> (64 - size * 8) }
/// Element `k` of `size` bytes.
pub fn element(v: u128, size: u32, k: u32, signed: bool) -> i64 {
    let x = (v >> (8 * size * k)) as u64;
    let s = 64 - 8 * size;
    if signed { (x << s) as i64 >> s } else { (x << s >> s) as i64 }
}

/// Twice `x`, as AES multiplies.
pub fn times2(x: u8) -> u8 { x << 1 ^ (x >> 7) * 0x1b }

/// Sizes of the software TLB and of the table for jumps, and which of the entries is for an address.
pub const TLB_BITS: u32 = 12;
pub const LUT_BITS: u32 = 13;
pub fn tlb_slot(a: u64) -> usize { (a >> 12) as usize & ((1 << TLB_BITS) - 1) }
pub fn lut_slot(a: u64) -> usize { (a ^ a >> 12) as usize & ((1 << LUT_BITS) - 1) }
/// Are the upper 17 bits the same?
pub fn canonical(a: u64) -> bool { (a << 16) as i64 >> 16 == a as i64 }

/// Lower half of the address in a descriptor, and the last byte of the segment.
pub fn base_of(d: u64) -> u64 { d >> 16 & 0xff_ffff | (d >> 56) << 24 }
pub fn limit_of(d: u64) -> u32 {
    let l = (d & 0xffff | d >> 32 & 0xf_0000) as u32;
    if d >> 55 & 1 != 0 { l << 12 | 0xfff } else { l }
}
