//! The state of an x86-64 processor in user mode, and a slow interpreter that
//! says what each instruction does. The translator is tested against it, and
//! uses it for instructions it has no template for.
mod f80;
mod interp;
mod simd;
mod sse;
mod strings;
mod x87;

pub use iced_x86;
pub use f80::F80;
pub use x87::{restore as restore_fp, save as save_fp, xrestore, xsave, Fpu, XSAVE_SIZE};
pub use interp::{cond, cpuid, level, limit, step, Trap};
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
    pub fpu: Fpu,
}

impl Default for Cpu {
    fn default() -> Self {
        Cpu { gpr: [0; 16], rip: 0, nzcv: 0, pf: 1, af: 0, fs: 0, gs: 0, df: 0, ordered: 0,
              jit: [0; 8], xmm: [0; 16], mxcsr: 0x1f80, pending: 0, outside: 0, high: [0; 16], fpu: Fpu::default() }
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
        0x202 | self.cf() as u64 | (self.parity() as u64) << 2 | (self.af & 0x10)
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
