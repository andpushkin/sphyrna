//! Small programs for the interpreter. What single instructions do is compared with QEMU by `sphyrna-fuzz`.
use crate::mmu::{Access, Place, EL0, READ, RUN, WRITE};
use crate::sys::Note;
use crate::{step, Cpu, Sys, Trap};
use sphyrna_a64::{cc, Asm, Sh, SP, ZR};
use sphyrna_mem::{ArmBus, Bus, End, Ram};
use std::sync::Arc;

/// A machine without devices.
struct Nothing;
impl Bus for Nothing {
    fn read(&mut self, at: u64, _: usize) -> u64 { at }
    fn write(&mut self, _: u64, _: usize, _: u64) {}
    fn over(&self) -> Option<End> { None }
    fn poll(&mut self) -> bool { false }
    fn sleep(&mut self) {}
}
impl ArmBus for Nothing {
    fn reg_read(&mut self, _: (u32, u32, u32, u32)) -> Option<u64> { None }
    fn reg_write(&mut self, _: (u32, u32, u32, u32), _: u64) -> Option<()> { None }
    fn call(&mut self, _: &mut [u64; 4]) {}
}

const CODE: u64 = 0x1000;
const STACK: u64 = 0x10_0000;

fn machine() -> Cpu {
    let mut c = Cpu::new(Sys::new(Arc::new(Ram::new(4 << 20).unwrap()), Box::new(Nothing)));
    c.x[31] = STACK;
    // Allow floating point.
    c.x[0] = 3 << 20;
    run(&mut c, |a| a.w(0xd518_1040));
    c
}
/// Run a program to its end, or to an instruction that does not finish.
fn run(c: &mut Cpu, program: impl FnOnce(&mut Asm)) -> Option<Trap> {
    let mut a = Asm::default();
    program(&mut a);
    for (k, w) in a.code.iter().enumerate() { c.sys.ram.write(CODE + 4 * k as u64, *w) }
    let end = CODE + 4 * a.code.len() as u64;
    c.pc = CODE;
    for _ in 0..100_000 {
        if c.pc == end { return None }
        if let Err(t) = step(c) { return Some(t) }
    }
    panic!("the program does not end")
}

#[test]
fn a_loop() {
    let mut c = machine();
    assert_eq!(run(&mut c, |a| {
        a.imm(0, 0);
        a.imm(1, 100);
        let top = a.here();
        a.add(true, 0, 0, 1, Sh::Lsl, 0);
        a.subs_i(true, 1, 1, 1);
        let f = a.b_cond(cc::NE);
        a.fix_to(f, top);
    }), None);
    assert_eq!((c.x[0], c.x[1], c.nzcv()), (5050, 0, 6));
}

#[test]
fn calls_and_the_stack() {
    let mut c = machine();
    // Fibonacci numbers, the slow way.
    assert_eq!(run(&mut c, |a| {
        a.imm(0, 15);
        let first = a.adr(9);
        a.blr(9);
        let end = a.b();
        a.fix(first);
        let f = a.here();
        a.subs_i(true, ZR, 0, 2);
        let more = a.b_cond(cc::CS);
        a.ret(30);
        a.fix(more);
        a.pair(false, 3, 19, 30, SP, -16);
        a.mov(true, 19, 0);
        a.sub_i(true, 0, 0, 1);
        let one = a.adr(9);
        a.fix_to(one, f);
        a.blr(9);
        a.sub_i(true, 1, 19, 2);
        a.mov(true, 19, 0);
        a.mov(true, 0, 1);
        a.blr(9);
        a.add(true, 0, 0, 19, Sh::Lsl, 0);
        a.pair(true, 1, 19, 30, SP, 16);
        a.ret(30);
        a.fix(end);
    }), None);
    assert_eq!((c.x[0], c.x[31]), (610, STACK));
}

#[test]
fn loads_and_stores() {
    let mut c = machine();
    c.sys.ram.write(0x2000, 0x8081_8283_8485_8687u64);
    c.x[1] = 0x2000;
    c.x[2] = 3;
    assert_eq!(run(&mut c, |a| {
        a.mem_i(true, 0, 3, 1, 1);
        a.lds_i(true, 1, 4, 1, 2);
        a.lds_i(false, 0, 5, 1, 7);
        a.mem_r(true, 2, 6, 1, 2, false);
        a.vmem_i(true, 3, 7, 1, 0);
        a.str_pre(3, 6, 1, -8);
        a.ldr_post(3, 7, 1, 16);
        // Across the end of a page.
        a.imm(8, 0x2ffd);
        a.mem_i(false, 3, 4, 8, 0);
        a.mem_i(true, 3, 9, 8, 0);
    }), None);
    assert_eq!(c.x[3..=7], [0x86, 0xffff_ffff_ffff_8485, 0xffff_ff80, 0x8182_8384, 0x8182_8384]);
    assert_eq!((c.x[1], c.x[9], c.v[7]), (0x2008, c.x[4], 0x8081_8283_8485_8687));
}

#[test]
fn division_and_wide_products() {
    let mut c = machine();
    (c.x[1], c.x[2], c.x[3]) = (i64::MIN as u64, u64::MAX, 7);
    assert_eq!(run(&mut c, |a| {
        a.sdiv(true, 10, 1, 2);
        a.sdiv(true, 11, 1, 3);
        a.udiv(true, 12, 1, ZR);
        a.umulh(13, 2, 2);
        a.smulh(14, 2, 2);
        a.msub(true, 15, 11, 3, 1);
        a.clz(true, 16, 3);
        a.rbit(true, 17, 3);
    }), None);
    // The largest negative number has no opposite, and division by zero gives zero.
    assert_eq!(c.x[10..=17], [1 << 63, (i64::MIN / 7) as u64, 0, u64::MAX - 1, 0, (i64::MIN % 7) as u64, 61, 0xe << 60]);
}

#[test]
fn exclusive_and_atomic() {
    let mut c = machine();
    c.sys.ram.write(0x2000, 40u64);
    c.x[2] = 0x2000;
    c.x[4] = 41;
    let (ldxr, stxr) = (0xc85f_7c41, 0xc803_7c44);
    assert_eq!(run(&mut c, |a| { a.w(ldxr); a.w(stxr) }), None);
    assert_eq!((c.x[1], c.x[3], c.sys.ram.read::<u64>(0x2000)), (40, 0, 41));
    // Not without the load, nor after `clrex`, nor if another one wrote there.
    assert_eq!(run(&mut c, |a| a.w(stxr)), None);
    assert_eq!(c.x[3], 1);
    assert_eq!(run(&mut c, |a| { a.w(ldxr); a.w(0xd503_3f5f); a.w(stxr) }), None);
    assert_eq!(c.x[3], 1);
    assert_eq!(run(&mut c, |a| { a.w(ldxr); a.imm(5, 1); a.mem_i(false, 3, 5, 2, 0); a.w(stxr) }), None);
    assert_eq!((c.x[3], c.sys.ram.read::<u64>(0x2000)), (1, 1));
    assert_eq!(run(&mut c, |a| { a.atomic(0, 3, 4, 6, 2); a.casal(3, 4, 5, 2) }), None);
    // 1 + 41; then 41 is not there, so x4 gets what is.
    assert_eq!((c.x[6], c.x[4], c.sys.ram.read::<u64>(0x2000)), (1, 42, 42));
    assert_eq!(run(&mut c, |a| a.casal(3, 4, 5, 2)), None);
    assert_eq!((c.x[4], c.sys.ram.read::<u64>(0x2000)), (42, 1));
}

#[test]
fn unfinished_instructions() {
    let mut c = machine();
    c.x[1] = 1 << 50;
    for (w, want) in [(0, Trap::Undefined), (0xd400_00a1, Trap::Svc(5)), (0xd420_00e0, Trap::Brk(7)), (0xd400_0002, Trap::Hvc(0)), (0xd503_207f, Trap::Wait), (0xf940_0020, Trap::Data(1 << 50, 0)), (0xf900_0020, Trap::Data(1 << 50, 64))] {
        assert_eq!(run(&mut c, |a| { a.nop(); a.w(w) }), Some(want), "{w:#x}");
        assert_eq!(c.pc, CODE + 4);
    }
    c.pc = CODE + 2;
    assert_eq!(step(&mut c), Err(Trap::Unaligned));
    c.x[0] = 0;
    run(&mut c, |a| a.w(0xd518_1040));
    assert_eq!(run(&mut c, |a| a.sf(2, true, 0, 0, 0)), Some(Trap::NoFp));
}

#[test]
fn into_the_kernel_and_back() {
    let mut c = machine();
    c.x[0] = 0x8000;
    run(&mut c, |a| a.w(0xd518_c000)); // msr vbar_el1, x0
    // A program at EL0, with its own stack.
    (c.elr, c.spsr, c.sp_el0) = (CODE, 0x6000_0000, 0x5000);
    c.exception_return();
    assert_eq!((c.pc, c.el, c.nzcv(), c.daif, c.x[31]), (CODE, 0, 6, 0, 0x5000));
    let t = run(&mut c, |a| a.w(0xd400_00a1)).unwrap();
    c.raise(t);
    assert_eq!((c.pc, c.el, c.x[31], c.daif), (0x8400, 1, STACK, 0x3c0));
    assert_eq!((c.elr, c.spsr, c.esr), (CODE + 4, 0x6000_0000, 0x15 << 26 | 1 << 25 | 5));
    c.sys.ram.write(0x8400, 0xd69f_03e0u32);
    step(&mut c).unwrap();
    assert_eq!((c.pc, c.el, c.x[31]), (CODE + 4, 0, 0x5000));
    // EL0 may not mask interrupts, nor see the registers of the kernel.
    assert_eq!(run(&mut c, |a| a.w(0xd503_42ff)), Some(Trap::Undefined));
    assert_eq!(run(&mut c, |a| a.w(0xd538_5201)), Some(Trap::Undefined));
    // An interrupt goes to another place, and not while it is masked.
    c.waiting = 1;
    c.pc = CODE;
    assert!(c.interrupt());
    assert_eq!((c.pc, c.elr), (0x8480, CODE));
    assert!(!c.interrupt());
    // A fault of the kernel itself.
    c.raise(Trap::Data(0x1234, 0x46));
    assert_eq!((c.pc, c.far, c.esr), (0x8200, 0x1234, 0x25 << 26 | 1 << 25 | 0x46));
}

/// 48 bits of addresses in both halves, with tables at 0x10000 and up.
fn paged() -> Cpu {
    let mut c = machine();
    c.sys.tcr = 16 | 16 << 16;
    c.sys.ttbr = [0x10000, 0x20000];
    c.sys.sctlr |= 1;
    for (at, e) in [
        (0x10000, 0x11000 | 3), (0x11000, 0x12000 | 3), (0x12000, 0x13000 | 3), (0x20000 + 8 * 511, 0x21000 | 3), (0x21000 + 8 * 511, 0x22000 | 3),
        // 2 MiB at 0x20_0000 in one piece, for the kernel.
        (0x12008, 0x20_0000 | 1 << 10 | 1),
        // Pages: for all with writing, for all without, for the kernel, never used, and empty.
        (0x13000 + 8 * 4, 0x4000 | 1 << 11 | 1 << 10 | 1 << 6 | 3),
        (0x13000 + 8 * 5, 0x7000 | 1 << 10 | 3 << 6 | 3),
        (0x13000 + 8, CODE | 1 << 10 | 3),
        (0x13000 + 8 * 6, 0x6000 | 3),
        // The upper half, by a block of 1 GiB.
        (0x21000 + 8 * 510, 1 << 10 | 1),
    ] { c.sys.ram.write(at, e as u64) }
    c
}
const TOP: u64 = 0xffff_ffff_8000_0000;

#[test]
fn page_tables() {
    let c = paged();
    let s = &c.sys;
    let l = s.walk(0x4567).unwrap();
    // The kernel may not run what programs may write.
    assert_eq!((l.page, l.size, l.global, l.may), (0x4000, 12, false, READ | WRITE | (READ | WRITE | RUN) << EL0));
    let l = s.walk(0x5000).unwrap();
    assert_eq!((l.page, l.global, l.may), (0x7000, true, READ | RUN | (READ | RUN) << EL0));
    let l = s.walk(0x32_1234).unwrap();
    assert_eq!((l.page, l.size, l.may), (0x32_1000, 21, READ | WRITE | RUN | RUN << EL0));
    let l = s.walk(TOP | 0x12_3456).unwrap();
    assert_eq!((l.page, l.size, l.global), (0x12_3000, 30, true));
    // Never used; empty at levels 3, 2 and 0; and no address at all.
    for (va, e) in [(0x6000, 11), (0x7000, 7), (0x40_0000, 6), (1 << 40, 4), (1 << 50, 4), (0xfff0 << 48, 4)] { assert_eq!(s.walk(va).err(), Some(e), "{va:#x}") }
    // Neighbours are what a walk would find.
    let l = s.walk(0x4000).unwrap();
    let n = s.neighbour(0x4000, &l, 1).unwrap();
    assert_eq!((n.page, n.may), (0x7000, s.walk(0x5000).unwrap().may));
    assert!(s.neighbour(0x4000, &l, 2).is_none() && s.neighbour(0x4000, &l, 3).is_none() && s.neighbour(0x4000, &l, -5).is_none());
}

#[test]
fn tables_forbid_what_is_below() {
    let c = paged();
    let entry = 0x12000 | 3;
    for (bit, lost) in [(59, 0), (60, RUN << EL0), (61, (READ | WRITE) << EL0), (62, WRITE | WRITE << EL0)] {
        c.sys.ram.write(0x11000, entry | 1u64 << bit);
        assert_eq!(c.sys.walk(0x5000).unwrap().may & RUN == 0, bit == 59);
        let may = c.sys.walk(0x4000).unwrap().may;
        // What programs cannot write, the kernel may run.
        let gained = if bit > 60 { RUN } else { 0 };
        assert_eq!(may, (READ | WRITE | (READ | WRITE | RUN) << EL0) & !lost | gained, "bit {bit}");
    }
}

#[test]
fn accesses_through_tables() {
    let mut c = paged();
    let fault = |c: &mut Cpu, va, how, user| c.find(va, how, user).err();
    c.store(0x4ffc, 4, 0x1234_5678, true).unwrap();
    assert_eq!(c.sys.ram.read::<u32>(0x4ffc), 0x1234_5678);
    // Permission faults say 12 and the level.
    assert_eq!(fault(&mut c, 0x5010, Access::Write, false), Some(Trap::Data(0x5010, 0x4f)));
    assert_eq!(fault(&mut c, 0x20_0000, Access::Read, true), Some(Trap::Data(0x20_0000, 14)));
    assert_eq!(fault(&mut c, 0x4000, Access::Run, false), Some(Trap::Fetch(0x4000, 15)));
    // With PAN the kernel does not reach pages of programs by accident.
    c.pan = 1 << 22;
    assert_eq!(fault(&mut c, 0x4000, Access::Read, false), Some(Trap::Data(0x4000, 15)));
    assert!(c.load(0x4ffc, 4, true).is_ok());
    c.pan = 0;
    // Half of it is in a page that may not be written: nothing is.
    assert_eq!(c.store(0x4ffe, 4, 0, false), Err(Trap::Data(0x5000, 0x4f)));
    assert_eq!(c.sys.ram.read::<u32>(0x4ffc), 0x1234_5678);
    // A changed entry counts after it was asked to be forgotten.
    c.sys.ram.write(0x13000 + 8 * 4, 0u64);
    assert!(c.load(0x4ffc, 4, false).is_ok());
    c.sys.notes.clear();
    c.x[0] = 4;
    assert_eq!(run(&mut c, |a| a.w(0xd508_8760)), None); // tlbi vaae1, x0
    assert_eq!(c.sys.notes, [Note::Page(0x4000, None)]);
    assert_eq!(c.load(0x4ffc, 4, false), Err(Trap::Data(0x4ffc, 7)));
    // A large page is forgotten whole, whichever address in it is named, and others stay.
    assert!(c.load(0x20_0000, 4, false).is_ok() && c.load(0x3f_f000, 4, false).is_ok() && c.load(0x5000, 4, false).is_ok());
    let large = c.sys.ram.read::<u64>(0x12000 + 8);
    c.sys.ram.write(0x12000 + 8, 0u64);
    c.sys.ram.write(0x13000 + 8 * 5, 0u64);
    c.x[0] = 0x3f_f000 >> 12;
    assert_eq!(run(&mut c, |a| a.w(0xd508_8760)), None); // tlbi vaae1, x0
    assert_eq!(c.load(0x20_0000, 4, false), Err(Trap::Data(0x20_0000, 6)));
    assert!(large != 0 && c.load(0x5000, 4, false).is_ok());
    // Beyond the memory there are devices.
    assert!(matches!(c.find(TOP | 0x900_0010, Access::Read, false), Ok(Place::Device(0x900_0010))));
    assert_eq!(c.load(TOP | 0x900_0010, 2, false), Ok(0x10));
}

#[test]
fn floating_point_status() {
    let mut c = machine();
    c.v[1] = 1f64.to_bits() as u128;
    c.v[2] = 3f64.to_bits() as u128;
    let div = |a: &mut Asm| a.sf(1, true, 0, 1, 2);
    assert_eq!(run(&mut c, div), None);
    assert_eq!((c.v[0], c.fpsr), ((1.0f64 / 3.0).to_bits() as u128, 16));
    c.fpcr = 1 << 22;
    run(&mut c, div);
    assert_eq!(c.v[0], (1.0f64 / 3.0).to_bits() as u128 + 1);
    c.fpsr = 0;
    run(&mut c, |a| a.sf(1, true, 0, 1, 7));
    assert_eq!((c.v[0], c.fpsr), (f64::INFINITY.to_bits() as u128, 2));
}

fn hex(s: &str) -> u128 { u128::from_str_radix(s, 16).unwrap().swap_bytes() }

/// The first round of the example in FIPS 197, and back.
#[test]
fn aes() {
    let mut c = machine();
    c.v[1] = hex("193de3bea0f4e22b9ac68d2ae9f84808");
    assert_eq!(run(&mut c, |a| { a.vzero(0); a.vmov(2, 1); a.aes(0, 2, 0); a.aes(2, 3, 2) }), None);
    assert_eq!((c.v[2], c.v[3]), (hex("d4bf5d30e0b452aeb84111f11e2798e5"), hex("046681e5e0cb199a48f8d37a2806264c")));
    assert_eq!(run(&mut c, |a| { a.aes(3, 4, 3); a.aes(1, 4, 0) }), None);
    assert_eq!(c.v[4], c.v[1]);
}

/// The largest number whose `n`th power is not above `v`.
fn root(v: u128, n: u32) -> u128 { (0..50).rev().fold(0, |r: u128, k| if (r | 1 << k).checked_pow(n).is_some_and(|p| p <= v) { r | 1 << k } else { r }) }
fn four(w: &[u32]) -> u128 { w.iter().rev().fold(0, |v, w| v << 32 | *w as u128) }
/// "abc" as the only block of a message.
fn abc(c: &mut Cpu) { for (k, v) in [(16, 0x6162_6380), (17, 0), (18, 0), (19, 24 << 96)] { c.v[k] = v } }
/// An instruction with three registers.
fn w3(a: &mut Asm, w: u32, d: u32, n: u32, m: u32) { a.w(w | m << 16 | n << 5 | d) }

/// The example of FIPS 180: the hash of "abc".
#[test]
fn sha_1() {
    let mut c = machine();
    abc(&mut c);
    let start = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0u32];
    (c.v[0], c.v[1]) = (four(&start[..4]), start[4] as u128);
    for (k, v) in [0x5a82_7999u32, 0x6ed9_eba1, 0x8f1b_bcdc, 0xca62_c1d6].into_iter().enumerate() { c.v[4 + k] = four(&[v; 4]) }
    assert_eq!(run(&mut c, |a| for k in 0..20u32 {
        let w = |j: u32| 16 + (k + j) % 4;
        a.v3(0, 2, 0x10, 2, w(0) as u8, 4 + (k / 5) as u8);
        a.w(0x5e28_0800 | 3); // sha1h s3, s0
        w3(a, [0x5e00_0000, 0x5e00_1000, 0x5e00_2000, 0x5e00_1000][k as usize / 5], 0, 1, 2);
        a.vmov(1, 3);
        w3(a, 0x5e00_3000, w(0), w(1), w(2)); // sha1su0
        w3(a, 0x5e28_1800, w(0), w(3), 0); // sha1su1
    }), None);
    let r: Vec<u32> = (0..5).map(|k| start[k].wrapping_add(if k < 4 { (c.v[0] >> (32 * k)) as u32 } else { c.v[1] as u32 })).collect();
    assert_eq!(r, [0xa999_3e36, 0x4706_816a, 0xba3e_2571, 0x7850_c26c, 0x9cd0_d89d]);
}

#[test]
fn sha_256() {
    let mut c = machine();
    abc(&mut c);
    // The constants are fractions of the roots of the first primes.
    let primes: Vec<u128> = (2..312).filter(|n| (2..*n).all(|d| n % d != 0)).collect();
    let start: Vec<u32> = primes[..8].iter().map(|p| root(p << 64, 2) as u32).collect();
    let round: Vec<u32> = primes.iter().map(|p| root(p << 96, 3) as u32).collect();
    assert_eq!((start[0], round[63]), (0x6a09_e667, 0xc671_78f2));
    for (k, r) in round.chunks(4).enumerate() { c.sys.ram.write(0x2000 + 16 * k as u64, four(r) as u64); c.sys.ram.write(0x2008 + 16 * k as u64, (four(r) >> 64) as u64) }
    (c.v[0], c.v[1]) = (four(&start[..4]), four(&start[4..]));
    c.x[1] = 0x2000;
    assert_eq!(run(&mut c, |a| for k in 0..16u32 {
        let w = |j: u32| 16 + (k + j) % 4;
        a.vmem_i(true, 4, 2, 1, 16 * k as i64);
        a.v3(0, 2, 0x10, 2, 2, w(0) as u8);
        a.vmov(3, 0);
        w3(a, 0x5e00_4000, 0, 1, 2); // sha256h
        w3(a, 0x5e00_5000, 1, 3, 2); // sha256h2
        w3(a, 0x5e28_2800, w(0), w(1), 0); // sha256su0
        w3(a, 0x5e00_6000, w(0), w(2), w(3)); // sha256su1
    }), None);
    let r: Vec<u32> = (0..8).map(|k| start[k].wrapping_add((c.v[k / 4] >> (32 * (k % 4))) as u32)).collect();
    assert_eq!(r, [0xba78_16bf, 0x8f01_cfea, 0x4141_40de, 0x5dae_2223, 0xb003_61a3, 0x9617_7a9c, 0xb410_ff61, 0xf200_15ad]);
}
