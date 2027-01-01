//! MMX: vectors of 64 bits in the registers of x87, and what moves between them and XMM registers.
//! Nearly all of it is done by the instructions of SSE2 with the same names.
use crate::f80::F80;
use crate::interp::{address, load, narrow, op_size, reg, set_reg, store, Trap};
use crate::sse::{get as wide, lane};
use crate::Cpu;
use iced_x86::{Instruction, Mnemonic, OpKind};

/// Does it read or write one of these registers?
pub fn is_mmx(i: &Instruction) -> bool { (0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Register && i.op_register(n).is_mm()) }

impl Cpu {
    /// Every use of MMX makes all registers valid, and the first one that of the number 0.
    fn begin_mmx(&mut self) { (self.fpu.top, self.fpu.used) = (0, 0xff) }
    fn set_mm(&mut self, n: usize, v: u64) { self.fpu.r[n] = F80 { m: v, se: 0xffff } }
}

/// The operand, with zeros above it.
fn get(c: &Cpu, i: &Instruction, n: u32) -> u64 {
    match i.op_kind(n) {
        OpKind::Register if i.op_register(n).is_mm() => c.fpu.r[i.op_register(n).number()].m,
        OpKind::Register if i.op_register(n).is_xmm() => c.xmm[i.op_register(n).number()] as u64,
        OpKind::Register => reg(c, i.op_register(n)),
        OpKind::Memory => load(c, address(c, i), i.memory_size().size()),
        _ => i.immediate(n),
    }
}

pub(crate) fn step(c: &mut Cpu, i: &Instruction) -> Result<(), Trap> {
    use Mnemonic::*;
    let m = i.mnemonic();
    // Memory first: after a fault nothing may have changed.
    let b = if i.op_count() > 1 { get(c, i, 1) } else { 0 };
    if matches!(m, Maskmovq | Maskmovdqu) {
        // To where (R/E)DI points: the bytes that the mask selects.
        let mask = match i.op0_kind() { OpKind::MemorySegDI => 0xffff, OpKind::MemorySegEDI => 0xffff_ffff, _ => u64::MAX };
        let at = (c.gpr[7] & mask).wrapping_add(c.base(i.memory_segment()));
        let (a, which) = if m == Maskmovq { (b as u128, get(c, i, 2) as u128) } else { (wide(c, i, 1), wide(c, i, 2)) };
        for k in 0..16 { if which >> (8 * k + 7) & 1 != 0 { store(c, if narrow(i) { at.wrapping_add(k) & 0xffff_ffff } else { at.wrapping_add(k) }, 1, (a >> (8 * k)) as u64 & 0xff) } }
        if m == Maskmovq { c.begin_mmx() }
        return Ok(())
    }
    let imm = if i.op_count() > 2 { i.immediate(2) as u32 & 0xff } else { 0 };
    let d = i.op0_register();
    if i.op0_kind() == OpKind::Memory {
        // movd, movq, movntq
        store(c, address(c, i), i.memory_size().size(), b);
        c.begin_mmx();
        return Ok(())
    }
    let n = d.number();
    match m {
        Movd | Movq => if d.is_mm() { c.set_mm(n, if op_size(i, 1) == 4 { b & 0xffff_ffff } else { b }) } else { set_reg(c, d, if op_size(i, 0) == 4 { b & 0xffff_ffff } else { b }) },
        Movq2dq => c.xmm[n] = b as u128,
        Movdq2q => c.set_mm(n, b),
        Pmovmskb => set_reg(c, d, (0..8).fold(0, |r, k| r | (b >> (8 * k + 7) & 1) << k)),
        Pextrw => set_reg(c, d, b >> (16 * (imm & 3)) & 0xffff),
        Pinsrw => { let s = 16 * (imm & 3); let a = c.fpu.r[n].m; c.set_mm(n, a & !(0xffff << s) | (b & 0xffff) << s) }
        // Two integers on one side.
        Cvtpi2ps => { let r = lane(c, Cvtdq2ps, 8, 0, b as u128, 0).unwrap(); c.xmm[n] = c.xmm[n] >> 64 << 64 | r & u64::MAX as u128 }
        Cvtpi2pd => c.xmm[n] = lane(c, Cvtdq2pd, 8, 0, b as u128, 0).unwrap(),
        Cvtps2pi | Cvttps2pi | Cvtpd2pi | Cvttpd2pi => {
            let b = wide(c, i, 1);
            let how = match m { Cvtps2pi => Cvtps2dq, Cvttps2pi => Cvttps2dq, Cvtpd2pi => Cvtpd2dq, _ => Cvttpd2dq };
            let r = lane(c, how, 16, 0, b, 0).unwrap();
            c.set_mm(n, r as u64)
        }
        _ => {
            let (a, b) = (c.fpu.r[n].m as u128, b as u128);
            let both = a | b << 64;
            let r = match m {
                // They take both operands together for what SSE2 does with one.
                Packsswb | Packuswb | Packssdw | Phaddw | Phaddd | Phaddsw | Phsubw | Phsubd | Phsubsw => lane(c, m, 8, both, both, 0),
                Punpckhbw => lane(c, Punpcklbw, 8, a >> 32, b >> 32, 0),
                Punpckhwd => lane(c, Punpcklwd, 8, a >> 32, b >> 32, 0),
                Punpckhdq => lane(c, Punpckldq, 8, a >> 32, b >> 32, 0),
                Pshufw => lane(c, Pshuflw, 8, a, b, imm as u128),
                // Three bits of each count here.
                Pshufb => lane(c, m, 8, a, b & 0x8787_8787_8787_8787, 0),
                Palignr => Some(if imm < 16 { (b | a << 64) >> (8 * imm) } else { 0 }),
                _ => lane(c, m, 8, a, b, 0),
            };
            let r = r.ok_or(Trap::Unsupported)? as u64;
            c.set_mm(n, r)
        }
    }
    // Conversions from memory leave x87 alone.
    if !(matches!(m, Cvtpi2pd | Cvtpi2ps) && i.op1_kind() == OpKind::Memory) { c.begin_mmx() }
    Ok(())
}
