//! Floating-point numbers as arm64 calculates with them: its rules for NaN, its rounding and its status flags.
use std::cmp::Ordering;

pub const INVALID: u32 = 1;
pub const DIVIDE: u32 = 2;
pub const OVERFLOW: u32 = 4;
pub const INEXACT: u32 = 16;

/// A way to round to a whole number, as FPCR says it, and one more.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Round { Even, Up, Down, Zero, Away }
impl Round { pub fn of(n: u32) -> Round { [Round::Even, Round::Up, Round::Down, Round::Zero][n as usize & 3] } }

pub trait Float: Copy + PartialOrd + std::ops::Add<Output = Self> + std::ops::Sub<Output = Self> + std::ops::Mul<Output = Self> + std::ops::Div<Output = Self> + std::ops::Neg<Output = Self> {
    /// Bits of the fraction.
    const F: u32;
    const BITS: u32;
    fn of(v: u64) -> Self;
    fn raw(self) -> u64;
    fn root(self) -> Self;
    fn fused(self, b: Self, c: Self) -> Self;
    fn round(self, r: Round) -> Self;
    fn wide(self) -> f64;
}
macro_rules! float { ($t:ident, $u:ty, $f:expr, $b:expr) => { impl Float for $t {
    const F: u32 = $f;
    const BITS: u32 = $b;
    fn of(v: u64) -> Self { <$t>::from_bits(v as $u) }
    fn raw(self) -> u64 { self.to_bits() as u64 }
    fn root(self) -> Self { self.sqrt() }
    fn fused(self, b: Self, c: Self) -> Self { self.mul_add(b, c) }
    fn round(self, r: Round) -> Self { match r { Round::Even => self.round_ties_even(), Round::Up => self.ceil(), Round::Down => self.floor(), Round::Zero => self.trunc(), Round::Away => <$t>::round(self) } }
    fn wide(self) -> f64 { self as f64 }
} } }
float!(f32, u32, 23, 32);
float!(f64, u64, 52, 64);

const fn ones<T: Float>() -> u64 { (1 << (T::BITS - 1 - T::F)) - 1 }
pub fn quiet<T: Float>() -> u64 { (ones::<T>() << 1 | 1) << (T::F - 1) }
pub fn infinity<T: Float>() -> u64 { ones::<T>() << T::F }
pub fn sign<T: Float>() -> u64 { 1 << (T::BITS - 1) }
pub fn is_nan<T: Float>(v: u64) -> bool { v & !sign::<T>() > infinity::<T>() }
pub fn is_signalling<T: Float>(v: u64) -> bool { is_nan::<T>(v) && v >> (T::F - 1) & 1 == 0 }

/// The NaN that an operation gives because of its operands, the first of them being the most important.
pub fn from_nan<T: Float>(v: &[u64], flags: &mut u32) -> Option<u64> {
    let q = 1 << (T::F - 1);
    if let Some(x) = v.iter().find(|x| is_signalling::<T>(**x)) { *flags |= INVALID; return Some(x | q) }
    v.iter().find(|x| is_nan::<T>(**x)).copied()
}
fn done<T: Float>(r: T, flags: &mut u32) -> u64 {
    let r = r.raw();
    if is_nan::<T>(r) { *flags |= INVALID; quiet::<T>() } else { r }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op { Add, Sub, Mul, Div, Mulx, NegMul, Max, Min, MaxNum, MinNum, Abd, Recps, Rsqrts }

pub fn two<T: Float>(op: Op, a: u64, b: u64, flags: &mut u32) -> u64 {
    if matches!(op, Op::Recps | Op::Rsqrts) {
        let a = a ^ sign::<T>();
        if let Some(n) = from_nan::<T>(&[a, b], flags) { return n }
        let (inf, s) = (infinity::<T>(), sign::<T>());
        let two = |n: f64| T::of(if T::BITS == 64 { n.to_bits() } else { (n as f32).to_bits() as u64 });
        let zero = |v: u64| v & !s == 0;
        let is_inf = |v: u64| v & !s == inf;
        let mixed = is_inf(a) && zero(b) || zero(a) && is_inf(b);
        let any = is_inf(a) || is_inf(b);
        let r = if op == Op::Recps { if mixed { two(2.0) } else if any { return inf | (a ^ b) & s } else { T::of(a).fused(T::of(b), two(2.0)) } }
        else if mixed { two(1.5) } else if any { return inf | (a ^ b) & s }
        else if zero(a) || zero(b) { two(1.5) }
        // Halved before, not after, so that nothing gets too large. The smallest numbers lose a bit that does not matter next to 1.5.
        // One of the two only: halving the other could say that something was lost.
        else {
            let (half, whole) = if a << (65 - T::BITS) >> (65 - T::BITS + T::F) > 1 { (a, b) } else { (b, a) };
            (T::of(std::hint::black_box(half)) / two(2.0)).fused(T::of(whole), two(1.5))
        };
        return r.raw()
    }
    if matches!(op, Op::MaxNum | Op::MinNum) && !is_signalling::<T>(a) && !is_signalling::<T>(b) {
        match (is_nan::<T>(a), is_nan::<T>(b)) { (true, false) => return b, (false, true) => return a, _ => {} }
    }
    if let Some(n) = from_nan::<T>(&[a, b], flags) { return if op == Op::NegMul { n ^ sign::<T>() } else if op == Op::Abd { n & !sign::<T>() } else { n } }
    let (x, y) = (T::of(a), T::of(b));
    let r = match op {
        Op::Add => x + y,
        Op::Sub => x - y,
        Op::Mul => x * y,
        Op::NegMul => { let r = done(x * y, flags); return r ^ sign::<T>() }
        Op::Abd => { let r = done(x - y, flags); return r & !sign::<T>() }
        Op::Div => {
            if b & !sign::<T>() == 0 && a & !sign::<T>() != 0 && a & !sign::<T>() != infinity::<T>() { *flags |= DIVIDE }
            x / y
        }
        Op::Mulx => {
            let (s, inf) = (sign::<T>(), infinity::<T>());
            if a & !s == 0 && b & !s == inf || b & !s == 0 && a & !s == inf {
                return (a ^ b) & s | if T::BITS == 64 { 2f64.to_bits() } else { 2f32.to_bits() as u64 }
            }
            x * y
        }
        Op::Max | Op::MaxNum => return if a & b & sign::<T>() == 0 && a | b == sign::<T>() { 0 } else if x > y { a } else { b },
        Op::Min | Op::MinNum => return if (a | b) == sign::<T>() { sign::<T>() } else if x < y { a } else { b },
        _ => unreachable!(),
    };
    done(r, flags)
}

/// a + n × m.
pub fn fused<T: Float>(a: u64, n: u64, m: u64, flags: &mut u32) -> u64 {
    let (s, inf) = (sign::<T>(), infinity::<T>());
    let bad = n & !s == inf && m & !s == 0 || m & !s == inf && n & !s == 0;
    if bad && is_nan::<T>(a) && !is_signalling::<T>(a) { *flags |= INVALID; return quiet::<T>() }
    if let Some(r) = from_nan::<T>(&[a, n, m], flags) { return r }
    done(T::of(n).fused(T::of(m), T::of(a)), flags)
}
pub fn root<T: Float>(a: u64, flags: &mut u32) -> u64 {
    if let Some(n) = from_nan::<T>(&[a], flags) { return n }
    done(T::of(a).root(), flags)
}
pub fn round<T: Float>(a: u64, how: Round, exact: bool, flags: &mut u32) -> u64 {
    if let Some(n) = from_nan::<T>(&[a], flags) { return n }
    let r = T::of(a).round(how);
    if exact && T::of(a) != r { *flags |= INEXACT }
    // A zero keeps the sign of the number.
    r.raw() | a & sign::<T>()
}
/// N, Z, C and V of a comparison.
pub fn compare<T: Float>(a: u64, b: u64, signal: bool, flags: &mut u32) -> u32 {
    if is_signalling::<T>(a) || is_signalling::<T>(b) || signal && (is_nan::<T>(a) || is_nan::<T>(b)) { *flags |= INVALID }
    match T::of(a).partial_cmp(&T::of(b)) { None => 3, Some(Ordering::Less) => 8, Some(Ordering::Equal) => 6, Some(Ordering::Greater) => 2 }
}

/// 2 to the power of `n`, without the host's status flags.
fn power(n: i32) -> f64 { f64::from_bits(((n + 1023) as u64) << 52) }

/// To a whole number of `n` bits after a multiplication by 2 to the power of `scale`; numbers out of its range become the nearest.
pub fn to_int<T: Float>(a: u64, how: Round, scale: u32, n: u32, is_signed: bool, flags: &mut u32) -> u64 {
    if is_nan::<T>(a) { *flags |= INVALID; return 0 }
    let v = T::of(a).wide();
    let x = v * power(scale as i32);
    let r = Float::round(x, how);
    let cut = |v: u64| if n == 64 { v } else { v & ((1 << n) - 1) };
    let top = power((n - is_signed as u32) as i32);
    let low = if is_signed { -top } else { 0.0 };
    if r >= top || r < low {
        *flags |= INVALID;
        return cut(match (r > 0.0, is_signed) { (true, true) => (1 << (n - 1)) - 1, (true, false) => u64::MAX, (false, true) => 1 << (n - 1), _ => 0 })
    }
    if r != x { *flags |= INEXACT }
    cut(if is_signed { r as i64 as u64 } else { r as u64 })
}
/// From a whole number of 64 bits, divided by 2 to the power of `scale`.
pub fn from_int<T: Float>(v: u64, is_signed: bool, scale: u32) -> u64 {
    use std::hint::black_box;
    // Without `black_box` the compiler may do both and choose, and then the flags are those of both.
    if T::BITS == 64 {
        let r = if is_signed { black_box(v) as i64 as f64 } else { black_box(v) as f64 };
        (r / power(scale as i32)).to_bits()
    } else {
        let r = if is_signed { black_box(v) as i64 as f32 } else { black_box(v) as f32 };
        (r / power(scale as i32) as f32).to_bits() as u64
    }
}

pub fn widen(a: u32, flags: &mut u32) -> u64 {
    let a = a as u64;
    if is_nan::<f32>(a) { if is_signalling::<f32>(a) { *flags |= INVALID } return (a >> 31) << 63 | 0x7ff8 << 48 | (a & 0x3f_ffff) << 29 }
    (f32::from_bits(a as u32) as f64).to_bits()
}
pub fn narrow(a: u64, flags: &mut u32) -> u32 {
    if is_nan::<f64>(a) { if is_signalling::<f64>(a) { *flags |= INVALID } return ((a >> 63) << 31 | 0x7fc0_0000 | a >> 29 & 0x3f_ffff) as u32 }
    (f64::from_bits(a) as f32).to_bits()
}
/// Rounded so that a later rounding to even fewer bits is right.
pub fn narrow_odd(a: u64, flags: &mut u32) -> u32 {
    if is_nan::<f64>(a) || a << 1 == 0 || a << 1 == 0x7ff << 53 { return narrow(a, flags) }
    let v = f64::from_bits(a);
    let r = v as f32;
    if r as f64 == v { return r.to_bits() }
    *flags |= if r.is_infinite() { INEXACT | OVERFLOW } else { INEXACT };
    // Towards zero, then the last bit set.
    let low = if (r as f64).abs() > v.abs() { r.to_bits() - 1 } else { r.to_bits() };
    low | 1
}
pub fn half_to_single(h: u32, flags: &mut u32) -> u32 {
    let (s, e, f) = ((h >> 15 & 1) << 31, h >> 10 & 31, h & 0x3ff);
    match e {
        31 if f == 0 => s | 0x7f80_0000,
        31 => { if f & 0x200 == 0 { *flags |= INVALID } s | 0x7fc0_0000 | f << 13 }
        0 => s | (f as f32 / (1 << 24) as f32).to_bits(),
        _ => s | (e + 112) << 23 | f << 13,
    }
}
/// From a double, or a single made wider, which is exact.
pub fn to_half(a: u64, how: Round, flags: &mut u32) -> u32 {
    let s = (a >> 63) as u32;
    let sign = s << 15;
    if is_nan::<f64>(a) { if is_signalling::<f64>(a) { *flags |= INVALID } return sign | 0x7e00 | (a >> 42 & 0x1ff) as u32 }
    let v = f64::from_bits(a).abs();
    if v.is_infinite() { return sign | 0x7c00 }
    if v == 0.0 { return sign }
    let e = ((v.to_bits() >> 52) as i32 - 1023).max(-14);
    // A whole number of units in the last place.
    let u = v * power(10 - e);
    let how = match (how, s) { (Round::Up, 1) => Round::Zero, (Round::Down, 0) => Round::Zero, (Round::Down, 1) => Round::Up, (h, _) => h };
    let r = Float::round(u, how);
    if r != u { *flags |= INEXACT }
    let r = r as u32;
    // The hidden bit of the fraction adds one to the exponent, as does a carry out of the fraction.
    let b = ((e + 14) as u32) << 10;
    let b = b + r;
    if b >= 0x7c00 { *flags |= 4 | INEXACT; return sign | if how == Round::Zero { 0x7bff } else { 0x7c00 } }
    sign | b
}

fn recip(a: u32) -> u64 { let b = (1 << 19) / (a * 2 + 1); ((b + 1) / 2) as u64 }
fn rsqrt(a: u32) -> u64 {
    let a = if a < 256 { a * 2 + 1 } else { ((a >> 1 << 1) + 1) * 2 };
    let mut b = 512;
    while a * (b + 1) * (b + 1) < 1 << 28 { b += 1 }
    ((b + 1) / 2) as u64
}
pub fn recip_int(v: u32) -> u32 { if v >> 31 == 0 { u32::MAX } else { (recip(v >> 23) << 23) as u32 } }
pub fn rsqrt_int(v: u32) -> u32 { if v >> 30 == 0 { u32::MAX } else { (rsqrt(v >> 23) << 23) as u32 } }

/// The fraction as if it had 52 bits, and the exponent.
fn parts<T: Float>(a: u64) -> (i64, u64) { ((a >> T::F & ones::<T>()) as i64, (a & ((1 << T::F) - 1)) << (52 - T::F)) }
const F52: u64 = (1 << 52) - 1;
pub fn recip_estimate<T: Float>(a: u64, how: Round, flags: &mut u32) -> u64 {
    if let Some(n) = from_nan::<T>(&[a], flags) { return n }
    let (s, inf) = (a & sign::<T>(), infinity::<T>());
    if a == s | inf { return s }
    if a == s { *flags |= DIVIDE; return s | inf }
    let (mut e, mut f) = parts::<T>(a);
    let bias = ones::<T>() as i64 >> 1;
    if e == 0 && f >> 50 == 0 {
        *flags |= 4 | INEXACT;
        let over = match how { Round::Up => s == 0, Round::Down => s != 0, Round::Zero => false, _ => true };
        return s | if over { inf } else { inf - 1 }
    }
    if e == 0 { if f >> 51 == 0 { e = -1; f = f << 2 & F52 } else { f = f << 1 & F52 } }
    let r = recip((1 << 8 | f >> 44) as u32);
    e = 2 * bias - 1 - e;
    let mut f = (r & 0xff) << 44;
    if e == 0 { f = 1 << 51 | f >> 1 } else if e == -1 { f = 1 << 50 | f >> 2; e = 0 }
    s | (e as u64) << T::F | f >> (52 - T::F)
}
pub fn rsqrt_estimate<T: Float>(a: u64, flags: &mut u32) -> u64 {
    if let Some(n) = from_nan::<T>(&[a], flags) { return n }
    let (s, inf) = (a & sign::<T>(), infinity::<T>());
    if a == s { *flags |= DIVIDE; return s | inf }
    if s != 0 { *flags |= INVALID; return quiet::<T>() }
    if a == inf { return 0 }
    let (mut e, mut f) = parts::<T>(a);
    let bias = ones::<T>() as i64 >> 1;
    if e == 0 { while f >> 51 == 0 { f <<= 1; e -= 1 } f = f << 1 & F52 }
    let scaled = if e & 1 == 0 { 1 << 8 | f >> 44 } else { 1 << 7 | f >> 45 };
    let e = (3 * bias - 1 - e) / 2;
    (e as u64) << T::F | (rsqrt(scaled as u32) & 0xff) << (T::F - 8)
}

/// The constant of `fmov` with 8 bits.
pub fn constant<T: Float>(v: u32) -> u64 {
    let (s, b, low) = ((v >> 7) as u64, v >> 6 & 1 != 0, (v & 0x3f) as u64);
    let e = T::BITS - 1 - T::F;
    let exponent = if b { ((1u64 << (e - 3)) - 1) << 2 } else { 1 << (e - 1) } | low >> 4;
    s << (T::BITS - 1) | exponent << T::F | (low & 15) << (T::F - 4)
}

/// The host's rounding and status while it calculates for the guest.
pub struct Host(u32);
impl Host {
    #[cfg(target_arch = "x86_64")]
    pub fn enter(fpcr: u32) -> Host {
        let round = [0u32, 2, 1, 3][(fpcr >> 22 & 3) as usize] << 13;
        let new = 0x1f80 | round | if fpcr >> 24 & 1 != 0 { 0x8040 } else { 0 };
        let mut old = 0u32;
        // SAFETY: only rounding and status change, and `leave` puts them back.
        unsafe { std::arch::asm!("stmxcsr [{o}]", "ldmxcsr [{n}]", o = in(reg) &mut old, n = in(reg) &new) }
        Host(old)
    }
    /// Says what happened since `enter`, as FPSR does.
    #[cfg(target_arch = "x86_64")]
    pub fn leave(self) -> u32 {
        let mut s = 0u32;
        // SAFETY: as above.
        unsafe { std::arch::asm!("stmxcsr [{s}]", "ldmxcsr [{o}]", s = in(reg) &mut s, o = in(reg) &self.0) }
        // Invalid, divide by zero, overflow, underflow and inexact; between the first two is "denormal", which arm64 has elsewhere.
        s & 1 | s >> 1 & 0x1e
    }
    #[cfg(target_arch = "aarch64")]
    pub fn enter(fpcr: u32) -> Host {
        let old: u64;
        // SAFETY: only rounding and status change, and `leave` puts them back.
        unsafe { std::arch::asm!("mrs {o}, fpcr", "msr fpcr, {n}", "msr fpsr, xzr", o = out(reg) old, n = in(reg) (fpcr & 0x1c0_0000) as u64) }
        Host(old as u32)
    }
    #[cfg(target_arch = "aarch64")]
    pub fn leave(self) -> u32 {
        let s: u64;
        // SAFETY: as above.
        unsafe { std::arch::asm!("mrs {s}, fpsr", "msr fpcr, {o}", s = out(reg) s, o = in(reg) self.0 as u64) }
        s as u32 & 0x1f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    const NAN: u64 = 0x7ff8_0000_0000_0000;
    /// Not quiet, and another payload.
    const SIGNALLING: u64 = 0x7ff0_0000_0000_0123;
    fn two64(op: Op, a: f64, b: f64) -> (f64, u32) { let mut f = 0; let r = two::<f64>(op, a.to_bits(), b.to_bits(), &mut f); (f64::from_bits(r), f) }

    #[test]
    fn numbers_that_are_none() {
        let own = NAN | 0x55 | 1 << 63;
        let mut f = 0;
        // The first operand counts, but one that signals comes before others, and is quiet then.
        assert_eq!((two::<f64>(Op::Add, own, NAN, &mut f), f), (own, 0));
        assert_eq!((two::<f64>(Op::Mul, 0, own, &mut f), f), (own, 0));
        assert_eq!((two::<f64>(Op::Add, own, SIGNALLING, &mut f), f), (SIGNALLING | 1 << 51, INVALID));
        // New ones have no sign and no payload.
        for (op, a, b) in [(Op::Sub, f64::INFINITY, f64::INFINITY), (Op::Mul, 0.0, f64::INFINITY), (Op::Div, 0.0, 0.0), (Op::Div, f64::INFINITY, -f64::INFINITY)] {
            let mut f = 0;
            assert_eq!((two::<f64>(op, a.to_bits(), b.to_bits(), &mut f), f), (NAN, INVALID), "{op:?}");
        }
        let mut f = 0;
        assert_eq!((two::<f32>(Op::Div, 0, 0, &mut f), f), (0x7fc0_0000, INVALID));
        let mut f = 0;
        assert_eq!((root::<f64>((-1f64).to_bits(), &mut f), f), (NAN, INVALID));
        assert_eq!(root::<f64>((-0f64).to_bits(), &mut f), (-0f64).to_bits());
    }

    #[test]
    fn largest_and_smallest() {
        assert_eq!(two64(Op::Max, 1.0, -2.0), (1.0, 0));
        assert_eq!(two64(Op::Min, 1.0, -2.0), (-2.0, 0));
        // The zeros are not the same here.
        for (a, b) in [(0.0, -0.0), (-0.0, 0.0)] {
            assert!(two64(Op::Max, a, b).0.is_sign_positive());
            assert!(two64(Op::Min, a, b).0.is_sign_negative());
        }
        assert!(two64(Op::Max, -0.0, -0.0).0.is_sign_negative());
        assert!(two64(Op::Max, 1.0, f64::NAN).0.is_nan());
        assert_eq!(two64(Op::MaxNum, 1.0, f64::NAN), (1.0, 0));
        assert_eq!(two64(Op::MinNum, f64::NAN, 1.0), (1.0, 0));
        assert_eq!(two64(Op::MaxNum, 1.0, f64::from_bits(SIGNALLING)).1, INVALID);
    }

    #[test]
    fn products_and_steps() {
        let inf = f64::INFINITY;
        assert_eq!(two64(Op::Div, -1.0, 0.0), (-inf, DIVIDE));
        assert_eq!(two64(Op::Div, inf, 0.0), (inf, 0));
        assert_eq!(two64(Op::Mulx, -0.0, inf), (-2.0, 0));
        assert_eq!(two64(Op::NegMul, 3.0, 5.0), (-15.0, 0));
        assert_eq!(two64(Op::Abd, 3.0, 5.0), (2.0, 0));
        assert_eq!(two64(Op::Recps, 3.0, 5.0), (-13.0, 0));
        assert_eq!(two64(Op::Recps, 0.0, inf), (2.0, 0));
        assert_eq!(two64(Op::Rsqrts, 3.0, 5.0), (-6.0, 0));
        assert_eq!(two64(Op::Rsqrts, inf, 0.0), (1.5, 0));
        // Halved after the product this would be too large.
        assert_eq!(two64(Op::Rsqrts, 1e308, 1.9), (-1e308 * 0.95, 0));
        let mut f = 0;
        assert_eq!(fused::<f64>(1f64.to_bits(), 2f64.to_bits(), 3f64.to_bits(), &mut f), 7f64.to_bits());
        // Rounded once: the product alone would be 1.
        let e = f64::EPSILON;
        assert_eq!(fused::<f64>((-1f64).to_bits(), (1.0 + e).to_bits(), (1.0 - e).to_bits(), &mut f), (-e * e).to_bits());
        assert_eq!(f, 0);
        assert_eq!((fused::<f64>(NAN | 7, 0, inf.to_bits(), &mut f), f), (NAN, INVALID));
    }

    #[test]
    fn whole_numbers() {
        use Round::*;
        for (v, want) in [(2.5, [2.0, 3.0, 2.0, 2.0, 3.0]), (-2.5, [-2.0, -2.0, -3.0, -2.0, -3.0]), (3.5, [4.0, 4.0, 3.0, 3.0, 4.0]), (-0.25, [-0.0, -0.0, -1.0, -0.0, -0.0])] {
            for (how, want) in [Even, Up, Down, Zero, Away].into_iter().zip(want) {
                let mut f = 0;
                assert_eq!(round::<f64>(f64::to_bits(v), how, true, &mut f), f64::to_bits(want), "{v} {how:?}");
                assert_eq!(f, INEXACT);
                assert_eq!(round::<f32>(f32::to_bits(v as f32) as u64, how, false, &mut f), f32::to_bits(want as f32) as u64);
            }
        }
    }

    #[test]
    fn comparisons() {
        let mut f = 0;
        for (a, b, want) in [(1.0, 2.0, 8), (2.0, 1.0, 2), (0.0, -0.0, 6), (1.0, f64::NAN, 3)] { assert_eq!(compare::<f64>(f64::to_bits(a), f64::to_bits(b), false, &mut f), want) }
        assert_eq!(f, 0);
        compare::<f64>(0, NAN, true, &mut f);
        assert_eq!(f, INVALID);
    }

    #[test]
    fn to_whole_numbers() {
        for (v, scale, n, signed, want, flags) in [
            (-1.5, 0, 32, true, 0xffff_ffff, INEXACT), (1.75, 4, 32, true, 28, 0), (3e9, 0, 32, true, 0x7fff_ffff, INVALID), (3e9, 0, 32, false, 3_000_000_000, 0),
            (-3e9, 0, 32, true, 0x8000_0000, INVALID), (-2147483648.0, 0, 32, true, 0x8000_0000, 0), (-2147483648.9, 0, 32, true, 0x8000_0000, INEXACT),
            (-1.0, 0, 64, false, 0, INVALID), (-0.9, 0, 64, false, 0, INEXACT), (1e19, 0, 64, false, 10_000_000_000_000_000_000, 0), (1e19, 0, 64, true, i64::MAX as u64, INVALID),
            (1.8446744073709552e19, 0, 64, false, u64::MAX, INVALID), (f64::NEG_INFINITY, 0, 64, true, 1 << 63, INVALID), (f64::NAN, 0, 64, true, 0, INVALID),
        ] {
            let mut f = 0;
            assert_eq!(to_int::<f64>(f64::to_bits(v), Round::Zero, scale, n, signed, &mut f), want, "{v}");
            assert_eq!(f, flags, "{v}");
        }
        assert_eq!(from_int::<f64>(-3i64 as u64, true, 1), (-1.5f64).to_bits());
        assert_eq!(from_int::<f64>(u64::MAX, false, 0), 1.8446744073709552e19f64.to_bits());
        // Rounded once, not to a double first.
        assert_eq!(from_int::<f32>(0x0100_0001_0000_0001, false, 0), 0x5b80_0001);
    }

    /// Every number of 16 bits survives the way to 32 bits and back.
    #[test]
    fn halves_survive() {
        for h in 0..=0xffffu32 {
            let nan = h & 0x7fff > 0x7c00;
            let mut f = 0;
            let s = half_to_single(h, &mut f);
            assert_eq!(f != 0, nan && h & 0x200 == 0);
            let mut f = 0;
            let d = widen(s, &mut f);
            for how in [Round::Even, Round::Up, Round::Down, Round::Zero] { assert_eq!(to_half(d, how, &mut f), if nan { h | 0x200 } else { h }, "{h:#x}") }
            assert_eq!(f, 0);
            if !nan { assert_eq!(narrow(d, &mut f), s) }
        }
    }

    /// Between two neighbours, the way to round decides.
    #[test]
    fn rounded_to_halves() {
        let value = |h: u32| f64::from_bits(widen(half_to_single(h, &mut 0), &mut 0));
        for h in 0..0x7bff {
            let (a, b) = (value(h), value(h + 1));
            let middle = (a + b) / 2.0;
            for (v, near) in [(middle, h + (h & 1)), ((a + middle) / 2.0, h), ((middle + b) / 2.0, h + 1)] {
                for (how, up, down) in [(Round::Even, near, near), (Round::Up, h + 1, h), (Round::Down, h, h + 1), (Round::Zero, h, h)] {
                    let mut f = 0;
                    assert_eq!(to_half(v.to_bits(), how, &mut f), up, "{v} {how:?}");
                    assert_eq!(to_half((-v).to_bits(), how, &mut f), 0x8000 | down, "-{v} {how:?}");
                    assert_eq!(f, INEXACT);
                }
            }
        }
        let mut f = 0;
        assert_eq!((to_half(65519f64.to_bits(), Round::Even, &mut f), f), (0x7bff, INEXACT));
        assert_eq!((to_half(65520f64.to_bits(), Round::Even, &mut f), f), (0x7c00, INEXACT | OVERFLOW));
        assert_eq!(to_half(1e9f64.to_bits(), Round::Zero, &mut f), 0x7bff);
    }

    #[test]
    fn rounded_to_odd() {
        let odd = |v: f64| { let mut f = 0; (f32::from_bits(narrow_odd(v.to_bits(), &mut f)), f) };
        assert_eq!(odd(1.5), (1.5, 0));
        assert_eq!(odd(-0.0), (-0.0, 0));
        // Just above 1 and just below: the neighbour whose last bit is 1.
        assert_eq!(odd(1.0 + 1e-12), (1.0 + f32::EPSILON, INEXACT));
        assert_eq!(odd(1.0 - 1e-12), (1.0 - f32::EPSILON / 2.0, INEXACT));
        assert_eq!(odd(-1e300), (f32::MIN, INEXACT | OVERFLOW));
    }

    /// The estimates are right to 8 bits. Those of 1 are what every processor gives.
    #[test]
    fn estimates() {
        let mut f = 0;
        assert_eq!(recip_estimate::<f32>(0x3f80_0000, Round::Even, &mut f), 0x3f7f_8000);
        assert_eq!(rsqrt_estimate::<f32>(0x3f80_0000, &mut f), 0x3f7f_8000);
        for k in 0..100_000u64 {
            // From 2 to the power of -100 to about 2 to the power of 95, with all kinds of fractions.
            let bits = (27 << 23) + k * 16411;
            let v = f32::from_bits(bits as u32) as f64;
            let r = f32::from_bits(recip_estimate::<f32>(bits, Round::Even, &mut f) as u32) as f64;
            assert!((r * v - 1.0).abs() <= 1.0 / 256.0, "1 / {v}: {r}");
            let r = f32::from_bits(rsqrt_estimate::<f32>(bits, &mut f) as u32) as f64;
            assert!((r * v.sqrt() - 1.0).abs() <= 1.0 / 256.0, "1 / root of {v}: {r}");
            let r = f64::from_bits(recip_estimate::<f64>(v.to_bits(), Round::Even, &mut f));
            assert!((r * v - 1.0).abs() <= 1.0 / 256.0, "1 / {v}: {r}");
        }
        assert_eq!(f, 0);
        // Whole numbers stand for fractions: 0.5 to 1, and 0.25 to 1.
        for v in (0x4000_0000..=u32::MAX).step_by(99_991) {
            let x = v as f64 / 4294967296.0;
            if x >= 0.5 { assert!((recip_int(v) as f64 / 2147483648.0 * x - 1.0).abs() <= 1.0 / 256.0, "{v:#x}") }
            assert!((rsqrt_int(v) as f64 / 2147483648.0 * x.sqrt() - 1.0).abs() <= 1.0 / 256.0, "{v:#x}")
        }
        assert_eq!((recip_int(0x7fff_ffff), rsqrt_int(0x3fff_ffff)), (u32::MAX, u32::MAX));
        assert_eq!((recip_estimate::<f64>(1 << 63, Round::Even, &mut f), f), ((-f64::INFINITY).to_bits(), DIVIDE));
        assert_eq!(rsqrt_estimate::<f64>(f64::INFINITY.to_bits(), &mut f), 0);
    }

    /// 16 to 31, times 2 to the power of -7 to 0, with either sign.
    #[test]
    fn constants() {
        for v in 0..256u32 {
            let power = (v >> 4 & 7 ^ 4) as i32 - 7;
            let want = (16 + (v & 15)) as f64 * 2f64.powi(power) * if v & 128 != 0 { -1.0 } else { 1.0 };
            assert_eq!(constant::<f64>(v), want.to_bits(), "{v}");
            assert_eq!(constant::<f32>(v), (want as f32).to_bits() as u64, "{v}");
        }
    }

    #[test]
    fn rounding_and_status_of_the_host() {
        let third = |mode: u32, a: f64| { let h = Host::enter(mode << 22); let r = black_box(black_box(a) / black_box(3.0)); (r, h.leave()) };
        let (up, down) = (third(1, 1.0).0, third(2, 1.0).0);
        assert_eq!(up.to_bits(), down.to_bits() + 1);
        assert_eq!((third(3, 1.0).0, third(1, -1.0).0, third(3, -1.0).0), (down, -down, -down));
        assert_eq!((third(0, 1.0).1, third(0, 6.0).1, third(0, 1e-320).1 & INEXACT), (INEXACT, 0, INEXACT));
        // Very small numbers are zero if FPCR says so.
        assert_eq!(third(4, 1e-320).0, 0.0);
        // And nothing of it stays.
        assert_eq!(black_box(1e-320) * black_box(0.5), 5e-321);
    }
}
