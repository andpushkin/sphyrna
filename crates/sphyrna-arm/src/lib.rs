//! The state of an arm64 processor, and a slow interpreter that says what each instruction does.
//! The translator for x86-64 hosts is tested against it, and uses it for instructions it has no template for.
//!
//! It is a processor of level ARMv8.0 with the atomics and PAN of 8.1, CRC32, AES, SHA-1, SHA-256 and `LDAPR`.
//! There is EL0 and EL1, and 4 KiB pages.
pub mod fp;
mod int;
pub mod mmu;
mod run;
mod simd;
pub mod sys;

pub use int::{cond_holds, mask as logical_mask, step};
pub use run::{finish, run};
pub use simd::constant;
pub use mmu::{Access, Leaf};
pub use sys::{Note, Sys};

/// Flags as `lahf` and `seto al` leave them in `ax` on x86-64, because the translator writes them.
pub const N: u64 = 1 << 15;
pub const Z: u64 = 1 << 14;
pub const C: u64 = 1 << 8;
pub const V: u64 = 1;

/// Why an instruction did not finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trap {
    Undefined,
    Svc(u16),
    Hvc(u16),
    Smc(u16),
    Brk(u16),
    /// A system instruction that EL0 may not use, with its syndrome.
    System(u32),
    /// Floating point is switched off.
    NoFp,
    /// An address, and the low bits of the syndrome.
    Data(u64, u32),
    Fetch(u64, u32),
    Unaligned,
    /// Nothing to do until an interrupt comes.
    Wait,
}
pub type R<T = ()> = Result<T, Trap>;

/// What comes after a field of this type begins a page.
#[repr(align(4096))]
pub struct Page;

/// The translator addresses these fields by offset. They are on three pages, because translated code gets no more than it needs:
/// that of programs may write to the first only.
#[repr(C, align(4096))]
pub struct Cpu {
    /// The last one is the stack pointer in use.
    pub x: [u64; 32],
    pub pc: u64,
    pub flags: u64,
    /// The thread pointers TPIDR_EL0 and TPIDRRO_EL0.
    pub thread: [u64; 2],
    pub fpcr: u32,
    pub fpsr: u32,
    /// What the last load-exclusive read: address (1: nothing), and up to two values.
    pub exclusive: [u64; 3],
    /// For the translator.
    pub jit: [u64; 32],
    pub v: [u128; 32],

    second: [Page; 0],
    /// Set from outside when translated code should come back soon.
    pub pending: u64,

    /// What programs of the guest must not reach.
    third: [Page; 0],
    pub sp_el0: u64,
    /// The thread pointer TPIDR_EL1.
    pub kernel_thread: u64,
    /// The exception level, and whether EL1 uses its own stack pointer.
    pub el: u64,
    pub own_sp: u64,
    pub sp_el1: u64,
    /// Bits 9 to 6: D, A, I, F.
    pub daif: u64,
    /// PAN, as bit 22.
    pub pan: u64,
    /// An interrupt waits, as far as is known.
    pub waiting: u64,
    pub elr: u64,
    pub spsr: u64,
    pub esr: u64,
    pub far: u64,
    /// On pages of its own, so that translated code can be kept away from it.
    pub sys: Sys,
}

impl Cpu {
    pub fn new(sys: Sys) -> Cpu {
        Cpu { x: [0; 32], pc: 0, flags: 0, thread: [0; 2], fpcr: 0, fpsr: 0, exclusive: [1, 0, 0], jit: [0; 32], v: [0; 32],
              second: [], pending: 0, third: [], sp_el0: 0, kernel_thread: 0, el: 1, own_sp: 1, sp_el1: 0, daif: 0x3c0, pan: 0, waiting: 0, elr: 0, spsr: 0, esr: 0, far: 0, sys }
    }
    /// N, Z, C and V as the bits 3 to 0.
    pub fn nzcv(&self) -> u32 {
        let f = self.flags;
        ((f >> 15 & 1) << 3 | (f >> 14 & 1) << 2 | (f >> 8 & 1) << 1 | f & 1) as u32
    }
    pub fn set_nzcv(&mut self, v: u32) { self.flags = flags(v) }
}
pub fn flags(v: u32) -> u64 { let v = v as u64; (v >> 3 & 1) << 15 | (v >> 2 & 1) << 14 | (v >> 1 & 1) << 8 | v & 1 }

/// `n` bits of `i` from `at`.
#[inline(always)]
pub fn bits(i: u32, at: u32, n: u32) -> u32 { i >> at & ((1 << n) - 1) }
#[inline(always)]
pub fn bit(i: u32, at: u32) -> bool { i >> at & 1 != 0 }
/// The low `n` bits of `v`, as a signed number.
#[inline(always)]
pub fn signed(v: u64, n: u32) -> u64 { ((v << (64 - n)) as i64 >> (64 - n)) as u64 }
