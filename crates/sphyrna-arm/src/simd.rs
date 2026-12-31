//! Floating-point and vector instructions.
use crate::fp::{self, Float, Host, Op, Round};
use crate::numbers::{bit, bits, el, signed, word};
use crate::{Cpu, Trap, R};

/// FPSR: a number was too large for its place.
const QC: u32 = 1 << 27;

fn sel(v: u128, s: u32, k: u32) -> i128 { signed(el(v, s, k), 8 << s) as i64 as i128 }
fn put(v: &mut u128, s: u32, k: u32, x: u64) {
    let n = 8 << s;
    let m = (u128::MAX >> (128 - n)) << (n * k);
    *v = *v & !m | (x as u128) << (n * k) & m
}
/// Element as signed or unsigned.
fn num(v: u128, s: u32, k: u32, unsigned: bool) -> i128 { if unsigned { el(v, s, k) as i128 } else { sel(v, s, k) } }
fn saturate(x: i128, s: u32, unsigned: bool, flags: &mut u32) -> u64 {
    let n = 8 << s;
    let (low, high) = if unsigned { (0, (1i128 << n) - 1) } else { (-(1i128 << (n - 1)), (1i128 << (n - 1)) - 1) };
    let r = x.clamp(low, high);
    if r != x { *flags |= QC }
    r as u64
}
fn shifted(a: i128, by: i32, s: u32, round: bool, limit: Option<bool>, flags: &mut u32) -> u64 {
    let n = 8 << s;
    if by >= n {
        let Some(unsigned) = limit else { return 0 };
        return if a == 0 { 0 } else { saturate(if a < 0 { i128::MIN } else { i128::MAX }, s, unsigned, flags) }
    }
    let r = if by >= 0 { a << by }
        else if round { if -by > n { 0 } else { (a + (1 << (-by - 1))) >> -by } }
        else { a >> (-by).min(127) };
    match limit { Some(unsigned) => saturate(r, s, unsigned, flags), None => r as u64 }
}
fn poly(a: u64, b: u64, n: u32) -> u128 { (0..n).fold(0, |v, k| if b >> k & 1 != 0 { v ^ (a as u128) << k } else { v }) }

macro_rules! by_size { ($double:expr, $f:ident($($a:expr),*)) => { if $double { fp::$f::<f64>($($a),*) } else { fp::$f::<f32>($($a),*) } } }

pub fn exec(c: &mut Cpu, i: u32) -> R {
    let host = Host::enter(c.fpcr);
    let mut flags = 0;
    let r = group(c, i, &mut flags);
    // Conversions between numbers of the host are not always operations of the guest, so some set their flags themselves.
    let hard = host.leave();
    if r.is_ok() { c.fpsr |= flags | if counts(i) { hard } else { 0 } }
    r
}
/// Whether the host's flags are the guest's. Not for conversions to whole numbers and rounding, which take several steps here,
/// and not for whole numbers, estimates and comparisons.
fn counts(i: u32) -> bool {
    if i >> 24 & 0x5f == 0x1e {
        if !bit(i, 21) { return bits(i, 16, 3) & 6 == 2 }
        return match bits(i, 10, 6) { 0 => bits(i, 16, 3) & 6 == 2, x if x & 0x1f == 0x10 => matches!(bits(i, 15, 6), 3..=6), x => x & 3 == 2 }
    }
    if i >> 24 & 0x5f == 0x1f { return i >> 31 == 0 }
    if i >> 24 & 0x9f == 0x0e || i >> 24 & 0x9f == 0x1e {
        if bit(i, 21) && bit(i, 10) { return matches!(bits(i, 11, 5), 25..=27 | 31) }
        if i >> 17 & 31 == 16 { return match bits(i, 12, 5) { 22 => !bit(i, 29), 29 => !bit(i, 23), 31 => bit(i, 29), _ => false } }
        return i >> 17 & 31 == 24 && bits(i, 12, 5) == 13
    }
    if i >> 24 & 0x9f == 0x0f || i >> 24 & 0x9f == 0x1f { return if bit(i, 10) { bits(i, 11, 5) == 28 } else { matches!(bits(i, 12, 4), 1 | 5 | 9) } }
    false
}

fn group(c: &mut Cpu, i: u32, flags: &mut u32) -> R {
    let scalar = bit(i, 28);
    if !scalar && bit(i, 31) { return Err(Trap::Undefined) }
    if scalar && !bit(i, 30) { return if bit(i, 29) { Err(Trap::Undefined) } else { scalar_fp(c, i, flags) } }
    if bit(i, 31) { return if bits(i, 24, 7) == 0x1e { scalar_fp(c, i, flags) } else { Err(Trap::Undefined) } }
    let (d, n, m) = (bits(i, 0, 5) as usize, bits(i, 5, 5) as usize, bits(i, 16, 5) as usize);
    let (q, u, size) = (scalar || bit(i, 30), bit(i, 29), bits(i, 22, 2));
    let q = q && !scalar;
    if !bit(i, 24) {
        if bit(i, 21) {
            if bit(i, 10) { return same(c, i, scalar, flags) }
            if !bit(i, 11) { return different(c, i, scalar, flags) }
            return match m >> 1 {
                0 => misc(c, i, scalar, flags),
                8 => across(c, i, scalar, flags),
                4 if size == 0 && !u => if scalar { sha_two(c, i) } else { aes(c, i) },
                _ => Err(Trap::Undefined),
            }
        }
        if !bit(i, 15) && bit(i, 10) && size == 0 { return copy(c, i, scalar) }
        if scalar { return if !u && size == 0 && !bit(i, 15) && bits(i, 10, 2) == 0 { sha_three(c, i) } else { Err(Trap::Undefined) } }
        if bit(i, 15) || bit(i, 10) { return Err(Trap::Undefined) }
        let (a, b) = (c.v[n], c.v[m]);
        let mut r = 0;
        if u {
            let at = bits(i, 11, 4);
            if size != 0 || !q && at > 7 { return Err(Trap::Undefined) }
            r = if q { if at == 0 { a } else { a >> (8 * at) | b << (128 - 8 * at) } } else { ((a as u64 as u128 | b << 64) >> (8 * at)) as u64 as u128 };
        } else if bit(i, 11) {
            if size == 3 && !q { return Err(Trap::Undefined) }
            let count = if q { 16 } else { 8 } >> size;
            let part = bits(i, 14, 1);
            for k in 0..count / 2 {
                let (x, y) = match bits(i, 12, 2) {
                    1 => { if k == 0 { for j in 0..count / 2 { put(&mut r, size, j, el(a, size, 2 * j + part)); put(&mut r, size, count / 2 + j, el(b, size, 2 * j + part)) } } continue }
                    2 => (el(a, size, 2 * k + part), el(b, size, 2 * k + part)),
                    3 => (el(a, size, k + part * count / 2), el(b, size, k + part * count / 2)),
                    _ => return Err(Trap::Undefined),
                };
                put(&mut r, size, 2 * k, x);
                put(&mut r, size, 2 * k + 1, y)
            }
        } else {
            if size != 0 { return Err(Trap::Undefined) }
            let regs = bits(i, 13, 2) + 1;
            for k in 0..if q { 16 } else { 8 } {
                let x = el(b, 0, k) as u32;
                let v = if x < 16 * regs { el(c.v[(n + x as usize / 16) % 32], 0, x % 16) } else if bit(i, 12) { el(c.v[d], 0, k) } else { 0 };
                put(&mut r, 0, k, v)
            }
        }
        c.v[d] = r;
        return Ok(())
    }
    if !bit(i, 10) { return by_element(c, i, scalar, flags) }
    if bit(i, 23) { return Err(Trap::Undefined) }
    if bits(i, 19, 4) != 0 { return shift(c, i, scalar, flags) }
    if scalar || bit(i, 11) { return Err(Trap::Undefined) }
    let (mode, x) = (bits(i, 12, 4), bits(i, 16, 3) << 5 | bits(i, 5, 5));
    let v = constant(mode, u, x);
    if mode == 15 && u && !q { return Err(Trap::Undefined) }
    let v = v as u128 | if q { (v as u128) << 64 } else { 0 };
    let old = c.v[d] & if q { u128::MAX } else { u64::MAX as u128 };
    c.v[d] = if mode & 1 != 0 && mode < 12 { if u { old & !v } else { old | v } } else if u && mode < 14 { !v & if q { u128::MAX } else { u64::MAX as u128 } } else { v };
    Ok(())
}

/// The constant of `movi` and its like, before `mvni` inverts it.
pub fn constant(mode: u32, op: bool, x: u32) -> u64 {
    let b = x as u64;
    let two = |v: u64| v | v << 32;
    match mode {
        0..=7 => two(b << (8 * (mode >> 1))),
        8..=11 => two(b << (8 * (mode >> 1 & 1)) | b << (16 + 8 * (mode >> 1 & 1))),
        12 => two(b << 8 | 0xff),
        13 => two(b << 16 | 0xffff),
        14 if op => (0..8).fold(0, |v, k| v | if b >> k & 1 != 0 { 0xff << (8 * k) } else { 0 }),
        14 => b * 0x0101_0101_0101_0101,
        _ if op => fp::constant::<f64>(x),
        _ => two(fp::constant::<f32>(x)),
    }
}

/// Three registers with elements of the same size.
fn same(c: &mut Cpu, i: u32, scalar: bool, flags: &mut u32) -> R {
    let (d, a, b) = (bits(i, 0, 5) as usize, c.v[bits(i, 5, 5) as usize], c.v[bits(i, 16, 5) as usize]);
    let (q, u, s, op) = (bit(i, 30) && !scalar, bit(i, 29), bits(i, 22, 2), bits(i, 11, 5));
    let old = c.v[d];
    let mut r = 0u128;
    if op >= 24 {
        let (dbl, alt) = (s & 1 != 0, s & 2 != 0);
        let s = 2 + (s & 1);
        if dbl && !q && !scalar { return Err(Trap::Undefined) }
        let count = if scalar { 1 } else if q { 16 >> s } else { 8 >> s };
        let sign = 1u64 << ((8 << s) - 1);
        let pairs = u && !(op == 26 && alt) && matches!(op, 24 | 26 | 30);
        if scalar && !matches!((op, u, alt), (27, false, false) | (28, ..) | (29, true, _) | (31, false, _) | (26, true, true)) { return Err(Trap::Undefined) }
        for k in 0..count {
            let (x, y) = if pairs { let j = 2 * k; if j < count { (el(a, s, j), el(a, s, j + 1)) } else { (el(b, s, j - count), el(b, s, j - count + 1)) } } else { (el(a, s, k), el(b, s, k)) };
            let all = |t: bool| if t { u64::MAX } else { 0 };
            let how = match (op, u, alt) {
                (24, _, false) => Op::MaxNum, (24, _, true) => Op::MinNum, (30, _, false) => Op::Max, (30, _, true) => Op::Min,
                (26, _, false) => Op::Add, (26, false, true) => Op::Sub, (26, true, true) => Op::Abd,
                (27, false, false) => Op::Mulx, (27, true, false) => Op::Mul, (31, true, false) => Op::Div,
                (31, false, false) => Op::Recps, (31, false, true) => Op::Rsqrts,
                (25, false, _) => { let x = if alt { x ^ sign } else { x }; put(&mut r, s, k, by_size!(dbl, fused(el(old, s, k), x, y, flags))); continue }
                (28, false, false) => { let f = by_size!(dbl, compare(x, y, false, flags)); put(&mut r, s, k, all(f == 6)); continue }
                (28 | 29, true, _) => {
                    let (x, y) = if op == 29 { (x & !sign, y & !sign) } else { (x, y) };
                    let f = by_size!(dbl, compare(x, y, true, flags));
                    put(&mut r, s, k, all(f == 2 || f == 6 && !alt));
                    continue
                }
                _ => return Err(Trap::Undefined),
            };
            put(&mut r, s, k, by_size!(dbl, two(how, x, y, flags)))
        }
        c.v[d] = r;
        return Ok(())
    }
    if op == 3 {
        if scalar { return Err(Trap::Undefined) }
        r = match (u, s) { (false, 0) => a & b, (false, 1) => a & !b, (false, 2) => a | b, (false, _) => a | !b,
            (true, 0) => a ^ b, (true, 1) => old & a | !old & b, (true, 2) => old & !b | a & b, _ => old & b | a & !b };
        c.v[d] = if q { r } else { r as u64 as u128 };
        return Ok(())
    }
    let bad = if scalar { !matches!(op, 1 | 5 | 9 | 11) && !(matches!(op, 6 | 7 | 8 | 10 | 16 | 17) && s == 3) && !(op == 22 && (s == 1 || s == 2)) }
        else { s == 3 && (!q || matches!(op, 0 | 2 | 4 | 12..=15 | 18..=22)) || op == 22 && s == 0 || op == 19 && u && s != 0 || op == 23 && u };
    if bad { return Err(Trap::Undefined) }
    let n = 8 << s;
    let count = if scalar { 1 } else if q { 16 >> s } else { 8 >> s };
    let all = |t: bool| if t { u64::MAX } else { 0 };
    for k in 0..count {
        let pairs = matches!(op, 20 | 21 | 23);
        let (x, y) = if pairs { let j = 2 * k; if j < count { (num(a, s, j, u), num(a, s, j + 1, u)) } else { (num(b, s, j - count, u), num(b, s, j - count + 1, u)) } } else { (num(a, s, k, u), num(b, s, k, u)) };
        let by = el(b, s, k) as i8 as i32;
        let z = el(old, s, k);
        let v = match op {
            0 => ((x + y) >> 1) as u64,
            1 => saturate(x + y, s, u, flags),
            2 => ((x + y + 1) >> 1) as u64,
            4 => ((x - y) >> 1) as u64,
            5 => saturate(x - y, s, u, flags),
            6 => all(x > y),
            7 => all(x >= y),
            8 => shifted(x, by, s, false, None, flags),
            9 => shifted(x, by, s, false, Some(u), flags),
            10 => shifted(x, by, s, true, None, flags),
            11 => shifted(x, by, s, true, Some(u), flags),
            12 | 20 => x.max(y) as u64,
            13 | 21 => x.min(y) as u64,
            14 => (x - y).unsigned_abs() as u64,
            15 => z.wrapping_add((x - y).unsigned_abs() as u64),
            16 if u => (x - y) as u64,
            16 | 23 => (x + y) as u64,
            17 if u => all(x == y),
            17 => all(x & y != 0),
            18 if u => z.wrapping_sub((x * y) as u64),
            18 => z.wrapping_add((x * y) as u64),
            19 if u => poly(x as u64, y as u64, 8) as u64,
            19 => (x * y) as u64,
            22 => high(sel(a, s, k), sel(b, s, k), s, u, flags),
            _ => return Err(Trap::Undefined),
        };
        put(&mut r, s, k, v & (u64::MAX >> (64 - n)))
    }
    c.v[d] = r;
    Ok(())
}
/// The upper half of twice the product.
fn high(x: i128, y: i128, s: u32, round: bool, flags: &mut u32) -> u64 {
    let n = 8 << s;
    saturate((2 * x * y + if round { 1 << (n - 1) } else { 0 }) >> n, s, false, flags)
}

/// Three registers, some with elements of twice the size.
fn different(c: &mut Cpu, i: u32, scalar: bool, flags: &mut u32) -> R {
    let (d, a, b) = (bits(i, 0, 5) as usize, c.v[bits(i, 5, 5) as usize], c.v[bits(i, 16, 5) as usize]);
    let (upper, u, s, op) = (bit(i, 30) && !scalar, bit(i, 29), bits(i, 22, 2), bits(i, 12, 4));
    let old = c.v[d];
    if op == 14 && s == 3 && !u && !scalar {
        let (x, y) = if upper { ((a >> 64) as u64, (b >> 64) as u64) } else { (a as u64, b as u64) };
        c.v[d] = poly(x, y, 64);
        return Ok(())
    }
    if s == 3 || scalar && (!matches!(op, 9 | 11 | 13) || u || s == 0) || matches!(op, 9 | 11 | 13) && (u || s == 0) || op == 14 && (u || s != 0) || op == 15 { return Err(Trap::Undefined) }
    let (count, first) = (if scalar { 1 } else { 8 >> s }, if upper { 8 >> s } else { 0 });
    let w = s + 1;
    let mut r = 0;
    if matches!(op, 4 | 6) {
        // The upper halves of sums and differences.
        let mut r = if upper { old as u64 as u128 } else { 0 };
        for k in 0..count {
            let (x, y) = (el(a, w, k), el(b, w, k));
            let t = if op == 4 { x.wrapping_add(y) } else { x.wrapping_sub(y) }.wrapping_add(if u { 1 << ((8 << s) - 1) } else { 0 });
            put(&mut r, s, first + k, t >> (8 << s))
        }
        c.v[d] = r;
        return Ok(())
    }
    for k in 0..count {
        let (x, y) = (if matches!(op, 1 | 3) { num(a, w, k, u) } else { num(a, s, first + k, u) }, num(b, s, first + k, u));
        put(&mut r, w, k, long(op, x, y, num(old, w, k, u), w, flags))
    }
    c.v[d] = r;
    Ok(())
}
fn long(op: u32, x: i128, y: i128, z: i128, w: u32, flags: &mut u32) -> u64 {
    match op {
        0 | 1 => (x + y) as u64,
        2 | 3 => (x - y) as u64,
        5 => (z + (x - y).abs()) as u64,
        7 => (x - y).unsigned_abs() as u64,
        8 => (z + x * y) as u64,
        10 => (z - x * y) as u64,
        12 => (x * y) as u64,
        14 => poly(x as u64 & 0xff, y as u64 & 0xff, 8) as u64,
        _ => {
            let p = signed(saturate(2 * x * y, w, false, flags), 8 << w) as i64 as i128;
            match op { 9 => saturate(z + p, w, false, flags), 11 => saturate(z - p, w, false, flags), _ => p as u64 }
        }
    }
}

fn by_element(c: &mut Cpu, i: u32, scalar: bool, flags: &mut u32) -> R {
    let (d, a) = (bits(i, 0, 5) as usize, c.v[bits(i, 5, 5) as usize]);
    let (q, u, s, op) = (bit(i, 30) && !scalar, bit(i, 29), bits(i, 22, 2), bits(i, 12, 4));
    let (l, m, h) = (bits(i, 21, 1), bits(i, 20, 1), bits(i, 11, 1));
    let old = c.v[d];
    let mut r = 0;
    if matches!(op, 1 | 5 | 9) {
        if s < 2 || op != 9 && u || s == 3 && (l != 0 || !q && !scalar) { return Err(Trap::Undefined) }
        let dbl = s == 3;
        let y = el(c.v[bits(i, 16, 5) as usize], s, if dbl { h } else { h << 1 | l });
        for k in 0..if scalar { 1 } else if q { 16 >> s } else { 8 >> s } {
            let x = el(a, s, k);
            let v = match op {
                9 => by_size!(dbl, two(if u { Op::Mulx } else { Op::Mul }, x, y, flags)),
                _ => by_size!(dbl, fused(el(old, s, k), if op == 5 { x ^ 1 << ((8 << s) - 1) } else { x }, y, flags)),
            };
            put(&mut r, s, k, v)
        }
        c.v[d] = r;
        return Ok(())
    }
    let (reg, index) = match s { 1 => (bits(i, 16, 4), h << 2 | l << 1 | m), 2 => (bits(i, 16, 5), h << 1 | l), _ => return Err(Trap::Undefined) };
    let b = c.v[reg as usize];
    let ok = match op { 0 | 4 => u && !scalar, 8 => !u && !scalar, 2 | 6 | 10 => !scalar, 3 | 7 | 11..=13 => !u, _ => false };
    if !ok { return Err(Trap::Undefined) }
    if matches!(op, 0 | 4 | 8 | 12 | 13) {
        for k in 0..if scalar { 1 } else if q { 16 >> s } else { 8 >> s } {
            let (x, y, z) = (el(a, s, k), el(b, s, index), el(old, s, k));
            let v = match op {
                0 => z.wrapping_add(x.wrapping_mul(y)),
                4 => z.wrapping_sub(x.wrapping_mul(y)),
                8 => x.wrapping_mul(y),
                _ => high(sel(a, s, k), sel(b, s, index), s, op == 13, flags),
            };
            put(&mut r, s, k, v)
        }
    } else {
        let (w, first) = (s + 1, if q { 8 >> s } else { 0 });
        let op = match op { 2 => 8, 6 => 10, 10 => 12, 3 => 9, 7 => 11, _ => 13 };
        for k in 0..if scalar { 1 } else { 8 >> s } { put(&mut r, w, k, long(op, num(a, s, first + k, u), num(b, s, index, u), num(old, w, k, u), w, flags)) }
    }
    c.v[d] = r;
    Ok(())
}

fn shift(c: &mut Cpu, i: u32, scalar: bool, flags: &mut u32) -> R {
    let (d, a) = (bits(i, 0, 5) as usize, c.v[bits(i, 5, 5) as usize]);
    let (q, u, op, x) = (bit(i, 30) && !scalar, bit(i, 29), bits(i, 11, 5), bits(i, 16, 7));
    // The place of the highest bit of the first four says how large the elements are.
    let s = 31 - (x >> 3).leading_zeros();
    let n = 8i32 << s;
    let (right, left) = (2 * n - x as i32, x as i32 - n);
    let old = c.v[d];
    let mut r = 0;
    let count = if scalar { 1 } else if q { 16 >> s } else { 8 >> s };
    let whole = s == 3 && !q && !scalar;
    match op {
        0 | 2 | 4 | 6 | 8 | 10 | 12 | 14 => {
            if whole || scalar && op < 12 && s != 3 || matches!(op, 8 | 12) && !u { return Err(Trap::Undefined) }
            for k in 0..count {
                let (x, z) = (num(a, s, k, u), el(old, s, k));
                let v = match op {
                    0 => shifted(x, -right, s, false, None, flags),
                    2 => z.wrapping_add(shifted(x, -right, s, false, None, flags)),
                    4 => shifted(x, -right, s, true, None, flags),
                    6 => z.wrapping_add(shifted(x, -right, s, true, None, flags)),
                    8 => { let m = if right == n { 0 } else { u64::MAX >> (64 - n) >> right }; z & !m | (if right == 64 { 0 } else { x as u64 >> right }) & m }
                    10 if u => z & !(u64::MAX << left) | (x as u64) << left,
                    10 => (x as u64) << left,
                    12 => saturate(sel(a, s, k) << left, s, true, flags),
                    _ => saturate(x << left, s, u, flags),
                };
                put(&mut r, s, k, v)
            }
        }
        16..=19 => {
            if s == 3 || scalar && op < 18 && !u { return Err(Trap::Undefined) }
            let (w, first, round) = (s + 1, if q { 8 >> s } else { 0 }, op & 1 != 0);
            if q { r = old as u64 as u128 }
            // Without rounding a sum is not needed; with it 65 bits may be.
            for k in 0..if scalar { 1 } else { 8 >> s } {
                let x = num(a, w, k, u && op > 17);
                let t = if round { (x + (1 << (right - 1))) >> right } else { x >> right };
                put(&mut r, s, first + k, if op < 18 && !u { t as u64 } else { saturate(t, s, u, flags) })
            }
        }
        20 => {
            if s == 3 || scalar { return Err(Trap::Undefined) }
            for k in 0..8 >> s { put(&mut r, s + 1, k, (num(a, s, k + if q { 8 >> s } else { 0 }, u) << left) as u64) }
        }
        28 | 31 => {
            if s < 2 || whole { return Err(Trap::Undefined) }
            for k in 0..count {
                let x = el(a, s, k);
                let v = if op == 28 { by_size!(s == 3, from_int(num(a, s, k, u) as u64, !u, right as u32)) } else { by_size!(s == 3, to_int(x, Round::Zero, right as u32, n as u32, !u, flags)) };
                put(&mut r, s, k, v)
            }
        }
        _ => return Err(Trap::Undefined),
    }
    c.v[d] = r;
    Ok(())
}

fn misc(c: &mut Cpu, i: u32, scalar: bool, flags: &mut u32) -> R {
    let (d, a) = (bits(i, 0, 5) as usize, c.v[bits(i, 5, 5) as usize]);
    let (q, u, s, op) = (bit(i, 30) && !scalar, bit(i, 29), bits(i, 22, 2), bits(i, 12, 5));
    let old = c.v[d];
    let how = Round::of(c.fpcr >> 22);
    let mut r = 0;
    let all = |t: bool| if t { u64::MAX } else { 0 };
    if op >= 22 || matches!(op, 12..=15) {
        let (alt, dbl) = (s & 2 != 0, s & 1 != 0);
        let s = 2 + (s & 1);
        match (op, u, alt) {
            // To fewer bits.
            (22, _, false) => {
                if scalar && !(u && dbl) || u && !dbl { return Err(Trap::Undefined) }
                if q { r = old as u64 as u128 }
                for k in 0..if scalar { 1 } else if dbl { 2 } else { 4 } {
                    let first = if q { 1 } else { 0 };
                    if dbl { let x = el(a, 3, k); put(&mut r, 2, 2 * first + k, if u { fp::narrow_odd(x, flags) } else { fp::narrow(x, flags) } as u64) }
                    else { let x = fp::widen(el(a, 2, k) as u32, flags); put(&mut r, 1, 4 * first + k, fp::to_half(x, how, flags) as u64) }
                }
            }
            (23, false, false) => {
                if scalar { return Err(Trap::Undefined) }
                if dbl { for k in 0..2 { put(&mut r, 3, k, fp::widen(el(a, 2, k + if q { 2 } else { 0 }) as u32, flags)) } }
                else { for k in 0..4 { put(&mut r, 2, k, fp::half_to_single(el(a, 1, k + if q { 4 } else { 0 }) as u32, flags) as u64) } }
            }
            _ => {
                if dbl && !q && !scalar || scalar && matches!(op, 15 | 24 | 25) || scalar && op == 28 && alt || scalar && op == 31 && u || op == 31 && !u && !scalar { return Err(Trap::Undefined) }
                let sign = 1u64 << ((8 << s) - 1);
                for k in 0..if scalar { 1 } else if q { 16 >> s } else { 8 >> s } {
                    let x = el(a, s, k);
                    let test = |signal, flags: &mut u32| by_size!(dbl, compare(x, 0, signal, flags));
                    let round = |r, exact, flags: &mut u32| by_size!(dbl, round(x, r, exact, flags));
                    let int = |r, flags: &mut u32| by_size!(dbl, to_int(x, r, 0, 8 << s, !u, flags));
                    let v = match (op, u, alt) {
                        (12, false, true) => all(test(true, flags) == 2),
                        (12, true, true) => all(matches!(test(true, flags), 2 | 6)),
                        (13, false, true) => all(test(false, flags) == 6),
                        (13, true, true) => all(matches!(test(true, flags), 8 | 6)),
                        (14, false, true) => all(test(true, flags) == 8),
                        (15, false, true) => x & !sign,
                        (15, true, true) => x ^ sign,
                        (24, false, false) => round(Round::Even, false, flags),
                        (24, true, false) => round(Round::Away, false, flags),
                        (24, false, true) => round(Round::Up, false, flags),
                        (25, false, false) => round(Round::Down, false, flags),
                        (25, true, false) => round(how, true, flags),
                        (25, false, true) => round(Round::Zero, false, flags),
                        (25, true, true) => round(how, false, flags),
                        (26, _, false) => int(Round::Even, flags),
                        (26, _, true) => int(Round::Up, flags),
                        (27, _, false) => int(Round::Down, flags),
                        (27, _, true) => int(Round::Zero, flags),
                        (28, _, false) => int(Round::Away, flags),
                        (28, false, true) if !dbl => fp::recip_int(x as u32) as u64,
                        (28, true, true) if !dbl => fp::rsqrt_int(x as u32) as u64,
                        (29, _, false) => by_size!(dbl, from_int(num(a, s, k, u) as u64, !u, 0)),
                        (29, false, true) => by_size!(dbl, recip_estimate(x, how, flags)),
                        (29, true, true) => by_size!(dbl, rsqrt_estimate(x, flags)),
                        (31, true, true) => by_size!(dbl, root(x, flags)),
                        (31, false, true) => if dbl { recpx::<f64>(x, flags) } else { recpx::<f32>(x, flags) },
                        _ => return Err(Trap::Undefined),
                    };
                    put(&mut r, s, k, v)
                }
            }
        }
        c.v[d] = r;
        return Ok(())
    }
    let n = 8 << s;
    let count = if scalar { 1 } else if q { 16 >> s } else { 8 >> s };
    let wide = s == 3 && !q && !scalar;
    match (op, u) {
        (0, _) | (1, false) if !scalar => {
            let unit = match (op, u) { (0, false) => 3, (0, true) => 2, _ => 1 };
            if s >= unit { return Err(Trap::Undefined) }
            let m = (1 << (unit - s)) - 1;
            for k in 0..count { put(&mut r, s, k ^ m, el(a, s, k)) }
        }
        (2 | 6, _) if s < 3 && !scalar => for k in 0..count / 2 {
            let t = num(a, s, 2 * k, u) + num(a, s, 2 * k + 1, u);
            put(&mut r, s + 1, k, if op == 6 { el(old, s + 1, k).wrapping_add(t as u64) } else { t as u64 })
        },
        (3, _) if !wide => for k in 0..count {
            // One operand is signed, the other is not.
            let t = num(a, s, k, !u) + num(old, s, k, u);
            put(&mut r, s, k, saturate(t, s, u, flags))
        },
        (4, _) if s < 3 && !scalar => for k in 0..count {
            let x = el(a, s, k);
            let x = if u { x } else { x ^ (signed(x, n) as i64 >> 63) as u64 & (u64::MAX >> (64 - n)) };
            put(&mut r, s, k, (x.leading_zeros() - (64 - n) - !u as u32) as u64)
        },
        (5, false) if s == 0 && !scalar => for k in 0..count { put(&mut r, 0, k, el(a, 0, k).count_ones() as u64) },
        (5, true) if s == 0 && !scalar => r = if q { !a } else { !a as u64 as u128 },
        (5, true) if s == 1 && !scalar => for k in 0..if q { 16 } else { 8 } { put(&mut r, 0, k, (el(a, 0, k) as u8).reverse_bits() as u64) },
        (7, _) if !wide => for k in 0..count { let x = sel(a, s, k); put(&mut r, s, k, saturate(if u { -x } else { x.abs() }, s, false, flags)) },
        (8..=11, _) if !wide && !(scalar && s != 3) && !(op == 10 && u) => for k in 0..count {
            let x = sel(a, s, k);
            put(&mut r, s, k, match (op, u) { (8, false) => all(x > 0), (8, true) => all(x >= 0), (9, false) => all(x == 0), (9, true) => all(x <= 0), (10, _) => all(x < 0), (_, false) => x.unsigned_abs() as u64, _ => -x as u64 })
        },
        (18 | 20, _) if s < 3 && !(scalar && op == 18 && !u) => {
            if q { r = old as u64 as u128 }
            for k in 0..if scalar { 1 } else { 8 >> s } {
                let v = match (op, u) { (18, false) => el(a, s + 1, k), (18, true) => saturate(sel(a, s + 1, k), s, true, flags), _ => saturate(num(a, s + 1, k, u), s, u, flags) };
                put(&mut r, s, k + if q { 8 >> s } else { 0 }, v)
            }
        }
        (19, true) if s < 3 && !scalar => for k in 0..8 >> s { put(&mut r, s + 1, k, el(a, s, k + if q { 8 >> s } else { 0 }) << n) },
        _ => return Err(Trap::Undefined),
    }
    c.v[d] = r;
    Ok(())
}
/// The exponent for a number near the reciprocal.
fn recpx<T: Float>(a: u64, flags: &mut u32) -> u64 {
    if let Some(n) = fp::from_nan::<T>(&[a], flags) { return n }
    let inf = fp::infinity::<T>();
    let e = a & inf;
    a & fp::sign::<T>() | if e == 0 { inf - (1 << T::F) } else { !e & inf }
}

fn across(c: &mut Cpu, i: u32, scalar: bool, flags: &mut u32) -> R {
    let (d, a) = (bits(i, 0, 5) as usize, c.v[bits(i, 5, 5) as usize]);
    let (q, u, s, op) = (bit(i, 30), bit(i, 29), bits(i, 22, 2), bits(i, 12, 5));
    let mut r = 0;
    if matches!(op, 12 | 13 | 15) && u {
        let (alt, dbl) = (s & 2 != 0, s & 1 != 0);
        let s = 2 + dbl as u32;
        let how = match (op, alt) { (12, false) => Op::MaxNum, (12, true) => Op::MinNum, (15, false) => Op::Max, (15, true) => Op::Min, (13, false) if scalar => Op::Add, _ => return Err(Trap::Undefined) };
        if !scalar && (dbl || !q) { return Err(Trap::Undefined) }
        let mut f = |x, y| by_size!(dbl, two(how, x, y, flags));
        let v = if scalar { f(el(a, s, 0), el(a, s, 1)) } else { let (x, y) = (f(el(a, s, 0), el(a, s, 1)), f(el(a, s, 2), el(a, s, 3))); f(x, y) };
        put(&mut r, s, 0, v);
        c.v[d] = r;
        return Ok(())
    }
    if scalar {
        if op != 27 || u || s != 3 { return Err(Trap::Undefined) }
        c.v[d] = (a as u64).wrapping_add((a >> 64) as u64) as u128;
        return Ok(())
    }
    if s == 3 || s == 2 && !q { return Err(Trap::Undefined) }
    let v = (0..if q { 16 >> s } else { 8 >> s }).map(|k| num(a, s, k, u));
    match (op, u) {
        (3, _) => put(&mut r, s + 1, 0, v.sum::<i128>() as u64),
        (10, _) => put(&mut r, s, 0, v.max().unwrap_or(0) as u64),
        (26, _) => put(&mut r, s, 0, v.min().unwrap_or(0) as u64),
        (27, false) => put(&mut r, s, 0, v.sum::<i128>() as u64),
        _ => return Err(Trap::Undefined),
    }
    c.v[d] = r;
    Ok(())
}

fn copy(c: &mut Cpu, i: u32, scalar: bool) -> R {
    let (d, n, q) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 30) && !scalar);
    let (five, four) = (bits(i, 16, 5), bits(i, 11, 4));
    let s = five.trailing_zeros();
    if s > 3 { return Err(Trap::Undefined) }
    let k = five >> (s + 1);
    let (a, x) = (c.v[n as usize], c.r(n));
    let mut r = c.v[d as usize];
    if bit(i, 29) {
        if scalar || !q { return Err(Trap::Undefined) }
        put(&mut r, s, k, el(a, s, four >> s))
    } else {
        if scalar && four != 0 { return Err(Trap::Undefined) }
        match four {
            0 | 1 => {
                if s == 3 && !q && !scalar { return Err(Trap::Undefined) }
                let v = if four == 0 { el(a, s, k) } else { x };
                r = 0;
                for j in 0..if scalar { 1 } else if q { 16 >> s } else { 8 >> s } { put(&mut r, s, j, v) }
            }
            3 if q => put(&mut r, s, k, x),
            5 if s < 2 || s == 2 && q => { let v = signed(el(a, s, k), 8 << s); c.set(d, if q { v } else { v as u32 as u64 }); return Ok(()) }
            7 if q == (s == 3) => { c.set(d, el(a, s, k)); return Ok(()) }
            _ => return Err(Trap::Undefined),
        }
    }
    c.v[d as usize] = r;
    Ok(())
}

fn scalar_fp(c: &mut Cpu, i: u32, flags: &mut u32) -> R {
    let (d, n, m) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5));
    let kind = bits(i, 22, 2);
    let (dbl, s) = (kind == 1, 2 + (kind & 1));
    let (a, b) = (el(c.v[n as usize], s, 0), el(c.v[m as usize], s, 0));
    let sign = 1u64 << ((8 << s) - 1);
    let wide = bit(i, 31);
    let how = Round::of(c.fpcr >> 22);
    if bit(i, 24) {
        if wide || kind > 1 { return Err(Trap::Undefined) }
        let t = el(c.v[bits(i, 10, 5) as usize], s, 0);
        let (o1, o0) = (bit(i, 21), bit(i, 15));
        let t = if o1 { t ^ sign } else { t };
        let a = if o1 != o0 { a ^ sign } else { a };
        c.v[d as usize] = by_size!(dbl, fused(t, a, b, flags)) as u128;
        return Ok(())
    }
    if !bit(i, 21) || bits(i, 10, 6) == 0 {
        // Between numbers of both kinds.
        let fixed = !bit(i, 21);
        let scale = if fixed { 64 - bits(i, 10, 6) } else { 0 };
        let (mode, op) = (bits(i, 19, 2), bits(i, 16, 3));
        if fixed && (!wide && scale > 32 || !matches!((mode, op), (3, 0 | 1) | (0, 2 | 3))) { return Err(Trap::Undefined) }
        let x = c.r(n);
        if op >= 6 {
            match (wide, kind, mode, op) {
                (false, 0, 0, 6) | (true, 1, 0, 6) => c.set(d, a),
                (false, 0, 0, 7) => c.v[d as usize] = x as u32 as u128,
                (true, 1, 0, 7) => c.v[d as usize] = x as u128,
                (true, 2, 1, 6) => { let v = (c.v[n as usize] >> 64) as u64; c.set(d, v) }
                (true, 2, 1, 7) => c.v[d as usize] = c.v[d as usize] as u64 as u128 | (x as u128) << 64,
                _ => return Err(Trap::Undefined),
            }
            return Ok(())
        }
        if kind > 1 || op >= 2 && mode != 0 { return Err(Trap::Undefined) }
        let is_signed = op & 1 == 0;
        if op & 6 == 2 {
            let x = if wide { x } else if is_signed { signed(x, 32) } else { x as u32 as u64 };
            c.v[d as usize] = by_size!(dbl, from_int(x, is_signed, scale)) as u128;
            return Ok(())
        }
        let r = if op >= 4 { Round::Away } else { Round::of(mode) };
        c.set(d, by_size!(dbl, to_int(a, r, scale, if wide { 64 } else { 32 }, is_signed, flags)));
        return Ok(())
    }
    if wide { return Err(Trap::Undefined) }
    let half = kind == 3;
    if kind == 2 { return Err(Trap::Undefined) }
    let r = match bits(i, 10, 2) {
        1 | 3 if half => return Err(Trap::Undefined),
        1 => {
            let f = if crate::cond_holds(bits(i, 12, 4), c.nzcv()) { by_size!(dbl, compare(a, b, bit(i, 4), flags)) } else { bits(i, 0, 4) };
            c.set_nzcv(f);
            return Ok(())
        }
        2 if !half => {
            let how = match bits(i, 12, 4) { 0 => Op::Mul, 1 => Op::Div, 2 => Op::Add, 3 => Op::Sub, 4 => Op::Max, 5 => Op::Min, 6 => Op::MaxNum, 7 => Op::MinNum, 8 => Op::NegMul, _ => return Err(Trap::Undefined) };
            by_size!(dbl, two(how, a, b, flags))
        }
        3 => if crate::cond_holds(bits(i, 12, 4), c.nzcv()) { a } else { b },
        0 if bit(i, 12) && !half => { if n != 0 { return Err(Trap::Undefined) } let x = bits(i, 13, 8); by_size!(dbl, constant(x)) }
        0 if bits(i, 10, 4) == 8 && !half => {
            if bits(i, 14, 2) != 0 || bits(i, 0, 3) != 0 { return Err(Trap::Undefined) }
            let b = if bit(i, 3) { 0 } else { b };
            let f = by_size!(dbl, compare(a, b, bit(i, 4), flags));
            c.set_nzcv(f);
            return Ok(())
        }
        0 if bits(i, 10, 5) == 16 => {
            let op = bits(i, 15, 6);
            if half {
                let h = el(c.v[n as usize], 1, 0) as u32;
                let single = fp::half_to_single(h, flags);
                match op { 4 => single as u64, 5 => fp::widen(single, flags), _ => return Err(Trap::Undefined) }
            } else { match op {
                0 => a,
                1 => a & !sign,
                2 => a ^ sign,
                3 => by_size!(dbl, root(a, flags)),
                4 if dbl => fp::narrow(a, flags) as u64,
                5 if !dbl => fp::widen(a as u32, flags),
                7 => { let x = if dbl { a } else { fp::widen(a as u32, flags) }; fp::to_half(x, how, flags) as u64 }
                8 => by_size!(dbl, round(a, Round::Even, false, flags)),
                9 => by_size!(dbl, round(a, Round::Up, false, flags)),
                10 => by_size!(dbl, round(a, Round::Down, false, flags)),
                11 => by_size!(dbl, round(a, Round::Zero, false, flags)),
                12 => by_size!(dbl, round(a, Round::Away, false, flags)),
                14 => by_size!(dbl, round(a, how, true, flags)),
                15 => by_size!(dbl, round(a, how, false, flags)),
                _ => return Err(Trap::Undefined),
            } }
        }
        _ => return Err(Trap::Undefined),
    };
    c.v[d as usize] = r as u128;
    Ok(())
}

const fn gmul(mut a: u8, mut b: u8) -> u8 { let mut r = 0; while b != 0 { if b & 1 != 0 { r ^= a } a = a << 1 ^ if a & 0x80 != 0 { 0x1b } else { 0 }; b >>= 1 } r }
const SBOX: [[u8; 256]; 2] = {
    let mut t = [[0u8; 256]; 2];
    let mut x = 0;
    while x < 256 {
        // The inverse is the 254th power.
        let (mut p, mut k) = (1u8, 0);
        while k < 254 { p = gmul(p, x as u8); k += 1 }
        let s = p ^ p.rotate_left(1) ^ p.rotate_left(2) ^ p.rotate_left(3) ^ p.rotate_left(4) ^ 0x63;
        t[0][x] = s;
        t[1][s as usize] = x as u8;
        x += 1
    }
    t
};
fn aes(c: &mut Cpu, i: u32) -> R {
    let (d, n) = (bits(i, 0, 5) as usize, bits(i, 5, 5) as usize);
    if !bit(i, 30) { return Err(Trap::Undefined) }
    let a = c.v[n];
    let mix = |v: u128, m: [u8; 4]| {
        let v = v.to_le_bytes();
        let mut r = [0u8; 16];
        for (k, r) in r.iter_mut().enumerate() { for (j, m) in m.iter().enumerate() { *r ^= gmul(v[k & !3 | (k + j) & 3], *m) } }
        u128::from_le_bytes(r)
    };
    c.v[d] = match bits(i, 12, 5) {
        op @ (4 | 5) => {
            let v = (a ^ c.v[d]).to_le_bytes();
            let mut r = [0u8; 16];
            for (k, r) in r.iter_mut().enumerate() { *r = SBOX[op as usize & 1][v[(k + 4 * if op == 4 { k & 3 } else { 4 - (k & 3) }) & 15] as usize] }
            u128::from_le_bytes(r)
        }
        6 => mix(a, [2, 3, 1, 1]),
        7 => mix(a, [14, 11, 13, 9]),
        _ => return Err(Trap::Undefined),
    };
    Ok(())
}

fn words(w: [u32; 4]) -> u128 { w.iter().rev().fold(0, |v, w| v << 32 | *w as u128) }
fn sha_three(c: &mut Cpu, i: u32) -> R {
    let (d, n, m) = (bits(i, 0, 5) as usize, bits(i, 5, 5) as usize, bits(i, 16, 5) as usize);
    let (x, y, w) = (c.v[d], c.v[n], c.v[m]);
    let op = bits(i, 12, 3);
    c.v[d] = match op {
        0..=2 => {
            let mut s: Vec<u32> = (0..4).map(|k| word(x, k)).collect();
            let mut e = y as u32;
            for k in 0..4 {
                let f = match op { 0 => s[1] & s[2] | !s[1] & s[3], 1 => s[1] ^ s[2] ^ s[3], _ => s[1] & s[2] | s[1] & s[3] | s[2] & s[3] };
                let t = e.wrapping_add(s[0].rotate_left(5)).wrapping_add(f).wrapping_add(word(w, k));
                e = s[3];
                (s[3], s[2], s[1], s[0]) = (s[2], s[1].rotate_left(30), s[0], t)
            }
            words([s[0], s[1], s[2], s[3]])
        }
        3 => { let t = x >> 64 | y << 64; t ^ x ^ w }
        4 | 5 => {
            let (mut s, mut e) = if op == 4 { (x, y) } else { (y, x) };
            for k in 0..4 {
                let (a, b, cc, dd) = (word(s, 0), word(s, 1), word(s, 2), word(s, 3));
                let (ee, f, g, h) = (word(e, 0), word(e, 1), word(e, 2), word(e, 3));
                let t = h.wrapping_add(ee.rotate_right(6) ^ ee.rotate_right(11) ^ ee.rotate_right(25)).wrapping_add(ee & f ^ !ee & g).wrapping_add(word(w, k));
                let r = t.wrapping_add(a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22)).wrapping_add(a & b ^ a & cc ^ b & cc);
                s = words([r, a, b, cc]);
                e = words([dd.wrapping_add(t), ee, f, g])
            }
            if op == 4 { s } else { e }
        }
        6 => {
            let t = [word(y, 1), word(y, 2), word(y, 3), word(w, 0)];
            let s1 = |v: u32| v.rotate_right(17) ^ v.rotate_right(19) ^ v >> 10;
            let mut r = [0; 4];
            for k in 0..4 { let from = if k < 2 { word(w, 2 + k as u32) } else { r[k - 2] }; r[k] = word(x, k as u32).wrapping_add(t[k]).wrapping_add(s1(from)) }
            words(r)
        }
        _ => return Err(Trap::Undefined),
    };
    Ok(())
}
fn sha_two(c: &mut Cpu, i: u32) -> R {
    let (d, n) = (bits(i, 0, 5) as usize, bits(i, 5, 5) as usize);
    let (x, y) = (c.v[d], c.v[n]);
    c.v[d] = match bits(i, 12, 5) {
        0 => (y as u32).rotate_left(30) as u128,
        1 => {
            let t = x ^ y >> 32;
            let r: Vec<u32> = (0..4).map(|k| word(t, k).rotate_left(1)).collect();
            words([r[0], r[1], r[2], r[3] ^ word(t, 0).rotate_left(2)])
        }
        2 => {
            let s0 = |v: u32| v.rotate_right(7) ^ v.rotate_right(18) ^ v >> 3;
            let next = [word(x, 1), word(x, 2), word(x, 3), word(y, 0)];
            words([0, 1, 2, 3].map(|k| word(x, k as u32).wrapping_add(s0(next[k]))))
        }
        _ => return Err(Trap::Undefined),
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements() {
        let v = 0xfedc_ba98_7654_3210_8000_7fff_0001_ffffu128;
        for s in 0..4 { for k in 0..16 >> s {
            let mut r = v;
            put(&mut r, s, k, el(v, s, k));
            assert_eq!(r, v);
            put(&mut r, s, k, 0);
            assert_eq!(v - r, (el(v, s, k) as u128) << ((8 << s) * k));
        } }
        assert_eq!((sel(v, 1, 0), num(v, 1, 0, true), sel(v, 1, 3), sel(v, 3, 1)), (-1, 0xffff, -0x8000, 0xfedc_ba98_7654_3210u64 as i64 as i128));
    }

    #[test]
    fn saturated() {
        for s in 0..4 {
            let n = 8 << s;
            for unsigned in [false, true] {
                let (low, high) = if unsigned { (0, (1i128 << n) - 1) } else { (-(1i128 << (n - 1)), (1i128 << (n - 1)) - 1) };
                for (x, want, qc) in [(low, low, 0), (high, high, 0), (0, 0, 0), (low - 1, low, QC), (high + 1, high, QC), (i128::MIN, low, QC), (i128::MAX, high, QC)] {
                    let mut flags = 0;
                    assert_eq!(saturate(x, s, unsigned, &mut flags), want as u64);
                    assert_eq!(flags, qc, "{x} in {n} bits, unsigned: {unsigned}");
                }
            }
        }
    }

    /// All shifts of all numbers of 8 bits, compared with multiplications and divisions.
    #[test]
    fn shifts() {
        let same = |a: i128, by: i32, round: bool, limit: Option<bool>| {
            let mut flags = 0;
            let r = shifted(a, by, 0, round, limit, &mut flags) as u8;
            let exact = if by >= 0 { a * (1i128 << by) } else { let d = 1i128 << -by; (a + if round { d / 2 } else { 0 }).div_euclid(d) };
            let want = match limit { None => exact, Some(true) => exact.clamp(0, 255), Some(false) => exact.clamp(-128, 127) };
            assert_eq!(r, want as u8, "{a} by {by}, rounded: {round}, limit: {limit:?}");
            assert_eq!(flags != 0, want != exact, "{a} by {by}, rounded: {round}, limit: {limit:?}");
        };
        for by in -20..=20 { for round in [false, true] {
            for a in -128..128 { same(a, by, round, None); same(a, by, round, Some(false)); same(a, by, round, Some(true)) }
            for a in 128..256 { same(a, by, round, None); same(a, by, round, Some(true)) }
        } }
    }

    /// Products of polynomials, whose coefficients are 0 and 1.
    #[test]
    fn polynomials() {
        assert_eq!(poly(3, 3, 8), 5);
        assert_eq!(poly(0xff, 0xff, 8), 0x5555);
        assert_eq!(poly(1 << 63, 1 << 63, 64), 1 << 126);
        let (a, b, c) = (0x1234_5678_9abc_def0, 0xfedc_ba98_7654_3210, 0x0f1e_2d3c_4b5a_6978);
        assert_eq!(poly(a, b, 64), poly(b, a, 64));
        assert_eq!(poly(a, b ^ c, 64), poly(a, b, 64) ^ poly(a, c, 64));
    }

    /// Twice the product, and the upper half of that.
    #[test]
    fn upper_halves() {
        for round in [false, true] { for x in [-32768i128, -32767, -300, -1, 0, 1, 300, 32767] { for y in [-32768i128, -5, 0, 1, 77, 32767] {
            let mut flags = 0;
            let exact = (2 * x * y + if round { 32768 } else { 0 }).div_euclid(65536);
            assert_eq!(high(x, y, 1, round, &mut flags) as i16 as i128, exact.min(32767));
            // Only -1 times -1 does not fit.
            assert_eq!(flags, if x == -32768 && y == -32768 { QC } else { 0 });
        } } }
    }

    #[test]
    fn constants() {
        for (mode, op, want) in [
            (0, false, 0x0000_00a5_0000_00a5), (2, true, 0x0000_a500_0000_a500), (4, false, 0x00a5_0000_00a5_0000), (6, false, 0xa500_0000_a500_0000),
            (8, false, 0x00a5_00a5_00a5_00a5), (10, false, 0xa500_a500_a500_a500), (12, false, 0x0000_a5ff_0000_a5ff), (13, false, 0x00a5_ffff_00a5_ffff),
            (14, false, 0xa5a5_a5a5_a5a5_a5a5), (14, true, 0xff00_ff00_00ff_00ff),
        ] { assert_eq!(constant(mode, op, 0xa5), want, "{mode} {op}") }
        assert_eq!(constant(15, false, 0x70), 0x3f80_0000_3f80_0000);
        assert_eq!(constant(15, true, 0x70), 1f64.to_bits());
    }
}
