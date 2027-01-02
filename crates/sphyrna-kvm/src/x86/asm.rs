//! Writes x86-64 instructions.

pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
pub const RBX: u8 = 3;
pub const RSP: u8 = 4;
pub const R11: u8 = 11;

/// A place in memory. With `gs` it is the guest's.
#[derive(Clone, Copy, Debug)]
pub struct Mem { pub base: u8, pub index: Option<(u8, u8)>, pub disp: i32, pub gs: bool }
#[derive(Clone, Copy, Debug)]
pub enum Rm { R(u8), M(Mem) }
use Rm::*;
impl From<u8> for Rm { fn from(r: u8) -> Rm { R(r) } }
impl From<Mem> for Rm { fn from(m: Mem) -> Rm { M(m) } }

/// Operations with a number in the first table of opcodes, and conditions.
pub const ADD: u8 = 0;
pub const OR: u8 = 1;
pub const ADC: u8 = 2;
pub const SBB: u8 = 3;
pub const AND: u8 = 4;
pub const SUB: u8 = 5;
pub const XOR: u8 = 6;
pub const CMP: u8 = 7;
pub const ROR: u8 = 1;
pub const SHL: u8 = 4;
pub const SHR: u8 = 5;
pub const SAR: u8 = 7;
pub const O: u8 = 0;
pub const B: u8 = 2;
pub const AE: u8 = 3;
pub const E: u8 = 4;
pub const NE: u8 = 5;
pub const BE: u8 = 6;
pub const A: u8 = 7;
pub const S: u8 = 8;
pub const PE: u8 = 10;
pub const L: u8 = 12;
pub const G: u8 = 15;

/// Prefixes that are part of a vector instruction's name.
pub const N0: u8 = 0;
pub const X66: u8 = 1;
pub const XF3: u8 = 2;
pub const XF2: u8 = 3;

#[derive(Default, Clone)]
pub struct Asm {
    pub code: Vec<u8>,
    /// The flags were changed since this was cleared.
    pub clobber: bool,
}

impl Asm {
    pub fn at(&self) -> usize { self.code.len() }
    fn put(&mut self, b: &[u8]) { self.code.extend(b) }

    fn operand(&mut self, reg: u8, rm: Rm) {
        let r = (reg & 7) << 3;
        match rm {
            R(m) => self.put(&[0xc0 | r | m & 7]),
            M(m) => {
                let (mode, small) = if m.disp == 0 && m.base & 7 != 5 { (0, true) } else if i8::try_from(m.disp).is_ok() { (0x40, true) } else { (0x80, false) };
                match m.index {
                    Some((x, s)) => self.put(&[mode | r | 4, s << 6 | (x & 7) << 3 | m.base & 7]),
                    None if m.base & 7 == 4 => self.put(&[mode | r | 4, 0x24]),
                    None => self.put(&[mode | r | m.base & 7]),
                }
                if mode != 0 { if small { self.put(&[m.disp as u8]) } else { self.put(&m.disp.to_le_bytes()) } }
            }
        }
    }
    /// Any instruction without VEX. `byte`: registers are those of 8 bits.
    pub fn op(&mut self, prefix: u8, wide: bool, code: &[u8], reg: u8, rm: impl Into<Rm>, byte: bool) {
        let rm = rm.into();
        let (x, b, gs, low) = match rm { R(m) => (0, m >> 3, false, byte && (4..8).contains(&m)), M(m) => (m.index.map_or(0, |i| i.0 >> 3), m.base >> 3, m.gs, false) };
        if gs { self.put(&[0x65]) }
        if prefix != 0 { self.put(&[prefix]) }
        let rex = (wide as u8) << 3 | (reg >> 3) << 2 | x << 1 | b;
        if rex != 0 || low || byte && (4..8).contains(&reg) { self.put(&[0x40 | rex]) }
        self.put(code);
        self.operand(reg, rm)
    }
    /// With VEX. `map`: 1 for 0F, 2 for 0F38, 3 for 0F3A.
    #[allow(clippy::too_many_arguments)]
    pub fn vex(&mut self, pp: u8, map: u8, wide: bool, large: bool, code: u8, reg: u8, second: u8, rm: impl Into<Rm>) {
        let rm = rm.into();
        let (x, b, gs) = match rm { R(m) => (0, m >> 3, false), M(m) => (m.index.map_or(0, |i| i.0 >> 3), m.base >> 3, m.gs) };
        if gs { self.put(&[0x65]) }
        let last = (!second & 15) << 3 | (large as u8) << 2 | [0, 1, 2, 3][pp as usize];
        if map == 1 && !wide && x == 0 && b == 0 { self.put(&[0xc5, (!reg >> 3 & 1) << 7 | last, code]) }
        else { self.put(&[0xc4, (!reg >> 3 & 1) << 7 | (x ^ 1) << 6 | (b ^ 1) << 5 | map, (wide as u8) << 7 | last, code]) }
        self.operand(reg, rm)
    }
    pub fn byte(&mut self, b: u8) { self.put(&[b]) }

    pub fn mov(&mut self, wide: bool, d: u8, s: impl Into<Rm>) {
        let s = s.into();
        if let R(r) = s { if r == d && wide { return } }
        self.op(0, wide, &[0x8b], d, s, false)
    }
    /// To memory: 1, 2, 4 or 8 bytes.
    pub fn store(&mut self, n: usize, m: Mem, s: u8) { match n { 1 => self.op(0, false, &[0x88], s, m, true), 2 => self.op(0x66, false, &[0x89], s, m, false), _ => self.op(0, n == 8, &[0x89], s, m, false) } }
    pub fn store_imm(&mut self, n: usize, m: Mem, v: i32) {
        match n {
            1 => { self.op(0, false, &[0xc6], 0, m, false); self.byte(v as u8) }
            2 => { self.op(0x66, false, &[0xc7], 0, m, false); self.put(&(v as i16).to_le_bytes()) }
            _ => { self.op(0, n == 8, &[0xc7], 0, m, false); self.put(&v.to_le_bytes()) }
        }
    }
    /// `n` bytes, zero-extended.
    pub fn load(&mut self, n: usize, d: u8, s: impl Into<Rm>) {
        match n { 1 => self.op(0, false, &[0x0f, 0xb6], d, s, true), 2 => self.op(0, false, &[0x0f, 0xb7], d, s, false), _ => { let s = s.into(); self.op(0, n == 8, &[0x8b], d, s, false) } }
    }
    /// `n` bytes, sign-extended to 32 or 64 bits.
    pub fn load_signed(&mut self, n: usize, wide: bool, d: u8, s: impl Into<Rm>) {
        match n { 1 => self.op(0, wide, &[0x0f, 0xbe], d, s, true), 2 => self.op(0, wide, &[0x0f, 0xbf], d, s, false), _ => self.op(0, true, &[0x63], d, s, false) }
    }
    pub fn imm(&mut self, d: u8, v: u64) {
        if v >> 32 == 0 { if d > 7 { self.byte(0x41) } self.byte(0xb8 | d & 7); self.put(&(v as u32).to_le_bytes()) }
        else if v as i64 == v as i32 as i64 { self.op(0, true, &[0xc7], 0, d, false); self.put(&(v as i32).to_le_bytes()) }
        else { self.put(&[0x48 | d >> 3, 0xb8 | d & 7]); self.put(&v.to_le_bytes()) }
    }
    pub fn lea(&mut self, wide: bool, d: u8, m: Mem) { self.op(0, wide, &[0x8d], d, M(Mem { gs: false, ..m }), false) }

    pub fn alu(&mut self, k: u8, wide: bool, d: u8, s: impl Into<Rm>) { self.clobber = true; self.op(0, wide, &[k << 3 | 3], d, s, false) }
    pub fn alu_imm(&mut self, k: u8, wide: bool, d: impl Into<Rm>, v: i32) {
        self.clobber = true;
        if let Ok(b) = i8::try_from(v) { self.op(0, wide, &[0x83], k, d, false); self.byte(b as u8) } else { self.op(0, wide, &[0x81], k, d, false); self.put(&v.to_le_bytes()) }
    }
    pub fn test(&mut self, wide: bool, a: u8, b: u8) { self.clobber = true; self.op(0, wide, &[0x85], b, a, false) }
    pub fn test_imm(&mut self, n: usize, a: impl Into<Rm>, v: u32) {
        self.clobber = true;
        if n == 1 { self.op(0, false, &[0xf6], 0, a, true); self.byte(v as u8) } else { self.op(0, n == 8, &[0xf7], 0, a, false); self.put(&v.to_le_bytes()) }
    }
    pub fn shift(&mut self, k: u8, wide: bool, d: u8, n: u32) { if n != 0 { self.clobber = true; self.op(0, wide, &[0xc1], k, d, false); self.byte(n as u8) } }
    /// Shifts by a register that leave the flags alone. `k`: SHL, SHR or SAR.
    pub fn shift_by(&mut self, k: u8, wide: bool, d: u8, s: impl Into<Rm>, by: u8) { self.vex(match k { SHL => X66, SHR => XF2, _ => XF3 }, 2, wide, false, 0xf7, d, by, s) }
    pub fn rotate_right(&mut self, wide: bool, d: u8, s: impl Into<Rm>, n: u32) { self.vex(XF2, 3, wide, false, 0xf0, d, 0, s); self.byte(n as u8) }
    /// One operand: 2 for `not`, 3 `neg`, 4 `mul`, 5 `imul`, 6 `div`, 7 `idiv`.
    pub fn unary(&mut self, k: u8, wide: bool, d: impl Into<Rm>) { self.clobber |= k != 2; self.op(0, wide, &[0xf7], k, d, false) }
    pub fn imul(&mut self, wide: bool, d: u8, s: impl Into<Rm>) { self.clobber = true; self.op(0, wide, &[0x0f, 0xaf], d, s, false) }
    /// !a & b
    pub fn andn(&mut self, wide: bool, d: u8, a: u8, b: impl Into<Rm>) { self.clobber = true; self.vex(N0, 2, wide, false, 0xf2, d, a, b) }
    pub fn bswap(&mut self, wide: bool, d: u8) { let rex = 0x40 | (wide as u8) << 3 | d >> 3; if rex != 0x40 { self.byte(rex) } self.put(&[0x0f, 0xc8 | d & 7]) }
    pub fn cmov(&mut self, cc: u8, wide: bool, d: u8, s: impl Into<Rm>) { self.op(0, wide, &[0x0f, 0x40 | cc], d, s, false) }
    pub fn setcc(&mut self, cc: u8, d: u8) { self.op(0, false, &[0x0f, 0x90 | cc], 0, d, true) }
    /// Compare rax with memory, and store `s` if they are equal.
    pub fn cmpxchg(&mut self, n: usize, m: Mem, s: u8) {
        self.clobber = true;
        match n { 1 => self.op(0, false, &[0x0f, 0xb0], s, m, true), 2 => self.op(0x66, false, &[0x0f, 0xb1], s, m, false), _ => self.op(0, n == 8, &[0x0f, 0xb1], s, m, false) }
    }
    /// Exchange a register with memory. That is always one step, for all processors.
    pub fn xchg(&mut self, n: usize, m: Mem, s: u8) { self.to_memory(&[0x86], n, m, s) }
    /// Add `s` to memory, and put into it what was there.
    pub fn xadd(&mut self, n: usize, m: Mem, s: u8) { self.clobber = true; self.to_memory(&[0x0f, 0xc0], n, m, s) }
    /// An operation whose result goes to memory.
    pub fn alu_to(&mut self, k: u8, n: usize, m: Mem, s: u8) { self.clobber = true; self.to_memory(&[k << 3], n, m, s) }
    /// `code` is that for one byte. That for more is the next.
    fn to_memory(&mut self, code: &[u8], n: usize, m: Mem, s: u8) {
        let mut code = code.to_vec();
        if n > 1 { *code.last_mut().unwrap() += 1 }
        self.op(if n == 2 { 0x66 } else { 0 }, n == 8, &code, s, m, n == 1)
    }
    pub fn raw(&mut self, b: &[u8]) { self.put(b) }

    /// Jumps with a distance to fill in: they give the place of it.
    pub fn jcc(&mut self, cc: u8) -> usize { self.put(&[0x0f, 0x80 | cc, 0, 0, 0, 0]); self.at() - 4 }
    pub fn jmp(&mut self) -> usize { self.put(&[0xe9, 0, 0, 0, 0]); self.at() - 4 }
    pub fn here(&mut self, site: usize) { self.back(site, self.at()) }
    /// The jump leads to `to`.
    pub fn back(&mut self, site: usize, to: usize) { let d = (to as i64 - site as i64 - 4) as i32; self.code[site..site + 4].copy_from_slice(&d.to_le_bytes()) }
}

/// What a decoder reads is what was asked for, with all registers and kinds of addresses.
#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};

    /// The only instruction that `f` writes.
    fn one(f: impl FnOnce(&mut Asm)) -> Instruction {
        let mut a = Asm::default();
        f(&mut a);
        let i = Decoder::new(64, &a.code, DecoderOptions::NONE).decode();
        assert!(!i.is_invalid() && i.len() == a.code.len(), "{:02x?}", a.code);
        i
    }
    fn same(i: &Instruction, n: u32, want: Rm, bytes: usize) {
        match want {
            Rm::R(r) => {
                let x = i.op_register(n);
                assert_eq!((x.full_register(), x.size()), (Register::RAX + r as u32, bytes), "{i:?}");
                assert!(!matches!(x, Register::AH | Register::CH | Register::DH | Register::BH));
            }
            Rm::M(m) => {
                assert_eq!((i.op_kind(n), i.memory_base(), i.memory_displacement64()), (OpKind::Memory, Register::RAX + m.base as u32, m.disp as i64 as u64), "{i:?}");
                let index = m.index.map_or((Register::None, 1), |(x, s)| (Register::RAX + x as u32, 1 << s));
                assert_eq!((i.memory_index(), i.memory_index_scale()), index);
                assert_eq!(i.segment_prefix() == Register::GS, m.gs);
            }
        }
    }
    fn places() -> Vec<Mem> {
        let mut v = vec![];
        for base in 0..16 { for disp in [0, 1, -128, 127, 128, -129, i32::MAX, i32::MIN] { for gs in [false, true] {
            v.push(Mem { base, index: None, disp, gs });
            for x in (0..16).filter(|x| *x != RSP) { v.push(Mem { base, index: Some((x, base & 3)), disp, gs }) }
        } } }
        v
    }

    #[test]
    fn registers() {
        use Mnemonic::*;
        for d in 0..16 { for s in 0..16 { for wide in [false, true] {
            let n = if wide { 8 } else { 4 };
            for (k, m) in [Add, Or, Adc, Sbb, And, Sub, Xor, Cmp].into_iter().enumerate() {
                let i = one(|a| a.alu(k as u8, wide, d, s));
                assert_eq!(i.mnemonic(), m);
                same(&i, 0, R(d), n);
                same(&i, 1, R(s), n);
            }
            for (i, m) in [(one(|a| a.imul(wide, d, s)), Imul), (one(|a| a.cmov(E, wide, d, s)), Cmove), (one(|a| a.test(wide, d, s)), Test)] {
                assert_eq!(i.mnemonic(), m);
                same(&i, 0, R(d), n);
                same(&i, 1, R(s), n);
            }
            for (k, m) in [(SHL, Shlx), (SHR, Shrx), (SAR, Sarx)] {
                let i = one(|a| a.shift_by(k, wide, d, s, 15 - d));
                assert_eq!(i.mnemonic(), m);
                for (k, r) in [d, s, 15 - d].into_iter().enumerate() { same(&i, k as u32, R(r), n) }
            }
            let i = one(|a| a.andn(wide, d, 15 - d, s));
            assert_eq!(i.mnemonic(), Andn);
            for (k, r) in [d, 15 - d, s].into_iter().enumerate() { same(&i, k as u32, R(r), n) }
            let i = one(|a| a.rotate_right(wide, d, s, 7));
            assert_eq!((i.mnemonic(), i.immediate8()), (Rorx, 7));
            same(&i, 1, R(s), n);
            let i = one(|a| a.load(1, d, s));
            assert_eq!(i.mnemonic(), Movzx);
            same(&i, 1, R(s), 1);
            let i = one(|a| a.load_signed(4, true, d, s));
            assert_eq!(i.mnemonic(), Movsxd);
            same(&i, 0, R(d), 8);
        } } }
        for d in 0..16 {
            let i = one(|a| a.setcc(L, d));
            assert_eq!(i.mnemonic(), Setl);
            same(&i, 0, R(d), 1);
            for wide in [false, true] { let i = one(|a| a.bswap(wide, d)); assert_eq!(i.mnemonic(), Bswap); same(&i, 0, R(d), if wide { 8 } else { 4 }) }
            for (k, m) in [(2, Not), (3, Neg), (4, Mul), (5, Imul), (6, Div), (7, Idiv)] { assert_eq!(one(|a| a.unary(k, true, d)).mnemonic(), m) }
            for (k, m) in [(ROR, Ror), (SHL, Shl), (SHR, Shr), (SAR, Sar)] { let i = one(|a| a.shift(k, true, d, 9)); assert_eq!((i.mnemonic(), i.immediate8()), (m, 9)); same(&i, 0, R(d), 8) }
        }
    }

    #[test]
    fn memory() {
        use Mnemonic::*;
        for m in places() { for r in [0, 3, 5, 6, 9, 15] {
            for n in [1, 2, 4, 8] {
                let i = one(|a| a.store(n, m, r));
                assert_eq!((i.mnemonic(), i.memory_size().size()), (Mov, n));
                same(&i, 0, M(m), 0);
                same(&i, 1, R(r), n);
                let i = one(|a| a.load(n, r, m));
                assert_eq!((i.mnemonic(), i.memory_size().size()), (if n < 4 { Movzx } else { Mov }, n));
                same(&i, 1, M(m), 0);
                let i = one(|a| a.cmpxchg(n, m, r));
                assert_eq!((i.mnemonic(), i.memory_size().size()), (Cmpxchg, n));
                same(&i, 1, R(r), n);
                for (i, name) in [(one(|a| a.xchg(n, m, r)), Xchg), (one(|a| a.xadd(n, m, r)), Xadd), (one(|a| a.alu_to(AND, n, m, r)), And), (one(|a| a.alu_to(OR, n, m, r)), Or)] {
                    assert_eq!((i.mnemonic(), i.memory_size().size()), (name, n));
                    same(&i, 0, M(m), 0);
                    same(&i, 1, R(r), n)
                }
                if n < 8 { let i = one(|a| a.load_signed(n, true, r, m)); assert_eq!((i.memory_size().size(), i.op0_register().size()), (n, 8)); same(&i, 1, M(m), 0) }
            }
            // An address is not a place, so it has no segment.
            let i = one(|a| a.lea(true, r, m));
            assert_eq!(i.mnemonic(), Lea);
            same(&i, 1, M(Mem { gs: false, ..m }), 0);
            // Vectors: three operands, short and long prefixes, 16 and 32 bytes.
            for (map, wide, large) in [(1, false, false), (2, false, true)] {
                let i = one(|a| a.vex(X66, map, wide, large, if map == 1 { 0xfe } else { 0x40 }, r, 15 - r, m));
                let first = if large { Register::YMM0 } else { Register::XMM0 };
                assert_eq!((i.mnemonic(), i.op0_register(), i.op1_register()), (if map == 1 { Vpaddd } else { Vpmulld }, first + r as u32, first + 15 - r as u32));
                same(&i, 2, M(m), 0);
            }
        } }
        for n in [1, 2, 4, 8] { for v in [0, -1, 100] {
            let m = Mem { base: 13, index: None, disp: 0, gs: true };
            let i = one(|a| a.store_imm(n, m, v));
            let mask = u64::MAX >> (64 - 8 * n);
            assert_eq!((i.mnemonic(), i.memory_size().size(), i.immediate(1) & mask), (Mov, n, v as i64 as u64 & mask));
        } }
    }

    #[test]
    fn numbers() {
        for d in 0..16 {
            for v in [0, 1, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 1 << 32, i64::MAX as u64, 1 << 63, -5i64 as u64, i32::MIN as i64 as u64, 0x1234_5678_9abc_def0] {
                let i = one(|a| a.imm(d, v));
                let x = i.op0_register();
                // The upper half is zero after an instruction for 32 bits.
                assert_eq!((x.full_register(), if x.size() == 4 { i.immediate(1) as u32 as u64 } else { i.immediate(1) }), (Register::RAX + d as u32, v));
            }
            for v in [0, -1, 127, 128, -129, i32::MAX] { let i = one(|a| a.alu_imm(AND, true, d, v)); assert_eq!((i.mnemonic(), i.immediate(1)), (Mnemonic::And, v as i64 as u64)) }
            let i = one(|a| a.test_imm(1, d, 0x80));
            assert_eq!((i.mnemonic(), i.immediate8()), (Mnemonic::Test, 0x80));
            same(&i, 0, R(d), 1);
        }
    }

    #[test]
    fn jumps() {
        let mut a = Asm::default();
        a.raw(&[0x90; 9]);
        let s = a.jmp();
        a.back(s, 2);
        let mut d = Decoder::with_ip(64, &a.code[9..], 9, DecoderOptions::NONE);
        assert_eq!(d.decode().near_branch64(), 2);
        let mut a = Asm::default();
        a.byte(0x90);
        let (one, two) = (a.jcc(NE), a.jmp());
        a.byte(0x90);
        a.here(one);
        a.byte(0x90);
        a.here(two);
        let mut d = Decoder::with_ip(64, &a.code, 0, DecoderOptions::NONE);
        let _ = d.decode();
        let (one, two) = (d.decode(), d.decode());
        assert_eq!((one.mnemonic(), one.near_branch64(), two.mnemonic(), two.near_branch64()), (Mnemonic::Jne, 13, Mnemonic::Jmp, 14));
    }

    /// The translator has to know which instructions change the flags of the host.
    #[test]
    fn who_changes_flags() {
        let changes = |f: &dyn Fn(&mut Asm)| {
            let mut a = Asm::default();
            f(&mut a);
            let i = Decoder::new(64, &a.code, DecoderOptions::NONE).decode();
            assert_eq!(a.clobber, i.rflags_modified() != 0, "{i:?}");
        };
        let m = Mem { base: 1, index: None, disp: 0, gs: false };
        let all: [&dyn Fn(&mut Asm); 23] = [
            &|a| a.mov(true, 1, 2), &|a| a.store(8, m, 1), &|a| a.store_imm(4, m, 1), &|a| a.load(1, 1, 2), &|a| a.load_signed(2, true, 1, 2), &|a| a.imm(1, 0), &|a| a.lea(true, 1, m),
            &|a| a.alu(ADD, true, 1, 2), &|a| a.alu_imm(CMP, true, 1, 2), &|a| a.test(true, 1, 2), &|a| a.test_imm(1, 1, 1), &|a| a.shift(SHL, true, 1, 1), &|a| a.shift_by(SHL, true, 1, 2, 3),
            &|a| a.rotate_right(true, 1, 2, 3), &|a| a.unary(2, true, 1), &|a| a.unary(3, true, 1), &|a| a.imul(true, 1, 2), &|a| a.andn(true, 1, 2, 3), &|a| a.bswap(true, 1), &|a| a.cmpxchg(8, m, 1),
            &|a| a.xchg(8, m, 1), &|a| a.xadd(8, m, 1), &|a| a.alu_to(XOR, 8, m, 1),
        ];
        for f in all { changes(f) }
        changes(&|a| a.cmov(E, true, 1, 2));
        changes(&|a| a.setcc(E, 1));
    }
}
