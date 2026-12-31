//! Functions of numbers only. What each of them does is proven for all arguments that are allowed: see `proofs/a64`.
//! That needs this file to use nothing else of the crate, and functions that do not call each other.

/// Can `v` be the constant of an addition? It has 12 bits, or 24 of which the lower half is clear.
pub fn fits12(v: u64) -> bool { v < 4096 || v & 0xfff == 0 && v < 4096 << 12 }
/// Can `off` be the offset of a load of `1 << size` bytes? It is small, or a multiple of the size.
pub fn fits_mem(size: u32, off: i64) -> bool { off >= -256 && off < 256 || off >= 0 && off & ((1i64 << size) - 1) == 0 && off >> size < 4096 }
