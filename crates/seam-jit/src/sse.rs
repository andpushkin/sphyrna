//! Templates for SSE and SSE2. Scratch registers: v0-v5, x0-x5.
//!
//! One known difference from x86: where both give a NaN, its sign and payload
//! can differ, as arm64 makes a positive NaN and x86 a negative one.
use crate::block::*;
use crate::int::Addr;
use seam_a64::{cc, Sh, F_ADD, F_CMEQ, F_CMGE, F_CMGT, F_DIV, F_MUL, F_SUB, R, ZR};
use seam_x86::iced_x86::{Code, Instruction, Mnemonic, OpKind, Register};

impl Tr {
    /// Load `1 << size` bytes, the rest of the register becomes zero.
    fn vload(&mut self, size: u32, v: R, i: &Instruction) {
        if !self.ordered {
            match self.addr(size, i) {
                Addr::Off(b, o) => { self.a.vmem_i(true, size, v, b, o); }
                Addr::Index(b, x, s) => self.a.vmem_r(true, size, v, b, x, s),
            }
            return;
        }
        // There is no ordered load of a vector: two halves.
        let b = self.full(i);
        self.load_at(size.min(3), 1, Addr::Off(b, 0));
        if size == 4 {
            self.a.add_i(true, 5, b, 8);
            self.load_at(3, 2, Addr::Off(5, 0));
        }
        if size == 2 { self.a.fgen(false, false, 7, v, 1) } else { self.a.fgen(true, true, 7, v, 1) }
        if size == 4 { self.a.ins_r(3, v, 1, 2) }
    }
    fn vstore(&mut self, size: u32, v: R, i: &Instruction) {
        if !self.ordered {
            match self.addr(size, i) {
                Addr::Off(b, o) => { self.a.vmem_i(false, size, v, b, o); }
                Addr::Index(b, x, s) => self.a.vmem_r(false, size, v, b, x, s),
            }
            return;
        }
        let b = self.full(i);
        if size == 2 { self.a.fgen(false, false, 6, 1, v) } else { self.a.fgen(true, true, 6, 1, v) }
        if size == 4 {
            // Both parts can fault, but neither changes the guest's registers.
            self.a.umov(3, 2, v, 1);
            self.a.add_i(true, 5, b, 8);
        }
        self.store_at(size.min(3), 1, Addr::Off(b, 0));
        if size == 4 { self.store_at(3, 2, Addr::Off(5, 0)) }
    }
    /// The register with operand `n`, loaded into `v` if it is in memory.
    fn vsrc(&mut self, size: u32, v: R, i: &Instruction, n: u32) -> R {
        if i.op_kind(n) == OpKind::Memory { self.vload(size, v, i); v } else { xmm(i.op_register(n)) }
    }

    /// Conversions to integers give 0x80000000 for what does not fit.
    fn to_int(&mut self, d: R, s: R, wide: bool, dbl: bool, how: u32) {
        self.clobber();
        self.a.fgen(true, dbl, how, 1, s);
        if wide {
            self.a.imm(2, 1 << 63);
            self.a.sub_i(true, 3, 2, 1);
            self.a.subs(true, ZR, 1, 3, Sh::Lsl, 0);
            self.a.fccmp(dbl, s, s, 1, cc::NE);
        } else {
            self.a.imm(2, 1 << 31);
            self.a.cmp_sxtw(1, 1);
            self.a.fccmp(dbl, s, s, 1, cc::EQ);
        }
        self.a.csel(wide, 0, d, 1, 2, cc::VC);
    }

    pub fn vector(&mut self, i: &Instruction) -> bool {
        use Mnemonic::*;
        let m = i.mnemonic();
        for n in 0..i.op_count() {
            if i.op_kind(n) == OpKind::Register && i.op_register(n).is_mm() { return false }
        }
        if matches!(i.code(), Code::Movsd_m32_m32 | Code::Cmpsd_m32_m32) { return false }
        let to_mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
        let from_mem = i.op_count() > 1 && i.op1_kind() == OpKind::Memory;
        let gpr_of = |r: Register| gpr(r.full_register().number());

        // Moves, and results in general registers.
        match m {
            Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu | Movntdq | Movntps | Movntpd => {
                if to_mem { self.vstore(4, xmm(i.op1_register()), i) }
                else if from_mem { self.vload(4, xmm(i.op0_register()), i) }
                else { self.a.vmov(xmm(i.op0_register()), xmm(i.op1_register())) }
                return true;
            }
            Movss | Movsd => {
                let z = if m == Movss { 2 } else { 3 };
                if to_mem { self.vstore(z, xmm(i.op1_register()), i) }
                else if from_mem { self.vload(z, xmm(i.op0_register()), i) }
                else { self.a.ins(z, xmm(i.op0_register()), 0, xmm(i.op1_register()), 0) }
                return true;
            }
            Movd | Movq => {
                let z = if m == Movd && !matches!(i.code(), Code::Movq_xmm_rm64 | Code::Movq_rm64_xmm) { 2 } else { 3 };
                if to_mem { self.vstore(z, xmm(i.op1_register()), i) }
                else if from_mem { self.vload(z, xmm(i.op0_register()), i) }
                else {
                    let (d, s) = (i.op0_register(), i.op1_register());
                    match (d.is_xmm(), s.is_xmm()) {
                        (true, true) => self.a.fmov_dd(xmm(d), xmm(s)),
                        (true, false) => self.a.fgen(z == 3, z == 3, 7, xmm(d), gpr_of(s)),
                        _ => self.a.fgen(z == 3, z == 3, 6, gpr_of(d), xmm(s)),
                    }
                }
                return true;
            }
            Movlps | Movlpd | Movhps | Movhpd => {
                let lane = matches!(m, Movhps | Movhpd) as u32;
                if to_mem {
                    if lane == 0 { self.vstore(3, xmm(i.op1_register()), i) }
                    else { self.a.dup(3, 0, xmm(i.op1_register()), 1); self.vstore(3, 0, i) }
                } else { self.vload(3, 0, i); self.a.ins(3, xmm(i.op0_register()), lane, 0, 0) }
                return true;
            }
            Ucomiss | Comiss | Ucomisd | Comisd => {
                let dbl = matches!(m, Ucomisd | Comisd);
                let b = self.vsrc(2 + dbl as u32, 0, i, 1);
                self.a.fcmp(dbl, xmm(i.op0_register()), b);
                self.set(Flags::Float);
                if self.need(FP) { self.a.cset(PF, cc::VC) }
                if self.need(FA) { self.a.imm(AF, 0) }
                return true;
            }
            Pmovmskb => {
                let (d, s) = (gpr_of(i.op0_register()), xmm(i.op1_register()));
                self.a.vshift(1, 0, 0, s, 7);
                self.a.vshift(3, 1, 0, 0, 7);
                self.a.vshift(3, 2, 0, 0, 14);
                self.a.vshift(3, 3, 0, 0, 28);
                self.a.umov(0, 1, 0, 0);
                self.a.umov(0, d, 0, 8);
                self.a.orr(false, d, 1, d, Sh::Lsl, 8);
                return true;
            }
            Movmskps | Movmskpd => {
                let (d, s) = (gpr_of(i.op0_register()), xmm(i.op1_register()));
                let step = if m == Movmskps { self.a.vshift(1, 2, 0, s, 31); self.a.vshift(3, 3, 0, 0, 31); 2 } else { self.a.vshift(1, 3, 0, s, 63); 1 };
                self.a.umov(0, 1, 0, 0);
                self.a.umov(0, d, 0, 8);
                self.a.orr(false, d, 1, d, Sh::Lsl, step);
                return true;
            }
            Pextrw if !to_mem => {
                self.a.umov(1, gpr_of(i.op0_register()), xmm(i.op1_register()), i.immediate(2) as u32 & 7);
                return true;
            }
            Cvttsd2si | Cvtsd2si | Cvttss2si | Cvtss2si => {
                let dbl = matches!(m, Cvttsd2si | Cvtsd2si);
                let s = self.vsrc(2 + dbl as u32, 0, i, 1);
                self.to_int(gpr_of(i.op0_register()), s, i.op0_register().size() == 8, dbl, if matches!(m, Cvttsd2si | Cvttss2si) { 24 } else { 0 });
                return true;
            }
            _ => {}
        }
        if i.op_count() < 2 || to_mem || !i.op0_register().is_xmm() { return false }
        let d = xmm(i.op0_register());

        // One value, the rest of the destination stays.
        let scalar = match m {
            Addss => Some((2, false)), Subss => Some((3, false)), Mulss => Some((0, false)), Divss => Some((1, false)),
            Addsd => Some((2, true)), Subsd => Some((3, true)), Mulsd => Some((0, true)), Divsd => Some((1, true)),
            _ => None,
        };
        if let Some((op, dbl)) = scalar {
            let z = 2 + dbl as u32;
            let b = self.vsrc(z, 0, i, 1);
            self.a.sf(op, dbl, 0, d, b);
            self.a.ins(z, d, 0, 0, 0);
            return true;
        }
        let packed = match m {
            Addps => Some((F_ADD, 2)), Subps => Some((F_SUB, 2)), Mulps => Some((F_MUL, 2)), Divps => Some((F_DIV, 2)),
            Addpd => Some((F_ADD, 3)), Subpd => Some((F_SUB, 3)), Mulpd => Some((F_MUL, 3)), Divpd => Some((F_DIV, 3)),
            _ => None,
        };
        if let Some((op, z)) = packed {
            let b = self.vsrc(4, 0, i, 1);
            self.a.vf(op, z, d, d, b);
            return true;
        }
        // Lane-wise integers: u, lane size, op of `v3`.
        let lanes = match m {
            Paddb => (0, 0, 0x10), Paddw => (0, 1, 0x10), Paddd => (0, 2, 0x10), Paddq => (0, 3, 0x10),
            Psubb => (1, 0, 0x10), Psubw => (1, 1, 0x10), Psubd => (1, 2, 0x10), Psubq => (1, 3, 0x10),
            Paddsb => (0, 0, 1), Paddsw => (0, 1, 1), Paddusb => (1, 0, 1), Paddusw => (1, 1, 1),
            Psubsb => (0, 0, 5), Psubsw => (0, 1, 5), Psubusb => (1, 0, 5), Psubusw => (1, 1, 5),
            Pcmpeqb => (1, 0, 0x11), Pcmpeqw => (1, 1, 0x11), Pcmpeqd => (1, 2, 0x11),
            Pcmpgtb => (0, 0, 6), Pcmpgtw => (0, 1, 6), Pcmpgtd => (0, 2, 6),
            Pminub => (1, 0, 0xd), Pmaxub => (1, 0, 0xc), Pminsw => (0, 1, 0xd), Pmaxsw => (0, 1, 0xc),
            Pavgb => (1, 0, 2), Pavgw => (1, 1, 2), Pmullw => (0, 1, 0x13),
            Pand | Andps | Andpd => (0, 0, 3), Por | Orps | Orpd => (0, 2, 3), Pxor | Xorps | Xorpd => (1, 0, 3),
            _ => (9, 0, 0),
        };
        if lanes.0 != 9 {
            let same = !from_mem && i.op1_register() == i.op0_register();
            if same && matches!(m, Pxor | Xorps | Xorpd | Psubb | Psubw | Psubd | Psubq) { self.a.vzero(d); return true }
            let b = self.vsrc(4, 0, i, 1);
            self.a.v3(lanes.0, lanes.1, lanes.2, d, d, b);
            return true;
        }

        let imm = if i.op_count() > 2 { i.immediate(2) as u32 & 0xff } else if i.op_kind(1) == OpKind::Immediate8 { i.immediate(1) as u32 & 0xff } else { 0 };
        match m {
            Pandn | Andnps | Andnpd => { let b = self.vsrc(4, 0, i, 1); self.a.vbic(d, b, d) }

            // x86 gives the second operand if the comparison is false, also for NaN and zeros.
            Minss | Maxss | Minsd | Maxsd | Minps | Maxps | Minpd | Maxpd => {
                let z = if matches!(m, Minss | Maxss | Minps | Maxps) { 2 } else { 3 };
                let one = matches!(m, Minss | Maxss | Minsd | Maxsd);
                let b = self.vsrc(if one { z } else { 4 }, 1, i, 1);
                if matches!(m, Minss | Minsd | Minps | Minpd) { self.a.vf(F_CMGT, z, 0, b, d) } else { self.a.vf(F_CMGT, z, 0, d, b) }
                self.a.vbsl(0, d, b);
                if one { self.a.ins(z, d, 0, 0, 0) } else { self.a.vmov(d, 0) }
            }
            Sqrtss | Sqrtsd => {
                let dbl = m == Sqrtsd;
                let b = self.vsrc(2 + dbl as u32, 0, i, 1);
                self.a.fsqrt(dbl, 0, b);
                self.a.ins(2 + dbl as u32, d, 0, 0, 0)
            }
            Sqrtps | Sqrtpd => { let b = self.vsrc(4, 0, i, 1); self.a.v2(1, 1, if m == Sqrtpd { 3 } else { 2 }, 0x1f, d, b) }
            Cmpss | Cmpsd | Cmpps | Cmppd => {
                let z = if matches!(m, Cmpss | Cmpps) { 2 } else { 3 };
                let one = matches!(m, Cmpss | Cmpsd);
                let b = self.vsrc(if one { z } else { 4 }, 1, i, 1);
                match imm & 3 {
                    0 => self.a.vf(F_CMEQ, z, 0, d, b),
                    1 => self.a.vf(F_CMGT, z, 0, b, d),
                    2 => self.a.vf(F_CMGE, z, 0, b, d),
                    _ => {
                        self.a.vf(F_CMEQ, z, 0, d, d);
                        self.a.vf(F_CMEQ, z, 2, b, b);
                        self.a.vand(0, 0, 2);
                    }
                }
                // 3 means unordered, so its result is upside down.
                if (imm & 4 != 0) != (imm & 3 == 3) { self.a.vnot(0, 0) }
                if one { self.a.ins(z, d, 0, 0, 0) } else { self.a.vmov(d, 0) }
            }

            Cvtsi2sd | Cvtsi2ss => {
                let dbl = m == Cvtsi2sd;
                let (s, wide) = if from_mem {
                    let wide = i.memory_size().size() == 8;
                    self.load(2 + wide as u32, 1, i);
                    (1, wide)
                } else { (gpr_of(i.op1_register()), i.op1_register().size() == 8) };
                self.a.fgen(wide, dbl, 2, 0, s);
                self.a.ins(2 + dbl as u32, d, 0, 0, 0)
            }
            Cvtss2sd => { let b = self.vsrc(2, 0, i, 1); self.a.fcvt(true, 0, b); self.a.ins(3, d, 0, 0, 0) }
            Cvtsd2ss => { let b = self.vsrc(3, 0, i, 1); self.a.fcvt(false, 0, b); self.a.ins(2, d, 0, 0, 0) }
            Cvtps2pd => { let b = self.vsrc(3, 0, i, 1); self.a.v2(0, 0, 1, 0x17, d, b) }
            Cvtpd2ps => { let b = self.vsrc(4, 0, i, 1); self.a.v2(0, 0, 1, 0x16, d, b) }
            Cvtdq2ps => { let b = self.vsrc(4, 0, i, 1); self.a.v2(1, 0, 0, 0x1d, d, b) }
            Cvtdq2pd => {
                let b = self.vsrc(3, 0, i, 1);
                self.a.w(0x0f20_a400 | (b as u32) << 5 | d as u32); // sxtl d.2d, b.2s
                self.a.v2(1, 0, 1, 0x1d, d, d)
            }
            Cvttps2dq | Cvtps2dq => {
                let b = self.vsrc(4, 0, i, 1);
                // Only values below 2^31, and no NaN, are converted.
                self.a.movi_top(1, 0x4f);
                self.a.vf(F_CMGT, 2, 1, 1, b);
                if m == Cvttps2dq { self.a.v2(1, 0, 2, 0x1b, 2, b) } else { self.a.v2(1, 0, 0, 0x1a, 2, b) }
                self.a.movi_top(3, 0x80);
                self.a.vbsl(1, 2, 3);
                self.a.vmov(d, 1)
            }

            Movlhps | Unpcklpd | Punpcklqdq => { let b = self.vsrc(4, 0, i, 1); self.a.ins(3, d, 1, b, 0) }
            Movhlps => { let b = xmm(i.op1_register()); self.a.ins(3, d, 0, b, 1) }
            Unpckhpd | Punpckhqdq => { let b = self.vsrc(4, 0, i, 1); self.a.zip(true, 3, d, d, b) }
            Unpcklps | Punpckldq => { let b = self.vsrc(4, 0, i, 1); self.a.zip(false, 2, d, d, b) }
            Unpckhps | Punpckhdq => { let b = self.vsrc(4, 0, i, 1); self.a.zip(true, 2, d, d, b) }
            Punpcklbw => { let b = self.vsrc(4, 0, i, 1); self.a.zip(false, 0, d, d, b) }
            Punpckhbw => { let b = self.vsrc(4, 0, i, 1); self.a.zip(true, 0, d, d, b) }
            Punpcklwd => { let b = self.vsrc(4, 0, i, 1); self.a.zip(false, 1, d, d, b) }
            Punpckhwd => { let b = self.vsrc(4, 0, i, 1); self.a.zip(true, 1, d, d, b) }
            Shufps => {
                let b = self.vsrc(4, 0, i, 1);
                self.a.dup(2, 1, d, imm & 3);
                self.a.ins(2, 1, 1, d, imm >> 2 & 3);
                self.a.ins(2, 1, 2, b, imm >> 4 & 3);
                self.a.ins(2, 1, 3, b, imm >> 6 & 3);
                self.a.vmov(d, 1)
            }
            Shufpd => {
                let b = self.vsrc(4, 0, i, 1);
                self.a.dup(3, 1, d, imm & 1);
                self.a.ins(3, 1, 1, b, imm >> 1 & 1);
                self.a.vmov(d, 1)
            }
            Pshufd => {
                let b = self.vsrc(4, 0, i, 1);
                match imm {
                    0x00 | 0x55 | 0xaa | 0xff => self.a.dup(2, d, b, imm & 3),
                    0x4e => self.a.ext(d, b, b, 8),
                    0xee => self.a.dup(3, d, b, 1),
                    0x44 => self.a.dup(3, d, b, 0),
                    0xb1 => self.a.v2(1, 0, 2, 0, d, b),
                    0x50 => self.a.zip(false, 2, d, b, b),
                    0xfa => self.a.zip(true, 2, d, b, b),
                    _ => {
                        self.a.dup(2, 1, b, imm & 3);
                        for k in 1..4 { self.a.ins(2, 1, k, b, imm >> (2 * k) & 3) }
                        self.a.vmov(d, 1)
                    }
                }
            }
            Pshuflw | Pshufhw => {
                let b = self.vsrc(4, 0, i, 1);
                let h = if m == Pshufhw { 4 } else { 0 };
                self.a.vmov(1, b);
                for k in 0..4 { if imm >> (2 * k) & 3 != k { self.a.ins(1, 1, h + k, b, h + (imm >> (2 * k) & 3)) } }
                self.a.vmov(d, 1)
            }
            Pinsrw => {
                if from_mem { self.load(1, 1, i); self.a.ins_r(1, d, imm & 7, 1) } else { self.a.ins_r(1, d, imm & 7, gpr_of(i.op1_register())) }
            }
            Packsswb | Packuswb | Packssdw => {
                let b = self.vsrc(4, 0, i, 1);
                let (u, z, op) = match m { Packsswb => (0, 0, 0x14), Packuswb => (1, 0, 0x12), _ => (0, 1, 0x14) };
                self.a.v2(0, u, z, op, 1, d);
                self.a.v2(1, u, z, op, 1, b);
                self.a.vmov(d, 1)
            }

            Pmulhw | Pmulhuw => {
                let b = self.vsrc(4, 0, i, 1);
                let u = (m == Pmulhuw) as u32;
                self.a.vlong(false, u, 1, 12, 1, d, b);
                self.a.vlong(true, u, 1, 12, 2, d, b);
                self.a.uzp2(1, d, 1, 2)
            }
            Pmaddwd => {
                let b = self.vsrc(4, 0, i, 1);
                self.a.vlong(false, 0, 1, 12, 1, d, b);
                self.a.vlong(true, 0, 1, 12, 2, d, b);
                self.a.v3(0, 2, 0x17, d, 1, 2)
            }
            Pmuludq => {
                let b = self.vsrc(4, 0, i, 1);
                self.a.v2(0, 0, 2, 0x12, 1, d);
                self.a.v2(0, 0, 2, 0x12, 2, b);
                self.a.vlong(false, 1, 2, 12, d, 1, 2)
            }
            Psadbw => {
                let b = self.vsrc(4, 0, i, 1);
                self.a.v3(1, 0, 0xe, d, d, b);
                for z in 0..3 { self.a.v2(1, 1, z, 2, d, d) }
            }

            Psllw | Pslld | Psllq | Psrlw | Psrld | Psrlq | Psraw | Psrad => {
                let z = match m { Psllw | Psrlw | Psraw => 1, Pslld | Psrld | Psrad => 2, _ => 3 };
                let bits = 8 << z;
                let op = match m { Psllw | Pslld | Psllq => 0, Psrlw | Psrld | Psrlq => 1, _ => 2 };
                if i.op_kind(1) == OpKind::Immediate8 {
                    if imm >= bits { if op == 2 { self.a.vshift(2, z, d, d, bits - 1) } else { self.a.vzero(d) } }
                    else if imm != 0 { self.a.vshift(op, z, d, d, imm) }
                } else {
                    // The count is 64 bits wide, and every count above the lane size is the same.
                    let b = self.vsrc(4, 0, i, 1);
                    self.clobber();
                    self.a.fgen(true, true, 6, 1, b);
                    self.a.imm(2, bits as u64);
                    self.a.subs_i(true, ZR, 1, bits as u64);
                    self.a.csel(true, 0, 1, 1, 2, cc::CC);
                    if op != 0 { self.a.sub(true, 1, ZR, 1, Sh::Lsl, 0) }
                    self.a.dup_r(z, 1, 1);
                    self.a.v3((op != 2) as u32, z, 8, d, d, 1)
                }
            }
            Pslldq | Psrldq => {
                if imm == 0 { return true }
                self.a.vzero(0);
                if imm > 15 { self.a.vzero(d) }
                else if m == Pslldq { self.a.ext(d, 0, d, 16 - imm) } else { self.a.ext(d, d, 0, imm) }
            }
            _ => return false,
        }
        true
    }
}
