//! What the translator believes about the guest's instructions, against the interpreter, and one run of the whole engine.
use super::leads;
use super::translate::{sets_flags, target, Mode};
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
    a.add_i(true, 1, 1, 8);
    a.subs_i(true, 2, 2, 1);
    let more = a.b_cond(cc::NE);
    a.fix_to(more, top);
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

/// The same program, translated and interpreted. There is one machine for a whole process, so this is the only test with KVM.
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
    assert!(slow.x[7] != 0 && slow.v[1] != 0 && own.read::<u64>(0x20ff8) != 0);
}
