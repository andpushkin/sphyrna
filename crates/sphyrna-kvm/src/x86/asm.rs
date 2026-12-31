//! Writes x86-64 instructions.

pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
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
    pub fn raw(&mut self, b: &[u8]) { self.put(b) }

    /// Jumps with a distance to fill in: they give the place of it.
    pub fn jcc(&mut self, cc: u8) -> usize { self.put(&[0x0f, 0x80 | cc, 0, 0, 0, 0]); self.at() - 4 }
    pub fn jmp(&mut self) -> usize { self.put(&[0xe9, 0, 0, 0, 0]); self.at() - 4 }
    pub fn here(&mut self, site: usize) { let d = (self.at() - site - 4) as i32; self.code[site..site + 4].copy_from_slice(&d.to_le_bytes()) }
}
