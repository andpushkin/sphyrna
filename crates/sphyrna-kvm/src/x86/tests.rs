//! What the translator believes about the guest's instructions, against the interpreter, and one run of the whole engine.
use super::leads;
use super::translate::{first_constants, sets_flags, target, Block, Mode};
use super::Processor;
use crate::numbers::{ends, is_branch, is_direct, reads_flags};
use sphyrna_a64::{cc, Asm, Sh};
use sphyrna_arm::{step, Cpu, Sys, Trap};
use sphyrna_mem::{ArmBus, Bus, End, Ram};
use std::sync::Arc;

/// A machine without devices, which the first call to the firmware switches off. This processor is one of so many.
struct Nothing { over: Option<End>, number: (usize, usize) }
impl Bus for Nothing {
    fn read(&mut self, _: u64, _: usize) -> u64 { 0 }
    fn write(&mut self, _: u64, _: usize, _: u64) {}
    fn over(&self) -> Option<End> { self.over }
    fn poll(&mut self) -> bool { false }
    fn sleep(&mut self) {}
}
impl ArmBus for Nothing {
    fn reg_read(&mut self, _: (u32, u32, u32, u32)) -> Option<u64> { None }
    fn reg_write(&mut self, _: (u32, u32, u32, u32), _: u64) -> Option<()> { None }
    fn call(&mut self, _: &mut [u64; 4]) { self.over = Some(End::Off) }
    fn number(&self) -> (usize, usize) { self.number }
}
/// With floating point allowed.
fn cpu(ram: &Arc<Ram>) -> Cpu { one_of(ram, (0, 1)) }
fn one_of(ram: &Arc<Ram>, number: (usize, usize)) -> Cpu {
    let mut c = Cpu::new(Sys::new(ram.clone(), Box::new(Nothing { over: None, number })));
    c.x[0] = 3 << 20;
    ram.write(0, 0xd518_1040u32); // msr cpacr_el1, x0
    step(&mut c).unwrap();
    c
}

/// SplitMix64.
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
}

/// Random instructions for registers, each with all sixteen states of the flags.
#[test]
fn flags_that_are_set_and_read() {
    let ram = Arc::new(Ram::new(1).unwrap());
    let mut c = cpu(&ram);
    let mut random = Random(1);
    let (mut sets, mut reads) = (0, 0);
    for _ in 0..400_000 {
        let v = random.next();
        // Immediate, register, or floating point and vectors.
        let i = v as u32 & !(15 << 25) | [8, 9, 5, 13, 5, 13, 7, 15][(v >> 32) as usize & 7] << 25;
        let i = if v >> 40 & 3 == 0 { i & !(3 << 22) } else { i };
        ram.write(0x1000, i);
        let (x, vectors): ([u64; 32], [u128; 32]) = (std::array::from_fn(|_| random.next() >> (random.next() & 63)), std::array::from_fn(|_| (random.next() as u128) << 64 | random.next() as u128));
        let results: Vec<_> = (0..16).map(|f| {
            (c.x, c.v, c.pc) = (x, vectors, 0x1000);
            c.set_nzcv(f);
            (step(&mut c), c.x, c.v, c.nzcv())
        }).collect();
        let r = &results[0];
        if sets_flags(i) {
            sets += 1;
            assert_eq!(r.0, Ok(()), "{i:#010x} does not exist");
            if !reads_flags(i) { assert!(results.iter().all(|x| x.3 == r.3), "{i:#010x} leaves some flags") }
        }
        if reads_flags(i) { reads += 1 } else {
            assert!(results.iter().all(|x| (x.0, x.1, x.2) == (r.0, r.1, r.2)), "{i:#010x} reads the flags");
            // What is not known to set all of them, sets none.
            if !sets_flags(i) { assert!(results.iter().enumerate().all(|(f, x)| x.3 == f as u32), "{i:#010x} changes flags") }
        }
    }
    assert!(sets > 5_000 && reads > 5_000, "{sets} {reads}");
}

/// A direct branch goes to its target or to the next instruction, and both happen.
#[test]
fn branches() {
    const AT: u64 = 0x1000_0000;
    let ram = Arc::new(Ram::new(AT + 4096).unwrap());
    let mut c = cpu(&ram);
    let mut random = Random(2);
    let (mut taken, mut not) = (0, 0);
    for _ in 0..200_000 {
        let v = random.next();
        let top = [0x14, 0x15, 0x17, 0x94, 0x97, 0x34, 0x35, 0x36, 0x37, 0xb4, 0xb5, 0xb6, 0xb7, 0x54, 0xd6, 0xd4][(v >> 32) as usize & 15];
        let i = v as u32 & 0xff_ffff | top << 24;
        assert!(is_branch(i));
        ram.write(AT, i);
        c.pc = AT;
        c.x = std::array::from_fn(|_| if random.next() & 1 == 0 { 0 } else { random.next() });
        c.set_nzcv(v as u32 >> 28);
        let r = step(&mut c);
        // `bl` has a target too, but does something else as well, so it is not among the direct ones.
        assert!(!is_direct(i) || target(i).is_some());
        if r.is_err() { continue }
        let Some(t) = target(i) else { assert!(ends(i), "{i:#010x}"); continue };
        let there = AT.wrapping_add_signed(4 * t);
        if c.pc == there { taken += 1 } else { not += 1; assert!(c.pc == AT + 4 && !ends(i), "{i:#010x}") }
    }
    assert!(taken > 10_000 && not > 10_000, "{taken} {not}");
}

/// Blocks for different modes must not be taken for each other, nor for other pages.
#[test]
fn modes() {
    let mut all = std::collections::HashSet::new();
    for k in 0..128u32 {
        let b = |n: u32| k >> n & 1 != 0;
        let m = Mode { el: b(0) as u8, fp: b(1), slow: b(2), counter: b(3), zero: b(4), second: b(5), many: false, fixed: b(6).then_some(0) };
        assert_eq!(m.bits() & ((1 << 48) - 1), 0);
        all.insert(m.bits());
    }
    assert_eq!(all.len(), 128);
}

/// A jump may lead to one place only, whatever a program says about where it is.
#[test]
fn jumps_for_all() {
    let user = Mode { el: 0, fp: true, slow: false, counter: true, zero: true, second: false, many: false, fixed: None };
    let kernel = Mode { el: 1, fixed: Some(0xffff_8000_0000_5000), ..user };
    assert!(leads((0x7010, user), 0x20, (0x7020, user)));
    for pa in [0x701c, 0x7024, 0x8020, 0x6020] { assert!(!leads((0x7010, user), 0x20, (pa, user)), "{pa:#x}") }
    for m in [Mode { fp: false, ..user }, Mode { el: 1, ..user }, kernel] { assert!(!leads((0x7010, user), 0x20, (0x7020, m)) && !leads((0x7010, m), 0x20, (0x7020, user))) }
    // Code of the kernel goes on in the next page of its addresses, wherever that is in memory.
    let next = Mode { fixed: Some(0xffff_8000_0000_6000), ..kernel };
    assert!(leads((0x7010, kernel), 0x1008, (0x3008, next)) && !leads((0x7010, kernel), 0x1008, (0x8008, kernel)) && !leads((0x7010, kernel), 0x1008, (0x300c, next)));
    assert!(leads((0x7010, kernel), -0x1000 + 8, (0x9008, Mode { fixed: Some(0xffff_8000_0000_4000), ..kernel })));
}

/// Where `gs` cannot be used, nothing uses it, and each access of the guest's memory has the other number to add.
/// Only the access itself is where an exception may come from.
#[test]
fn memory_without_gs() {
    use iced_x86::{Decoder, DecoderOptions, OpKind, Register};
    let mut random = Random(3);
    // For each instruction of the guest: how many accesses of its memory there are.
    let accesses = |i: u32, gs: bool, many: bool| {
        let mode = Mode { el: 1, fp: true, slow: false, counter: true, zero: true, second: false, many, fixed: Some(0xffff_8000_0000_5000) };
        let page = |n: usize| (n < 1024).then_some(if n == 0 { i } else { 0xd65f_03c0 });
        let out = Block::translate(&page, 0, mode, gs, &mut first_constants());
        let mut n = 0;
        for x in &mut Decoder::with_ip(64, &out.code, 0, DecoderOptions::NONE) {
            let memory = (0..x.op_count()).any(|k| x.op_kind(k) == OpKind::Memory) && x.memory_base() != Register::RSP && x.mnemonic() != iced_x86::Mnemonic::Lea && x.mnemonic() != iced_x86::Mnemonic::Nop;
            assert!(gs || x.segment_prefix() != Register::GS, "{i:#010x}: {x}");
            // For this one the access before it has made sure that there is no exception.
            if !memory || x.mnemonic() == iced_x86::Mnemonic::Cmpxchg16b { continue }
            n += 1;
            assert!(!gs || x.segment_prefix() == Register::GS || x.memory_base() == Register::RAX, "{i:#010x}: {x}");
            assert!(out.faults.iter().any(|f| f.at as u64 == x.ip()) || gs && x.segment_prefix() != Register::GS, "{i:#010x}: {x} at {:#x}, {:?}", x.ip(), out.faults);
        }
        n
    };
    let mut seen = 0;
    for _ in 0..200_000 {
        // Loads and stores of all kinds, and `dc zva` at times.
        let v = random.next();
        let i = if v >> 40 & 1023 == 0 { 0xd50b_7420 | v as u32 & 31 } else { v as u32 & !(5 << 25) | 4 << 25 };
        // `ldtr` and `sttr` have their own way, with neither.
        if i & 0x3b20_0c00 == 0x3800_0800 { continue }
        for many in [false, true] {
            let n = accesses(i, true, many);
            assert_eq!(accesses(i, false, many), n, "{i:#010x}");
            seen += (n > 0) as u32
        }
    }
    assert!(seen > 100_000, "{seen}");
}

/// Works on 4 KiB of numbers, with calls, flags, vectors and floating point.
fn program(a: &mut Asm) {
    a.imm(1, 0x20000);
    a.imm(2, 512);
    a.imm(3, 0x9e37_79b9_7f4a_7c15);
    a.vzero(0);
    a.vzero(1);
    let top = a.here();
    let call = a.adr(9);
    a.blr(9);
    a.mem_i(false, 3, 4, 1, 0);
    a.vmem_i(true, 4, 2, 1, 0);
    a.v3(0, 2, 0x10, 0, 0, 2);
    a.fgen(true, true, 2, 3, 4);
    a.sf(2, true, 1, 1, 3);
    a.fsqrt(true, 1, 1);
    // Shifts by other elements, signed and not, of all sizes and both lengths. v16 to v31 have no register of the host.
    for (k, (d, n, m)) in [(5, 2, 0), (20, 2, 21), (6, 22, 0), (23, 20, 21)].into_iter().enumerate() {
        a.dup_r(3, 21, 4);
        a.v3(1, 0, 3, 21, 21, 0);
        a.v3(1, 0, 3, 22, 22, 21);
        for size in 0..4 { for u in 0..2 { for q in [0, 1 << 30] {
            if size == 3 && q == 0 { continue }
            a.w(0x0e20_4400 | q | u << 29 | size << 22 | m << 16 | n << 5 | d);
            a.v3(1, 0, 3, 22, 22, d as u8);
            a.v3(0, size, 0x10, 24 + k as u8, 24 + k as u8, d as u8);
        } } }
    }
    // One element to memory and back, each there is.
    for q in 0..2 { for (op, lanes) in [(0, 8), (0x4000, 4), (0x8000, 2), (0x8400, 1)] { for lane in 0..lanes {
        let place = match op { 0 => lane << 10, 0x4000 => lane << 11, _ => lane << 12 };
        for (v, to) in [(0, 30), (26, 7)] { a.w(0x0d00_0000 | q << 30 | op | place | 1 << 5 | v); a.w(0x0d40_0000 | q << 30 | op | place | 1 << 5 | to) }
        a.v3(1, 0, 3, 28, 28, 7);
        a.v3(0, 2, 0x10, 29, 29, 30);
    } } }
    a.add_i(true, 1, 1, 8);
    a.subs_i(true, 2, 2, 1);
    let more = a.b_cond(cc::NE);
    a.fix_to(more, top);
    // A function in another page, which changes after it was called through a register and directly.
    // The numbers it gives come together in x11.
    a.imm(12, 0x12000);
    a.imm(13, 0x5280_002a); // mov w10, #1
    a.imm(14, 0xd65f_03c0); // ret
    a.imm(11, 0);
    a.imm(15, 50);
    let again = a.here();
    a.w(0xb900_0000 | 12 << 5 | 13);
    a.w(0xb900_0400 | 12 << 5 | 14);
    a.w(0xd50b_7b2c); // dc cvau, x12
    a.w(0xd503_3b9f); // dsb ish
    a.w(0xd50b_752c); // ic ivau, x12
    a.w(0xd503_3b9f);
    a.w(0xd503_3fdf); // isb
    for _ in 0..3 {
        a.blr(12);
        a.madd(true, 11, 11, 3, 10);
        let from = 0x10000 + 4 * a.code.len() as i64;
        a.w(0x9400_0000 | ((0x12000 - from) >> 2) as u32 & 0x3ff_ffff);
        a.madd(true, 11, 11, 3, 10);
    }
    a.add_i(true, 13, 13, 32); // the next number
    a.subs_i(true, 15, 15, 1);
    let more = a.b_cond(cc::NE);
    a.fix_to(more, again);
    a.w(0xd400_0002); // hvc #0
    a.fix(call);
    a.add(true, 4, 4, 3, Sh::Lsl, 0);
    a.eor(true, 4, 4, 4, Sh::Lsr, 29);
    a.madd(true, 4, 4, 3, 2);
    a.adds(true, 5, 5, 4, Sh::Lsl, 0);
    a.adc(true, false, 6, 6, 2);
    a.csel(true, 1, 7, 7, 4, cc::MI);
    a.ret(30);
}

/// Additions and subtractions that stop at the largest and the smallest number, and say so in FPSR. `gzip` lives on them.
fn saturating(a: &mut Asm) {
    a.imm(3, 0x9e37_79b9_7f4a_7c15);
    a.imm(20, 0);
    a.vzero(24);
    for u in 0..2u32 { for op in [0x0c00, 0x2c00] { for size in 0..3 { for q in 0..2 { for (d, n, m) in [(5, 2, 0), (20, 2, 21), (6, 22, 0), (23, 20, 21), (2, 2, 2)] { for small in [true, false] {
        // Of signed words the interpreter takes care.
        if size == 2 && u == 0 { continue }
        for (r, v) in [(4, n), (5, m)] {
            if small { a.imm(r, 0x0807_0605_0403_0201 * (1 + (r == 4 && op == 0x2c00) as u64)) } else { a.madd(true, r, 3, 3, r); a.eor(true, 3, 3, r, Sh::Lsr, 23) }
            a.dup_r(3, v, r);
            if !small { a.v3(0, 3, 0x10, v, v, 24) }
        }
        for _ in 0..4 { a.w(0x0e20_0000 | q << 30 | u << 29 | size << 22 | (m as u32) << 16 | op | (n as u32) << 5 | d as u32) }
        a.w(0xd53b_4429); // mrs x9, fpsr
        a.w(0xd51b_443f); // msr fpsr, xzr
        a.madd(true, 20, 3, 20, 9);
        a.v3(0, 1, 0x10, 24, 24, d);
    } } } } } }
    a.w(0xd400_0002) // hvc #0
}

/// Atomic instructions of all kinds and sizes, with registers that are in those of the host and others, and the flags in use around them.
fn atomics(a: &mut Asm) {
    a.imm(19, 0x20_0000);
    a.imm(26, 0x20_0040);
    a.imm(3, 0x9e37_79b9_7f4a_7c15);
    a.imm(20, 0);
    // Other numbers in all registers that are used, from x3; and flags that come from them.
    let mix = |a: &mut Asm| {
        for r in [0, 2, 4, 5, 6, 7, 24, 25] { a.madd(true, r, 3, 3, r); a.eor(true, 3, 3, r, Sh::Lsr, 23) }
        a.adds(true, 8, 4, 5, Sh::Lsl, 0);
    };
    // What came out, and that the flags are as they were.
    let keep = |a: &mut Asm| {
        a.csel(true, 1, 8, 8, 3, cc::MI);
        a.adc(true, false, 8, 8, 2);
        for r in [0, 2, 4, 5, 6, 7, 8, 24, 25] { a.madd(true, 20, 3, 20, r) }
    };
    for n in [19, 26] { for size in 0..4u32 {
        for op in 0..9u32 { for (x, t) in [(4, 5), (24, 25), (0, 24), (25, 0), (31, 5), (4, 31), (6, 6)] {
            mix(a);
            // What only a comparison tells apart: small numbers of both signs.
            if op & 4 != 0 { a.w(0x9340_fc00 | 58 << 16 | 4 << 5 | 4) } // asr x4, x4, #58
            a.w(0x38e0_0000 | size << 30 | x << 16 | op << 12 | n << 5 | t);
            keep(a);
        } }
        // `cas` with what is there, and with something else.
        for (x, t) in [(4, 5), (24, 25), (0, 3), (31, 4), (4, 31)] { for same in [true, false] {
            mix(a);
            if same && x != 31 { a.w(0x08df_fc00 | size << 30 | n << 5 | x) } // ldar
            a.w(0x08e0_fc00 | size << 30 | x << 16 | n << 5 | t);
            keep(a);
        } }
        // `ldxr`, `stxr`, and that without the first; `stlr` and `ldar`.
        for (x, t) in [(4, 5), (24, 25), (0, 2), (25, 31)] {
            mix(a);
            a.w(0x085f_fc00 | size << 30 | n << 5 | 6);
            a.w(0x0800_fc00 | size << 30 | x << 16 | n << 5 | t);
            keep(a);
            a.w(0x0800_fc00 | size << 30 | x << 16 | n << 5 | t);
            a.w(0x089f_fc00 | size << 30 | n << 5 | t);
            a.w(0x08df_fc00 | size << 30 | n << 5 | 7);
            keep(a);
        }
    } }
    // `casp`: pairs with registers of the host that the instruction there needs for itself.
    for n in [19, 26] { for (x, t) in [(4, 6), (24, 0), (0, 24), (2, 4), (4, 2), (0, 2), (2, 0), (30, 4), (4, 30), (6, 6)] { for same in [true, false] {
        mix(a);
        a.imm(30, 77);
        if same { a.w(0xa940_0000 | (x + 1) << 10 | n << 5 | x) } // ldp
        a.w(0x4860_fc00 | x << 16 | n << 5 | t);
        keep(a);
        a.madd(true, 20, 3, 20, 30);
        // The base is not changed by anything, and x3 must be a good number again.
        a.imm(3, 0xbf58_476d_1ce4_e5b9);
    } } }
    a.w(0xd503_3b9f); // dsb ish
    a.w(0xd400_0002) // hvc #0
}

/// What two processors do with the same numbers, each way `x2` times. Then x10 is how often a lock did not work.
fn together(a: &mut Asm) {
    a.imm(1, 0x20000);
    a.imm(4, 1);
    a.imm(10, 0);
    let top = a.here();
    // Numbers of 1, 2, 4 and 8 bytes, 64 bytes from each other.
    for size in 0..4u32 { a.add_i(true, 5, 1, 64 * size as u64); a.w(0x38e0_0000 | size << 30 | 4 << 16 | 5 << 5 | 6) }
    a.add_i(true, 5, 1, 256);
    a.w(0xf8e0_0000 | 4 << 16 | 5 << 5 | 31); // without a result
    let until = |a: &mut Asm, again: usize| { let more = a.b_cond(cc::NE); a.fix_to(more, again) };
    // `cas`, until nobody came between.
    a.add_i(true, 5, 1, 320);
    let again = a.here();
    a.w(0xf940_0000 | 5 << 5 | 6);
    a.add_i(true, 7, 6, 1);
    a.add_i(true, 8, 6, 0);
    a.w(0xc8e0_fc00 | 8 << 16 | 5 << 5 | 7);
    a.subs(true, 31, 8, 6, Sh::Lsl, 0);
    until(a, again);
    // `casp`, of two numbers that are always the same.
    a.add_i(true, 5, 1, 384);
    let again = a.here();
    a.w(0xa940_0000 | 7 << 10 | 5 << 5 | 6);
    a.add_i(true, 8, 6, 0);
    a.add_i(true, 9, 7, 0);
    a.add_i(true, 24, 6, 1);
    a.add_i(true, 25, 7, 1);
    a.w(0x4860_fc00 | 8 << 16 | 5 << 5 | 24);
    a.subs(true, 31, 8, 6, Sh::Lsl, 0);
    until(a, again);
    a.subs(true, 31, 9, 7, Sh::Lsl, 0);
    until(a, again);
    // `ldxr` and `stxr`.
    a.add_i(true, 5, 1, 448);
    let again = a.here();
    a.w(0xc85f_fc00 | 5 << 5 | 6);
    a.add_i(true, 6, 6, 1);
    a.w(0xc800_fc00 | 8 << 16 | 5 << 5 | 6);
    a.subs_i(true, 8, 8, 0);
    until(a, again);
    // An ordinary number behind a lock: `swpa`, and `stlr` to give it back.
    a.add_i(true, 5, 1, 512);
    let again = a.here();
    a.w(0xf8a0_8000 | 4 << 16 | 5 << 5 | 6);
    a.subs_i(true, 6, 6, 0);
    until(a, again);
    a.w(0xf940_2000 | 5 << 5 | 6);
    a.add_i(true, 6, 6, 1);
    a.w(0xf900_2000 | 5 << 5 | 6);
    a.w(0xc89f_fc00 | 5 << 5 | 31);
    a.subs_i(true, 2, 2, 1);
    let more = a.b_cond(cc::NE);
    a.fix_to(more, top);
    a.w(0xd400_0002) // hvc #0
}

/// A test once more, in a process of its own, as on a processor that lacks something.
fn without(what: &str, test: &str) {
    let r = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", test]).env(what, "0").output().unwrap();
    let said = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&r.stderr));
}
#[test]
fn as_the_interpreter_without_gs() { for t in ["as_the_interpreter", "as_a_boot_loader"] { without("SPHYRNA_GS", &format!("x86::tests::{t}")) } }
/// Machines of Hyper-V, and so WSL, hide the numbers of address spaces on some processors.
#[test]
fn as_the_interpreter_without_pcid() { for t in ["as_the_interpreter", "as_a_boot_loader"] { without("SPHYRNA_PCID", &format!("x86::tests::{t}")) } }

fn kvm() -> bool {
    match std::fs::File::options().read(true).write(true).open("/dev/kvm") { Ok(_) => true, Err(e) => { eprintln!("not tested: /dev/kvm: {e}"); false } }
}

/// The same programs, translated and interpreted. Atomic instructions are others if there are several processors.
#[test]
fn as_the_interpreter() {
    if !kvm() { return }
    let slow = both(program, 1, false);
    assert_eq!(slow.x[10], 50);
    assert!(slow.x[7] != 0 && slow.v[1] != 0 && slow.sys.ram.read::<u64>(0x20ff8) != 0);
    assert!(both(saturating, 1, false).x[20] != 0);
    for processors in [1, 2] { assert!(both(atomics, processors, false).x[20] != 0) }
}

/// Boot loaders, and what unpacks a kernel, have paging switched on and low addresses, with the rights of a kernel. This is translated too.
#[test]
fn as_a_boot_loader() {
    if !kvm() { return }
    assert_eq!(both(program, 1, true).x[10], 50);
    for processors in [1, 2] { assert!(both(atomics, processors, true).x[20] != 0) }
    let c = both(tables, 1, true);
    // In each round what the page has then: 1, 2; then 3 by other tables; then the same from high addresses, and low ones again.
    assert_eq!((c.x[11], c.x[16]), (0x12_1212_3333, 0x77));
}

/// What a boot loader had is forgotten as a whole, or it only grows.
#[test]
fn low_addresses_are_forgotten() {
    if !kvm() { return }
    let ram = Arc::new(Ram::new(4 << 20).unwrap());
    let mut p = Processor::new(&ram, || cpu(&ram)).unwrap();
    let mut left = None;
    p.vm.inside(|| {
        let mut e = super::engine();
        e.low.used = 1;
        e.low.code.insert(1, 4096);
        e.low.large.insert((21, 1));
        e.low_clear();
        left = Some((e.low.used, e.low.code.len(), e.low.large.len()))
    }).unwrap();
    assert_eq!(left, Some((0, 0, 0)));
}

/// Linux moves itself while it is at low addresses, and writes to high ones for that, half a million times. Each time translated code would have to stop.
#[test]
fn from_low_addresses_to_high_ones() {
    if !kvm() { return }
    let (c, steps, _, entered) = counted(moves_itself, 1, true);
    assert_eq!((c.x[3], c.sys.ram.read::<u64>(0x20000 + 8 * 255)), (0, 1));
    assert!(steps > 20000 && entered < steps / 200, "translated code was entered {entered} times for {steps} instructions");
}
fn moves_itself(a: &mut Asm) {
    a.imm(1, AT_HIGH + 0x20000);
    a.imm(3, 5000);
    let top = a.code.len();
    a.w(0xd340_1c62); // ubfx x2, x3, #0, #8
    a.w(0xf822_7823); // str x3, [x1, x2, lsl #3]
    a.w(0xaa03_03e4); // mov x4, x3
    a.w(0xf100_0463); // subs x3, x3, #1
    let back = (top as i32 - a.code.len() as i32) as u32 & 0x7ffff;
    a.w(0x5400_0001 | back << 5); // b.ne
    a.imm(5, 1);
    a.w(0xf903_fc25); // str x5, [x1, #2040]
    a.w(0xd400_0002); // hvc #0
}

/// Where the page tables are, and those that are used second. Both begin with a table for 1 GiB each.
const TABLES: [u64; 2] = [0x30_0000, 0x30_4000];
/// The first 4 MiB of memory at low addresses and at the end of them all, in pages of 4 KiB and one of 2 MiB. `MOVES` is somewhere else in the second tables.
fn map(ram: &Ram) {
    for (t, moves) in TABLES.into_iter().zip([0x14000, 0x16000]) {
        ram.write(t, t + 0x1000 | 3);
        ram.write(t + 0x1000, t + 0x2000 | 3);
        ram.write(t + 0x1008, 0x20_0000 | PAGE & !2);
        for k in 0..512 { ram.write(t + 0x2000 + 8 * k, k << 12 | PAGE) }
        ram.write(t + 0x2000 + (MOVES >> 9), moves | PAGE)
    }
}
/// A page for the kernel, of one address space.
const PAGE: u64 = 1 << 11 | 1 << 10 | 3;
const MOVES: u64 = 0x13000;
const AT_HIGH: u64 = 0xffff_ff80_0000_0000;

/// Calls a function in a page that is moved by a change of its entry, by other tables, and by a way through high addresses. Each function gives its number.
fn tables(a: &mut Asm) {
    for (page, n) in [(0x14000, 1), (0x15000, 2), (0x16000, 3)] {
        a.imm(1, page);
        a.imm(2, 0xd65f_03c0_5280_000a | n << 5); // mov w10, #n; ret
        a.w(0xf900_0000 | 1 << 5 | 2);
        a.w(0xd50b_7b21); // dc cvau, x1
    }
    for w in [0xd503_3b9f, 0xd508_711f, 0xd503_3b9f, 0xd503_3fdf] { a.w(w) } // dsb ish; ic ialluis; dsb ish; isb
    a.imm(11, 0);
    a.imm(12, MOVES);
    a.imm(5, 4);
    let call = |a: &mut Asm| { a.blr(12); a.w(0xaa0b_1140) }; // orr x0, x10, x11, lsl #4
    let keep = |a: &mut Asm| a.add_i(true, 11, 0, 0);
    for _ in 0..3 { for page in [0x14000, 0x15000] {
        a.imm(1, TABLES[0] + 0x2000 + (MOVES >> 9));
        a.imm(2, page | PAGE);
        a.imm(3, MOVES >> 12);
        a.w(0xf900_0000 | 1 << 5 | 2);
        for w in [0xd503_3b9f, 0xd508_8363, 0xd503_3b9f, 0xd503_3fdf] { a.w(w) } // dsb ish; tlbi vaae1is, x3; dsb ish; isb
        call(a);
        keep(a);
    } }
    // Other tables, for another address space.
    a.imm(1, TABLES[1] | 1 << 48);
    a.w(0xd518_2001); // msr ttbr0_el1, x1
    a.w(0xd503_3fdf);
    for _ in 0..2 { call(a); keep(a) }
    // On at high addresses, with memory at both, and back.
    a.imm(9, AT_HIGH);
    let on = a.adr(8);
    a.add(true, 8, 8, 9, Sh::Lsl, 0);
    a.w(0xd61f_0000 | 8 << 5); // br x8
    a.fix(on);
    call(a);
    keep(a);
    a.imm(1, 0x20008);
    a.imm(2, 0x77);
    a.w(0xf900_0000 | 1 << 5 | 2);
    a.add(true, 1, 1, 9, Sh::Lsl, 0);
    a.w(0xf940_0000 | 1 << 5 | 16);
    let back = a.adr(8);
    a.w(0xd340_9908); // ubfx x8, x8, #0, #39
    a.w(0xd61f_0000 | 8 << 5);
    a.fix(back);
    call(a);
    keep(a);
    // And memory at high addresses from here.
    a.w(0xf940_0000 | 1 << 5 | 16);
    a.w(0xd400_0002); // hvc #0
}

/// Runs a program in both ways, each on a thread of its own, since a thread has one machine. Gives what the interpreter made of it.
fn both(program: fn(&mut Asm), processors: usize, paging: bool) -> Cpu {
    let (c, steps, left, _) = counted(program, processors, paging);
    assert!(steps < 1000 || left < steps / 4, "{left} of {steps} instructions were interpreted");
    c
}
/// Also how many instructions the program has, how many of them were interpreted, and how often translated code was entered.
fn counted(program: fn(&mut Asm), processors: usize, paging: bool) -> (Cpu, u64, u64, u64) {
    std::thread::scope(|s| s.spawn(|| compare(program, processors, paging)).join().unwrap())
}
thread_local! {
    /// How many instructions the engine has left to the interpreter.
    pub static INTERPRETED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How often it has entered translated code.
    pub static ENTERED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
fn compare(program: fn(&mut Asm), processors: usize, paging: bool) -> (Cpu, u64, u64, u64) {
    let mut a = Asm::default();
    program(&mut a);
    let start = |ram: &Arc<Ram>| {
        for (k, w) in a.code.iter().enumerate() { ram.write(0x10000 + 4 * k as u64, *w) }
        ram.crew.set(processors);
        let mut c = one_of(ram, (0, processors));
        c.pc = 0x10000;
        if paging {
            map(ram);
            // Addresses of 39 bits in both halves, and pages of 4 KiB.
            (c.sys.ttbr, c.sys.tcr) = ([TABLES[0]; 2], 25 | 25 << 16 | 2 << 30);
            c.sys.sctlr |= 1
        }
        c
    };
    let own = Arc::new(Ram::new(4 << 20).unwrap());
    let mut slow = start(&own);
    let mut steps = 0;
    let t = loop { steps += 1; if let Err(t) = step(&mut slow) { break t } };
    assert_eq!(t, Trap::Hvc(0));

    let ram = Arc::new(Ram::new(4 << 20).unwrap());
    let mut p = Processor::new(&ram, || start(&ram)).unwrap();
    assert_eq!(p.run().unwrap(), End::Off);
    // SAFETY: the machine stands still.
    let fast = unsafe { &*p.cpu };
    assert_eq!((fast.x, fast.v, fast.nzcv(), fast.fpsr), (slow.x, slow.v, slow.nzcv(), slow.fpsr));
    assert!((0..4 << 20).step_by(8).all(|k| ram.read::<u64>(k) == own.read::<u64>(k)));
    (slow, steps, INTERPRETED.get(), ENTERED.get())
}

/// Each processor has a KVM machine of its own, and the memory of the guest is the same.
#[test]
fn two_processors() {
    if !kvm() { return }
    const TIMES: u64 = 100_000;
    let mut a = Asm::default();
    together(&mut a);
    let ram = Arc::new(Ram::new(4 << 20).unwrap());
    ram.crew.set(2);
    for (k, w) in a.code.iter().enumerate() { ram.write(0x10000 + 4 * k as u64, *w) }
    let begin = std::sync::Barrier::new(2);
    let ends: Vec<_> = std::thread::scope(|s| (0..2).map(|k| { let (ram, begin) = (&ram, &begin); s.spawn(move || {
        let p = Processor::new(ram, || { let mut c = one_of(ram, (k, 2)); (c.pc, c.x[2]) = (0x10000, TIMES); c });
        begin.wait();
        p.unwrap().run().unwrap()
    }) }).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect());
    assert_eq!(ends, [End::Off; 2]);
    let all = 2 * TIMES;
    assert_eq!((ram.read::<u8>(0x20000), ram.read::<u16>(0x20040), ram.read::<u32>(0x20080), ram.read::<u64>(0x200c0)), (all as u8, all as u16, all as u32, all));
    for (what, at) in [("without a result", 0x20100), ("cas", 0x20140), ("casp", 0x20180), ("casp, the second", 0x20188), ("stxr", 0x201c0), ("behind a lock", 0x20240)] { assert_eq!(ram.read::<u64>(at), all, "{what}") }
}
