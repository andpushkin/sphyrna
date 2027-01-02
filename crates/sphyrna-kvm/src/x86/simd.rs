//! Floating-point and vector instructions.
//!
//! The host calculates as arm64 does, but for NaNs and numbers that do not fit. For those it has the exception for invalid operations, which is
//! switched on: the interpreter then does the instruction. What the host knows no instruction for is made of several, or left to
//! the interpreter too.
use super::asm::*;
use super::translate::{guest, state, Block, INTERPRET};
use super::vm::PINNED_V;
use crate::numbers::{each, halves, quads, words};
use sphyrna_arm::{bit, bits, Cpu};
use std::mem::offset_of;

/// A value in every element of 1 << s bytes.
fn all(s: u32, v: u64) -> u128 { match s { 0 => each(v as u8), 1 => halves(v as u16), 2 => words(v as u32), _ => quads(v) } }
/// Bytes to choose, from a function of the place.
fn choose(f: impl Fn(u32) -> u32) -> u128 { (0..16).rev().fold(0, |v, k| v << 8 | (f(k) & 0xff) as u128) }

/// Opcodes for 8, 16, 32 and 64 bits: the map, and the code.
type Codes = [(u8, u8); 4];
const PADD: Codes = [(1, 0xfc), (1, 0xfd), (1, 0xfe), (1, 0xd4)];
const PSUB: Codes = [(1, 0xf8), (1, 0xf9), (1, 0xfa), (1, 0xfb)];
const PCMPEQ: Codes = [(1, 0x74), (1, 0x75), (1, 0x76), (2, 0x29)];
const PCMPGT: Codes = [(1, 0x64), (1, 0x65), (1, 0x66), (2, 0x37)];
const NONE: (u8, u8) = (0, 0);
const PMAXS: Codes = [(2, 0x3c), (1, 0xee), (2, 0x3d), NONE];
const PMINS: Codes = [(2, 0x38), (1, 0xea), (2, 0x39), NONE];
const PMAXU: Codes = [(1, 0xde), (2, 0x3e), (2, 0x3f), NONE];
const PMINU: Codes = [(1, 0xda), (2, 0x3a), (2, 0x3b), NONE];
const PADDS: Codes = [(1, 0xec), (1, 0xed), NONE, NONE];
const PSUBS: Codes = [(1, 0xe8), (1, 0xe9), NONE, NONE];
const PADDUS: Codes = [(1, 0xdc), (1, 0xdd), NONE, NONE];
const PSUBUS: Codes = [(1, 0xd8), (1, 0xd9), NONE, NONE];
const PAND: (u8, u8) = (1, 0xdb);
const PANDN: (u8, u8) = (1, 0xdf);
const POR: (u8, u8) = (1, 0xeb);
const PXOR: (u8, u8) = (1, 0xef);
const PSHUFB: (u8, u8) = (2, 0x00);
const PUNPCKLQDQ: (u8, u8) = (1, 0x6c);

/// For rounding: do not note that something was lost.
const QUIET: u8 = 8;

impl Block<'_> {
    pub fn pinned_v(n: u32) -> Option<u8> { PINNED_V.iter().find(|p| p.0 as u32 == n).map(|p| p.1) }
    pub fn place_v(n: u32) -> Rm { match Self::pinned_v(n) { Some(r) => Rm::R(r), None => state((offset_of!(Cpu, v) + 16 * n as usize) as i32).into() } }
    /// Half of a register, if it is in memory.
    fn half_v(n: u32, upper: bool) -> Option<Mem> { match Self::place_v(n) { Rm::M(m) => Some(Mem { disp: m.disp + 8 * upper as i32, ..m }), _ => None } }
    /// A vector register, in the host's register or in `t`.
    pub fn get_v(&mut self, n: u32, t: u8) -> u8 { match Self::pinned_v(n) { Some(r) => r, None => { self.a.vex(X66, 1, false, false, 0x6f, t, 0, Self::place_v(n)); t } } }
    pub fn to_v(&self, n: u32, t: u8) -> u8 { Self::pinned_v(n).unwrap_or(t) }
    pub fn set_v(&mut self, n: u32, r: u8) {
        self.clean &= !(1 << n);
        self.clean_single &= !(1 << n);
        match Self::place_v(n) { Rm::R(p) => self.move_v(p, r), m => self.a.vex(X66, 1, false, false, 0x7f, r, 0, m) }
    }
    fn move_v(&mut self, d: u8, s: u8) { if d != s { self.a.vex(X66, 1, false, false, 0x6f, d, 0, s) } }
    /// The low half of a register, with zeros above.
    fn low_v(&mut self, n: u32, t: u8) -> u8 { if self.clean >> n & 1 != 0 { self.get_v(n, t) } else { self.a.vex(XF3, 1, false, false, 0x7e, t, 0, Self::place_v(n)); t } }
    /// All of a register, or its half.
    fn part_v(&mut self, n: u32, t: u8, q: bool) -> u8 { if q { self.get_v(n, t) } else { self.low_v(n, t) } }
    /// A result of 128 or of 64 bits.
    fn put_v(&mut self, d: u32, r: u8, q: bool) {
        if q { self.set_v(d, r); return }
        let t = self.to_v(d, 0);
        self.a.vex(XF3, 1, false, false, 0x7e, t, 0, r);
        self.set_v(d, t);
        self.clean |= 1 << d
    }

    fn i(&mut self, c: (u8, u8), d: u8, a: u8, b: impl Into<Rm>) { self.a.vex(X66, c.0, false, false, c.1, d, a, b) }
    fn imm3(&mut self, code: u8, d: u8, a: u8, b: impl Into<Rm>, v: u8) { self.a.vex(X66, 3, false, false, code, d, a, b); self.a.byte(v) }
    fn zero_v(&mut self, t: u8) { self.i(PXOR, t, t, t) }
    fn ones_v(&mut self, t: u8) { self.i(PCMPEQ[2], t, t, t) }
    /// Shift elements by a constant: `right`, `signed`. Too far gives zeros, or signs.
    fn shift_v(&mut self, s: u32, right: bool, sign: bool, d: u8, a: u8, n: u32) {
        let code = [0, 0x71, 0x72, 0x73][s as usize];
        self.a.vex(X66, 1, false, false, code, if !right { 6 } else if sign { 4 } else { 2 }, d, a);
        self.a.byte(n as u8)
    }
    fn down(&mut self, d: u8, a: u8, bytes: u8) { self.a.vex(X66, 1, false, false, 0x73, 3, d, a); self.a.byte(bytes) }
    fn shuffle(&mut self, d: u8, a: impl Into<Rm>, v: u8) { self.a.vex(X66, 1, false, false, 0x70, d, 0, a); self.a.byte(v) }
    fn with(&mut self, c: (u8, u8), d: u8, a: u8, v: u128) -> bool { match self.constant(v) { Some(m) => { self.i(c, d, a, m); true } None => false } }

    /// The interpreter does it instead if this condition holds, and translated code goes on here.
    fn unless(&mut self, sites: Vec<usize>, back: usize) { self.slow_from(sites, back, INTERPRET | self.offset() << 8) }

    pub fn load_v(&mut self, t: u32, bytes: usize, m: Mem) {
        let to = self.to_v(t, 0);
        let m = self.reach(m);
        self.may_fault();
        match bytes {
            1 | 2 => { self.a.load(bytes, RAX, m); self.a.vex(X66, 1, false, false, 0x6e, to, 0, RAX) }
            4 => self.a.vex(X66, 1, false, false, 0x6e, to, 0, m),
            8 => self.a.vex(XF3, 1, false, false, 0x7e, to, 0, m),
            _ => self.a.vex(XF3, 1, false, false, 0x6f, to, 0, m),
        }
        self.set_v(t, to);
        if bytes < 16 { self.clean |= 1 << t }
        if bytes < 8 { self.clean_single |= 1 << t }
    }
    pub fn store_v(&mut self, t: u32, bytes: usize, m: Mem) {
        let m = self.reach(m);
        match (Self::place_v(t), bytes) {
            (Rm::M(s), 1 | 2 | 4 | 8) => { self.a.load(bytes, R11, s); self.may_fault(); self.a.store(bytes, m, R11) }
            (_, 1 | 2) => { let r = self.get_v(t, 0); self.a.vex(X66, 1, false, false, 0x7e, r, 0, R11); self.may_fault(); self.a.store(bytes, m, R11) }
            _ => {
                let r = self.get_v(t, 0);
                self.may_fault();
                match bytes { 4 => self.a.vex(X66, 1, false, false, 0x7e, r, 0, m), 8 => self.a.vex(X66, 1, false, false, 0xd6, r, 0, m), _ => self.a.vex(XF3, 1, false, false, 0x7f, r, 0, m) }
            }
        }
    }

    /// `ld1`, `st1` and their like.
    pub fn structures(&mut self, i: u32) -> bool {
        let (q, load, t, n, m, op, size) = (bit(i, 30), bit(i, 22), bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bits(i, 12, 4), bits(i, 10, 2));
        let single = bit(i, 24);
        let back = bit(i, 23);
        if bit(i, 31) || !back && m != 0 { return false }
        let bytes = if q { 16 } else { 8 };
        let total;
        if !single {
            if bit(i, 21) { return false }
            let count = match op { 7 => 1, 10 => 2, 6 => 3, 2 => 4, _ => return false };
            let b = self.get_sp(n, RCX);
            for k in 0..count { let (r, m) = ((t + k) & 31, guest(b, bytes * k as i32)); if load { self.load_v(r, bytes as usize, m) } else { self.store_v(r, bytes as usize, m) } }
            total = bytes * count as i32;
        } else {
            if bit(i, 21) { return false }
            let b;
            if op == 12 {
                // ld1r
                if !load { return false }
                b = self.get_sp(n, RCX);
                total = 1 << size;
                let to = self.to_v(t, 0);
                let m = self.reach(guest(b, 0));
                self.may_fault();
                self.i((2, [0x78, 0x79, 0x58, 0x59][size as usize]), to, 0, m);
                self.put_v(t, to, q)
            } else {
                // One element.
                let place = (q as u32) << 3 | bits(i, 12, 1) << 2 | size;
                let (s, k) = match op >> 1 { 0 => (0, place), 2 if size & 1 == 0 => (1, place >> 1), 4 if size == 0 => (2, place >> 2), 4 if size == 1 && op & 1 == 0 => (3, place >> 3), _ => return false };
                b = self.get_sp(n, RCX);
                total = 1 << s;
                let m = self.reach(guest(b, 0));
                if load {
                    let v = self.get_v(t, 0);
                    let to = self.to_v(t, 0);
                    self.may_fault();
                    self.insert(s, k, to, v, m.into());
                    self.set_v(t, to)
                } else {
                    match Self::place_v(t) {
                        Rm::M(p) => self.a.load(1 << s, R11, Mem { disp: p.disp + ((k as i32) << s), ..p }),
                        Rm::R(r) => self.extract(s, k, R11, r),
                    }
                    self.may_fault();
                    self.a.store(1 << s, m, R11)
                }
            }
        }
        if back {
            let b = self.get_sp(n, RCX);
            if m == 31 { self.a.lea(true, RCX, super::translate::at(b, total)) }
            else { let x = self.get(m, RAX); self.a.lea(true, RCX, Mem { index: Some((x, 0)), ..super::translate::at(b, 0) }) }
            self.set_base(n, RCX)
        }
        true
    }
    fn insert(&mut self, s: u32, k: u32, d: u8, a: u8, from: Rm) {
        match s {
            0 => self.imm3(0x20, d, a, from, k as u8),
            1 => { self.a.vex(X66, 1, false, false, 0xc4, d, a, from); self.a.byte(k as u8) }
            _ => { self.a.vex(X66, 3, s == 3, false, 0x22, d, a, from); self.a.byte(k as u8) }
        }
    }
    fn extract(&mut self, s: u32, k: u32, to: u8, a: u8) {
        if s >= 2 && k == 0 { self.a.vex(X66, 1, s == 3, false, 0x7e, a, 0, to); return }
        let code = [0x14, 0x15, 0x16, 0x16][s as usize];
        self.a.vex(X66, 3, s == 3, false, code, a, 0, to);
        self.a.byte(k as u8)
    }

    pub fn simd(&mut self, i: u32, needed: bool) -> bool {
        if bits(i, 24, 5) == 0x1e && bits(i, 28, 1) == 1 && bits(i, 29, 2) == 0 {
            if bit(i, 21) { return self.scalar(i, needed) }
            return false
        }
        if i >> 24 == 0x1f { return self.fused(i) }
        if bit(i, 31) { return false }
        let scalar = bit(i, 28);
        if scalar && !bit(i, 30) { return false }
        if i & 0xfffe_0c00 == 0x4e28_0800 { return self.aes(i) }
        if i & 0xffe0_8c00 == 0x5e00_0000 { return self.sha(i) }
        if i & 0xfffe_0c00 == 0x5e28_0800 { return self.sha_one(i) }
        if !scalar && i & 0xbfe0_8400 == 0x2e00_0000 { return self.extract_bytes(i) }
        if !scalar && i & 0xbfe0_8c00 == 0x0e00_0000 { return self.table(i) }
        if !scalar && i & 0xbf20_8c00 == 0x0e00_0800 { return self.permute(i) }
        if bits(i, 24, 4) == 0xf {
            return if !bit(i, 10) { self.by_element(i, scalar) } else if bit(i, 23) { false } else if bits(i, 19, 4) == 0 { !scalar && self.immediate_v(i) } else { self.shift_imm(i, scalar) }
        }
        if bits(i, 24, 4) != 0xe { return false }
        if !bit(i, 21) { return if bits(i, 21, 3) == 0 && !bit(i, 15) && bit(i, 10) { self.element(i, scalar) } else { false } }
        if bit(i, 10) { return self.same(i, scalar) }
        match bits(i, 17, 4) { _ if !bit(i, 11) => !scalar && self.different(i), 0 => self.misc(i, scalar), 8 => self.across(i, scalar), _ => false }
    }

    // Scalar floating point.

    /// A scalar result in `t`, whose upper part came from register `n`.
    fn put_scalar(&mut self, d: u32, t: u8, n: u32, double: bool) { let c = if double { self.clean } else { self.clean_single } >> n & 1 != 0; self.put_clean(d, t, double, c) }
    fn put_clean(&mut self, d: u32, t: u8, double: bool, clean: bool) {
        if !clean { if double { self.a.vex(XF3, 1, false, false, 0x7e, t, 0, t) } else { self.imm3(0x21, t, t, t, 0x0e) } }
        self.set_v(d, t);
        self.clean |= 1 << d;
        if !double { self.clean_single |= 1 << d }
    }
    fn two_scalar(&mut self, code: u8, double: bool, d: u32, n: u32, m: u32) {
        let a = self.get_v(n, 0);
        let t = self.to_v(d, 0);
        self.may_fault();
        self.a.vex(if double { XF2 } else { XF3 }, 1, false, false, code, t, a, Self::place_v(m));
        self.put_scalar(d, t, n, double)
    }

    fn scalar(&mut self, i: u32, needed: bool) -> bool {
        let (d, n, m, kind, wide) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bits(i, 22, 2), bit(i, 31));
        let double = kind == 1;
        let pp = if double { XF2 } else { XF3 };
        if bits(i, 10, 6) == 0 { return self.convert(i) }
        if wide || kind > 1 { return false }
        match bits(i, 10, 2) {
            2 => {
                let op = bits(i, 12, 4);
                if self.mode.slow { return false }
                match op {
                    0 => self.two_scalar(0x59, double, d, n, m),
                    1 => self.two_scalar(0x5e, double, d, n, m),
                    2 => self.two_scalar(0x58, double, d, n, m),
                    3 => self.two_scalar(0x5c, double, d, n, m),
                    // The larger or smaller of two. Zeros have an order here, which the host does not know: do it both ways.
                    4..=7 => {
                        let (a, b) = (self.get_v(n, 1), self.get_v(m, 2));
                        let code = if op & 1 == 0 { 0x5f } else { 0x5d };
                        self.may_fault();
                        self.a.vex(pp, 1, false, false, code, 0, a, b);
                        self.may_fault();
                        self.a.vex(pp, 1, false, false, code, 1, b, a);
                        self.i(if op & 1 == 0 { PAND } else { POR }, 0, 0, 1);
                        self.put_clean(d, 0, double, false)
                    }
                    8 => {
                        let a = self.get_v(n, 0);
                        self.may_fault();
                        self.a.vex(pp, 1, false, false, 0x59, 0, a, Self::place_v(m));
                        // The sign of a NaN changes too.
                        if !self.with(PXOR, 0, 0, if double { 1 << 63 } else { 1 << 31 }) { return false }
                        self.put_scalar(d, 0, n, double)
                    }
                    _ => return false,
                }
            }
            // fcsel
            3 => {
                let skip = self.unless_cond(bits(i, 12, 4));
                // Both ways end with the same register.
                let from = self.get_v(n, 0);
                self.move_v(0, from);
                if !skip.is_empty() {
                    let end = self.a.jmp();
                    for s in skip { self.a.here(s) }
                    let from = self.get_v(m, 0);
                    self.move_v(0, from);
                    self.a.here(end)
                }
                let c = if double { self.clean } else { self.clean_single };
                self.put_clean(d, 0, double, c >> n & c >> m & 1 != 0)
            }
            // fccmp
            1 => {
                if self.mode.slow { return false }
                if !needed && !bit(i, 4) { return false }
                let skip = self.unless_cond(bits(i, 12, 4));
                let a = self.get_v(n, 0);
                self.may_fault();
                self.a.vex(if double { X66 } else { N0 }, 1, false, false, if bit(i, 4) { 0x2f } else { 0x2e }, a, 0, Self::place_v(m));
                self.compared();
                self.save();
                if !skip.is_empty() {
                    let end = self.a.jmp();
                    for s in skip { self.a.here(s) }
                    self.save_constant(bits(i, 0, 4));
                    self.a.here(end)
                }
                self.lose_flags()
            }
            _ => match bits(i, 10, 6) {
                // fcmp
                8 if bits(i, 0, 3) == 0 => {
                    if self.mode.slow || bit(i, 3) && m != 0 { return false }
                    let a = self.get_v(n, 0);
                    let b = if bit(i, 3) { self.zero_v(1); Rm::R(1) } else { Self::place_v(m) };
                    self.may_fault();
                    self.a.vex(if double { X66 } else { N0 }, 1, false, false, if bit(i, 4) { 0x2f } else { 0x2e }, a, 0, b);
                    self.compared()
                }
                // fmov with a constant
                o if o & 7 == 4 && n == 0 => {
                    let v = sphyrna_arm::constant(15, double, bits(i, 13, 8));
                    self.a.imm(RAX, if double { v } else { v as u32 as u64 });
                    let t = self.to_v(d, 0);
                    self.a.vex(X66, 1, double, false, 0x6e, t, 0, RAX);
                    self.put_clean(d, t, double, true)
                }
                o if o & 31 == 16 => {
                    let op = bits(i, 15, 6);
                    let sign = if double { 1u128 << 63 } else { 1 << 31 };
                    match op {
                        0 => { let a = self.get_v(n, 0); let t = self.to_v(d, 0); if double { self.a.vex(XF3, 1, false, false, 0x7e, t, 0, a); self.put_clean(d, t, true, true) } else { self.imm3(0x21, t, a, a, 0x0e); self.put_clean(d, t, false, true) } }
                        1 | 2 => {
                            let a = self.get_v(n, 0);
                            let t = self.to_v(d, 0);
                            if !(if op == 1 { self.with(PAND, t, a, sign - 1) } else { self.with(PXOR, t, a, sign) }) { return false }
                            self.put_clean(d, t, double, op == 1 || if double { self.clean } else { self.clean_single } >> n & 1 != 0)
                        }
                        _ if self.mode.slow => return false,
                        3 => { let t = self.to_v(d, 0); self.zero_v(1); self.may_fault(); self.a.vex(pp, 1, false, false, 0x51, t, 1, Self::place_v(n)); self.put_clean(d, t, double, true) }
                        4 if double => { let t = self.to_v(d, 0); self.zero_v(1); self.may_fault(); self.a.vex(XF2, 1, false, false, 0x5a, t, 1, Self::place_v(n)); self.put_clean(d, t, false, true) }
                        5 if !double => { let t = self.to_v(d, 0); self.zero_v(1); self.may_fault(); self.a.vex(XF3, 1, false, false, 0x5a, t, 1, Self::place_v(n)); self.put_clean(d, t, true, true) }
                        // frint
                        8 | 9 | 10 | 11 | 14 | 15 => {
                            let how = match op { 8 => 8, 9 => 10, 10 => 9, 11 => 11, 14 => 4, _ => 12 };
                            let t = self.to_v(d, 0);
                            self.zero_v(1);
                            self.may_fault();
                            self.imm3(if double { 0x0b } else { 0x0a }, t, 1, Self::place_v(n), how);
                            self.put_clean(d, t, double, true)
                        }
                        _ => return false,
                    }
                }
                _ => return false,
            },
        }
        true
    }

    /// Between numbers and the general registers.
    fn convert(&mut self, i: u32) -> bool {
        let (d, n, kind, wide, how, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 22, 2), bit(i, 31), bits(i, 19, 2), bits(i, 16, 3));
        let double = kind == 1;
        match (how, op) {
            // fmov
            (0, 6) if kind == wide as u32 => {
                let t = self.to(d, RAX);
                match Self::place_v(n) { Rm::M(m) => self.a.load(if wide { 8 } else { 4 }, t, m), Rm::R(r) => self.a.vex(X66, 1, wide, false, 0x7e, r, 0, t) }
                self.set(d, t)
            }
            (0, 7) if kind == wide as u32 => { let r = self.get(n, RAX); let t = self.to_v(d, 0); self.a.vex(X66, 1, wide, false, 0x6e, t, 0, r); self.put_clean(d, t, wide, true) }
            (1, 6) if kind == 2 && wide => { let v = self.get_v(n, 0); let t = self.to(d, RAX); self.extract(3, 1, t, v); self.set(d, t) }
            (1, 7) if kind == 2 && wide => { let r = self.get(n, RAX); let v = self.get_v(d, 0); let t = self.to_v(d, 0); self.insert(3, 1, t, v, r.into()); self.set_v(d, t) }
            _ if self.mode.slow || kind > 1 => return false,
            (0, 2 | 3) => {
                let r = self.get(n, RAX);
                self.integer_to(op == 3, wide, r, double, 0);
                self.put_clean(d, 0, double, true)
            }
            (0..=3, 0 | 1) => {
                // Round first, as the instruction says, then convert. That something was lost may only be noted when the number fits.
                let (code, how) = (if double { 0x0b } else { 0x0a }, [0, 2, 1, 3][how as usize]);
                let round = how != 3 || op == 1;
                if round { self.zero_v(1); self.may_fault(); self.imm3(code, 0, 1, Self::place_v(n), QUIET | how) }
                self.to_integer(op == 1, wide, if round { Rm::R(0) } else { Self::place_v(n) }, double);
                if round { self.imm3(code, 0, 1, Self::place_v(n), how) }
                self.set(d, RAX);
                let back = self.a.at();
                self.resume(back)
            }
            _ => return false,
        }
        true
    }
    /// A number in a general register to one in vector register `t`, with zeros above. Changes rax and rcx.
    fn integer_to(&mut self, unsigned: bool, wide: bool, r: u8, double: bool, t: u8) {
        let pp = if double { XF2 } else { XF3 };
        self.zero_v(t);
        if unsigned && wide {
            // Those with the highest bit set are halved first, with the lowest bit kept for rounding.
            self.a.test(true, r, r);
            let large = self.a.jcc(S);
            self.a.vex(pp, 1, true, false, 0x2a, t, t, r);
            let end = self.a.jmp();
            self.a.here(large);
            self.a.mov(true, RCX, r);
            self.a.mov(false, RAX, r);
            self.a.shift(SHR, true, RCX, 1);
            self.a.alu_imm(AND, false, RAX, 1);
            self.a.alu(OR, true, RCX, RAX);
            self.a.vex(pp, 1, true, false, 0x2a, t, t, RCX);
            self.a.vex(pp, 1, false, false, 0x58, t, t, t);
            self.a.here(end)
        } else if unsigned { self.a.mov(false, RAX, r); self.a.vex(pp, 1, true, false, 0x2a, t, t, RAX) }
        else { self.a.vex(pp, 1, wide, false, 0x2a, t, t, r) }
    }
    /// A number to an integer in rax, towards zero. What does not fit is for the interpreter: `resume` has to follow.
    /// Numbers without a sign must be whole: only then nothing is noted before it is known that they fit.
    fn to_integer(&mut self, unsigned: bool, wide: bool, from: Rm, double: bool) {
        self.may_fault();
        self.a.vex(if double { XF2 } else { XF3 }, 1, wide || unsigned, false, 0x2c, RAX, 0, from);
        if unsigned {
            // More than 63 bits cause an exception.
            let s = if wide { self.a.test(true, RAX, RAX); self.a.jcc(S) } else { self.a.mov(false, RCX, RAX); self.a.alu(CMP, true, RCX, RAX); self.a.jcc(NE) };
            self.unless(vec![s], 0)
        }
    }

    /// n * m + a, and the same with other signs.
    fn fused(&mut self, i: u32) -> bool {
        let (d, n, a, m, kind) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 10, 5), bits(i, 16, 5), bits(i, 22, 2));
        if kind > 1 || self.mode.slow { return false }
        let double = kind == 1;
        let code = match (bit(i, 21), bit(i, 15)) { (false, false) => 0xb9, (false, true) => 0xbd, (true, false) => 0xbf, _ => 0xbb };
        let from = self.get_v(a, 0);
        self.move_v(0, from);
        let x = self.get_v(n, 1);
        self.may_fault();
        self.a.vex(X66, 2, double, false, code, 0, x, Self::place_v(m));
        // Which NaN it is differs.
        self.a.clobber = true;
        self.a.vex(if double { X66 } else { N0 }, 1, false, false, 0x2e, 0, 0, 0);
        let s = self.a.jcc(PE);
        self.put_scalar(d, 0, a, double);
        let back = self.a.at();
        self.unless(vec![s], back);
        true
    }

    // Vectors of numbers.

    /// The interpreter does it if there is a NaN in xmm0. Changes xmm2.
    fn no_nan(&mut self, double: bool) {
        self.a.vex(if double { X66 } else { N0 }, 1, false, false, 0xc2, 2, 0, 0);
        self.a.byte(3);
        self.a.clobber = true;
        self.i((2, 0x17), 2, 0, 2);
        let s = self.a.jcc(NE);
        self.unless(vec![s], 0)
    }

    fn float_same(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, m, q, u, alt, double, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 30) && !scalar, bit(i, 29), bit(i, 23), bit(i, 22), bits(i, 11, 5));
        if double && !q && !scalar || self.mode.slow { return false }
        // One number is like one of a pair whose other half is zero, unless that would be an invalid operation.
        if scalar && !matches!((op, u), (0x1c, _) | (0x1d, true) ) && !(op == 0x1a && u && alt) { return false }
        let pp = if double { X66 } else { N0 };
        let mask = |s: &mut Self, t: u8| { let k = if double { quads(!(1 << 63)) } else { words(!(1 << 31)) }; s.with(PAND, t, t, k) };
        let get = |s: &mut Self, r: u32, t: u8| if scalar && !double { s.imm3(0x21, t, 0, Self::place_v(r), 0x0e); t } else { s.part_v(r, t, q) };
        let done = |s: &mut Self| {
            if scalar && !double { s.put_clean(d, 0, false, false) } else { s.put_v(d, 0, q) }
        };
        match (op, u) {
            (0x1a, false) | (0x1b, true) | (0x1f, true) if !(alt && op != 0x1a) => {
                let code = match (op, alt) { (0x1a, false) => 0x58, (0x1a, _) => 0x5c, (0x1b, _) => 0x59, _ => 0x5e };
                let (a, b) = (get(self, n, 1), if q { Self::place_v(m) } else { get(self, m, 2).into() });
                let t = if q { self.to_v(d, 0) } else { 0 };
                self.may_fault();
                self.a.vex(pp, 1, false, false, code, t, a, b);
                if q { self.set_v(d, t) } else { done(self) }
            }
            // fabd
            (0x1a, true) if alt => {
                let (a, b) = (get(self, n, 1), get(self, m, 2));
                self.may_fault();
                self.a.vex(pp, 1, false, false, 0x5c, 0, a, b);
                if !mask(self, 0) { return false }
                done(self)
            }
            (0x18 | 0x1e, false) => { let (a, b) = (get(self, n, 1), get(self, m, 2)); self.extreme(pp, !alt, a, b); done(self) }
            (0x19, false) => {
                let (x, y) = (get(self, n, 1), get(self, m, 2));
                let from = get(self, d, 0);
                self.move_v(0, from);
                self.may_fault();
                self.a.vex(X66, 2, double, false, if alt { 0xbc } else { 0xb8 }, 0, x, y);
                self.no_nan(double);
                done(self);
                let back = self.a.at();
                self.resume(back)
            }
            (0x1c, _) | (0x1d, true) => {
                let how = match (u, alt) { (false, false) => 0, (true, false) => 0x0d, (true, true) => 0x0e, _ => return false };
                let (mut a, mut b) = (get(self, n, 1), get(self, m, 2));
                if op == 0x1d { self.move_v(1, a); self.move_v(2, b); if !mask(self, 1) || !mask(self, 2) { return false } (a, b) = (1, 2) }
                self.may_fault();
                self.a.vex(pp, 1, false, false, 0xc2, 0, a, b);
                self.a.byte(how);
                done(self)
            }
            // Pairs.
            (0x18 | 0x1a | 0x1e, true) if !(alt && op == 0x1a) => {
                let (mut a, mut b) = (self.get_v(n, 1), self.get_v(m, 2));
                if !q { self.i(PUNPCKLQDQ, 1, a, b); (a, b) = (1, 1) }
                // Those with even and with odd numbers.
                let (e, o) = if double { (0, 3) } else { (0x88, 0xdd) };
                self.a.vex(pp, 1, false, false, 0xc6, 0, a, b);
                self.a.byte(e);
                self.a.vex(pp, 1, false, false, 0xc6, 2, a, b);
                self.a.byte(o);
                self.move_v(1, 0);
                if !q { self.a.vex(XF3, 1, false, false, 0x7e, 1, 0, 1); self.a.vex(XF3, 1, false, false, 0x7e, 2, 0, 2) }
                if op == 0x1a { self.may_fault(); self.a.vex(pp, 1, false, false, 0x58, 0, 1, 2) } else { self.extreme(pp, !alt, 1, 2) }
                done(self)
            }
            _ => return false,
        }
        true
    }
    /// The larger or smaller numbers, in xmm0. Changes xmm1.
    fn extreme(&mut self, pp: u8, larger: bool, a: u8, b: u8) {
        let code = if larger { 0x5f } else { 0x5d };
        self.may_fault();
        self.a.vex(pp, 1, false, false, code, 0, a, b);
        self.may_fault();
        self.a.vex(pp, 1, false, false, code, 1, b, a);
        self.i(if larger { PAND } else { POR }, 0, 0, 1)
    }

    /// Vectors and scalars with one operand.
    fn float_misc(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, q, u, alt, double, op) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 30) && !scalar, bit(i, 29), bit(i, 23), bit(i, 22), bits(i, 12, 5));
        let pp = if double { X66 } else { N0 };
        if op == 0x17 && !u && !alt && !scalar {
            // fcvtl
            if !double || self.mode.slow { return false }
            let q = bit(i, 30);
            let a = if q { let a = self.get_v(n, 1); self.down(0, a, 8); 0 } else { self.get_v(n, 1) };
            self.may_fault();
            self.a.vex(N0, 1, false, false, 0x5a, 0, 0, a);
            self.set_v(d, 0);
            return true
        }
        if op == 0x16 && !u && !alt && !scalar {
            // fcvtn
            if !double || self.mode.slow { return false }
            let a = self.get_v(n, 1);
            self.may_fault();
            self.a.vex(X66, 1, false, false, 0x5a, 0, 0, a);
            if bit(i, 30) { let v = self.get_v(d, 1); self.i(PUNPCKLQDQ, 0, v, 0) }
            self.put_v(d, 0, true);
            return true
        }
        if double && !q && !scalar { return false }
        let get = |s: &mut Self, t: u8| if scalar && !double { s.imm3(0x21, t, 0, Self::place_v(n), 0x0e); t } else { s.part_v(n, t, q) };
        let done = |s: &mut Self| if scalar && !double { s.put_clean(d, 0, false, false) } else { s.put_v(d, 0, q) };
        match (op, u, alt) {
            (0xf, _, true) if !scalar => {
                let a = self.get_v(n, 1);
                let k = if double { quads(1 << 63) } else { words(1 << 31) };
                if !(if u { self.with(PXOR, 0, a, k) } else { self.with(PAND, 0, a, !k) }) { return false }
                done(self)
            }
            _ if self.mode.slow => return false,
            (0x1f, true, true) if !scalar => { let a = get(self, 1); self.may_fault(); self.a.vex(pp, 1, false, false, 0x51, 0, 0, a); done(self) }
            // Comparisons with zero.
            (0xc..=0xe, _, true) => {
                let how = match (op, u) { (0xc, false) => 0x0e, (0xc, _) => 0x0d, (0xd, false) => 0, (0xd, _) => 2, (0xe, false) => 1, _ => return false };
                let a = get(self, 1);
                self.zero_v(2);
                self.may_fault();
                self.a.vex(pp, 1, false, false, 0xc2, 0, a, 2);
                self.a.byte(how);
                done(self)
            }
            (0x18 | 0x19, _, _) if !scalar => {
                let how = match (op, u, alt) { (0x18, false, false) => 8, (0x18, false, true) => 10, (0x19, false, false) => 9, (0x19, false, true) => 11, (0x19, true, false) => 4, (0x19, true, true) => 12, _ => return false };
                let a = get(self, 1);
                self.may_fault();
                self.imm3(if double { 0x09 } else { 0x08 }, 0, 0, a, how);
                done(self)
            }
            // Integers to numbers.
            (0x1d, _, false) => {
                if !double {
                    if scalar { self.move_word(n); self.integer_to(u, false, RAX, false, 0); self.put_clean(d, 0, false, true); return true }
                    if u { return false }
                    let a = get(self, 1);
                    self.a.vex(N0, 1, false, false, 0x5b, 0, 0, a);
                    done(self);
                    return true
                }
                let v = self.get_v(n, 1);
                if q { self.extract(3, 1, RAX, v); self.integer_to(u, true, RAX, true, 2) }
                let v = self.get_v(n, 1);
                self.extract(3, 0, RAX, v);
                self.integer_to(u, true, RAX, true, 0);
                if q { self.i(PUNPCKLQDQ, 0, 0, 2); self.set_v(d, 0) } else { self.put_clean(d, 0, true, true) }
            }
            // Numbers to integers, towards zero, down, up and to the nearest.
            (0x1a | 0x1b, _, _) => {
                let how = match (op, alt) { (0x1a, false) => 0, (0x1b, false) => 1, (0x1a, true) => 2, _ => 3 };
                if !double && !scalar {
                    if u { return false }
                    let a = get(self, 1);
                    if how != 3 { self.may_fault(); self.imm3(0x08, 0, 0, a, QUIET | how) }
                    self.may_fault();
                    self.a.vex(XF3, 1, false, false, 0x5b, 0, 0, if how != 3 { 0 } else { a });
                    if how != 3 { self.imm3(0x08, 2, 0, a, how) }
                    done(self);
                    return true
                }
                let (code, round) = (if double { 0x09 } else { 0x08 }, how != 3 || u);
                let from = |s: &mut Self| if q { s.get_v(n, 1) } else { get(s, 1) };
                let mut v = if round { from(self) } else { self.get_v(n, 1) };
                if round { self.may_fault(); self.imm3(code, 1, 0, v, QUIET | how); v = 1 }
                if q {
                    self.down(0, v, 8);
                    self.to_integer(u, true, Rm::R(0), true);
                    self.a.vex(X66, 1, true, false, 0x6e, 2, 0, RAX)
                }
                self.to_integer(u, double, v.into(), double);
                if round { let v = from(self); self.imm3(code, 1, 0, v, how) }
                self.a.vex(X66, 1, double, false, 0x6e, 0, 0, RAX);
                if q { self.i(PUNPCKLQDQ, 0, 0, 2); self.set_v(d, 0) } else { self.put_clean(d, 0, double, true) }
                let back = self.a.at();
                self.resume(back)
            }
            _ => return false,
        }
        true
    }
    fn move_word(&mut self, n: u32) { match Self::place_v(n) { Rm::M(m) => self.a.load(4, RAX, m), Rm::R(r) => self.a.vex(X66, 1, false, false, 0x7e, r, 0, RAX) } }

    // Vectors of integers.

    fn same(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, m, q, u, s, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 30) && !scalar, bit(i, 29), bits(i, 22, 2), bits(i, 11, 5));
        if op >= 0x18 { return self.float_same(i, scalar) }
        if s == 3 && !q && !scalar && op != 3 { return false }
        if scalar && (s != 3 || !matches!(op, 6 | 7 | 8 | 0x10 | 0x11)) { return false }
        let k = s as usize;
        // Operations that are one of the host's.
        let one = match (op, u) {
            (0x10, false) => PADD[k], (0x10, true) => PSUB[k], (0x11, true) => PCMPEQ[k],
            (0xc, false) => PMAXS[k], (0xc, true) => PMAXU[k], (0xd, false) => PMINS[k], (0xd, true) => PMINU[k],
            (2, true) => [(1, 0xe0), (1, 0xe3), NONE, NONE][k],
            (6, false) => PCMPGT[k],
            (0x13, false) => [NONE, (1, 0xd5), (2, 0x40), NONE][k],
            (3, false) if s != 1 && s != 3 => [PAND, NONE, POR, NONE][k],
            (3, true) if s == 0 => PXOR,
            _ => NONE,
        };
        if one != NONE {
            // `mov` is an `orr`.
            if op == 3 && s == 2 && n == m && q { let t = self.to_v(d, 0); let r = self.get_v(n, t); self.set_v(d, r); return true }
            let a = self.get_v(n, 0);
            let t = self.to_v(d, 0);
            self.i(one, t, a, Self::place_v(m));
            let clean = self.clean >> n & self.clean >> m & 1 != 0;
            if q || clean && op == 3 { self.set_v(d, t); if !q { self.clean |= 1 << d } } else { self.put_v(d, t, false) }
            return true
        }
        if matches!(op, 1 | 5) && (s < 2 || s == 2 && u) {
            let (a, b) = (self.part_v(n, 1, q), self.part_v(m, 2, q));
            let plain = if op == 1 { PADD[k] } else { PSUB[k] };
            match (op, u) {
                (1, true) if s == 2 => { self.ones_v(0); self.i(PXOR, 0, 0, b); self.i(PMINU[k], 0, 0, a); self.i(PADD[k], 0, 0, b) }
                (_, true) if s == 2 => { self.i(PMAXU[k], 0, a, b); self.i(PSUB[k], 0, 0, b) }
                _ => self.i(match (op, u) { (1, false) => PADDS[k], (1, true) => PADDUS[k], (_, false) => PSUBS[k], _ => PSUBUS[k] }, 0, a, b),
            }
            // Where that is not what comes without a limit, the guest wants to know: QC.
            self.i(plain, 1, a, b);
            self.i(PCMPEQ[k], 1, 1, 0);
            self.a.vex(X66, 1, false, false, 0xd7, RAX, 0, 1);
            self.a.alu_imm(ADD, false, RAX, 1);
            self.a.unary(2, false, RAX);
            self.a.alu_imm(AND, false, RAX, 1 << 16);
            self.a.shift(SHL, false, RAX, 27 - 16);
            self.a.alu_to(OR, 4, state(offset_of!(Cpu, fpsr) as i32), RAX);
            self.put_v(d, 0, q);
            return true
        }
        let (a, b) = (self.get_v(n, 1), self.get_v(m, 2));
        match (op, u) {
            // bic, orn, bsl, bit, bif
            (3, false) if s == 1 => self.i(PANDN, 0, b, a),
            (3, false) => { self.ones_v(0); self.i(PXOR, 0, 0, b); self.i(POR, 0, 0, a) }
            (3, true) => {
                // Bits of one where the mask is set, and of the other elsewhere: y ^ ((x ^ y) & mask).
                let v = self.get_v(d, 0);
                let (x, y, mask) = match s { 1 => (a, b, v), 2 => (a, v, b), _ => (a, v, b) };
                if s == 3 {
                    // bif: where the mask is clear.
                    self.move_v(0, v);
                    self.i(PXOR, 1, a, 0);
                    self.i(PANDN, 1, b, 1);
                    self.i(PXOR, 0, 0, 1)
                } else {
                    // xmm0 may be one of them, xmm1 is x or free.
                    self.i(PXOR, 1, x, y);
                    self.i(PAND, 1, 1, mask);
                    self.i(PXOR, 0, 1, y)
                }
            }
            (6, true) if s < 3 => { self.i(PMINU[k], 0, a, b); self.i(PCMPEQ[k], 0, 0, a); self.ones_v(1); self.i(PXOR, 0, 0, 1) }
            (7, true) if s < 3 => { self.i(PMAXU[k], 0, a, b); self.i(PCMPEQ[k], 0, 0, a) }
            (7, false) => { self.i(PCMPGT[k], 0, b, a); self.ones_v(1); self.i(PXOR, 0, 0, 1) }
            (6 | 7, true) => {
                let Some(c) = self.constant(quads(1 << 63)) else { return false };
                self.i(PXOR, 1, a, c);
                self.i(PXOR, 2, b, c);
                if op == 6 { self.i(PCMPGT[3], 0, 1, 2) } else { self.i(PCMPGT[3], 0, 2, 1); self.ones_v(1); self.i(PXOR, 0, 0, 1) }
            }
            (0x11, false) => { self.i(PAND, 0, a, b); self.zero_v(1); self.i(PCMPEQ[k], 0, 0, 1); self.ones_v(1); self.i(PXOR, 0, 0, 1) }
            (0xe | 0xf, _) if s < 3 => {
                let (max, min) = if u { (PMAXU[k], PMINU[k]) } else { (PMAXS[k], PMINS[k]) };
                self.i(max, 0, a, b);
                self.i(min, 1, a, b);
                self.i(PSUB[k], 0, 0, 1);
                if op == 0xf { self.i(PADD[k], 0, 0, Self::place_v(d)) }
            }
            // mla, mls
            (0x12, _) if s < 3 => {
                self.multiply(s, a, b);
                let v = self.get_v(d, 1);
                self.i(if u { PSUB[k] } else { PADD[k] }, 0, v, 0)
            }
            (0x13, false) if s == 0 => self.multiply(0, a, b),
            (0x13, true) if s == 0 => return false,
            // Pairs.
            (0x14 | 0x15 | 0x17, _) if !(op == 0x17 && u) && (op == 0x17 || s < 3) => {
                if !self.unzip(s, q, a, b) { return false }
                let c = match (op, u) { (0x17, _) => PADD, (0x14, false) => PMAXS, (0x14, true) => PMAXU, (0x15, false) => PMINS, _ => PMINU };
                self.i(c[k], 0, 0, 1)
            }
            (8, _) if s == 1 => {
                // As elements of twice the size, of which the low halves count. Then no way is too far in the other direction.
                let large = |t: &mut Self, c: (u8, u8), d: u8, a: u8, b: Rm| t.a.vex(X66, c.0, false, true, c.1, d, a, b);
                let shift = |t: &mut Self, how: u8, d: u8, a: u8, by: u8| { t.a.vex(X66, 1, false, true, 0x72, how, d, a); t.a.byte(by) };
                large(self, (2, 0x33), 2, 0, b.into());
                shift(self, 6, 2, 2, 24);
                shift(self, 4, 2, 2, 24);
                let widen = (2, if u { 0x33 } else { 0x23 });
                large(self, widen, 1, 0, Self::place_v(n));
                large(self, (2, 0x47), 0, 1, 2.into());
                // How far to the right.
                large(self, PXOR, 1, 1, 1.into());
                large(self, PSUB[2], 2, 1, 2.into());
                large(self, widen, 1, 0, Self::place_v(n));
                if u { large(self, (2, 0x45), 1, 1, 2.into()); large(self, POR, 0, 0, 1.into()) }
                else {
                    large(self, (2, 0x46), 1, 1, 2.into());
                    // Of these two, the first where the number is negative.
                    large(self, (3, 0x4a), 0, 1, 0.into());
                    self.a.byte(2 << 4)
                }
                shift(self, 6, 0, 0, 16);
                shift(self, 2, 0, 0, 16);
                self.a.vex(X66, 3, false, true, 0x39, 0, 0, 1);
                self.a.byte(1);
                self.i((2, 0x2b), 0, 0, 1);
                // Nothing of the upper halves is left behind, where it would make other code slow.
                self.i(PXOR, 1, 1, 1);
                self.i(PXOR, 2, 2, 2)
            }
            (8, _) if s >= 2 => {
                if !u && s == 3 { return false }
                // The low byte of each element says how far to the left. Too far gives zeros on the host as well.
                if s == 2 { self.shift_v(2, false, false, 2, b, 24); self.shift_v(2, true, true, 2, 2, 24) }
                else {
                    self.shift_v(3, false, false, 2, b, 56);
                    self.shift_v(2, true, true, 0, 2, 31);
                    self.shift_v(2, true, true, 2, 2, 24);
                    self.shuffle(2, 2, 0xf5);
                    self.imm3(0x0e, 2, 2, 0, 0xcc)
                }
                let wide = s == 3;
                self.move_v(1, a);
                self.a.vex(X66, 2, wide, false, 0x47, 0, 1, 2);
                if u {
                    // xmm2 = -xmm2, with xmm1 kept.
                    let Some(c) = self.constant(u128::MAX) else { return false };
                    self.i(PXOR, 2, 2, c);
                    self.i(PSUB[k], 2, 2, c);
                    self.a.vex(X66, 2, wide, false, 0x45, 1, 1, 2);
                    self.i(POR, 0, 0, 1)
                } else {
                    let Some(c) = self.constant(u128::MAX) else { return false };
                    self.i(PXOR, 2, 2, c);
                    self.i(PSUB[k], 2, 2, c);
                    // Now positive where it goes to the right. By zero, both ways are the same.
                    self.a.vex(X66, 2, false, false, 0x46, 1, 1, 2);
                    self.imm3(0x4a, 0, 1, 0, 2 << 4)
                }
            }
            _ => return false,
        }
        self.put_v(d, 0, q);
        true
    }
    /// Products with as many bits as the factors, in xmm0. Changes xmm1 and xmm2.
    fn multiply(&mut self, s: u32, a: u8, b: u8) {
        match s {
            0 => {
                self.i((1, 0xd5), 0, a, b);
                self.shift_v(1, true, false, 1, a, 8);
                self.shift_v(1, true, false, 2, b, 8);
                self.i((1, 0xd5), 1, 1, 2);
                self.shift_v(1, false, false, 1, 1, 8);
                self.shift_v(1, false, false, 0, 0, 8);
                self.shift_v(1, true, false, 0, 0, 8);
                self.i(POR, 0, 0, 1)
            }
            1 => self.i((1, 0xd5), 0, a, b),
            _ => self.i((2, 0x40), 0, a, b),
        }
    }
    /// The elements with even numbers of a and b to xmm0, and those with odd ones to xmm1.
    fn unzip(&mut self, s: u32, q: bool, a: u8, b: u8) -> bool {
        let (mut a, mut b) = (a, b);
        if !q { self.i(PUNPCKLQDQ, 1, a, b); (a, b) = (1, 1) }
        match s {
            3 => { self.i(PUNPCKLQDQ, 0, a, b); self.i((1, 0x6d), 1, a, b) }
            2 => { self.a.vex(N0, 1, false, false, 0xc6, 0, a, b); self.a.byte(0x88); self.a.vex(N0, 1, false, false, 0xc6, 1, a, b); self.a.byte(0xdd) }
            _ => {
                let n = 1 << s;
                let c = choose(|k| { let e = (k % 8) >> s; let odd = (k >= 8) as u32; (2 * e + odd) * n + k % n });
                let Some(c) = self.constant(c) else { return false };
                // Each has the even ones below the odd ones.
                self.i(PSHUFB, 1, a, c);
                if b == a || !q { self.move_v(2, 1) } else { self.i(PSHUFB, 2, b, c) }
                self.i(PUNPCKLQDQ, 0, 1, 2);
                self.i((1, 0x6d), 1, 1, 2)
            }
        }
        true
    }

    fn misc(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, q, u, s, op) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 30) && !scalar, bit(i, 29), bits(i, 22, 2), bits(i, 12, 5));
        if op >= 0xc && !matches!(op, 0x12..=0x14) { return self.float_misc(i, scalar) }
        if scalar && (s != 3 || !matches!(op, 8..=0xb)) { return false }
        if s == 3 && !q && !scalar { return false }
        let k = s as usize;
        let a = self.get_v(n, 1);
        let mut whole = q;
        match (op, u) {
            // rev
            (0 | 1, _) => {
                let size = match (op, u) { (0, false) => 8, (0, true) => 4, (1, false) => 2, _ => return false };
                if 1 << s >= size { return false }
                if !self.with(PSHUFB, 0, a, choose(|k| (k ^ (size - 1)) ^ ((1 << s) - 1))) { return false }
            }
            (2 | 6, _) if s < 3 => {
                self.pairs_long(s, u, a);
                if op == 6 { self.i(PADD[k + 1], 0, 0, Self::place_v(d)) }
            }
            (5, false) if s == 0 => {
                if !self.with(PAND, 0, a, each(15)) { return false }
                let bits = choose(|k| k.count_ones());
                let Some(c) = self.constant(bits) else { return false };
                self.a.vex(X66, 1, false, false, 0x6f, 2, 0, c);
                self.i(PSHUFB, 0, 2, 0);
                self.shift_v(1, true, false, 1, a, 4);
                self.with(PAND, 1, 1, each(15));
                self.i(PSHUFB, 1, 2, 1);
                self.i(PADD[0], 0, 0, 1)
            }
            (5, true) if s == 0 => { self.ones_v(0); self.i(PXOR, 0, 0, a) }
            // rbit
            (5, true) if s == 1 => {
                if !self.with(PAND, 0, a, each(15)) { return false }
                let turned = |k: u32| (k as u8).reverse_bits() as u32;
                let (Some(x), Some(y)) = (self.constant(choose(turned)), self.constant(choose(|k| turned(k) >> 4))) else { return false };
                self.a.vex(X66, 1, false, false, 0x6f, 2, 0, x);
                self.i(PSHUFB, 0, 2, 0);
                self.shift_v(1, true, false, 1, a, 4);
                self.with(PAND, 1, 1, each(15));
                self.a.vex(X66, 1, false, false, 0x6f, 2, 0, y);
                self.i(PSHUFB, 1, 2, 1);
                self.i(POR, 0, 0, 1)
            }
            // Comparisons with zero.
            (8..=0xa, _) => {
                self.zero_v(0);
                match (op, u) {
                    (8, false) => self.i(PCMPGT[k], 0, a, 0),
                    (9, false) => self.i(PCMPEQ[k], 0, a, 0),
                    (0xa, false) => self.i(PCMPGT[k], 0, 0, a),
                    (8, true) => { self.i(PCMPGT[k], 0, 0, a); self.ones_v(1); self.i(PXOR, 0, 0, 1) }
                    (9, true) => { self.i(PCMPGT[k], 0, a, 0); self.ones_v(1); self.i(PXOR, 0, 0, 1) }
                    _ => return false,
                }
            }
            (0xb, false) if s < 3 => self.i((2, [0x1c, 0x1d, 0x1e][k]), 0, 0, a),
            (0xb, false) => { self.zero_v(2); self.i(PCMPGT[3], 2, 2, a); self.i(PXOR, 0, a, 2); self.i(PSUB[3], 0, 0, 2) }
            (0xb, true) => { self.zero_v(0); self.i(PSUB[k], 0, 0, a) }
            // xtn
            (0x12, false) if s < 3 => {
                if !self.narrow(s, a) { return false }
                self.upper(q, d);
                whole = true
            }
            // shll
            (0x13, true) if s < 3 => { self.long(s, false, q, 0, n); self.shift_v(s + 1, false, false, 0, 0, 8 << s); whole = true }
            _ => return false,
        }
        self.put_v(d, 0, whole);
        true
    }
    /// Sums of neighbours with twice as many bits, in xmm0. Changes xmm1.
    fn pairs_long(&mut self, s: u32, u: bool, a: u8) {
        let w = 8 << s;
        // The odd ones, and the even ones moved up and down again.
        self.shift_even(s, u, 2, a, w);
        if u || s < 2 { self.shift_v(s + 1, true, !u, 0, a, w) } else { self.shuffle(0, a, 0xf5); self.a.vex(X66, 2, false, false, 0x25, 0, 0, 0); self.signs(a, 0) }
        self.i(PADD[s as usize + 1], 0, 0, 2)
    }
    fn shift_even(&mut self, s: u32, u: bool, d: u8, a: u8, w: u32) {
        if s == 2 && !u { self.shuffle(d, a, 0x08); self.a.vex(X66, 2, false, false, 0x25, d, 0, d) }
        else { self.shift_v(s + 1, false, false, d, a, w); self.shift_v(s + 1, true, !u, d, d, w) }
    }
    /// The two odd words of `a`, extended with their signs, in `d`.
    fn signs(&mut self, a: u8, d: u8) { self.shuffle(d, a, 0x0d); self.a.vex(X66, 2, false, false, 0x25, d, 0, d) }
    /// The lower halves of elements of 2 << s bytes, in the lower half of xmm0.
    fn narrow(&mut self, s: u32, a: u8) -> bool {
        if s == 2 { self.shuffle(0, a, 0x08); self.a.vex(XF3, 1, false, false, 0x7e, 0, 0, 0); return true }
        self.with(PSHUFB, 0, a, choose(|k| if k > 7 { 0x80 } else { (k >> s) * (2 << s) + k % (1 << s) }))
    }
    /// For instructions that fill only half of their target: xmm0 has it.
    fn upper(&mut self, q: bool, d: u32) { if q { let v = self.get_v(d, 1); self.i(PUNPCKLQDQ, 0, v, 0) } }
    /// Half of a register with its elements extended to twice the size, in `t`.
    fn long(&mut self, s: u32, u: bool, upper: bool, t: u8, n: u32) {
        let from = match Self::half_v(n, upper) { Some(m) => Rm::M(m), None => { let r = self.get_v(n, t); if upper { self.down(t, r, 8); Rm::R(t) } else { Rm::R(r) } } };
        self.i((2, [0x20, 0x23, 0x25][s as usize] | if u { 0x10 } else { 0 }), t, 0, from)
    }

    /// Two registers whose elements are extended.
    fn different(&mut self, i: u32) -> bool {
        let (d, n, m, q, u, s, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 30), bit(i, 29), bits(i, 22, 2), bits(i, 12, 4));
        if op == 14 && !u && (s == 3 || s == 0) {
            if s == 0 { return false }
            let a = self.get_v(n, 1);
            self.imm3(0x44, 0, a, Self::place_v(m), if q { 0x11 } else { 0 });
            self.set_v(d, 0);
            return true
        }
        if s == 3 { return false }
        let k = s as usize + 1;
        match op {
            0..=3 => {
                let a = if op & 1 != 0 { self.get_v(n, 1) } else { self.long(s, u, q, 1, n); 1 };
                self.long(s, u, q, 2, m);
                self.i(if op < 2 { PADD[k] } else { PSUB[k] }, 0, a, 2)
            }
            4 | 6 => {
                // The upper halves of sums, rounded or not.
                let a = self.get_v(n, 1);
                self.i(if op == 4 { PADD[k] } else { PSUB[k] }, 0, a, Self::place_v(m));
                if u && !self.with(PADD[k], 0, 0, all(s + 1, 1 << ((8 << s) - 1))) { return false }
                self.shift_v(s + 1, true, false, 0, 0, 8 << s);
                if !self.narrow(s, 0) { return false }
                self.upper(q, d);
                self.set_v(d, 0);
                return true
            }
            5 | 7 if s < 2 => {
                self.long(s, u, q, 1, n);
                self.long(s, u, q, 2, m);
                self.i(PMAXS[k], 0, 1, 2);
                self.i(PMINS[k], 1, 1, 2);
                self.i(PSUB[k], 0, 0, 1);
                if op == 5 { self.i(PADD[k], 0, 0, Self::place_v(d)) }
            }
            8 | 10 | 12 => {
                self.long(s, u, q, 1, n);
                self.long(s, u, q, 2, m);
                self.multiply_long(s, u, op, d)
            }
            _ => return false,
        }
        self.set_v(d, 0);
        true
    }
    /// xmm1 by xmm2, both extended already, and what is done with the product. The result is in xmm0.
    fn multiply_long(&mut self, s: u32, u: bool, op: u32, d: u32) {
        self.i(match s { 0 => (1, 0xd5), 1 => (2, 0x40), _ if u => (1, 0xf4), _ => (2, 0x28) }, 0, 1, 2);
        if op != 12 && op != 10 { self.i(PADD[s as usize + 1], 0, 0, Self::place_v(d)) }
        if op == 10 { let v = self.get_v(d, 1); self.i(PSUB[s as usize + 1], 0, v, 0) }
    }

    /// The other operand is one element.
    fn by_element(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, q, u, s, op) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 30) && !scalar, bit(i, 29), bits(i, 22, 2), bits(i, 12, 4));
        let float = matches!((op, u), (1 | 5 | 9, false));
        let (m, k) = match s {
            1 => (bits(i, 16, 4), bits(i, 11, 1) << 2 | bits(i, 20, 2)),
            2 => (bits(i, 16, 5), bits(i, 11, 1) << 1 | bits(i, 21, 1)),
            3 if float && !bit(i, 21) => (bits(i, 16, 5), bits(i, 11, 1)),
            _ => return false,
        };
        if float {
            if s < 2 || self.mode.slow || s == 3 && !q && !scalar { return false }
            let double = s == 3;
            let pp = if double { X66 } else { N0 };
            self.broadcast(s, k, 2, m);
            if scalar {
                let p = if double { XF2 } else { XF3 };
                let a = self.get_v(n, 1);
                if op == 9 { self.may_fault(); self.a.vex(p, 1, false, false, 0x59, 0, a, 2); self.put_scalar(d, 0, n, double); return true }
                let from = self.get_v(d, 0);
                self.move_v(0, from);
                self.may_fault();
                self.a.vex(X66, 2, double, false, if op == 5 { 0xbd } else { 0xb9 }, 0, a, 2);
                self.a.clobber = true;
                self.a.vex(if double { X66 } else { N0 }, 1, false, false, 0x2e, 0, 0, 0);
                let s = self.a.jcc(PE);
                self.put_scalar(d, 0, d, double);
                let back = self.a.at();
                self.unless(vec![s], back);
                return true
            }
            let a = self.part_v(n, 1, q);
            if !q { self.a.vex(XF3, 1, false, false, 0x7e, 2, 0, 2) }
            if op == 9 { self.may_fault(); self.a.vex(pp, 1, false, false, 0x59, 0, a, 2); self.put_v(d, 0, q); return true }
            let from = self.part_v(d, 0, q);
            self.move_v(0, from);
            self.may_fault();
            self.a.vex(X66, 2, double, false, if op == 5 { 0xbc } else { 0xb8 }, 0, a, 2);
            self.no_nan(double);
            self.put_v(d, 0, q);
            let back = self.a.at();
            self.resume(back);
            return true
        }
        if scalar { return false }
        let k1 = s as usize;
        match (op, u) {
            (8, false) | (0 | 4, true) => {
                self.broadcast(s, k, 2, m);
                let a = self.get_v(n, 1);
                self.multiply(s, a, 2);
                if op != 8 { let v = self.get_v(d, 1); self.i(if op == 4 { PSUB[k1] } else { PADD[k1] }, 0, v, 0) }
                self.put_v(d, 0, q)
            }
            (2 | 6 | 10, _) => {
                self.broadcast(s, k, 2, m);
                self.i((2, [0x20, 0x23, 0x25][k1] | if u { 0x10 } else { 0 }), 2, 0, 2);
                self.long(s, u, bit(i, 30), 1, n);
                self.multiply_long(s, u, match op { 2 => 8, 6 => 10, _ => 12 }, d);
                self.set_v(d, 0)
            }
            _ => return false,
        }
        true
    }
    /// One element of a register to all of `t`.
    fn broadcast(&mut self, s: u32, k: u32, t: u8, n: u32) {
        let code = (2, [0x78, 0x79, 0x58, 0x59][s as usize]);
        match Self::place_v(n) {
            Rm::M(m) => self.i(code, t, 0, Mem { disp: m.disp + ((k as i32) << s), ..m }),
            Rm::R(r) if k == 0 => self.i(code, t, 0, r),
            Rm::R(r) if s == 2 => self.shuffle(t, r, 0x55 * k as u8),
            Rm::R(r) if s == 3 => self.shuffle(t, r, 0xee),
            Rm::R(r) => { self.down(t, r, (k << s) as u8); self.i(code, t, 0, t) }
        }
    }

    /// dup, ins, umov and smov.
    fn element(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, q, u, at, op) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 30), bit(i, 29), bits(i, 16, 5), bits(i, 11, 4));
        let s = at.trailing_zeros();
        if s > 3 { return false }
        let k = at >> (s + 1);
        if scalar {
            if u || op != 0 { return false }
            self.broadcast(s, k, 0, n);
            match s { 3 => self.put_clean(d, 0, true, false), 2 => self.put_clean(d, 0, false, false), _ => return false }
            return true
        }
        if u {
            if !q { return false }
            let from = op >> s;
            if s == 3 {
                let (v, w) = (self.get_v(d, 0), self.get_v(n, 1));
                let t = self.to_v(d, 0);
                if k == 0 { self.a.vex(X66, 1, false, false, 0xc6, t, w, v); self.a.byte(from as u8 | 2) } else { self.a.vex(X66, 1, false, false, 0xc6, t, v, w); self.a.byte((from as u8) << 1) }
                self.set_v(d, t);
                return true
            }
            match Self::place_v(n) { Rm::M(m) => self.a.load(1 << s, RAX, Mem { disp: m.disp + ((from as i32) << s), ..m }), Rm::R(r) => self.extract(s, from, RAX, r) }
            let v = self.get_v(d, 0);
            let t = self.to_v(d, 0);
            self.insert(s, k, t, v, RAX.into());
            self.set_v(d, t);
            return true
        }
        match op {
            0 => { if s == 3 && !q { return false } self.broadcast(s, k, 0, n); self.put_v(d, 0, q) }
            1 => {
                if s == 3 && !q { return false }
                let r = self.get(n, RAX);
                self.a.vex(X66, 1, s == 3, false, 0x6e, 0, 0, r);
                self.i((2, [0x78, 0x79, 0x58, 0x59][s as usize]), 0, 0, 0);
                self.put_v(d, 0, q)
            }
            3 if q => { let r = self.get(n, RAX); let v = self.get_v(d, 0); let t = self.to_v(d, 0); self.insert(s, k, t, v, r.into()); self.set_v(d, t) }
            // umov: 64 bits have a form of their own, and the others none in it.
            7 if q == (s == 3) => {
                let t = self.to(d, RAX);
                match Self::place_v(n) { Rm::M(m) => self.a.load(1 << s, t, Mem { disp: m.disp + ((k as i32) << s), ..m }), Rm::R(r) => self.extract(s, k, t, r) }
                self.set(d, t)
            }
            5 if s < 2 + q as u32 => {
                let t = self.to(d, RAX);
                match Self::place_v(n) { Rm::M(m) => self.a.load_signed(1 << s, q, t, Mem { disp: m.disp + ((k as i32) << s), ..m }), Rm::R(r) => { self.extract(s, k, RAX, r); self.a.load_signed(1 << s, q, t, RAX) } }
                self.set(d, t)
            }
            _ => return false,
        }
        true
    }

    /// movi, mvni, orr and bic with a constant, fmov.
    fn immediate_v(&mut self, i: u32) -> bool {
        let (d, q, op, mode, x) = (bits(i, 0, 5), bit(i, 30), bit(i, 29), bits(i, 12, 4), bits(i, 16, 3) << 5 | bits(i, 5, 5));
        if bit(i, 11) || mode == 15 && op && !q { return false }
        let v = sphyrna_arm::constant(mode, op, x);
        let change = mode & 1 != 0 && mode < 12;
        let v = if op && mode < 14 { !v } else { v };
        if change {
            let a = self.get_v(d, 0);
            // `v` is inverted already for `bic`.
            if !self.with(if op { PAND } else { POR }, 0, a, quads(v)) { return false }
            self.put_v(d, 0, q);
            return true
        }
        let v = if q { quads(v) } else { v as u128 };
        let t = self.to_v(d, 0);
        if v == 0 { self.zero_v(t) } else if v == u128::MAX { self.ones_v(t) } else {
            let Some(c) = self.constant(v) else { return false };
            self.a.vex(X66, 1, false, false, 0x6f, t, 0, c)
        }
        self.set_v(d, t);
        if !q { self.clean |= 1 << d }
        true
    }

    fn shift_imm(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, q, u, h, op) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 30) && !scalar, bit(i, 29), bits(i, 16, 7), bits(i, 11, 5));
        let s = (h >> 3).ilog2();
        let size = 8 << s;
        let (left, right) = (h - size, 2 * size - h);
        if scalar && (s != 3 || op > 10) { return false }
        match op {
            0 | 2 | 4 | 6 => {
                if s == 3 && !q && !scalar { return false }
                let a = self.get_v(n, 1);
                if op & 4 != 0 {
                    // With rounding: add the last bit that is lost, which cannot overflow after the shift.
                    if s == 0 { return false }
                    self.shift_v(s, false, false, 2, a, size - right);
                    self.shift_v(s, true, false, 2, 2, size - 1);
                    self.right(s, u, 0, a, right);
                    self.i(PADD[s as usize], 0, 0, 2)
                } else { self.right(s, u, 0, a, right) }
                if op & 2 != 0 { self.i(PADD[s as usize], 0, 0, Self::place_v(d)) }
                self.put_v(d, 0, q)
            }
            // sri, shl and sli
            8 | 10 => {
                if op == 8 && !u || s == 3 && !q && !scalar { return false }
                let a = self.get_v(n, 1);
                let ones = u64::MAX >> (64 - size);
                let mask = if op == 8 { ones.checked_shr(right).unwrap_or(0) & if right >= size { 0 } else { ones } } else { ones << left & ones };
                if s == 0 {
                    self.shift_v(1, op == 8, false, 0, a, if op == 8 { right } else { left });
                    if !self.with(PAND, 0, 0, each(mask as u8)) { return false }
                } else { self.shift_v(s, op == 8, false, 0, a, if op == 8 { right } else { left }) }
                if u {
                    let v = self.get_v(d, 1);
                    if !self.with(PAND, 1, v, all(s, !mask)) { return false }
                    self.i(POR, 0, 0, 1)
                }
                self.put_v(d, 0, q)
            }
            // shrn and rshrn
            16 | 17 if !u && s < 3 => {
                let a = self.get_v(n, 1);
                let a = if op == 17 { if !self.with(PADD[s as usize + 1], 0, a, all(s + 1, 1 << (right - 1))) { return false } 0 } else { a };
                self.shift_v(s + 1, true, false, 0, a, right);
                if !self.narrow(s, 0) { return false }
                self.upper(q, d);
                self.set_v(d, 0)
            }
            // sshll and ushll
            20 if s < 3 => { self.long(s, u, q, 0, n); if left != 0 { self.shift_v(s + 1, false, false, 0, 0, left) } self.set_v(d, 0) }
            _ => return false,
        }
        true
    }
    /// Elements to the right. Changes nothing but `t`, which is not `a`.
    fn right(&mut self, s: u32, u: bool, t: u8, a: u8, n: u32) {
        let size = 8 << s;
        if s == 1 || s == 2 || s == 3 && u { self.shift_v(s, true, !u, t, a, n); return }
        let n = if u { n } else { n.min(size - 1) };
        self.shift_v(if s == 0 { 1 } else { 3 }, true, false, t, a, n);
        let mask = if n >= size { 0 } else { (u64::MAX >> (64 - size)) >> n };
        if s == 0 { self.with(PAND, t, t, each(mask as u8)); }
        if !u {
            // Extend from the bit that was the sign.
            let sign = all(s, 1 << (size - 1 - n));
            self.with(PXOR, t, t, sign);
            self.with(PSUB[s as usize], t, t, sign);
        }
    }

    /// All elements of a register become one.
    fn across(&mut self, i: u32, scalar: bool) -> bool {
        let (d, n, q, u, s, op) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 30), bit(i, 29), bits(i, 22, 2), bits(i, 12, 5));
        if scalar {
            // Pairs.
            if op == 0x1b && !u && s == 3 { let a = self.get_v(n, 1); self.shuffle(0, a, 0xee); self.i(PADD[3], 0, 0, a); self.put_v(d, 0, false); return true }
            if op == 0xd && u && s < 2 && !self.mode.slow {
                let double = s == 1;
                let a = self.get_v(n, 1);
                self.shuffle(0, a, if double { 0xee } else { 0x55 });
                self.may_fault();
                // The first NaN is that of the lower one.
                self.a.vex(if double { XF2 } else { XF3 }, 1, false, false, 0x58, 0, a, 0);
                self.put_clean(d, 0, double, false);
                return true
            }
            return false
        }
        if s == 3 || s == 2 && !q { return false }
        let k = s as usize;
        let code = match (op, u) { (0x1b, false) => PADD[k], (0xa, false) => PMAXS[k], (0xa, true) => PMAXU[k], (0x1a, false) => PMINS[k], (0x1a, true) => PMINU[k], (3, true) if s == 0 => NONE, _ => return false };
        if (op == 0x1b || op == 3) && s == 0 {
            // The host sums differences from zero.
            let a = self.part_v(n, 1, q);
            self.zero_v(0);
            self.i((1, 0xf6), 0, a, 0);
            if q { self.down(1, 0, 8); self.i(PADD[3], 0, 0, 1) }
            if op == 0x1b && !self.with(PAND, 0, 0, 0xff) { return false }
            self.put_v(d, 0, false);
            return true
        }
        let a = self.get_v(n, 1);
        let mut from = a;
        if q { self.shuffle(0, a, 0xee); self.i(code, 0, 0, a); from = 0 }
        self.shuffle(2, from, 0x55);
        self.i(code, 0, 2, from);
        if s < 2 { self.shift_v(2, true, false, 1, 0, 16); self.i(code, 0, 0, 1) }
        if s < 1 { self.shift_v(2, true, false, 1, 0, 8); self.i(code, 0, 0, 1) }
        if !self.with(PAND, 0, 0, (1u128 << (8 << s)) - 1) { return false }
        self.set_v(d, 0);
        self.clean |= 1 << d;
        true
    }

    fn extract_bytes(&mut self, i: u32) -> bool {
        let (d, n, m, q, at) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 30), bits(i, 11, 4));
        if !q && at > 7 { return false }
        let a = self.get_v(n, 1);
        if q { let b = self.get_v(m, 2); self.imm3(0x0f, 0, b, a, at as u8) } else { self.i(PUNPCKLQDQ, 0, a, Self::place_v(m)); self.down(0, 0, at as u8) }
        self.put_v(d, 0, q);
        true
    }

    fn table(&mut self, i: u32) -> bool {
        let (d, n, m, q, count, keep) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 30), bits(i, 13, 2) + 1, bit(i, 12));
        let (Some(first), Some(next)) = (self.constant(each(0x70)), self.constant(each(16))) else { return false };
        // Numbers of 16 and more get their highest bit set: those give zero.
        let x = self.get_v(m, 1);
        self.move_v(1, x);
        for k in 0..count {
            if k > 0 { self.i(PSUB[0], 1, 1, next) }
            let v = self.get_v((n + k) & 31, 2);
            // A register of the host is free for the numbers only if the table is in one already.
            if v == 2 {
                self.push_low();
                self.i((1, 0xdc), 0, 1, first);
                self.i(PSHUFB, 2, 2, 0);
                self.pop_low()
            } else { self.i((1, 0xdc), 2, 1, first); self.i(PSHUFB, 2, v, 2) }
            if k == 0 { self.move_v(0, 2) } else { self.i(POR, 0, 0, 2) }
        }
        if keep {
            // Those outside of the table leave what is there.
            let Some(end) = self.constant(each(16 * count as u8)) else { return false };
            let x = self.get_v(m, 1);
            self.i(PMAXU[0], 2, x, end);
            self.i(PCMPEQ[0], 2, 2, x);
            self.i(PAND, 2, 2, Self::place_v(d));
            self.i(POR, 0, 0, 2)
        }
        self.put_v(d, 0, q);
        true
    }
    /// Keep xmm0 for a moment.
    fn push_low(&mut self) { self.a.vex(X66, 1, false, false, 0x7f, 0, 0, state(super::translate::SPARE)) }
    fn pop_low(&mut self) { self.a.vex(X66, 1, false, false, 0x6f, 0, 0, state(super::translate::SPARE)) }

    fn permute(&mut self, i: u32) -> bool {
        let (d, n, m, q, s, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 30), bits(i, 22, 2), bits(i, 12, 3));
        if s == 3 && !q { return false }
        let (a, b) = (self.get_v(n, 1), self.get_v(m, 2));
        let k = s as usize;
        match op {
            1 | 5 => { if !self.unzip(s, q, a, b) { return false } if op == 5 { self.move_v(0, 1) } }
            3 | 7 => {
                let low = (1, [0x60, 0x61, 0x62, 0x6c][k]);
                if q { self.i(if op == 3 { low } else { (1, [0x68, 0x69, 0x6a, 0x6d][k]) }, 0, a, b) } else { self.i(low, 0, a, b); if op == 7 { self.down(0, 0, 8) } }
            }
            2 | 6 => {
                let w = 8 << s;
                match s {
                    3 => self.i((1, if op == 2 { 0x6c } else { 0x6d }), 0, a, b),
                    0 => {
                        if op == 2 { if !self.with(PAND, 0, a, halves(0xff)) { return false } self.shift_v(1, false, false, 1, b, 8) }
                        else { if !self.with(PAND, 0, b, halves(0xff00)) { return false } self.shift_v(1, true, false, 1, a, 8) }
                        self.i(POR, 0, 0, 1)
                    }
                    _ => {
                        // 0x0e mixes halves, by number.
                        let mask = if s == 1 { 0xaa } else { 0xcc };
                        if op == 2 { self.shift_v(s + 1, false, false, 0, b, w); self.imm3(0x0e, 0, a, 0, mask) } else { self.shift_v(s + 1, true, false, 0, a, w); self.imm3(0x0e, 0, 0, b, mask) }
                    }
                }
            }
            _ => return false,
        }
        self.put_v(d, 0, q);
        true
    }

    // Ciphers and hashes.

    fn aes(&mut self, i: u32) -> bool {
        let (d, n) = (bits(i, 0, 5), bits(i, 5, 5));
        let op = bits(i, 12, 5);
        let a = self.get_v(n, 1);
        match op {
            4 | 5 => { self.i(PXOR, 0, a, Self::place_v(d)); self.zero_v(1); self.i((2, if op == 4 { 0xdd } else { 0xdf }), 0, 0, 1) }
            // One step alone: a round after the last step of the inverse, which takes away the rest.
            6 => { self.zero_v(2); self.i((2, 0xdf), 0, a, 2); self.i((2, 0xdc), 0, 0, 2) }
            7 => self.i((2, 0xdb), 0, 0, a),
            _ => return false,
        }
        self.set_v(d, 0);
        true
    }

    fn sha(&mut self, i: u32) -> bool {
        let (d, n, m, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bits(i, 12, 3));
        if !std::arch::is_x86_feature_detected!("sha") { return false }
        match op {
            4 | 5 => {
                // The host has the eight words as f e b a and h g d c, from the lowest.
                let (x, y) = if op == 4 { (d, n) } else { (n, d) };
                let (a, e) = (self.get_v(x, 1), self.get_v(y, 2));
                // efgh above abcd: a b with e f, and c d with g h, then the order within.
                self.i(PUNPCKLQDQ, 0, e, a);
                self.i((1, 0x6d), 2, e, a);
                self.shuffle(1, 0, 0xb1);
                self.shuffle(2, 2, 0xb1);
                // xmm1: f e b a, xmm2: h g d c. The words with their constants have to be in xmm0.
                let k = self.get_v(m, 0);
                self.move_v(0, k);
                self.a.raw(&[0x0f, 0x38, 0xcb, 0xd1]); // sha256rnds2 xmm2, xmm1
                self.shuffle(0, 0, 0x0e);
                self.a.raw(&[0x0f, 0x38, 0xcb, 0xca]); // sha256rnds2 xmm1, xmm2
                // xmm1 is f e b a of the end, xmm2 what is h g d c then.
                self.shuffle(1, 1, 0xb1);
                self.shuffle(2, 2, 0xb1);
                self.i((1, if op == 4 { 0x6d } else { 0x6c }), 0, 1, 2)
            }
            6 => {
                // The end of the schedule for four words.
                let (a, b) = (self.get_v(n, 1), self.get_v(m, 2));
                self.imm3(0x0f, 0, b, a, 4);
                self.i(PADD[2], 0, 0, Self::place_v(d));
                self.a.op(0, false, &[0x0f, 0x38, 0xcd], 0, b, false)
            }
            _ => return false,
        }
        self.set_v(d, 0);
        true
    }
    fn sha_one(&mut self, i: u32) -> bool {
        let (d, n, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 12, 5));
        if op != 2 || !std::arch::is_x86_feature_detected!("sha") { return false }
        let (a, b) = (self.get_v(d, 0), self.get_v(n, 2));
        self.move_v(0, a);
        self.a.op(0, false, &[0x0f, 0x38, 0xcc], 0, b, false);
        self.set_v(d, 0);
        true
    }
}
