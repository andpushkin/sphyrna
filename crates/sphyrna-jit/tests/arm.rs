//! Programs for an arm64 guest, translated and interpreted. They are in a process of their own, because there is one handler of signals in each.
#![cfg(target_arch = "aarch64")]
use sphyrna_jit::arm::Processor;
use sphyrna_a64::{cc, Asm, Sh, R};
use sphyrna_arm::{bits, exists, step, Cpu, Sys};
use sphyrna_mem::{ArmBus, Bus, End, Ram};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Arc;

/// A machine without devices, which a call to the firmware switches off.
struct Nothing(Arc<AtomicBool>);
impl Bus for Nothing {
    fn read(&mut self, at: u64, _: usize) -> u64 { at }
    fn write(&mut self, _: u64, _: usize, _: u64) {}
    fn over(&self) -> Option<End> { self.0.load(SeqCst).then_some(End::Off) }
    fn poll(&mut self) -> bool { false }
    fn sleep(&mut self) {}
}
impl ArmBus for Nothing {
    fn reg_read(&mut self, _: (u32, u32, u32, u32)) -> Option<u64> { None }
    fn reg_write(&mut self, _: (u32, u32, u32, u32), _: u64) -> Option<()> { None }
    fn call(&mut self, _: &mut [u64; 4]) { self.0.store(true, SeqCst) }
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

const SIZE: u64 = 4 << 20;
const VECTORS: u64 = 0x2000;
const HVC: u32 = 0xd400_0002;
const ISB: u32 = 0xd503_3fdf;
const DSB: u32 = 0xd503_3b9f;
const ERET: u32 = 0xd69f_03e0;

/// The same machine twice: translated and interpreted.
struct Pair { fast: Processor, slow: Cpu, ram: [Arc<Ram>; 2], over: Arc<AtomicBool> }
impl Pair {
    fn new() -> Pair {
        let over = Arc::new(AtomicBool::new(false));
        let ram = [(); 2].map(|_| Arc::new(Ram::new(SIZE).unwrap()));
        let mut cpus = ram.iter().map(|r| {
            let mut c = Cpu::new(Sys::new(r.clone(), Box::new(Nothing(over.clone()))));
            // Exceptions of EL1 end the program.
            r.write(VECTORS + 0x200, HVC);
            // msr cpacr_el1, x0 and msr vbar_el1, x1
            (c.x[0], c.x[1]) = (3 << 20, VECTORS);
            for i in [0xd518_1040u32, 0xd518_c001] { r.write(0, i); c.pc = 0; step(&mut c).unwrap() }
            c
        });
        let (fast, slow) = (Processor::new(cpus.next().unwrap()), cpus.next().unwrap());
        drop(cpus);
        Pair { fast, slow, ram, over }
    }
    fn each(&mut self, mut f: impl FnMut(&mut Cpu)) { f(self.fast.cpu()); f(&mut self.slow) }
    fn write(&self, at: u64, code: &[u32]) { for r in &self.ram { for (k, w) in code.iter().enumerate() { r.write(at + 4 * k as u64, *w) } } }
    /// Run both from an address until the guest switches off.
    fn run(&mut self, pc: u64, what: &str) {
        self.each(|c| c.pc = pc);
        static PENDING: AtomicU64 = AtomicU64::new(0);
        self.over.store(false, SeqCst);
        sphyrna_arm::run(&mut self.slow, &PENDING);
        self.over.store(false, SeqCst);
        self.fast.run();
        let of = |c: &Cpu| (c.x, c.v, c.nzcv(), (c.fpsr, c.fpcr), [c.pc, c.elr, c.spsr, c.esr, c.far, c.el, c.daif, c.pan, c.sp_el0], c.thread);
        let (a, b) = (of(self.fast.cpu()), of(&self.slow));
        assert!(a == b, "{what}\ntranslated  {a:x?}\ninterpreted {b:x?}");
    }
    fn same_memory(&self, from: u64, to: u64, what: &str) {
        for at in (from..to).step_by(8) { assert_eq!(self.ram[0].read::<u64>(at), self.ram[1].read::<u64>(at), "{what}: at {at:#x}") }
    }
}

/// Instructions that work with registers only, all numbers of registers among them.
#[test]
fn registers() {
    let (mut p, mut r) = (Pair::new(), Random(1));
    let mut at = 0x10000;
    for round in 0..3000 {
        let (x, v): ([u64; 32], [u128; 32]) = (std::array::from_fn(|_| { let v = r.next(); if v & 7 == 0 { v >> 60 } else { v } }), std::array::from_fn(|_| (r.next() as u128) << 64 | r.next() as u128));
        p.each(|c| { c.x = x; c.v = v; c.fpsr = 0; c.fpcr = 0; c.set_nzcv(round & 15) });
        let mut code = vec![];
        while code.len() < 12 {
            let class = [5, 13, 7, 15, 8, 9][r.next() as usize % 6];
            let i = r.next() as u32 & !(15 << 25) | class << 25;
            let fine = match class {
                // All of these are defined but `addg`, and some fields of others.
                8 | 9 => { p.slow.sys.ram.write(0, i); let old = (p.slow.x, p.slow.nzcv()); p.slow.pc = 0; let ok = step(&mut p.slow).is_ok(); p.slow.x = old.0; p.slow.set_nzcv(old.1); ok && bits(i, 24, 5) != 16 }
                _ => exists(&mut p.slow, i),
            };
            if fine { code.push(i) }
        }
        code.push(HVC);
        p.write(at, &code);
        p.run(at, &format!("{code:x?}"));
        at += 4 * code.len() as u64;
    }
}

/// Loads and stores of all kinds, at the end of a page too, and at addresses where there is no memory.
#[test]
fn memory() {
    let (mut p, mut r) = (Pair::new(), Random(2));
    let mut at = 0x10000;
    for k in (0x20_0000..0x20_8000).step_by(8) { let v = r.next(); for m in &p.ram { m.write(k, v) } }
    for _ in 0..12000 {
        let x: [u64; 32] = std::array::from_fn(|_| match r.next() {
            v if v & 15 == 0 => v,
            v if v & 15 < 4 => v >> 8 & 63,
            v => 0x20_1000 + (v >> 8 & 7) * 0x1000 - if v & 16 == 0 { v >> 16 & 0xff8 } else { v >> 16 & 31 },
        });
        p.each(|c| c.x = x);
        let mut code: Vec<u32> = (0..3).map(|_| {
            let v = r.next();
            let i = v as u32 & !(5 << 25) | 4 << 25;
            // More of those that there are few of: `ldxr`, `stxr`, and atomics.
            match v >> 60 { 0 | 1 => i & 0xc000_83ff | 0x0800_7c00 | (v >> 32) as u32 & 0x5f_0000, 2 => i & 0xc0df_83ff | 0x3820_0000, 3 => 0xd50b_7420 | i & 31, _ => i }
        }).collect();
        code.push(HVC);
        p.write(at, &code);
        p.run(at, &format!("{code:x?} {x:x?}"));
        at += 4 * code.len() as u64;
    }
    p.same_memory(0x20_0000, 0x20_9000, "the data");
}

/// Branches of all kinds, and a function that changes.
#[test]
fn branches() {
    let mut p = Pair::new();
    let mut a = Asm::default();
    a.imm(1, 300);
    a.imm(20, 0);
    a.imm(12, 0x12000);
    a.imm(13, 0x5280_002a); // mov w10, #1
    a.imm(14, 0xd65f_03c0); // ret
    a.imm(3, 31);
    let top = a.here();
    // Every condition, and a bit in the upper and the lower half.
    a.w(0xd51b_4201); // msr nzcv, x1
    a.lsl_i(true, 2, 1, 28);
    a.msr_nzcv(2);
    for c in 0..15 { let f = a.b_cond(c); a.add_i(true, 20, 20, 1 + c as u64); a.fix(f); a.madd(true, 20, 20, 3, 1) }
    for bit in [0, 3, 30, 33] { let f = a.tbz(2, bit); a.add_i(true, 20, 20, 7); a.fix(f); let f = a.tbnz(18, bit); a.add_i(true, 20, 20, 9); a.fix(f) }
    a.and(true, 16, 1, 3, Sh::Lsl, 0);
    let f = a.cbz(true, 16); a.add_i(true, 20, 20, 5); a.fix(f);
    // The function is in another page. `stlr` is as good as any store.
    a.w(0xb900_0000 | 12 << 5 | 13);
    a.w(0xb900_0400 | 12 << 5 | 14);
    for i in [0xd50b_7b2c, DSB, 0xd50b_752c, DSB, ISB] { a.w(i) }
    for _ in 0..2 {
        a.blr(12);
        a.madd(true, 20, 20, 3, 10);
        let from = 0x10000 + 4 * a.code.len() as i64;
        a.w(0x9400_0000 | ((0x12000 - from) >> 2) as u32 & 0x3ff_ffff);
        a.madd(true, 20, 20, 3, 10)
    }
    a.add_i(true, 13, 13, 32);
    a.subs_i(true, 1, 1, 1);
    let f = a.b_cond(cc::NE);
    a.fix_to(f, top);
    a.w(HVC);
    p.write(0x10000, &a.code);
    p.run(0x10000, "branches");
    assert_eq!(p.slow.x[10], 300);
}

/// A guest with page tables, programs at EL0, and two address spaces.
#[test]
fn pages() {
    let mut p = Pair::new();
    let (user_code, user_data, data) = (0x4_0000u64, 0x4_4000u64, 0x4_8000u64);
    const USED: u64 = 1 << 10 | 3;
    const USER: u64 = USED | 1 << 6 | 1 << 11;
    for m in &p.ram {
        // Two sets of three tables. What is below 0x40000 is the kernel's in both.
        for (k, t) in [0x1_0000u64, 0x1_3000].into_iter().enumerate() {
            m.write(t, t + 0x1000 | 3);
            m.write(t + 0x1000, t + 0x2000 | 3);
            for n in 0..0x40u64 { m.write(t + 0x2000 + 8 * n, n << 12 | USED) }
            let k = k as u64 * 0x1000;
            for (va, pa, how) in [(user_code, 0x10_0000 + k, USER), (user_data, 0x11_0000 + k, USER), (data, 0x12_0000 + k, USED)] { m.write(t + 0x2000 + (va >> 9), pa | how) }
        }
        for k in 0..4u64 {
            // movz x0, #k; ldr x1, [x2]; add x1, x1, #1; str x1, [x2]; svc #0; then what must not run
            for (n, i) in [0xd280_0000 | (k as u32 + 1) << 5, 0xf940_0041u32, 0x9100_0421, 0xf900_0041, 0xd400_0001, 0xd280_0000].into_iter().enumerate() { m.write(0x10_0000 + 0x1000 * k + 4 * n as u64, i) }
            m.write(0x11_0000 + 0x1000 * k, 100 * k);
            m.write(0x12_0000 + 0x1000 * k, 1000 * k + 7)
        }
        // Programs come back with `svc`: go on where x28 says.
        m.write(VECTORS + 0x400, 0xd61f_0380u32);
    }
    let mut a = Asm::default();
    let msr = |a: &mut Asm, name: u32, v: u64| { a.imm(0, v); a.w(0xd518_0000 | name) };
    let spaces = [0x1_0000u64 | 1 << 48, 0x1_3000 | 5 << 48];
    msr(&mut a, 0x2000, spaces[0]); // ttbr0_el1
    msr(&mut a, 0x2040, 25 | 25 << 16 | 2 << 30); // tcr_el1
    msr(&mut a, 0x1000, 0x30d0_0981); // sctlr_el1
    a.w(ISB);
    for (r, v) in [(2, user_data), (3, 31), (19, 40), (20, 0), (21, data), (26, spaces[0]), (27, spaces[0] ^ spaces[1])] { a.imm(r as R, v) }
    let top = a.here();
    msr(&mut a, 0x4020, user_code); // elr_el1
    msr(&mut a, 0x4000, 0); // spsr_el1
    let back = a.adr(28);
    a.w(ERET);
    a.fix(back);
    a.madd(true, 20, 20, 3, 0);
    a.madd(true, 20, 20, 3, 1);
    a.mem_i(true, 3, 4, 21, 0);
    a.madd(true, 20, 20, 3, 4);
    a.w(0xf840_0844); // ldtr x4, [x2]
    a.madd(true, 20, 20, 3, 4);
    // Every third time, move the pages of the first space: to other memory and back.
    a.imm(5, 3);
    a.udiv(true, 6, 19, 5);
    a.msub(true, 6, 6, 5, 19);
    let not = a.cbnz(true, 6);
    for va in [user_code, user_data, data] {
        a.imm(7, 0x1_2000 + (va >> 9));
        a.mem_i(true, 3, 8, 7, 0);
        a.logic_i(true, 2, 8, 8, 0x2000);
        a.mem_i(false, 3, 8, 7, 0);
        a.w(DSB);
        a.imm(8, va >> 12);
        a.w(0xd508_8368); // tlbi vaae1is, x8
        a.w(DSB);
        a.w(ISB)
    }
    a.fix(not);
    // The other space, and nothing is said about the pages.
    a.eor(true, 26, 26, 27, Sh::Lsl, 0);
    a.w(0xd518_201a);
    a.w(ISB);
    a.subs_i(true, 19, 19, 1);
    let more = a.b_cond(cc::NE);
    a.fix_to(more, top);
    // The kernel may use the program's page until PAN is set.
    a.w(0xd500_409f);
    a.mem_i(true, 3, 9, 2, 0);
    a.mem_i(false, 3, 20, 2, 0);
    a.w(0xd500_419f);
    a.mem_i(true, 3, 9, 2, 0);
    a.imm(20, 0);
    a.w(HVC);
    p.write(0x1000, &a.code);
    p.run(0x1000, "pages");
    p.same_memory(0x10_0000, 0x13_0000, "programs and their data");
    assert_eq!((p.slow.far, p.slow.esr), (user_data, 0x25 << 26 | 1 << 25 | 15), "PAN");
    assert!(p.slow.x[20] != 0);
    // Programs have counted on both pages of the first space, and on the only one of the second.
    let used = (0..4).filter(|k| p.ram[0].read::<u64>(0x11_0000 + 0x1000 * k) > 100 * k).count();
    assert_eq!(used, 3);
}

/// Something from outside is seen in a loop that never leaves translated code.
#[test]
fn interrupted() {
    let mut p = Pair::new();
    p.write(0x1000, &[0x1400_0000]);
    p.fast.cpu().pc = 0x1000;
    p.over.store(false, SeqCst);
    let (pending, over) = (p.fast.pending(), p.over.clone());
    let t = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(50)); over.store(true, SeqCst); pending.store(1, SeqCst) });
    assert_eq!(p.fast.run(), End::Off);
    t.join().unwrap();
}
