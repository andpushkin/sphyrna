//! Compares engines on random arm64 instructions.
//!
//! It writes a "kernel" that runs many cases at EL1, with its pages where Linux has its own. Each case loads a state,
//! runs a few random instructions, and prints a checksum of the state and of a buffer. Instructions that do not exist
//! count too: the exception they cause is part of the state. Each engine is a command that boots the kernel `{}`:
//!
//!     sphyrna-fuzz-arm --cases 3000 --len 1 --seed 1 --group simd \
//!         "qemu-system-aarch64 -M virt -cpu cortex-a57 -nographic -kernel {}" "sphyrna boot --interp --kernel {}"
//!
//! The first is the reference. A command with `qemu` in it finds its serial port where QEMU has it.
//! Groups: `int`, `simd`, `memory` (all known to a Cortex-A57), `atomic` (needs a Cortex-A76) and `mixed`.
use std::io::Read;
use std::process::{exit, Command, Stdio};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
    fn below(&mut self, n: usize) -> usize { (self.next() % n as u64) as usize }
    fn pick<T: Copy>(&mut self, v: &[T]) -> T { v[self.below(v.len())] }
    fn int(&mut self) -> u64 {
        match self.below(6) {
            0 => self.pick(&[0, 1, 2, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 0x7fff_ffff_ffff_ffff, 1 << 63, u64::MAX]),
            1 => self.next() & 0xff,
            2 => self.next() as i32 as u64,
            _ => self.next(),
        }
    }
    fn vector(&mut self) -> u128 {
        const F: [f64; 18] = [0.0, -0.0, 1.0, -1.5, 3.25, 1e10, -1e20, 2147483647.0, 2147483648.0, -2147483648.5, 0.5, 2.5, 65504.0, 1e-7, 4294967295.5, 9.3e18, f64::INFINITY, f64::NEG_INFINITY];
        let double = |r: &mut Rng| match r.below(10) {
            0 => 0x7ff8_0000_0000_0001 | (r.next() & 1) << 63,
            1 => 0x7ff0_0000_0000_0201,
            2 | 3 => (r.next() as i32 as f64 / 64.0).to_bits(),
            _ => r.pick(&F).to_bits(),
        };
        match self.below(4) {
            0 => double(self) as u128 | (double(self) as u128) << 64,
            1 => (0..4).fold(0, |v, k| {
                let f = match self.below(12) { 0 => 0x7fc0_0001 | (self.next() as u32 & 1) << 31, 1 => 0xff80_2001, 2 | 3 => (self.next() as i16 as f32 / 8.0).to_bits(), _ => (self.pick(&F) as f32).to_bits() };
                v | (f as u128) << (32 * k)
            }),
            2 => (0..16).fold(0, |v, k| v | (self.pick(&[0u8, 1, 0x7f, 0x80, 0xff, 3, 200]) as u128) << (8 * k)),
            _ => self.int() as u128 | (self.int() as u128) << 64,
        }
    }
}
fn bits(i: u32, at: u32, n: u32) -> u32 { i >> at & ((1 << n) - 1) }

// Where things are, from the start of the image.
const SETUP: usize = 0x40;
const VECTORS: usize = 0x800;
const BUFFER: usize = 0x4000;
const OUT: usize = 0x5000;
const CASES: usize = 0x6000;
const CASE: usize = 0x320;
// In a state: x0 to x30, the stack pointer, flags, FPCR (or FPSR afterwards), v0 to v31, and then what exceptions there were.
const SP: usize = 248;
const FLAGS: usize = 256;
const FPCR: usize = 264;
const V: usize = 272;
const ESR: usize = 784;
const HIGH: u64 = 0xffff_0001_0000_0000;
/// The register with the address of the state.
const BASE: u32 = 28;

struct Code(Vec<u32>);
impl Code {
    fn put(&mut self, i: u32) { self.0.push(i) }
    fn ldr(&mut self, t: u32, n: u32, at: usize) { self.put(0xf940_0000 | (at as u32 / 8) << 10 | n << 5 | t) }
    fn str(&mut self, t: u32, n: u32, at: usize) { self.put(0xf900_0000 | (at as u32 / 8) << 10 | n << 5 | t) }
    fn mov(&mut self, d: u32, v: u64) { for k in 0..4 { self.put(if k == 0 { 0xd280_0000 } else { 0xf280_0000 } | k << 21 | ((v >> (16 * k)) as u16 as u32) << 5 | d) } }
    fn msr(&mut self, op1: u32, n: u32, m: u32, op2: u32, t: u32) { self.put(0xd518_0000 | op1 << 16 | n << 12 | m << 8 | op2 << 5 | t) }
    fn mrs(&mut self, op1: u32, n: u32, m: u32, op2: u32, t: u32) { self.put(0xd538_0000 | op1 << 16 | n << 12 | m << 8 | op2 << 5 | t) }
    fn add(&mut self, d: u32, n: u32, v: u32) { self.put(0x9100_0000 | v << 10 | n << 5 | d) }
}

/// Random instructions of a kind, without those whose result the architecture leaves open.
fn instruction(r: &mut Rng, group: &str) -> Vec<u32> {
    let group = if group == "mixed" { r.pick(&["int", "int", "simd", "memory"]) } else { group };
    let other = |r: &mut Rng| loop { let n = r.below(32) as u32; if n != BASE && !(24..=27).contains(&n) { return n } };
    loop {
        let w = r.next() as u32;
        let i = match group {
            "int" => match r.below(3) { 0 => w & !(15 << 25) | r.pick(&[8, 9]) << 25, _ => w & !(15 << 25) | r.pick(&[5, 13]) << 25 },
            "simd" => match r.below(4) {
                0 => w & 0x60ff_ffff | 0x1e00_0000 | (w & 1) << 24,
                1 => w & 0x60ff_ffff | 0x0e00_0000 | (w & 3) << 24 & 0x100_0000 | 1 << 21,
                _ => w & 0x71ff_ffff | 0x0e00_0000,
            },
            "atomic" => {
                let (rs, rt, n) = (other(r), other(r), r.pick(&[26, 27, 31]));
                let size = w & 3 << 30;
                match r.below(4) { 0 => size | 0x08a0_7c00 | w & 0x40_8000 | rs << 16 | n << 5 | rt, 1 if rs & 1 == 0 && rt & 1 == 0 => w & 1 << 30 | 0x0820_7c00 | w & 0x40_8000 | rs << 16 | n << 5 | rt,
                    1 => continue, 2 => size | 0x38bf_c000 | n << 5 | rt, _ => size | 0x3820_0000 | w & 0xc0_f000 | rs << 16 | n << 5 | rt }
            }
            _ => {
                let (t, u, n) = (other(r), other(r), r.pick(&[26, 27, 31]));
                let (size, v) = (w & 3 << 30, w & 1 << 26);
                match r.below(7) {
                    0 => size | 0x3900_0000 | v | w & 3 << 22 | (w & 31) << 10 | n << 5 | t,
                    1 => size | 0x3800_0000 | v | w & 3 << 22 | w & 0x1f_fc00 | n << 5 | t,
                    2 => size | 0x3820_0800 | v | w & 3 << 22 | r.pick(&[24, 25]) << 16 | w & 0xf000 | n << 5 | t,
                    3 | 4 => { if t == u && v == 0 { continue } size | 0x2800_0000 | v | w & 7 << 22 | w & 0x3f_8000 | u << 10 | n << 5 | t }
                    5 => w & 1 << 30 | 0x0c00_0000 | w & 3 << 23 | w & 1 << 22 | if w >> 24 & 1 != 0 { w & 1 << 21 } else { 0 } | if w >> 23 & 1 != 0 { r.pick(&[24, 25, 31]) << 16 } else { 0 } | w & 0xfc00 | n << 5 | w & 31,
                    _ => {
                        let s = other(r);
                        if t == s || u == s || t == u || t == 31 || s == 31 { continue }
                        let k = r.pick(&[0u32, 0, 0x20_0000]);
                        if k != 0 && size >> 31 == 0 { continue }
                        let second = if k != 0 { u } else { 31 };
                        let order = w & 1 << 15;
                        // Between the two something that changes what is stored.
                        return vec![size | 0x085f_0000 & !0x1f_0000 | 0x1f_0000 | k | order | second << 10 | n << 5 | t, 0x9100_0400 | t << 5 | t, size | 0x0800_0000 | k | order | s << 16 | second << 10 | n << 5 | t]
                    }
                }
            }
        };
        let (d, n) = (bits(i, 0, 5), bits(i, 5, 5));
        if d == BASE { continue }
        match group {
            "int" => {}

            "simd" => {}
            "atomic" => {}
            _ => {
                let writes_back = bits(i, 27, 3) == 7 && bits(i, 24, 1) == 0 && bits(i, 21, 1) == 0 && bits(i, 10, 1) == 1 || bits(i, 27, 3) == 5 && bits(i, 23, 1) == 1;
                if writes_back && bits(i, 26, 1) == 0 && (d == n && n != 31) { continue }
                // Hints to load ahead, some with rights of their own.
                if bits(i, 27, 3) == 7 && bits(i, 30, 2) == 3 && bits(i, 26, 1) == 0 && bits(i, 22, 2) == 2 { continue }
            }
        }
        return vec![i]
    }
}

struct Program { image: Vec<u8>, cases: Vec<Vec<u32>> }

fn program(seed: u64, cases: usize, len: usize, group: &str, only: Option<usize>, serial: u64) -> Program {
    let mut r = Rng(seed);
    let mut all = vec![];
    let mut image = vec![0u8; CASES];
    let mut run = Code(vec![]);
    // The checksum of the state and the buffer into x0, after a case; x1 to x5 are free.
    let from = CASES + CASE * cases;
    for k in 0..cases {
        let mut c = vec![0u8; CASE];
        let mut put = |at: usize, v: u64| c[at..at + 8].copy_from_slice(&v.to_le_bytes());
        let buffer = HIGH + BUFFER as u64;
        for n in 0..31 { put(8 * n, r.int()) }
        for n in 24..26 { put(8 * n, r.next() & 0xf) }
        for n in 26..28 { put(8 * n, buffer + 0x800 + if r.below(4) == 0 && group != "atomic" { r.next() & 31 } else { r.next() & 0x70 }) }
        put(8 * BASE as usize, 0);
        put(SP, buffer + 0x800 + (r.next() & 0x70));
        put(FLAGS, (r.next() & 15) << 28);
        put(FPCR, if r.below(6) == 0 { (r.next() & 3) << 22 } else { 0 });
        for n in 0..32 { let v = r.vector(); put(V + 16 * n, v as u64); put(V + 16 * n + 8, (v >> 64) as u64) }
        let code: Vec<u32> = (0..len).flat_map(|_| instruction(&mut r, group)).collect();
        image.extend(&c);
        all.push(code.clone());
        if only.is_some_and(|o| o != k) { continue }

        run.mov(BASE, HIGH + (CASES + CASE * k) as u64);
        for n in 0..32 { run.put(0x3dc0_0000 | (V as u32 / 16 + n) << 10 | BASE << 5 | n) }
        run.ldr(0, BASE, FLAGS); run.msr(3, 4, 2, 0, 0);
        run.ldr(0, BASE, FPCR); run.msr(3, 4, 4, 0, 0);
        run.msr(3, 4, 4, 1, 31);
        run.ldr(0, BASE, SP); run.add(31, 0, 0);
        for n in 0..31 { if n != BASE { run.ldr(n, BASE, 8 * n as usize) } }
        run.mov(BASE, HIGH + OUT as u64);
        run.0.extend(&code);
        for n in 0..31 { run.str(n, BASE, 8 * n as usize) }
        for n in 0..32 { run.put(0x3d80_0000 | (V as u32 / 16 + n) << 10 | BASE << 5 | n) }
        run.add(0, 31, 0); run.str(0, BASE, SP);
        run.mrs(3, 4, 2, 0, 0); run.str(0, BASE, FLAGS);
        // Without underflow and denormal numbers, which processors may see differently.
        run.mrs(3, 4, 4, 1, 0);
        run.mov(1, 1 << 27 | 0x17);
        run.put(0x8a01_0000);
        run.str(0, BASE, FPCR);
        run.msr(3, 4, 4, 0, 31);
        // Checksum over the buffer and the state after it.
        let print = |run: &mut Code| {
            // x0 as 16 digits, or with one more for the end of the line.
            run.mov(4, 0xffff_0000_4000_0000 | serial & 0x3fff_ffff);
            run.put(0xd280_0205); // mov x5, #16
            run.put(0x93c0_f000); // ror x0, x0, #60
            run.put(0x9240_0c01); // and x1, x0, #15
            run.put(0xf100_283f); // cmp x1, #10
            run.put(0x9100_c022); // add x2, x1, #'0'
            run.put(0x9101_5c21); // add x1, x1, #'a' - 10
            run.put(0x9a82_2021); // csel x1, x1, x2, cs
            run.put(0x3900_0081); // strb w1, [x4]
            run.put(0xf100_04a5); // subs x5, x5, #1
            run.put(0x54ff_ff01); // b.ne back to `ror`
            run.put(0xd280_0141); run.put(0x3900_0081);
        };
        if only.is_some() {
            for at in 0..(ESR + 8) / 8 { run.ldr(0, BASE, 8 * at); print(&mut run) }
            run.mov(28, HIGH + BUFFER as u64);
            for at in 0..512 { run.ldr(0, BASE, 8 * at); print(&mut run) }
        } else {
            run.mov(1, HIGH + BUFFER as u64);
            run.mov(2, (OUT - BUFFER + ESR + 8) as u64 / 8);
            run.mov(3, 0x100_0000_01b3);
            run.put(0xf840_8424); // ldr x4, [x1], #8
            run.put(0xca04_0000); // eor x0, x0, x4
            run.put(0x9b03_7c00); // mul x0, x0, x3
            run.put(0x93c0_7400); // ror x0, x0, #29
            run.put(0xf100_0442); // subs x2, x2, #1
            run.put(0x54ff_ff61); // b.ne back to `ldr`
            print(&mut run)
        }
        run.str(31, BASE, ESR);
    }
    run.mov(0, 0x8400_0008);
    run.put(0xd400_0002); // hvc #0
    run.put(0x1400_0000);

    let mut s = Code(vec![]);
    // Where this is in physical memory: x10. Pages of 2 MiB lead there from `HIGH`, and 1 GiB to the serial port.
    s.put(0x1000_000a | ((-(SETUP as i64) as u32 & 0x1f_ffff) >> 2) << 5); // adr x10, start
    s.mov(0, 3 << 20); s.msr(0, 1, 0, 2, 0);
    s.mov(0, 0xff); s.msr(0, 10, 2, 0, 0);
    s.mov(0, 5 << 32 | 2 << 30 | 0x3510_3510 | 16 << 16 | 16); s.msr(0, 2, 0, 2, 0);
    s.put(0x9140_0400 | 10 << 5 | 11); // add x11, x10, #0x1000
    s.put(0x9140_0800 | 10 << 5 | 12);
    s.put(0x9140_0c00 | 10 << 5 | 13);
    s.add(0, 12, 3); s.str(0, 11, 0);
    s.add(0, 13, 3); s.str(0, 12, 32);
    s.mov(0, serial & !0x3fff_ffff | 0x405 | 1 << 53 | 1 << 54); s.str(0, 12, 8);
    // Normal memory for all else.
    s.mov(0, 0x701);
    s.put(0x8b00_0140); // add x0, x10, x0
    s.mov(1, 0x20_0000);
    for k in 0..64 { s.str(0, 13, 8 * k); s.put(0x8b01_0000) }
    // The same at its physical address, for the way there.
    s.mov(0, 0x701);
    s.put(0xd35e_fd42); // lsr x2, x10, #30
    s.put(0xaa02_7800); // orr x0, x0, x2, lsl #30
    s.put(0x9140_0000 | 0x3000 >> 12 << 10 | 11 << 5 | 14); // add x14, x11, #0x3000: the buffer, as a table for now
    s.put(0x9140_0400 | 14 << 5 | 3); // add x3, x14, #0x1000: the state, likewise
    s.add(1, 3, 3); s.str(1, 14, 0);
    s.put(0xf822_7860); // str x0, [x3, x2, lsl #3]
    s.msr(0, 2, 0, 0, 14); s.msr(0, 2, 0, 1, 11);
    s.mov(0, HIGH + VECTORS as u64); s.msr(0, 12, 0, 0, 0);
    s.put(0xd508_871f); s.put(0xd503_3f9f); s.put(0xd503_3fdf);
    s.mrs(0, 1, 0, 0, 0); s.put(0xb240_0000); s.msr(0, 1, 0, 0, 0); // orr x0, x0, #1
    s.put(0xd503_3fdf);
    // Clear what was borrowed, from where the program stays.
    s.mov(1, HIGH + from as u64);
    s.put(0xd61f_0020);
    assert!(SETUP + 4 * s.0.len() <= VECTORS, "{}", s.0.len());
    let mut first = Code(vec![]);
    first.mov(1, HIGH + BUFFER as u64);
    first.str(31, 1, 0);
    // The lower half is empty from now on.
    first.mrs(0, 2, 0, 2, 2); first.put(0xb279_0042); first.msr(0, 2, 0, 2, 2); // orr x2, x2, #0x80
    first.put(0xd508_871f); first.put(0xd503_3f9f); first.put(0xd503_3fdf);
    // Something in the buffer.
    first.mov(2, 0x0123_4567_89ab_cdef);
    first.mov(3, 512);
    first.put(0xf800_8422); first.put(0x93c2_1442); first.put(0x8b03_0042); first.put(0xf100_0463); first.put(0x54ff_ff81);
    let run = [first.0, run.0].concat();
    // An exception: remember why, and go on behind it.
    let mut v = Code(vec![]);
    v.msr(3, 13, 0, 2, 0);
    v.mrs(0, 5, 2, 0, 0); v.str(0, BASE, ESR);
    v.mrs(0, 4, 0, 1, 0); v.add(0, 0, 4); v.msr(0, 4, 0, 1, 0);
    v.mrs(3, 13, 0, 2, 0);
    v.put(0xd69f_03e0);

    let mut place = |at: usize, code: &[u32]| for (k, w) in code.iter().enumerate() { image[at + 4 * k..at + 4 * k + 4].copy_from_slice(&w.to_le_bytes()) };
    place(0, &[0x1400_0000 | SETUP as u32 / 4]);
    place(SETUP, &s.0);
    place(VECTORS + 0x200, &v.0);
    for w in run { image.extend(w.to_le_bytes()) }
    let size = (image.len() as u64 + 0x1_0000).to_le_bytes();
    image[16..24].copy_from_slice(&size);
    image[24] = 10;
    image[56..60].copy_from_slice(b"ARM\x64");
    assert!(image.len() < 128 << 20);
    Program { image, cases: all }
}

/// The lines that an engine printed.
fn output(engine: &str, p: &Program, name: &str) -> Vec<String> {
    let file = std::env::temp_dir().join(format!("sphyrna-fuzz-{}-{name}", std::process::id()));
    std::fs::write(&file, &p.image).unwrap();
    let mut child = Command::new("sh").arg("-c").arg(engine.replace("{}", file.to_str().unwrap())).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
    let mut s = String::new();
    let _ = child.stdout.take().unwrap().read_to_string(&mut s);
    let _ = child.wait();
    let _ = std::fs::remove_file(&file);
    s.lines().map(|l| l.trim().to_string()).filter(|l| l.len() == 16).collect()
}
fn serial(engine: &str) -> u64 { if engine.contains("qemu") { 0x900_0000 } else { 0xe100_0000 } }

fn main() {
    let (mut cases, mut len, mut seed, mut group, mut show) = (2000, 1, 1, "int".to_string(), 8);
    let mut engines = vec![];
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut n = || args.next().unwrap_or_default();
        match a.as_str() {
            "--cases" => cases = n().parse().unwrap(), "--len" => len = n().parse().unwrap(), "--seed" => seed = n().parse().unwrap(),
            "--group" => group = n(), "--show" => show = n().parse().unwrap(),
            _ => engines.push(a),
        }
    }
    if engines.len() < 2 { eprintln!("two engines are needed, such as in the text at the top of the source"); exit(2) }
    let make = |e: &str, only| program(seed, cases, len, &group, only, serial(e));
    let results: Vec<_> = std::thread::scope(|s| {
        let t: Vec<_> = engines.iter().enumerate().map(|(k, e)| s.spawn(move || output(e, &make(e, None), &k.to_string()))).collect();
        t.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut bad = false;
    for (e, r) in engines.iter().zip(&results).skip(1) {
        if r.len() != cases || results[0].len() != cases { println!("{} and {} results of {cases}: {e}", results[0].len(), r.len()); bad = true }
        let wrong: Vec<usize> = (0..r.len().min(results[0].len())).filter(|k| r[*k] != results[0][*k]).collect();
        println!("{group}, seed {seed}: {} of {cases} differ: {e}", wrong.len());
        bad |= !wrong.is_empty();
        for k in wrong.into_iter().take(show) {
            let p = make(&engines[0], Some(k));
            println!("case {k}: {}", p.cases[k].iter().map(|i| format!("{i:08x}")).collect::<Vec<_>>().join(" "));
            let (a, b) = (output(&engines[0], &p, "a"), output(e, &make(e, Some(k)), "b"));
            let block = &p.image[CASES + CASE * k..][..CASE];
            let before = |at: usize| if at + 8 <= CASE { u64::from_le_bytes(block[at..at + 8].try_into().unwrap()) } else { 0 };
            for (j, (x, y)) in a.iter().zip(&b).enumerate().filter(|(_, (x, y))| x != y).take(6) {
                let at = 8 * j;
                let name = match at { SP => "sp".into(), FLAGS => "flags".into(), FPCR => "fpsr".into(), ESR => "esr".into(), 0..=247 => format!("x{j}"), V..ESR => format!("v{}.{}", (at - V) / 16, (at - V) / 8 % 2), _ => format!("buffer+{:x}", at - ESR - 8) };
                println!("   {name}: {x} here {y}")
            }
            if let [i] = p.cases[k][..] {
                let v = |n: u32| format!("{:016x}{:016x}", before(V + 16 * n as usize + 8), before(V + 16 * n as usize));
                if group == "simd" { println!("   d {} n {} m {} a {} fpcr {:x}", v(bits(i, 0, 5)), v(bits(i, 5, 5)), v(bits(i, 16, 5)), v(bits(i, 10, 5)), before(FPCR)) }
                else { println!("   n {:x} m {:x}", before(8 * bits(i, 5, 5) as usize), before(8 * bits(i, 16, 5) as usize)) }
            }
        }
    }
    exit(bad as i32)
}
