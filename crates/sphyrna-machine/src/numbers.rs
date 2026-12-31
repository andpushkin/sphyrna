//! Functions of numbers only. What each of them does is proven for all arguments that are allowed: see `proofs/machine`.
//! That needs this file to use nothing else of the crate, and functions that do not call each other.

/// The number of a processor as its registers have it: 16 of them are a group.
pub const fn number(n: usize) -> u32 { ((n as u32) >> 4) << 8 | n as u32 & 15 }
