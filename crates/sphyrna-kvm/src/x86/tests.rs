//! What the translator believes about the guest's instructions, against the interpreter, and one run of the whole engine.
use super::leads;
use super::translate::{first_constants, sets_flags, target, Block, Mode};
use super::Processor;
use crate::numbers::{ends, is_branch, is_direct, reads_flags};
use sphyrna_a64::{cc, Asm, Sh};
use sphyrna_arm::{step, Cpu, Sys, Trap};
use sphyrna_mem::{ArmBus, Bus, End, Ram};
use std::sync::Arc;

/// A machine without devices, which the first call to the firmware switches off.
#[derive(Default)]
struct Nothing(Option<End>);
impl Bus for Nothing {
    fn read(&mut self, _: u64, _: usize) -> u64 { 0 }
    fn write(&mut self, _: u64, _: usize, _: u64) {}
    fn over(&self) -> Option<End> { self.0 }
    fn poll(&mut self) -> bool { false }
    fn sleep(&mut self) {}
}
impl ArmBus for Nothing {
    fn reg_read(&mut self, _: (u32, u32, u32, u32)) -> Option<u64> { None }
    fn reg_write(&mut self, _: (u32, u32, u32, u32), _: u64) -> Option<()> { None }
    fn call(&mut self, _: &mut [u64; 4]) { self.0 = Some(End::Off) }
}
/// With floating point allowed.
fn cpu(ram: &Arc<Ram>) -> Cpu {
    let mut c = Cpu::new(Sys::new(ram.clone(), Box::new(Nothing::default())));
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
        let m = Mode { el: b(0) as u8, fp: b(1), slow: b(2), counter: b(3), zero: b(4), second: b(5), fixed: b(6).then_some(0) };
        assert_eq!(m.bits() & ((1 << 48) - 1), 0);
        all.insert(m.bits());
    }
    assert_eq!(all.len(), 128);
}

/// A jump may lead to one place only, whatever a program says about where it is.
#[test]
fn jumps_for_all() {
    let user = Mode { el: 0, fp: true, slow: false, counter: true, zero: true, second: false, fixed: None };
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
    let mode = Mode { el: 1, fp: true, slow: false, counter: true, zero: true, second: false, fixed: Some(0xffff_8000_0000_5000) };
    let mut random = Random(3);
    // For each instruction of the guest: how many accesses of its memory there are.
    let accesses = |i: u32, gs: bool| {
        let page = |n: usize| (n < 1024).then_some(if n == 0 { i } else { 0xd65f_03c0 });
        let out = Block::translate(&page, 0, mode, gs, &mut first_constants());
        let mut n = 0;
        for x in &mut Decoder::with_ip(64, &out.code, 0, DecoderOptions::NONE) {
            let memory = (0..x.op_count()).any(|k| x.op_kind(k) == OpKind::Memory) && x.memory_base() != Register::RSP && x.mnemonic() != iced_x86::Mnemonic::Lea && x.mnemonic() != iced_x86::Mnemonic::Nop;
            assert!(gs || x.segment_prefix() != Register::GS, "{i:#010x}: {x}");
            if !memory { continue }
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
        let n = accesses(i, true);
        assert_eq!(accesses(i, false), n, "{i:#010x}");
        seen += (n > 0) as u32
    }
    assert!(seen > 50_000, "{seen}");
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

/// The next test once more, in a process of its own, with the code for processors where `gs` cannot be used.
#[test]
fn as_the_interpreter_without_gs() {
    let r = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", "x86::tests::as_the_interpreter"]).env("SPHYRNA_GS", "0").output().unwrap();
    let said = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&r.stderr));
}

/// The same program, translated and interpreted. There is one machine for a whole process, so this is the only test with KVM here.
#[test]
fn as_the_interpreter() {
    if let Err(e) = std::fs::File::options().read(true).write(true).open("/dev/kvm") { eprintln!("not tested: /dev/kvm: {e}"); return }
    let mut a = Asm::default();
    program(&mut a);
    let start = |ram: &Arc<Ram>| {
        for (k, w) in a.code.iter().enumerate() { ram.write(0x10000 + 4 * k as u64, *w) }
        let mut c = cpu(ram);
        c.pc = 0x10000;
        c
    };
    let own = Arc::new(Ram::new(4 << 20).unwrap());
    let mut slow = start(&own);
    let t = loop { if let Err(t) = step(&mut slow) { break t } };
    assert_eq!(t, Trap::Hvc(0));

    let ram = Arc::new(Ram::new(4 << 20).unwrap());
    let mut p = match Processor::new(&ram, || start(&ram)) { Ok(p) => p, Err(e) => { eprintln!("not tested: {e}"); return } };
    assert_eq!(p.run().unwrap(), End::Off);
    // SAFETY: the machine stands still.
    let fast = unsafe { &*p.cpu };
    assert_eq!((fast.x, fast.v, fast.nzcv(), fast.fpsr), (slow.x, slow.v, slow.nzcv(), slow.fpsr));
    assert!((0x20000..0x21000).step_by(8).all(|k| ram.read::<u64>(k) == own.read::<u64>(k)));
    assert_eq!(slow.x[10], 50);
    assert!(slow.x[7] != 0 && slow.v[1] != 0 && own.read::<u64>(0x20ff8) != 0);
}
