//! Functions of numbers only. What each of them does is proven for all arguments that are allowed: see `proofs/linux`.
//! That needs this file to use nothing else of the crate, and functions that do not call each other.

/// The end of the page that `v` is in, or `v` if a page begins there. 0 if that is beyond all addresses.
pub fn up(v: u64) -> u64 { ((v >> 12) + if v & 4095 != 0 { 1 } else { 0 }) << 12 }

/// Signal `s` in a set of signals.
pub const fn bit(s: i32) -> u64 { 1 << (s - 1) as u32 }

/// Flags of `open` that x86-64 has at other places than arm64: O_DIRECTORY and O_NOFOLLOW change places with O_DIRECT and O_LARGEFILE.
/// So this goes both ways.
pub fn open_flags(f: u64) -> u64 { f & !0o740000 | (f & 0o140000) << 2 | f >> 2 & 0o140000 }
