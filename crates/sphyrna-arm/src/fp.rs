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
