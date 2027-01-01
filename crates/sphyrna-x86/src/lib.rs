//! The state of an x86-64 processor, and a slow interpreter that says what each
//! instruction does. The translator is tested against it, and uses it for
//! instructions it has no template for. `sys` adds what only a whole machine needs.
mod f80;
mod interp;
pub mod mmx;
mod numbers;
pub mod segments;
mod simd;
mod sse;
mod strings;
pub mod sys;
#[cfg(test)]
mod programs;
mod x87;

pub use iced_x86;
pub use f80::{Rounding, F80};
pub use numbers::mask;
pub use segments::{Segment, FIRST_TLS, LOCAL};
pub use x87::{constant, restore as restore_fp, save as save_fp, xrestore, xsave, Fpu, XSAVE_SIZE};
pub use interp::{cond, cpuid, decoder_bits, level, limit, narrow, step, Trap};
pub use simd::{Fused, base, high_imm, is_vex, shape, Shape};

/// Flags are kept in the arm64 layout: N = SF, Z = ZF, C = CF, V = OF.
pub const N: u64 = 1 << 31;
pub const Z: u64 = 1 << 30;
pub const C: u64 = 1 << 29;
pub const V: u64 = 1 << 28;

/// The translator addresses these fields by offset; see the tests below.
#[repr(C, align(16))]
#[derive(Clone)]
pub struct Cpu {
    pub gpr: [u64; 16],
    pub rip: u64,
    pub nzcv: u64,
    /// PF is the parity of the low byte.
    pub pf: u64,
    /// AF is bit 4.
    pub af: u64,
    pub fs: u64,
    pub gs: u64,
    pub df: u64,
    /// Other threads can see this memory, so accesses must be ordered as on x86.
    pub ordered: u64,
    /// For the translator.
    pub jit: [u64; 8],
    pub xmm: [u128; 16],
    pub mxcsr: u32,
    /// Set from outside when translated code should come back soon.
    pub pending: u64,
    /// While other code than translated code works for the instruction there: its address.
    pub outside: u64,
    /// The upper halves of YMM0 to YMM15.
    pub high: [u128; 16],
    /// The interrupt flag.
    pub iflag: u64,
    /// An interrupt waits for the interrupt flag.
    pub waiting: u64,
    /// Flags that mean nothing to ordinary instructions: `MORE`.
    pub more: u64,
    /// The rest of the processor, if there is a whole machine around it and not a Linux process.
    pub sys: Option<Box<sys::Sys>>,
    pub kernel_gs: u64,
    pub spill: Spill,
    pub fpu: Fpu,
    /// What the code is for: 64, 32 or 16 bits.
    pub bits: u8,
    /// Addresses in ES, CS, SS and DS are addresses in memory, and all of it can be reached. So it is in 64-bit code.
    pub flat: bool,
    /// ES, CS, SS, DS, FS, GS. The bases of the last two are in `fs` and `gs`.
    pub seg: [Segment; 6],
    /// Descriptors that a thread of a 32-bit program of Linux has for itself.
    pub tls: [u64; 3],
}
/// Where translated code for a machine leaves what it is working on while the TLB is filled.
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
pub struct Spill { pub v: [u128; 16], pub x: [u64; 8] }

/// In a program for 8086.
pub const VM: u64 = 1 << 17;
/// TF, IOPL, NT, RF, AC and ID.
pub const MORE: u64 = 1 << 8 | 3 << 12 | 1 << 14 | 1 << 16 | 1 << 18 | 1 << 21;

impl Default for Cpu {
    fn default() -> Self {
        Cpu { gpr: [0; 16], rip: 0, nzcv: 0, pf: 1, af: 0, fs: 0, gs: 0, df: 0, ordered: 0,
              jit: [0; 8], xmm: [0; 16], mxcsr: 0x1f80, pending: 0, outside: 0, high: [0; 16],
              iflag: 1, waiting: 0, more: 0, sys: None, kernel_gs: 0, spill: Spill::default(), fpu: Fpu::default(),
              bits: 64, flat: true, seg: [Segment::flat(0x2b, 0xc0f3), Segment::flat(0x33, 0xa0fb), Segment::flat(0x2b, 0xc0f3), Segment::flat(0x2b, 0xc0f3),
                Segment::flat(0, 0), Segment::flat(0, 0)], tls: [0; 3] }
    }
}

impl Cpu {
    pub fn cf(&self) -> bool { self.nzcv & C != 0 }
    pub fn zf(&self) -> bool { self.nzcv & Z != 0 }
    pub fn sf(&self) -> bool { self.nzcv & N != 0 }
    pub fn of(&self) -> bool { self.nzcv & V != 0 }
    pub fn parity(&self) -> bool { (self.pf as u8).count_ones() % 2 == 0 }

    pub fn set_flag(&mut self, bit: u64, on: bool) {
        if on { self.nzcv |= bit } else { self.nzcv &= !bit }
    }

    pub fn rflags(&self) -> u64 {
        2 | self.iflag << 9 | self.more | self.cf() as u64 | (self.parity() as u64) << 2 | (self.af & 0x10)
            | (self.zf() as u64) << 6 | (self.sf() as u64) << 7 | (self.df & 1) << 10
            | (self.of() as u64) << 11
    }

    pub fn set_rflags(&mut self, f: u64) {
        self.set_flag(C, f & 1 != 0);
        self.pf = if f & 4 != 0 { 0 } else { 1 };
        self.af = f & 0x10;
        self.set_flag(Z, f & 0x40 != 0);
        self.set_flag(N, f & 0x80 != 0);
        self.df = f >> 10 & 1;
        self.set_flag(V, f & 0x800 != 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn layout() {
        assert_eq!(offset_of!(Cpu, rip), 128);
        assert_eq!(offset_of!(Cpu, nzcv), 136);
        assert_eq!(offset_of!(Cpu, fs), 160);
        assert_eq!(offset_of!(Cpu, jit), 192);
        assert_eq!(offset_of!(Cpu, xmm), 256);
        assert_eq!(offset_of!(Cpu, pending), 520);
        assert_eq!(offset_of!(Cpu, outside), 528);
        assert_eq!(offset_of!(Cpu, high), 544);
        assert_eq!(offset_of!(Cpu, iflag), 800);
        assert_eq!(offset_of!(Cpu, waiting), 808);
        assert_eq!(offset_of!(Cpu, more), 816);
        assert_eq!(offset_of!(Cpu, kernel_gs), 832);
    }

    #[test]
    fn rflags_round_trip() {
        let mut c = Cpu::default();
        for f in 0..4096u64 {
            let f = f & 0xcd5 | 0x202;
            c.set_rflags(f);
            assert_eq!(c.rflags(), f);
        }
    }
}
