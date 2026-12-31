//! The four string comparisons of SSE4.2.
use crate::sse::get;
use crate::{Cpu, C, N, V, Z};
use iced_x86::{Instruction, Mnemonic};

pub(crate) fn step(c: &mut Cpu, i: &Instruction, m: Mnemonic) {
    use Mnemonic::*;
    let (a, b, how) = (get(c, i, 0), get(c, i, 1), i.immediate(2) as u32);
    let (n, bits) = if how & 1 != 0 { (8usize, 16) } else { (16, 8) };
    let part = |v: u128, k: usize| {
        let x = (v >> (bits * k)) as u16 as i32;
        match how & 3 { 0 => x & 0xff, 1 => x, 2 => x as i8 as i32, _ => x as i16 as i32 }
    };
    // The length comes from a register, or ends at the first zero.
    let length = |v: u128, g: usize| match m {
        Pcmpestri | Pcmpestrm => (c.gpr[g] as i32).unsigned_abs().min(n as u32) as usize,
        Pcmpestri64 | Pcmpestrm64 => (c.gpr[g] as i64).unsigned_abs().min(n as u64) as usize,
        _ => (0..n).find(|k| part(v, *k) == 0).unwrap_or(n),
    };
    let (la, lb) = (length(a, 0), length(b, 2));
    let test = |j: usize| match how >> 2 & 3 {
        0 => j < lb && (0..la).any(|k| part(a, k) == part(b, j)),
        1 => j < lb && (0..la / 2).any(|k| part(b, j) >= part(a, 2 * k) && part(b, j) <= part(a, 2 * k + 1)),
        2 => if j < la && j < lb { part(a, j) == part(b, j) } else { j >= la && j >= lb },
        _ => (0..la.min(n - j)).all(|k| j + k < lb && part(a, k) == part(b, j + k)),
    };
    let r = (0..n).fold(0u32, |r, j| r | (test(j) as u32) << j);
    let r = match how >> 4 & 3 { 1 => r ^ ((1 << n) - 1), 3 => r ^ ((1 << lb) - 1), _ => r };
    c.nzcv = 0;
    c.set_flag(C, r != 0);
    c.set_flag(Z, lb < n);
    c.set_flag(N, la < n);
    c.set_flag(V, r & 1 != 0);
    c.pf = 1;
    c.af = 0;
    let top = how & 0x40 != 0;
    if matches!(m, Pcmpestri | Pcmpistri | Pcmpestri64) {
        c.gpr[1] = if r == 0 { n as u64 } else if top { 31 - r.leading_zeros() as u64 } else { r.trailing_zeros() as u64 };
    } else {
        c.xmm[0] = if top { (0..n).fold(0, |v, j| if r >> j & 1 != 0 { v | ((1u128 << bits) - 1) << (bits * j) } else { v }) } else { r as u128 };
        if crate::simd::is_vex(i) { c.high[0] = 0 }
    }
}
