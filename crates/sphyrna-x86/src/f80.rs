//! 80-bit floating point in software.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(C)]
pub struct F80 {
    /// With the leading one, unlike in the smaller formats.
    pub m: u64,
    /// Sign and exponent.
    pub se: u16,
}

const TOP: u64 = 1 << 63;
const BIAS: i32 = 16383;
pub const NAN: F80 = F80 { m: 3 << 62, se: 0xffff };
pub const ZERO: F80 = F80 { m: 0, se: 0 };
pub const ONE: F80 = F80 { m: TOP, se: BIAS as u16 };

/// How results are rounded, as the control word of x87 says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rounding {
    /// To nearest even, down, up, to zero.
    pub mode: u32,
    /// How many bits of the mantissa stay: 24, 53 or 64.
    pub bits: u32,
}
pub const NEAREST: Rounding = Rounding { mode: 0, bits: 64 };

impl Rounding {
    pub fn of(cw: u16) -> Rounding { Rounding { mode: cw as u32 >> 10 & 3, bits: match cw >> 8 & 3 { 0 => 24, 2 => 53, _ => 64 } } }
    /// One more in the last place? `half` is the first bit that is lost, `rest` if any other is set.
    fn up(self, neg: bool, odd: bool, half: bool, rest: bool) -> bool {
        match self.mode { 0 => half && (rest || odd), 1 => neg && (half || rest), 2 => !neg && (half || rest), _ => false }
    }
    /// What is too large becomes infinite, or the largest number.
    fn to_infinity(self, neg: bool) -> bool { match self.mode { 0 => true, 1 => neg, 2 => !neg, _ => false } }

    /// `m` stands for 1.something times 2^(e - BIAS), if its top bit is the one before the point.
    fn round(self, neg: bool, mut e: i32, mut m: u128) -> F80 {
        let s = (neg as u16) << 15;
        if m == 0 { return F80 { m: 0, se: s } }
        let z = m.leading_zeros();
        m <<= z;
        e -= z as i32;
        if e <= 0 {
            let k = (1 - e).min(127) as u32;
            m = m >> k | (m & ((1 << k) - 1) != 0) as u128;
            e = 0;
        }
        let drop = 128 - self.bits;
        let one = 1u64 << (64 - self.bits);
        let (hi, half, rest) = ((m >> 64) as u64 & !(one - 1), m >> (drop - 1) & 1 != 0, m & ((1 << (drop - 1)) - 1) != 0);
        let hi = if self.up(neg, hi & one != 0, half, rest) {
            let (h, over) = hi.overflowing_add(one);
            if over { e += 1; TOP } else { h }
        } else { hi };
        if e == 0 && hi & TOP != 0 { e = 1 }
        if e >= 0x7fff { return if self.to_infinity(neg) { F80 { m: TOP, se: s | 0x7fff } } else { F80 { m: !(one - 1), se: s | 0x7ffe } } }
        F80 { m: hi, se: s | e as u16 }
    }
    /// A zero as the sum of numbers that are not.
    fn nothing(self) -> F80 { F80 { m: 0, se: ((self.mode == 1) as u16) << 15 } }
}

impl F80 {
    pub fn neg(self) -> bool { self.se >> 15 != 0 }
    fn exp(self) -> i32 { (self.se & 0x7fff) as i32 }
    /// Without the leading one, where there must be one: nothing since the 80287 takes that for a number.
    pub fn is_invalid(self) -> bool { self.exp() != 0 && self.m >> 63 == 0 }
    pub fn is_nan(self) -> bool { self.exp() == 0x7fff && self.m != TOP || self.is_invalid() }
    pub fn is_inf(self) -> bool { self.exp() == 0x7fff && self.m == TOP }
    pub fn is_zero(self) -> bool { self.m == 0 && self.exp() == 0 }
    pub fn is_denormal(self) -> bool { self.exp() == 0 && self.m != 0 }
    pub fn chs(self) -> F80 { F80 { se: self.se ^ 0x8000, ..self } }
    pub fn abs(self) -> F80 { F80 { se: self.se & 0x7fff, ..self } }
    fn quiet(self) -> F80 { if self.is_invalid() { NAN } else { F80 { m: self.m | 3 << 62, ..self } } }
    /// Exponent and mantissa with the leading one in place.
    fn norm(self) -> (i32, u64) {
        let z = self.m.leading_zeros();
        (self.exp().max(1) - z as i32, self.m << (z & 63))
    }
    /// x87 rule: a quiet one rather than a signalling one, otherwise the NaN with the larger mantissa.
    fn nan2(self, b: F80) -> F80 {
        if self.is_invalid() || b.is_invalid() { return NAN }
        match (self.is_nan(), b.is_nan()) {
            (true, true) if (self.m ^ b.m) >> 62 & 1 != 0 => if self.m >> 62 & 1 != 0 { self } else { b },
            (true, true) => { let (x, y) = (self.quiet(), b.quiet()); if x.m > y.m || x.m == y.m && !x.neg() { x } else { y } }
            (true, false) => self.quiet(),
            _ => b.quiet(),
        }
    }

    /// The same number with no more bits than wanted.
    pub fn fit(self, c: Rounding) -> F80 {
        if self.is_nan() || self.is_inf() || self.is_zero() { return self }
        let (e, m) = self.norm();
        c.round(self.neg(), e, (m as u128) << 64)
    }
    pub fn add(self, b: F80, c: Rounding) -> F80 {
        if self.is_nan() || b.is_nan() { return self.nan2(b) }
        if self.is_inf() { return if b.is_inf() && self.neg() != b.neg() { NAN } else { self } }
        if b.is_inf() { return b }
        if self.is_zero() && b.is_zero() { return if self.neg() == b.neg() { self } else { c.nothing() } }
        if self.is_zero() { return b.fit(c) }
        if b.is_zero() { return self.fit(c) }
        let ((mut e, mut x), (mut f, mut y)) = (self.norm(), b.norm());
        let (mut s, mut t) = (self.neg(), b.neg());
        if (f, y) > (e, x) { (e, x, f, y) = (f, y, e, x); (s, t) = (t, s) }
        let k = (e - f).min(127) as u32;
        let (p, q) = ((x as u128) << 62, (y as u128) << 62);
        let q = q >> k | (q & ((1u128 << k) - 1) != 0) as u128;
        let r = if s == t { p + q } else { p - q };
        if r == 0 { return c.nothing() }
        // The top bit of `x` is at 125.
        c.round(s, e + 2, r)
    }
    pub fn sub(self, b: F80, c: Rounding) -> F80 { if b.is_nan() { self.nan2(b) } else { self.add(b.chs(), c) } }
    pub fn mul(self, b: F80, c: Rounding) -> F80 {
        if self.is_nan() || b.is_nan() { return self.nan2(b) }
        let s = self.neg() != b.neg();
        if self.is_inf() || b.is_inf() {
            return if self.is_zero() || b.is_zero() { NAN } else { F80 { m: TOP, se: (s as u16) << 15 | 0x7fff } };
        }
        if self.is_zero() || b.is_zero() { return F80 { m: 0, se: (s as u16) << 15 } }
        let ((e, x), (f, y)) = (self.norm(), b.norm());
        c.round(s, e + f - BIAS + 1, x as u128 * y as u128)
    }
    pub fn div(self, b: F80, c: Rounding) -> F80 {
        if self.is_nan() || b.is_nan() { return self.nan2(b) }
        let s = self.neg() != b.neg();
        let sign = (s as u16) << 15;
        if self.is_inf() { return if b.is_inf() { NAN } else { F80 { m: TOP, se: sign | 0x7fff } } }
        if b.is_inf() { return F80 { m: 0, se: sign } }
        if b.is_zero() { return if self.is_zero() { NAN } else { F80 { m: TOP, se: sign | 0x7fff } } }
        if self.is_zero() { return F80 { m: 0, se: sign } }
        let ((e, x), (f, y)) = (self.norm(), b.norm());
        // Two digits in base 2^64, then a bit for the rest.
        let n = (x as u128) << 63;
        let (q, r) = (n / y as u128, n % y as u128);
        let r = r << 62;
        let (q2, r2) = (r / y as u128, r % y as u128);
        c.round(s, e - f + BIAS + 1, (q << 63) | q2 << 1 | (r2 != 0) as u128)
    }
    pub fn sqrt(self, c: Rounding) -> F80 {
        if self.is_nan() { return self.quiet() }
        if self.is_zero() { return self }
        if self.neg() { return NAN }
        if self.is_inf() { return self }
        let (e, x) = self.norm();
        let u = e - BIAS;
        let n = if u & 1 == 0 { (x as u128) << 63 } else { (x as u128) << 64 };
        let q = isqrt(n);
        let r = n - q * q;
        // Above the middle to the next value if r > q; never exactly in the middle.
        c.round(false, (u >> 1) + BIAS, q << 64 | if r > q { TOP as u128 + 1 } else { (r != 0) as u128 })
    }
    /// None if unordered.
    pub fn cmp(self, b: F80) -> Option<std::cmp::Ordering> {
        use std::cmp::Ordering::*;
        if self.is_nan() || b.is_nan() { return None }
        if self.is_zero() && b.is_zero() { return Some(Equal) }
        if self.neg() != b.neg() { return Some(if self.neg() { Less } else { Greater }) }
        let key = |v: F80| if v.is_zero() { (i32::MIN, 0) } else if v.is_inf() { (i32::MAX, 0) } else { v.norm() };
        let o = key(self).cmp(&key(b));
        Some(if self.neg() { o.reverse() } else { o })
    }

    /// To a whole number. mode as in the control word: nearest, down, up, to zero.
    pub fn round_int(self, mode: u32) -> F80 {
        if self.is_nan() { return self.quiet() }
        if self.is_zero() || self.is_inf() { return self }
        let (e, m) = self.norm();
        let frac = 63 - (e - BIAS);
        if frac <= 0 { return self }
        let s = self.neg();
        let (whole, half, rest) = if frac > 64 { (0, false, true) } else {
            let v = m as u128;
            ((v >> frac) as u64, v >> (frac - 1) & 1 != 0, v & ((1u128 << (frac - 1)) - 1) != 0)
        };
        let up = Rounding { mode, bits: 64 }.up(s, whole & 1 != 0, half, rest);
        let r = whole as u128 + up as u128;
        if r == 0 { return F80 { m: 0, se: (s as u16) << 15 } }
        NEAREST.round(s, BIAS + 127, r)
    }
    pub fn from_i64(v: i64) -> F80 { NEAREST.round(v < 0, BIAS + 127, v.unsigned_abs() as u128) }
    /// Rounds; gives the lowest number of `bits` bits for what does not fit.
    pub fn to_int(self, mode: u32, bits: u32) -> i64 {
        let bad = -1i64 << (bits - 1);
        if self.is_nan() || self.is_inf() { return bad }
        let v = self.round_int(mode);
        if v.is_zero() { return 0 }
        let (e, m) = v.norm();
        let k = 63 - (e - BIAS);
        if k < 0 { return bad }
        let a = (m >> k.min(63)) as i128;
        let a = if v.neg() { -a } else { a };
        if a < bad as i128 || a > !bad as i128 { bad } else { a as i64 }
    }
    pub fn from_f64(v: f64) -> F80 {
        let b = v.to_bits();
        let (s, e, f) = (b >> 63 != 0, (b >> 52 & 0x7ff) as i32, b & ((1 << 52) - 1));
        let se = (s as u16) << 15;
        match e {
            0x7ff => F80 { m: TOP | f << 11 | if f != 0 { 1 << 62 } else { 0 }, se: se | 0x7fff },
            0 if f == 0 => F80 { m: 0, se },
            _ => NEAREST.round(s, e.max(1) - 1023 + BIAS, ((if e != 0 { 1 << 52 } else { 0 } | f) as u128) << 75),
        }
    }
    /// To a format with `mant` bits after the point and an exponent of `exp` bits.
    fn small(self, mant: u32, exp: u32, c: Rounding) -> u64 {
        let neg = self.neg();
        if self.is_invalid() { return NAN.small(mant, exp, c) }
        let s = (self.neg() as u64) << (mant + exp);
        let top = (1u64 << exp) - 1;
        if self.is_nan() { return s | top << mant | 1 << (mant - 1) | self.m << 1 >> (64 - mant) }
        if self.is_inf() { return s | top << mant }
        if self.is_zero() { return s }
        let (e, m) = self.norm();
        let mut e = e - BIAS + (1 << (exp - 1)) - 1;
        if e >= top as i32 { return s | (top << mant) - !c.to_infinity(neg) as u64 }
        // Keep `mant` + 1 bits, fewer for a denormal.
        let drop = (63 - mant + if e <= 0 { (1 - e) as u32 } else { 0 }).min(66);
        if e <= 0 { e = 1 }
        let v = m as u128;
        let (q, half, rest) = ((v >> drop) as u64, v >> (drop - 1) & 1 != 0, v & ((1u128 << (drop - 1)) - 1) != 0);
        let q = q + c.up(neg, q & 1 != 0, half, rest) as u64;
        // A carry goes into the exponent by itself.
        let r = ((e as u64 - 1) << mant) + q;
        s | if r >> mant >= top { (top << mant) - !c.to_infinity(neg) as u64 } else { r }
    }
    pub fn to_f64(self) -> f64 { f64::from_bits(self.double(NEAREST)) }
    pub fn to_f32(self) -> f32 { f32::from_bits(self.single(NEAREST)) }
    pub fn double(self, c: Rounding) -> u64 { self.small(52, 11, c) }
    pub fn single(self, c: Rounding) -> u32 { self.small(23, 8, c) as u32 }

    /// 2^n times the value.
    pub fn scale(self, n: i64, c: Rounding) -> F80 {
        if self.is_nan() || self.is_inf() || self.is_zero() { return self }
        let (e, m) = self.norm();
        Rounding { bits: 64, ..c }.round(self.neg(), (e as i64 + n.clamp(-70000, 70000)) as i32, (m as u128) << 64)
    }
    /// The remainder and the low bits of the quotient, rounded to zero or (`near`) to nearest.
    pub fn rem(self, b: F80, near: bool) -> (F80, u64) {
        if self.is_nan() || b.is_nan() { return (self.nan2(b), 0) }
        if self.is_inf() || b.is_zero() { return (NAN, 0) }
        if b.is_inf() || self.is_zero() { return (self, 0) }
        let ((e, x), (f, y)) = (self.norm(), b.norm());
        if e < f - 1 { return (self, 0) }
        let (mut r, y, mut q) = (x as u128, y as u128, 0u64);
        // Below: e == f - 1, where only rounding to nearest can matter.
        if e >= f { for k in 0..=(e - f) {
            if k > 0 { r <<= 1; q <<= 1 }
            if r >= y { r -= y; q |= 1 }
        } }
        let at = e.min(f);
        let mut s = self.neg();
        if near {
            let (r2, y2) = if e < f { (r, y << 1) } else { (r, y) };
            if r2 * 2 > y2 || r2 * 2 == y2 && q & 1 != 0 { r = y2 - r2; q += 1; s = !s }
        }
        if r == 0 { return (F80 { m: 0, se: (self.neg() as u16) << 15 }, q) }
        (NEAREST.round(s, at + 64, r), q)
    }
}

fn isqrt(n: u128) -> u128 {
    let mut x = (n as f64).sqrt() as u128;
    for _ in 0..4 { if x == 0 { break } x = (x + n / x) >> 1 }
    while x.checked_mul(x).is_none_or(|s| s > n) { x -= 1 }
    while (x + 1).checked_mul(x + 1).is_some_and(|s| s <= n) { x += 1 }
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    const V: [f64; 16] = [0.0, -0.0, 1.0, -1.0, 1.5, 0.1, -3.7, 1e300, 1e-300, 5e-324, -2.5, 3.5, f64::INFINITY, 4503599627370497.5, 1e10, 7.0];

    #[test]
    fn doubles_survive() {
        for v in V { assert_eq!(F80::from_f64(v).to_f64().to_bits(), v.to_bits(), "{v}") }
        assert!(F80::from_f64(f64::NAN).to_f64().is_nan());
        for v in V { assert_eq!(F80::from_f64(v).to_f32().to_bits(), (v as f32).to_bits(), "{v}") }
    }
    #[test]
    fn too_large() {
        for e in [0x43ff, 0x4fff, 0x7ffe] {
            let v = F80 { m: 3 << 62, se: e | 0x8000 };
            assert_eq!((v.to_f64(), v.to_f32()), (f64::NEG_INFINITY, f32::NEG_INFINITY));
            assert_eq!(f64::from_bits(v.double(Rounding { mode: 2, bits: 64 })), f64::MIN);
        }
    }
    #[test]
    fn ways_of_rounding() {
        let third = |mode, bits| ONE.div(F80::from_i64(3), Rounding { mode, bits }).m;
        assert_eq!([third(0, 64), third(1, 64), third(2, 53), third(3, 53), third(0, 24)],
            [0xaaaa_aaaa_aaaa_aaab, 0xaaaa_aaaa_aaaa_aaaa, 0xaaaa_aaaa_aaaa_b000, 0xaaaa_aaaa_aaaa_a800, 0xaaaa_ab00_0000_0000]);
    }
    /// With 24-bit operands the double result is the exact one rounded once or twice the same way.
    #[test]
    fn arithmetic_like_f32() {
        let f = |a: f64| F80::from_f64(a);
        for a in V { for b in V {
            let (a, b) = (a as f32 as f64, b as f32 as f64);
            for (n, x, y) in [("+", f(a).add(f(b), NEAREST), a + b), ("-", f(a).sub(f(b), NEAREST), a - b), ("*", f(a).mul(f(b), NEAREST), a * b), ("/", f(a).div(f(b), NEAREST), a / b)] {
                let x = x.to_f32();
                assert!(x.is_nan() && y.is_nan() || x.to_bits() == (y as f32).to_bits(), "{a} {n} {b}: {x}, not {y}")
            }
            if b != 0.0 && a.is_finite() && b.is_finite() { assert_eq!(f(a).rem(f(b), false).0.to_f64().to_bits(), (a % b).to_bits(), "{a} % {b}") }
            assert_eq!(f(a).cmp(f(b)), a.partial_cmp(&b));
        } }
        for a in V { if a >= 0.0 { assert_eq!(f(a).sqrt(NEAREST).to_f32(), a.sqrt() as f32) } }
    }
    #[test]
    fn whole_roots() {
        for r in [0u128, 1, 2, 3, 1000, u32::MAX as u128, 1 << 32, (1 << 63) + 12345, u64::MAX as u128] {
            assert_eq!(isqrt(r * r), r);
            assert_eq!(isqrt(r * r + 2 * r), r);
            if r > 0 { assert_eq!(isqrt(r * r - 1), r - 1) }
        }
    }
    #[test]
    fn integers() {
        for v in [0i64, 1, -1, i64::MAX, i64::MIN, 123456789012345678] { assert_eq!(F80::from_i64(v).to_int(0, 64), v) }
        let r = |v: f64, m| F80::from_f64(v).to_int(m, 32);
        assert_eq!([r(2.5, 0), r(3.5, 0), r(-2.5, 1), r(2.1, 2), r(-2.9, 3), r(0.4, 0), r(1e10, 0)], [2, 4, -3, 3, -2, 0, i32::MIN as i64]);
        // More than a double can hold: 1/3 to 64 bits.
        assert_eq!(ONE.div(F80::from_i64(3), NEAREST), F80 { m: 0xaaaa_aaaa_aaaa_aaab, se: 0x3ffd });
        assert_eq!(F80::from_i64(2).sqrt(NEAREST), F80 { m: 0xb504_f333_f9de_6484, se: 0x3fff });
    }
}
