//! Instructions for whole numbers, branches, loads and stores.
use crate::numbers::{bit, bits, cond_holds, extend, logic_flags, shift, signed};
use crate::{sys, Cpu, Trap, R};

/// One instruction. If it does not finish, `pc` still points to it.
pub fn step(c: &mut Cpu) -> R {
    let pc = c.pc;
    if pc & 3 != 0 { return Err(Trap::Unaligned) }
    let i = c.fetch(pc)?;
    c.pc = pc.wrapping_add(4);
    let r = exec(c, i, pc);
    if r.is_err() { c.pc = pc }
    r
}

/// Whether an instruction that works with registers only is one that this processor has: the host may have more.
pub fn exists(c: &mut Cpu, i: u32) -> bool {
    let d = bits(i, 0, 5) as usize;
    let old = (c.x[d], c.v[d], c.flags, c.fpsr);
    let r = match bits(i, 25, 4) { 5 | 13 => register(c, i), 7 | 15 => crate::simd::exec(c, i), _ => Err(Trap::Undefined) };
    (c.x[d], c.v[d], c.flags, c.fpsr) = old;
    r.is_ok()
}

fn exec(c: &mut Cpu, i: u32, pc: u64) -> R {
    match bits(i, 25, 4) {
        8 | 9 => immediate(c, i, pc),
        10 | 11 => branch(c, i, pc),
        4 | 6 | 12 | 14 => memory(c, i, pc),
        5 | 13 => register(c, i),
        7 | 15 => { c.fp_allowed()?; crate::simd::exec(c, i) }
        _ => Err(Trap::Undefined),
    }
}

impl Cpu {
    /// Register 31 is zero.
    #[inline(always)]
    pub(crate) fn r(&self, n: u32) -> u64 { if n == 31 { 0 } else { self.x[n as usize] } }
    #[inline(always)]
    pub(crate) fn set(&mut self, n: u32, v: u64) { if n != 31 { self.x[n as usize] = v } }
    fn set_w(&mut self, n: u32, v: u64, wide: bool) { self.set(n, if wide { v } else { v as u32 as u64 }) }
}

/// a + b + carry, with N, Z, C and V.
fn add(a: u64, b: u64, carry: bool, wide: bool) -> (u64, u32) {
    if wide {
        let (s, c1) = a.overflowing_add(b);
        let (s, c2) = s.overflowing_add(carry as u64);
        let v = (!(a ^ b) & (a ^ s)) >> 63;
        (s, ((s >> 63) as u32) << 3 | ((s == 0) as u32) << 2 | ((c1 | c2) as u32) << 1 | v as u32)
    } else {
        let (a, b) = (a as u32, b as u32);
        let t = a as u64 + b as u64 + carry as u64;
        let s = t as u32;
        let v = (!(a ^ b) & (a ^ s)) >> 31;
        (s as u64, (s >> 31) << 3 | ((s == 0) as u32) << 2 | ((t >> 32) as u32) << 1 | v)
    }
}

/// The constant of a logical instruction. None: there is no such instruction.
pub fn mask(n: u32, immr: u32, imms: u32, wide: bool) -> Option<u64> {
    let k = n << 6 | !imms & 0x3f;
    if k < 2 || !wide && n != 0 { return None }
    let size = 1u32 << (31 - k.leading_zeros());
    let (s, r) = (imms & (size - 1), immr & (size - 1));
    if s == size - 1 { return None }
    let ones = (1u64 << (s + 1)) - 1;
    let element = if size == 64 { u64::MAX } else { (1 << size) - 1 };
    let mut v = if r == 0 { ones } else { (ones >> r | ones << (size - r)) & element };
    let mut n = size;
    while n < 64 { v |= v << n; n *= 2 }
    Some(if wide { v } else { v as u32 as u64 })
}

fn immediate(c: &mut Cpu, i: u32, pc: u64) -> R {
    let (d, n, wide) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 31));
    let a = c.r(n);
    match bits(i, 23, 3) {
        0 | 1 => {
            let v = signed((bits(i, 5, 19) << 2 | bits(i, 29, 2)) as u64, 21);
            c.set(d, if wide { (pc & !4095).wrapping_add(v << 12) } else { pc.wrapping_add(v) })
        }
        2 => {
            let b = (bits(i, 10, 12) as u64) << if bit(i, 22) { 12 } else { 0 };
            let (v, f) = if bit(i, 30) { add(c.x[n as usize], !b, true, wide) } else { add(c.x[n as usize], b, false, wide) };
            if bit(i, 29) { c.set(d, v); c.set_nzcv(f) } else { c.x[d as usize] = v }
        }
        4 => {
            let b = mask(bits(i, 22, 1), bits(i, 16, 6), bits(i, 10, 6), wide).ok_or(Trap::Undefined)?;
            match bits(i, 29, 2) {
                0 => c.x[d as usize] = a & b,
                1 => c.x[d as usize] = if wide { a | b } else { (a | b) as u32 as u64 },
                2 => c.x[d as usize] = if wide { a ^ b } else { (a ^ b) as u32 as u64 },
                _ => { c.set(d, a & b); c.set_nzcv(logic_flags(a & b, wide)) }
            }
        }
        5 => {
            let s = 16 * bits(i, 21, 2);
            if !wide && s > 16 { return Err(Trap::Undefined) }
            let v = (bits(i, 5, 16) as u64) << s;
            match bits(i, 29, 2) {
                0 => c.set_w(d, !v, wide),
                2 => c.set(d, v),
                3 => { let old = c.r(d); c.set_w(d, old & !(0xffff << s) | v, wide) }
                _ => return Err(Trap::Undefined),
            }
        }
        6 => {
            let (r, s) = (bits(i, 16, 6), bits(i, 10, 6));
            if bit(i, 22) != wide || !wide && (r | s) > 31 { return Err(Trap::Undefined) }
            let size = if wide { 64 } else { 32 };
            let ones = |n: u32| if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
            // Where the field goes, and how long it is.
            let (v, to, len) = if s >= r { (a >> r & ones(s - r + 1), 0, s - r + 1) } else { ((a & ones(s + 1)) << (size - r), size - r, s + 1) };
            let field = ones(len) << to;
            let v = match bits(i, 29, 2) {
                0 => signed(v, to + len),
                1 => c.r(d) & !field | v,
                2 => v,
                _ => return Err(Trap::Undefined),
            };
            c.set_w(d, v, wide)
        }
        7 => {
            let (m, s) = (c.r(bits(i, 16, 5)), bits(i, 10, 6));
            if bits(i, 29, 2) != 0 || bit(i, 21) || bit(i, 22) != wide || !wide && s > 31 { return Err(Trap::Undefined) }
            c.set(d, if wide { ((a as u128) << 64 | m as u128) >> s } else { (a << 32 | m as u32 as u64) as u128 >> s & 0xffff_ffff } as u64)
        }
        _ => return Err(Trap::Undefined),
    }
    Ok(())
}

fn branch(c: &mut Cpu, i: u32, pc: u64) -> R {
    let to = |at, n| pc.wrapping_add(signed(bits(i, at, n) as u64, n) << 2);
    match i >> 24 {
        0x14..=0x17 => c.pc = pc.wrapping_add(signed((i & 0x3ff_ffff) as u64, 26) << 2),
        0x94..=0x97 => { c.x[30] = pc.wrapping_add(4); c.pc = pc.wrapping_add(signed((i & 0x3ff_ffff) as u64, 26) << 2) }
        0x34 | 0x35 | 0xb4 | 0xb5 => {
            let v = c.r(bits(i, 0, 5));
            if (if bit(i, 31) { v == 0 } else { v as u32 == 0 }) != bit(i, 24) { c.pc = to(5, 19) }
        }
        0x36 | 0x37 | 0xb6 | 0xb7 => {
            let n = bits(i, 31, 1) << 5 | bits(i, 19, 5);
            if (c.r(bits(i, 0, 5)) >> n & 1 != 0) == bit(i, 24) { c.pc = to(5, 14) }
        }
        0x54 if !bit(i, 4) => if cond_holds(bits(i, 0, 4), c.nzcv()) { c.pc = to(5, 19) },
        0xd4 => {
            let n = bits(i, 5, 16) as u16;
            return Err(match (bits(i, 21, 3), bits(i, 0, 5)) {
                (0, 1) => Trap::Svc(n),
                (0, 2) if c.el == 1 => Trap::Hvc(n),
                (0, 3) if c.el == 1 => Trap::Smc(n),
                (1, 0) => Trap::Brk(n),
                _ => Trap::Undefined,
            })
        }
        0xd5 => return sys::exec(c, i),
        0xd6 if i & 0xff_fc1f == 0x1f_0000 => { let v = c.r(bits(i, 5, 5)); c.pc = v }
        0xd6 if i & 0xff_fc1f == 0x3f_0000 => { let v = c.r(bits(i, 5, 5)); c.x[30] = pc.wrapping_add(4); c.pc = v }
        0xd6 if i & 0xff_fc1f == 0x5f_0000 => { let v = c.r(bits(i, 5, 5)); c.pc = v }
        0xd6 if i & 0xff_ffff == 0x9f_03e0 && c.el == 1 => c.exception_return(),
        _ => return Err(Trap::Undefined),
    }
    Ok(())
}


fn register(c: &mut Cpu, i: u32) -> R {
    let (d, n, m, wide) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 31));
    let cut = |v: u64| if wide { v } else { v as u32 as u64 };
    let (a, b) = (cut(c.r(n)), cut(c.r(m)));
    match bits(i, 24, 5) {
        0b01010 => {
            let s = bits(i, 10, 6);
            if !wide && s > 31 { return Err(Trap::Undefined) }
            let b = shift(b, bits(i, 22, 2), s, wide);
            let b = if bit(i, 21) { cut(!b) } else { b };
            let v = match bits(i, 29, 2) { 1 => a | b, 2 => a ^ b, _ => a & b };
            c.set(d, v);
            if bits(i, 29, 2) == 3 { c.set_nzcv(logic_flags(v, wide)) }
        }
        0b01011 => {
            let extended = bit(i, 21);
            let s = bits(i, 10, 6);
            let (a, b) = if extended {
                if s & 7 > 4 || bits(i, 22, 2) != 0 { return Err(Trap::Undefined) }
                (c.x[n as usize], extend(c.r(m), s >> 3, s & 7))
            } else {
                if bits(i, 22, 2) == 3 || !wide && s > 31 { return Err(Trap::Undefined) }
                (a, shift(b, bits(i, 22, 2), s, wide))
            };
            let (v, f) = if bit(i, 30) { add(a, !b, true, wide) } else { add(a, b, false, wide) };
            if bit(i, 29) { c.set_nzcv(f); c.set(d, v) } else if extended { c.x[d as usize] = v } else { c.set(d, v) }
        }
        0b11010 => match bits(i, 21, 3) {
            0 if bits(i, 10, 6) == 0 => {
                let carry = c.nzcv() & 2 != 0;
                let (v, f) = add(a, if bit(i, 30) { !b } else { b }, carry, wide);
                c.set(d, v);
                if bit(i, 29) { c.set_nzcv(f) }
            }
            2 if bit(i, 29) && !bit(i, 10) && !bit(i, 4) => {
                let f = if cond_holds(bits(i, 12, 4), c.nzcv()) {
                    let b = if bit(i, 11) { m as u64 } else { b };
                    if bit(i, 30) { add(a, !b, true, wide).1 } else { add(a, b, false, wide).1 }
                } else { bits(i, 0, 4) };
                c.set_nzcv(f)
            }
            4 if !bit(i, 11) && !bit(i, 29) => {
                let v = if cond_holds(bits(i, 12, 4), c.nzcv()) { a } else {
                    match (bit(i, 30), bit(i, 10)) { (false, false) => b, (false, true) => b.wrapping_add(1), (true, false) => !b, _ => b.wrapping_neg() }
                };
                c.set(d, cut(v))
            }
            6 if !bit(i, 29) => {
                let op = bits(i, 10, 6);
                let v = if bit(i, 30) {
                    if m != 0 { return Err(Trap::Undefined) }
                    match (op, wide) {
                        (0, true) => a.reverse_bits(),
                        (0, _) => (a as u32).reverse_bits() as u64,
                        (1, _) => (a & 0xff00_ff00_ff00_ff00) >> 8 | (a & 0x00ff_00ff_00ff_00ff) << 8,
                        (2, true) => a.swap_bytes().rotate_left(32),
                        (2, _) => (a as u32).swap_bytes() as u64,
                        (3, true) => a.swap_bytes(),
                        (4, true) => a.leading_zeros() as u64,
                        (4, _) => (a as u32).leading_zeros() as u64,
                        (5, true) => ((a ^ (a as i64 >> 63) as u64).leading_zeros() - 1) as u64,
                        (5, _) => { let a = a as u32; ((a ^ (a as i32 >> 31) as u32).leading_zeros() - 1) as u64 }
                        _ => return Err(Trap::Undefined),
                    }
                } else {
                    let k = if wide { b & 63 } else { b & 31 } as u32;
                    match op {
                        2 => a.checked_div(b).unwrap_or(0),
                        3 if wide => (a as i64).checked_div(b as i64).map_or(if b == 0 { 0 } else { a }, |v| v as u64),
                        3 => (a as i32).checked_div(b as i32).map_or(if b == 0 { 0 } else { a as u32 }, |v| v as u32) as u64,
                        8..=11 => shift(a, op - 8, k, wide),
                        16..=23 => {
                            if wide != (op & 3 == 3) { return Err(Trap::Undefined) }
                            crc(a as u32, c.r(m), 1 << (op & 3), op & 4 != 0) as u64
                        }
                        _ => return Err(Trap::Undefined),
                    }
                };
                c.set(d, v)
            }
            _ => return Err(Trap::Undefined),
        },
        0b11011 if bits(i, 29, 2) == 0 => {
            let t = c.r(bits(i, 10, 5));
            let (sub, op) = (bit(i, 15), bits(i, 21, 3));
            let sum = |p: u64| if sub { t.wrapping_sub(p) } else { t.wrapping_add(p) };
            let (x, y) = (c.r(n), c.r(m));
            let v = match op {
                0 => cut(sum(x.wrapping_mul(y))),
                1 if wide => sum((x as i32 as i64 * y as i32 as i64) as u64),
                5 if wide => sum(x as u32 as u64 * y as u32 as u64),
                2 if wide && !sub => ((x as i64 as i128 * y as i64 as i128) >> 64) as u64,
                6 if wide && !sub => ((x as u128 * y as u128) >> 64) as u64,
                _ => return Err(Trap::Undefined),
            };
            c.set(d, v)
        }
        _ => return Err(Trap::Undefined),
    }
    Ok(())
}

fn crc(mut v: u32, data: u64, n: u32, castagnoli: bool) -> u32 {
    let p = if castagnoli { 0x82f6_3b78 } else { 0xedb8_8320u32 };
    for k in 0..n {
        v ^= (data >> (8 * k)) as u8 as u32;
        for _ in 0..8 { v = v >> 1 ^ p & (v & 1).wrapping_neg() }
    }
    v
}

fn memory(c: &mut Cpu, i: u32, pc: u64) -> R {
    let (t, n, vector) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 26));
    if vector { c.fp_allowed()? }
    match bits(i, 27, 3) {
        1 if !vector => exclusive(c, i),
        1 => structures(c, i),
        3 if !bit(i, 24) => {
            let at = pc.wrapping_add(signed(bits(i, 5, 19) as u64, 19) << 2);
            match (bits(i, 30, 2), vector) {
                (0, false) => { let v = c.load(at, 4, false)?; c.set(t, v) }
                (1, false) => { let v = c.load(at, 8, false)?; c.set(t, v) }
                (2, false) => { let v = c.load(at, 4, false)?; c.set(t, signed(v, 32)) }
                (_, false) => {}
                (3, true) => return Err(Trap::Undefined),
                (s, true) => { let v = c.load_v(at, 4 << s)?; c.v[t as usize] = v }
            }
            Ok(())
        }
        5 => pair(c, i),
        7 => {
            let (size, op) = (bits(i, 30, 2), bits(i, 22, 2));
            let scale = if vector { size | (op & 2) << 1 } else { size };
            if scale > 4 { return Err(Trap::Undefined) }
            let base = c.x[n as usize];
            let short = signed(bits(i, 12, 9) as u64, 9);
            let (at, back) = if bit(i, 24) { (base.wrapping_add((bits(i, 10, 12) as u64) << scale), None) }
            else if !bit(i, 21) { match bits(i, 10, 2) {
                1 => (base, Some(base.wrapping_add(short))),
                3 => (base.wrapping_add(short), Some(base.wrapping_add(short))),
                2 if vector => return Err(Trap::Undefined),
                _ => (base.wrapping_add(short), None),
            } } else { match bits(i, 10, 2) {
                2 if bit(i, 14) => (base.wrapping_add(extend(c.r(bits(i, 16, 5)), bits(i, 13, 3), if bit(i, 12) { scale } else { 0 })), None),
                0 if !vector => return atomic(c, i),
                _ => return Err(Trap::Undefined),
            } };
            // `ldtr` and `sttr` have the rights of EL0.
            let user = !bit(i, 24) && !bit(i, 21) && bits(i, 10, 2) == 2;
            let bytes = 1 << scale;
            if vector {
                if op & 1 == 0 { let v = c.v[t as usize]; c.store_v(at, bytes, v)? } else { let v = c.load_v(at, bytes)?; c.v[t as usize] = v }
            } else { match op {
                0 => { let v = c.r(t); c.store(at, bytes, v, user)? }
                1 => { let v = c.load(at, bytes, user)?; c.set(t, v) }
                // A hint to load ahead.
                2 if size == 3 => return Ok(()),
                2 => { let v = c.load(at, bytes, user)?; c.set(t, signed(v, 8 * bytes as u32)) }
                _ if size < 2 => { let v = c.load(at, bytes, user)?; c.set(t, signed(v, 8 * bytes as u32) as u32 as u64) }
                _ => return Err(Trap::Undefined),
            } }
            if let Some(b) = back { c.x[n as usize] = b }
            Ok(())
        }
        _ => Err(Trap::Undefined),
    }
}

fn pair(c: &mut Cpu, i: u32) -> R {
    let (t, n, u, vector, size) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 10, 5), bit(i, 26), bits(i, 30, 2));
    let (load, mode) = (bit(i, 22), bits(i, 23, 3));
    if size == 3 || !vector && size == 1 && (!load || mode == 0) || mode > 3 { return Err(Trap::Undefined) }
    let scale = if vector { 2 + size } else { 2 + (size >> 1) };
    let bytes = 1usize << scale;
    let off = signed(bits(i, 15, 7) as u64, 7) << scale;
    let base = c.x[n as usize];
    let at = if mode == 1 { base } else { base.wrapping_add(off) };
    let next = at.wrapping_add(bytes as u64);
    match (vector, load) {
        (true, true) => { let (a, b) = (c.load_v(at, bytes)?, c.load_v(next, bytes)?); c.v[t as usize] = a; c.v[u as usize] = b }
        (true, false) => { let (a, b) = (c.v[t as usize], c.v[u as usize]); c.check(at, 2 * bytes, true)?; c.store_v(at, bytes, a)?; c.store_v(next, bytes, b)? }
        (false, true) => {
            let (a, b) = (c.load(at, bytes, false)?, c.load(next, bytes, false)?);
            let sign = |v| if size == 1 { signed(v, 32) } else { v };
            c.set(t, sign(a));
            c.set(u, sign(b))
        }
        (false, false) => { let (a, b) = (c.r(t), c.r(u)); c.check(at, 2 * bytes, true)?; c.store(at, bytes, a, false)?; c.store(next, bytes, b, false)? }
    }
    if mode & 1 != 0 { c.x[n as usize] = base.wrapping_add(off) }
    Ok(())
}

fn exclusive(c: &mut Cpu, i: u32) -> R {
    let (t, n, u, s) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 10, 5), bits(i, 16, 5));
    if !(i >> 24 & 0x3f == 8) { return Err(Trap::Undefined) }
    let (size, at) = (bits(i, 30, 2), c.x[n as usize]);
    let bytes = 1usize << size;
    let aligned = |n: usize, write| if at % n as u64 != 0 { Err(Trap::Data(at, 0x21 | (write as u32) << 6)) } else { Ok(()) };
    match bits(i, 21, 3) {
        // A store without its load does not get as far as the memory.
        0 | 1 if (bits(i, 21, 3) == 0 || size >= 2) && c.exclusive[0] != at => { c.exclusive[0] = 1; c.set(s, 1) }
        // stxr, stlxr
        0 => {
            aligned(bytes, true)?;
            let v = c.r(t);
            let mut done = false;
            c.check(at, bytes, true)?;
            if c.exclusive[0] == at { done = c.compare_swap(at, bytes, c.exclusive[1], v)? }
            c.exclusive[0] = 1;
            c.set(s, !done as u64)
        }
        // ldxr, ldaxr
        2 => { aligned(bytes, false)?; let v = c.load(at, bytes, false)?; c.exclusive = [at, v, 0]; c.set(t, v) }
        // stxp, stlxp
        1 if size >= 2 => {
            aligned(2 * bytes, true)?;
            c.check(at, 2 * bytes, true)?;
            let (a, b) = (c.r(t), c.r(u));
            let mut done = false;
            if c.exclusive[0] == at {
                let old = (c.load(at, bytes, false)?, c.load(at + bytes as u64, bytes, false)?);
                done = old == (c.exclusive[1], c.exclusive[2]);
                if done { c.store(at, bytes, a, false)?; c.store(at + bytes as u64, bytes, b, false)? }
            }
            c.exclusive[0] = 1;
            c.set(s, !done as u64)
        }
        3 if size >= 2 => {
            aligned(2 * bytes, false)?;
            let (a, b) = (c.load(at, bytes, false)?, c.load(at + bytes as u64, bytes, false)?);
            c.exclusive = [at, a, b];
            c.set(t, a);
            c.set(u, b)
        }
        // casp
        1 | 3 if u == 31 && s & 1 == 0 && t & 1 == 0 => {
            let bytes = 4usize << (size & 1);
            aligned(2 * bytes, true)?;
            c.check(at, 2 * bytes, true)?;
            let (a, b) = (c.load(at, bytes, false)?, c.load(at + bytes as u64, bytes, false)?);
            let cut = |v: u64| if bytes == 4 { v as u32 as u64 } else { v };
            if (a, b) == (cut(c.r(s)), cut(c.r(s + 1))) {
                let (x, y) = (c.r(t), c.r(t + 1));
                c.store(at, bytes, x, false)?;
                c.store(at + bytes as u64, bytes, y, false)?
            }
            c.set(s, a);
            c.set(s + 1, b)
        }
        // stlr, ldar
        4 => { aligned(bytes, true)?; let v = c.r(t); c.store(at, bytes, v, false)? }
        6 => { aligned(bytes, false)?; let v = c.load(at, bytes, false)?; c.set(t, v) }
        // cas
        5 | 7 if u == 31 => {
            aligned(bytes, true)?;
            c.check(at, bytes, true)?;
            let old = c.load(at, bytes, false)?;
            let want = if bytes == 8 { c.r(s) } else { c.r(s) & ((1 << (8 * bytes)) - 1) };
            if old == want { let v = c.r(t); c.store(at, bytes, v, false)? }
            c.set(s, old)
        }
        _ => return Err(Trap::Undefined),
    }
    Ok(())
}

fn atomic(c: &mut Cpu, i: u32) -> R {
    let (t, n, s, size) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bits(i, 30, 2));
    let (at, bytes) = (c.x[n as usize], 1usize << size);
    let op = bits(i, 12, 4);
    // ldapr
    if op == 12 && s == 31 && bits(i, 22, 2) == 2 { let v = c.load(at, bytes, false)?; c.set(t, v); return Ok(()) }
    if op > 8 { return Err(Trap::Undefined) }
    if at % bytes as u64 != 0 { return Err(Trap::Data(at, 0x61)) }
    c.check(at, bytes, true)?;
    let old = c.load(at, bytes, false)?;
    let n = 8 * bytes as u32;
    let b = c.r(s) << (64 - n) >> (64 - n);
    let (x, y) = (signed(old, n) as i64, signed(b, n) as i64);
    let new = match op {
        0 => old.wrapping_add(b), 1 => old & !b, 2 => old ^ b, 3 => old | b,
        4 => x.max(y) as u64, 5 => x.min(y) as u64, 6 => old.max(b), 7 => old.min(b), _ => b,
    };
    c.store(at, bytes, new, false)?;
    c.set(t, old);
    Ok(())
}

/// `ld1` to `ld4`, `st1` to `st4`, with whole registers, one element or one for all.
fn structures(c: &mut Cpu, i: u32) -> R {
    let (t, n, load, post) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 22), bit(i, 23));
    let (q, m) = (bit(i, 30), bits(i, 16, 5));
    if bit(i, 31) || !post && m != 0 { return Err(Trap::Undefined) }
    let base = c.x[n as usize];
    let mut at = base;
    let put = |v: &mut u128, k: u32, bytes: u32, x: u64| { let s = 8 * bytes * k; *v = *v & !((u128::MAX >> (128 - 8 * bytes)) << s) | (x as u128) << s };
    let get = |v: u128, k: u32, bytes: u32| (v >> (8 * bytes * k)) as u64 & (u64::MAX >> (64 - 8 * bytes));
    if !bit(i, 24) {
        if bit(i, 21) { return Err(Trap::Undefined) }
        let (rounds, each) = match bits(i, 12, 4) { 0 => (1, 4), 2 => (4, 1), 4 => (1, 3), 6 => (3, 1), 7 => (1, 1), 8 => (1, 2), 10 => (2, 1), _ => return Err(Trap::Undefined) };
        let bytes = 1u32 << bits(i, 10, 2);
        if bytes == 8 && !q && each > 1 { return Err(Trap::Undefined) }
        let count = if q { 16 } else { 8 } / bytes;
        c.check(at, (rounds * each * count * bytes) as usize, !load)?;
        for r in 0..rounds { for e in 0..count { for k in 0..each {
            let v = ((t + r + k) % 32) as usize;
            if load {
                let x = c.load(at, bytes as usize, false)?;
                if e == 0 { c.v[v] = 0 }
                put(&mut c.v[v], e, bytes, x)
            } else { let x = get(c.v[v], e, bytes); c.store(at, bytes as usize, x, false)? }
            at += bytes as u64
        } } }
    } else {
        let each = (bits(i, 13, 1) << 1 | bits(i, 21, 1)) + 1;
        let (scale, s, size) = (bits(i, 14, 2), bits(i, 12, 1), bits(i, 10, 2));
        let index = (q as u32) << 3 | s << 2 | size;
        let (bytes, index, all) = match scale {
            0 => (1, index, false),
            1 if size & 1 == 0 => (2, index >> 1, false),
            2 if size == 0 => (4, index >> 2, false),
            2 if size == 1 && s == 0 => (8, index >> 3, false),
            3 if load && s == 0 => (1 << size, 0, true),
            _ => return Err(Trap::Undefined),
        };
        c.check(at, (each * bytes) as usize, !load)?;
        for k in 0..each {
            let v = ((t + k) % 32) as usize;
            if load {
                let x = c.load(at, bytes as usize, false)?;
                if all { c.v[v] = 0; for e in 0..if q { 16 } else { 8 } / bytes { put(&mut c.v[v], e, bytes, x) } }
                else { put(&mut c.v[v], index, bytes, x) }
            } else { let x = get(c.v[v], index, bytes); c.store(at, bytes as usize, x, false)? }
            at += bytes as u64
        }
    }
    if post { c.x[n as usize] = base.wrapping_add(if m == 31 { at - base } else { c.r(m) }) }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers at the edges of 32 and 64 bits.
    const EDGES: [u64; 12] = [0, 1, 2, 0x7fff_ffff, 0x8000_0000, 0xffff_fffe, 0xffff_ffff, 1 << 32, i64::MAX as u64, 1 << 63, u64::MAX - 1, u64::MAX];

    #[test]
    fn sums_and_their_flags() {
        for a in EDGES { for b in EDGES { for carry in [false, true] { for wide in [false, true] {
            let n = if wide { 64 } else { 32 };
            let low = |v: u64| if wide { v } else { v as u32 as u64 };
            let signed = |v: u64| if wide { v as i64 as i128 } else { v as i32 as i128 };
            let exact = low(a) as u128 + low(b) as u128 + carry as u128;
            let as_signed = signed(a) + signed(b) + carry as i128;
            let r = low(exact as u64);
            let want = (signed(r) < 0) as u32 * 8 + (r == 0) as u32 * 4 + (exact >> n != 0) as u32 * 2 + (as_signed != signed(r)) as u32;
            assert_eq!(add(a, b, carry, wide), (r, want), "{a:#x} + {b:#x} + {carry}, wide: {wide}");
        } } } }
    }

    /// A constant is a run of ones, rotated and repeated. There are 5334 of them with 64 bits and 1302 with 32.
    #[test]
    fn logical_constants() {
        for (wide, count) in [(true, 5334), (false, 1302)] {
            let mut all = std::collections::HashSet::new();
            for n in 0..2 { for immr in 0..64 { for imms in 0..64 {
                // The place of the highest one in N and the inverted `imms` gives the size.
                let size = (1..=6).rev().find(|k| (n << 6 | !imms & 63) >> k & 1 != 0).map(|k| 1u32 << k);
                let want = size.filter(|s| imms % s != s - 1 && (wide || n == 0)).map(|s| {
                    (0..if wide { 64 } else { 32 }).fold(0u64, |v, k| v | (((k + immr) % s <= imms % s) as u64) << k)
                });
                assert_eq!(mask(n, immr, imms, wide), want, "{n} {immr} {imms}, wide: {wide}");
                all.extend(want);
            } } }
            assert_eq!(all.len(), count);
        }
    }

    /// The check values that every description of these two sums has.
    #[test]
    fn check_sums() {
        for (castagnoli, want) in [(false, 0xcbf4_3926), (true, 0xe306_9283)] {
            let bytes = b"123456789".iter().fold(!0, |v, b| crc(v, *b as u64, 1, castagnoli));
            assert_eq!(!bytes, want);
            let whole = crc(!0, u64::from_le_bytes(*b"12345678"), 8, castagnoli);
            assert_eq!(!crc(whole, b'9' as u64, 1, castagnoli), want);
        }
    }
}
