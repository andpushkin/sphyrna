//! Templates for vector instructions. Scratch registers: v0-v4 and x0-x5; v5-v7 hold operands.
//!
//! XMM registers are always in v16-v31. The upper halves of YMM registers are in `Cpu` between blocks,
//! and in a block those that it uses are in v8-v15. A 256-bit operation is two of 128 bits.
//!
//! One known difference from x86: where both give a NaN, its sign and payload
//! can differ, as arm64 makes a positive NaN and x86 a negative one.
use crate::block::*;
use crate::int::Addr;
use sphyrna_a64::{cc, Sh, F_ADD, F_ADDP, F_CMEQ, F_CMGE, F_CMGT, F_DIV, F_MLA, F_MLS, F_MUL, F_SUB, R, ZR};
use sphyrna_x86::iced_x86::{Code, Instruction, Mnemonic, OpKind, Register};
use sphyrna_x86::{base, high_imm, is_vex, shape, Fused, Shape};

const HIGH: i64 = 544;

impl Tr {
    /// Load `1 << size` bytes, the rest of the register becomes zero.
    pub fn vload(&mut self, size: u32, v: R, i: &Instruction) {
        if !self.ordered {
            match self.addr(size, i, false) {
                Addr::Off(b, o) => { self.a.vmem_i(true, size, v, b, o); }
                Addr::Index(b, x, s) => self.a.vmem_r(true, size, v, b, x, s),
            }
            return;
        }
        // There is no ordered load of a vector: two halves.
        let b = self.full(1 << size, i, false);
        self.load_at(size.min(3), 1, Addr::Off(b, 0));
        if size == 4 {
            self.a.add_i(true, 5, b, 8);
            self.load_at(3, 2, Addr::Off(5, 0));
        }
        if size == 2 { self.a.fgen(false, false, 7, v, 1) } else { self.a.fgen(true, true, 7, v, 1) }
        if size == 4 { self.a.ins_r(3, v, 1, 2) }
    }
    pub fn vstore(&mut self, size: u32, v: R, i: &Instruction) {
        if !self.ordered {
            match self.addr(size, i, true) {
                Addr::Off(b, o) => { self.a.vmem_i(false, size, v, b, o); }
                Addr::Index(b, x, s) => self.a.vmem_r(false, size, v, b, x, s),
            }
            return;
        }
        let b = self.full(1 << size, i, true);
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

    /// Two halves of 256 bits in memory.
    fn pair_at(&mut self, load: bool, lo: R, hi: R, i: &Instruction) {
        if self.ordered {
            let b = self.full(32, i, !load);
            for k in 0..4 {
                let r = if k == 0 { b } else { self.a.add_i(true, 5, b, 8 * k); 5 };
                let (v, t) = (if k < 2 { lo } else { hi }, 1 + k as R);
                if load { self.load_at(3, t, Addr::Off(r, 0)) } else { self.a.umov(3, t, v, k as u32 & 1); self.store_at(3, t, Addr::Off(r, 0)) }
            }
            // No register changes before all is there.
            if load { for (v, t) in [(lo, 1), (hi, 3)] { self.a.fgen(true, true, 7, v, t); self.a.ins_r(3, v, 1, t + 1) } }
            return;
        }
        let place = if self.machine { self.found(32, i, !load) } else { self.addr(4, i, !load) };
        let (b, o) = match place {
            Addr::Off(b, o) => (b, o),
            Addr::Index(b, x, s) => { self.a.add(true, 0, b, x, Sh::Lsl, if s { 4 } else { 0 }); (0, 0) }
        };
        if o & 15 == 0 && (-1024..=1008).contains(&o) { self.a.vpair(load, 2, lo, hi, b, o as i32) }
        else { self.add_const(0, b, o); self.a.vpair(load, 2, lo, hi, 0, 0) }
    }

    /// A register with the upper half of YMM `k`, `scratch` if it has none of its own.
    fn high(&mut self, k: usize, scratch: R) -> R {
        if self.high.zero >> k & 1 != 0 { self.a.vzero(scratch); return scratch }
        let known = self.high.held.iter().any(|x| x.0 == k);
        let r = self.high_place(k);
        if !known { self.a.vmem_i(true, 4, r, CPU, HIGH + 16 * k as i64); }
        r
    }
    /// The register for a new upper half. One instruction uses at most four.
    fn high_place(&mut self, k: usize) -> R {
        let h = &mut self.high.held;
        if let Some(n) = h.iter().position(|x| x.0 == k) { let x = h.remove(n); h.push(x); return x.1 }
        let r = if let Some(r) = (8..16).find(|r| !h.iter().any(|x| x.1 == *r)) { r } else {
            let (old, r, dirty) = h.remove(0);
            if dirty { self.a.vmem_i(false, 4, r, CPU, HIGH + 16 * old as i64); self.high_note() }
            r
        };
        self.high.held.push((k, r, false));
        r
    }
    /// The register of `k` has a new value, to be stored at the end of the block.
    fn high_done(&mut self, k: usize) {
        self.high_place(k);
        self.high.held.last_mut().unwrap().2 = true;
        self.high.zero &= !(1 << k);
        self.high.late &= !(1 << k);
        self.high_note()
    }
    fn high_clear(&mut self, k: usize) {
        if self.high.zero >> k & 1 != 0 { return }
        self.high.held.retain(|x| x.0 != k);
        self.high.zero |= 1 << k;
        self.high.late |= 1 << k;
        self.high_note()
    }

    pub fn vector(&mut self, i: &Instruction) -> bool {
        for n in 0..i.op_count() {
            if i.op_kind(n) == OpKind::Register && i.op_register(n).is_mm() { return false }
        }
        if matches!(i.code(), Code::Movsd_m32_m32 | Code::Cmpsd_m32_m32) || i.memory_index().is_vector_register() { return false }
        let m = base(i.mnemonic());
        let before = (self.a.here(), self.high.clone(), self.flags, self.saved);
        let (notes, misses) = (self.dirt.len(), self.misses.len());
        if if is_vex(i) { self.vex(i, m) } else { self.plain(i, m) || self.binary(i, m, false) } { return true }
        // Something may have been loaded already.
        self.a.code.truncate(before.0);
        self.dirt.truncate(notes);
        self.misses.truncate(misses);
        (_, self.high, self.flags, self.saved) = before;
        false
    }

    /// Moves, and results in general registers: the same with and without VEX.
    fn plain(&mut self, i: &Instruction, m: Mnemonic) -> bool {
        use Mnemonic::*;
        let to_mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
        let from_mem = i.op_count() > 1 && i.op1_kind() == OpKind::Memory;
        let gpr_of = |r: Register| gpr(r.full_register().number());
        match m {
            Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu | Movntdq | Movntps | Movntpd | Lddqu | Movntdqa => {
                if to_mem { self.vstore(4, xmm(i.op1_register()), i) }
                else if from_mem { self.vload(4, xmm(i.op0_register()), i) }
                else if i.op0_register() != i.op1_register() { self.a.vmov(xmm(i.op0_register()), xmm(i.op1_register())) }
            }
            Movss | Movsd => {
                let z = if m == Movss { 2 } else { 3 };
                if to_mem { self.vstore(z, xmm(i.op1_register()), i) }
                else if from_mem { self.vload(z, xmm(i.op0_register()), i) }
                else { self.a.ins(z, xmm(i.op0_register()), 0, xmm(i.op1_register()), 0) }
            }
            Movd | Movq => {
                let z = if i.memory_size().size() == 8 || (0..2).any(|n| i.op_kind(n) == OpKind::Register && i.op_register(n).is_gpr64())
                    || !to_mem && !from_mem && i.op0_register().is_xmm() && i.op1_register().is_xmm() { 3 } else { 2 };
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
            }
            Movlps | Movlpd | Movhps | Movhpd => {
                let lane = matches!(m, Movhps | Movhpd) as u32;
                if to_mem {
                    if lane == 0 { self.vstore(3, xmm(i.op1_register()), i) }
                    else { self.a.dup(3, 0, xmm(i.op1_register()), 1); self.vstore(3, 0, i) }
                } else { self.vload(3, 0, i); self.a.ins(3, xmm(i.op0_register()), lane, 0, 0) }
            }
            Ucomiss | Comiss | Ucomisd | Comisd => {
                let dbl = matches!(m, Ucomisd | Comisd);
                let b = self.vsrc(2 + dbl as u32, 0, i, 1);
                self.a.fcmp(dbl, xmm(i.op0_register()), b);
                self.set(Flags::Float);
                if self.need(FP) { self.a.cset(PF, cc::VC) }
                if self.need(FA) { self.a.imm(AF, 0) }
            }
            Pmovmskb | Movmskps | Movmskpd => {
                let d = gpr_of(i.op0_register());
                self.signs(m, d, xmm(i.op1_register()));
                if i.op1_register().is_ymm() {
                    let h = self.high(i.op1_register().number(), 5);
                    self.signs(m, 2, h);
                    self.a.orr(false, d, d, 2, Sh::Lsl, match m { Pmovmskb => 16, Movmskps => 4, _ => 2 });
                }
            }
            Pextrb | Pextrw | Pextrd | Pextrq | Extractps => {
                let z = match m { Pextrb => 0, Pextrw => 1, Pextrq => 3, _ => 2 };
                let n = i.immediate(2) as u32 & (15 >> z);
                if to_mem { self.a.umov(z, 1, xmm(i.op1_register()), n); self.store(z, 1, i) }
                else { self.a.umov(z, gpr_of(i.op0_register()), xmm(i.op1_register()), n) }
            }
            Cvttsd2si | Cvtsd2si | Cvttss2si | Cvtss2si => {
                let dbl = matches!(m, Cvttsd2si | Cvtsd2si);
                let s = self.vsrc(2 + dbl as u32, 0, i, 1);
                self.to_int(gpr_of(i.op0_register()), s, i.op0_register().size() == 8, dbl, if matches!(m, Cvttsd2si | Cvttss2si) { 24 } else { 0 });
            }
            Ptest | Vtestps | Vtestpd => self.test(i, m),
            _ => return false,
        }
        true
    }

    /// The top bit of each lane, into a general register. Takes x1.
    fn signs(&mut self, m: Mnemonic, d: R, s: R) {
        let step = match m {
            Mnemonic::Pmovmskb => {
                self.a.vshift(1, 0, 0, s, 7);
                self.a.vshift(3, 1, 0, 0, 7);
                self.a.vshift(3, 2, 0, 0, 14);
                self.a.vshift(3, 3, 0, 0, 28);
                8
            }
            Mnemonic::Movmskps => { self.a.vshift(1, 2, 0, s, 31); self.a.vshift(3, 3, 0, 0, 31); 2 }
            _ => { self.a.vshift(1, 3, 0, s, 63); 1 }
        };
        self.a.umov(0, 1, 0, 0);
        self.a.umov(0, d, 0, 8);
        self.a.orr(false, d, 1, d, Sh::Lsl, step);
    }

    fn test(&mut self, i: &Instruction, m: Mnemonic) {
        let wide = i.op0_register().is_ymm();
        let (al, same) = (xmm(i.op0_register()), i.op1_kind() == OpKind::Register && i.op1_register() == i.op0_register());
        let (bl, bh) = if i.op1_kind() != OpKind::Memory { (xmm(i.op1_register()), if wide { self.high(i.op1_register().number(), 6) } else { 0 }) }
            else if wide { self.pair_at(true, 7, 6, i); (7, 6) } else { self.vload(4, 7, i); (7, 0) };
        let ah = if wide { self.high(i.op0_register().number(), 5) } else { 0 };
        // ZF: `a & b` is zero. CF: `!a & b` is.
        let z = |t: &mut Tr, clear: bool, to: R| {
            let half = |t: &mut Tr, d, a, b| if clear { t.a.vbic(d, b, a) } else { t.a.vand(d, a, b) };
            half(t, 0, al, bl);
            if wide { half(t, 1, ah, bh); t.a.vorr(0, 0, 1) }
            match m { Mnemonic::Vtestps => t.a.vshift(1, 2, 0, 0, 31), Mnemonic::Vtestpd => t.a.vshift(1, 3, 0, 0, 63), _ => {} }
            t.a.v3(1, 2, 0x14, 0, 0, 0);
            t.a.fgen(true, true, 6, to, 0);
        };
        z(self, false, 1);
        if self.need(FC | FS) {
            if same { self.a.imm(2, 0) } else { z(self, true, 2) }
            self.a.subs_i(true, ZR, 1, 0);
            self.a.cset(1, cc::EQ);
            self.a.subs_i(true, ZR, 2, 0);
            self.a.cset(2, cc::EQ);
            self.a.orr(true, 1, 2, 1, Sh::Lsl, 1);
            self.a.lsl_i(true, NZCV, 1, 29);
            self.set(Flags::Saved);
        } else {
            self.a.ands(true, ZR, 1, 1, Sh::Lsl, 0);
            self.set(Flags::Add);
        }
        if self.need(FP) { self.a.imm(PF, 1) }
        if self.need(FA) { self.a.imm(AF, 0) }
    }

    /// 128 bits: `d = a op b`, where `a` is the destination itself or, with VEX, another register.
    fn binary(&mut self, i: &Instruction, m: Mnemonic, vex: bool) -> bool {
        use Mnemonic::*;
        if i.op_count() < 2 || i.op0_kind() == OpKind::Memory || !i.op0_register().is_xmm() { return false }
        let d = xmm(i.op0_register());
        let last = i.op_count() - 1;
        let has_imm = i.op_kind(last) == OpKind::Immediate8;
        let imm = if has_imm { i.immediate(last) as u32 & 0xff } else { 0 };
        let n = if vex { last - has_imm as u32 } else { 1 };
        let a = if !vex { d } else if n == 2 || is_shift(m) { xmm(i.op1_register()) } else { d };
        if is_shift(m) && has_imm { self.shift_by(m, d, a, imm); return true }
        let mem = i.op_kind(n) == OpKind::Memory;
        match m {
            Cvtsi2sd | Cvtsi2ss => {
                let dbl = m == Cvtsi2sd;
                let (s, wide) = if mem {
                    let wide = i.memory_size().size() == 8;
                    self.load(2 + wide as u32, 1, i);
                    (1, wide)
                } else { (gpr(i.op_register(n).full_register().number()), i.op_register(n).size() == 8) };
                self.a.fgen(wide, dbl, 2, 0, s);
                self.low(2 + dbl as u32, d, a);
                return true;
            }
            Pinsrb | Pinsrw | Pinsrd | Pinsrq => {
                let z = match m { Pinsrb => 0, Pinsrw => 1, Pinsrd => 2, _ => 3 };
                let s = if mem { self.load(z, 1, i); 1 } else { gpr(i.op_register(n).full_register().number()) };
                if d != a { self.a.vmov(d, a) }
                self.a.ins_r(z, d, imm & (15 >> z), s);
                return true;
            }
            Insertps => {
                let (b, k) = if mem { self.vload(2, 7, i); (7, 0) } else { (xmm(i.op_register(n)), imm >> 6 & 3) };
                self.a.vmov(1, a);
                self.a.ins(2, 1, imm >> 4 & 3, b, k);
                if imm & 15 != 0 { self.a.vzero(0) }
                for k in 0..4 { if imm >> k & 1 != 0 { self.a.ins(2, 1, k, 0, 0) } }
                self.a.vmov(d, 1);
                return true;
            }
            _ => {}
        }
        if !vex && matches!(m, Pblendvb | Blendvps | Blendvpd) {
            let b = self.vsrc(4, 7, i, 1);
            self.choose(m, d, d, b, 16);
            return true;
        }
        let b = if mem {
            let size = i.memory_size().size();
            if !size.is_power_of_two() || size > 16 { return false }
            self.vload(size.trailing_zeros(), 7, i);
            7
        } else if i.op_kind(n) == OpKind::Register && i.op_register(n).is_xmm() { xmm(i.op_register(n)) } else { return false };
        // Without VEX there are only eight comparisons.
        let imm = if !vex && matches!(m, Cmpps | Cmppd | Cmpss | Cmpsd) { imm & 7 } else { imm };
        let b = if is_shift(m) { self.count(m, b); 4 } else { b };
        self.core(m, d, a, b, imm)
    }

    /// Lane 0 of `d` from v0, the rest from `a`.
    fn low(&mut self, z: u32, d: R, a: R) {
        if self.zero & crate::zero::above(z, a - 16) != 0 {
            // The host's instructions for one number put zeros above it, as they are there already.
            let w = self.a.code.last_mut().unwrap();
            if *w & 0x7f20_001f == 0x1e20_0000 || *w & 0xff00_001f == 0x1f00_0000 { *w |= d as u32 }
            else if z == 2 { self.a.fmov_ss(d, 0) } else { self.a.fmov_dd(d, 0) }
            return
        }
        if d != a { self.a.vmov(d, a) }
        self.a.ins(z, d, 0, 0, 0)
    }
    /// `b` where the top bit of `mask` is set, otherwise `a`.
    fn choose(&mut self, m: Mnemonic, d: R, a: R, b: R, mask: R) {
        let z = match m { Mnemonic::Pblendvb => 0, Mnemonic::Blendvps => 2, _ => 3 };
        self.a.vshift(2, z, 0, mask, (8 << z) - 1);
        self.a.vbsl(0, b, a);
        self.a.vmov(d, 0)
    }
    /// All lanes of `v` from a constant. Takes x1.
    fn all(&mut self, z: u32, v: R, k: u64) { self.a.imm(1, k); self.a.dup_r(z, v, 1) }

    fn shift_by(&mut self, m: Mnemonic, d: R, a: R, imm: u32) {
        use Mnemonic::*;
        if matches!(m, Pslldq | Psrldq) {
            if imm == 0 { if d != a { self.a.vmov(d, a) } return }
            if imm > 15 { return self.a.vzero(d) }
            self.a.vzero(0);
            if m == Pslldq { self.a.ext(d, 0, a, 16 - imm) } else { self.a.ext(d, a, 0, imm) }
            return;
        }
        let (z, op) = shift_kind(m);
        let bits = 8 << z;
        if imm >= bits { if op == 2 { self.a.vshift(2, z, d, a, bits - 1) } else { self.a.vzero(d) } }
        else if imm != 0 { self.a.vshift(op, z, d, a, imm) } else if d != a { self.a.vmov(d, a) }
    }
    /// v4: the count for shifts by a register, as arm64 wants it. x86's has 64 bits, and all above the lane size are the same.
    fn count(&mut self, m: Mnemonic, b: R) {
        let (z, op) = shift_kind(m);
        let bits = 8u64 << z;
        self.clobber();
        self.a.fgen(true, true, 6, 1, b);
        self.a.imm(2, bits);
        self.a.subs_i(true, ZR, 1, bits);
        self.a.csel(true, 0, 1, 1, 2, cc::CC);
        if op != 0 { self.a.sub(true, 1, ZR, 1, Sh::Lsl, 0) }
        self.a.dup_r(z, 4, 1);
    }

    /// `d = a op b` for 128 bits. Any of the three can be the same register, so `d` is written last.
    /// False, with nothing done, if there is no template.
    fn core(&mut self, m: Mnemonic, d: R, a: R, b: R, imm: u32) -> bool {
        use Mnemonic::*;
        // One value, the rest is that of `a`.
        let scalar = match m {
            Addss => Some((2, false)), Subss => Some((3, false)), Mulss => Some((0, false)), Divss => Some((1, false)),
            Addsd => Some((2, true)), Subsd => Some((3, true)), Mulsd => Some((0, true)), Divsd => Some((1, true)),
            _ => None,
        };
        if let Some((op, dbl)) = scalar {
            self.a.sf(op, dbl, 0, a, b);
            self.low(2 + dbl as u32, d, a);
            return true;
        }
        let packed = match m {
            Addps => Some((F_ADD, 2)), Subps => Some((F_SUB, 2)), Mulps => Some((F_MUL, 2)), Divps => Some((F_DIV, 2)),
            Addpd => Some((F_ADD, 3)), Subpd => Some((F_SUB, 3)), Mulpd => Some((F_MUL, 3)), Divpd => Some((F_DIV, 3)),
            Haddps => Some((F_ADDP, 2)), Haddpd => Some((F_ADDP, 3)),
            _ => None,
        };
        if let Some((op, z)) = packed { self.a.vf(op, z, d, a, b); return true }
        // Lane-wise integers: u, lane size, op of `v3`.
        let lanes = match m {
            Paddb => (0, 0, 0x10), Paddw => (0, 1, 0x10), Paddd => (0, 2, 0x10), Paddq => (0, 3, 0x10),
            Psubb => (1, 0, 0x10), Psubw => (1, 1, 0x10), Psubd => (1, 2, 0x10), Psubq => (1, 3, 0x10),
            Paddsb => (0, 0, 1), Paddsw => (0, 1, 1), Paddusb => (1, 0, 1), Paddusw => (1, 1, 1),
            Psubsb => (0, 0, 5), Psubsw => (0, 1, 5), Psubusb => (1, 0, 5), Psubusw => (1, 1, 5),
            Pcmpeqb => (1, 0, 0x11), Pcmpeqw => (1, 1, 0x11), Pcmpeqd => (1, 2, 0x11), Pcmpeqq => (1, 3, 0x11),
            Pcmpgtb => (0, 0, 6), Pcmpgtw => (0, 1, 6), Pcmpgtd => (0, 2, 6), Pcmpgtq => (0, 3, 6),
            Pminub => (1, 0, 0xd), Pmaxub => (1, 0, 0xc), Pminsw => (0, 1, 0xd), Pmaxsw => (0, 1, 0xc),
            Pminsb => (0, 0, 0xd), Pminsd => (0, 2, 0xd), Pminuw => (1, 1, 0xd), Pminud => (1, 2, 0xd),
            Pmaxsb => (0, 0, 0xc), Pmaxsd => (0, 2, 0xc), Pmaxuw => (1, 1, 0xc), Pmaxud => (1, 2, 0xc),
            Pavgb => (1, 0, 2), Pavgw => (1, 1, 2), Pmullw => (0, 1, 0x13), Pmulld => (0, 2, 0x13),
            Phaddw => (0, 1, 0x17), Phaddd => (0, 2, 0x17),
            Pand | Andps | Andpd => (0, 0, 3), Por | Orps | Orpd => (0, 2, 3), Pxor | Xorps | Xorpd => (1, 0, 3),
            _ => (9, 0, 0),
        };
        if lanes.0 != 9 {
            if a == b && matches!(m, Pxor | Xorps | Xorpd | Psubb | Psubw | Psubd | Psubq) { self.a.vzero(d) }
            else { self.a.v3(lanes.0, lanes.1, lanes.2, d, a, b) }
            return true;
        }
        // Where to build a result from several steps.
        let t = if d == a || d == b { 1 } else { d };
        let done = |s: &mut Self| if t != d { s.a.vmov(d, t) };

        match m {
            Pandn | Andnps | Andnpd => self.a.vbic(d, b, a),

            // x86 gives the second operand if the comparison is false, also for NaN and zeros.
            Minss | Maxss | Minsd | Maxsd | Minps | Maxps | Minpd | Maxpd => {
                let z = if matches!(m, Minss | Maxss | Minps | Maxps) { 2 } else { 3 };
                if matches!(m, Minss | Minsd | Minps | Minpd) { self.a.vf(F_CMGT, z, 0, b, a) } else { self.a.vf(F_CMGT, z, 0, a, b) }
                self.a.vbsl(0, a, b);
                if matches!(m, Minss | Maxss | Minsd | Maxsd) { self.low(z, d, a) } else { self.a.vmov(d, 0) }
            }
            Sqrtss | Sqrtsd => {
                let dbl = m == Sqrtsd;
                self.a.fsqrt(dbl, 0, b);
                self.low(2 + dbl as u32, d, a)
            }
            Sqrtps | Sqrtpd => self.a.v2(1, 1, if m == Sqrtpd { 3 } else { 2 }, 0x1f, d, b),
            Cmpss | Cmpsd | Cmpps | Cmppd => {
                let z = if matches!(m, Cmpss | Cmpps) { 2 } else { 3 };
                // From 16 on the same again: they differ in exceptions. 3 means unordered.
                let (how, not) = match imm & 15 { 3 => (7, true), 7 => (7, false), k @ 4..=6 => (k - 4, true), 8 => (12, true), 9 => (13, true), 10 => (14, true), 15 => (11, true), k => (k, false) };
                match how {
                    0 => self.a.vf(F_CMEQ, z, 0, a, b),
                    1 => self.a.vf(F_CMGT, z, 0, b, a),
                    2 => self.a.vf(F_CMGE, z, 0, b, a),
                    7 => {
                        self.a.vf(F_CMEQ, z, 0, a, a);
                        self.a.vf(F_CMEQ, z, 2, b, b);
                        self.a.vand(0, 0, 2);
                    }
                    11 => self.a.vzero(0),
                    12 => {
                        self.a.vf(F_CMGT, z, 0, a, b);
                        self.a.vf(F_CMGT, z, 2, b, a);
                        self.a.vorr(0, 0, 2);
                    }
                    13 => self.a.vf(F_CMGE, z, 0, a, b),
                    _ => self.a.vf(F_CMGT, z, 0, a, b),
                }
                if not { self.a.vnot(0, 0) }
                if matches!(m, Cmpss | Cmpsd) { self.low(z, d, a) } else { self.a.vmov(d, 0) }
            }
            Addsubps | Addsubpd => {
                let z = if m == Addsubps { 2 } else { 3 };
                self.a.vf(F_SUB, z, 1, a, b);
                self.a.vf(F_ADD, z, 0, a, b);
                self.a.ins(z, 1, 1, 0, 1);
                if z == 2 { self.a.ins(2, 1, 3, 0, 3) }
                self.a.vmov(d, 1)
            }
            Hsubps | Hsubpd | Phsubw | Phsubd | Phaddsw | Phsubsw => {
                let z = match m { Hsubpd => 3, Hsubps | Phsubd => 2, _ => 1 };
                self.a.uzp1(z, 1, a, b);
                self.a.uzp2(z, 2, a, b);
                match m {
                    Hsubps | Hsubpd => self.a.vf(F_SUB, z, d, 1, 2),
                    Phaddsw => self.a.v3(0, 1, 1, d, 1, 2),
                    Phsubsw => self.a.v3(0, 1, 5, d, 1, 2),
                    _ => self.a.v3(1, z, 0x10, d, 1, 2),
                }
            }
            Roundps | Roundpd | Roundss | Roundsd => {
                let dbl = matches!(m, Roundpd | Roundsd) as u32;
                let (o, op) = if imm & 4 != 0 { (0, 0x18) } else { [(0, 0x18), (0, 0x19), (2, 0x18), (2, 0x19)][imm as usize & 3] };
                if matches!(m, Roundss | Roundsd) { self.a.v2(1, 0, o + dbl, op, 0, b); self.low(2 + dbl, d, a) } else { self.a.v2(1, 0, o + dbl, op, d, b) }
            }
            Dpps | Dppd => {
                let z = if m == Dpps { 2 } else { 3 };
                let n = 16 >> z;
                self.a.vf(F_MUL, z, 1, a, b);
                self.a.vzero(0);
                for k in 0..n { if imm >> (4 + k) & 1 == 0 { self.a.ins(z, 1, k, 0, 0) } }
                self.a.vf(F_ADDP, z, 1, 1, 1);
                if n == 4 { self.a.vf(F_ADDP, 2, 1, 1, 1) }
                self.a.dup(z, 1, 1, 0);
                for k in 0..n { if imm >> k & 1 == 0 { self.a.ins(z, 1, k, 0, 0) } }
                self.a.vmov(d, 1)
            }

            Cvtss2sd => { self.a.fcvt(true, 0, b); self.low(3, d, a) }
            Cvtsd2ss => { self.a.fcvt(false, 0, b); self.low(2, d, a) }
            Cvtps2pd => self.a.v2(0, 0, 1, 0x17, d, b),
            Cvtpd2ps => self.a.v2(0, 0, 1, 0x16, d, b),
            Vcvtph2ps => self.a.v2(0, 0, 0, 0x17, d, b),
            Cvtdq2ps => self.a.v2(1, 0, 0, 0x1d, d, b),
            Cvtdq2pd => { self.a.widen(false, false, 2, d, b); self.a.v2(1, 0, 1, 0x1d, d, d) }
            Cvttps2dq | Cvtps2dq => {
                // Only values below 2^31, and no NaN, are converted.
                self.a.movi_top(1, 0x4f);
                self.a.vf(F_CMGT, 2, 1, 1, b);
                if m == Cvttps2dq { self.a.v2(1, 0, 2, 0x1b, 2, b) } else { self.a.v2(1, 0, 0, 0x1a, 2, b) }
                self.a.movi_top(3, 0x80);
                self.a.vbsl(1, 2, 3);
                self.a.vmov(d, 1)
            }
            Cvttpd2dq | Cvtpd2dq => {
                // Right if it is the same after a way through 32 bits, and no NaN.
                if m == Cvttpd2dq { self.a.v2(1, 0, 3, 0x1b, 1, b) } else { self.a.v2(1, 0, 1, 0x1a, 1, b) }
                self.a.vf(F_CMEQ, 3, 0, b, b);
                self.a.v2(0, 0, 2, 0x12, 2, 1);
                self.a.widen(false, false, 2, 3, 2);
                self.a.v3(1, 3, 0x11, 3, 3, 1);
                self.a.vand(3, 3, 0);
                self.a.v2(0, 0, 2, 0x12, 3, 3);
                self.a.movi_top(1, 0x80);
                self.a.vbsl(3, 2, 1);
                self.a.fmov_dd(d, 3)
            }

            Movddup => self.a.dup(3, d, b, 0),
            Movsldup => self.a.trn(false, 2, d, b, b),
            Movshdup => self.a.trn(true, 2, d, b, b),
            Movlhps | Unpcklpd | Punpcklqdq => self.a.zip(false, 3, d, a, b),
            Movhlps => self.a.zip(true, 3, d, b, a),
            Unpckhpd | Punpckhqdq => self.a.zip(true, 3, d, a, b),
            Unpcklps | Punpckldq => self.a.zip(false, 2, d, a, b),
            Unpckhps | Punpckhdq => self.a.zip(true, 2, d, a, b),
            Punpcklbw => self.a.zip(false, 0, d, a, b),
            Punpckhbw => self.a.zip(true, 0, d, a, b),
            Punpcklwd => self.a.zip(false, 1, d, a, b),
            Punpckhwd => self.a.zip(true, 1, d, a, b),
            Shufps if a == b => return self.core(Pshufd, d, d, b, imm),
            Shufps => match imm {
                0x44 => self.a.zip(false, 3, d, a, b),
                0xee => self.a.zip(true, 3, d, a, b),
                0x4e => self.a.ext(d, a, b, 8),
                0x88 => self.a.uzp1(2, d, a, b),
                0xdd => self.a.uzp2(2, d, a, b),
                _ => {
                    self.a.dup(2, t, a, imm & 3);
                    self.a.ins(2, t, 1, a, imm >> 2 & 3);
                    self.a.ins(2, t, 2, b, imm >> 4 & 3);
                    self.a.ins(2, t, 3, b, imm >> 6 & 3);
                    done(self)
                }
            },
            Shufpd => match imm & 3 {
                0 => self.a.zip(false, 3, d, a, b),
                1 => self.a.ext(d, a, b, 8),
                2 => { self.a.vmov(1, a); self.a.ins(3, 1, 1, b, 1); self.a.vmov(d, 1) }
                _ => self.a.zip(true, 3, d, a, b),
            },
            Pshufd => match imm {
                0x00 | 0x55 | 0xaa | 0xff => self.a.dup(2, d, b, imm & 3),
                0xe4 => if d != b { self.a.vmov(d, b) },
                0x4e => self.a.ext(d, b, b, 8),
                0xee => self.a.dup(3, d, b, 1),
                0x44 => self.a.dup(3, d, b, 0),
                0xb1 => self.a.v2(1, 0, 2, 0, d, b),
                0x50 => self.a.zip(false, 2, d, b, b),
                0xfa => self.a.zip(true, 2, d, b, b),
                0xa0 => self.a.trn(false, 2, d, b, b),
                0xf5 => self.a.trn(true, 2, d, b, b),
                0x88 => self.a.uzp1(2, d, b, b),
                0xdd => self.a.uzp2(2, d, b, b),
                0x39 | 0x93 => self.a.ext(d, b, b, if imm == 0x39 { 4 } else { 12 }),
                _ => {
                    let t = if d == b { 1 } else { d };
                    self.a.dup(2, t, b, imm & 3);
                    for k in 1..4 { if imm >> (2 * k) & 3 != imm & 3 { self.a.ins(2, t, k, b, imm >> (2 * k) & 3) } }
                    if t != d { self.a.vmov(d, t) }
                }
            },
            Pshuflw | Pshufhw => {
                let h = if m == Pshufhw { 4 } else { 0 };
                self.a.vmov(1, b);
                for k in 0..4 { if imm >> (2 * k) & 3 != k { self.a.ins(1, 1, h + k, b, h + (imm >> (2 * k) & 3)) } }
                self.a.vmov(d, 1)
            }
            Pshufb => { self.a.movi_b(0, 0x8f); self.a.vand(0, b, 0); self.a.tbl(false, d, a, 0) }
            Palignr => match imm {
                0..=15 => self.a.ext(d, b, a, imm),
                16..=31 => { self.a.vzero(0); self.a.ext(d, a, 0, imm - 16) }
                _ => self.a.vzero(d),
            },
            Pblendw | Blendps | Blendpd | Vpblendd => {
                // In lanes as large as possible.
                let (mut z, mut bits) = match m { Pblendw => (1, imm), Blendpd => (3, imm & 3), _ => (2, imm & 15) };
                while z < 3 {
                    let n = 16u32 >> z;
                    if (0..n / 2).any(|k| (bits >> (2 * k) ^ bits >> (2 * k + 1)) & 1 != 0) { break }
                    bits = (0..n / 2).fold(0, |r, k| r | (bits >> (2 * k) & 1) << k);
                    z += 1;
                }
                let n = 16u32 >> z;
                let (from, with, bits) = if bits.count_ones() * 2 <= n { (a, b, bits) } else { (b, a, !bits & ((1 << n) - 1)) };
                let t = if d == with { 1 } else { d };
                if t != from { self.a.vmov(t, from) }
                for k in 0..n { if bits >> k & 1 != 0 { self.a.ins(z, t, k, with, k) } }
                if t != d { self.a.vmov(d, t) }
            }
            Packsswb | Packuswb | Packssdw | Packusdw => {
                let (u, z, op) = match m { Packsswb => (0, 0, 0x14), Packuswb => (1, 0, 0x12), Packssdw => (0, 1, 0x14), _ => (1, 1, 0x12) };
                self.a.v2(0, u, z, op, t, a);
                self.a.v2(1, u, z, op, t, b);
                done(self)
            }
            Pmovsxbw | Pmovsxwd | Pmovsxdq | Pmovzxbw | Pmovzxwd | Pmovzxdq | Pmovsxbd | Pmovsxwq | Pmovzxbd | Pmovzxwq | Pmovsxbq | Pmovzxbq => {
                let u = matches!(m, Pmovzxbw | Pmovzxwd | Pmovzxdq | Pmovzxbd | Pmovzxwq | Pmovzxbq);
                let (from, to) = match m {
                    Pmovsxbw | Pmovzxbw => (0, 1), Pmovsxbd | Pmovzxbd => (0, 2), Pmovsxbq | Pmovzxbq => (0, 3),
                    Pmovsxwd | Pmovzxwd => (1, 2), Pmovsxwq | Pmovzxwq => (1, 3), _ => (2, 3),
                };
                for z in from..to { self.a.widen(false, u, z, d, if z == from { b } else { d }) }
            }

            Pmulhw | Pmulhuw => {
                let u = (m == Pmulhuw) as u32;
                self.a.vlong(false, u, 1, 12, 1, a, b);
                self.a.vlong(true, u, 1, 12, 2, a, b);
                self.a.uzp2(1, d, 1, 2)
            }
            Pmulhrsw => {
                self.a.vlong(false, 0, 1, 12, 1, a, b);
                self.a.vlong(true, 0, 1, 12, 2, a, b);
                self.a.rshrn(false, 1, 1, 1, 15);
                self.a.rshrn(true, 1, 1, 2, 15);
                self.a.vmov(d, 1)
            }
            Pmaddwd => {
                self.a.vlong(false, 0, 1, 12, 1, a, b);
                self.a.vlong(true, 0, 1, 12, 2, a, b);
                self.a.v3(0, 2, 0x17, d, 1, 2)
            }
            Pmaddubsw => {
                for (high, r) in [(false, 1), (true, 3)] {
                    self.a.widen(high, true, 0, r, a);
                    self.a.widen(high, false, 0, 2, b);
                    self.a.v3(0, 1, 0x13, r, r, 2);
                }
                self.a.uzp1(1, 0, 1, 3);
                self.a.uzp2(1, 2, 1, 3);
                self.a.v3(0, 1, 1, d, 0, 2)
            }
            Pmuludq | Pmuldq => {
                self.a.v2(0, 0, 2, 0x12, 1, a);
                self.a.v2(0, 0, 2, 0x12, 2, b);
                self.a.vlong(false, (m == Pmuludq) as u32, 2, 12, d, 1, 2)
            }
            Psadbw => {
                self.a.v3(1, 0, 0xe, d, a, b);
                for z in 0..3 { self.a.v2(1, 1, z, 2, d, d) }
            }
            Pabsb | Pabsw | Pabsd => self.a.v2(1, 0, match m { Pabsb => 0, Pabsw => 1, _ => 2 }, 0xb, d, b),
            Psignb | Psignw | Psignd => {
                let z = match m { Psignb => 0, Psignw => 1, _ => 2 };
                self.a.vshift(2, z, 1, b, (8 << z) - 1);
                self.a.v2(1, 1, z, 0xb, 2, a);
                self.a.v3(0, z, 0x11, 3, b, b);
                self.a.vbsl(1, 2, a);
                self.a.vand(d, 1, 3)
            }

            Psllw | Pslld | Psllq | Psrlw | Psrld | Psrlq | Psraw | Psrad => {
                let (z, op) = shift_kind(m);
                self.a.v3((op != 2) as u32, z, 8, d, a, b)
            }
            Vpsllvd | Vpsrlvd | Vpsravd => {
                self.all(2, 0, if m == Vpsravd { 31 } else { 32 });
                self.a.v3(1, 2, 0xd, 0, 0, b);
                if m != Vpsllvd { self.a.v2(1, 1, 2, 0xb, 0, 0) }
                self.a.v3((m != Vpsravd) as u32, 2, 8, d, a, 0)
            }
            Vpsllvq | Vpsrlvq => {
                self.all(3, 0, 64);
                self.a.v3(1, 3, 6, 0, 0, b);
                let n = if m == Vpsrlvq { self.a.v2(1, 1, 3, 0xb, 1, b); 1 } else { b };
                self.a.v3(1, 3, 8, 1, a, n);
                self.a.vand(d, 1, 0)
            }
            Vpermilps => {
                self.all(2, 0, 3);
                self.a.vand(0, b, 0);
                self.words(0, 0);
                self.a.tbl(false, d, a, 0)
            }
            Vpermilpd => {
                self.a.vshift(0, 3, 0, b, 62);
                self.a.vshift(2, 3, 0, 0, 63);
                self.a.dup(3, 1, a, 0);
                self.a.dup(3, 2, a, 1);
                self.a.vbsl(0, 2, 1);
                self.a.vmov(d, 0)
            }

            Aesenc | Aesenclast | Aesdec | Aesdeclast => {
                self.a.vzero(0);
                self.a.vmov(1, a);
                let back = matches!(m, Aesdec | Aesdeclast) as u32;
                self.a.aes(back, 1, 0);
                if matches!(m, Aesenc | Aesdec) { self.a.aes(2 + back, 1, 1) }
                self.a.veor(d, 1, b)
            }
            Aesimc => self.a.aes(3, d, b),
            Pclmulqdq => match (imm & 1, imm >> 4 & 1) {
                (0, 0) => self.a.pmull(false, d, a, b),
                (1, 1) => self.a.pmull(true, d, a, b),
                (1, _) => { self.a.dup(3, 0, a, 1); self.a.pmull(false, d, 0, b) }
                _ => { self.a.dup(3, 0, b, 1); self.a.pmull(false, d, a, 0) }
            },
            _ => return false,
        }
        true
    }

    /// Numbers of 32-bit lanes into those of their bytes, for `tbl`. Takes x1 and v1.
    fn words(&mut self, d: R, s: R) {
        self.all(2, 1, 0x0404_0404);
        self.a.v3(0, 2, 0x13, d, s, 1);
        self.all(2, 1, 0x0302_0100);
        self.a.v3(0, 2, 0x10, d, d, 1)
    }

    fn vex(&mut self, i: &Instruction, m: Mnemonic) -> bool {
        use Mnemonic::*;
        if m == Vzeroupper {
            for k in 0..16 { self.high_clear(k) }
            return true;
        }
        if i.op_count() < 2 { return false }
        let to_mem = i.op0_kind() == OpKind::Memory;
        let wide = (0..i.op_count()).any(|n| match i.op_kind(n) { OpKind::Register => i.op_register(n).is_ymm(), OpKind::Memory => i.memory_size().size() == 32, _ => false });
        let k = if to_mem { 99 } else { i.op0_register().number() };
        let d = 16 + k as R;
        let mem = (0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Memory);
        let from_mem = i.op1_kind() == OpKind::Memory;
        let last = i.op_count() - 1;
        let has_imm = i.op_kind(last) == OpKind::Immediate8;
        let imm = if has_imm { i.immediate(last) as u32 & 0xff } else { 0 };

        // What has a shape of its own.
        match m {
            Movaps | Movups | Movapd | Movupd | Movdqa | Movdqu | Movntdq | Movntps | Movntpd | Lddqu | Movntdqa if wide => {
                if to_mem {
                    let h = self.high(i.op1_register().number(), 6);
                    self.pair_at(false, xmm(i.op1_register()), h, i)
                } else if from_mem {
                    let h = self.high_place(k);
                    self.pair_at(true, d, h, i);
                    self.high_done(k)
                } else {
                    let s = i.op1_register().number();
                    if s == k { return true }
                    if self.high.zero >> s & 1 != 0 { self.high_clear(k) } else { let s = self.high(s, 5); let h = self.high_place(k); self.a.vmov(h, s); self.high_done(k) }
                    self.a.vmov(d, 16 + s as R)
                }
                return true;
            }
            Movss | Movsd | Movlps | Movlpd | Movhps | Movhpd if i.op_count() == 3 => {
                let a = xmm(i.op1_register());
                let z = if m == Movss { 2 } else { 3 };
                let lane = matches!(m, Movhps | Movhpd) as u32;
                let b = self.vsrc(z, 7, i, 2);
                self.a.vmov(0, a);
                self.a.ins(z, 0, lane, b, 0);
                self.a.vmov(d, 0);
                self.high_clear(k);
                return true;
            }
            Vbroadcastss | Vbroadcastsd | Vpbroadcastb | Vpbroadcastw | Vpbroadcastd | Vpbroadcastq => {
                let z = match m { Vpbroadcastb => 0, Vpbroadcastw => 1, Vbroadcastss | Vpbroadcastd => 2, _ => 3 };
                let s = self.vsrc(z, 7, i, 1);
                self.a.dup(z, d, s, 0);
                return self.both(i, k);
            }
            Vbroadcastf128 | Vbroadcasti128 => { self.vload(4, d, i); return self.both(i, k) }
            Vextractf128 | Vextracti128 => {
                let s = i.op1_register().number();
                let r = if imm & 1 != 0 { self.high(s, 5) } else { 16 + s as R };
                if to_mem { self.vstore(4, r, i) } else { if r != d { self.a.vmov(d, r) } self.high_clear(k) }
                return true;
            }
            Vinsertf128 | Vinserti128 => {
                let a = i.op1_register().number();
                let b = self.vsrc(4, 7, i, 2);
                if imm & 1 != 0 {
                    let h = self.high_place(k);
                    self.a.vmov(h, b);
                    if d != 16 + a as R { self.a.vmov(d, 16 + a as R) }
                } else {
                    // Both are read before either is written.
                    let s = self.high(a, 5);
                    let h = self.high_place(k);
                    if h != s { self.a.vmov(h, s) }
                    if d != b { self.a.vmov(d, b) }
                }
                self.high_done(k);
                return true;
            }
            Vperm2f128 | Vperm2i128 => {
                let (a, b) = (i.op1_register().number(), 2);
                let uses = |n: u32| [imm & 0xb, imm >> 4 & 0xb].contains(&n);
                let (bl, bh) = if i.op_kind(b) == OpKind::Memory { self.pair_at(true, 7, 6, i); (7, 6) }
                    else { let b = i.op2_register().number(); (16 + b as R, if uses(3) { self.high(b, 6) } else { 0 }) };
                let ah = if uses(1) { self.high(a, 5) } else { 0 };
                for (to, how) in [(0, imm), (1, imm >> 4)] {
                    if how & 8 != 0 { self.a.vzero(to) } else { self.a.vmov(to, [16 + a as R, ah, bl, bh][how as usize & 3]) }
                }
                let h = self.high_place(k);
                self.a.vmov(d, 0);
                self.a.vmov(h, 1);
                self.high_done(k);
                return true;
            }
            Vpermq | Vpermpd => {
                let s = if from_mem { self.pair_at(true, 7, 6, i); [7, 6] } else { let s = i.op1_register().number(); [16 + s as R, self.high(s, 5)] };
                for to in 0..2 {
                    let n = imm >> (4 * to);
                    self.a.dup(3, to as R, s[(n >> 1 & 1) as usize], n & 1);
                    if n >> 2 & 3 != n & 3 { self.a.ins(3, to as R, 1, s[(n >> 3 & 1) as usize], n >> 2 & 1) }
                }
                let h = self.high_place(k);
                self.a.vmov(d, 0);
                self.a.vmov(h, 1);
                self.high_done(k);
                return true;
            }
            Vpermd | Vpermps => {
                if i.op_kind(2) == OpKind::Memory { self.pair_at(true, 7, 6, i); self.a.vmov(2, 7); self.a.vmov(3, 6) }
                else { let s = i.op2_register().number(); let h = self.high(s, 5); self.a.vmov(2, 16 + s as R); self.a.vmov(3, h) }
                let n = i.op1_register().number();
                let nh = self.high(n, 5);
                self.all(2, 0, 7);
                self.a.vand(4, 16 + n as R, 0);
                self.a.vand(0, nh, 0);
                self.words(4, 4);
                self.words(0, 0);
                let h = self.high_place(k);
                self.a.tbl(true, d, 2, 4);
                self.a.tbl(true, h, 2, 0);
                self.high_done(k);
                return true;
            }
            Pblendvb | Blendvps | Blendvpd => {
                let (a, c) = (i.op1_register().number(), i.op3_register().number());
                let (bl, bh) = self.source(i, 2, wide, Shape::Halves);
                let (ah, ch) = if wide { (self.high(a, 5), self.high(c, 4)) } else { (0, 0) };
                self.choose(m, d, 16 + a as R, bl, 16 + c as R);
                if wide { let h = self.high_place(k); self.choose(m, h, ah, bh, ch); self.high_done(k) } else { self.high_clear(k) }
                return true;
            }
            Vcvtps2ph => {
                // The nearest is what the host does.
                if imm & 7 != 0 { return false }
                let s = i.op1_register().number();
                self.a.v2(0, 0, 0, 0x16, 1, 16 + s as R);
                if wide { let h = self.high(s, 5); self.a.v2(1, 0, 0, 0x16, 1, h) }
                if to_mem { self.vstore(3 + wide as u32, 1, i) } else { self.a.vmov(d, 1); self.high_clear(k) }
                return true;
            }
            _ => {}
        }
        if self.plain(i, m) {
            if !to_mem && i.op0_register().is_xmm() && !matches!(m, Ucomiss | Ucomisd | Comiss | Comisd | Ptest | Vtestps | Vtestpd) { self.high_clear(k) }
            return true;
        }
        if to_mem || !(i.op0_register().is_xmm() || i.op0_register().is_ymm()) { return false }
        if let Some(f) = fused(i.mnemonic()) { self.fma(i, f, wide, k); return true }
        // Zero, whatever was there.
        if !mem && last == 2 && !has_imm && i.op1_register() == i.op2_register() && matches!(m, Pxor | Xorps | Xorpd | Psubb | Psubw | Psubd | Psubq) {
            self.a.vzero(d);
            self.high_clear(k);
            return true;
        }
        // The lanes to take are in the immediate: like older instructions with one source twice.
        let one = has_imm && matches!(m, Vpermilps | Vpermilpd);
        let m = match m { Vpermilps if one => Pshufd, Vpermilpd if one => Shufpd, m => m };
        if !wide && !one {
            if !self.binary(i, m, true) { return false }
            self.high_clear(k);
            return true;
        }

        let n = last - has_imm as u32;
        let s1 = i.op1_register();
        if is_shift(m) && has_imm {
            let ah = self.high(s1.number(), 5);
            self.shift_by(m, d, xmm(s1), imm);
            let h = self.high_place(k);
            self.shift_by(m, h, ah, imm);
            self.high_done(k);
            return true;
        }
        let shape = shape(m);
        let (bl, bh) = self.source(i, n, wide, shape);
        let (al, ah) = if n == 2 { (xmm(s1), if wide { self.high(s1.number(), 5) } else { 0 }) } else if one { (bl, bh) } else { (d, 0) };
        if shape == Shape::Narrow {
            if !self.core(m, 5, 5, bl, 0) || !self.core(m, 6, 6, bh, 0) { return false }
            self.a.zip(false, 3, d, 5, 6);
            self.high_clear(k);
            return true;
        }
        let (bl, bh) = if shape == Shape::Count { self.count(m, bl); (4, 4) } else { (bl, bh) };
        if !self.core(m, d, al, bl, imm) { return false }
        if !wide { self.high_clear(k); return true }
        let h = self.high_place(k);
        // With one source, `a` is not read.
        let ah = if n == 2 || one { ah } else { h };
        if !self.core(m, h, ah, bh, if one && m == Shufpd { imm >> 2 } else { high_imm(m, imm) }) { return false }
        self.high_done(k);
        true
    }

    /// The upper half of the destination is what its lower half is, or zero.
    fn both(&mut self, i: &Instruction, k: usize) -> bool {
        if i.op0_register().is_ymm() { let h = self.high_place(k); self.a.vmov(h, 16 + k as R); self.high_done(k) } else { self.high_clear(k) }
        true
    }
    /// Operand `n` in two halves.
    fn source(&mut self, i: &Instruction, n: u32, wide: bool, shape: Shape) -> (R, R) {
        let mem = i.op_kind(n) == OpKind::Memory;
        let widen = matches!(shape, Shape::Widen(_));
        let lo = if mem {
            let size = i.memory_size().size();
            if size == 32 { self.pair_at(true, 7, 6, i); return (7, 6) }
            self.vload(size.trailing_zeros(), 7, i);
            7
        } else { xmm(i.op_register(n)) };
        if !wide { return (lo, 0) }
        if let Shape::Widen(part) = shape { self.a.dup(part.trailing_zeros(), 6, lo, 1); return (lo, 6) }
        if mem || widen || !i.op_register(n).is_ymm() { return (lo, 0) }
        (lo, self.high(i.op_register(n).number(), 6))
    }

    fn fma(&mut self, i: &Instruction, f: Fused, wide: bool, k: usize) {
        let d = 16 + k as R;
        let b = self.source(i, 2, wide, Shape::Halves);
        let n = i.op1_register().number();
        let a = (16 + n as R, if wide { self.high(n, 5) } else { 0 });
        let o = (d, if wide { self.high(k, 4) } else { 0 });
        let dbl = f.size == 8;
        let z = 2 + dbl as u32;
        // x * y + z
        let pick = |o: R, a: R, b: R| match f.order { 132 => (o, b, a), 213 => (a, o, b), _ => (a, b, o) };
        if f.scalar {
            let (x, y, c) = pick(o.0, a.0, b.0);
            self.a.fused(match (f.negative, f.minus) { (false, false) => 0, (true, false) => 1, (true, true) => 2, _ => 3 }, dbl, 0, x, y, c);
            self.a.ins(z, d, 0, 0, 0);
            return self.high_clear(k);
        }
        if f.alternate {
            // Turn the sign of every other lane of `z`.
            match (dbl, f.minus) {
                (false, false) => self.all(3, 1, 0x8000_0000),
                (false, true) => self.all(3, 1, 1 << 63),
                (true, minus) => { self.a.vzero(1); self.a.imm(1, 1 << 63); self.a.ins_r(3, 1, minus as u32, 1) }
            }
        }
        for half in 0..1 + wide as u32 {
            let (x, y, c) = if half == 0 { pick(o.0, a.0, b.0) } else { pick(o.1, a.1, b.1) };
            let to = if half == 0 { d } else { self.high_place(k) };
            // The destination is most often `z` itself.
            let t = if to == c && c != x && c != y { to } else { 0 };
            if f.alternate { self.a.veor(t, c, 1) } else if f.minus { self.a.v2(1, 1, z, 0xf, t, c) } else if t != c { self.a.vmov(t, c) }
            self.a.vf(if f.negative { F_MLS } else { F_MLA }, z, t, x, y);
            if t != to { self.a.vmov(to, t) }
        }
        if wide { self.high_done(k) } else { self.high_clear(k) }
    }
}

fn is_shift(m: Mnemonic) -> bool {
    use Mnemonic::*;
    matches!(m, Psllw | Pslld | Psllq | Psrlw | Psrld | Psrlq | Psraw | Psrad | Pslldq | Psrldq)
}
/// Lane size, and op for `vshift`.
fn shift_kind(m: Mnemonic) -> (u32, u32) {
    use Mnemonic::*;
    (match m { Psllw | Psrlw | Psraw => 1, Pslld | Psrld | Psrad => 2, _ => 3 }, match m { Psllw | Pslld | Psllq => 0, Psrlw | Psrld | Psrlq => 1, _ => 2 })
}
fn fused(m: Mnemonic) -> Option<Fused> { Fused::of(&format!("{m:?}")) }
