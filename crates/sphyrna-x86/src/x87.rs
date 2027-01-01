use crate::f80::{Rounding, F80, NAN, NEAREST, ONE, ZERO};
use crate::interp::{address, load, store, Trap};
use crate::sse::{load128, store128};
use crate::{Cpu, C, N, V, Z};
use iced_x86::{Instruction, MemorySize, Mnemonic, OpKind, Register};
use std::cmp::Ordering;

/// The registers can be turned in `r`, so that translated code finds its ST(0) where it expects it.
#[derive(Clone)]
#[repr(C)]
pub struct Fpu {
    pub r: [F80; 8],
    /// Where ST(0) is in `r`.
    pub pos: u8,
    /// One bit for each place of `r` in use.
    pub used: u8,
    /// Places that have a number of 64 bits in the mantissa instead, for translated code that is allowed to be inexact.
    pub doubles: u8,
    /// Always 0, so that the four can be looked at together.
    pub nothing: u8,
    /// Where the register number 0 is in `r`.
    pub turn: u8,
    /// Numbers are not rounded to nearest (bits 0 and 1), or to less than 64 bits (bit 2).
    pub odd: u8,
    /// For `set_cw` to change, as `odd` belongs to it.
    pub cw: u16,
    /// Without the number of the register that is ST(0).
    pub sw: u16,
}
impl Default for Fpu { fn default() -> Self { Fpu { r: [ZERO; 8], pos: 0, used: 0, doubles: 0, nothing: 0, turn: 0, odd: 0, cw: 0x37f, sw: 0 } } }

impl Fpu {
    fn at(&self, n: usize) -> usize { (self.pos as usize + n) & 7 }
    /// Where a register is by its own number.
    fn fixed(&self, n: usize) -> usize { (self.turn as usize + n) & 7 }
    /// The number of the register that is ST(0).
    pub fn top(&self) -> u16 { (self.pos.wrapping_sub(self.turn) & 7) as u16 }
    fn set_top(&mut self, top: u16) { self.pos = self.fixed(top as usize) as u8 }
    /// `pos`, `used` and `doubles`, as translated code sees them.
    pub fn stack(&self) -> u32 { self.pos as u32 | (self.used as u32) << 8 | (self.doubles as u32) << 16 }
    pub fn set_cw(&mut self, cw: u16) {
        self.cw = cw;
        let c = Rounding::of(cw);
        self.odd = c.mode as u8 | ((c.bits != 64) as u8) << 2;
    }
    fn set_sw(&mut self, sw: u16) { self.sw = sw & !0x3800; self.set_top(sw >> 11 & 7) }
    /// One bit for each register in use, by their own numbers.
    pub fn valid(&self) -> u8 { self.used.rotate_right(self.turn as u32) }
    fn set_valid(&mut self, v: u8) { self.used = v.rotate_left(self.turn as u32) }
    /// Every use of MMX makes all registers valid, and the first one ST(0).
    pub(crate) fn begin_mmx(&mut self) { (self.pos, self.used) = (self.turn, 0xff) }
    pub(crate) fn mm(&self, n: usize) -> u64 { self.get(self.fixed(n)).m }
    pub(crate) fn set_mm(&mut self, n: usize, v: u64) { let k = self.fixed(n); self.put(k, F80 { m: v, se: 0xffff }) }
    /// What is at a place in `r`.
    fn get(&self, k: usize) -> F80 { let v = self.r[k]; if self.doubles >> k & 1 != 0 { F80::from_f64(f64::from_bits(v.m)) } else { v } }
    fn put(&mut self, k: usize, v: F80) { self.r[k] = v; self.doubles &= !(1 << k) }
    /// Make these places numbers of 64 bits.
    pub fn to_doubles(&mut self, which: u8) {
        for k in 0..8 { if (which & !self.doubles) >> k & 1 != 0 { self.r[k].m = self.r[k].to_f64().to_bits() } }
        self.doubles |= which
    }

    pub fn st(&self, n: usize) -> F80 { if self.used >> self.at(n) & 1 != 0 { self.get(self.at(n)) } else { NAN } }
    fn set(&mut self, n: usize, v: F80) { let k = self.at(n); self.put(k, v); self.used |= 1 << k }
    fn push(&mut self, v: F80) { self.pos = (self.pos + 7) & 7; self.set(0, v) }
    fn pop(&mut self) { self.used &= !(1 << self.pos); self.pos = (self.pos + 1) & 7 }
    fn status(&self) -> u16 { self.sw | self.top() << 11 }
    fn rounding(&self) -> Rounding { Rounding::of(self.cw) }
    /// C3, C2, C1, C0
    fn code(&mut self, c3: bool, c2: bool, c1: bool, c0: bool) {
        self.sw = self.sw & !0x4700 | (c3 as u16) << 14 | (c2 as u16) << 10 | (c1 as u16) << 9 | (c0 as u16) << 8
    }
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
        let v = f.get(f.fixed(k));
        let e = v.se & 0x7fff;
        t | (if f.valid() >> k & 1 == 0 { 3 } else if v.is_zero() { 1 } else if e == 0 || e == 0x7fff || v.m >> 63 == 0 { 2 } else { 0 }) << (2 * k)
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
    store(c, a + 4, 2, c.fpu.valid() as u64);
    store(c, a + 6, 2, 0);
    store(c, a + 8, 8, 0);
    store(c, a + 16, 8, 0);
    for k in 0..8 {
        let v = c.fpu.get(c.fpu.at(k));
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
    c.fpu.set_cw(load(c, a, 2) as u16);
    c.fpu.set_sw(load(c, a + 2, 2) as u16);
    c.fpu.set_valid(load(c, a + 4, 1) as u8);
    for k in 0..8 {
        let v = F80 { m: load(c, a + 32 + 16 * k as u64, 8), se: load(c, a + 40 + 16 * k as u64, 2) as u16 };
        let n = c.fpu.at(k);
        c.fpu.put(n, v);
    }
}

/// Pi and logarithms, rounded as the control word says.
pub fn constant(m: Mnemonic, mode: u32) -> F80 {
    // Rounded down, and if nearest is up.
    let (m, se, up) = match m {
        Mnemonic::Fldpi => (0xc90f_daa2_2168_c234, 0x4000, true),
        Mnemonic::Fldl2e => (0xb8aa_3b29_5c17_f0bb, 0x3fff, true),
        Mnemonic::Fldl2t => (0xd49a_784b_cd1b_8afe, 0x4000, false),
        Mnemonic::Fldlg2 => (0x9a20_9a84_fbcf_f798, 0x3ffd, true),
        _ => (0xb172_17f7_d1cf_79ab, 0x3ffe, true),
    };
    F80 { m: m + (mode == 2 || mode == 0 && up) as u64, se }
}

/// The state without the registers, in 14 bytes or 28.
fn store_env(c: &Cpu, a: u64, size: MemorySize) {
    let short = matches!(size, MemorySize::FpuEnv14 | MemorySize::FpuState94);
    for (k, v) in [c.fpu.cw, c.fpu.status(), tags(&c.fpu), 0, 0, 0, 0].into_iter().enumerate() {
        let (k, v) = (k as u64, v as u64);
        if short { store(c, a + 2 * k, 2, v) } else { store(c, a + 4 * k, 4, v | if k < 3 { 0xffff_0000 } else { 0 }) }
    }
}
fn load_env(c: &mut Cpu, a: u64, size: MemorySize) {
    let n = if matches!(size, MemorySize::FpuEnv14 | MemorySize::FpuState94) { 2 } else { 4 };
    let (cw, sw, t) = (load(c, a, 2) as u16, load(c, a + n, 2) as u16, load(c, a + 2 * n, 2));
    c.fpu.set_cw(cw);
    c.fpu.set_sw(sw);
    c.fpu.set_valid((0..8).fold(0, |u, k| u | ((t >> (2 * k) & 3 != 3) as u8) << k))
}

/// A number of 18 decimal digits, two in a byte, and its sign.
fn from_decimal(c: &Cpu, a: u64) -> F80 {
    let n = (0..9).rev().fold(0, |n, k| { let b = load(c, a + k, 1); n * 100 + (b >> 4) * 10 + (b & 15) });
    let v = F80::from_i64(n as i64);
    if load(c, a + 9, 1) & 0x80 != 0 { v.chs() } else { v }
}
fn to_decimal(c: &Cpu, a: u64, v: F80) {
    let n = v.to_int(c.fpu.rounding().mode, 64);
    if n.unsigned_abs() >= 10u64.pow(18) {
        store(c, a, 8, 3 << 62);
        return store(c, a + 8, 2, 0xffff)
    }
    let mut left = n.unsigned_abs();
    for k in 0..9 { store(c, a + k, 1, left / 10 % 10 << 4 | left % 10); left /= 100 }
    store(c, a + 9, 1, if v.neg() { 0x80 } else { 0 })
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
                    MemorySize::Float32 => store(c, a, 4, v.single(c.fpu.rounding()) as u64),
                    MemorySize::Float64 => store(c, a, 8, v.double(c.fpu.rounding())),
                    _ => { store(c, a, 8, v.m); store(c, a + 8, 2, v.se as u64) }
                }
            } else { c.fpu.set(st(0), v) }
            if m == Fstp { c.fpu.pop() }
        }
        Fist | Fistp | Fisttp => {
            let size = i.memory_size().size();
            let mode = if m == Fisttp { 3 } else { c.fpu.rounding().mode };
            let v = c.fpu.st(0).to_int(mode, size as u32 * 8);
            store(c, address(c, i), size, v as u64);
            if m != Fist { c.fpu.pop() }
        }
        Fbld => { let v = from_decimal(c, address(c, i)); c.fpu.push(v) }
        Fbstp => { to_decimal(c, address(c, i), c.fpu.st(0)); c.fpu.pop() }
        Fld1 => c.fpu.push(ONE),
        Fldz => c.fpu.push(ZERO),
        Fldpi | Fldl2e | Fldl2t | Fldlg2 | Fldln2 => { let v = constant(m, c.fpu.rounding().mode); c.fpu.push(v) }

        Fadd | Faddp | Fiadd | Fmul | Fmulp | Fimul | Fsub | Fsubp | Fisub | Fsubr | Fsubrp | Fisubr
        | Fdiv | Fdivp | Fidiv | Fdivr | Fdivrp | Fidivr => {
            let (d, b) = if mem { (0, fetch(c, i)) } else { (st(0), c.fpu.st(st(1))) };
            let a = c.fpu.st(d);
            let how = c.fpu.rounding();
            let r = match m {
                Fadd | Faddp | Fiadd => a.add(b, how),
                Fmul | Fmulp | Fimul => a.mul(b, how),
                Fsub | Fsubp | Fisub => a.sub(b, how),
                Fsubr | Fsubrp | Fisubr => b.sub(a, how),
                Fdiv | Fdivp | Fidiv => a.div(b, how),
                _ => b.div(a, how),
            };
            c.fpu.set(d, r);
            if matches!(m, Faddp | Fmulp | Fsubp | Fsubrp | Fdivp | Fdivrp) { c.fpu.pop() }
        }
        Fchs => { let v = c.fpu.st(0).chs(); c.fpu.set(0, v) }
        Fabs => { let v = c.fpu.st(0).abs(); c.fpu.set(0, v) }
        Fsqrt => { let v = c.fpu.st(0).sqrt(c.fpu.rounding()); c.fpu.set(0, v) }
        Frndint => { let v = c.fpu.st(0).round_int(c.fpu.rounding().mode); c.fpu.set(0, v) }
        Fxch => { let n = st(1); let (a, b) = (c.fpu.st(0), c.fpu.st(n)); c.fpu.set(0, b); c.fpu.set(n, a) }
        Fscale => {
            let n = c.fpu.st(1);
            let a = c.fpu.st(0);
            let far = if n.neg() { -70_000 } else { 70_000 };
            let k = match n.to_int(3, 64) { i64::MIN => far, k => k };
            let v = if n.is_nan() || a.is_nan() { a.add(n, NEAREST) }
                else if n.is_inf() && (if n.neg() { a.is_inf() } else { a.is_zero() }) { NAN }
                else if n.is_inf() && !a.is_inf() && !a.is_zero() { F80 { m: if n.neg() { 0 } else { 1 << 63 }, se: a.se & 0x8000 | if n.neg() { 0 } else { 0x7fff } } }
                else { a.scale(k, c.fpu.rounding()) };
            c.fpu.set(0, v)
        }
        Fprem | Fprem1 => {
            let (v, q) = c.fpu.st(0).rem(c.fpu.st(1), m == Fprem1);
            c.fpu.set(0, v);
            c.fpu.code(q & 2 != 0, false, q & 1 != 0, q & 4 != 0)
        }
        Fxtract => {
            let v = c.fpu.st(0);
            if v.is_nan() || v.is_inf() || v.is_zero() {
                // The exponent of zero is minus infinity.
                let e = if v.is_nan() { v.add(v, NEAREST) } else { F80 { m: 1 << 63, se: if v.is_zero() { 0xffff } else { 0x7fff } } };
                c.fpu.set(0, e);
                c.fpu.push(if v.is_nan() { e } else { v });
                return Ok(())
            }
            let n = v.scale(0, NEAREST);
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
            let used = c.fpu.used >> c.fpu.pos & 1 != 0;
            let v = c.fpu.get(c.fpu.pos as usize);
            let (c3, c2, c0) = if !used { (true, false, true) } else if v.is_invalid() { (false, false, false) } else if v.is_nan() { (false, false, true) } else if v.is_inf() { (false, true, true) }
                else if v.is_zero() { (true, false, false) } else if v.is_denormal() { (true, true, false) } else { (false, true, false) };
            c.fpu.code(c3, c2, v.neg(), c0)
        }
        Fcmovb | Fcmove | Fcmovbe | Fcmovu | Fcmovnb | Fcmovne | Fcmovnbe | Fcmovnu => {
            let yes = match m { Fcmovb => c.cf(), Fcmove => c.zf(), Fcmovbe => c.cf() || c.zf(), Fcmovu => c.parity(),
                Fcmovnb => !c.cf(), Fcmovne => !c.zf(), Fcmovnbe => !(c.cf() || c.zf()), _ => !c.parity() };
            if yes { let v = c.fpu.st(st(1)); c.fpu.set(0, v) }
        }

        Fnstcw | Fstcw => store(c, address(c, i), 2, c.fpu.cw as u64),
        Fldcw => { let v = load(c, address(c, i), 2) as u16; c.fpu.set_cw(v) }
        Fnstsw | Fstsw => {
            let v = c.fpu.status() as u64;
            if mem { store(c, address(c, i), 2, v) } else { crate::interp::set_reg(c, Register::AX, v) }
        }
        Fnclex | Fclex => c.fpu.sw &= !0x80ff,
        Fninit | Finit => c.fpu = Fpu::default(),
        Fnstenv | Fstenv => { store_env(c, address(c, i), i.memory_size()); c.fpu.cw |= 0x3f }
        Fldenv => load_env(c, address(c, i), i.memory_size()),
        Fnsave | Fsave => {
            let (a, size) = (address(c, i), i.memory_size());
            let n = if size == MemorySize::FpuState94 { 14 } else { 28 };
            for k in 0..8 {
                let (at, v) = (a + n + 10 * k as u64, c.fpu.get(c.fpu.at(k)));
                store(c, at, 8, v.m);
                store(c, at + 8, 2, v.se as u64);
            }
            store_env(c, a, size);
            c.fpu = Fpu::default()
        }
        Frstor => {
            let (a, size) = (address(c, i), i.memory_size());
            let n = if size == MemorySize::FpuState94 { 14 } else { 28 };
            let r: [F80; 8] = std::array::from_fn(|k| { let at = a + n + 10 * k as u64; F80 { m: load(c, at, 8), se: load(c, at + 8, 2) as u16 } });
            load_env(c, a, size);
            for (k, v) in r.into_iter().enumerate() { let n = c.fpu.at(k); c.fpu.put(n, v) }
        }
        Ffree => { let k = c.fpu.at(st(0)); c.fpu.used &= !(1 << k) }
        Fincstp => c.fpu.pos = (c.fpu.pos + 1) & 7,
        Fdecstp => c.fpu.pos = (c.fpu.pos + 7) & 7,
        Fnop | Wait | Emms => { if m == Emms { c.fpu.used = 0 } }

        Fsin => { let v = double(c.fpu.st(0), f64::sin); c.fpu.set(0, v); c.fpu.sw &= !0x400 }
        Fcos => { let v = double(c.fpu.st(0), f64::cos); c.fpu.set(0, v); c.fpu.sw &= !0x400 }
        Fsincos => { let v = c.fpu.st(0); c.fpu.set(0, double(v, f64::sin)); c.fpu.push(double(v, f64::cos)); c.fpu.sw &= !0x400 }
        Fptan => { let v = double(c.fpu.st(0), f64::tan); c.fpu.set(0, v); c.fpu.push(ONE); c.fpu.sw &= !0x400 }
        F2xm1 => { let v = double(c.fpu.st(0), |x| (x * std::f64::consts::LN_2).exp_m1()); c.fpu.set(0, v) }
        Fpatan => { let v = F80::from_f64(c.fpu.st(1).to_f64().atan2(c.fpu.st(0).to_f64())); c.fpu.set(1, v); c.fpu.pop() }
        Fyl2x => { let v = c.fpu.st(1).mul(double(c.fpu.st(0), f64::log2), NEAREST); c.fpu.set(1, v); c.fpu.pop() }
        Fyl2xp1 => { let v = c.fpu.st(1).mul(double(c.fpu.st(0), |x| x.ln_1p() / std::f64::consts::LN_2), NEAREST); c.fpu.set(1, v); c.fpu.pop() }
        _ => return Err(Trap::Unsupported),
    }
    Ok(())
}
