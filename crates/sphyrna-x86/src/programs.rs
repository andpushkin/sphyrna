//! Instructions as a program gives them, on this process's own memory.
use crate::interp::{step, Trap};
use crate::x87::{xrestore, xsave};
use crate::{Cpu, F80, XSAVE_SIZE};
use iced_x86::{Decoder, DecoderOptions};

/// Run all instructions in `code`.
fn run(c: &mut Cpu, code: &[u8]) -> Result<(), Trap> {
    let mut d = Decoder::with_ip(64, code, 0x1000, DecoderOptions::NONE);
    while d.can_decode() {
        let i = d.decode();
        assert!(!i.is_invalid());
        c.rip = i.ip();
        step(c, &i)?;
        assert_eq!(c.rip, i.next_ip());
    }
    Ok(())
}

#[test]
fn wide_products_and_quotients() {
    let mut c = Cpu::default();
    (c.gpr[0], c.gpr[3]) = (u64::MAX, u64::MAX);
    run(&mut c, &[0x48, 0xf7, 0xe3]).unwrap(); // mul rbx
    assert_eq!((c.gpr[0], c.gpr[2], c.cf(), c.of()), (1, u64::MAX - 1, true, true));
    run(&mut c, &[0x48, 0xf7, 0xf3]).unwrap(); // div rbx
    assert_eq!((c.gpr[0], c.gpr[2]), (u64::MAX, 0));
    (c.gpr[0], c.gpr[3]) = (-7i64 as u64, 3);
    run(&mut c, &[0x48, 0x0f, 0xaf, 0xc3]).unwrap(); // imul rax, rbx
    assert_eq!((c.gpr[0] as i64, c.cf()), (-21, false));
    // 32 bits: -21 / 4 is -5 and -1 remain, and the upper halves are zero.
    (c.gpr[0], c.gpr[2], c.gpr[3]) = (-21i64 as u64, u64::MAX, 4);
    run(&mut c, &[0xf7, 0xfb]).unwrap(); // idiv ebx
    assert_eq!((c.gpr[0], c.gpr[2]), (-5i32 as u32 as u64, u32::MAX as u64));
    // By zero, and a quotient that does not fit. Nothing changes.
    for (a, d, b) in [(1, 0, 0), (0, 5, 5), (0, u64::MAX, 1)] {
        (c.gpr[0], c.gpr[2], c.gpr[3]) = (a, d, b);
        assert_eq!(run(&mut c, &[0x48, 0xf7, 0xf3]), Err(Trap::Divide));
        assert_eq!((c.gpr[0], c.gpr[2], c.rip), (a, d, 0x1000));
    }
    // The smallest number by -1.
    (c.gpr[0], c.gpr[2], c.gpr[3]) = (0x8000_0000, 0xffff_ffff, 0xffff_ffff);
    assert_eq!(run(&mut c, &[0xf7, 0xfb]), Err(Trap::Divide));
}

#[test]
fn parts_of_registers() {
    let mut c = Cpu::default();
    (c.gpr[0], c.gpr[3]) = (0x1122_3344_5566_7788, 0xaabb_ccdd_eeff_9080);
    run(&mut c, &[0x86, 0xc4]).unwrap(); // xchg ah, al
    assert_eq!(c.gpr[0], 0x1122_3344_5566_8877);
    run(&mut c, &[0x88, 0xf8]).unwrap(); // mov al, bh
    assert_eq!(c.gpr[0], 0x1122_3344_5566_8890);
    run(&mut c, &[0x48, 0x0f, 0xbe, 0xc3]).unwrap(); // movsx rax, bl
    assert_eq!(c.gpr[0], -128i64 as u64);
    run(&mut c, &[0x89, 0xd8]).unwrap(); // mov eax, ebx
    assert_eq!(c.gpr[0], 0xeeff_9080);
    (c.gpr[0], c.gpr[3]) = (5, 0x0010_0800);
    run(&mut c, &[0x48, 0x0f, 0xbc, 0xc3]).unwrap(); // bsf rax, rbx
    assert_eq!((c.gpr[0], c.zf()), (11, false));
    run(&mut c, &[0x48, 0x0f, 0xbd, 0xc3]).unwrap(); // bsr rax, rbx
    assert_eq!(c.gpr[0], 20);
    c.gpr[3] = 0;
    run(&mut c, &[0x48, 0x0f, 0xbc, 0xc3]).unwrap();
    assert!(c.zf());
}

#[test]
fn compare_and_swap() {
    let mut m = [7u64, 9];
    let mut c = Cpu::default();
    c.gpr[6] = m.as_mut_ptr() as u64;
    (c.gpr[0], c.gpr[1]) = (7, 8);
    run(&mut c, &[0x48, 0x0f, 0xb1, 0x0e]).unwrap(); // cmpxchg [rsi], rcx
    assert_eq!((m[0], c.zf(), c.gpr[0]), (8, true, 7));
    run(&mut c, &[0x48, 0x0f, 0xb1, 0x0e]).unwrap();
    assert_eq!((m[0], c.zf(), c.gpr[0]), (8, false, 8));
    run(&mut c, &[0xf0, 0x48, 0x0f, 0xc1, 0x0e]).unwrap(); // lock xadd [rsi], rcx
    assert_eq!((m[0], c.gpr[1]), (16, 8));
}

#[test]
fn strings() {
    let mut m = *b"0123456789abcdef................";
    let at = m.as_mut_ptr() as u64;
    let mut c = Cpu::default();
    (c.gpr[6], c.gpr[7], c.gpr[1]) = (at, at + 16, 4);
    run(&mut c, &[0xf3, 0xa5]).unwrap(); // rep movsd
    assert_eq!((&m[16..], c.gpr[1], c.gpr[6], c.gpr[7]), (&b"0123456789abcdef"[..], 0, at + 16, at + 32));
    // Backwards, onto itself: one byte at a time.
    (c.gpr[6], c.gpr[7], c.gpr[1]) = (at + 3, at + 2, 3);
    run(&mut c, &[0xfd, 0xf3, 0xa4, 0xfc]).unwrap(); // std; rep movsb; cld
    assert_eq!(&m[..4], b"3333");
    (c.gpr[7], c.gpr[1], c.gpr[0]) = (at, 100, b'a' as u64);
    run(&mut c, &[0xf2, 0xae]).unwrap(); // repne scasb
    assert_eq!((c.gpr[7] - at, c.gpr[1], c.zf()), (11, 89, true));
    // No turns at all leave the flags alone.
    c.gpr[1] = 0;
    run(&mut c, &[0xf2, 0xae]).unwrap();
    assert!(c.zf());
}

fn text(s: &str) -> u128 { let mut b = [0; 16]; b[..s.len()].copy_from_slice(s.as_bytes()); u128::from_le_bytes(b) }

/// The four ways to compare strings: one of a set, in a range, all the same, and a part.
#[test]
fn string_comparisons() {
    let mut c = Cpu::default();
    let mut find = |a: &str, b: &str, how: u8| {
        (c.xmm[1], c.xmm[2]) = (text(a), text(b));
        run(&mut c, &[0x66, 0x0f, 0x3a, 0x63, 0xca, how]).unwrap(); // pcmpistri xmm1, xmm2, how
        (c.gpr[1], c.cf())
    };
    assert_eq!(find("aeiou", "rhythm and blues", 0), (7, true));
    // The last one instead of the first.
    assert_eq!(find("aeiou", "rhythm and blues", 0x40), (14, true));
    assert_eq!(find("09az", "AB-7xy", 4), (3, true));
    assert_eq!(find("hello world", "hello there", 0x18), (6, true));
    assert_eq!(find("and", "rhythm and blues", 12), (7, true));
    assert_eq!(find("xyz", "rhythm and blues", 12), (16, false));
}

/// The example of FIPS 197: a whole encryption with keys made on the way, and back.
#[test]
fn aes() {
    let mut c = Cpu::default();
    let text = u128::from_be_bytes(0x0011_2233_4455_6677_8899_aabb_ccdd_eeffu128.to_le_bytes());
    let mut key = u128::from_be_bytes(0x0001_0203_0405_0607_0809_0a0b_0c0d_0e0fu128.to_le_bytes());
    let mut keys = vec![key];
    for r in [1u8, 2, 4, 8, 16, 32, 64, 128, 0x1b, 0x36] {
        c.xmm[1] = key;
        run(&mut c, &[0x66, 0x0f, 0x3a, 0xdf, 0xd1, r]).unwrap(); // aeskeygenassist xmm2, xmm1, r
        key ^= key << 32;
        key ^= key << 64;
        key ^= (c.xmm[2] >> 96) * 0x1_0000_0001_0000_0001_0000_0001;
        keys.push(key)
    }
    c.xmm[1] = text ^ keys[0];
    for (k, key) in keys.iter().enumerate().skip(1) {
        c.xmm[2] = *key;
        run(&mut c, &[0x66, 0x0f, 0x38, if k < 10 { 0xdc } else { 0xdd }, 0xca]).unwrap(); // aesenc(last) xmm1, xmm2
    }
    assert_eq!(u128::from_be_bytes(c.xmm[1].to_le_bytes()), 0x69c4_e0d8_6a7b_0430_d8cd_b780_70b4_c55a);
    c.xmm[1] ^= keys[10];
    for k in (0..10).rev() {
        c.xmm[2] = keys[k];
        if k > 0 { run(&mut c, &[0x66, 0x0f, 0x38, 0xdb, 0xd2]).unwrap() } // aesimc xmm2, xmm2
        run(&mut c, &[0x66, 0x0f, 0x38, if k > 0 { 0xde } else { 0xdf }, 0xca]).unwrap(); // aesdec(last) xmm1, xmm2
    }
    assert_eq!(c.xmm[1], text);
}

/// What the kernel saves for a program comes back, and parts that were not in use come back as new.
#[test]
fn saved_registers() {
    #[repr(align(64))]
    struct Area([u8; XSAVE_SIZE as usize]);
    let mut a = Area([0; XSAVE_SIZE as usize]);
    let at = a.0.as_mut_ptr() as u64;
    let mut c = Cpu::default();
    for k in 0..16 { c.xmm[k] = 0x1111 * k as u128; c.high[k] = 0x7777 << k }
    c.mxcsr = 0x3f80;
    run(&mut c, &[0xd9, 0xe8, 0xd9, 0xeb]).unwrap(); // fld1; fldpi
    for compact in [false, true] {
        a.0.fill(0);
        xsave(&c, at, 7, compact);
        assert_eq!(a.0[512], 7);
        let mut d = Cpu::default();
        xrestore(&mut d, at, 7);
        assert_eq!((d.xmm, d.high, d.mxcsr), (c.xmm, c.high, c.mxcsr));
        assert_eq!((d.fpu.st(1), d.fpu.st(0).to_f64(), d.fpu.top(), d.fpu.valid()), (F80::from_f64(1.0), std::f64::consts::PI, c.fpu.top(), c.fpu.valid()));
    }
    xsave(&c, at, 2, true);
    let mut d = c.clone();
    xrestore(&mut d, at, 7);
    assert_eq!((d.xmm, d.high, d.fpu.used), (c.xmm, [0; 16], 0));
}
