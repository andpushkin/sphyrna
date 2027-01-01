//! Makes a block of code for this computer from a block for the guest. Both are arm64, so most instructions are copied. Those that
//! are not: loads and stores, whose addresses go through a table, branches, what depends on its own address, and system instructions.
//!
//! The guest's registers, its flags and its stack pointer are in the same registers here, except for the four that this needs for itself.
use super::{ADDRESS, KERNEL_BITS, LUT_BITS, PAGE, SPACE, TABLE, USER_BITS};
use sphyrna_a64::{Asm, Fix, Sh, R, SP, ZR};
use sphyrna_arm::{bit, bits, signed, sys, Cpu, Sys};
use std::mem::offset_of;

/// Free for use between two instructions of the guest. Like `BASE`, the guest's registers of these names are in memory.
pub const T0: R = 15;
pub const T1: R = 16;
pub const T2: R = 17;
/// Between the tables of the kernel, which are below, and that of programs. After that comes the processor's state.
pub const BASE: R = 18;

/// Why translated code came back. Addresses are those of the guest: in a program only the place in the page, because its code is used wherever it is mapped.
#[derive(Clone, Copy, Debug)]
pub enum Site {
    /// To go on at the address in `ADDRESS`.
    Go,
    /// The table does not have the address in `ADDRESS`. `at`: where to try again.
    Memory { pc: u64, at: u32, size: u8, write: bool, user: bool, aligned: bool },
    /// This instruction has no translation.
    Interpret { pc: u64 },
    Call { pc: u64, n: u16 },
    Return,
    /// To go on at `to`. `jump` is an instruction that can go there from now on, and `cond` the one that leads to that, or 0.
    Link { to: u64, jump: u32, cond: u32 },
    /// The same, for something that is not to be changed.
    Again { pc: u64 },
}

pub struct Made {
    pub code: Vec<u32>,
    /// Where the code for each instruction of the guest begins.
    pub marks: Vec<u32>,
    /// A way out, for when the block is no longer valid.
    pub again: usize,
}

enum Cold { Site(Site), Address(R, Site), Edge(u64), Look }

pub struct Maker<'a> {
    a: Asm,
    sites: &'a mut Vec<Site>,
    /// Where the code will be, and where all ways out lead to.
    place: usize,
    exit: usize,
    user: bool,
    cold: Vec<(Vec<Fix>, Cold)>,
}

/// The place of a field of the processor's state, from `BASE`.
pub const fn field(at: usize) -> i64 { ((32usize << USER_BITS) + at) as i64 }
pub const fn jit(k: usize) -> i64 { field(offset_of!(Cpu, jit) + 8 * k) }
fn slot(r: u32) -> i64 { field(offset_of!(Cpu, x) + 8 * r as usize) }
fn kept(r: u32) -> bool { !(15..=18).contains(&r) }

const D: (u32, bool, bool) = (0, false, true);
const DS: (u32, bool, bool) = (0, true, true);
const N: (u32, bool, bool) = (5, true, false);
const M: (u32, bool, bool) = (16, true, false);
const A: (u32, bool, bool) = (10, true, false);
type Fields = &'static [(u32, bool, bool)];

/// The general registers of an instruction that only works with registers: where their numbers are, and whether they are read and written.
/// None: not such an instruction. What this computer does not know causes a signal, so it need not be known here.
pub fn fields(i: u32) -> Option<Fields> {
    Some(match bits(i, 25, 4) {
        8 | 9 => match bits(i, 23, 3) {
            2 | 4 => &[D, N],
            5 => if bits(i, 29, 2) == 3 { &[DS] } else { &[D] },
            6 => if bits(i, 29, 2) == 1 { &[DS, N] } else { &[D, N] },
            7 => &[D, N, M],
            _ => return None,
        },
        5 | 13 => match (bits(i, 24, 5), bits(i, 21, 3)) {
            (0b01010 | 0b01011, _) => &[D, N, M],
            (0b11010, 0) if bits(i, 10, 6) == 0 => &[D, N, M],
            (0b11010, 2) => if bit(i, 11) { &[N] } else { &[N, M] },
            (0b11010, 4) => &[D, N, M],
            (0b11010, 6) => if bit(i, 30) { if bits(i, 16, 5) != 0 || bits(i, 10, 6) > 5 { return None } &[D, N] } else { &[D, N, M] },
            (0b11011, _) => &[D, N, M, A],
            _ => return None,
        },
        7 | 15 => {
            // Numbers that go between both kinds of registers.
            if i >> 24 & 0x7f == 0x1e && (!bit(i, 21) || bits(i, 10, 6) == 0) {
                if matches!(bits(i, 16, 3), 2 | 3 | 7) { &[N] } else { &[D] }
            } else if i & 0xbfe0_8400 == 0x0e00_0400 {
                match bits(i, 11, 4) { 1 | 3 => &[N], 5 | 7 => &[D], _ => &[] }
            } else { &[] }
        }
        _ => return None,
    })
}

impl Maker<'_> {
    fn load(&mut self, t: R, at: i64) { assert!(self.a.mem_i(true, 3, t, BASE, at)) }
    fn store(&mut self, t: R, at: i64) { assert!(self.a.mem_i(false, 3, t, BASE, at)) }
    /// Register 31 is zero.
    fn get(&mut self, to: R, r: u32) { if kept(r) { self.a.mov(true, to, r as R) } else { self.load(to, slot(r)) } }
    /// The register itself, or a copy in `t` of one that is in memory.
    fn here(&mut self, t: R, r: u32) -> R { if kept(r) { r as R } else { self.load(t, slot(r)); t } }
    fn put(&mut self, r: u32, from: R) { if !kept(r) { self.store(from, slot(r)) } }
    fn add(&mut self, d: R, n: R, v: i64) {
        let u = v.unsigned_abs();
        let step = |a: &mut Asm, n, u| if v < 0 { a.sub_i(true, d, n, u) } else { a.add_i(true, d, n, u) };
        if u >= 1 << 24 { let t = if d == T1 { T2 } else { T1 }; self.a.imm(t, v as u64); return self.a.add(true, d, n, t, Sh::Lsl, 0) }
        let (high, low) = (u & 0xff_f000, u & 0xfff);
        if high != 0 { step(&mut self.a, n, high) }
        if low != 0 || high == 0 { step(&mut self.a, if high != 0 { d } else { n }, low) }
    }

    fn out(&mut self, s: Site) {
        let k = self.sites.len() as u32;
        self.sites.push(s);
        self.a.movz(T1, k as u16, 0);
        self.a.movk(T1, (k >> 16) as u16, 1);
        let to = (self.exit as i64 - (self.place + self.a.here()) as i64) as u32;
        self.a.w(0x1400_0000 | to & 0x3ff_ffff)
    }
    fn later(&mut self, from: Fix, what: Cold) { self.cold.push((vec![from], what)) }

    /// The address that `by` bytes after `pc` has: known for the kernel.
    fn address(&mut self, d: R, pc: u64, by: i64) {
        let v = pc.wrapping_add_signed(by);
        if self.user { self.load(d, jit(PAGE)); self.add(d, d, v as i64) } else { self.a.imm(d, v) }
    }
    /// To a known address. `cond`: what leads here, if it can go there itself.
    fn edge(&mut self, to: u64, cond: u32) {
        if self.user && to >> 12 != 0 { self.address(T0, to, 0); return self.look(false) }
        let jump = (self.place + self.a.here()) as u32;
        self.out(Site::Link { to, jump, cond })
    }
    /// To the address in `T0`, by the table of those that are known. `any`: it can be one that no page has.
    fn look(&mut self, any: bool) {
        let mut wild = None;
        let miss = if self.user {
            if any { self.a.lsr_i(true, T1, T0, 48); wild = Some(self.a.cbnz(true, T1)) }
            // The address space is the upper part of what is looked for.
            self.store(T0, jit(ADDRESS));
            self.load(T1, jit(SPACE));
            self.a.w(0xb340_0000 | 47 << 10 | (T0 as u32) << 5 | T1 as u32);
            self.a.ubfx(true, T0, T0, 2, LUT_BITS);
            self.load(T2, jit(TABLE));
            self.a.add(true, T2, T2, T0, Sh::Lsl, 4);
            self.a.pair(true, 2, T0, T2, T2, 0);
            self.a.eor(true, T0, T0, T1, Sh::Lsl, 0);
            let miss = self.a.cbnz(true, T0);
            self.a.logic_i(true, 0, T1, T1, 0xffff_ffff_f000);
            self.store(T1, jit(PAGE));
            miss
        } else {
            self.a.ubfx(true, T1, T0, 2, LUT_BITS);
            self.load(T2, jit(TABLE));
            self.a.add(true, T1, T2, T1, Sh::Lsl, 4);
            self.a.pair(true, 2, T1, T2, T1, 0);
            self.a.eor(true, T1, T1, T0, Sh::Lsl, 0);
            self.a.sub_i(true, T1, T1, 1);
            self.a.cbnz(true, T1)
        };
        self.a.br(T2);
        self.later(miss, Cold::Look);
        if let Some(f) = wild { self.later(f, Cold::Site(Site::Go)) }
    }

    /// Looks an address up: `T2` is then how far the host's is from it. `T1` is used up, `at` stays.
    fn find(&mut self, at: R, size: u32, write: bool, user: bool, aligned: bool, pc: u64, begin: usize) {
        let site = Site::Memory { pc, at: (self.place + begin) as u32, size: size as u8, write, user, aligned };
        let mut from = vec![];
        if aligned && size > 1 { self.a.logic_i(true, 0, T1, at, size as u64 - 1); from.push(self.a.cbnz(true, T1)) }
        // The page of the last byte has to be that of the first.
        let last = if size > 1 && !aligned { self.a.add_i(true, T1, at, size as u64 - 1); T1 } else { at };
        if user {
            self.a.ubfx(true, T1, last, 12, USER_BITS);
            self.a.add(true, T1, BASE, T1, Sh::Lsl, 5);
        } else {
            self.a.ubfx(true, T1, last, 12, KERNEL_BITS);
            self.a.sub(true, T1, BASE, T1, Sh::Lsl, 5);
        }
        let entry = if user { 0 } else { -32 };
        if write { self.a.pair(true, 2, T2, T1, T1, entry + 8) } else { self.a.pair(true, 2, T1, T2, T1, entry) }
        self.a.eor(true, T1, T1, at, Sh::Lsr, 12);
        from.push(self.a.cbnz(true, T1));
        self.cold.push((from, Cold::Address(at, site)))
    }
    /// The address `off` after a register, which can be the stack pointer.
    fn base(&mut self, n: u32, off: i64) -> R {
        if n != 31 && off == 0 { return self.here(T0, n) }
        let b = if n == 31 { SP } else { self.here(T0, n) };
        self.add(T0, b, off);
        T0
    }
    /// Move a base register on, after the access.
    fn back(&mut self, n: u32, by: i64) {
        if kept(n) { let n = n as R; self.add(n, n, by) } else { self.load(T1, slot(n)); self.add(T1, T1, by); self.store(T1, slot(n)) }
    }

    /// Loads and stores. False: not one that is known here.
    fn memory(&mut self, i: u32, pc: u64, begin: usize) -> bool {
        let (t, n, vector, user) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 26), self.user);
        match bits(i, 27, 3) {
            1 if !vector => {
                // `ldar`, `stlr`, `cas` and `casp`.
                let (size, op, s) = (1 << bits(i, 30, 2), bits(i, 21, 3), bits(i, 16, 5));
                let cas = matches!(op, 5 | 7);
                if bits(i, 24, 6) == 8 && matches!(op, 0 | 2) { self.exclusive(i, pc, begin); return true }
                // Linux takes each small piece of memory with this. Registers that are elsewhere are left to the interpreter.
                if bits(i, 24, 8) == 8 | bits(i, 30, 1) << 6 && matches!(op, 1 | 3) && bits(i, 10, 5) == 31 && (s | t) & 1 == 0 && [s, s + 1, t, t + 1].into_iter().all(kept) {
                    let at = self.base(n, 0);
                    self.find(at, 8 << bits(i, 30, 1), true, user, true, pc, begin);
                    self.a.add(true, T0, T2, at, Sh::Lsl, 0);
                    self.a.w(i & !(31 << 5) | (T0 as u32) << 5);
                    return true
                }
                if bits(i, 24, 6) != 8 || bits(i, 10, 5) != 31 || !cas && (!matches!(op, 4 | 6) || s != 31 || !bit(i, 15)) { return false }
                let at = self.base(n, 0);
                self.find(at, size, op != 6, user, true, pc, begin);
                self.a.add(true, T0, T2, at, Sh::Lsl, 0);
                self.at_place(i, s, t, cas, op != 6, op == 6)
            }
            1 => {
                // `ld1` to `ld4` and `st1` to `st4`.
                let (load, post, q, m) = (bit(i, 22), bit(i, 23), bit(i, 30), bits(i, 16, 5));
                if bit(i, 31) || !post && m != 0 { return false }
                let size = if !bit(i, 24) {
                    if bit(i, 21) { return false }
                    let many = match bits(i, 12, 4) { 0 | 2 => 4, 4 | 6 => 3, 8 | 10 => 2, 7 => 1, _ => return false };
                    many * if q { 16 } else { 8 }
                } else {
                    let scale = bits(i, 14, 2);
                    (1 + (bits(i, 13, 1) << 1 | bits(i, 21, 1))) << if scale == 3 || scale == 2 && bit(i, 10) { if scale == 3 { bits(i, 10, 2) } else { 3 } } else { scale }
                };
                let at = self.base(n, 0);
                self.find(at, size, !load, user, false, pc, begin);
                self.a.add(true, T0, T2, at, Sh::Lsl, 0);
                self.a.w(i & !(1 << 23 | 31 << 16 | 31 << 5) | if bit(i, 24) { i & 1 << 21 } else { 0 } | (T0 as u32) << 5);
                if post {
                    if m == 31 { self.back(n, size as i64) } else {
                        let m = self.here(T0, m);
                        let b = if kept(n) { n as R } else { self.load(T1, slot(n)); T1 };
                        // With the stack pointer it is the form that extends.
                        if n == 31 { self.a.w(0x8b20_63ff | (m as u32) << 16) } else { self.a.add(true, b, b, m, Sh::Lsl, 0) }
                        self.put(n, b)
                    }
                }
                true
            }
            3 if !bit(i, 24) => {
                let size = match (bits(i, 30, 2), vector) { (3, false) => return true, (3, true) => return false, (0, _) | (2, false) => 4, (1, _) => 8, _ => 16 };
                let op = match (bits(i, 30, 2), vector) { (0, false) => 0xb860_6800u32, (1, false) => 0xf860_6800, (2, false) => 0xb8a0_6800, (0, _) => 0xbc60_6800, (1, _) => 0xfc60_6800, _ => 0x3ce0_6800 };
                self.address(T0, pc, signed(bits(i, 5, 19) as u64, 19) as i64 * 4);
                self.find(T0, size, false, user, false, pc, begin);
                self.single(op, t, vector, true, T0);
                true
            }
            5 => {
                let (u, size, load, mode) = (bits(i, 10, 5), bits(i, 30, 2), bit(i, 22), bits(i, 23, 3));
                if size == 3 || !vector && size == 1 && (!load || mode == 0) || mode > 3 { return false }
                // What these do is not defined. Let the interpreter say it.
                if !vector && (mode & 1 != 0 && n != 31 && (t == n || u == n) || load && t == u) { return false }
                let scale = if vector { 2 + size } else { 2 + (size >> 1) };
                let off = signed(bits(i, 15, 7) as u64, 7) as i64 * (1 << scale);
                let at = self.base(n, if mode == 1 { 0 } else { off });
                self.find(at, 2 << scale, !load, user, false, pc, begin);
                self.a.add(true, T0, T2, at, Sh::Lsl, 0);
                let (mut a, mut b) = (t as R, u as R);
                if !vector {
                    if load { if !kept(t) { a = T1 } if !kept(u) { b = T2 } } else { a = self.here(T1, t); b = self.here(T2, u) }
                }
                self.a.w(i & !(3 << 23 | 0x7f << 15 | 31 << 10 | 31 << 5 | 31) | 2 << 23 | (b as u32) << 10 | (T0 as u32) << 5 | a as u32);
                if !vector && load { self.put(t, a); self.put(u, b) }
                if mode & 1 != 0 { self.back(n, off) }
                true
            }
            7 => {
                let (size, op) = (bits(i, 30, 2), bits(i, 22, 2));
                let scale = if vector { size | (op & 2) << 1 } else { size };
                if scale > 4 { return false }
                let bytes = 1u32 << scale;
                let short = signed(bits(i, 12, 9) as u64, 9) as i64;
                // A hint to load ahead.
                let hint = !vector && size == 3 && op == 2;
                // As above.
                if !vector && !bit(i, 24) && !bit(i, 21) && bit(i, 10) && t == n && n != 31 { return false }
                let mut user = user;
                let (at, back) = if bit(i, 24) {
                    if hint { return true }
                    (self.base(n, (bits(i, 10, 12) << scale) as i64), None)
                } else if !bit(i, 21) { match bits(i, 10, 2) {
                    0 if hint => return true,
                    _ if hint => return false,
                    1 => (self.base(n, 0), Some(short)),
                    3 => (self.base(n, short), Some(short)),
                    2 if vector => return false,
                    // `ldtr` and `sttr` have the rights of EL0.
                    2 => { user = true; (self.base(n, short), None) }
                    _ => (self.base(n, short), None),
                } } else { match bits(i, 10, 2) {
                    2 if bit(i, 14) => {
                        if hint { return true }
                        let b = if n == 31 { SP } else { self.here(T0, n) };
                        let m = self.here(T1, bits(i, 16, 5));
                        // add x15, b, m, extended and shifted
                        self.a.w(0x8b20_0000 | (m as u32) << 16 | bits(i, 13, 3) << 13 | if bit(i, 12) { scale } else { 0 } << 10 | (b as u32) << 5 | T0 as u32);
                        // Register 31 is the stack pointer as the first one here, as it is there.
                        (T0, None)
                    }
                    0 if !vector => return self.atomic(i, pc, begin),
                    _ => return false,
                } };
                if !vector && op == 3 && size > 1 { return false }
                let load = op & if vector { 1 } else { 3 } != 0;
                self.find(at, bytes, !load, user, false, pc, begin);
                self.single(0x3820_6800 | size << 30 | (vector as u32) << 26 | op << 22, t, vector, load, at);
                if let Some(by) = back { self.back(n, by) }
                true
            }
            _ => false,
        }
    }
    /// One register, at `T2` + `at`.
    fn single(&mut self, op: u32, t: u32, vector: bool, load: bool, at: R) {
        let r = if vector || kept(t) { t as R } else { if !load { self.load(T1, slot(t)) } T1 };
        self.a.w(op | (at as u32) << 16 | (T2 as u32) << 5 | r as u32);
        if load && !vector { self.put(t, r) }
    }
    /// An instruction with a base register, and the address in `T0` for that. It has up to two other registers.
    fn at_place(&mut self, i: u32, s: u32, t: u32, s_written: bool, t_read: bool, t_written: bool) -> bool {
        let (a, b) = (self.here(T1, s), if kept(t) { t as R } else { T2 });
        if t_read && !kept(t) { self.load(T2, slot(t)) }
        self.a.w(i & !(31 << 16 | 31 << 5 | 31) | (a as u32) << 16 | (T0 as u32) << 5 | b as u32);
        if s_written { self.put(s, a) }
        if t_written { self.put(t, b) }
        true
    }
    /// `ldxr` remembers what it read, and `stxr` stores if that is still there.
    fn exclusive(&mut self, i: u32, pc: u64, begin: usize) {
        let (t, n, s, size, load) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bits(i, 30, 2), bit(i, 22));
        let known = |k: usize| field(offset_of!(Cpu, exclusive) + 8 * k);
        let at = self.base(n, 0);
        self.find(at, 1 << size, !load, self.user, true, pc, begin);
        if load {
            self.store(at, known(0));
            self.a.add(true, T0, T2, at, Sh::Lsl, 0);
            if bit(i, 15) { self.a.w(0x08df_fc00 | size << 30 | (T0 as u32) << 5 | T1 as u32) } else { self.a.mem_i(true, size, T1, T0, 0); }
            self.store(T1, known(1));
            if kept(t) { self.a.mov(true, t as R, T1) } else { self.store(T1, slot(t)) }
            return
        }
        self.load(T1, known(0));
        self.a.eor(true, T1, T1, at, Sh::Lsl, 0);
        let other = self.a.cbnz(true, T1);
        self.a.add(true, T0, T2, at, Sh::Lsl, 0);
        self.load(T1, known(1));
        let v = self.here(T2, t);
        self.a.casal(size, T1, v, T0);
        self.load(T2, known(1));
        self.a.eor(true, T1, T1, T2, Sh::Lsl, 0);
        self.a.fix(other);
        // 1 if there is a difference. The flags are those of the guest, so it has to be done without them.
        self.a.sub(true, T2, ZR, T1, Sh::Lsl, 0);
        self.a.orr(true, T1, T1, T2, Sh::Lsl, 0);
        self.a.lsr_i(true, T1, T1, 63);
        if kept(s) { self.a.mov(true, s as R, T1) } else { self.store(T1, slot(s)) }
        self.a.movz(T1, 1, 0);
        self.store(T1, known(0))
    }
    fn atomic(&mut self, i: u32, pc: u64, begin: usize) -> bool {
        let (t, n, s, size, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), 1 << bits(i, 30, 2), bits(i, 12, 4));
        let ldapr = op == 12 && s == 31 && bits(i, 22, 2) == 2;
        if op > 8 && !ldapr { return false }
        let at = self.base(n, 0);
        self.find(at, size, !ldapr, self.user, true, pc, begin);
        self.a.add(true, T0, T2, at, Sh::Lsl, 0);
        self.at_place(i, s, t, false, false, true)
    }

    fn system(&mut self, i: u32, pc: u64, begin: usize, s: &Mode) -> bool {
        let (read, op0, op1, crn, crm, op2, t) = (bit(i, 21), bits(i, 19, 2), bits(i, 16, 3), bits(i, 12, 4), bits(i, 8, 4), bits(i, 5, 3), bits(i, 0, 5));
        let user = self.user;
        if bits(i, 22, 2) != 0 { return false }
        match op0 {
            0 if read || t != 31 => false,
            0 => match (crn, op1) {
                (2, 3) => (crm, op2) != (0, 3),
                // Barriers. Devices see the order of what is written.
                (3, 3) if matches!(op2, 4 | 5) => {
                    self.a.dmb_ish();
                    // `dsb` waits until other processors have forgotten what this one has changed.
                    if op2 == 4 && s.many {
                        self.load(T0, field(offset_of!(Cpu, owes)));
                        let f = self.a.cbnz(true, T0);
                        self.later(f, Cold::Site(Site::Interpret { pc }))
                    }
                    true
                }
                (3, 3) => op2 == 6,
                (4, 3) if !user && op2 == 6 => {
                    self.load(T0, field(offset_of!(Cpu, daif)));
                    if !self.a.logic_i(true, 1, T0, T0, (crm as u64) << 6) { return false }
                    self.store(T0, field(offset_of!(Cpu, daif)));
                    true
                }
                (4, 3) if !user && op2 == 7 => {
                    self.load(T0, field(offset_of!(Cpu, daif)));
                    if !self.a.logic_i(true, 0, T0, T0, !((crm as u64) << 6)) { return false }
                    self.unmasked(pc);
                    true
                }
                _ => false,
            },
            1 if !read => match (op1, crn, crm, op2) {
                (3, 7, 4, 1) if s.zero => {
                    let r = self.here(T0, t);
                    self.a.logic_i(true, 0, T0, r, !63);
                    self.find(T0, 1, true, user, false, pc, begin);
                    self.a.add(true, T0, T2, T0, Sh::Lsl, 0);
                    for k in 0..4 { self.a.pair(false, 2, ZR, ZR, T0, 16 * k) }
                    true
                }
                // Caches of data.
                (3, 7, 10..=14, 1) => !user || s.caches,
                (0, 7, 6 | 10 | 14, 1 | 2) => !user,
                _ => false,
            },
            1 => false,
            _ => {
                let k = sys::key(op0, op1, crn, crm, op2);
                // What is a field of the processor's state.
                let (at, by_user) = match k {
                    sys::TPIDR_EL0 => (offset_of!(Cpu, thread), true),
                    sys::TPIDRRO_EL0 => (offset_of!(Cpu, thread) + 8, read),
                    sys::TPIDR_EL1 => (offset_of!(Cpu, kernel_thread), false),
                    sys::SP_EL0 => (offset_of!(Cpu, sp_el0), false),
                    sys::ELR => (offset_of!(Cpu, elr), false),
                    sys::SPSR => (offset_of!(Cpu, spsr), false),
                    sys::DAIF => (offset_of!(Cpu, daif), false),
                    sys::ESR => (offset_of!(Cpu, esr), false),
                    sys::FAR => (offset_of!(Cpu, far), false),
                    sys::TTBR0 if read => (offset_of!(Cpu, sys) + offset_of!(Sys, ttbr), false),
                    sys::TTBR1 if read => (offset_of!(Cpu, sys) + offset_of!(Sys, ttbr) + 8, false),
                    sys::NZCV | sys::FPSR | sys::FPCR => {
                        if k != sys::NZCV && !s.fp { return false }
                        let r = if kept(t) { t as R } else { T0 };
                        if read { self.a.w(i & !31 | r as u32); self.put(t, r) }
                        else {
                            let r = self.here(T0, t);
                            if k == sys::FPCR { self.a.logic_i(true, 0, T0, r, 0x7c0_0000); self.a.w(i & !31 | T0 as u32) } else { self.a.w(i & !31 | r as u32) }
                        }
                        return true
                    }
                    sys::CNTVCT if read && (!user || s.counter) => {
                        let r = if kept(t) { t as R } else { T0 };
                        self.a.w(0xd503_3fdf);
                        self.a.w(i & !31 | r as u32);
                        self.put(t, r);
                        return true
                    }
                    sys::CTR if read && (!user || s.cache_type) => { let r = if kept(t) { t as R } else { T0 }; if t != 31 { self.a.imm(r, sys::CTR_VALUE) } self.put(t, r); return true }
                    sys::DCZID if read => { let r = if kept(t) { t as R } else { T0 }; if t != 31 { self.a.imm(r, 4) } self.put(t, r); return true }
                    _ => return false,
                };
                if user && !by_user { return false }
                if read { let r = if kept(t) { t as R } else { T0 }; self.load(r, field(at)); self.put(t, r) }
                else if k == sys::DAIF {
                    let r = self.here(T0, t);
                    self.a.logic_i(true, 0, T0, r, 0x3c0);
                    self.unmasked(pc)
                } else { let r = self.here(T0, t); self.store(r, field(at)) }
                true
            }
        }
    }
    /// `T0` is what is masked now. An interrupt may have waited for that.
    fn unmasked(&mut self, pc: u64) {
        self.store(T0, field(offset_of!(Cpu, daif)));
        self.load(T0, field(offset_of!(Cpu, waiting)));
        let f = self.a.cbnz(true, T0);
        self.later(f, Cold::Site(Site::Again { pc: pc.wrapping_add(4) }))
    }

    /// An instruction that is copied, with other registers for those that are in memory. False: there are too many.
    fn copy(&mut self, mut i: u32, f: Fields) -> bool {
        let has = |i: u32, r: R| f.iter().any(|f| bits(i, f.0, 5) == r as u32);
        let other = if has(i, BASE) { match [T0, T1, T2].into_iter().find(|t| !has(i, *t)) { Some(t) => t, None => return false } } else { BASE };
        let of = |r: u32| if r == BASE as u32 { other } else { r as R };
        for &(at, read, _) in f {
            let r = bits(i, at, 5);
            if read && !kept(r) { self.load(of(r), slot(r)) }
        }
        let old = i;
        for &(at, ..) in f { if bits(i, at, 5) == BASE as u32 { i = i & !(31 << at) | (other as u32) << at } }
        self.a.w(i);
        for &(at, _, write) in f { if write { let r = bits(old, at, 5); self.put(r, of(r)) } }
        true
    }
}

/// What else the translation depends on.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Mode { pub fp: bool, pub counter: bool, pub zero: bool, pub caches: bool, pub cache_type: bool, pub many: bool }

const MOST: usize = 96;

pub trait Source {
    /// The instruction at an address, if it can be read. For a program that is only the place in its page.
    fn read(&mut self, at: u64) -> Option<u32>;
    /// Whether the guest's processor has this instruction, which works with registers only.
    fn exists(&mut self, i: u32) -> bool;
    /// This computer could not run what was made of it.
    fn absent(&self, i: u32) -> bool;
}

/// `pc`: where it begins. `place`, `exit`: where the code will be, and the way out. `misses`: the ways out for addresses that are not in the table, of the
/// kernel and of programs, to read and to write.
pub fn make(from: &mut impl Source, pc: u64, user: bool, mode: Mode, place: usize, exit: usize, misses: [usize; 4], sites: &mut Vec<Site>) -> Made {
    let mut m = Maker { a: Asm::default(), sites, place, exit, user, cold: vec![] };
    let mut marks = vec![];
    // Every loop comes by the beginning of some block.
    m.load(T0, field(offset_of!(Cpu, pending)));
    let f = m.a.cbnz(true, T0);
    m.later(f, Cold::Site(Site::Again { pc }));
    let mut at = pc;
    loop {
        // In a program the next page can be anywhere.
        let i = if user && at >> 12 != 0 || marks.len() == MOST { None } else { from.read(at) };
        let Some(i) = i else { m.edge(at, 0); break };
        let begin = m.a.here();
        marks.push(begin as u32);
        let to = |k, n| at.wrapping_add(signed(bits(i, k, n) as u64, n) << 2);
        let class = bits(i, 25, 4);
        let vector = bits(i, 25, 3) == 7 || class & 5 == 4 && bit(i, 26);
        let known = match class {
            _ if vector && !mode.fp || from.absent(i) => false,
            8 | 9 if bits(i, 24, 2) == 0 => {
                let d = bits(i, 0, 5);
                let v = signed((bits(i, 5, 19) << 2 | bits(i, 29, 2)) as u64, 21) as i64;
                let r = if kept(d) { d as R } else { T0 };
                if d != 31 { if bit(i, 31) { m.address(r, at & !4095, v << 12) } else { m.address(r, at, v) } }
                m.put(d, r);
                true
            }
            4 | 6 | 12 | 14 => m.memory(i, at, begin),
            10 | 11 => match i >> 24 {
                0x14..=0x17 => { m.edge(to(0, 26), 0); break }
                0x94..=0x97 => { m.address(30, at, 4); m.edge(to(0, 26), 0); break }
                0x34 | 0x35 | 0xb4 | 0xb5 => {
                    let r = m.here(T0, bits(i, 0, 5));
                    m.a.w(i & !(0x7ffff << 5 | 31) | r as u32);
                    let f = Fix(m.a.here() - 1);
                    m.later(f, Cold::Edge(to(5, 19)));
                    true
                }
                0x36 | 0x37 | 0xb6 | 0xb7 => {
                    let r = m.here(T0, bits(i, 0, 5));
                    m.a.w(i & !(0x3fff << 5 | 31) | r as u32);
                    let f = Fix(m.a.here() - 1);
                    m.later(f, Cold::Edge(to(5, 14)));
                    true
                }
                0x54 if !bit(i, 4) => { let f = m.a.b_cond(bits(i, 0, 4) as u8); m.later(f, Cold::Edge(to(5, 19))); true }
                0xd4 if bits(i, 21, 3) == 0 && bits(i, 0, 5) == 1 => { m.out(Site::Call { pc: at, n: bits(i, 5, 16) as u16 }); break }
                0xd5 => m.system(i, at, begin, &mode),
                0xd6 if matches!(i & 0xff_fc1f, 0x1f_0000 | 0x3f_0000 | 0x5f_0000) => {
                    m.get(T0, bits(i, 5, 5));
                    if i & 0xff_fc1f == 0x3f_0000 {
                        m.address(30, at, 4)
                    }
                    m.look(true);
                    break
                }
                0xd6 if i & 0xff_ffff == 0x9f_03e0 && !user => { m.out(Site::Return); break }
                _ => false,
            },
            _ => match fields(i) { Some(f) if matches!(class, 8 | 9) || from.exists(i) => m.copy(i, f), _ => false },
        };
        if !known {
            // What was written of it does nothing that matters.
            m.cold.retain(|c| !matches!(c.1, Cold::Address(_, Site::Memory { pc, .. }) if pc == at));
            m.a.code.truncate(begin);
            m.out(Site::Interpret { pc: at });
            break
        }
        at = at.wrapping_add(4)
    }
    for (from, what) in std::mem::take(&mut m.cold) {
        for f in &from { m.a.fix(Fix(f.0)) }
        match what {
            Cold::Site(s) => m.out(s),
            Cold::Address(r, s) => {
                let Site::Memory { at, write, user, .. } = s else { unreachable!() };
                if r != T0 { m.a.mov(true, T0, r) }
                let again = m.a.adr(T2);
                m.a.fix_to(again, at as usize - place);
                m.exit = misses[user as usize * 2 + write as usize];
                m.out(s);
                m.exit = exit
            }
            Cold::Edge(to) => { let cond = (place + from[0].0) as u32; m.edge(to, cond) }
            Cold::Look => { if user { m.load(T0, jit(ADDRESS)) } m.out(Site::Go) }
        }
    }
    // An edge to another page has put its way out to the end.
    for (from, what) in std::mem::take(&mut m.cold) {
        for f in from { m.a.fix(f) }
        assert!(matches!(what, Cold::Look));
        m.load(T0, jit(ADDRESS));
        m.out(Site::Go)
    }
    let again = m.a.here();
    m.out(Site::Again { pc });
    Made { code: m.a.code, marks, again }
}
