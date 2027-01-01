//! x87. The registers stay in `Cpu::fpu`, as numbers of 80 bits, and the results are those of a real x87 to the
//! last bit. So nothing here is done by the host's floating point: a few routines, called from the blocks,
//! calculate with whole numbers, and what is not ordinary (no numbers, infinite, tiny, other ways of
//! rounding) they leave to the interpreter's functions.
//!
//! Who prefers speed can have numbers of 64 bits instead, as `INEXACT` says. They are in registers of the host inside
//! a block, and marked in `Fpu::doubles` outside.
//!
//! Where ST(0) is and which registers are in use is known inside a block. One test at the first use makes sure of it.
use crate::block::{Flags, Tr, AF, CPU, FA, FP, NZCV, PF};
use crate::int::Addr;
use sphyrna_a64::{cc, Asm, Fix, Sh, Sh::*, R, SP, ZR};
use sphyrna_x86::iced_x86::{OpCodeOperandKind, ConditionCode, CpuidFeature, Instruction, MemorySize, Mnemonic, OpKind, Register};
use sphyrna_x86::{constant, mmx::is_mmx, Cpu, Fpu, Rounding, F80};
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

/// Calculate with the host's numbers of 64 bits. To be set before anything is translated.
pub static INEXACT: AtomicBool = AtomicBool::new(false);

const fn field(at: usize) -> i64 { (offset_of!(Cpu, fpu) + at) as i64 }
const POS: i64 = field(offset_of!(Fpu, pos));
const USED: i64 = field(offset_of!(Fpu, used));
const DOUBLES: i64 = field(offset_of!(Fpu, doubles));
const TURN: i64 = field(offset_of!(Fpu, turn));
const ODD: i64 = field(offset_of!(Fpu, odd));
const CW: i64 = field(offset_of!(Fpu, cw));
const SW: i64 = field(offset_of!(Fpu, sw));
const fn place(p: u8) -> i64 { field(offset_of!(Fpu, r)) + 16 * p as i64 }

/// Sign and exponent are 16 bits, and the exponent of 1 is this.
const BIAS: u32 = 16383;
const TOP: u64 = 1 << 63;

/// The routines. Numbers are in x3 and x4 (A) and x1 and x2 (B): the mantissa, and sign and exponent.
#[derive(Clone, Copy, Default)]
pub struct Routines {
    /// Into B, from the bits in x1. A stays.
    from_double: usize, from_single: usize, from_whole: usize,
    /// A to bits in x1. A stays.
    to_double: usize, to_single: usize,
    /// A to a whole number in x1, of 16, 32 and 64 bits, rounded as the control word says or to zero.
    to_whole: [[usize; 2]; 3],
    /// A and B to A.
    add: usize, sub: usize, back_sub: usize, mul: usize, div: usize, back_div: usize, root: usize, round: usize,
    /// A and B to the condition bits of the status word in x0.
    compare: usize,
    /// x1: where ST(0) should be, and in the next bits the registers in use and those with 64 bits, as in `Fpu`.
    /// x2: which of these bits matter. Turns the registers, and makes them 64 bits. Not 0 in x0 if it still is not so.
    turn: usize,
    /// v0 to a whole number in x1, as `to_whole`.
    whole: [[usize; 2]; 3],
    /// v0 rounded to a whole number, as the control word says.
    near: usize,
}

#[derive(Clone, Copy)]
#[repr(u64)]
enum Op { Add, Sub, BackSub, Mul, Div, Root, Round, Compare, Double, Single, Whole }

#[repr(C)]
struct Two(u64, u64);

/// Whatever the routines do not do themselves.
extern "C" fn rare(op: u64, bm: u64, bse: u64, am: u64, ase: u64, cw: u64) -> Two {
    use std::cmp::Ordering::*;
    let (a, b, how) = (F80 { m: am, se: ase as u16 }, F80 { m: bm, se: bse as u16 }, Rounding::of(cw as u16));
    let number = |v: F80| Two(v.m, v.se as u64);
    match op {
        0 => number(a.add(b, how)),
        1 => number(a.sub(b, how)),
        2 => number(b.sub(a, how)),
        3 => number(a.mul(b, how)),
        4 => number(a.div(b, how)),
        5 => number(a.sqrt(how)),
        6 => number(a.round_int(how.mode)),
        7 => Two(match a.cmp(b) { None => 0x4500, Some(Less) => 0x100, Some(Equal) => 0x4000, Some(Greater) => 0 }, 0),
        8 => Two(a.double(how), 0),
        9 => Two(a.single(how) as u64, 0),
        _ => {
            let k = op - Op::Whole as u64;
            Two(a.to_int(if k & 1 != 0 { 3 } else { how.mode }, 16 << (k >> 1)) as u64, 0)
        }
    }
}

extern "C" fn to_doubles(c: &mut Cpu, which: u64) { c.fpu.to_doubles(which as u8) }

/// Everything that a function of the host may change, except what is free in templates.
fn keep(a: &mut Asm, load: bool) {
    for k in 0..6 { a.pair(load, 2, 6 + 2 * k, 7 + 2 * k, SP, 16 * k as i32) }
    for k in 0..12 { a.vpair(load, 2, 8 + 2 * k, 9 + 2 * k, SP, 128 + 32 * k as i32) }
}

pub fn routines(a: &mut Asm) -> Routines {
    let mut r = Routines::default();
    // Operation x0 in Rust. The result is a number, bits or a condition.
    let call = |a: &mut Asm, result: u32| {
        let at = a.here();
        a.sub_i(true, SP, SP, 512);
        keep(a, false);
        a.pair(false, 2, 3, 4, SP, 96);
        a.mem_i(false, 3, 30, SP, 112);
        a.mem_i(true, 1, 5, CPU, CW);
        a.imm(6, rare as *const () as u64);
        a.blr(6);
        a.pair(true, 2, 3, 4, SP, 96);
        a.mem_i(true, 3, 30, SP, 112);
        match result { 0 => { a.mov(true, 3, 0); a.mov(true, 4, 1) } 1 => a.mov(true, 1, 0), _ => {} }
        keep(a, true);
        a.add_i(true, SP, SP, 512);
        a.ret(30);
        at
    };
    let (number, bits, condition) = (call(a, 0), call(a, 1), call(a, 2));
    let rarely = |a: &mut Asm, from: Vec<Fix>, op: u64, how: usize| {
        for f in from { a.fix(f) }
        a.movz(0, op as u16, 0);
        a.b_to(how)
    };

    // The same for both formats: bits after the point, bits of the exponent.
    for (mant, exp) in [(52, 11), (23, 8)] {
        let (bias, most) = ((1 << (exp - 1)) - 1, (1u64 << exp) - 1);
        let sign = mant + exp;
        let from = a.here();
        a.ubfx(true, 0, 1, mant, exp);
        a.sub_i(true, 2, 0, 1);
        a.subs_i(true, ZR, 2, most - 2);
        a.lsr_i(true, 5, 1, sign);
        let odd = a.b_cond(cc::HI);
        a.lsl_i(true, 1, 1, 63 - mant);
        a.logic_i(true, 1, 1, 1, TOP);
        a.movz(2, (BIAS - bias) as u16, 0);
        a.add(true, 2, 2, 0, Lsl, 0);
        a.orr(true, 2, 2, 5, Lsl, 15);
        a.ret(30);
        a.fix(odd);
        // Without the sign, to the top.
        a.lsl_i(true, 1, 1, 64 - sign);
        let some = a.cbnz(true, 1);
        a.lsl_i(true, 2, 5, 15);
        a.ret(30);
        a.fix(some);
        let tiny = a.cbz(true, 0);
        // Infinite or no number. The lowest bit of the exponent becomes the leading one.
        a.lsl_i(true, 1, 1, exp - 1);
        a.adds(true, ZR, 1, 1, Lsl, 0);
        a.cset(0, cc::NE);
        a.orr(true, 1, 1, 0, Lsl, 62);
        a.movz(2, 0x7fff, 0);
        a.orr(true, 2, 2, 5, Lsl, 15);
        a.ret(30);
        a.fix(tiny);
        a.clz(true, 0, 1);
        a.shift_v(true, Lsl, 1, 1, 0);
        a.movz(2, (BIAS - bias + exp) as u16, 0);
        a.sub(true, 2, 2, 0, Lsl, 0);
        a.orr(true, 2, 2, 5, Lsl, 15);
        a.ret(30);

        let to = a.here();
        a.mem_i(true, 0, 0, CPU, ODD);
        a.logic_i(false, 0, 0, 0, 3);
        let mut odd = vec![a.cbnz(false, 0)];
        a.ubfx(true, 0, 4, 0, 15);
        a.movz(2, (BIAS - bias + 1) as u16, 0);
        // The exponent less 1, as the leading one will be added to it.
        a.sub(true, 0, 0, 2, Lsl, 0);
        a.subs_i(true, ZR, 0, most - 2);
        let other = a.b_cond(cc::HI);
        odd.push(a.tbz(3, 63));
        let drop = 63 - mant;
        a.lsr_i(true, 1, 3, drop);
        a.ubfx(true, 2, 3, 0, drop);
        a.logic_i(true, 0, 5, 1, 1);
        a.add(true, 2, 2, 5, Lsl, 0);
        a.logic_i(true, 1, 5, ZR, 1 << (drop - 1));
        a.subs(true, ZR, 2, 5, Lsl, 0);
        a.csel(true, 1, 1, 1, 1, cc::LS);
        a.add(true, 1, 1, 0, Lsl, mant);
        a.lsr_i(true, 5, 4, 15);
        a.orr(true, 1, 1, 5, Lsl, sign);
        a.ret(30);
        a.fix(other);
        odd.push(a.cbnz(true, 3));
        a.ubfx(true, 0, 4, 0, 15);
        odd.push(a.cbnz(true, 0));
        a.lsr_i(true, 1, 4, 15);
        a.lsl_i(true, 1, 1, sign);
        a.ret(30);
        rarely(a, odd, if mant == 52 { Op::Double } else { Op::Single } as u64, bits);
        if mant == 52 { (r.from_double, r.to_double) = (from, to) } else { (r.from_single, r.to_single) = (from, to) }
    }

    r.from_whole = a.here();
    a.lsr_i(true, 5, 1, 63);
    a.subs_i(true, ZR, 1, 0);
    a.csel(true, 3, 1, 1, 1, cc::GE);
    let zero = a.cbz(true, 1);
    a.clz(true, 0, 1);
    a.shift_v(true, Lsl, 1, 1, 0);
    a.movz(2, BIAS as u16 + 63, 0);
    a.sub(true, 2, 2, 0, Lsl, 0);
    a.orr(true, 2, 2, 5, Lsl, 15);
    a.ret(30);
    a.fix(zero);
    a.movz(2, 0, 0);
    a.ret(30);

    for size in 0..3 { for to_zero in [false, true] {
        r.to_whole[size][to_zero as usize] = a.here();
        let mut odd = vec![];
        a.ubfx(true, 0, 4, 0, 15);
        a.movz(2, BIAS as u16, 0);
        a.subs(true, 0, 0, 2, Lsl, 0);
        let near = (!to_zero).then(|| {
            a.mem_i(true, 1, 5, CPU, CW);
            a.ubfx(true, 5, 5, 10, 2);
            let near = a.cbz(true, 5);
            a.logic_i(true, 2, 5, 5, 3);
            odd.push(a.cbnz(true, 5));
            near
        });
        for nearest in [false, true] {
            if nearest { let Some(f) = near else { break }; a.fix(f) }
            let small = a.b_cond(cc::MI);
            a.subs_i(true, ZR, 0, 62);
            odd.push(a.b_cond(cc::HI));
            odd.push(a.tbz(3, 63));
            a.movz(2, 63, 0);
            a.sub(true, 2, 2, 0, Lsl, 0);
            a.shift_v(true, Lsr, 1, 3, 2);
            if nearest {
                a.lsl_i(true, 5, 3, 1);
                a.shift_v(true, Lsl, 5, 5, 0);
                a.logic_i(true, 0, 2, 1, 1);
                a.logic_i(true, 1, 0, ZR, TOP - 1);
                a.add(true, 2, 2, 0, Lsl, 0);
                a.adds(true, ZR, 5, 2, Lsl, 0);
                a.adc(true, false, 1, 1, ZR);
            }
            let signed = a.here();
            a.logic_i(false, 3, ZR, 4, 0x8000);
            a.csel(true, 3, 1, 1, 1, cc::EQ);
            if size == 1 { a.cmp_sxtw(1, 1) } else if size == 0 { a.sbfx(true, 0, 1, 0, 16); a.subs(true, ZR, 1, 0, Lsl, 0) }
            if size < 2 { odd.push(a.b_cond(cc::NE)) }
            a.ret(30);
            // Less than 1.
            a.fix(small);
            let good = a.tbnz(3, 63);
            a.ubfx(true, 0, 4, 0, 15);
            odd.push(a.cbnz(true, 0));
            a.fix(good);
            if nearest {
                a.adds_i(true, ZR, 0, 1);
                let half = a.b_cond(cc::EQ);
                a.movz(1, 0, 0);
                a.ret(30);
                a.fix(half);
                a.logic_i(true, 1, 0, ZR, TOP);
                a.subs(true, ZR, 3, 0, Lsl, 0);
                a.cset(1, cc::HI);
                a.b_to(signed);
            } else {
                a.movz(1, 0, 0);
                a.ret(30);
            }
        }
        rarely(a, odd, Op::Whole as u64 + 2 * size as u64 + to_zero as u64, bits);
    } }

    // Both must be numbers with a leading one. Gives the jumps for those without it.
    let ordinary = |a: &mut Asm, odd: &mut Vec<Fix>| {
        a.mem_i(true, 0, 0, CPU, ODD);
        odd.push(a.cbnz(false, 0));
        a.and(true, 0, 3, 1, Lsl, 0);
        let none = a.tbz(0, 63);
        for se in [4, 2] {
            a.add_i(false, 0, se, 1);
            a.logic_i(false, 3, ZR, 0, 0x7ffe);
            odd.push(a.b_cond(cc::EQ));
        }
        none
    };
    // The mantissa is in x3, more bits in x5, sign and exponent in x4. Rounds and returns.
    let finish = |a: &mut Asm| {
        a.logic_i(true, 0, 1, 3, 1);
        a.logic_i(true, 1, 2, ZR, TOP - 1);
        a.add(true, 1, 1, 2, Lsl, 0);
        a.adds(true, ZR, 5, 1, Lsl, 0);
        a.adc(true, true, 3, 3, ZR);
        let over = a.b_cond(cc::CS);
        a.ret(30);
        a.fix(over);
        a.logic_i(true, 1, 3, ZR, TOP);
        a.add_i(true, 4, 4, 1);
        a.ret(30);
    };
    // x0 less the sign; what is far from both ends goes on.
    let near_the_end = |a: &mut Asm, odd: &mut Vec<Fix>| {
        a.sub_i(false, 5, 0, 2);
        a.subs_i(false, ZR, 5, 0x7000);
        odd.push(a.b_cond(cc::CS));
    };

    r.mul = a.here();
    let mut odd = vec![];
    let none = ordinary(a, &mut odd);
    a.ubfx(true, 0, 4, 0, 15);
    a.ubfx(true, 5, 2, 0, 15);
    a.add(true, 0, 0, 5, Lsl, 0);
    a.sub_i(true, 0, 0, 0x3000);
    a.sub_i(true, 0, 0, 0xfff);
    near_the_end(a, &mut odd);
    a.eor(true, 4, 4, 2, Lsl, 0);
    a.logic_i(true, 0, 4, 4, 0x8000);
    a.add(true, 4, 4, 0, Lsl, 0);
    a.umulh(2, 3, 1);
    a.madd(true, 5, 3, 1, ZR);
    a.extr(true, 3, 2, 5, 63);
    a.lsl_i(true, 1, 5, 1);
    a.ands(true, ZR, 2, 2, Lsl, 0);
    a.csel(true, 0, 3, 2, 3, cc::MI);
    a.csel(true, 0, 5, 5, 1, cc::MI);
    a.csel(true, 1, 4, 4, 4, cc::PL);
    finish(a);
    // Zero times a number, or zero divided by one.
    let zero = |a: &mut Asm, odd: &mut Vec<Fix>, none: Fix, div: bool| {
        a.fix(none);
        a.ubfx(true, 0, 4, 0, 15);
        a.ubfx(true, 5, 2, 0, 15);
        let second = a.cbnz(true, 3);
        odd.push(a.cbnz(true, 0));
        a.add_i(true, 0, 5, 1);
        odd.push(a.tbnz(0, 15));
        let good = a.tbnz(1, 63);
        if div { odd.push(a.b()) } else { odd.push(a.cbnz(true, 1)); odd.push(a.cbnz(true, 5)) }
        a.fix(good);
        let done = a.here();
        a.movz(3, 0, 0);
        a.eor(true, 4, 4, 2, Lsl, 0);
        a.logic_i(true, 0, 4, 4, 0x8000);
        a.ret(30);
        a.fix(second);
        if div { return odd.push(a.b()) }
        odd.push(a.cbnz(true, 1));
        odd.push(a.cbnz(true, 5));
        a.add_i(true, 0, 0, 1);
        odd.push(a.tbnz(0, 15));
        odd.push(a.tbz(3, 63));
        a.b_to(done);
    };
    zero(a, &mut odd, none, false);
    rarely(a, odd, Op::Mul as u64, number);

    // Which operand gets its sign changed: none, B or A.
    for (op, flip) in [(Op::Add, 0), (Op::Sub, 2), (Op::BackSub, 4)] {
        let at = a.here();
        let (mut odd, mut later) = (vec![], vec![]);
        let none = ordinary(a, &mut odd);
        if flip != 0 { a.logic_i(true, 2, flip, flip, 0x8000); }
        // The one with the larger exponent to A.
        a.ubfx(true, 0, 4, 0, 15);
        a.ubfx(true, 5, 2, 0, 15);
        a.subs(true, 5, 0, 5, Lsl, 0);
        for (x, y) in [(3, 1), (4, 2)] {
            a.csel(true, 0, 0, x, y, cc::MI);
            a.csel(true, 0, x, y, x, cc::MI);
            a.mov(true, y, 0);
        }
        a.csel(true, 3, 5, 5, 5, cc::PL);
        a.subs_i(true, ZR, 5, 64);
        let far = a.b_cond(cc::CS);
        a.ubfx(true, 0, 4, 0, 15);
        a.sub_i(true, 0, 0, 0xa0);
        a.subs_i(true, ZR, 0, 0x7000);
        later.push(a.b_cond(cc::CS));
        a.eor(true, 2, 2, 4, Lsl, 0);
        a.lsl_i(true, 0, 1, 1);
        a.shift_v(true, Lsr, 1, 1, 5);
        a.orn(true, 5, ZR, 5);
        a.shift_v(true, Lsl, 5, 0, 5);
        let differ = a.tbnz(2, 15);
        a.adds(true, 3, 3, 1, Lsl, 0);
        a.extr(true, 1, 3, 5, 1);
        a.logic_i(true, 0, 2, 5, 1);
        a.orr(true, 1, 1, 2, Lsl, 0);
        a.lsr_i(true, 2, 3, 1);
        a.logic_i(true, 1, 2, 2, TOP);
        a.csel(true, 0, 3, 2, 3, cc::CS);
        a.csel(true, 0, 5, 1, 5, cc::CS);
        a.csel(true, 1, 4, 4, 4, cc::CC);
        finish(a);
        a.fix(differ);
        a.subs(true, 5, ZR, 5, Lsl, 0);
        a.sbc(true, true, 3, 3, 1);
        let negative = a.b_cond(cc::CC);
        let up = a.here();
        let high = a.cbz(true, 3);
        a.clz(true, 1, 3);
        a.lsr_i(true, 2, 5, 1);
        a.shift_v(true, Lsl, 3, 3, 1);
        a.shift_v(true, Lsl, 5, 5, 1);
        a.sub(true, 4, 4, 1, Lsl, 0);
        a.orn(true, 1, ZR, 1);
        a.shift_v(true, Lsr, 2, 2, 1);
        a.orr(true, 3, 3, 2, Lsl, 0);
        finish(a);
        // Only if the exponents are the same, so there are no more bits in x5.
        a.fix(negative);
        a.sub(true, 3, ZR, 3, Lsl, 0);
        a.logic_i(true, 2, 4, 4, 0x8000);
        a.b_to(up);
        a.fix(high);
        let nothing = a.cbz(true, 5);
        a.mov(true, 3, 5);
        a.movz(5, 0, 0);
        a.sub_i(true, 4, 4, 64);
        a.b_to(up);
        a.fix(nothing);
        a.movz(4, 0, 0);
        a.ret(30);
        a.fix(far);
        a.subs_i(true, ZR, 5, 66);
        later.push(a.b_cond(cc::CC));
        a.ret(30);

        // Plus zero.
        a.fix(none);
        a.ubfx(true, 0, 4, 0, 15);
        a.ubfx(true, 5, 2, 0, 15);
        let first = a.cbnz(true, 1);
        odd.push(a.cbnz(true, 5));
        let both = a.cbz(true, 3);
        odd.push(a.tbz(3, 63));
        odd.push(a.cbz(true, 0));
        a.add_i(true, 0, 0, 1);
        odd.push(a.tbnz(0, 15));
        if flip == 4 { a.logic_i(true, 2, 4, 4, 0x8000); }
        a.ret(30);
        a.fix(both);
        odd.push(a.cbnz(true, 0));
        if flip != 0 { a.logic_i(true, 2, flip, flip, 0x8000); }
        a.and(true, 4, 4, 2, Lsl, 0);
        a.ret(30);
        a.fix(first);
        odd.push(a.cbnz(true, 3));
        odd.push(a.cbnz(true, 0));
        odd.push(a.tbz(1, 63));
        odd.push(a.cbz(true, 5));
        a.add_i(true, 5, 5, 1);
        odd.push(a.tbnz(5, 15));
        a.mov(true, 3, 1);
        a.mov(true, 4, 2);
        if flip == 2 { a.logic_i(true, 2, 4, 4, 0x8000); }
        a.ret(30);
        // The signs are changed already.
        rarely(a, later, Op::Add as u64, number);
        rarely(a, odd, op as u64, number);
        match op { Op::Add => r.add = at, Op::Sub => r.sub = at, _ => r.back_sub = at }
    }

    // A / B, or the other way around.
    for back in [false, true] {
        let at = a.here();
        if back { for (x, y) in [(3, 1), (4, 2)] { a.mov(true, 0, x); a.mov(true, x, y); a.mov(true, y, 0) } }
        let mut odd = vec![];
        let none = ordinary(a, &mut odd);
        a.ubfx(true, 0, 4, 0, 15);
        a.ubfx(true, 5, 2, 0, 15);
        a.sub(true, 0, 0, 5, Lsl, 0);
        a.add_i(true, 0, 0, 0x3000);
        a.add_i(true, 0, 0, 0xffe);
        near_the_end(a, &mut odd);
        a.eor(true, 4, 4, 2, Lsl, 0);
        a.logic_i(true, 0, 4, 4, 0x8000);
        a.add(true, 4, 4, 0, Lsl, 0);
        // x3 and x2 are divided by x1, 64 bits of the result are wanted.
        a.subs(true, ZR, 3, 1, Lsl, 0);
        a.cset(0, cc::CS);
        a.lsl_i(true, 2, 3, 63);
        a.csel(true, 0, 2, 2, ZR, cc::CS);
        a.shift_v(true, Lsr, 3, 3, 0);
        a.add(true, 4, 4, 0, Lsl, 0);
        a.fgen(true, true, 7, 0, 30);
        a.fgen(true, true, 7, 1, 4);
        a.lsr_i(true, 5, 1, 32);
        // As by hand, in digits of 32 bits. A digit can be up to 2 too large at first.
        for digit in [0, 4] {
            a.udiv(true, digit, 3, 5);
            a.msub(true, 3, digit, 5, 3);
            if digit == 0 {
                a.lsr_i(true, 2, 2, 32);
                a.orr(true, 3, 2, 3, Lsl, 32);
                a.mov(false, 2, 1);
            } else { a.lsl_i(true, 3, 3, 32) }
            a.madd(true, 30, digit, 2, ZR);
            a.subs(true, 3, 3, 30, Lsl, 0);
            let right = a.b_cond(cc::CS);
            a.sub_i(true, digit, digit, 1);
            a.adds(true, 3, 3, 1, Lsl, 0);
            let right2 = a.b_cond(cc::CS);
            a.sub_i(true, digit, digit, 1);
            a.add(true, 3, 3, 1, Lsl, 0);
            a.fix(right);
            a.fix(right2);
        }
        a.add(true, 0, 4, 0, Lsl, 32);
        // The rest is never exactly half.
        a.sub(true, 5, 1, 3, Lsl, 0);
        a.subs(true, ZR, 3, 5, Lsl, 0);
        a.csel(true, 1, 3, 0, 0, cc::LS);
        a.fgen(true, true, 6, 4, 1);
        a.fgen(true, true, 6, 30, 0);
        let over = a.cbz(true, 3);
        a.ret(30);
        a.fix(over);
        a.logic_i(true, 1, 3, ZR, TOP);
        a.add_i(true, 4, 4, 1);
        a.ret(30);
        zero(a, &mut odd, none, true);
        rarely(a, odd, Op::Div as u64, number);
        if back { r.back_div = at } else { r.div = at }
    }

    r.root = a.here();
    rarely(a, vec![], Op::Root as u64, number);
    r.round = a.here();
    rarely(a, vec![], Op::Round as u64, number);

    r.compare = a.here();
    let mut odd = vec![];
    for (m, se) in [(3, 4), (1, 2)] {
        // A number with a leading one, or zero.
        let none = a.tbz(m, 63);
        a.add_i(false, 0, se, 1);
        a.logic_i(false, 3, ZR, 0, 0x7ffe);
        odd.push(a.b_cond(cc::EQ));
        let good = a.b();
        a.fix(none);
        a.logic_i(false, 0, 0, se, 0x7fff);
        a.orr(true, 0, 0, m, Lsl, 0);
        odd.push(a.cbnz(true, 0));
        a.fix(good);
    }
    a.orr(true, 0, 3, 1, Lsl, 0);
    let same = a.cbz(true, 0);
    a.eor(false, 0, 4, 2, Lsl, 0);
    a.lsr_i(false, 5, 4, 15);
    let signs = a.tbnz(0, 15);
    a.subs(false, ZR, 4, 2, Lsl, 0);
    a.ccmp(true, 3, 1, 0, cc::EQ);
    let same2 = a.b_cond(cc::EQ);
    a.subs(true, ZR, 3, 1, Lsl, 0);
    a.sbc(true, true, ZR, 4, 2);
    a.cset(0, cc::CC);
    a.eor(false, 5, 5, 0, Lsl, 0);
    a.fix(signs);
    a.lsl_i(false, 0, 5, 8);
    a.ret(30);
    a.fix(same);
    a.fix(same2);
    a.movz(0, 0x4000, 0);
    a.ret(30);
    rarely(a, odd, Op::Compare as u64, condition);

    r.turn = a.here();
    a.mem_i(true, 0, 3, CPU, POS);
    a.sub(false, 3, 1, 3, Lsl, 0);
    a.logic_i(false, 3, 3, 3, 7);
    let there = a.b_cond(cc::EQ);
    a.add_i(true, 5, CPU, place(0) as u64);
    for k in 0..4 { a.vpair(true, 2, 2 * k, 2 * k + 1, 5, 32 * k as i32) }
    a.mov(false, 4, 3);
    for k in 0..8 {
        a.vmem_r(false, 4, k, 5, 4, true);
        a.add_i(false, 4, 4, 1);
        a.logic_i(false, 0, 4, 4, 7);
    }
    a.movz(4, 8, 0);
    a.sub(false, 4, 4, 3, Lsl, 0);
    for at in [USED, DOUBLES] {
        a.mem_i(true, 0, 0, CPU, at);
        a.orr(false, 0, 0, 0, Lsl, 8);
        a.shift_v(false, Lsr, 0, 0, 4);
        a.mem_i(false, 0, 0, CPU, at);
    }
    a.mem_i(true, 0, 0, CPU, TURN);
    a.add(false, 0, 0, 3, Lsl, 0);
    a.logic_i(false, 0, 0, 0, 7);
    a.mem_i(false, 0, 0, CPU, TURN);
    a.logic_i(false, 0, 0, 1, 7);
    a.mem_i(false, 0, 0, CPU, POS);
    a.fix(there);
    a.mem_i(true, 2, 0, CPU, POS);
    a.eor(false, 0, 0, 1, Lsl, 0);
    a.and(false, 0, 0, 2, Lsl, 0);
    a.lsr_i(false, 3, 0, 16);
    let some = a.cbnz(false, 3);
    a.ret(30);
    a.fix(some);
    a.sub_i(true, SP, SP, 512);
    keep(a, false);
    a.pair(false, 2, 0, 30, SP, 96);
    a.mov(true, 0, CPU);
    a.mov(true, 1, 3);
    a.imm(6, to_doubles as *const () as u64);
    a.blr(6);
    a.pair(true, 2, 0, 30, SP, 96);
    a.logic_i(false, 0, 0, 0, 0xffff);
    keep(a, true);
    a.add_i(true, SP, SP, 512);
    a.ret(30);

    for size in 0..3 { for to_zero in [false, true] {
        r.whole[size][to_zero as usize] = a.here();
        if to_zero { a.fgen(true, true, 0x18, 1, 0) } else {
            a.mem_i(true, 0, 0, CPU, ODD);
            a.logic_i(false, 0, 0, 0, 3);
            let usual = a.cbz(false, 0);
            a.logic_i(false, 2, 5, 0, 3);
            a.fgen(true, true, 0x18, 1, 0);
            let cut = a.cbz(false, 5);
            a.fgen(true, true, 0x10, 1, 0);
            let down = a.tbnz(0, 0);
            a.fgen(true, true, 0x08, 1, 0);
            let up = a.b();
            a.fix(usual);
            a.fgen(true, true, 0x00, 1, 0);
            for f in [cut, down, up] { a.fix(f) }
        }
        // What does not fit becomes the lowest number, and so does what is no number.
        match size {
            0 => { a.sbfx(true, 0, 1, 0, 16); a.subs(true, ZR, 1, 0, Lsl, 0) }
            1 => a.cmp_sxtw(1, 1),
            _ => { a.logic_i(true, 1, 0, ZR, TOP - 1); a.subs(true, ZR, 1, 0, Lsl, 0) }
        }
        a.logic_i(true, 1, 0, ZR, 1 << ((16 << size) - 1));
        // Of 64 bits only the largest number can mean that it did not fit.
        a.csel(true, 0, 1, 1, 0, if size == 2 { cc::NE } else { cc::EQ });
        a.fcmp(true, 0, 0);
        let none = a.b_cond(cc::VS);
        a.ret(30);
        a.fix(none);
        a.logic_i(true, 1, 1, ZR, 1 << ((16 << size) - 1));
        a.ret(30);
    } }

    r.near = a.here();
    let round = |a: &mut Asm, op: u32| a.w(0x1e64_4000 | op << 15);
    a.mem_i(true, 0, 0, CPU, ODD);
    a.logic_i(false, 0, 0, 0, 3);
    let usual = a.cbz(false, 0);
    a.logic_i(false, 2, 5, 0, 3);
    let cut = a.cbz(false, 5);
    let down = a.tbnz(0, 0);
    round(a, 1);
    a.ret(30);
    a.fix(down);
    round(a, 2);
    a.ret(30);
    a.fix(cut);
    round(a, 3);
    a.ret(30);
    a.fix(usual);
    round(a, 0);
    a.ret(30);
    r
}

/// What an instruction does to the stack. Registers are numbered as before it.
#[derive(Clone, Copy, Default)]
struct Use { read: u8, write: u8, push: bool, pop: u8 }

fn st(i: &Instruction, n: u32) -> u8 { (i.op_register(n) as u32 - Register::ST0 as u32) as u8 }

/// Nearly all instructions have nothing to do with x87 or MMX. To find that out takes long, so it is kept for each kind.
fn ordinary(i: &Instruction) -> bool {
    /// 0 if nobody has asked, 1 for no, 2 for yes.
    static KNOWN: [AtomicU8; 1 << 13] = [const { AtomicU8::new(0) }; 1 << 13];
    let Some(known) = KNOWN.get(i.code() as usize) else { return false };
    match known.load(Relaxed) {
        0 => {
            use OpCodeOperandKind::*;
            let o = i.op_code();
            let mmx = (0..o.op_count()).any(|k| matches!(o.op_kind(k), mm_reg | mm_rm | mm_or_mem));
            let v = !mmx && used(i).is_none() && !forgets(i);
            known.store(1 + v as u8, Relaxed);
            v
        }
        v => v == 2,
    }
}
/// None for what is not here, or not known.
fn uses(i: &Instruction) -> Option<Use> { if ordinary(i) { None } else { used(i) } }
fn used(i: &Instruction) -> Option<Use> {
    use Mnemonic::*;
    let mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
    let u = |read, write, pop| Some(Use { read, write, push: false, pop });
    let push = |read| Some(Use { read, write: 0, push: true, pop: 0 });
    match i.mnemonic() {
        Fld if !mem => push(1 << st(i, 0)),
        Fld | Fild | Fbld | Fld1 | Fldz | Fldpi | Fldl2e | Fldl2t | Fldlg2 | Fldln2 => push(0),
        Fst if !mem => u(1, 1 << st(i, 0), 0),
        Fstp if !mem => u(1, 1 << st(i, 0), 1),
        Fst | Fist => u(1, 0, 0),
        Fstp | Fistp | Fisttp | Fbstp => u(1, 0, 1),
        Fadd | Fiadd | Fmul | Fimul | Fsub | Fisub | Fsubr | Fisubr | Fdiv | Fidiv | Fdivr | Fidivr if mem => u(1, 1, 0),
        Fadd | Fmul | Fsub | Fsubr | Fdiv | Fdivr => u(1 << st(i, 0) | 1 << st(i, 1), 1 << st(i, 0), 0),
        Faddp | Fmulp | Fsubp | Fsubrp | Fdivp | Fdivrp => u(1 << st(i, 0) | 1 << st(i, 1), 1 << st(i, 0), 1),
        Fchs | Fabs | Fsqrt | Frndint | Fsin | Fcos | F2xm1 => u(1, 1, 0),
        Fscale | Fprem | Fprem1 => u(3, 1, 0),
        Fpatan | Fyl2x | Fyl2xp1 => u(3, 2, 1),
        Fsincos | Fptan => push(1),
        Fxch => { let b = 1 | 1 << st(i, 1); u(b, b, 0) }
        Fcompp | Fucompp => u(3, 0, 2),
        Ftst => u(1, 0, 0),
        Fcom | Fcomp | Fucom | Fucomp | Ficom | Ficomp | Fcomi | Fucomi | Fcomip | Fucomip => {
            let pop = matches!(i.mnemonic(), Fcomp | Fucomp | Ficomp | Fcomip | Fucomip) as u8;
            u(1 | if mem { 0 } else { 1 << st(i, 1) }, 0, pop)
        }
        Fcmovb | Fcmove | Fcmovbe | Fcmovu | Fcmovnb | Fcmovne | Fcmovnbe | Fcmovnu => u(1 | 1 << st(i, 1), 1, 0),
        _ => None
    }
}

/// Instructions that only the interpreter knows, which gives numbers of 80 bits.
pub fn only_exact(i: &Instruction) -> bool {
    use Mnemonic::*;
    matches!(i.mnemonic(), Fsin | Fcos | Fsincos | Fptan | Fpatan | F2xm1 | Fyl2x | Fyl2xp1 | Fscale | Fprem | Fprem1 | Fbld | Fbstp)
}
pub fn is_x87(i: &Instruction) -> bool { !ordinary(i) && (used(i).is_some() || forgets(i)) }
/// Of x87, but the stack stays as it is.
fn looks(i: &Instruction) -> bool {
    use Mnemonic::*;
    matches!(i.mnemonic(), Fxam | Fldcw | Fnstcw | Fstcw | Fnstsw | Fstsw | Fnclex | Fclex | Fnop | Wait | Fnstenv | Fstenv | Fxsave | Fxsave64)
}
/// Whether a block with this needs what is in this file.
pub fn concerns(i: &Instruction) -> bool { looks(i) || is_x87(i) }
/// Afterwards nothing is known about the stack.
fn forgets(i: &Instruction) -> bool {
    use Mnemonic::*;
    match i.mnemonic() {
        _ if looks(i) => false,
        Fxrstor | Fxrstor64 | Xrstor | Xrstor64 | Emms => true,
        _ => is_mmx(i) || i.cpuid_features().iter().any(|f| matches!(f, CpuidFeature::FPU | CpuidFeature::FPU287 | CpuidFeature::FPU287XL_ONLY
            | CpuidFeature::FPU387 | CpuidFeature::FPU387SL_ONLY)),
    }
}

/// The stack at some place in a block. One bit for each place of a register.
#[derive(Clone, Copy, Default)]
pub struct Stack {
    pos: u8,
    /// Known to be in use, or not to be.
    full: u8,
    empty: u8,
    /// The same for what is in `Cpu`, where changes come later.
    old: u8,
    old_full: u8,
    old_empty: u8,
    /// The register that is in A as well.
    held: Option<u8>,
    /// Registers with a whole number in the other half of their place, from which they were made.
    whole: u8,
}
impl Stack {
    fn at(&self, n: u8) -> u8 { (self.pos + n) & 7 }
    /// Is that all right? What was not known before must be so then.
    fn check(&mut self, u: &Use) -> bool {
        for n in 0..8 {
            let p = 1 << self.at(n);
            if u.read >> n & 1 == 0 { continue }
            if self.empty & p != 0 { return false }
            if self.full & p == 0 { self.old_full |= p; self.full |= p }
        }
        if u.push {
            let p = 1 << self.at(7);
            if self.full & p != 0 { return false }
            if self.empty & p == 0 { self.old_empty |= p; self.empty |= p }
        }
        true
    }
    fn mark(&mut self, p: u8, used: bool) {
        if used { self.full |= 1 << p; self.empty &= !(1 << p) } else { self.empty |= 1 << p; self.full &= !(1 << p) }
    }
    fn apply(&mut self, u: &Use) {
        for n in 0..8 { if u.write >> n & 1 != 0 { self.mark(self.at(n), true) } }
        if u.push { self.pos = self.at(7); self.mark(self.pos, true) }
        for _ in 0..u.pop { self.mark(self.pos, false); self.pos = self.at(1) }
    }
    fn late(&self, only: [R; 8]) -> Option<Late> {
        let l = Late { pos: self.pos, set: self.full & !self.old_full, clear: self.empty & !self.old_empty, only };
        (l.pos != self.old || l.set | l.clear != 0 || only != [0; 8]).then_some(l)
    }
    fn stored(&mut self) { (self.old, self.old_full, self.old_empty) = (self.pos, self.full, self.empty) }
}

/// Changes of the stack that a fault must still put into `Cpu`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Late {
    pos: u8,
    set: u8,
    clear: u8,
    /// For each place the register of the host that has the number, or 0.
    only: [R; 8],
}
impl Late {
    /// `v` gives the host's registers.
    pub fn store(&self, f: &mut Fpu, v: impl Fn(R) -> u128) {
        for (k, r) in self.only.iter().enumerate() { if *r != 0 { f.r[k].m = v(*r) as u64 } }
        f.pos = self.pos;
        f.used = f.used & !self.clear | self.set;
        if INEXACT.load(Relaxed) { f.doubles |= self.set }
    }
}

/// For each instruction where x87 begins anew: registers that must be in use and that must not, if ST(0) is at 0.
/// Instructions that are not `mine` go to the interpreter in any case.
pub fn plan<'a>(list: impl Iterator<Item = &'a Instruction>, mine: impl Fn(&Instruction) -> bool) -> Vec<(u8, u8)> {
    let mut v: Vec<(u8, u8)> = vec![];
    let mut now: Option<(usize, Stack)> = None;
    for (n, i) in list.enumerate() {
        v.push((0, 0));
        match uses(i).filter(|_| mine(i)) {
            Some(u) => {
                let (from, s) = now.get_or_insert((n, Stack::default()));
                let good = s.check(&u);
                v[*from] = (s.old_full, s.old_empty);
                if good { s.apply(&u) } else { now = None }
            }
            None => if is_x87(i) { now = None }
        }
    }
    v
}

fn fcmov(m: Mnemonic) -> ConditionCode {
    use ConditionCode as G;
    use Mnemonic::*;
    match m { Fcmovb => G::b, Fcmove => G::e, Fcmovbe => G::be, Fcmovu => G::p, Fcmovnb => G::ae, Fcmovne => G::ne, Fcmovnbe => G::a, _ => G::np }
}

/// The place behind the beginning of a loop, and what was known there.
pub struct Head { pub at: usize, stack: Stack, held: Vec<(u8, R)>, zero: crate::zero::Zeros }
#[derive(Clone, Copy, Debug)]
pub struct Move { to: R, from: Option<R>, place: u8 }

impl Tr {
    fn routine(&mut self, at: usize) {
        let d = at as i64 - (self.base + self.a.here()) as i64;
        self.a.w(0x9400_0000 | d as u32 & 0x03ff_ffff)
    }
    /// Remember from here on what a fault has to do to the stack.
    fn stack_note(&mut self) {
        let l = self.stack_late();
        if self.lates.last().map_or(l.is_some(), |x| x.1 != l) { self.lates.push((self.a.here() as u32, l)) }
    }
    pub fn stack_late(&self) -> Option<Late> { 
        let mut only = [0; 8];
        for c in &self.cached { if c.2 { only[c.0 as usize] = c.1 } }
        self.stack.and_then(|s| s.late(only))
    }
    /// Put into `Cpu` what the block knows about the stack. Takes x0 and x1.
    pub fn stack_store(&mut self) {
        let Some(l) = self.stack_late() else { return };
        let s = self.stack.as_mut().unwrap();
        let moved = l.pos != s.old;
        s.stored();
        for c in &mut self.cached { if std::mem::take(&mut c.2) { self.a.vmem_i(false, 3, c.1, CPU, place(c.0)); } }
        if l.set | l.clear != 0 {
            self.a.mem_i(true, 0, 0, CPU, USED);
            if l.clear != 0 { self.a.movz(1, l.clear as u16, 0); self.a.bic(false, 0, 0, 1) }
            if l.set != 0 { self.a.movz(1, l.set as u16, 0); self.a.orr(false, 0, 0, 1, Lsl, 0) }
            self.a.mem_i(false, 0, 0, CPU, USED);
            if self.inexact && l.set != 0 {
                self.a.mem_i(true, 0, 0, CPU, DOUBLES);
                self.a.orr(false, 0, 0, 1, Lsl, 0);
                self.a.mem_i(false, 0, 0, CPU, DOUBLES);
            }
        }
        if moved { self.a.movz(1, l.pos as u16, 0); self.a.mem_i(false, 0, 1, CPU, POS); }
        self.stack_note()
    }
    /// The interpreter does with the stack what it likes.
    pub fn stack_end(&mut self) { self.stack_store(); self.stack = None; self.cached.clear() }

    /// Before an instruction that is not translated here.
    pub fn stack_before(&mut self, i: &Instruction) {
        use Mnemonic::*;
        if self.stack.is_none() { return }
        // These can leave the block by a fault only.
        let quiet = matches!(i.mnemonic(), Mov | Lea | Add | Sub | Cmp | Test | Inc | Dec | And | Or | Xor | Movzx | Movsx | Push | Pop | Shl | Shr | Sar | Nop)
            && !i.has_lock_prefix() && !(0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Register && (i.op_register(n).is_cr() || i.op_register(n).is_dr() || i.op_register(n).is_segment_register()));
        if !quiet { self.stack_store(); if !i.is_jcc_short_or_near() { self.cached.clear() } }
        if let Some(s) = &mut self.stack { s.held = None }
    }

    /// Find the stack as the block expects it, or leave.
    fn stack_begin(&mut self, pc: u64) {
        let (need, free) = self.plan;
        let pos = self.pos;
        let (need, free) = (need.rotate_left(pos as u32), free.rotate_left(pos as u32));
        self.stack = Some(Stack { pos, full: need, empty: free, old: pos, old_full: need, old_empty: free, held: None, whole: 0 });
        self.cached.clear();
        self.clobber();
        let doubles = if self.inexact { need as u32 } else { 0 };
        let (want, mask) = (pos as u32 | (need as u32) << 8 | doubles << 16, 7 | ((need | free) as u32) << 8 | doubles << 16);
        // Mostly it is as it was when this was translated, and then one comparison does.
        let quick = if self.now_first.take().is_some() && (self.found ^ want) & mask == 0 { self.found } else { want };
        self.a.mem_i(true, if self.inexact { 2 } else { 1 }, 0, CPU, POS);
        self.a.imm(1, if self.inexact { quick } else { quick & 0xffff } as u64);
        self.a.sub(false, 0, 0, 1, Lsl, 0);
        let good = self.a.cbz(false, 0);
        self.a.imm(1, want as u64);
        self.a.imm(2, mask as u64);
        let at = self.stubs.x87.turn;
        self.routine(at);
        let bad = self.a.cbnz(false, 0);
        self.bail(bad, pc);
        self.a.fix(good);
    }

    /// For a block that is a loop: have the numbers that it needs in registers of the host, and go on behind that
    /// the next time.
    pub fn stack_head(&mut self, pc: u64) {
        self.stack_begin(pc);
        let need = self.stack.unwrap().full;
        for p in 0..8 { if need >> p & 1 != 0 { self.double(p); } }
        self.head = Some(Head { at: self.a.here(), stack: self.stack.unwrap(), held: self.cached.iter().map(|c| (c.0, c.1)).collect(), zero: self.zero });
    }
    /// On the way back to the beginning of the block: how the numbers get where they were the first time.
    /// Everything must be stored already.
    pub fn stack_back(&self) -> Option<Vec<Move>> {
        let (h, s) = (self.head.as_ref()?, self.stack?);
        if s.pos != h.stack.pos || h.stack.full & !s.full != 0 || h.stack.empty & !s.empty != 0 || h.zero & !self.zero != 0 { return None }
        let mut left: Vec<Move> = h.held.iter().map(|(p, to)| Move { to: *to, from: self.cached.iter().find(|c| c.0 == *p).map(|c| c.1), place: *p }).collect();
        left.retain(|m| m.from != Some(m.to));
        let mut v = vec![];
        while !left.is_empty() {
            match (0..left.len()).find(|k| !left.iter().enumerate().any(|(n, m)| n != *k && m.from == Some(left[*k].to))) {
                Some(k) => v.push(left.remove(k)),
                // All wait for each other. One can come from memory.
                None => left[0].from = None,
            }
        }
        Some(v)
    }
    pub fn stack_again(&mut self, moves: &[Move]) {
        for m in moves {
            match m.from { Some(r) => self.a.fmov_dd(m.to, r), None => { self.a.vmem_i(true, 3, m.to, CPU, place(m.place)); } }
        }
        let at = self.head.as_ref().unwrap().at;
        self.a.b_to(at)
    }

    /// ST(n) to A or B.
    fn take(&mut self, n: u8, to_a: bool) {
        let s = self.stack.as_mut().unwrap();
        let p = s.at(n);
        let held = s.held == Some(p);
        let (m, se) = if to_a { (3, 4) } else { (1, 2) };
        if to_a { s.held = Some(p); if held { return } }
        else if held { self.a.mov(true, 1, 3); return self.a.mov(true, 2, 4) }
        self.a.mem_i(true, 3, m, CPU, place(p));
        self.a.mem_i(true, 1, se, CPU, place(p) + 8);
    }
    fn put(&mut self, p: u8, m: R, se: R) {
        self.a.mem_i(false, 3, m, CPU, place(p));
        self.a.mem_i(false, 1, se, CPU, place(p) + 8);
        if let Some(s) = &mut self.stack { if m == 3 { s.held = Some(p) } else if s.held == Some(p) { s.held = None } }
    }
    /// Where 10 bytes are, in a register.
    fn ten(&mut self, i: &Instruction, write: bool) -> R {
        if !self.alone() { return self.full(10, i, write) }
        let Addr::Index(b, x, _) = self.found(10, i, write) else { unreachable!() };
        self.a.add(true, 0, b, x, Lsl, 0);
        0
    }
    /// The number in memory to B. A stays.
    fn fetch(&mut self, i: &Instruction) {
        let x = self.stubs.x87;
        match i.memory_size() {
            MemorySize::Float32 => { self.load(2, 1, i); self.routine(x.from_single) }
            MemorySize::Float64 => { self.load(3, 1, i); self.routine(x.from_double) }
            MemorySize::Int16 => { self.load(1, 1, i); self.a.sbfx(true, 1, 1, 0, 16); self.routine(x.from_whole) }
            MemorySize::Int32 => { self.load(2, 1, i); self.a.sbfx(true, 1, 1, 0, 32); self.routine(x.from_whole) }
            MemorySize::Int64 => { self.load(3, 1, i); self.routine(x.from_whole) }
            _ => {
                let b = self.ten(i, false);
                self.load_at(3, 1, Addr::Off(b, 0));
                self.load_at(1, 2, Addr::Off(b, 8))
            }
        }
    }

    /// Translate an instruction of x87. False if it is none, or one for the interpreter.
    pub fn x87(&mut self, i: &Instruction) -> bool {
        use Mnemonic::*;
        let x = self.stubs.x87;
        let m = i.mnemonic();
        let mem = i.op_count() > 0 && i.op0_kind() == OpKind::Memory;
        // The state without the registers.
        match m {
            Fldcw => {
                self.stack_before(i);
                self.load(1, 1, i);
                self.a.mem_i(false, 1, 1, CPU, CW);
                self.a.ubfx(false, 0, 1, 10, 2);
                self.a.ubfx(false, 1, 1, 8, 1);
                self.a.logic_i(false, 2, 1, 1, 1);
                self.a.orr(false, 0, 0, 1, Sh::Lsl, 2);
                self.a.mem_i(false, 0, 0, CPU, ODD);
                return true
            }
            Fnstcw | Fstcw => {
                self.stack_before(i);
                self.a.mem_i(true, 1, 1, CPU, CW);
                self.store(1, 1, i);
                return true
            }
            Fnstsw | Fstsw => {
                self.a.mem_i(true, 1, 1, CPU, SW);
                match &mut self.stack { Some(s) => { s.held = None; let p = s.pos; self.a.movz(2, p as u16 + 8, 0) } None => { self.a.mem_i(true, 0, 2, CPU, POS); } }
                self.a.mem_i(true, 0, 5, CPU, TURN);
                self.a.sub(false, 2, 2, 5, Sh::Lsl, 0);
                self.a.bfi(false, 1, 2, 11, 3);
                if mem { self.store(1, 1, i) } else { self.a.bfi(true, crate::block::gpr(0), 1, 0, 16) }
                return true
            }
            Fnop | Wait => return true,
            _ => {}
        }
        let Some(u) = uses(i).filter(|_| !(self.inexact && only_exact(i))) else {
            if is_x87(i) { self.stack_end() }
            return false
        };
        if self.stack.is_none() { self.stack_begin(i.ip()) }
        let s = self.stack.as_mut().unwrap();
        let (full, empty) = (s.old_full, s.old_empty);
        let good = s.check(&u);
        assert!((full, empty) == (s.old_full, s.old_empty), "more is asked for than planned at {i}");
        // For the interpreter, which knows what happens then.
        if !good { self.stack_end(); return false }
        let (top, new) = (s.at(0), s.at(7));
        if self.inexact && self.inexactly(i, mem, top, new) {
            let s = self.stack.as_mut().unwrap();
            s.apply(&u);
            let empty = s.empty;
            self.cached.retain(|c| empty >> c.0 & 1 == 0);
            self.stack_note();
            return true
        }
        match m {
            Fld if !mem => { self.take(st(i, 0), true); self.put(new, 3, 4) }
            Fld | Fild => { self.stack_note(); self.clobber(); self.fetch(i); self.a.mov(true, 3, 1); self.a.mov(true, 4, 2); self.put(new, 3, 4) }
            Fld1 => { self.a.logic_i(true, 1, 3, ZR, TOP); self.a.movz(4, BIAS as u16, 0); self.put(new, 3, 4) }
            Fldz => { self.a.movz(3, 0, 0); self.a.movz(4, 0, 0); self.put(new, 3, 4) }
            // The way to round is only known when it runs, so these are for the usual one.
            Fldpi | Fldl2e | Fldl2t | Fldlg2 | Fldln2 => {
                let [near, down, high] = [0, 1, 2].map(|k| constant(m, k));
                self.a.imm(3, near.m);
                self.a.movz(4, near.se, 0);
                self.a.mem_i(true, 0, 0, CPU, ODD);
                self.a.logic_i(false, 0, 0, 0, 3);
                let usual = self.a.cbz(false, 0);
                self.a.imm(3, down.m);
                // Down and to zero are 1 and 3.
                let odd = self.a.tbnz(0, 0);
                self.a.imm(3, high.m);
                self.a.fix(odd);
                self.a.fix(usual);
                self.put(new, 3, 4)
            }
            Fst | Fstp if !mem => { self.take(0, true); let p = self.stack.unwrap().at(st(i, 0)); if p != top { self.put(p, 3, 4) } }
            Fst | Fstp => {
                self.clobber();
                self.take(0, true);
                self.stack_note();
                match i.memory_size() {
                    MemorySize::Float32 => { self.routine(x.to_single); self.store(2, 1, i) }
                    MemorySize::Float64 => { self.routine(x.to_double); self.store(3, 1, i) }
                    _ => {
                        let b = self.ten(i, true);
                        self.store_at(3, 3, Addr::Off(b, 0));
                        self.store_at(1, 4, Addr::Off(b, 8))
                    }
                }
            }
            Fist | Fistp | Fisttp => {
                self.clobber();
                self.take(0, true);
                self.stack_note();
                let size = match i.memory_size() { MemorySize::Int16 => 0, MemorySize::Int32 => 1, _ => 2 };
                self.routine(x.to_whole[size][(m == Fisttp) as usize]);
                self.store(size as u32 + 1, 1, i)
            }
            Fadd | Faddp | Fiadd | Fmul | Fmulp | Fimul | Fsub | Fsubp | Fisub | Fsubr | Fsubrp | Fisubr
            | Fdiv | Fdivp | Fidiv | Fdivr | Fdivrp | Fidivr => {
                self.clobber();
                let to = if mem {
                    self.stack_note();
                    // First what can fault.
                    self.fetch(i);
                    self.take(0, true);
                    top
                } else { self.operands(st(i, 0), st(i, 1)) };
                let d = self.stack.unwrap();
                // Is the destination in A, or in B?
                let in_a = mem || d.held == Some(d.at(st(i, 0)));
                let at = match m {
                    Fadd | Faddp | Fiadd => x.add,
                    Fmul | Fmulp | Fimul => x.mul,
                    Fsub | Fsubp | Fisub => if in_a { x.sub } else { x.back_sub },
                    Fsubr | Fsubrp | Fisubr => if in_a { x.back_sub } else { x.sub },
                    Fdiv | Fdivp | Fidiv => if in_a { x.div } else { x.back_div },
                    _ => if in_a { x.back_div } else { x.div },
                };
                self.routine(at);
                self.put(to, 3, 4)
            }
            Fchs | Fabs => {
                self.take(0, true);
                self.a.logic_i(false, if m == Fchs { 2 } else { 0 }, 4, 4, if m == Fchs { 0x8000 } else { 0x7fff });
                self.put(top, 3, 4)
            }
            Fsqrt | Frndint => { self.clobber(); self.take(0, true); self.routine(if m == Fsqrt { x.root } else { x.round }); self.put(top, 3, 4) }
            Fxch => {
                let n = st(i, 1);
                let p = self.stack.unwrap().at(n);
                if p != top {
                    self.take(0, true);
                    self.take(n, false);
                    self.put(p, 3, 4);
                    self.put(top, 1, 2);
                    self.a.mov(true, 3, 1);
                    self.a.mov(true, 4, 2);
                    self.stack.as_mut().unwrap().held = Some(top);
                }
            }
            Fcom | Fcomp | Fcompp | Fucom | Fucomp | Fucompp | Ficom | Ficomp | Ftst | Fcomi | Fucomi | Fcomip | Fucomip => {
                self.clobber();
                match m {
                    Ftst => { self.a.movz(1, 0, 0); self.a.movz(2, 0, 0) }
                    Fcompp | Fucompp => self.take(1, false),
                    _ if mem => { self.stack_note(); self.fetch(i) }
                    _ => self.take(st(i, 1), false),
                }
                self.take(0, true);
                self.routine(x.compare);
                if matches!(m, Fcomi | Fucomi | Fcomip | Fucomip) {
                    // C0, C2 and C3 are CF, PF and ZF.
                    self.a.ubfx(true, NZCV, 0, 8, 1);
                    self.a.ubfx(true, 1, 0, 14, 1);
                    self.a.orr(true, NZCV, NZCV, 1, Sh::Lsl, 1);
                    self.a.lsl_i(true, NZCV, NZCV, 29);
                    if self.need(FP) { self.a.ubfx(true, PF, 0, 10, 1); self.a.logic_i(true, 2, PF, PF, 1); }
                    if self.need(FA) { self.a.movz(AF, 0, 0) }
                    self.set(Flags::Saved);
                } else {
                    self.a.mem_i(true, 1, 1, CPU, SW);
                    self.a.movz(2, 0x4700, 0);
                    self.a.bic(false, 1, 1, 2);
                    self.a.orr(false, 1, 1, 0, Sh::Lsl, 0);
                    self.a.mem_i(false, 1, 1, CPU, SW);
                }
            }
            Fcmovb | Fcmove | Fcmovbe | Fcmovu | Fcmovnb | Fcmovne | Fcmovnbe | Fcmovnu => {
                let c = self.cond(fcmov(m));
                // That took x3 and x4.
                self.stack.as_mut().unwrap().held = None;
                self.take(0, true);
                self.take(st(i, 1), false);
                self.a.csel(true, 0, 3, 1, 3, c);
                self.a.csel(true, 0, 4, 2, 4, c);
                self.put(top, 3, 4)
            }
            _ => {
                // The interpreter does it, but what it does to the stack is known.
                self.stack_store();
                self.interpret(i);
                let s = self.stack.as_mut().unwrap();
                s.held = None;
                s.apply(&u);
                s.stored();
                return true
            }
        }
        self.stack.as_mut().unwrap().apply(&u);
        self.stack_note();
        true
    }
    /// A register of the host with what is at a place.
    fn double(&mut self, p: u8) -> R {
        // The last ones used are at the end.
        if let Some(k) = self.cached.iter().position(|c| c.0 == p) { let c = self.cached.remove(k); self.cached.push(c); return c.1 }
        let r = self.fresh();
        self.a.vmem_i(true, 3, r, CPU, place(p));
        self.cached.push((p, r, false));
        r
    }
    /// A register for a new number. The last ones that were asked for stay.
    fn fresh(&mut self) -> R {
        if let Some(r) = (2..8).find(|r| !self.cached.iter().any(|c| c.1 == *r)) { return r }
        let c = self.cached.remove(0);
        if c.2 { self.a.vmem_i(false, 3, c.1, CPU, place(c.0)); self.stack_note() }
        c.1
    }
    /// The number at a place is now in a register, and nowhere else.
    fn keep_double(&mut self, p: u8, r: R) {
        self.cached.retain(|c| c.0 != p && c.1 != r);
        self.cached.push((p, r, true));
        self.stack.as_mut().unwrap().whole &= !(1 << p);
    }
    /// The number in memory to a register of the host.
    fn fetch_double(&mut self, i: &Instruction, r: R) {
        match i.memory_size() {
            MemorySize::Float32 => { self.vload(2, r, i); self.a.fcvt(true, r, r) }
            MemorySize::Float64 => self.vload(3, r, i),
            MemorySize::Int16 => { self.load(1, 1, i); self.a.sbfx(true, 1, 1, 0, 16); self.a.fgen(true, true, 2, r, 1) }
            MemorySize::Int32 => { self.load(2, 1, i); self.a.fgen(false, true, 2, r, 1) }
            MemorySize::Int64 => { self.load(3, 1, i); self.a.fgen(true, true, 2, r, 1) }
            _ => {
                let b = self.ten(i, false);
                self.load_at(3, 3, Addr::Off(b, 0));
                self.load_at(1, 4, Addr::Off(b, 8));
                let at = self.stubs.x87.to_double;
                self.routine(at);
                self.a.fgen(true, true, 7, r, 1)
            }
        }
    }
    /// The same with numbers of 64 bits. Nothing of the stack is known to have changed yet.
    fn inexactly(&mut self, i: &Instruction, mem: bool, top: u8, new: u8) -> bool {
        use Mnemonic::*;
        let m = i.mnemonic();
        let x = self.stubs.x87;
        let p = |t: &Self, n: u32| t.stack.unwrap().at(st(i, n));
        match m {
            Fld if !mem => { let a = self.double(p(self, 0)); let r = self.fresh(); self.a.fmov_dd(r, a); self.keep_double(new, r) }
            Fld | Fild => {
                self.clobber();
                let r = self.fresh();
                self.fetch_double(i, r);
                self.keep_double(new, r);
                // Some programs copy memory that way, and no bit may get lost.
                if i.memory_size() == MemorySize::Int64 { self.a.mem_i(false, 3, 1, CPU, place(new) + 8); self.stack.as_mut().unwrap().whole |= 1 << new }
            }
            Fld1 | Fldz | Fldpi | Fldl2e | Fldl2t | Fldlg2 | Fldln2 => {
                let v = match m { Fld1 => 1.0, Fldz => 0.0, _ => constant(m, 0).to_f64() };
                let r = self.fresh();
                self.a.imm(1, v.to_bits());
                self.a.fgen(true, true, 7, r, 1);
                self.keep_double(new, r)
            }
            Fst | Fstp if !mem => {
                let to = p(self, 0);
                if to == top { return true }
                let a = self.double(top);
                if m == Fstp { self.cached.retain(|c| c.0 != top); self.keep_double(to, a) }
                else { let r = self.fresh(); self.a.fmov_dd(r, a); self.keep_double(to, r) }
            }
            Fst | Fstp => match i.memory_size() {
                MemorySize::Float32 => { let a = self.double(top); self.a.fcvt(false, 0, a); self.vstore(2, 0, i) }
                MemorySize::Float64 => { let a = self.double(top); self.vstore(3, a, i) }
                _ => {
                    self.clobber();
                    let a = self.double(top);
                    self.a.fgen(true, true, 6, 1, a);
                    self.routine(x.from_double);
                    self.a.mov(true, 3, 1);
                    let b = self.ten(i, true);
                    self.store_at(3, 3, Addr::Off(b, 0));
                    self.store_at(1, 2, Addr::Off(b, 8))
                }
            },
            Fist | Fistp | Fisttp => {
                self.clobber();
                let size = match i.memory_size() { MemorySize::Int16 => 0, MemorySize::Int32 => 1, _ => 2 };
                if size == 2 && self.stack.unwrap().whole >> top & 1 != 0 { self.a.mem_i(true, 3, 1, CPU, place(top) + 8); }
                else {
                    let a = self.double(top);
                    self.a.fmov_dd(0, a);
                    self.routine(x.whole[size][(m == Fisttp) as usize]);
                }
                self.store(size as u32 + 1, 1, i)
            }
            Fadd | Faddp | Fiadd | Fmul | Fmulp | Fimul | Fsub | Fsubp | Fisub | Fsubr | Fsubrp | Fisubr
            | Fdiv | Fdivp | Fidiv | Fdivr | Fdivrp | Fidivr => {
                if mem && !matches!(i.memory_size(), MemorySize::Float32 | MemorySize::Float64) { self.clobber() }
                let (to, b) = if mem { self.fetch_double(i, 0); (top, 0) } else { let s = p(self, 1); (p(self, 0), self.double(s)) };
                let a = self.double(to);
                let (op, back) = match m {
                    Fadd | Faddp | Fiadd => (2, false),
                    Fmul | Fmulp | Fimul => (0, false),
                    Fsub | Fsubp | Fisub => (3, false),
                    Fsubr | Fsubrp | Fisubr => (3, true),
                    Fdiv | Fdivp | Fidiv => (1, false),
                    _ => (1, true),
                };
                if back { self.a.sf(op, true, a, b, a) } else { self.a.sf(op, true, a, a, b) }
                self.keep_double(to, a)
            }
            Fchs | Fabs | Fsqrt => {
                let a = self.double(top);
                // fneg, fabs
                match m { Fsqrt => self.a.fsqrt(true, a, a), _ => self.a.w(if m == Fchs { 0x1e61_4000 } else { 0x1e60_c000 } | (a as u32) << 5 | a as u32) }
                self.keep_double(top, a)
            }
            Frndint => {
                self.clobber();
                let a = self.double(top);
                self.a.fmov_dd(0, a);
                self.routine(x.near);
                self.a.fmov_dd(a, 0);
                self.keep_double(top, a)
            }
            Fxch => {
                let o = p(self, 1);
                if o == top { return true }
                let (a, b) = (self.double(top), self.double(o));
                let whole = self.stack.unwrap().whole;
                self.cached.retain(|c| c.0 != o && c.0 != top);
                self.keep_double(o, a);
                self.keep_double(top, b);
                if (whole >> o | whole >> top) & 1 != 0 {
                    for (r, at) in [(1, top), (2, o)] { self.a.mem_i(true, 3, r, CPU, place(at) + 8); }
                    for (r, at) in [(1, o), (2, top)] { self.a.mem_i(false, 3, r, CPU, place(at) + 8); }
                    self.stack.as_mut().unwrap().whole = whole & !(1 << o | 1 << top) | (whole >> o & 1) << top | (whole >> top & 1) << o
                }
            }
            Fcom | Fcomp | Fcompp | Fucom | Fucomp | Fucompp | Ficom | Ficomp | Ftst | Fcomi | Fucomi | Fcomip | Fucomip => {
                self.clobber();
                let b = match m {
                    Ftst => { self.a.vzero(0); 0 }
                    Fcompp | Fucompp => { let o = self.stack.unwrap().at(1); self.double(o) }
                    _ if mem => { self.fetch_double(i, 0); 0 }
                    _ => { let o = p(self, 1); self.double(o) }
                };
                let a = self.double(top);
                self.a.fcmp(true, a, b);
                if matches!(m, Fcomi | Fucomi | Fcomip | Fucomip) {
                    self.set(Flags::Float);
                    if self.need(FP) { self.a.cset(PF, cc::VC) }
                    if self.need(FA) { self.a.movz(AF, 0, 0) }
                } else {
                    // Less, equal, unordered: C0, C3, all three.
                    self.a.cset(0, cc::LT);
                    self.a.cset(1, cc::EQ);
                    self.a.csel(true, 1, 1, 1, ZR, cc::VC);
                    self.a.cset(2, cc::VS);
                    self.a.orr(false, 0, 0, 1, Sh::Lsl, 6);
                    self.a.orr(false, 0, 0, 2, Sh::Lsl, 2);
                    self.a.mem_i(true, 1, 1, CPU, SW);
                    self.a.movz(2, 0x4700, 0);
                    self.a.bic(false, 1, 1, 2);
                    self.a.orr(false, 1, 1, 0, Sh::Lsl, 8);
                    self.a.mem_i(false, 1, 1, CPU, SW);
                }
            }
            Fcmovb | Fcmove | Fcmovbe | Fcmovu | Fcmovnb | Fcmovne | Fcmovnbe | Fcmovnu => {
                let c = self.cond(fcmov(m));
                let (a, o) = (self.double(top), p(self, 1));
                let b = self.double(o);
                self.a.fcsel(true, a, b, a, c);
                self.keep_double(top, a)
            }
            _ => return false
        }
        true
    }

    /// The two operands of an instruction to A and B, whichever way is shorter. Gives where the result goes.
    fn operands(&mut self, d: u8, s: u8) -> u8 {
        let k = self.stack.unwrap();
        if k.held == Some(k.at(s)) && s != d { self.take(d, false) } else { self.take(s, false); self.take(d, true) }
        k.at(d)
    }
}
