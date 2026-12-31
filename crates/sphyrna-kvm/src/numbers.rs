//! Functions of numbers only. What each of them does is proven for all arguments that are allowed: see `proofs/kvm`.
//! That needs this file to use nothing else of the crate, and functions that do not call each other.

/// The number that KVM has for the register at offset `at` of the registers of arm64.
pub const fn register(at: u64) -> u64 { 0x6030_0000_0010_0000 | at >> 2 }

/// Control of the host's floating-point unit for that of arm64. All exceptions but the one for invalid operations are masked.
/// arm64 rounds to nearest, up, down, to zero; the host has the two in the middle the other way round.
pub fn control(fpcr: u32) -> u32 { 0x1f00 | (fpcr >> 22 & 1) << 14 | (fpcr >> 23 & 1) << 13 }

/// Entry of a page table of the host, which has four levels.
pub fn index(va: u64, level: u32) -> usize { (va >> (12 + 9 * (level - 1)) & 511) as usize }

/// Entries of the table of jumps, and which of them is for an address.
pub const JUMP_SLOTS: usize = 1 << 19;
pub fn slot(at: u64) -> usize { at as usize >> 2 & (JUMP_SLOTS - 1) }
/// Entries of the tables of pages with code.
pub const PAGE_SLOTS: usize = 1 << 14;
pub fn page_slot(va: u64) -> usize { (va >> 12) as usize & (PAGE_SLOTS - 1) }

/// Entries of the table of code by its address, of 16 bytes. Those of a page are next to each other.
pub const CALL_SLOTS: usize = 1 << 16;

/// A vector whose elements are all the same.
pub const fn each(b: u8) -> u128 { b as u128 * 0x0101_0101_0101_0101_0101_0101_0101_0101 }
pub const fn halves(b: u16) -> u128 { b as u128 * 0x0001_0001_0001_0001_0001_0001_0001_0001 }
pub const fn words(b: u32) -> u128 { b as u128 * 0x0000_0001_0000_0001_0000_0001_0000_0001 }
pub const fn quads(b: u64) -> u128 { b as u128 | (b as u128) << 64 }

/// Is the arm64 instruction `i` a branch, one for the system, or one that causes an exception?
pub fn is_branch(i: u32) -> bool { i >> 26 & 7 == 5 }
/// A branch to a place that is in the instruction, which leaves no address to come back to.
pub fn is_direct(i: u32) -> bool { matches!(i >> 24, 0x14..=0x17 | 0x34..=0x37 | 0xb4..=0xb7 | 0x54) }
/// Nothing after it belongs to the block.
pub fn ends(i: u32) -> bool { matches!(i >> 24, 0x14..=0x17 | 0x94..=0x97 | 0xd4 | 0xd6 | 0xd7) || i == 0 }
/// Does it need the flags?
pub fn reads_flags(i: u32) -> bool {
    match i >> 24 & 31 {
        // Instructions of the system may cause an exception, which saves them.
        0b10100 | 0b10101 => matches!(i >> 24, 0x54 | 0xd4 | 0xd5),
        0b11010 => matches!(i >> 21 & 7, 0 | 2 | 4),
        0b11110 => i >> 24 == 0x1e && i >> 21 & 1 != 0 && matches!(i >> 10 & 3, 1 | 3),
        _ => false,
    }
}
