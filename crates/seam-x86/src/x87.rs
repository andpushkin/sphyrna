use crate::f80::{F80, NAN, ONE, ZERO};
use crate::interp::{address, load, store, Trap};
use crate::sse::{load128, store128};
use crate::{Cpu, C, N, V, Z};
use iced_x86::{Instruction, MemorySize, Mnemonic, OpKind, Register};
use std::cmp::Ordering;

#[derive(Clone)]
#[repr(C)]
pub struct Fpu { pub r: [F80; 8], pub top: u16, pub cw: u16, pub sw: u16, /// One bit for each register in use.
    pub used: u8 }
impl Default for Fpu { fn default() -> Self { Fpu { r: [ZERO; 8], top: 0, cw: 0x37f, sw: 0, used: 0 } } }

impl Fpu {
    fn at(&self, n: usize) -> usize { (self.top as usize + n) & 7 }
    pub fn st(&self, n: usize) -> F80 { if self.used >> self.at(n) & 1 != 0 { self.r[self.at(n)] } else { NAN } }
    fn set(&mut self, n: usize, v: F80) { let k = self.at(n); self.r[k] = v; self.used |= 1 << k }
    fn push(&mut self, v: F80) { self.top = (self.top + 7) & 7; self.set(0, v) }
    fn pop(&mut self) { self.used &= !(1 << self.top); self.top = (self.top + 1) & 7 }
    fn status(&self) -> u16 { self.sw & !0x3800 | self.top << 11 }
    fn mode(&self) -> u32 { self.cw as u32 >> 10 & 3 }
    /// C3, C2, C1, C0
    fn code(&mut self, c3: bool, c2: bool, c1: bool, c0: bool) {
        self.sw = self.sw & !0x4700 | (c3 as u16) << 14 | (c2 as u16) << 10 | (c1 as u16) << 9 | (c0 as u16) << 8
    }
    /// The precision that the control word asks for.
    fn fit(&self, v: F80) -> F80 { match self.cw >> 8 & 3 { 0 => F80::from_f64(v.to_f32() as f64), 2 => F80::from_f64(v.to_f64()), _ => v } }
}

fn fetch(c: &Cpu, i: &Instruction) -> F80 {
    let a = address(c, i);
    match i.memory_size() {
        MemorySize::Float32 => F80::from_f64(f32::from_bits(load(c, a, 4) as u32) as f64),
        MemorySize::Float64 => F80::from_f64(f64::from_bits(load(c, a, 8))),
        MemorySize::Int16 => F80::from_i64(load(c, a, 2) as i16 as i64),
        MemorySize::Int32 => F80::from_i64(load(c, a, 4) as i32 as i64),
        MemorySize::Int64 => F80::from_i64(load(c, a, 8) as i64),
        _ => F80 { m: load(c, a, 8), se: load(c, a + 8, 2) as u16 },
    }
}

fn tags(f: &Fpu) -> u16 {
    (0..8).fold(0, |t, k| {
        let v = f.r[k];
        let e = v.se & 0x7fff;
        t | (if f.used >> k & 1 == 0 { 3 } else if v.is_zero() { 1 } else if e == 0 || e == 0x7fff || v.m >> 63 == 0 { 2 } else { 0 }) << (2 * k)
    })
}

/// The registers of x87 and SSE in memory, as `fxsave` lays them out.
pub fn save(c: &Cpu, a: u64) { save_part(c, a, 3) }
fn save_part(c: &Cpu, a: u64, parts: u64) {
    if parts & 1 != 0 { save_x87(c, a) }
    if parts & 6 != 0 {
        store(c, a + 24, 4, c.mxcsr as u64);
        store(c, a + 28, 4, 0xffff);
    }
    if parts & 2 == 0 { return }
    for k in 0..16 { store128(c, a + 160 + 16 * k as u64, c.xmm[k]) }
}
fn save_x87(c: &Cpu, a: u64) {
    store(c, a, 2, c.fpu.cw as u64);
    store(c, a + 2, 2, c.fpu.status() as u64);
    store(c, a + 4, 2, c.fpu.used as u64);
    store(c, a + 6, 2, 0);
    store(c, a + 8, 8, 0);
    store(c, a + 16, 8, 0);
    for k in 0..8 {
        let v = c.fpu.r[c.fpu.at(k)];
        store(c, a + 32 + 16 * k as u64, 8, v.m);
        store(c, a + 40 + 16 * k as u64, 8, v.se as u64);
    }
}
pub fn restore(c: &mut Cpu, a: u64) {
    restore_x87(c, a);
    c.mxcsr = load(c, a + 24, 4) as u32;
    for k in 0..16 { c.xmm[k] = load128(c, a + 160 + 16 * k as u64) }
}

/// What `xsave` writes for x87, SSE and AVX: `fxsave`'s 512 bytes, a header of 64, and the upper halves.
/// The compact form is the same, as nothing is left out before those.
pub const XSAVE_SIZE: u64 = 512 + 64 + 256;
pub fn xsave(c: &Cpu, a: u64, parts: u64, compact: bool) {
    let parts = parts & 7;
    save_part(c, a, parts);
    if parts & 4 != 0 { for k in 0..16 { store128(c, a + 576 + 16 * k as u64, c.high[k]) } }
    let old = if compact { store(c, a + 520, 8, 1 << 63 | parts); 0 } else { load(c, a + 512, 8) & !parts };
    store(c, a + 512, 8, old | parts);
}
pub fn xrestore(c: &mut Cpu, a: u64, parts: u64) {
    let there = load(c, a + 512, 8);
    if parts & 1 != 0 { if there & 1 != 0 { restore_x87(c, a) } else { c.fpu = Fpu::default() } }
    if parts & 6 != 0 { c.mxcsr = load(c, a + 24, 4) as u32 }
    for k in 0..16 {
        if parts & 2 != 0 { c.xmm[k] = if there & 2 != 0 { load128(c, a + 160 + 16 * k as u64) } else { 0 } }
        if parts & 4 != 0 { c.high[k] = if there & 4 != 0 { load128(c, a + 576 + 16 * k as u64) } else { 0 } }
    }
}

fn restore_x87(c: &mut Cpu, a: u64) {
    c.fpu.cw = load(c, a, 2) as u16;
    c.fpu.sw = load(c, a + 2, 2) as u16;
    c.fpu.top = c.fpu.sw >> 11 & 7;
    c.fpu.used = load(c, a + 4, 1) as u8;
    for k in 0..8 {
        let v = F80 { m: load(c, a + 32 + 16 * k as u64, 8), se: load(c, a + 40 + 16 * k as u64, 2) as u16 };
        let n = c.fpu.at(k);
        c.fpu.r[n] = v;
    }
}

pub(crate) fn step(c: &mut Cpu, i: &Instruction) -> Result<(), Trap> {
    use Mnemonic::*;
    let m = i.mnemonic();
    let mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
    let st = |n: u32| i.op_register(n) as usize - Register::ST0 as usize;
    // Functions that few programs use, only as good as a double.
    let double = |v: F80, f: fn(f64) -> f64| F80::from_f64(f(v.to_f64()));

    match m {
        Fxsave | Fxsave64 => { let a = address(c, i); save(c, a) }
        Xsave | Xsave64 | Xsaveopt | Xsaveopt64 | Xsavec | Xsavec64 => {
            let (a, parts) = (address(c, i), c.gpr[2] << 32 | c.gpr[0] & 0xffff_ffff);
            if a & 63 != 0 { return Err(Trap::Privileged) }
            xsave(c, a, parts, matches!(m, Xsavec | Xsavec64))
        }
        Xrstor | Xrstor64 => {
            let (a, parts) = (address(c, i), c.gpr[2] << 32 | c.gpr[0] & 0xffff_ffff);
            if a & 63 != 0 { return Err(Trap::Privileged) }
            xrestore(c, a, parts)
        }
        Fxrstor | Fxrstor64 => { let a = address(c, i); restore(c, a) }
        Fld => { let v = if mem { fetch(c, i) } else { c.fpu.st(st(0)) }; c.fpu.push(v) }
        Fild => { let v = fetch(c, i); c.fpu.push(v) }
        Fst | Fstp => {
            let v = c.fpu.st(0);
            if mem {
                let a = address(c, i);
                match i.memory_size() {
                    MemorySize::Float32 => store(c, a, 4, v.to_f32().to_bits() as u64),
                    MemorySize::Float64 => store(c, a, 8, v.to_f64().to_bits()),
                    _ => { store(c, a, 8, v.m); store(c, a + 8, 2, v.se as u64) }
                }
            } else { c.fpu.set(st(0), v) }
            if m == Fstp { c.fpu.pop() }
        }
        Fist | Fistp | Fisttp => {
            let size = i.memory_size().size();
            let mode = if m == Fisttp { 3 } else { c.fpu.mode() };
            let v = c.fpu.st(0).to_int(mode, size as u32 * 8);
            store(c, address(c, i), size, v as u64);
            if m != Fist { c.fpu.pop() }
        }
        Fld1 => c.fpu.push(ONE),
        Fldz => c.fpu.push(ZERO),
        Fldpi => c.fpu.push(F80 { m: 0xc90f_daa2_2168_c235, se: 0x4000 }),
        Fldl2e => c.fpu.push(F80 { m: 0xb8aa_3b29_5c17_f0bc, se: 0x3fff }),
        Fldl2t => c.fpu.push(F80 { m: 0xd49a_784b_cd1b_8afe, se: 0x4000 }),
        Fldlg2 => c.fpu.push(F80 { m: 0x9a20_9a84_fbcf_f799, se: 0x3ffd }),
        Fldln2 => c.fpu.push(F80 { m: 0xb172_17f7_d1cf_79ac, se: 0x3ffe }),

        Fadd | Faddp | Fiadd | Fmul | Fmulp | Fimul | Fsub | Fsubp | Fisub | Fsubr | Fsubrp | Fisubr
        | Fdiv | Fdivp | Fidiv | Fdivr | Fdivrp | Fidivr => {
            let (d, b) = if mem { (0, fetch(c, i)) } else { (st(0), c.fpu.st(st(1))) };
            let a = c.fpu.st(d);
            let r = match m {
                Fadd | Faddp | Fiadd => a.add(b),
                Fmul | Fmulp | Fimul => a.mul(b),
                Fsub | Fsubp | Fisub => a.sub(b),
                Fsubr | Fsubrp | Fisubr => b.sub(a),
                Fdiv | Fdivp | Fidiv => a.div(b),
                _ => b.div(a),
            };
            let r = c.fpu.fit(r);
            c.fpu.set(d, r);
            if matches!(m, Faddp | Fmulp | Fsubp | Fsubrp | Fdivp | Fdivrp) { c.fpu.pop() }
        }
        Fchs => { let v = c.fpu.st(0).chs(); c.fpu.set(0, v) }
        Fabs => { let v = c.fpu.st(0).abs(); c.fpu.set(0, v) }
        Fsqrt => { let v = c.fpu.fit(c.fpu.st(0).sqrt()); c.fpu.set(0, v) }
        Frndint => { let v = c.fpu.st(0).round_int(c.fpu.mode()); c.fpu.set(0, v) }
        Fxch => { let n = st(1); let (a, b) = (c.fpu.st(0), c.fpu.st(n)); c.fpu.set(0, b); c.fpu.set(n, a) }
        Fscale => {
            let n = c.fpu.st(1);
            let a = c.fpu.st(0);
            let far = if n.neg() { -70_000 } else { 70_000 };
            let k = match n.to_int(3, 64) { i64::MIN => far, k => k };
            let v = if n.is_nan() || a.is_nan() { a.add(n) }
                else if n.is_inf() && (if n.neg() { a.is_inf() } else { a.is_zero() }) { NAN }
                else if n.is_inf() && !a.is_inf() && !a.is_zero() { F80 { m: if n.neg() { 0 } else { 1 << 63 }, se: a.se & 0x8000 | if n.neg() { 0 } else { 0x7fff } } }
                else { a.scale(k) };
            c.fpu.set(0, v)
        }
        Fprem | Fprem1 => {
            let (v, q) = c.fpu.st(0).rem(c.fpu.st(1), m == Fprem1);
            c.fpu.set(0, v);
            c.fpu.code(q & 2 != 0, false, q & 1 != 0, q & 4 != 0)
        }
        Fxtract => {
            let v = c.fpu.st(0);
            if v.is_nan() || v.is_inf() || v.is_zero() { return Err(Trap::Unsupported) }
            let n = v.scale(0);
            let e = (n.se & 0x7fff) as i64 - 16383;
            c.fpu.set(0, F80::from_i64(e));
            c.fpu.push(F80 { se: n.se & 0x8000 | 16383, ..n })
        }

        Fcom | Fcomp | Fcompp | Fucom | Fucomp | Fucompp | Ficom | Ficomp | Ftst => {
            let b = match m {
                Ftst => ZERO,
                Fcompp | Fucompp => c.fpu.st(1),
                _ if mem => fetch(c, i),
                _ => c.fpu.st(st(1)),
            };
            let o = c.fpu.st(0).cmp(b);
            c.fpu.code(matches!(o, None | Some(Ordering::Equal)), o.is_none(), false, matches!(o, None | Some(Ordering::Less)));
            if matches!(m, Fcomp | Fcompp | Fucomp | Fucompp | Ficomp) { c.fpu.pop() }
            if matches!(m, Fcompp | Fucompp) { c.fpu.pop() }
        }
        Fcomi | Fcomip | Fucomi | Fucomip => {
            let o = c.fpu.st(0).cmp(c.fpu.st(st(1)));
            c.set_flag(Z, matches!(o, None | Some(Ordering::Equal)));
            c.set_flag(C, matches!(o, None | Some(Ordering::Less)));
            c.set_flag(N, false);
            c.set_flag(V, false);
            c.pf = o.is_some() as u64;
            c.af = 0;
            if matches!(m, Fcomip | Fucomip) { c.fpu.pop() }
        }
        Fxam => {
            let used = c.fpu.used >> c.fpu.top & 1 != 0;
            let v = c.fpu.r[c.fpu.top as usize];
            let (c3, c2, c0) = if !used { (true, false, true) } else if v.is_nan() { (false, false, true) } else if v.is_inf() { (false, true, true) }
                else if v.is_zero() { (true, false, false) } else if v.is_denormal() { (true, true, false) } else { (false, true, false) };
            c.fpu.code(c3, c2, v.neg(), c0)
        }
        Fcmovb | Fcmove | Fcmovbe | Fcmovu | Fcmovnb | Fcmovne | Fcmovnbe | Fcmovnu => {
            let yes = match m { Fcmovb => c.cf(), Fcmove => c.zf(), Fcmovbe => c.cf() || c.zf(), Fcmovu => c.parity(),
                Fcmovnb => !c.cf(), Fcmovne => !c.zf(), Fcmovnbe => !(c.cf() || c.zf()), _ => !c.parity() };
            if yes { let v = c.fpu.st(st(1)); c.fpu.set(0, v) }
        }

        Fnstcw | Fstcw => store(c, address(c, i), 2, c.fpu.cw as u64),
        Fldcw => c.fpu.cw = load(c, address(c, i), 2) as u16,
        Fnstsw | Fstsw => {
            let v = c.fpu.status() as u64;
            if mem { store(c, address(c, i), 2, v) } else { crate::interp::set_reg(c, Register::AX, v) }
        }
        Fnclex | Fclex => c.fpu.sw &= !0x80ff,
        Fninit | Finit => c.fpu = Fpu::default(),
        Fnstenv | Fstenv => {
            let a = address(c, i);
            for (k, v) in [c.fpu.cw as u64, c.fpu.status() as u64, tags(&c.fpu) as u64, 0, 0, 0, 0].into_iter().enumerate() {
                store(c, a + 4 * k as u64, 4, v | if k < 3 { 0xffff_0000 } else { 0 })
            }
            c.fpu.cw |= 0x3f
        }
        Fldenv => {
            let a = address(c, i);
            c.fpu.cw = load(c, a, 2) as u16;
            c.fpu.sw = load(c, a + 4, 2) as u16;
            c.fpu.top = c.fpu.sw >> 11 & 7;
            let t = load(c, a + 8, 2);
            c.fpu.used = (0..8).fold(0, |u, k| u | ((t >> (2 * k) & 3 != 3) as u8) << k)
        }
        Ffree => { let k = c.fpu.at(st(0)); c.fpu.used &= !(1 << k) }
        Fincstp => c.fpu.top = (c.fpu.top + 1) & 7,
        Fdecstp => c.fpu.top = (c.fpu.top + 7) & 7,
        Fnop | Wait | Emms => { if m == Emms { c.fpu.used = 0 } }

        Fsin => { let v = double(c.fpu.st(0), f64::sin); c.fpu.set(0, v); c.fpu.sw &= !0x400 }
        Fcos => { let v = double(c.fpu.st(0), f64::cos); c.fpu.set(0, v); c.fpu.sw &= !0x400 }
        Fsincos => { let v = c.fpu.st(0); c.fpu.set(0, double(v, f64::sin)); c.fpu.push(double(v, f64::cos)); c.fpu.sw &= !0x400 }
        Fptan => { let v = double(c.fpu.st(0), f64::tan); c.fpu.set(0, v); c.fpu.push(ONE); c.fpu.sw &= !0x400 }
        F2xm1 => { let v = double(c.fpu.st(0), |x| (x * std::f64::consts::LN_2).exp_m1()); c.fpu.set(0, v) }
        Fpatan => { let v = F80::from_f64(c.fpu.st(1).to_f64().atan2(c.fpu.st(0).to_f64())); c.fpu.set(1, v); c.fpu.pop() }
        Fyl2x => { let v = c.fpu.st(1).mul(double(c.fpu.st(0), f64::log2)); c.fpu.set(1, v); c.fpu.pop() }
        Fyl2xp1 => { let v = c.fpu.st(1).mul(double(c.fpu.st(0), |x| x.ln_1p() / std::f64::consts::LN_2)); c.fpu.set(1, v); c.fpu.pop() }
        _ => return Err(Trap::Unsupported),
    }
    Ok(())
}
