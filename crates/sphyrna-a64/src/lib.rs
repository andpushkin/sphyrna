//! Encodes the arm64 instructions that the translator uses. The tests compare
//! every form with the system's assembler.
#![allow(clippy::too_many_arguments)]
mod numbers;

pub use numbers::{fits12, fits_mem};

pub type R = u8;
pub const ZR: R = 31;
pub const SP: R = 31;

/// Conditions.
pub mod cc {
    pub const EQ: u8 = 0; pub const NE: u8 = 1; pub const CS: u8 = 2; pub const CC: u8 = 3;
    pub const MI: u8 = 4; pub const PL: u8 = 5; pub const VS: u8 = 6; pub const VC: u8 = 7;
    pub const HI: u8 = 8; pub const LS: u8 = 9; pub const GE: u8 = 10; pub const LT: u8 = 11;
    pub const GT: u8 = 12; pub const LE: u8 = 13; pub const AL: u8 = 14;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sh { Lsl = 0, Lsr = 1, Asr = 2, Ror = 3 }

/// A place in the code that jumps to a label not known yet.
#[derive(Clone, Copy, Debug)]
pub struct Fix(pub usize);

#[derive(Default)]
pub struct Asm { pub code: Vec<u32> }

fn r(x: R) -> u32 { x as u32 & 31 }

/// The encoding of a value as a logical immediate, as N:immr:imms.
pub fn bitmask(v: u64, wide: bool) -> Option<u32> {
    let v = if wide { v } else { (v & 0xffff_ffff) | v << 32 };
    if v == 0 || v == u64::MAX { return None }
    let mut size = 64;
    while size > 2 {
        let h = size / 2;
        let m = (1u64 << h) - 1;
        if v & m != v >> h & m { break }
        size = h;
    }
    let m = if size == 64 { u64::MAX } else { (1 << size) - 1 };
    let e = v & m;
    let ones = e.count_ones();
    // Rotate until it is a run of ones from bit 0.
    let rot = (0..size).find(|k| {
        let t = if *k == 0 { e } else { (e >> k | e << (size - k)) & m };
        t == if ones == 64 { u64::MAX } else { (1 << ones) - 1 }
    })?;
    let immr = (size - rot) % size;
    let imms = (!(size * 2 - 1) & 0x3f) | (ones - 1);
    Some(((size == 64) as u32) << 12 | immr << 6 | imms)
}

impl Asm {
    pub fn w(&mut self, x: u32) { self.code.push(x) }
    pub fn here(&self) -> usize { self.code.len() }

    // Moves and constants.
    pub fn mov(&mut self, wide: bool, d: R, s: R) { self.orr(wide, d, ZR, s, Sh::Lsl, 0) }
    pub fn mov_sp(&mut self, d: R, s: R) { self.add_i(true, d, s, 0) }
    pub fn movz(&mut self, d: R, v: u16, hw: u32) { self.w(0xd280_0000 | hw << 21 | (v as u32) << 5 | r(d)) }
    pub fn movn(&mut self, wide: bool, d: R, v: u16, hw: u32) { self.w(0x1280_0000 | (wide as u32) << 31 | hw << 21 | (v as u32) << 5 | r(d)) }
    pub fn movk(&mut self, d: R, v: u16, hw: u32) { self.w(0xf280_0000 | hw << 21 | (v as u32) << 5 | r(d)) }
    pub fn imm(&mut self, d: R, v: u64) {
        let part = |k: u32| (v >> (16 * k)) as u16;
        let zeros = (0..4).filter(|k| part(*k) == 0).count();
        let ones = (0..4).filter(|k| part(*k) == 0xffff).count();
        if v == 0 { return self.movz(d, 0, 0) }
        if zeros < 3 && ones < 3 {
            if let Some(m) = bitmask(v, true) { return self.w(0xb200_0000 | m << 10 | r(ZR) << 5 | r(d)) }
        }
        let (skip, neg) = if ones > zeros { (0xffff, true) } else { (0, false) };
        let mut first = true;
        for k in 0..4 {
            if part(k) == skip { continue }
            if !first { self.movk(d, part(k), k) }
            else if neg { self.movn(true, d, !part(k), k) }
            else { self.movz(d, part(k), k) }
            first = false;
        }
        if first { self.movn(true, d, 0, 0) }
    }

    // Arithmetic. `s` sets the flags.
    fn addsub(&mut self, wide: bool, sub: bool, s: bool, d: R, n: R, m: R, sh: Sh, k: u32) {
        self.w(0x0b00_0000 | (wide as u32) << 31 | (sub as u32) << 30 | (s as u32) << 29 | (sh as u32) << 22 | r(m) << 16 | k << 10 | r(n) << 5 | r(d))
    }
    pub fn add(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.addsub(wide, false, false, d, n, m, sh, k) }
    pub fn adds(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.addsub(wide, false, true, d, n, m, sh, k) }
    pub fn sub(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.addsub(wide, true, false, d, n, m, sh, k) }
    pub fn subs(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.addsub(wide, true, true, d, n, m, sh, k) }
    fn addsub_i(&mut self, wide: bool, sub: bool, s: bool, d: R, n: R, v: u64) {
        assert!(fits12(v));
        let v = if v < 4096 { v as u32 } else { (v >> 12) as u32 | 1 << 12 };
        self.w(0x1100_0000 | (wide as u32) << 31 | (sub as u32) << 30 | (s as u32) << 29 | v << 10 | r(n) << 5 | r(d))
    }
    pub fn add_i(&mut self, wide: bool, d: R, n: R, v: u64) { self.addsub_i(wide, false, false, d, n, v) }
    pub fn adds_i(&mut self, wide: bool, d: R, n: R, v: u64) { self.addsub_i(wide, false, true, d, n, v) }
    pub fn sub_i(&mut self, wide: bool, d: R, n: R, v: u64) { self.addsub_i(wide, true, false, d, n, v) }
    pub fn subs_i(&mut self, wide: bool, d: R, n: R, v: u64) { self.addsub_i(wide, true, true, d, n, v) }
    /// `cmp xn, wm, sxtw`
    pub fn cmp_sxtw(&mut self, n: R, m: R) { self.w(0xeb20_c01f | r(m) << 16 | r(n) << 5) }
    pub fn adc(&mut self, wide: bool, s: bool, d: R, n: R, m: R) { self.w(0x1a00_0000 | (wide as u32) << 31 | (s as u32) << 29 | r(m) << 16 | r(n) << 5 | r(d)) }
    pub fn sbc(&mut self, wide: bool, s: bool, d: R, n: R, m: R) { self.w(0x5a00_0000 | (wide as u32) << 31 | (s as u32) << 29 | r(m) << 16 | r(n) << 5 | r(d)) }

    // Logic.
    fn logic(&mut self, wide: bool, op: u32, not: bool, d: R, n: R, m: R, sh: Sh, k: u32) {
        self.w(0x0a00_0000 | (wide as u32) << 31 | op << 29 | (sh as u32) << 22 | (not as u32) << 21 | r(m) << 16 | k << 10 | r(n) << 5 | r(d))
    }
    pub fn and(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.logic(wide, 0, false, d, n, m, sh, k) }
    pub fn orr(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.logic(wide, 1, false, d, n, m, sh, k) }
    pub fn eor(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.logic(wide, 2, false, d, n, m, sh, k) }
    pub fn ands(&mut self, wide: bool, d: R, n: R, m: R, sh: Sh, k: u32) { self.logic(wide, 3, false, d, n, m, sh, k) }
    pub fn bic(&mut self, wide: bool, d: R, n: R, m: R) { self.logic(wide, 0, true, d, n, m, Sh::Lsl, 0) }
    pub fn bics(&mut self, wide: bool, d: R, n: R, m: R) { self.logic(wide, 3, true, d, n, m, Sh::Lsl, 0) }
    pub fn orn(&mut self, wide: bool, d: R, n: R, m: R) { self.logic(wide, 1, true, d, n, m, Sh::Lsl, 0) }
    /// op: 0 and, 1 orr, 2 eor, 3 ands. False if the value has no encoding.
    pub fn logic_i(&mut self, wide: bool, op: u32, d: R, n: R, v: u64) -> bool {
        let Some(m) = bitmask(v, wide) else { return false };
        self.w(0x1200_0000 | (wide as u32) << 31 | op << 29 | m << 10 | r(n) << 5 | r(d));
        true
    }

    // Bit fields and shifts.
    fn bfm(&mut self, wide: bool, op: u32, d: R, n: R, immr: u32, imms: u32) {
        self.w(0x1300_0000 | (wide as u32) << 31 | op << 29 | (wide as u32) << 22 | immr << 16 | imms << 10 | r(n) << 5 | r(d))
    }
    pub fn ubfx(&mut self, wide: bool, d: R, n: R, at: u32, len: u32) { self.bfm(wide, 2, d, n, at, at + len - 1) }
    pub fn sbfx(&mut self, wide: bool, d: R, n: R, at: u32, len: u32) { self.bfm(wide, 0, d, n, at, at + len - 1) }
    pub fn bfi(&mut self, wide: bool, d: R, n: R, at: u32, len: u32) { let b = if wide { 64 } else { 32 }; self.bfm(wide, 1, d, n, (b - at) % b, len - 1) }
    pub fn ubfiz(&mut self, wide: bool, d: R, n: R, at: u32, len: u32) { let b = if wide { 64 } else { 32 }; self.bfm(wide, 2, d, n, (b - at) % b, len - 1) }
    pub fn lsl_i(&mut self, wide: bool, d: R, n: R, k: u32) { let b = if wide { 64 } else { 32 }; self.bfm(wide, 2, d, n, (b - k) % b, b - 1 - k) }
    pub fn lsr_i(&mut self, wide: bool, d: R, n: R, k: u32) { self.bfm(wide, 2, d, n, k, if wide { 63 } else { 31 }) }
    pub fn asr_i(&mut self, wide: bool, d: R, n: R, k: u32) { self.bfm(wide, 0, d, n, k, if wide { 63 } else { 31 }) }
    pub fn extr(&mut self, wide: bool, d: R, n: R, m: R, k: u32) { self.w(0x1380_0000 | (wide as u32) << 31 | (wide as u32) << 22 | r(m) << 16 | k << 10 | r(n) << 5 | r(d)) }
    fn two(&mut self, wide: bool, op: u32, d: R, n: R, m: R) { self.w(0x1ac0_0000 | (wide as u32) << 31 | r(m) << 16 | op << 10 | r(n) << 5 | r(d)) }
    pub fn shift_v(&mut self, wide: bool, sh: Sh, d: R, n: R, m: R) { self.two(wide, 8 | sh as u32, d, n, m) }
    pub fn udiv(&mut self, wide: bool, d: R, n: R, m: R) { self.two(wide, 2, d, n, m) }
    pub fn sdiv(&mut self, wide: bool, d: R, n: R, m: R) { self.two(wide, 3, d, n, m) }
    pub fn madd(&mut self, wide: bool, d: R, n: R, m: R, a: R) { self.w(0x1b00_0000 | (wide as u32) << 31 | r(m) << 16 | r(a) << 10 | r(n) << 5 | r(d)) }
    pub fn msub(&mut self, wide: bool, d: R, n: R, m: R, a: R) { self.w(0x1b00_8000 | (wide as u32) << 31 | r(m) << 16 | r(a) << 10 | r(n) << 5 | r(d)) }
    pub fn smull(&mut self, d: R, n: R, m: R) { self.w(0x9b20_7c00 | r(m) << 16 | r(n) << 5 | r(d)) }
    pub fn umull(&mut self, d: R, n: R, m: R) { self.w(0x9ba0_7c00 | r(m) << 16 | r(n) << 5 | r(d)) }
    pub fn smulh(&mut self, d: R, n: R, m: R) { self.w(0x9b40_7c00 | r(m) << 16 | r(n) << 5 | r(d)) }
    pub fn umulh(&mut self, d: R, n: R, m: R) { self.w(0x9bc0_7c00 | r(m) << 16 | r(n) << 5 | r(d)) }
    fn one(&mut self, wide: bool, op: u32, d: R, n: R) { self.w(0x5ac0_0000 | (wide as u32) << 31 | op << 10 | r(n) << 5 | r(d)) }
    pub fn rbit(&mut self, wide: bool, d: R, n: R) { self.one(wide, 0, d, n) }
    pub fn rev(&mut self, wide: bool, d: R, n: R) { self.one(wide, 2 + wide as u32, d, n) }
    pub fn clz(&mut self, wide: bool, d: R, n: R) { self.one(wide, 4, d, n) }

    // Conditions and flags.
    /// op: 0 csel, 1 csinc, 2 csinv, 3 csneg.
    pub fn csel(&mut self, wide: bool, op: u32, d: R, n: R, m: R, c: u8) {
        self.w(0x1a80_0000 | (wide as u32) << 31 | (op >> 1) << 30 | r(m) << 16 | (c as u32) << 12 | (op & 1) << 10 | r(n) << 5 | r(d))
    }
    /// Compare, or if the condition does not hold, set the flags to `nzcv`.
    pub fn ccmp(&mut self, wide: bool, n: R, m: R, nzcv: u32, c: u8) { self.w(0x7a40_0000 | (wide as u32) << 31 | r(m) << 16 | (c as u32) << 12 | r(n) << 5 | nzcv) }
    pub fn cset(&mut self, d: R, c: u8) { self.csel(true, 1, d, ZR, ZR, c ^ 1) }
    pub fn csetm(&mut self, wide: bool, d: R, c: u8) { self.csel(wide, 2, d, ZR, ZR, c ^ 1) }
    pub fn mrs_nzcv(&mut self, d: R) { self.w(0xd53b_4200 | r(d)) }
    pub fn msr_nzcv(&mut self, d: R) { self.w(0xd51b_4200 | r(d)) }

    // Jumps. Distances are in instructions.
    pub fn b_to(&mut self, to: usize) { let d = to as i64 - self.here() as i64; self.w(0x1400_0000 | d as u32 & 0x03ff_ffff) }
    pub fn b(&mut self) -> Fix { self.w(0x1400_0000); Fix(self.here() - 1) }
    pub fn b_cond(&mut self, c: u8) -> Fix { self.w(0x5400_0000 | c as u32); Fix(self.here() - 1) }
    pub fn cbz(&mut self, wide: bool, n: R) -> Fix { self.w(0x3400_0000 | (wide as u32) << 31 | r(n)); Fix(self.here() - 1) }
    pub fn cbnz(&mut self, wide: bool, n: R) -> Fix { self.w(0x3500_0000 | (wide as u32) << 31 | r(n)); Fix(self.here() - 1) }
    pub fn tbz(&mut self, n: R, bit: u32) -> Fix { self.w(0x3600_0000 | (bit >> 5) << 31 | (bit & 31) << 19 | r(n)); Fix(self.here() - 1) }
    pub fn tbnz(&mut self, n: R, bit: u32) -> Fix { self.w(0x3700_0000 | (bit >> 5) << 31 | (bit & 31) << 19 | r(n)); Fix(self.here() - 1) }
    pub fn adr(&mut self, d: R) -> Fix { self.w(0x1000_0000 | r(d)); Fix(self.here() - 1) }
    pub fn fix(&mut self, f: Fix) { self.fix_to(f, self.here()) }
    pub fn fix_to(&mut self, f: Fix, to: usize) {
        let d = to as i64 - f.0 as i64;
        let x = &mut self.code[f.0];
        *x |= match *x >> 24 {
            0x14 | 0x94 => { d as u32 & 0x03ff_ffff }
            0x54 | 0x34 | 0x35 | 0xb4 | 0xb5 => { assert!(d.abs() < 1 << 18); (d as u32 & 0x7ffff) << 5 }
            0x10 => { assert!(d.abs() < 1 << 18); (d as u32 & 0x7ffff) << 5 }
            _ => { assert!(d.abs() < 1 << 13); (d as u32 & 0x3fff) << 5 }
        };
    }
    pub fn br(&mut self, n: R) { self.w(0xd61f_0000 | r(n) << 5) }
    pub fn blr(&mut self, n: R) { self.w(0xd63f_0000 | r(n) << 5) }
    pub fn ret(&mut self, n: R) { self.w(0xd65f_0000 | r(n) << 5) }
    pub fn nop(&mut self) { self.w(0xd503_201f) }

    // Memory. `size` is log2 of the bytes.
    /// Zero-extending load, or store, at a scaled or unscaled offset. False if it does not fit.
    pub fn mem_i(&mut self, load: bool, size: u32, t: R, n: R, off: i64) -> bool {
        self.mem_op(0x3800_0000 | size << 30 | (load as u32) << 22, size, t, n, off)
    }
    /// Sign-extending load to 64 or 32 bits.
    pub fn lds_i(&mut self, wide: bool, size: u32, t: R, n: R, off: i64) -> bool {
        self.mem_op(0x3880_0000 | size << 30 | (!wide as u32) << 22, size, t, n, off)
    }
    /// SIMD register: size 2, 3 or 4.
    pub fn vmem_i(&mut self, load: bool, size: u32, t: R, n: R, off: i64) -> bool {
        let base = if size == 4 { 0x3c80_0000 } else { 0x3c00_0000 | size << 30 };
        self.mem_op(base | (load as u32) << 22, size, t, n, off)
    }
    fn mem_op(&mut self, base: u32, size: u32, t: R, n: R, off: i64) -> bool {
        if off >= 0 && off & ((1 << size) - 1) == 0 && off >> size < 4096 {
            self.w(base | 1 << 24 | ((off >> size) as u32) << 10 | r(n) << 5 | r(t));
        } else if (-256..256).contains(&off) {
            self.w(base | (off as u32 & 0x1ff) << 12 | r(n) << 5 | r(t));
        } else { return false }
        true
    }
    /// `[n, m, lsl #size]` or `[n, m]`; `base` picks the kind as above.
    pub fn mem_r(&mut self, load: bool, size: u32, t: R, n: R, m: R, scaled: bool) { self.w(0x3820_6800 | size << 30 | (load as u32) << 22 | r(m) << 16 | (scaled as u32) << 12 | r(n) << 5 | r(t)) }
    pub fn lds_r(&mut self, wide: bool, size: u32, t: R, n: R, m: R, scaled: bool) { self.w(0x38a0_6800 | size << 30 | (!wide as u32) << 22 | r(m) << 16 | (scaled as u32) << 12 | r(n) << 5 | r(t)) }
    pub fn vmem_r(&mut self, load: bool, size: u32, t: R, n: R, m: R, scaled: bool) {
        let base = if size == 4 { 0x3ca0_6800 } else { 0x3c20_6800 | size << 30 };
        self.w(base | (load as u32) << 22 | r(m) << 16 | (scaled as u32) << 12 | r(n) << 5 | r(t))
    }
    pub fn str_pre(&mut self, size: u32, t: R, n: R, off: i32) { self.w(0x3800_0c00 | size << 30 | (off as u32 & 0x1ff) << 12 | r(n) << 5 | r(t)) }
    pub fn ldr_post(&mut self, size: u32, t: R, n: R, off: i32) { self.w(0x3840_0400 | size << 30 | (off as u32 & 0x1ff) << 12 | r(n) << 5 | r(t)) }
    /// mode: 1 post-index, 2 offset, 3 pre-index.
    pub fn pair(&mut self, load: bool, mode: u32, a: R, b: R, n: R, off: i32) { self.w(0xa800_0000 | mode << 23 | (load as u32) << 22 | ((off >> 3) as u32 & 0x7f) << 15 | r(b) << 10 | r(n) << 5 | r(a)) }
    pub fn vpair(&mut self, load: bool, mode: u32, a: R, b: R, n: R, off: i32) { self.w(0xac00_0000 | mode << 23 | (load as u32) << 22 | ((off >> 4) as u32 & 0x7f) << 15 | r(b) << 10 | r(n) << 5 | r(a)) }
    pub fn dpair(&mut self, load: bool, a: R, b: R, n: R, off: i32) { self.w(0x6d00_0000 | (load as u32) << 22 | ((off >> 3) as u32 & 0x7f) << 15 | r(b) << 10 | r(n) << 5 | r(a)) }
    pub fn ldapr(&mut self, size: u32, t: R, n: R) { self.w(0x38bf_c000 | size << 30 | r(n) << 5 | r(t)) }
    pub fn stlr(&mut self, size: u32, t: R, n: R) { self.w(0x089f_fc00 | size << 30 | r(n) << 5 | r(t)) }
    pub fn dmb_ish(&mut self) { self.w(0xd503_3bbf) }
    pub fn dmb_ishld(&mut self) { self.w(0xd503_39bf) }
    /// Atomic, sequentially consistent. op: 0 ldadd, 1 ldclr, 2 ldeor, 3 ldset, 8 swp.
    pub fn atomic(&mut self, op: u32, size: u32, s: R, t: R, n: R) { self.w(0x38e0_0000 | size << 30 | r(s) << 16 | op << 12 | r(n) << 5 | r(t)) }
    /// `casal`: compares with `s`, which gets the old value, and stores `t`.
    pub fn casal(&mut self, size: u32, s: R, t: R, n: R) { self.w(0x08e0_fc00 | size << 30 | r(s) << 16 | r(n) << 5 | r(t)) }

    // SIMD and floating point. `z` is log2 of the lane size in bytes.
    /// Lane-wise with three registers. `u` and `op` are the fields of the instruction.
    pub fn v3(&mut self, u: u32, z: u32, op: u32, d: R, n: R, m: R) { self.w(0x4e20_0400 | u << 29 | z << 22 | r(m) << 16 | op << 11 | r(n) << 5 | r(d)) }
    /// One register: two-register miscellaneous.
    pub fn v2(&mut self, q: u32, u: u32, z: u32, op: u32, d: R, n: R) { self.w(0x0e20_0800 | q << 30 | u << 29 | z << 22 | op << 12 | r(n) << 5 | r(d)) }
    /// Widening with three registers. `high` takes the upper halves.
    pub fn vlong(&mut self, high: bool, u: u32, z: u32, op: u32, d: R, n: R, m: R) { self.w(0x0e20_0000 | (high as u32) << 30 | u << 29 | z << 22 | r(m) << 16 | op << 12 | r(n) << 5 | r(d)) }
    pub fn vand(&mut self, d: R, n: R, m: R) { self.v3(0, 0, 3, d, n, m) }
    pub fn vbic(&mut self, d: R, n: R, m: R) { self.v3(0, 1, 3, d, n, m) }
    pub fn vorr(&mut self, d: R, n: R, m: R) { self.v3(0, 2, 3, d, n, m) }
    pub fn veor(&mut self, d: R, n: R, m: R) { self.v3(1, 0, 3, d, n, m) }
    pub fn vbsl(&mut self, d: R, n: R, m: R) { self.v3(1, 1, 3, d, n, m) }
    pub fn vmov(&mut self, d: R, n: R) { self.vorr(d, n, n) }
    pub fn vnot(&mut self, d: R, n: R) { self.v2(1, 1, 0, 5, d, n) }
    pub fn vzero(&mut self, d: R) { self.w(0x6f00_e400 | r(d)) }
    /// `movi v.4s, #v, lsl #24`
    pub fn movi_top(&mut self, d: R, v: u8) { self.w(0x4f00_6400 | (v as u32 >> 5) << 16 | (v as u32 & 31) << 5 | r(d)) }
    /// op: 0 shift left, 1 unsigned right, 2 signed right, 3 unsigned right and add.
    pub fn vshift(&mut self, op: u32, z: u32, d: R, n: R, k: u32) {
        let bits = 8 << z;
        let (u, code, v) = match op { 0 => (0, 10, bits + k), 1 => (1, 0, 2 * bits - k), 2 => (0, 0, 2 * bits - k), _ => (1, 2, 2 * bits - k) };
        self.w(0x4f00_0400 | u << 29 | v << 16 | code << 11 | r(n) << 5 | r(d))
    }
    pub fn zip(&mut self, second: bool, z: u32, d: R, n: R, m: R) { self.w(0x4e00_3800 | z << 22 | r(m) << 16 | (second as u32) << 14 | r(n) << 5 | r(d)) }
    pub fn uzp2(&mut self, z: u32, d: R, n: R, m: R) { self.w(0x4e00_5800 | z << 22 | r(m) << 16 | r(n) << 5 | r(d)) }
    pub fn uzp1(&mut self, z: u32, d: R, n: R, m: R) { self.w(0x4e00_1800 | z << 22 | r(m) << 16 | r(n) << 5 | r(d)) }
    pub fn trn(&mut self, second: bool, z: u32, d: R, n: R, m: R) { self.w(0x4e00_2800 | z << 22 | r(m) << 16 | (second as u32) << 14 | r(n) << 5 | r(d)) }
    /// `movi v.16b, #v`
    pub fn movi_b(&mut self, d: R, v: u8) { self.w(0x4f00_e400 | (v as u32 >> 5) << 16 | (v as u32 & 31) << 5 | r(d)) }
    /// Bytes of `n`, or of `n` and the register after it, by the numbers in `m`. Zero for those out of range.
    pub fn tbl(&mut self, two: bool, d: R, n: R, m: R) { self.w(0x4e00_0000 | r(m) << 16 | (two as u32) << 13 | r(n) << 5 | r(d)) }
    /// Shift right with rounding, to lanes of half the size: `z` is theirs. `high` fills the upper half.
    pub fn rshrn(&mut self, high: bool, z: u32, d: R, n: R, k: u32) { self.w(0x0f00_8c00 | (high as u32) << 30 | ((16 << z) - k) << 16 | r(n) << 5 | r(d)) }
    /// To lanes of twice the size: `z` is that of the source.
    pub fn widen(&mut self, high: bool, unsigned: bool, z: u32, d: R, n: R) { self.w(0x0f00_a400 | (high as u32) << 30 | (unsigned as u32) << 29 | (8 << z) << 16 | r(n) << 5 | r(d)) }
    /// op: 0 encrypt, 1 decrypt, 2 mix columns, 3 its inverse.
    pub fn aes(&mut self, op: u32, d: R, n: R) { self.w(0x4e28_4800 | op << 12 | r(n) << 5 | r(d)) }
    pub fn pmull(&mut self, high: bool, d: R, n: R, m: R) { self.w(0x0ee0_e000 | (high as u32) << 30 | r(m) << 16 | r(n) << 5 | r(d)) }
    pub fn crc32c(&mut self, size: u32, d: R, n: R, m: R) { self.w(0x1ac0_5000 | ((size == 3) as u32) << 31 | size << 10 | r(m) << 16 | r(n) << 5 | r(d)) }
    /// The sum of eight bytes.
    pub fn addv_b(&mut self, d: R, n: R) { self.w(0x0e31_b800 | r(n) << 5 | r(d)) }
    /// op: 0 a + n * m, 1 a - n * m, 2 -a - n * m, 3 -a + n * m.
    pub fn fused(&mut self, op: u32, dbl: bool, d: R, n: R, m: R, a: R) { self.w(0x1f00_0000 | (dbl as u32) << 22 | (op >> 1) << 21 | r(m) << 16 | (op & 1) << 15 | r(a) << 10 | r(n) << 5 | r(d)) }
    pub fn ext(&mut self, d: R, n: R, m: R, k: u32) { self.w(0x6e00_0000 | r(m) << 16 | k << 11 | r(n) << 5 | r(d)) }
    /// Lane `i` of `d` becomes lane `j` of `n`.
    pub fn ins(&mut self, z: u32, d: R, i: u32, n: R, j: u32) { self.w(0x6e00_0400 | (i << 1 | 1) << z << 16 | j << z << 11 | r(n) << 5 | r(d)) }
    pub fn ins_r(&mut self, z: u32, d: R, i: u32, n: R) { self.w(0x4e00_1c00 | (i << 1 | 1) << z << 16 | r(n) << 5 | r(d)) }
    pub fn umov(&mut self, z: u32, d: R, n: R, i: u32) { self.w(0x0e00_3c00 | ((z == 3) as u32) << 30 | (i << 1 | 1) << z << 16 | r(n) << 5 | r(d)) }
    pub fn dup(&mut self, z: u32, d: R, n: R, i: u32) { self.w(0x4e00_0400 | (i << 1 | 1) << z << 16 | r(n) << 5 | r(d)) }
    pub fn dup_r(&mut self, z: u32, d: R, n: R) { self.w(0x4e00_0c00 | 1 << z << 16 | r(n) << 5 | r(d)) }
    /// Vector: `z` 2 or 3. op is one of `F_*`.
    pub fn vf(&mut self, op: (u32, u32, u32), z: u32, d: R, n: R, m: R) { self.v3(op.0, op.1 << 1 | (z - 2), op.2, d, n, m) }
    /// Scalar add 2, sub 3, mul 0, div 1.
    pub fn sf(&mut self, op: u32, dbl: bool, d: R, n: R, m: R) { self.w(0x1e20_0800 | (dbl as u32) << 22 | r(m) << 16 | op << 12 | r(n) << 5 | r(d)) }
    pub fn fsqrt(&mut self, dbl: bool, d: R, n: R) { self.w(0x1e21_c000 | (dbl as u32) << 22 | r(n) << 5 | r(d)) }
    pub fn fcvt(&mut self, to_dbl: bool, d: R, n: R) { self.w(if to_dbl { 0x1e22_c000 } else { 0x1e62_4000 } | r(n) << 5 | r(d)) }
    pub fn fcmp(&mut self, dbl: bool, n: R, m: R) { self.w(0x1e20_2000 | (dbl as u32) << 22 | r(m) << 16 | r(n) << 5) }
    pub fn fcsel(&mut self, dbl: bool, d: R, n: R, m: R, c: u8) { self.w(0x1e20_0c00 | (dbl as u32) << 22 | r(m) << 16 | (c as u32) << 12 | r(n) << 5 | r(d)) }
    pub fn fccmp(&mut self, dbl: bool, n: R, m: R, nzcv: u32, c: u8) { self.w(0x1e20_0400 | (dbl as u32) << 22 | r(m) << 16 | (c as u32) << 12 | r(n) << 5 | nzcv) }
    /// Between general and SIMD registers. op: 2 scvtf, 7/6 fmov to/from SIMD, 24 fcvtzs, 0 fcvtns.
    pub fn fgen(&mut self, wide: bool, dbl: bool, op: u32, d: R, n: R) { self.w(0x1e20_0000 | (wide as u32) << 31 | (dbl as u32) << 22 | op << 16 | r(n) << 5 | r(d)) }
    pub fn fmov_dd(&mut self, d: R, n: R) { self.w(0x1e60_4000 | r(n) << 5 | r(d)) }
    pub fn fmov_ss(&mut self, d: R, n: R) { self.w(0x1e20_4000 | r(n) << 5 | r(d)) }
}

pub const F_ADD: (u32, u32, u32) = (0, 0, 0x1a);
pub const F_SUB: (u32, u32, u32) = (0, 1, 0x1a);
pub const F_MUL: (u32, u32, u32) = (1, 0, 0x1b);
pub const F_DIV: (u32, u32, u32) = (1, 0, 0x1f);
pub const F_ADDP: (u32, u32, u32) = (1, 0, 0x1a);
pub const F_MLA: (u32, u32, u32) = (0, 0, 0x19);
pub const F_MLS: (u32, u32, u32) = (0, 1, 0x19);
pub const F_CMEQ: (u32, u32, u32) = (0, 0, 0x1c);
pub const F_CMGE: (u32, u32, u32) = (1, 0, 0x1c);
pub const F_CMGT: (u32, u32, u32) = (1, 1, 0x1c);

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    #[cfg_attr(not(target_arch = "aarch64"), ignore = "needs an assembler for arm64")]
    fn same_as_the_assembler() {
        let mut a = Asm::default();
        let mut text = String::from(".arch armv8.2-a+rcpc+crypto\n");
        macro_rules! t { ($s:expr, $f:ident($($x:expr),*)) => { text.push_str(&$s.replace("{{", "{").replace("}}", "}")); text.push('\n'); let n = a.here(); let _ = a.$f($($x),*); assert_eq!(a.here(), n + 1, $s); } }
        use Sh::*;
        t!("mov x3, x4", mov(true, 3, 4)); t!("mov w3, w4", mov(false, 3, 4)); t!("mov x29, sp", mov_sp(29, SP));
        t!("movz x1, #0x1234, lsl #32", movz(1, 0x1234, 2)); t!("movn w1, #5", movn(false, 1, 5, 0)); t!("movk x1, #7, lsl #48", movk(1, 7, 3));
        t!("mov x1, #0xff00ff00ff00ff00", imm(1, 0xff00_ff00_ff00_ff00)); t!("mov x1, #-1", imm(1, u64::MAX)); t!("mov x1, #-20", imm(1, -20i64 as u64));
        t!("add x1, x2, x3, lsl #4", add(true, 1, 2, 3, Lsl, 4)); t!("adds w1, w2, w3, lsl #24", adds(false, 1, 2, 3, Lsl, 24));
        t!("sub x1, x2, x3", sub(true, 1, 2, 3, Lsl, 0)); t!("subs w1, w2, w3, asr #3", subs(false, 1, 2, 3, Asr, 3));
        t!("add x1, x2, #4095", add_i(true, 1, 2, 4095)); t!("adds x1, x2, #0x5000", adds_i(true, 1, 2, 0x5000));
        t!("sub w1, w2, #1", sub_i(false, 1, 2, 1)); t!("cmp w2, #9", subs_i(false, ZR, 2, 9));
        t!("cmp x5, w6, sxtw", cmp_sxtw(5, 6)); t!("adcs x1, x2, x3", adc(true, true, 1, 2, 3)); t!("sbc w1, w2, w3", sbc(false, false, 1, 2, 3));
        t!("and x1, x2, x3", and(true, 1, 2, 3, Lsl, 0)); t!("orr w1, w2, w3, lsr #3", orr(false, 1, 2, 3, Lsr, 3)); t!("eor x1, x2, x3, ror #9", eor(true, 1, 2, 3, Ror, 9));
        t!("tst w1, w2", ands(false, ZR, 1, 2, Lsl, 0)); t!("mvn x1, x2", orn(true, 1, ZR, 2));
        t!("eor x23, x23, #0x20000000", logic_i(true, 2, 23, 23, 0x2000_0000)); t!("and w1, w2, #0xfffffff0", logic_i(false, 0, 1, 2, 0xffff_fff0));
        t!("tst w23, #0x60000000", logic_i(false, 3, ZR, 23, 0x6000_0000)); t!("orr x1, x2, #0x8000000000000001", logic_i(true, 1, 1, 2, 0x8000_0000_0000_0001));
        t!("ubfx x1, x2, #8, #8", ubfx(true, 1, 2, 8, 8)); t!("sbfx w1, w2, #3, #5", sbfx(false, 1, 2, 3, 5)); t!("bfi x1, x2, #8, #8", bfi(true, 1, 2, 8, 8));
        t!("ubfiz x1, x2, #29, #1", ubfiz(true, 1, 2, 29, 1)); t!("lsl x1, x2, #3", lsl_i(true, 1, 2, 3)); t!("lsl w1, w2, #31", lsl_i(false, 1, 2, 31));
        t!("lsr w1, w2, #7", lsr_i(false, 1, 2, 7)); t!("asr x1, x2, #63", asr_i(true, 1, 2, 63)); t!("extr x1, x2, x3, #5", extr(true, 1, 2, 3, 5)); t!("ror w1, w2, #5", extr(false, 1, 2, 2, 5));
        t!("lsl x1, x2, x3", shift_v(true, Lsl, 1, 2, 3)); t!("ror w1, w2, w3", shift_v(false, Ror, 1, 2, 3)); t!("udiv x1, x2, x3", udiv(true, 1, 2, 3)); t!("sdiv w1, w2, w3", sdiv(false, 1, 2, 3));
        t!("madd x1, x2, x3, x4", madd(true, 1, 2, 3, 4)); t!("msub w1, w2, w3, w4", msub(false, 1, 2, 3, 4)); t!("smull x1, w2, w3", smull(1, 2, 3)); t!("umull x1, w2, w3", umull(1, 2, 3));
        t!("smulh x1, x2, x3", smulh(1, 2, 3)); t!("umulh x1, x2, x3", umulh(1, 2, 3)); t!("rbit w1, w2", rbit(false, 1, 2)); t!("rev x1, x2", rev(true, 1, 2)); t!("rev w1, w2", rev(false, 1, 2)); t!("clz x1, x2", clz(true, 1, 2));
        t!("csel x1, x2, x3, ne", csel(true, 0, 1, 2, 3, cc::NE)); t!("csinc w1, w2, wzr, vc", csel(false, 1, 1, 2, ZR, cc::VC)); t!("cset x1, lt", cset(1, cc::LT)); t!("csetm w1, cc", csetm(false, 1, cc::CC));
        t!("mrs x1, nzcv", mrs_nzcv(1)); t!("msr nzcv, x1", msr_nzcv(1)); t!("br x3", br(3)); t!("blr x3", blr(3)); t!("ret", ret(30)); t!("nop", nop());
        t!("ldr x1, [x2, #8]", mem_i(true, 3, 1, 2, 8)); t!("ldurb w1, [x2, #-1]", mem_i(true, 0, 1, 2, -1)); t!("strh w1, [x2, #2]", mem_i(false, 1, 1, 2, 2)); t!("stur w1, [x2, #3]", mem_i(false, 2, 1, 2, 3));
        t!("ldrsb x1, [x2]", lds_i(true, 0, 1, 2, 0)); t!("ldrsh w1, [x2, #2]", lds_i(false, 1, 1, 2, 2)); t!("ldursw x1, [x2, #-4]", lds_i(true, 2, 1, 2, -4));
        t!("ldr q1, [x2, #16]", vmem_i(true, 4, 1, 2, 16)); t!("stur q1, [x2, #-8]", vmem_i(false, 4, 1, 2, -8)); t!("ldr s1, [x2, #4]", vmem_i(true, 2, 1, 2, 4)); t!("str d1, [x2]", vmem_i(false, 3, 1, 2, 0));
        t!("ldr w1, [x2, x3, lsl #2]", mem_r(true, 2, 1, 2, 3, true)); t!("strb w1, [x2, x3]", mem_r(false, 0, 1, 2, 3, false)); t!("ldrsw x1, [x2, x3, lsl #2]", lds_r(true, 2, 1, 2, 3, true)); t!("ldr q1, [x2, x3]", vmem_r(true, 4, 1, 2, 3, false)); t!("str d1, [x2, x3, lsl #3]", vmem_r(false, 3, 1, 2, 3, true));
        t!("str w1, [x2, #-4]!", str_pre(2, 1, 2, -4)); t!("ldr w1, [x2], #4", ldr_post(2, 1, 2, 4)); t!("str x1, [x2, #-8]!", str_pre(3, 1, 2, -8)); t!("ldr x1, [x2], #8", ldr_post(3, 1, 2, 8)); t!("stp x1, x2, [x3, #-16]!", pair(false, 3, 1, 2, 3, -16)); t!("ldp x1, x2, [x3], #16", pair(true, 1, 1, 2, 3, 16)); t!("ldp x1, x2, [x3, #16]", pair(true, 2, 1, 2, 3, 16)); t!("stp q1, q2, [x3, #32]", vpair(false, 2, 1, 2, 3, 32));
        t!("ldapr x1, [x2]", ldapr(3, 1, 2)); t!("ldaprb w1, [x2]", ldapr(0, 1, 2)); t!("stlr w1, [x2]", stlr(2, 1, 2)); t!("dmb ish", dmb_ish()); t!("dmb ishld", dmb_ishld());
        t!("ldaddal x1, x2, [x3]", atomic(0, 3, 1, 2, 3)); t!("ldclralb w1, w2, [x3]", atomic(1, 0, 1, 2, 3)); t!("ldeoral w1, w2, [x3]", atomic(2, 2, 1, 2, 3)); t!("ldsetalh w1, w2, [x3]", atomic(3, 1, 1, 2, 3)); t!("swpal x1, x2, [x3]", atomic(8, 3, 1, 2, 3)); t!("casal x1, x2, [x3]", casal(3, 1, 2, 3));
        t!("and v1.16b, v2.16b, v3.16b", vand(1, 2, 3)); t!("bic v1.16b, v2.16b, v3.16b", vbic(1, 2, 3)); t!("orr v1.16b, v2.16b, v3.16b", vorr(1, 2, 3)); t!("eor v1.16b, v2.16b, v3.16b", veor(1, 2, 3)); t!("bsl v1.16b, v2.16b, v3.16b", vbsl(1, 2, 3)); t!("mvn v1.16b, v2.16b", vnot(1, 2)); t!("movi v1.2d, #0", vzero(1)); t!("movi v1.4s, #0x4f, lsl #24", movi_top(1, 0x4f)); t!("movi v1.4s, #0x80, lsl #24", movi_top(1, 0x80));
        t!("add v1.4s, v2.4s, v3.4s", v3(0, 2, 0x10, 1, 2, 3)); t!("sub v1.2d, v2.2d, v3.2d", v3(1, 3, 0x10, 1, 2, 3)); t!("cmeq v1.16b, v2.16b, v3.16b", v3(1, 0, 0x11, 1, 2, 3)); t!("cmgt v1.8h, v2.8h, v3.8h", v3(0, 1, 6, 1, 2, 3));
        t!("sqadd v1.8h, v2.8h, v3.8h", v3(0, 1, 1, 1, 2, 3)); t!("uqsub v1.16b, v2.16b, v3.16b", v3(1, 0, 5, 1, 2, 3)); t!("umin v1.16b, v2.16b, v3.16b", v3(1, 0, 0xd, 1, 2, 3)); t!("smax v1.8h, v2.8h, v3.8h", v3(0, 1, 0xc, 1, 2, 3)); t!("mul v1.8h, v2.8h, v3.8h", v3(0, 1, 0x13, 1, 2, 3)); t!("urhadd v1.16b, v2.16b, v3.16b", v3(1, 0, 2, 1, 2, 3)); t!("uabd v1.16b, v2.16b, v3.16b", v3(1, 0, 0xe, 1, 2, 3)); t!("ushl v1.2d, v2.2d, v3.2d", v3(1, 3, 8, 1, 2, 3)); t!("sshl v1.4s, v2.4s, v3.4s", v3(0, 2, 8, 1, 2, 3)); t!("addp v1.4s, v2.4s, v3.4s", v3(0, 2, 0x17, 1, 2, 3));
        t!("smull v1.4s, v2.4h, v3.4h", vlong(false, 0, 1, 12, 1, 2, 3)); t!("umull2 v1.4s, v2.8h, v3.8h", vlong(true, 1, 1, 12, 1, 2, 3)); t!("umull v1.2d, v2.2s, v3.2s", vlong(false, 1, 2, 12, 1, 2, 3));
        t!("sqxtn v1.8b, v2.8h", v2(0, 0, 0, 0x14, 1, 2)); t!("sqxtn2 v1.8h, v2.4s", v2(1, 0, 1, 0x14, 1, 2)); t!("sqxtun v1.8b, v2.8h", v2(0, 1, 0, 0x12, 1, 2)); t!("xtn v1.2s, v2.2d", v2(0, 0, 2, 0x12, 1, 2)); t!("uaddlp v1.8h, v2.16b", v2(1, 1, 0, 2, 1, 2)); t!("rev64 v1.4s, v2.4s", v2(1, 0, 2, 0, 1, 2));
        t!("scvtf v1.4s, v2.4s", v2(1, 0, 0, 0x1d, 1, 2)); t!("scvtf v1.2d, v2.2d", v2(1, 0, 1, 0x1d, 1, 2)); t!("fcvtzs v1.4s, v2.4s", v2(1, 0, 2, 0x1b, 1, 2)); t!("fcvtns v1.4s, v2.4s", v2(1, 0, 0, 0x1a, 1, 2)); t!("fcvtl v1.2d, v2.2s", v2(0, 0, 1, 0x17, 1, 2)); t!("fcvtn v1.2s, v2.2d", v2(0, 0, 1, 0x16, 1, 2)); t!("fsqrt v1.2d, v2.2d", v2(1, 1, 3, 0x1f, 1, 2));
        t!("shl v1.4s, v2.4s, #5", vshift(0, 2, 1, 2, 5)); t!("ushr v1.8h, v2.8h, #16", vshift(1, 1, 1, 2, 16)); t!("sshr v1.4s, v2.4s, #31", vshift(2, 2, 1, 2, 31)); t!("usra v1.2d, v2.2d, #28", vshift(3, 3, 1, 2, 28));
        t!("zip1 v1.8h, v2.8h, v3.8h", zip(false, 1, 1, 2, 3)); t!("zip2 v1.2d, v2.2d, v3.2d", zip(true, 3, 1, 2, 3)); t!("uzp2 v1.8h, v2.8h, v3.8h", uzp2(1, 1, 2, 3)); t!("ext v1.16b, v2.16b, v3.16b, #8", ext(1, 2, 3, 8));
        t!("mov v1.s[2], v2.s[1]", ins(2, 1, 2, 2, 1)); t!("mov v1.d[1], x2", ins_r(3, 1, 1, 2)); t!("umov w1, v2.h[3]", umov(1, 1, 2, 3)); t!("mov x1, v2.d[1]", umov(3, 1, 2, 1)); t!("dup v1.4s, v2.s[3]", dup(2, 1, 2, 3)); t!("dup v1.2d, x2", dup_r(3, 1, 2));
        t!("fadd v1.4s, v2.4s, v3.4s", vf(F_ADD, 2, 1, 2, 3)); t!("fsub v1.2d, v2.2d, v3.2d", vf(F_SUB, 3, 1, 2, 3)); t!("fmul v1.2d, v2.2d, v3.2d", vf(F_MUL, 3, 1, 2, 3)); t!("fdiv v1.4s, v2.4s, v3.4s", vf(F_DIV, 2, 1, 2, 3)); t!("fcmeq v1.4s, v2.4s, v3.4s", vf(F_CMEQ, 2, 1, 2, 3)); t!("fcmge v1.2d, v2.2d, v3.2d", vf(F_CMGE, 3, 1, 2, 3)); t!("fcmgt v1.2d, v2.2d, v3.2d", vf(F_CMGT, 3, 1, 2, 3));
        t!("fadd d1, d2, d3", sf(2, true, 1, 2, 3)); t!("fdiv s1, s2, s3", sf(1, false, 1, 2, 3)); t!("fsqrt d1, d2", fsqrt(true, 1, 2)); t!("fcvt d1, s2", fcvt(true, 1, 2)); t!("fcvt s1, d2", fcvt(false, 1, 2)); t!("fcmp d1, d2", fcmp(true, 1, 2)); t!("fccmp s1, s2, #1, eq", fccmp(false, 1, 2, 1, cc::EQ));
        t!("scvtf d1, x2", fgen(true, true, 2, 1, 2)); t!("scvtf s1, w2", fgen(false, false, 2, 1, 2)); t!("fmov d1, x2", fgen(true, true, 7, 1, 2)); t!("fmov x1, d2", fgen(true, true, 6, 1, 2)); t!("fmov w1, s2", fgen(false, false, 6, 1, 2)); t!("fmov s1, w2", fgen(false, false, 7, 1, 2)); t!("fcvtzs x1, d2", fgen(true, true, 24, 1, 2)); t!("fcvtns w1, s2", fgen(false, false, 0, 1, 2)); t!("fmov d1, d2", fmov_dd(1, 2)); t!("fmov s1, s2", fmov_ss(1, 2));
        t!("bic x1, x2, x3", bic(true, 1, 2, 3)); t!("bics w1, w2, w3", bics(false, 1, 2, 3)); t!("stp d8, d9, [sp, #96]", dpair(false, 8, 9, SP, 96)); t!("ldp d8, d9, [sp, #96]", dpair(true, 8, 9, SP, 96));
        t!("uzp1 v1.8h, v2.8h, v3.8h", uzp1(1, 1, 2, 3)); t!("trn1 v1.4s, v2.4s, v3.4s", trn(false, 2, 1, 2, 3)); t!("trn2 v1.4s, v2.4s, v3.4s", trn(true, 2, 1, 2, 3)); t!("movi v1.16b, #0x8f", movi_b(1, 0x8f));
        t!("tbl v1.16b, {{v2.16b}}, v3.16b", tbl(false, 1, 2, 3)); t!("tbl v1.16b, {{v2.16b, v3.16b}}, v4.16b", tbl(true, 1, 2, 4)); t!("rshrn v1.4h, v2.4s, #15", rshrn(false, 1, 1, 2, 15)); t!("rshrn2 v1.8h, v2.4s, #15", rshrn(true, 1, 1, 2, 15));
        t!("sxtl v1.8h, v2.8b", widen(false, false, 0, 1, 2)); t!("uxtl2 v1.4s, v2.8h", widen(true, true, 1, 1, 2)); t!("sxtl v1.2d, v2.2s", widen(false, false, 2, 1, 2));
        t!("aese v1.16b, v2.16b", aes(0, 1, 2)); t!("aesd v1.16b, v2.16b", aes(1, 1, 2)); t!("aesmc v1.16b, v2.16b", aes(2, 1, 2)); t!("aesimc v1.16b, v2.16b", aes(3, 1, 2));
        t!("pmull v1.1q, v2.1d, v3.1d", pmull(false, 1, 2, 3)); t!("pmull2 v1.1q, v2.2d, v3.2d", pmull(true, 1, 2, 3)); t!("crc32cb w1, w2, w3", crc32c(0, 1, 2, 3)); t!("crc32cx w1, w2, x3", crc32c(3, 1, 2, 3));
        t!("cnt v1.8b, v2.8b", v2(0, 0, 0, 5, 1, 2)); t!("addv b1, v2.8b", addv_b(1, 2)); t!("fmadd d1, d2, d3, d4", fused(0, true, 1, 2, 3, 4)); t!("fmsub s1, s2, s3, s4", fused(1, false, 1, 2, 3, 4));
        t!("fnmadd d1, d2, d3, d4", fused(2, true, 1, 2, 3, 4)); t!("fnmsub d1, d2, d3, d4", fused(3, true, 1, 2, 3, 4)); t!("fmla v1.4s, v2.4s, v3.4s", vf(F_MLA, 2, 1, 2, 3)); t!("fmls v1.2d, v2.2d, v3.2d", vf(F_MLS, 3, 1, 2, 3));
        t!("faddp v1.4s, v2.4s, v3.4s", vf(F_ADDP, 2, 1, 2, 3)); t!("addp v1.8h, v2.8h, v3.8h", v3(0, 1, 0x17, 1, 2, 3)); t!("umaxp v1.4s, v2.4s, v3.4s", v3(1, 2, 0x14, 1, 2, 3)); t!("cmhi v1.2d, v2.2d, v3.2d", v3(1, 3, 6, 1, 2, 3));
        t!("neg v1.4s, v2.4s", v2(1, 1, 2, 0xb, 1, 2)); t!("abs v1.8h, v2.8h", v2(1, 0, 1, 0xb, 1, 2)); t!("sqxtun v1.4h, v2.4s", v2(0, 1, 1, 0x12, 1, 2)); t!("fneg v1.4s, v2.4s", v2(1, 1, 2, 0xf, 1, 2)); t!("fneg v1.2d, v2.2d", v2(1, 1, 3, 0xf, 1, 2));
        t!("frintn v1.4s, v2.4s", v2(1, 0, 0, 0x18, 1, 2)); t!("frintm v1.2d, v2.2d", v2(1, 0, 1, 0x19, 1, 2)); t!("frintp v1.4s, v2.4s", v2(1, 0, 2, 0x18, 1, 2)); t!("frintz v1.2d, v2.2d", v2(1, 0, 3, 0x19, 1, 2));
        t!("fcvtzs v1.2d, v2.2d", v2(1, 0, 3, 0x1b, 1, 2)); t!("fcvtns v1.2d, v2.2d", v2(1, 0, 1, 0x1a, 1, 2)); t!("fcvtl v1.4s, v2.4h", v2(0, 0, 0, 0x17, 1, 2)); t!("fcvtn v1.4h, v2.4s", v2(0, 0, 0, 0x16, 1, 2)); t!("fcvtl v1.2d, v2.2s", v2(0, 0, 1, 0x17, 1, 2));
        t!("cmtst v1.16b, v2.16b, v3.16b", v3(0, 0, 0x11, 1, 2, 3)); t!("sshl v1.4s, v2.4s, v3.4s", v3(0, 2, 8, 1, 2, 3)); t!("fmov d1, d2", fmov_dd(1, 2));
        let n = a.here();
        text.push_str("1: b 2f\nb.eq 2f\ncbz x1, 2f\ncbnz w1, 2f\ntbz x1, #40, 2f\ntbnz w1, #3, 2f\nadr x1, 2f\nb 1b\n2:\n");
        let f = [a.b(), a.b_cond(cc::EQ), a.cbz(true, 1), a.cbnz(false, 1), a.tbz(1, 40), a.tbnz(1, 3), a.adr(1)];
        a.b_to(n);
        for x in f { a.fix(x) }

        let dir = std::env::temp_dir().join(format!("sphyrna-a64-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("t.s"), &text).unwrap();
        let run = |c: &mut Command| assert!(c.status().unwrap().success());
        run(Command::new("as").arg("-o").arg(dir.join("t.o")).arg(dir.join("t.s")));
        run(Command::new("objcopy").args(["-O", "binary", "-j", ".text"]).arg(dir.join("t.o")).arg(dir.join("t.bin")));
        let want: Vec<u32> = std::fs::read(dir.join("t.bin")).unwrap().chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        let lines: Vec<_> = text.lines().skip(1).collect();
        let bad: Vec<_> = (0..want.len()).filter(|k| want[*k] != a.code[*k]).map(|k| format!("{}: {:08x}, not {:08x}", lines[k], want[k], a.code[k])).collect();
        assert!(bad.is_empty(), "{bad:#?}");
        assert_eq!(want.len(), a.code.len());
    }

    /// The value of N:immr:imms, bit by bit: in each element, ones from bit 0, turned right.
    fn value(e: u32) -> Option<u64> {
        let (n, turn, s) = (e >> 12, e >> 6 & 63, e & 63);
        let size = if n == 1 { 64 } else { [32, 16, 8, 4, 2].into_iter().find(|size| s & size == 0)? };
        let (turn, ones) = (turn % size, s % size + 1);
        if ones == size { return None }
        Some((0..64).filter(|bit| (bit + turn) % size < ones).fold(0, |v, bit| v | 1 << bit))
    }

    /// All values that a logical immediate can have are found, and no others.
    #[test]
    fn logical_immediates() {
        let all: std::collections::BTreeSet<u64> = (0..1 << 13).filter_map(value).collect();
        assert_eq!(all.len(), 5334);
        let twice = |v: u64| v & 0xffff_ffff | v << 32;
        assert_eq!(all.iter().filter(|v| twice(**v) == **v).count(), 1302);
        for v in all.iter().flat_map(|v| (0..64).map(move |k| v ^ 1 << k).chain([*v])) {
            assert_eq!(bitmask(v, true).and_then(value), all.get(&v).copied(), "{v:#x}");
            assert_eq!(bitmask(v, false).and_then(value), all.get(&twice(v)).copied(), "{v:#x}");
        }
    }

    /// Every constant is built right, by running a small model of the instructions.
    #[test]
    fn constants() {
        let mut v = vec![0u64, 1, 0xffff, 0x10000, u64::MAX, 0xffff_0000, 0x1234_5678_9abc_def0, 0xffff_ffff_1234_ffff, 1 << 63, 0x7fff_ffff, 0xffff_ffff_8000_0000];
        v.extend((0..64).map(|k| 1u64 << k | 0x30));
        for v in v {
            let mut a = Asm::default();
            a.imm(1, v);
            let mut x = 0u64;
            for w in &a.code {
                let (k, i) = (w >> 21 & 3, (*w as u64 >> 5 & 0xffff) << (16 * (w >> 21 & 3)));
                match w >> 23 & 0x1ff { 0x1a5 => x = i, 0x125 => x = !i, 0x1e5 => x = x & !(0xffff << (16 * k)) | i,
                    0x164 => { assert_eq!(bitmask(v, true), Some(w >> 10 & 0x1fff)); x = v } _ => panic!("{w:08x}") }
            }
            assert_eq!(x, v);
        }
    }
}
