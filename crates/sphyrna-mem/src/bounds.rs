//! What the safety of every access to the guest's memory comes down to.
//!
//! This file stands alone, without anything from other files or crates, because it is also given to Anneal by itself:
//! `proofs/bounds` says in Lean what the functions here do, and proves it.

/// Whether `len` bytes at `at` are all inside of a memory of `size` bytes. The sum may be more than 64 bits hold.
pub fn fits(at: u64, len: u64, size: u64) -> bool {
    (len <= size) & (at <= size.wrapping_sub(len))
}

#[cfg(test)]
#[test]
fn at_the_edges() {
    for (at, len, size, yes) in [(0, 0, 0, true), (0, 1, 0, false), (1, 0, 0, false), (4096, 0, 4096, true), (4088, 8, 4096, true), (4089, 8, 4096, false),
        (u64::MAX, 1, 4096, false), (u64::MAX, 2, u64::MAX, false), (1, u64::MAX, 4096, false), (0, u64::MAX, u64::MAX, true), (1, u64::MAX, u64::MAX, false)] {
        assert_eq!(fits(at, len, size), yes, "{len} bytes at {at} in {size}")
    }
}
