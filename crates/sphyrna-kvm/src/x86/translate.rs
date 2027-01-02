//! arm64 to x86-64, one block at a time.
//!
//! Twelve general registers of the guest and thirteen of its vector registers are always in registers of the host (`PINNED`);
//! the others are in `Cpu`, which rsp points to. rax, rcx, r11 and xmm0 to xmm2 are free within an instruction.
//! What has to be added to the guest's addresses is the base of `gs`, so that a load is one instruction. That works on Intel's processors,
//! which look only at the sum. AMD's refuse an address like 0xffff_0000... or 0x0000_ffff... already before they add the base (exception 13).
//! There, code takes the number from `BIAS` as a second register: see `reach`.
//!
//! The guest's flags stay in the host's as long as nothing changes those, and go to `Cpu::flags` only if something may read them later.
use super::asm::*;
use super::stats;
use crate::numbers::{CALL_SLOTS, ends, is_branch, is_direct, reads_flags, JUMP_SLOTS, PAGE_SLOTS};
use super::vm::{CALLS, CODE, JUMPS, JUMPS_SIZE, PAGES, PAGE_NUMBERS, PAGE_PLACES, PINNED, STATE, USERS};
use sphyrna_arm::sys::{self, key};
use sphyrna_arm::{bit, bits, logical_mask, signed, Cpu};
use std::mem::offset_of;

/// Fields of `Cpu::jit` for translated code: the page that code runs in. A program can change it, so it proves nothing.
/// What is added to addresses for the tags in the table of pages is `Cpu::tag`, which it cannot.
pub const HERE: usize = 16;
/// The address space of programs, for the table of their pages.
pub const USER_TAG: usize = 18;
/// What is added to addresses, if `gs` cannot do it.
pub const BIAS: usize = 20;
/// After how many more misses of `CALLS` to say so.
pub const MISSES: usize = 17;
/// A place for a vector register.
pub const SPARE: i32 = jit(22);

/// Why translated code stopped. The offset in the page is above the lowest byte.
pub const LOOKUP: u32 = 0;
pub const INTERPRET: u32 = 1;
pub const LINK: u32 = 2;
pub const POLL: u32 = 3;
pub const STALE: u32 = 4;
/// As `LOOKUP`, but the page is known and only the code is not there.
pub const MISSING: u32 = 5;
/// The first time a jump leads to another page: see `far`.
pub const FAR: u32 = 6;

/// What constants the vector instructions have, after the table of pages of programs.
pub const CONSTANTS: usize = USERS + 0x2000;
pub const MOST_CONSTANTS: usize = 512;
// An entry of the table of jumps has 16 bytes: the tag and the place of the code.
const _: () = assert!(16 * JUMP_SLOTS == JUMPS_SIZE);
/// Entries of the table of pages of programs, of 32 bytes: tags for reading and writing, and what to add.
pub const USER_SLOTS: usize = 256;
/// In place of a tag for a program's memory: there is none. No entry of the table has it, nor are there tags of 0.
pub const NOBODY: u64 = 4095;

const fn jit(n: usize) -> i32 { (offset_of!(Cpu, jit) + 8 * n) as i32 }
macro_rules! field { ($f:ident) => { offset_of!(Cpu, $f) as i32 } }

/// In place of the number of a page, in jumps that do not know theirs yet. Entries without a page have 0, and numbers the highest bit.
pub const NO_PAGE: u32 = 1;

/// Code at the start of the memory for it, which all blocks share: where to go on if `CALLS` does not know. Empty entries lead here too: a program can
/// choose an address that, with the tag, is what they have. rax has the address with the tag.
/// One table has the pages of this address space with code, and the place of each in the guest's memory. Another has the translated
/// code by that place, whatever program it is for.
pub fn shared() -> Vec<u8> {
    let mut a = Asm::default();
    let exit = |a: &mut Asm, why: u32| { a.store(8, state(field!(pc)), RAX); a.imm(RAX, why as u64); a.raw(&[0x0f, 0x05]) };
    a.alu(SUB, true, RAX, state(field!(tag)));
    // At times it is worth to put it into `CALLS`.
    a.op(0, false, &[0xff], 1, state(jit(MISSES)), false);
    let often = a.jcc(E);
    a.mov(false, RCX, RAX);
    a.shift(SHR, false, RCX, 12);
    a.alu_imm(AND, false, RCX, PAGE_SLOTS as i32 - 1);
    a.mov(true, R11, state(jit(HERE)));
    a.alu(ADD, true, R11, state(field!(tag)));
    a.alu(CMP, true, R11, table(PAGES, 3));
    let s = a.jcc(NE);
    a.alu_imm(AND, false, RAX, 0xfff);
    a.alu(ADD, true, RAX, table(PAGE_PLACES, 3));
    a.mov(false, RCX, RAX);
    a.alu_imm(AND, false, RCX, (4 * JUMP_SLOTS - 4) as i32);
    let slot = table(JUMPS, 2);
    a.alu(CMP, true, RAX, slot);
    let t = a.jcc(NE);
    a.op(0, false, &[0xff], 4, Mem { disp: slot.disp + 8, ..slot }, false);
    a.here(often);
    a.here(s);
    exit(&mut a, LOOKUP);
    a.here(t);
    exit(&mut a, MISSING);
    assert!(a.at() <= SHARED);
    a.code
}
/// Where the code of blocks begins.
pub const SHARED: usize = 256;

/// What a block depends on besides its instructions.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Mode {
    pub el: u8,
    pub fp: bool,
    /// The rounding of numbers is not all that is unusual: let the interpreter calculate.
    pub slow: bool,
    /// EL0 may read the counter, and use `dc zva`.
    pub counter: bool,
    pub zero: bool,
    /// For the kernel's second page tables.
    pub second: bool,
    /// There are other processors. That never changes, so it is not in `bits`.
    pub many: bool,
    /// The page's virtual address, for code of the kernel. Other code finds it in `HERE`.
    pub fixed: Option<u64>,
}

/// An instruction that may cause an exception: where it is, which of the guest's it belongs to, and where the flags are then.
#[derive(Clone, Copy, Debug)]
pub struct Fault { pub at: u32, pub index: u16, pub flags: u8 }
pub const IN_HOST: u8 = 1;
pub const IN_HOST_INVERTED: u8 = 2;
pub const IN_HOST_FP: u8 = 3;

/// A jump whose place is to be filled in: where its distance is, where the code is that asks for it, and the target from the start of the page.
/// `place`: where the number of the target's page is, for a jump that has to look whether that is still there.
#[derive(Clone, Copy, Debug)]
pub struct Link { pub site: u32, pub back: u32, pub to: i32, pub backward: bool, pub place: Option<u32> }

pub struct Out {
    pub code: Vec<u8>,
    pub faults: Vec<Fault>,
    pub links: Vec<Link>,
    /// Where the part begins that rarely runs. It is kept elsewhere, so that the rest of all blocks is close together.
    pub rare: u32,
    /// Distances of jumps between the two parts, and those to `shared`.
    pub between: Vec<u32>,
    pub shared: Vec<u32>,
    /// Where jumps go that need not look for interrupts.
    pub entry: u32,
    pub instructions: usize,
}

/// Where the guest's flags are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Host { No, Int { inverted: bool }, Fp }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Flags { saved: bool, host: Host }

#[derive(Clone, Copy)]
enum Cond { Always, One(u8), AndNotP(u8), OrP(u8) }

/// Code that comes after the block, for what rarely happens.
enum Late { Link(usize, i32, bool), Far(Vec<usize>, i32), FarSlow { from: [usize; 3], site: usize, place: usize, to: i32 }, Exit(usize, u32), Slow { from: Vec<usize>, back: usize, reason: u32 } }

pub struct Block<'a> {
    pub a: Asm,
    pub mode: Mode,
    /// The instructions of the page, and the first.
    page: &'a dyn Fn(usize) -> Option<u32>,
    pub index: usize,
    flags: Flags,
    pub faults: Vec<Fault>,
    late: Vec<Late>,
    shared: Vec<u32>,
    pub constants: &'a mut Vec<u128>,
    /// Vector registers whose upper half is known to be zero, and those where all but the lowest 32 bits are.
    pub clean: u32,
    pub clean_single: u32,
    /// Whether `gs` is good for all addresses.
    gs: bool,
    done: bool,
}

/// Whether it is an instruction that sets all flags. Those that do not exist leave them, for the exception they cause.
pub fn sets_flags(i: u32) -> bool {
    let whole = bit(i, 31) || !bit(i, 15);
    match bits(i, 24, 5) {
        0b10001 => bit(i, 29) && !bit(i, 23),
        0b10010 => !bit(i, 23) && bits(i, 29, 2) == 3 && logical_mask(bits(i, 22, 1), bits(i, 16, 6), bits(i, 10, 6), bit(i, 31)).is_some(),
        0b01010 => bits(i, 29, 2) == 3 && whole,
        0b01011 => bit(i, 29) && if bit(i, 21) { bits(i, 22, 2) == 0 && bits(i, 10, 3) < 5 } else { bits(i, 22, 2) != 3 && whole },
        0b11010 => bit(i, 29) && match bits(i, 21, 3) { 0 => bits(i, 10, 6) == 0, 2 => !bit(i, 10) && !bit(i, 4), _ => false },
        // Comparisons of floating-point numbers.
        0b11110 => i >> 24 == 0x1e && bits(i, 21, 3) & 5 == 1 && (bits(i, 10, 6) == 8 && bits(i, 0, 3) == 0 || bits(i, 10, 2) == 1),
        _ => false,
    }
}

impl Mode {
    /// All of it but the page, below the bits that an address may have.
    pub fn bits(&self) -> u64 { [self.el == 1, self.fp, self.slow, self.counter, self.zero, self.second, self.fixed.is_some()].iter().fold(0, |v, b| v << 1 | *b as u64) << 52 }
}

impl<'a> Block<'a> {
    /// Translate from instruction `first` of the page. `page` gives its instructions.
    pub fn translate(page: &'a dyn Fn(usize) -> Option<u32>, first: usize, mode: Mode, gs: bool, constants: &'a mut Vec<u128>) -> Out {
        let mut b = Block { a: Asm::default(), mode, page, index: first, flags: Flags { saved: true, host: Host::No }, faults: vec![], late: vec![], shared: vec![], constants, clean: 0, clean_single: 0, gs, done: false };
        // How far it goes, and whether the flags are needed after each instruction.
        let mut n = first;
        while n < 1024 && n - first < 128 {
            let i = page(n).unwrap_or(0);
            n += 1;
            if ends(i) { break }
        }
        let mut needed = vec![true; n - first];
        let last = page(n - 1).unwrap_or(0);
        let mut before = !ends(last) || !is_direct(last);
        for k in (first..n).rev() {
            let i = page(k).unwrap_or(0);
            let after = before || is_branch(i) && b.wanted_at_target(k, i);
            needed[k - first] = after;
            before = reads_flags(i) || after && !sets_flags(i)
        }
        // Look for interrupts here, and in every block, since every loop enters one.
        b.a.op(0, false, &[0x83], CMP, state(field!(pending)), false);
        b.a.byte(0);
        let s = b.a.jcc(NE);
        b.late.push(Late::Exit(s, POLL | (4 * first as u32) << 8));
        let entry = b.a.at() as u32;
        b.count(stats::BLOCKS);
        // How many instructions there are is known at the end.
        if stats::ON { b.a.op(0, true, &[0x81], ADD, state(jit(stats::INSTRUCTIONS + 2 * mode.el as usize)), false); b.a.raw(&[0; 4]) }
        let counted = b.a.at();
        while b.index < n && !b.done {
            let i = page(b.index).unwrap_or(0);
            let before = reads_flags(i) || needed[b.index - first] && !sets_flags(i);
            let (code, faults, late, shared, flags, clean) = (b.a.at(), b.faults.len(), b.late.len(), b.shared.len(), b.flags, (b.clean, b.clean_single));
            b.a.clobber = false;
            b.one(i, needed[b.index - first]);
            let sets = sets_flags(i);
            if b.a.clobber && flags.host != Host::No && !flags.saved && before && !sets {
                // It needs the host's flags for itself: save them first, and do it again.
                b.a.code.truncate(code);
                b.faults.truncate(faults);
                b.late.truncate(late);
                b.shared.truncate(shared);
                (b.flags, b.done, (b.clean, b.clean_single)) = (flags, false, clean);
                b.save();
                b.a.clobber = false;
                b.one(i, needed[b.index - first])
            }
            if b.a.clobber && !sets { b.flags = Flags { saved: true, host: Host::No } }
            b.index += 1
        }
        if !b.done { b.save(); b.jump(4 * b.index as i32) }
        if stats::ON { let n = ((b.index - first) as u32).to_le_bytes(); b.a.code[counted - 4..counted].copy_from_slice(&n) }
        // There must be room at `entry` for what `Engine::stale` writes there.
        let least = entry as usize + 7;
        if b.a.at() < least { b.a.code.resize(least, 0x90) }
        let rare = b.a.at() as u32;
        let ((links, between), instructions) = (b.finish(), b.index - first);
        Out { code: b.a.code, faults: b.faults, links, rare, between, shared: b.shared, entry, instructions }
    }

    /// Whether the code that a branch leads to reads the flags before it sets them.
    fn wanted_at_target(&self, k: usize, i: u32) -> bool {
        let Some(to) = target(i) else { return true };
        let mut at = k as i64 + to;
        for _ in 0..24 {
            if !(0..1024).contains(&at) { return true }
            let Some(i) = (self.page)(at as usize) else { return true };
            if reads_flags(i) { return true }
            if sets_flags(i) { return false }
            at = if ends(i) { match target(i) { Some(d) if bits(i, 26, 5) == 5 && !bit(i, 31) => at + d, _ => return true } } else if is_branch(i) {
                // One of two ways: both would have to be looked at. Loops are what matters, and there the next one tells enough.
                return true
            } else { at + 1 }
        }
        true
    }

    // Registers.

    /// The register of the host that has this one of the guest.
    fn pinned(n: u32) -> Option<u8> { PINNED.iter().find(|p| p.0 as u32 == n).map(|p| p.1) }
    /// Where a register is. 31 is the stack pointer.
    fn place(n: u32) -> Rm { match Self::pinned(n) { Some(r) => Rm::R(r), None => state(field!(x) + 8 * n as i32).into() } }
    /// A register, in the host's register or in `t`. 31 is zero.
    pub fn get(&mut self, n: u32, t: u8) -> u8 { if n == 31 { self.a.imm(t, 0); t } else { self.get_sp(n, t) } }
    /// 31 is the stack pointer.
    pub fn get_sp(&mut self, n: u32, t: u8) -> u8 { match Self::pinned(n) { Some(r) => r, None => { self.a.mov(true, t, Self::place(n)); t } } }
    /// Where to put a result for a register: `t` if it is not in the host's.
    pub fn to(&self, n: u32, t: u8) -> u8 { if n == 31 { t } else { Self::pinned(n).unwrap_or(t) } }
    fn to_sp(&self, n: u32, t: u8) -> u8 { Self::pinned(n).unwrap_or(t) }
    /// The result is in `r`, with all 64 bits right.
    pub fn set(&mut self, n: u32, r: u8) { if n != 31 { self.set_sp(n, r) } }
    fn set_sp(&mut self, n: u32, r: u8) { match Self::place(n) { Rm::R(p) => self.a.mov(true, p, r), Rm::M(m) => self.a.store(8, m, r) } }
    /// Move for sure, so that `t` can be changed.
    pub fn copy(&mut self, wide: bool, n: u32, t: u8) { if n == 31 { self.a.imm(t, 0) } else { self.a.mov(wide, t, Self::place(n)); } }

    // Flags.

    /// Put the flags from the host's register into `Cpu`. Changes rax, and the carry if it was the other way round.
    pub fn save(&mut self) {
        if self.flags.saved { return }
        match self.flags.host {
            Host::No => {}
            Host::Int { inverted } => {
                if inverted { self.a.byte(0xf5); self.flags.host = Host::Int { inverted: false } }
                self.a.byte(0x9f);
                self.a.setcc(O, RAX);
                self.a.store(2, state(field!(flags)), RAX)
            }
            Host::Fp => {
                // ZF, PF and CF as a number, then a table.
                self.a.byte(0x9f);
                self.a.op(0, false, &[0x0f, 0xb6], RAX, 4, false); // movzx eax, ah
                self.a.alu_imm(AND, false, RAX, 0x45);
                let t = self.constant_at(FP_FLAGS_AT);
                self.a.load(2, RAX, Mem { index: Some((RAX, 1)), ..t });
                self.a.store(2, state(field!(flags)), RAX);
                self.flags.host = Host::No
            }
        }
        self.flags.saved = true
    }
    /// Two floating-point numbers were compared.
    pub fn compared(&mut self) { self.flags = Flags { saved: false, host: Host::Fp } }
    pub fn save_constant(&mut self, f: u32) { self.a.imm(RAX, sphyrna_arm::flags(f)); self.a.store(2, state(field!(flags)), RAX) }
    pub fn lose_flags(&mut self) { self.flags = Flags { saved: true, host: Host::No } }
    /// The flags are in the host's register from now on.
    fn now(&mut self, inverted: bool) { self.flags = Flags { saved: false, host: Host::Int { inverted } } }
    fn load(&mut self) {
        if self.flags.host != Host::No { return }
        self.a.load(2, RAX, state(field!(flags)));
        self.a.raw(&[0x04, 0x7f, 0x9e]);
        self.flags = Flags { saved: true, host: Host::Int { inverted: false } }
    }
    fn invert(&mut self) {
        if let Host::Int { inverted } = &mut self.flags.host { *inverted = !*inverted }
        self.a.byte(0xf5)
    }
    /// How to test a condition of the guest, with the flags in the host's register. May change rax.
    fn cond(&mut self, c: u32) -> Cond {
        if c >= 14 { return Cond::Always }
        self.load();
        let not = (c & 1) as u8;
        match self.flags.host {
            Host::Fp => match c {
                0 => Cond::AndNotP(E), 1 => Cond::OrP(NE), 2 => Cond::OrP(AE), 3 => Cond::AndNotP(B),
                4 => Cond::AndNotP(B), 5 => Cond::OrP(AE), 6 => Cond::One(PE), 7 => Cond::One(PE ^ 1),
                8 => Cond::OrP(A), 9 => Cond::AndNotP(BE), 10 => Cond::One(AE), 11 => Cond::One(B), 12 => Cond::One(A), _ => Cond::One(BE),
            },
            Host::Int { inverted } => match c >> 1 {
                0 => Cond::One(E ^ not),
                1 => Cond::One(if inverted { AE } else { B } ^ not),
                2 => Cond::One(S ^ not),
                3 => Cond::One(O ^ not),
                4 => { if !inverted { self.invert() } Cond::One(A ^ not) }
                5 => Cond::One(L ^ 1 ^ not),
                _ => Cond::One(G ^ not),
            },
            Host::No => unreachable!(),
        }
    }

    /// Jumps that are taken if the condition does not hold.
    pub fn unless_cond(&mut self, c: u32) -> Vec<usize> {
        match self.cond(c) {
            Cond::Always => vec![],
            Cond::One(c) => vec![self.a.jcc(c ^ 1)],
            Cond::AndNotP(c) => vec![self.a.jcc(PE), self.a.jcc(c ^ 1)],
            Cond::OrP(c) => { let p = self.a.jcc(PE); let s = self.a.jcc(c ^ 1); self.a.here(p); vec![s] }
        }
    }

    // Memory of the guest, and ways out.

    /// The guest's memory, for one instruction. Without `gs` this changes `free`, and rax and rcx if there is an index, but no flags.
    pub fn reach_by(&mut self, m: Mem, free: u8) -> Mem {
        if self.gs || !m.gs { return m }
        let (m, free) = if m.index.is_some() { self.a.lea(true, RAX, m); (at(RAX, 0), RCX) } else { (m, free) };
        self.a.mov(true, free, state(jit(BIAS)));
        Mem { index: Some((free, 0)), gs: false, ..m }
    }
    /// The same with rax or rcx, whichever is not the base.
    pub fn reach(&mut self, m: Mem) -> Mem { self.reach_by(m, if m.base == RCX { RAX } else { RCX }) }
    /// The guest's memory at an address in `r`, for several instructions. Without `gs` this changes `r` and the flags.
    fn moved(&mut self, r: u8) -> Mem { if self.gs { guest(r, 0) } else { self.a.alu(ADD, true, r, state(jit(BIAS))); at(r, 0) } }

    /// The next instruction may cause an exception.
    pub fn may_fault(&mut self) {
        let flags = match self.flags { Flags { saved: true, .. } => 0, f => match f.host { Host::No => 0, Host::Int { inverted: false } => IN_HOST, Host::Int { .. } => IN_HOST_INVERTED, Host::Fp => IN_HOST_FP } };
        self.faults.push(Fault { at: self.a.at() as u32, index: self.index as u16, flags })
    }
    fn exit(&mut self, reason: u32) { self.a.clobber = true; self.a.imm(RAX, reason as u64); self.a.raw(&[0x0f, 0x05]) }
    pub fn offset(&self) -> u32 { 4 * self.index as u32 }
    /// Let the interpreter do it. Translated code goes on after that, unless something else happened.
    pub fn interpret(&mut self) { self.exit(INTERPRET | self.offset() << 8) }

    /// The address of something at a distance from the start of the page.
    fn address(&mut self, d: u8, to: i64) {
        match self.mode.fixed {
            Some(p) => self.a.imm(d, p.wrapping_add_signed(to)),
            None => {
                self.a.mov(true, d, state(jit(HERE)));
                if let Ok(to) = i32::try_from(to) { if to != 0 { self.a.lea(true, d, at(d, to)) } }
                else { let t = if d == RCX { RAX } else { RCX }; self.a.imm(t, to as u64); self.a.lea(true, d, Mem { index: Some((t, 0)), ..at(d, 0) }) }
            }
        }
    }
    /// Go to an address of the page or near it.
    fn jump(&mut self, to: i32) {
        if (0..4096).contains(&to) || self.mode.fixed.is_some() { let s = self.a.jmp(); self.link(s, to) }
        else { self.far(to) }
    }
    fn jump_if(&mut self, cc: u8, to: i32) {
        let s = self.a.jcc(cc);
        if (0..4096).contains(&to) || self.mode.fixed.is_some() { self.link(s, to) } else { self.late.push(Late::Far(vec![s], to)) }
    }
    fn link(&mut self, site: usize, to: i32) { self.late.push(Late::Link(site, to, to <= self.offset() as i32)) }
    /// Go to a place in another page. Where that page is in the guest's memory was looked up once, and the jump leads to the code for it.
    /// It has to look whether the address space still has the same page there: programs share code, but not the pages it needs.
    fn far(&mut self, to: i32) {
        self.count_programs(stats::FAR);
        self.count(stats::LOOKUPS);
        let a = &mut self.a;
        a.clobber = true;
        a.mov(true, R11, state(jit(HERE)));
        a.lea(true, R11, at(R11, to & !4095));
        a.mov(false, RCX, R11);
        a.shift(SHR, false, RCX, 12);
        a.alu_imm(AND, false, RCX, PAGE_SLOTS as i32 - 1);
        a.mov(true, RAX, state(field!(tag)));
        a.alu(ADD, true, RAX, R11);
        a.alu(CMP, true, RAX, table(PAGES, 3));
        let s = a.jcc(NE);
        // No page has this number, and neither has an entry without a page, which a program can find by lying about `HERE`.
        a.op(0, false, &[0x81], CMP, table(PAGE_NUMBERS, 2), false);
        let place = a.at();
        a.raw(&NO_PAGE.to_le_bytes());
        let t = a.jcc(NE);
        a.store(8, state(jit(HERE)), R11);
        let site = a.jmp();
        // Until it is filled in, the jump leads to where the slow way begins.
        self.late.push(Late::FarSlow { from: [s, t, site], site, place, to })
    }
    /// Go to the address in rax. A table has the code for it in this address space; if not, `shared` looks further.
    fn lookup(&mut self) {
        self.count(stats::LOOKUPS);
        let a = &mut self.a;
        a.clobber = true;
        a.mov(true, R11, RAX);
        a.alu_imm(AND, true, R11, -4096);
        a.store(8, state(jit(HERE)), R11);
        a.mov(false, RCX, RAX);
        a.alu_imm(AND, false, RCX, (4 * CALL_SLOTS - 4) as i32);
        a.alu(ADD, true, RAX, state(field!(tag)));
        let slot = table(CALLS, 2);
        a.alu(CMP, true, RAX, slot);
        let s = a.jcc(NE);
        a.op(0, false, &[0xff], 4, Mem { disp: slot.disp + 8, ..slot }, false);
        self.shared.push(s as u32)
    }

    /// The part that rarely runs. Gives the jumps to fill in, and the distances between the two parts.
    fn finish(&mut self) -> (Vec<Link>, Vec<u32>) {
        let (mut links, mut between) = (vec![], vec![]);
        let hot = self.a.at();
        let mut k = 0;
        while k < self.late.len() {
            let l = std::mem::replace(&mut self.late[k], Late::Far(vec![], 0));
            k += 1;
            let from = match &l {
                Late::Link(s, ..) | Late::Exit(s, _) => vec![*s],
                Late::Far(s, _) | Late::Slow { from: s, .. } => s.clone(),
                Late::FarSlow { from, .. } => from.to_vec(),
            };
            for s in from { self.a.here(s); if s < hot { between.push(s as u32) } }
            match l {
                Late::Link(site, to, backward) => {
                    self.exit(LINK);
                    links.push(Link { site: site as u32, back: self.a.at() as u32, to, backward, place: None })
                }
                Late::Far(_, to) => self.far(to),
                Late::FarSlow { site, place, to, .. } => {
                    // The first time only. Then something without effect takes the place of these 7 bytes.
                    self.exit(FAR);
                    links.push(Link { site: site as u32, back: self.a.at() as u32, to, backward: to < 0, place: Some(place as u32) });
                    self.address(RAX, to as i64);
                    self.lookup()
                }
                Late::Exit(_, reason) => self.exit(reason),
                Late::Slow { back, reason, .. } => {
                    self.exit(reason);
                    let s = self.a.jmp();
                    let d = (back as i64 - s as i64 - 4) as i32;
                    self.a.code[s..s + 4].copy_from_slice(&d.to_le_bytes());
                    between.push(s as u32)
                }
            }
        }
        (links, between)
    }

    /// For `stats`: count that this ran.
    fn count(&mut self, n: usize) { if stats::ON { self.a.op(0, true, &[0x83], ADD, state(jit(n + self.mode.el as usize)), false); self.a.byte(1) } }
    /// The same for programs only.
    fn count_programs(&mut self, n: usize) { if self.mode.el == 0 { self.count(n) } }

    // Constants for vector instructions.

    fn constant_at(&self, n: usize) -> Mem { state((CONSTANTS - STATE + 16 * n) as i32) }
    pub fn constant(&mut self, v: u128) -> Option<Mem> {
        let n = self.constants.iter().position(|c| *c == v).or_else(|| (self.constants.len() < MOST_CONSTANTS).then(|| { self.constants.push(v); self.constants.len() - 1 }))?;
        Some(self.constant_at(n))
    }

    // Instructions.

    fn one(&mut self, i: u32, needed: bool) {
        let (code, faults, late, flags) = (self.a.at(), self.faults.len(), self.late.len(), self.flags);
        let ok = match bits(i, 25, 4) {
            8 | 9 => self.immediate(i, needed),
            10 | 11 => { self.branch(i, needed); true }
            4 | 6 | 12 | 14 => if bit(i, 26) && !self.mode.fp { false } else { self.memory(i) },
            5 | 13 => self.register(i, needed),
            7 | 15 => self.mode.fp && self.simd(i, needed),
            _ => false,
        };
        if !ok {
            self.a.code.truncate(code);
            self.faults.truncate(faults);
            self.late.truncate(late);
            self.flags = flags;
            if reads_flags(i) || !sets_flags(i) && needed { self.save() }
            self.interpret();
            // It may have been about any register.
            (self.clean, self.clean_single) = (0, 0);
            self.flags = Flags { saved: true, host: Host::No }
        }
    }

    /// d = a op b, with b in a place. `d` 31 is dropped, unless it is the stack pointer.
    fn arithmetic(&mut self, k: u8, wide: bool, d: u32, n: u32, b: Result<Rm, i32>, sp: bool) {
        let to = if sp { self.to_sp(d, RAX) } else { self.to(d, RAX) };
        // The operand must not be lost before it is used.
        let to = if matches!(b, Ok(Rm::R(r)) if r == to) && !matches!(Self::place(n), Rm::R(r) if r == to && (n != 31 || sp)) { RAX } else { to };
        if n == 31 && !sp { self.a.imm(to, 0) } else if Self::pinned(n) != Some(to) { let p = Self::place(n); self.a.mov(wide, to, p) }
        match b { Ok(b) => self.a.alu(k, wide, to, b), Err(v) => self.a.alu_imm(k, wide, to, v) }
        if sp { if Self::pinned(d) != Some(to) { self.set_sp(d, to) } } else if Self::pinned(d) != Some(to) || d == 31 { self.set(d, to) }
    }

    fn immediate(&mut self, i: u32, needed: bool) -> bool {
        let (d, n, wide) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 31));
        match bits(i, 23, 3) {
            0 | 1 => {
                let v = signed((bits(i, 5, 19) << 2 | bits(i, 29, 2)) as u64, 21) as i64;
                let t = self.to(d, RAX);
                self.address(t, if wide { v << 12 } else { self.offset() as i64 + v });
                self.set(d, t)
            }
            2 => {
                let v = (bits(i, 10, 12) << if bit(i, 22) { 12 } else { 0 }) as i32;
                let sub = bit(i, 30);
                if bit(i, 29) && needed {
                    if d == 31 && sub { match Self::place(n) { p @ Rm::M(_) => self.a.alu_imm(CMP, wide, p, v), Rm::R(r) => self.a.alu_imm(CMP, wide, r, v) } }
                    else {
                        // The source may be the stack pointer, the target may not.
                        let to = self.to(d, RAX);
                        if Self::pinned(n) != Some(to) { self.a.mov(wide, to, Self::place(n)) }
                        self.a.alu_imm(if sub { SUB } else { ADD }, wide, to, v);
                        self.set(d, to)
                    }
                    self.now(sub)
                } else {
                    if bit(i, 29) && d == 31 { return true }
                    let s = self.get_sp(n, RAX);
                    let t = self.to_sp(d, RAX);
                    if v == 0 { self.a.op(0, wide, &[0x8b], t, s, false) } else { self.a.lea(wide, t, at(s, if sub { -v } else { v })) }
                    self.set_sp(d, t)
                }
            }
            4 => {
                let Some(m) = logical_mask(bits(i, 22, 1), bits(i, 16, 6), bits(i, 10, 6), wide) else { return false };
                let op = bits(i, 29, 2);
                if n == 31 && op == 1 { let t = self.to_sp(d, RAX); self.a.imm(t, m); self.set_sp(d, t); return true }
                if op == 3 && !needed && d == 31 { return true }
                let k = [AND, OR, XOR, AND][op as usize];
                let small = if wide { i32::try_from(m as i64).ok() } else { Some(m as u32 as i32) };
                // A mask of low bits needs only half of the register.
                let half = wide && k == AND && m >> 32 == 0 && (op != 3 || m >> 31 == 0);
                if op == 3 && d == 31 && n != 31 && (small.is_some() || half) {
                    self.a.test_imm(if wide && !half { 8 } else { 4 }, Self::place(n), m as u32);
                    self.now(false);
                    return true
                }
                let b = match small { Some(v) => Err(v), None if half => Err(m as i32), None => { self.a.imm(RCX, m); Ok(Rm::R(RCX)) } };
                if op == 3 { self.arithmetic(k, wide && !half, d, n, b, false); self.now(false) }
                else if n == 31 { self.a.imm(RAX, 0); match b { Ok(b) => self.a.alu(k, wide, RAX, b), Err(v) => self.a.alu_imm(k, wide, RAX, v) } self.set_sp(d, RAX) }
                else { self.arithmetic(k, wide && !half, d, n, b, true) }
            }
            5 => {
                let s = 16 * bits(i, 21, 2);
                if !wide && s > 16 { return false }
                let v = (bits(i, 5, 16) as u64) << s;
                match bits(i, 29, 2) {
                    op @ (0 | 2) => {
                        let mut v = if op == 0 { !v } else { v };
                        // Take the other parts of the number at once.
                        while self.index + 1 < 1024 {
                            let Some(j) = (self.page)(self.index + 1) else { break };
                            let s = 16 * bits(j, 21, 2);
                            if bits(j, 23, 8) != 0xe5 || bit(j, 31) != wide || bits(j, 0, 5) != d || !wide && s > 16 { break }
                            v = v & !(0xffff << s) | (bits(j, 5, 16) as u64) << s;
                            self.index += 1
                        }
                        let t = self.to(d, RAX); self.a.imm(t, if wide { v } else { v as u32 as u64 }); self.set(d, t) }
                    3 => {
                        if d == 31 { return true }
                        let hole = !(0xffffu64 << s);
                        let t = self.to(d, RAX);
                        if t == RAX { self.a.mov(true, RAX, Self::place(d)) }
                        if wide { self.a.imm(RCX, hole); self.a.alu(AND, true, t, RCX); if s < 32 && v >> 31 == 0 { self.a.alu_imm(OR, true, t, v as i32) } else { self.a.imm(RCX, v); self.a.alu(OR, true, t, RCX) } }
                        else { self.a.alu_imm(AND, false, t, hole as u32 as i32); self.a.alu_imm(OR, false, t, v as u32 as i32) }
                        self.set(d, t)
                    }
                    _ => return false,
                }
            }
            6 => {
                let (r, s, op) = (bits(i, 16, 6), bits(i, 10, 6), bits(i, 29, 2));
                if bit(i, 22) != wide || !wide && (r | s) > 31 || op == 3 { return false }
                if d == 31 { return true }
                let size = if wide { 64 } else { 32 };
                let t = self.to(d, RAX);
                if op == 1 {
                    let (from, to, len) = if s >= r { (r, 0, s - r + 1) } else { (0, size - r, s + 1) };
                    if n == 31 { self.a.imm(RCX, 0) } else {
                        self.a.mov(wide, RCX, Self::place(n));
                        self.a.shift(SHR, wide, RCX, from);
                        // Only the field, at its place.
                        self.a.shift(SHL, wide, RCX, size - len);
                        self.a.shift(SHR, wide, RCX, size - len - to)
                    }
                    let hole = !((u64::MAX >> (64 - len)) << to);
                    if t == RAX { self.a.mov(true, RAX, Self::place(d)) }
                    if !wide { self.a.alu_imm(AND, false, t, hole as u32 as i32) } else if let Ok(v) = i32::try_from(hole as i64) { self.a.alu_imm(AND, true, t, v) }
                    else { self.a.imm(R11, hole); self.a.alu(AND, true, t, R11) }
                    self.a.alu(OR, wide, t, RCX);
                    self.set(d, t);
                    return true
                }
                if n == 31 { self.a.imm(t, 0); self.set(d, t); return true }
                let p = Self::place(n);
                let sign = op == 0;
                if s >= r {
                    let len = s - r + 1;
                    match (r, len) {
                        (0, 8 | 16) if !sign => self.a.load(len as usize / 8, t, p),
                        (0, 32) if !sign && wide => self.a.mov(false, t, p),
                        (0, 8 | 16) => self.a.load_signed(len as usize / 8, wide, t, p),
                        (0, 32) if wide => self.a.load_signed(4, true, t, p),
                        _ if s == size - 1 => { self.a.mov(wide, t, p); self.a.shift(if sign { SAR } else { SHR }, wide, t, r) }
                        _ if !sign && len < 32 => { self.a.mov(wide, t, p); self.a.shift(SHR, wide, t, r); if s != size - 1 { self.a.alu_imm(AND, false, t, ((1u32 << len) - 1) as i32) } }
                        _ => { self.a.mov(wide, t, p); self.a.shift(SHL, wide, t, size - 1 - s); self.a.shift(if sign { SAR } else { SHR }, wide, t, size - len) }
                    }
                } else {
                    let up = size - r;
                    match s + 1 {
                        8 | 16 if !sign => { self.a.load((s + 1) as usize / 8, t, p); self.a.shift(SHL, wide, t, up) }
                        32 if !sign && wide => { self.a.mov(false, t, p); self.a.shift(SHL, true, t, up) }
                        32 if wide => { self.a.load_signed(4, true, t, p); self.a.shift(SHL, true, t, up) }
                        _ => {
                            self.a.mov(wide, t, p);
                            if s + 1 + up < size { self.a.shift(SHL, wide, t, size - 1 - s); self.a.shift(if sign { SAR } else { SHR }, wide, t, size - 1 - s - up) } else { self.a.shift(SHL, wide, t, up) }
                        }
                    }
                }
                self.set(d, t)
            }
            7 => {
                let (m, s) = (bits(i, 16, 5), bits(i, 10, 6));
                if bits(i, 29, 2) != 0 || bit(i, 21) || bit(i, 22) != wide || !wide && s > 31 { return false }
                if n == m { let t = self.to(d, RAX); if n == 31 { self.a.imm(t, 0) } else { self.a.rotate_right(wide, t, Self::place(n), s) } self.set(d, t); return true }
                self.copy(wide, m, RAX);
                let h = self.get(n, RCX);
                self.a.clobber = true;
                self.a.op(0, wide, &[0x0f, 0xac], h, RAX, false); // shrd
                self.a.byte(s as u8);
                self.set(d, RAX)
            }
            _ => return false,
        }
        true
    }

    /// A register shifted by a constant. The result may be the register itself.
    fn shifted(&mut self, m: u32, kind: u32, n: u32, wide: bool) -> Rm {
        if m == 31 { self.a.imm(RCX, 0); return RCX.into() }
        if n == 0 { return Self::place(m) }
        if kind == 3 { self.a.rotate_right(wide, RCX, Self::place(m), n) } else { self.a.mov(wide, RCX, Self::place(m)); self.a.shift([SHL, SHR, SAR][kind as usize], wide, RCX, n) }
        RCX.into()
    }
    /// A register extended to 64 bits and shifted, in rcx.
    fn extended(&mut self, m: u32, kind: u32, by: u32) {
        if m == 31 { self.a.imm(RCX, 0); return }
        let p = Self::place(m);
        let n = 1usize << (kind & 3);
        if kind & 4 == 0 || n == 8 { self.a.load(n, RCX, p) } else { self.a.load_signed(n, true, RCX, p) }
        self.a.shift(SHL, true, RCX, by)
    }

    fn register(&mut self, i: u32, needed: bool) -> bool {
        let (d, n, m, wide) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 31));
        match bits(i, 24, 5) {
            0b01010 => {
                let (s, kind, op, not) = (bits(i, 10, 6), bits(i, 22, 2), bits(i, 29, 2), bit(i, 21));
                if !wide && s > 31 { return false }
                if d == 31 && (op != 3 || !needed) { return true }
                // `mov` and `mvn`.
                if op == 1 && n == 31 && s == 0 {
                    let t = self.to(d, RAX);
                    if m == 31 { self.a.imm(t, 0) } else if Self::pinned(m) != Some(t) || !wide { self.a.mov(wide, t, Self::place(m)) }
                    if not { self.a.unary(2, wide, t) }
                    self.set(d, t);
                    return true
                }
                let b = self.shifted(m, kind, s, wide);
                if op == 3 && d == 31 && !not && n != 31 {
                    let x = self.get(n, RAX);
                    match b { Rm::R(r) => self.a.test(wide, x, r), Rm::M(y) => { self.a.clobber = true; self.a.op(0, wide, &[0x85], x, y, false) } }
                    self.now(false);
                    return true
                }
                let b = if not && matches!(op, 0 | 3) {
                    // !m & n
                    let x = match b { Rm::R(r) => r, _ => { self.a.mov(wide, RCX, b); RCX } };
                    let t = self.to(d, RAX);
                    let y = if n == 31 { self.a.imm(RAX, 0); Rm::R(RAX) } else { Self::place(n) };
                    self.a.andn(wide, t, x, y);
                    self.set(d, t);
                    if op == 3 { self.now(false) }
                    return true
                } else if not { self.a.mov(wide, RCX, b); self.a.unary(2, wide, RCX); RCX.into() } else { b };
                self.arithmetic([AND, OR, XOR, AND][op as usize], wide, d, n, Ok(b), false);
                if op == 3 { self.now(false) }
            }
            0b01011 => {
                let (extended, s, sub, sets) = (bit(i, 21), bits(i, 10, 6), bit(i, 30), bit(i, 29));
                let kind = bits(i, 22, 2);
                if extended && (s & 7 > 4 || kind != 0) || !extended && (kind == 3 || !wide && s > 31) { return false }
                if sets && !needed && d == 31 { return true }
                if d == 31 && !sets && !extended { return true }
                // Without flags, as an address.
                if !(sets && needed) && !sub && !extended && kind == 0 && s < 4 && n != 31 && m != 31 {
                    let (x, y, t) = (self.get(n, RAX), self.get(m, RCX), self.to(d, RAX));
                    self.a.lea(wide, t, Mem { index: Some((y, s as u8)), ..at(x, 0) });
                    self.set(d, t);
                    return true
                }
                let b = if extended { self.extended(m, s >> 3, s & 7); Rm::R(RCX) } else { self.shifted(m, kind, s, wide) };
                let k = if sub { SUB } else { ADD };
                if sets && d == 31 && sub && (n != 31 || extended) { let x = self.get_sp(n, RAX); self.a.alu(CMP, wide, x, b) }
                else if extended && sets {
                    // From the stack pointer, but not to it.
                    self.a.mov(wide, RAX, Self::place(n));
                    self.a.alu(k, wide, RAX, b);
                    self.set(d, RAX)
                } else { self.arithmetic(k, wide, d, n, Ok(b), extended) }
                if sets { self.now(sub) }
            }
            0b11010 => return self.two(i, needed),
            0b11011 if bits(i, 29, 2) == 0 => {
                let (t, sub, op) = (bits(i, 10, 5), bit(i, 15), bits(i, 21, 3));
                match op {
                    0 | 1 | 5 => {
                        if op != 0 && !wide { return false }
                        if d == 31 { return true }
                        if op == 0 { self.copy(wide, n, RAX) } else {
                            for (r, x) in [(n, RAX), (m, RCX)] { if r == 31 { self.a.imm(x, 0) } else if op == 1 { self.a.load_signed(4, true, x, Self::place(r)) } else { self.a.mov(false, x, Self::place(r)) } }
                        }
                        let b = if op != 0 { Rm::R(RCX) } else if m == 31 { self.a.imm(RCX, 0); Rm::R(RCX) } else { Self::place(m) };
                        self.a.imul(wide, RAX, b);
                        if t == 31 { if sub { self.a.unary(3, wide, RAX) } self.set(d, RAX) }
                        else if sub { self.copy(wide, t, RCX); self.a.alu(SUB, wide, RCX, RAX); self.set(d, RCX) }
                        else { let x = self.get(t, RCX); let to = self.to(d, RAX); self.a.lea(wide, to, Mem { index: Some((RAX, 0)), ..at(x, 0) }); self.set(d, to) }
                    }
                    2 | 6 if wide && !sub => {
                        self.copy(true, m, RCX);
                        self.copy(true, n, RAX);
                        self.a.mov(true, R11, RDX);
                        self.a.unary(if op == 2 { 5 } else { 4 }, true, RCX);
                        self.a.mov(true, RAX, RDX);
                        self.a.mov(true, RDX, R11);
                        self.set(d, RAX)
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }

    fn two(&mut self, i: u32, needed: bool) -> bool {
        let (d, n, m, wide) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bit(i, 31));
        match bits(i, 21, 3) {
            0 if bits(i, 10, 6) == 0 => {
                let sub = bit(i, 30);
                self.load();
                match self.flags.host { Host::Fp => { self.save(); self.load() } _ => {} }
                if self.flags.host != (Host::Int { inverted: sub }) { self.invert() }
                // None of this changes the carry.
                if n == 31 { self.a.imm(RAX, 0) } else { self.a.mov(wide, RAX, Self::place(n)) }
                let b = if m == 31 { self.a.imm(RCX, 0); Rm::R(RCX) } else { Self::place(m) };
                self.a.alu(if sub { SBB } else { ADC }, wide, RAX, b);
                self.set(d, RAX);
                if bit(i, 29) { self.now(sub) } else { self.a.clobber = true }
            }
            2 if bit(i, 29) && !bit(i, 10) && !bit(i, 4) => {
                if !needed { return true }
                let sub = bit(i, 30);
                let skip = self.unless_cond(bits(i, 12, 4));
                let x = if n == 31 { self.a.imm(RAX, 0); RAX } else { self.get(n, RAX) };
                let k = if sub { CMP } else { self.a.mov(wide, RAX, x); ADD };
                let x = if sub { x } else { RAX };
                if bit(i, 11) { self.a.alu_imm(k, wide, x, m as i32) } else if m == 31 { self.a.alu_imm(k, wide, x, 0) } else { self.a.alu(k, wide, x, Self::place(m)) }
                if !skip.is_empty() {
                    let end = self.a.jmp();
                    for s in skip { self.a.here(s) }
                    // The other flags, with the carry as the comparison would leave it.
                    // `add` makes the overflow from the lowest bit.
                    let f = bits(i, 0, 4) ^ if sub { 2 } else { 0 };
                    self.a.imm(RAX, sphyrna_arm::flags(f));
                    self.a.raw(&[0x04, 0x7f, 0x9e]);
                    self.a.here(end)
                }
                self.now(sub)
            }
            4 if !bit(i, 11) && !bit(i, 29) => {
                if d == 31 { return true }
                let (c, invert, more) = (bits(i, 12, 4), bit(i, 30), bit(i, 10));
                let how = self.cond(c);
                // `cset` and `csetm`.
                if n == 31 && m == 31 && (invert ^ more) {
                    if let Cond::One(c) = how {
                        self.a.setcc(c ^ 1, RAX);
                        self.a.load(1, RAX, RAX);
                        // 0 or 1 to 0 or -1.
                        if invert { self.a.unary(2, wide, RAX); self.a.lea(wide, RAX, at(RAX, 1)) }
                        self.set(d, RAX);
                        return true
                    }
                }
                // What it is if the condition does not hold.
                self.copy(wide, m, RAX);
                if invert { self.a.unary(2, wide, RAX) }
                if more { self.a.lea(wide, RAX, at(RAX, 1)) }
                let x = if n == 31 { self.a.imm(RCX, 0); Rm::R(RCX) } else { Self::place(n) };
                match how {
                    Cond::Always => self.a.mov(wide, RAX, x),
                    Cond::One(c) => self.a.cmov(c, wide, RAX, x),
                    Cond::OrP(c) => { self.a.cmov(c, wide, RAX, x); self.a.cmov(PE, wide, RAX, x) }
                    Cond::AndNotP(c) => {
                        self.a.mov(true, R11, RAX);
                        self.a.cmov(c, wide, RAX, x);
                        self.a.cmov(PE, wide, RAX, R11)
                    }
                }
                self.set(d, RAX)
            }
            6 if !bit(i, 29) => {
                let op = bits(i, 10, 6);
                if d == 31 { return false }
                let t = self.to(d, RAX);
                if bit(i, 30) {
                    if m != 0 { return false }
                    match (op, wide) {
                        (0, _) => {
                            // Bytes, then halves, quarters and bits within them.
                            self.copy(wide, n, RAX);
                            self.a.bswap(wide, RAX);
                            for (s, m) in [(4, 0x0f0f_0f0f_0f0f_0f0fu64), (2, 0x3333_3333_3333_3333), (1, 0x5555_5555_5555_5555)] {
                                self.a.imm(R11, if wide { m } else { m as u32 as u64 });
                                self.a.mov(wide, RCX, RAX);
                                self.a.shift(SHR, wide, RCX, s);
                                self.a.alu(AND, wide, RCX, R11);
                                self.a.alu(AND, wide, RAX, R11);
                                self.a.shift(SHL, wide, RAX, s);
                                self.a.alu(OR, wide, RAX, RCX)
                            }
                            self.set(d, RAX)
                        }
                        (1, _) => {
                            self.copy(wide, n, RAX);
                            self.a.imm(R11, if wide { 0x00ff_00ff_00ff_00ff } else { 0x00ff_00ff });
                            self.a.mov(wide, RCX, RAX);
                            self.a.shift(SHR, wide, RCX, 8);
                            self.a.alu(AND, wide, RCX, R11);
                            self.a.alu(AND, wide, RAX, R11);
                            self.a.shift(SHL, wide, RAX, 8);
                            self.a.alu(OR, wide, RAX, RCX);
                            self.set(d, RAX)
                        }
                        (2, true) => { self.copy(true, n, RAX); self.a.bswap(true, RAX); self.a.rotate_right(true, t, RAX, 32); self.set(d, t) }
                        (2, false) | (3, true) => { self.copy(wide, n, RAX); self.a.bswap(wide, RAX); self.set(d, RAX) }
                        (4, _) => {
                            if n == 31 { self.a.imm(RAX, 0) }
                            self.a.clobber = true;
                            self.a.op(0xf3, wide, &[0x0f, 0xbd], t, if n == 31 { Rm::R(RAX) } else { Self::place(n) }, false);
                            self.set(d, t)
                        }
                        _ => return false,
                    }
                } else {
                    match op {
                        2 | 3 => {
                            self.copy(wide, m, RCX);
                            self.copy(wide, n, RAX);
                            self.a.mov(true, R11, RDX);
                            self.a.test(wide, RCX, RCX);
                            let zero = self.a.jcc(E);
                            let mut end = None;
                            if op == 3 {
                                // The largest negative number by -1 has no quotient, but only the host minds.
                                self.a.alu_imm(CMP, wide, RCX, -1);
                                let usual = self.a.jcc(NE);
                                self.a.unary(3, wide, RAX);
                                end = Some(self.a.jmp());
                                self.a.here(usual);
                                if wide { self.a.byte(0x48) }
                                self.a.byte(0x99);
                                self.a.unary(7, wide, RCX)
                            } else { self.a.imm(RDX, 0); self.a.unary(6, wide, RCX) }
                            self.a.mov(true, RDX, R11);
                            let over = self.a.jmp();
                            self.a.here(zero);
                            self.a.imm(RAX, 0);
                            self.a.here(over);
                            if let Some(e) = end { self.a.here(e) }
                            self.set(d, RAX)
                        }
                        8..=11 => {
                            let by = self.get(m, RCX);
                            if op == 11 { self.a.mov(true, RCX, by); self.copy(wide, n, RAX); self.a.clobber = true; self.a.op(0, wide, &[0xd3], ROR, RAX, false); self.set(d, RAX) }
                            else { let s = if n == 31 { self.a.imm(RAX, 0); Rm::R(RAX) } else { Self::place(n) }; self.a.shift_by([SHL, SHR, SAR][op as usize - 8], wide, t, s, by); self.set(d, t) }
                        }
                        20..=23 if wide == (op == 23) => {
                            // The host has an instruction for one of the two polynomials.
                            self.copy(false, n, RAX);
                            let s = self.get(m, RCX);
                            let k = op & 3;
                            if k == 1 { self.a.byte(0x66) }
                            self.a.op(0xf2, k == 3, &[0x0f, 0x38, if k == 0 { 0xf0 } else { 0xf1 }], RAX, s, k == 0);
                            self.set(d, RAX)
                        }
                        _ => return false,
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn branch(&mut self, i: u32, needed: bool) {
        let here = self.offset() as i32;
        let to = target(i).map(|t| here + 4 * t as i32);
        // What follows may need the flags, on either way.
        if needed && !(i >> 24 == 0xd5) { self.save() }
        match i >> 24 {
            0x14..=0x17 => { self.jump(to.unwrap()); self.done = true }
            0x94..=0x97 => {
                self.address(RAX, here as i64 + 4);
                self.set(30, RAX);
                self.jump(to.unwrap());
                self.done = true
            }
            0x34 | 0x35 | 0xb4 | 0xb5 => {
                let r = bits(i, 0, 5);
                let zero = !bit(i, 24);
                if r == 31 { if zero { self.jump(to.unwrap()); self.done = true } return }
                match Self::place(r) { Rm::R(p) => self.a.test(bit(i, 31), p, p), p => self.a.alu_imm(CMP, bit(i, 31), p, 0) }
                self.jump_if(if zero { E } else { NE }, to.unwrap())
            }
            0x36 | 0x37 | 0xb6 | 0xb7 => {
                let (r, n) = (bits(i, 0, 5), bits(i, 31, 1) << 5 | bits(i, 19, 5));
                let set = bit(i, 24);
                if r == 31 { if !set { self.jump(to.unwrap()); self.done = true } return }
                if n < 31 { self.a.test_imm(if n < 8 && !matches!(Self::place(r), Rm::R(4..=7)) { 1 } else { 4 }, Self::place(r), 1 << n); self.jump_if(if set { NE } else { E }, to.unwrap()) }
                else {
                    self.a.clobber = true;
                    let p = self.get(r, RAX);
                    self.a.op(0, n > 31, &[0x0f, 0xba], 4, p, false);
                    self.a.byte(n as u8);
                    self.jump_if(if set { B } else { AE }, to.unwrap())
                }
            }
            0x54 => {
                let to = to.unwrap();
                match self.cond(bits(i, 0, 4)) {
                    Cond::Always => { self.jump(to); self.done = true }
                    Cond::One(c) => self.jump_if(c, to),
                    Cond::OrP(c) => { self.jump_if(PE, to); self.jump_if(c, to) }
                    Cond::AndNotP(c) => { let s = self.a.jcc(PE); self.jump_if(c, to); self.a.here(s) }
                }
            }
            0xd5 => self.system(i),
            0xd6 if matches!(i & 0xff_fc1f, 0x1f_0000 | 0x3f_0000 | 0x5f_0000) => {
                self.copy(true, bits(i, 5, 5), RAX);
                if i & 0xff_fc1f == 0x3f_0000 {
                    self.address(RCX, here as i64 + 4);
                    self.set(30, RCX)
                }
                self.count_programs(if i & 0xff_fc1f == 0x5f_0000 { stats::RETURNS } else { stats::OTHERS });
                self.lookup();
                self.done = true
            }
            // Exceptions and what does not exist.
            _ => { self.save(); self.interpret(); self.done = true; self.jump(here + 4) }
        }
    }

    fn system(&mut self, i: u32) {
        let (read, op0, k, t) = (bit(i, 21), bits(i, 19, 2), bits(i, 5, 16), bits(i, 0, 5));
        let el1 = self.mode.el == 1;
        let whole = |f: i32| Some(state(f));
        if op0 == 0 && !read && t == 31 {
            let (op1, crn, crm, op2) = (bits(i, 16, 3), bits(i, 12, 4), bits(i, 8, 4), bits(i, 5, 3));
            match (op1, crn, op2) {
                (3, 2, _) if (crm, op2) != (0, 3) => return,
                // `dsb` waits until other processors have forgotten what this one has changed.
                (3, 3, 4) if self.mode.many => {
                    self.save();
                    self.a.raw(&MFENCE);
                    self.a.alu_imm(CMP, false, state(field!(owes)), 0);
                    let s = self.a.jcc(NE);
                    let back = self.a.at();
                    self.slow_from(vec![s], back, INTERPRET | self.offset() << 8);
                    return
                }
                // Barriers. Only a full one has to do something: later loads must not come before earlier stores.
                (3, 3, 4 | 5) => { if crm & 3 != 1 && crm & 3 != 2 { self.a.raw(&MFENCE) } return }
                (3, 3, 6) => return,
                (3, 3, 2) => { self.a.store_imm(8, state(field!(exclusive)), 1); return }
                (3, 4, 6) if el1 => { self.a.alu_imm(OR, false, state(field!(daif)), (crm << 6) as i32); return }
                (3, 4, 7) if el1 => { self.a.alu_imm(AND, false, state(field!(daif)), !(crm << 6) as i32); if crm & 2 != 0 { self.unmasked() } return }
                (0, 4, 4) if el1 => { self.a.store_imm(8, state(field!(pan)), ((crm & 1) << 22) as i32); return }
                _ => {}
            }
        }
        // Caches of data need nothing.
        if op0 == 1 && !read && el1 && matches!(k & 0x3fff, C_CVAC | C_CVAU | C_CVAP | C_CIVAC) { return }
        // dc zva
        if i & !31 == 0xd50b_7420 && (el1 || self.mode.zero) {
            self.copy(true, t, RAX);
            self.a.alu_imm(AND, true, RAX, -64);
            self.a.vex(X66, 1, false, false, 0xef, 0, 0, 0);
            let m = self.moved(RAX);
            for k in 0..2 { self.may_fault(); self.a.vex(X66, 1, false, true, 0x7f, 0, 0, Mem { disp: 32 * k, ..m }) }
            // The upper halves of the host's registers stay clean, or instructions without them get slow.
            self.a.raw(&[0xc5, 0xf8, 0x77]);
            return
        }
        const CURRENT_EL: u32 = key(3, 0, 4, 2, 2);
        const PAN: u32 = key(3, 0, 4, 2, 3);
        const ESR: u32 = key(3, 0, 5, 2, 0);
        const FAR: u32 = key(3, 0, 6, 0, 0);
        const TPIDR2: u32 = sys::TPIDR_EL1;
        let place = match k {
            sys::TPIDR_EL0 => whole(field!(thread)),
            sys::TPIDRRO_EL0 if read || el1 => whole(field!(thread) + 8),
            TPIDR2 if el1 => whole(field!(kernel_thread)),
            sys::SP_EL0 if el1 => whole(field!(sp_el0)),
            sys::ELR if el1 => whole(field!(elr)),
            sys::SPSR if el1 => whole(field!(spsr)),
            ESR if el1 => whole(field!(esr)),
            FAR if el1 => whole(field!(far)),
            sys::DAIF | PAN if el1 && read => whole(if k == PAN { field!(pan) } else { field!(daif) }),
            _ => None,
        };
        if op0 >= 2 {
            if let Some(p) = place {
                if read { let r = self.to(t, RAX); self.a.mov(true, r, p); self.set(t, r) } else { let r = self.get(t, RAX); self.a.store(8, p, r) }
                return
            }
            match (k, read) {
                (CURRENT_EL, true) if el1 => { self.a.imm(RAX, 4); self.set(t, RAX); return }
                (sys::CTR, true) if el1 => { self.a.imm(RAX, sys::CTR_VALUE); self.set(t, RAX); return }
                // C libraries look at this often, and kernels write what is there already.
                (sys::FPCR, true) if self.mode.fp => { let r = self.to(t, RAX); self.a.load(4, r, state(field!(fpcr))); self.set(t, r); return }
                (sys::FPCR, false) if self.mode.fp => {
                    self.save();
                    let r = self.get(t, RAX);
                    self.a.alu(CMP, false, r, state(field!(fpcr)));
                    let s = self.a.jcc(NE);
                    let back = self.a.at();
                    self.slow_from(vec![s], back, INTERPRET | self.offset() << 8);
                    return
                }
                (sys::DCZID, true) => { self.a.imm(RAX, 4); self.set(t, RAX); return }
                (sys::DAIF, false) if el1 => { self.copy(false, t, RAX); self.a.alu_imm(AND, false, RAX, 0x3c0); self.a.store(8, state(field!(daif)), RAX); self.unmasked(); return }
                (sys::CNTVCT, true) if el1 || self.mode.counter => {
                    self.a.mov(true, R11, RDX);
                    self.a.raw(&[0x0f, 0xae, 0xe8, 0x0f, 0x31]); // lfence; rdtsc
                    self.a.shift(SHL, true, RDX, 32);
                    self.a.alu(OR, true, RAX, RDX);
                    self.a.shift(SHR, true, RAX, sphyrna_mem::clock::SHIFT);
                    self.a.mov(true, RDX, R11);
                    self.set(t, RAX);
                    return
                }
                _ => {}
            }
        }
        self.save();
        self.interpret()
    }
    /// Interrupts may be allowed now. If one waits, take it before the next instruction.
    fn unmasked(&mut self) {
        self.a.alu_imm(CMP, false, state(field!(waiting)), 0);
        let s = self.a.jcc(NE);
        self.late.push(Late::Exit(s, POLL | (self.offset() + 4) << 8))
    }

    fn memory(&mut self, i: u32) -> bool {
        let (t, n, vector) = (bits(i, 0, 5), bits(i, 5, 5), bit(i, 26));
        match bits(i, 27, 3) {
            1 if !vector => self.exclusive(i),
            1 => self.structures(i),
            3 if !bit(i, 24) => {
                let size = bits(i, 30, 2);
                if size == 3 { return !vector }
                self.address(RAX, self.offset() as i64 + signed((bits(i, 5, 19) << 2) as u64, 21) as i64);
                let m = guest(RAX, 0);
                if vector { self.load_v(t, 4 << size, m) } else { self.load_x(t, if size == 1 { 8 } else { 4 }, (size == 2).then_some(true), m) }
                true
            }
            5 => {
                let (u, size, load, mode) = (bits(i, 10, 5), bits(i, 30, 2), bit(i, 22), bits(i, 23, 3));
                if size == 3 || !vector && size == 1 && (!load || mode == 0) || mode > 3 { return false }
                let scale = if vector { 2 + size } else { 2 + (size >> 1) };
                let bytes = 1usize << scale;
                let off = (signed(bits(i, 15, 7) as u64, 7) << scale) as i32;
                let base = self.get_sp(n, RCX);
                let m = guest(base, if mode == 1 { 0 } else { off });
                let next = Mem { disp: m.disp + bytes as i32, ..m };
                match (vector, load) {
                    (true, true) => { self.load_v(t, bytes, m); self.load_v(u, bytes, next) }
                    (true, false) => { self.store_v(t, bytes, m); self.store_v(u, bytes, next) }
                    (false, true) => {
                        let sign = (size == 1).then_some(true);
                        // The base has to last until the second is loaded.
                        if t == n && t != 31 {
                            let m = self.reach(m);
                            self.may_fault();
                            if sign.is_some() { self.a.load_signed(4, true, RAX, m) } else { self.a.load(bytes, RAX, m) }
                            if u == n { self.load_x(u, bytes, sign, next) } else {
                                let to = self.to(u, R11);
                                let next = self.reach_by(next, R11);
                                self.may_fault();
                                if sign.is_some() { self.a.load_signed(4, true, to, next) } else { self.a.load(bytes, to, next) }
                                self.set(u, to)
                            }
                            self.set(t, RAX)
                        } else { self.load_x(t, bytes, sign, m); self.load_x(u, bytes, sign, next) }
                    }
                    (false, false) => {
                        // Both or none: if the second is on a page that is not there, the first is only stored again later.
                        self.store_x(t, bytes, m);
                        self.store_x(u, bytes, next)
                    }
                }
                if mode & 1 != 0 { self.back(n, base, off) }
                true
            }
            7 => self.single(i, t, n, vector),
            _ => false,
        }
    }
    fn back(&mut self, n: u32, base: u8, off: i32) { let to = self.to_sp(n, RCX); self.a.lea(true, to, at(base, off)); self.set_sp(n, to) }

    fn load_x(&mut self, t: u32, bytes: usize, sign: Option<bool>, m: Mem) {
        let to = self.to(t, RAX);
        let m = self.reach(m);
        self.may_fault();
        match sign { Some(wide) => self.a.load_signed(bytes, wide, to, m), None => self.a.load(bytes, to, m) }
        self.set(t, to)
    }
    fn store_x(&mut self, t: u32, bytes: usize, m: Mem) {
        let m = self.reach(m);
        if t == 31 { self.may_fault(); self.a.store_imm(bytes, m, 0) } else { let r = self.get(t, R11); self.may_fault(); self.a.store(bytes, m, r) }
    }

    fn single(&mut self, i: u32, t: u32, n: u32, vector: bool) -> bool {
        let (size, op) = (bits(i, 30, 2), bits(i, 22, 2));
        if !bit(i, 24) && bit(i, 21) && bits(i, 10, 2) == 0 { return !vector && self.atomic(i) }
        let scale = if vector { size | (op & 2) << 1 } else { size };
        if scale > 4 || !vector && (op == 3 && size > 1) { return false }
        let hint = !vector && size == 3 && op == 2;
        let bytes = 1usize << scale;
        let short = signed(bits(i, 12, 9) as u64, 9) as i32;
        let mut back = None;
        let mut user = false;
        let m = if bit(i, 24) { let b = self.get_sp(n, RCX); guest(b, (bits(i, 10, 12) << scale) as i32) }
        else if !bit(i, 21) {
            let b = self.get_sp(n, RCX);
            match bits(i, 10, 2) {
                1 => { back = Some((b, short)); guest(b, 0) }
                3 => { back = Some((b, short)); guest(b, short) }
                k => { if k == 2 { if vector { return false } user = self.mode.el == 1 } guest(b, short) }
            }
        } else if bits(i, 10, 2) == 2 && bit(i, 14) {
            let (r, kind, s) = (bits(i, 16, 5), bits(i, 13, 3), if bit(i, 12) { scale } else { 0 });
            let b = self.get_sp(n, RAX);
            if r == 31 { guest(b, 0) } else {
                let x = match kind { 3 | 7 => self.get(r, RCX), 2 => { self.a.mov(false, RCX, Self::place(r)); RCX } _ => { self.a.load_signed(4, true, RCX, Self::place(r)); RCX } };
                if s < 4 { Mem { index: Some((x, s as u8)), ..guest(b, 0) } } else {
                    self.a.mov(true, RCX, x);
                    self.a.shift(SHL, true, RCX, 4);
                    Mem { index: Some((RCX, 0)), ..guest(b, 0) }
                }
            }
        } else { return false };
        if hint { return true }
        if user { return self.user(i, t, bytes, op, m) }
        if vector { if op & 1 == 0 { self.store_v(t, bytes, m) } else { self.load_v(t, bytes, m) } }
        else { match op { 0 => self.store_x(t, bytes, m), 1 => self.load_x(t, bytes, None, m), 2 => self.load_x(t, bytes, Some(true), m), _ => self.load_x(t, bytes, Some(false), m) } }
        if let Some((b, off)) = back { self.back(n, b, off) }
        true
    }

    /// `ldtr` and `sttr` of the kernel: through a table of pages of programs, since those are not in its own page tables.
    fn user(&mut self, _i: u32, t: u32, bytes: usize, op: u32, m: Mem) -> bool {
        self.a.lea(true, RAX, m);
        self.a.mov(false, RCX, RAX);
        self.a.shift(SHR, false, RCX, 12 - 5);
        self.a.alu_imm(AND, false, RCX, (32 * USER_SLOTS - 32) as i32);
        // The page of the last byte: if it is another than that of the first, the tag does not fit.
        self.a.lea(true, R11, at(RAX, bytes as i32 - 1));
        self.a.alu_imm(AND, true, R11, -4096);
        self.a.alu(OR, true, R11, state(jit(USER_TAG)));
        let entry = Mem { base: RSP, index: Some((RCX, 0)), disp: (USERS - STATE) as i32, gs: false };
        self.a.alu(CMP, true, R11, Mem { disp: entry.disp + if op == 0 { 8 } else { 0 }, ..entry });
        let s = self.a.jcc(NE);
        self.a.alu(ADD, true, RAX, Mem { disp: entry.disp + 16, ..entry });
        let m = at(RAX, 0);
        match op {
            0 => { let r = self.get(t, RCX); self.a.store(bytes, m, r) }
            1 => { let r = self.to(t, RAX); self.a.load(bytes, r, m); self.set(t, r) }
            _ => { let r = self.to(t, RAX); self.a.load_signed(bytes, op == 2, r, m); self.set(t, r) }
        }
        let back = self.a.at();
        self.late.push(Late::Slow { from: vec![s], back, reason: INTERPRET | self.offset() << 8 });
        true
    }

    fn exclusive(&mut self, i: u32) -> bool {
        let (t, n, s, size) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bits(i, 30, 2));
        let bytes = 1usize << size;
        let pair = bits(i, 10, 5) != 31;
        // Those that are not aligned are for the interpreter, which knows the exception. A page fault comes first there too.
        match bits(i, 21, 3) {
            0 if !pair => {
                let b = self.get_sp(n, RCX);
                self.a.mov(true, RCX, b);
                self.a.alu(CMP, true, RCX, state(field!(exclusive)));
                let other = self.a.jcc(NE);
                self.a.mov(true, RAX, state(field!(exclusive) + 8));
                let v = self.get(t, R11);
                let m = self.moved(RCX);
                self.may_fault();
                self.lock();
                self.a.cmpxchg(bytes, m, v);
                self.a.here(other);
                self.a.setcc(NE, RAX);
                self.a.load(1, RAX, RAX);
                self.a.store_imm(8, state(field!(exclusive)), 1);
                self.set(s, RAX)
            }
            2 if !pair => {
                let b = self.get_sp(n, RCX);
                self.a.mov(true, RCX, b);
                self.unaligned(RCX, bytes);
                let m = self.reach(guest(RCX, 0));
                self.may_fault();
                self.a.load(bytes, RAX, m);
                self.a.store(8, state(field!(exclusive)), RCX);
                self.a.store(8, state(field!(exclusive) + 8), RAX);
                self.set(t, RAX);
                self.resume_unaligned()
            }
            // `stlr`: a later `ldar` must not come before it, which is all that the host does not promise for ordinary accesses.
            4 if self.mode.many => {
                let b = self.get_sp(n, RCX);
                self.a.mov(true, RCX, b);
                self.unaligned(RCX, bytes);
                self.copy(true, t, RAX);
                let m = self.reach_by(guest(RCX, 0), R11);
                self.may_fault();
                self.a.xchg(bytes, m, RAX);
                self.resume_unaligned()
            }
            // One processor sees its own accesses in order, whatever they are called. Devices look at memory after a barrier or an exit.
            4 | 6 => {
                let b = self.get_sp(n, RCX);
                self.a.mov(true, RCX, b);
                self.unaligned(RCX, bytes);
                if bits(i, 21, 3) == 4 { self.store_x(t, bytes, guest(RCX, 0)) } else { self.load_x(t, bytes, None, guest(RCX, 0)) }
                self.resume_unaligned()
            }
            5 | 7 if !pair => {
                let b = self.get_sp(n, RCX);
                self.a.mov(true, RCX, b);
                self.unaligned(RCX, bytes);
                self.copy(true, s, RAX);
                let v = self.get(t, R11);
                let m = self.moved(RCX);
                self.may_fault();
                self.lock();
                self.a.cmpxchg(bytes, m, v);
                // rax has what was there, but its upper bits only if it was something else.
                if bytes < 8 { self.a.load(bytes, RAX, RAX) }
                self.set(s, RAX);
                self.resume_unaligned()
            }
            // Two numbers of 64 bits. The host's instruction wants them in rdx:rax and rcx:rbx.
            1 | 3 if self.mode.many && size == 1 && s & 1 == 0 && t & 1 == 0 && bits(i, 10, 5) == 31 => {
                let b = self.get_sp(n, RCX);
                self.a.mov(true, RCX, b);
                self.unaligned(RCX, 16);
                let m = Mem { base: R11, ..self.moved(RCX) };
                self.a.mov(true, R11, RCX);
                // If there is an exception, it has to be now, while the guest's registers are in their places.
                self.may_fault();
                self.lock();
                self.a.alu_imm(OR, true, m, 0);
                // rbx and rdx have registers of the guest, both with even or both with odd numbers: in this order nothing is lost that is still needed.
                const _: () = assert!(PINNED[0].0 == 0 && PINNED[0].1 == RBX && PINNED[3].0 == 3 && PINNED[3].1 == RDX);
                let second = |r: u32| if r == 30 { 31 } else { r + 1 };
                for (v, r) in [(0, RBX), (1, RDX)] { self.a.vex(X66, 1, true, false, 0x6e, v, 0, r) }
                for (from, to) in [(s, RAX), (second(t), RCX), (second(s), RDX), (t, RBX)] { self.copy(true, from, to) }
                self.a.byte(0xf0);
                self.a.op(0, true, &[0x0f, 0xc7], 1, m, false); // cmpxchg16b
                self.a.mov(true, RCX, RDX);
                for (v, r) in [(0, RBX), (1, RDX)] { self.a.vex(X66, 1, true, false, 0x7e, v, 0, r) }
                self.set(s, RAX);
                self.set(second(s), RCX);
                self.resume_unaligned()
            }
            // Nobody can come between with one processor.
            1 | 3 if size == 1 && s & 1 == 0 && t & 1 == 0 && bits(i, 10, 5) == 31 => {
                let b = self.get_sp(n, RCX);
                self.a.mov(true, RCX, b);
                self.unaligned(RCX, 16);
                let second = |r: u32| if r == 30 { 31 } else { r + 1 };
                let m = self.moved(RCX);
                self.may_fault();
                self.a.load(8, RAX, m);
                self.may_fault();
                self.a.load(8, R11, Mem { disp: 8, ..m });
                let mut out = vec![];
                for (r, x) in [(s, RAX), (second(s), R11)] {
                    if r == 31 { self.a.alu_imm(CMP, true, x, 0) } else { self.a.alu(CMP, true, x, Self::place(r)) }
                    out.push(self.a.jcc(NE))
                }
                for (r, m) in [(t, m), (second(t), Mem { disp: 8, ..m })] {
                    if r == 31 { self.may_fault(); self.a.store_imm(8, m, 0); continue }
                    match Self::place(r) {
                        Rm::R(r) => { self.may_fault(); self.a.store(8, m, r) }
                        from => { self.a.vex(XF3, 1, false, false, 0x7e, 0, 0, from); self.may_fault(); self.a.vex(X66, 1, false, false, 0xd6, 0, 0, m) }
                    }
                }
                for o in out { self.a.here(o) }
                self.set(s, RAX);
                self.set(second(s), R11);
                self.resume_unaligned()
            }
            _ => return false,
        }
        true
    }
    /// Code for later that leaves an instruction to the interpreter. `back`: where it goes on, or 0 if `resume` says that.
    pub fn slow_from(&mut self, from: Vec<usize>, back: usize, reason: u32) { self.late.push(Late::Slow { from, back, reason }) }
    pub fn resume(&mut self, here: usize) { for l in self.late.iter_mut() { if let Late::Slow { back, .. } = l { if *back == 0 { *back = here } } } }
    pub fn set_base(&mut self, n: u32, r: u8) { self.set_sp(n, r) }
    fn unaligned(&mut self, r: u8, bytes: usize) {
        if bytes == 1 { return }
        self.a.test_imm(4, r, bytes as u32 - 1);
        let s = self.a.jcc(NE);
        self.late.push(Late::Slow { from: vec![s], back: 0, reason: INTERPRET | self.offset() << 8 })
    }
    fn resume_unaligned(&mut self) { let here = self.a.at(); self.resume(here) }

    /// The next instruction changes memory in one step for other processors too.
    fn lock(&mut self) { if self.mode.many { self.a.byte(0xf0) } }

    fn atomic(&mut self, i: u32) -> bool {
        let (t, n, s, size, op) = (bits(i, 0, 5), bits(i, 5, 5), bits(i, 16, 5), bits(i, 30, 2), bits(i, 12, 4));
        let bytes = 1usize << size;
        let wide = bytes == 8;
        let ordered = op == 12 && s == 31 && bits(i, 22, 2) == 2;
        if op > 8 && !ordered { return false }
        let b = self.get_sp(n, RCX);
        self.a.mov(true, RCX, b);
        self.unaligned(RCX, bytes);
        if ordered { self.load_x(t, bytes, None, guest(RCX, 0)); self.resume_unaligned(); return true }
        let m = self.moved(RCX);
        // What the host has an instruction for.
        if self.mode.many && (op == 8 || op == 0 || op < 4 && t == 31) {
            self.copy(true, s, R11);
            if op == 1 { self.a.unary(2, true, R11) }
            self.may_fault();
            match op {
                8 => self.a.xchg(bytes, m, R11),
                0 => { self.lock(); self.a.xadd(bytes, m, R11) }
                _ => { self.lock(); self.a.alu_to([ADD, AND, XOR, OR][op as usize], bytes, m, R11) }
            }
            if bytes < 4 { self.a.load(bytes, R11, R11) }
            self.set(t, R11);
            self.resume_unaligned();
            return true
        }
        // Interrupts come only between blocks, so with one processor a load and a store are atomic. With more it is tried until nobody came between.
        let again = self.a.at();
        self.may_fault();
        self.a.load(bytes, RAX, m);
        match op {
            0..=3 => {
                self.copy(true, s, R11);
                match op { 0 => self.a.lea(wide, R11, Mem { index: Some((RAX, 0)), ..at(R11, 0) }), 1 => { self.a.unary(2, true, R11); self.a.alu(AND, true, R11, RAX) } 2 => self.a.alu(XOR, true, R11, RAX), _ => self.a.alu(OR, true, R11, RAX) }
            }
            8 => { self.copy(true, s, R11) }
            _ => {
                // Compare as numbers of 32 or 64 bits.
                if s == 31 { self.a.imm(R11, 0); if bytes < 4 && op < 6 { self.a.load_signed(bytes, false, RAX, RAX) } } else if bytes >= 4 { self.a.mov(wide, R11, Self::place(s)) } else if op < 6 { self.a.load_signed(bytes, false, R11, Self::place(s)); self.a.load_signed(bytes, false, RAX, RAX) } else { self.a.load(bytes, R11, Self::place(s)) }
                self.a.alu(CMP, wide, RAX, R11);
                // The one in memory stays if it is larger, or smaller.
                self.a.cmov(match op { 4 => G, 5 => L, 6 => A, _ => B }, wide, R11, RAX);
                if bytes < 4 && op < 6 { self.a.load(bytes, RAX, RAX) }
            }
        }
        self.may_fault();
        if self.mode.many {
            self.lock();
            self.a.cmpxchg(bytes, m, R11);
            let s = self.a.jcc(NE);
            self.a.back(s, again)
        } else { self.a.store(bytes, m, R11) }
        self.set(t, RAX);
        self.resume_unaligned();
        true
    }
}

const MFENCE: [u8; 3] = [0x0f, 0xae, 0xf0];

/// `dc cvac` and its like, without the first part of the name.
const C_CVAC: u32 = key(0, 3, 7, 10, 1);
const C_CVAU: u32 = key(0, 3, 7, 11, 1);
const C_CVAP: u32 = key(0, 3, 7, 12, 1);
const C_CIVAC: u32 = key(0, 3, 7, 14, 1);

/// Where a direct branch leads, in instructions from itself.
pub fn target(i: u32) -> Option<i64> {
    let s = |v: u32, n| signed(v as u64, n) as i64;
    match i >> 24 {
        0x14..=0x17 | 0x94..=0x97 => Some(s(i & 0x3ff_ffff, 26)),
        0x34 | 0x35 | 0xb4 | 0xb5 | 0x54 => Some(s(bits(i, 5, 19), 19)),
        0x36 | 0x37 | 0xb6 | 0xb7 => Some(s(bits(i, 5, 14), 14)),
        _ => None,
    }
}

/// An entry of one of the tables of pages, whose number is in rcx. It has `1 << size` bytes.
fn table(at: usize, size: u8) -> Mem { Mem { base: RSP, index: Some((RCX, size)), disp: at as i32 - STATE as i32, gs: false } }
pub fn state(disp: i32) -> Mem { Mem { base: RSP, index: None, disp, gs: false } }
pub fn at(base: u8, disp: i32) -> Mem { Mem { base, index: None, disp, gs: false } }
pub fn guest(base: u8, disp: i32) -> Mem { Mem { base, index: None, disp, gs: true } }
/// The first constants: for each value of ZF, PF and CF as `lahf` gives them, the flags of the guest.
pub const FP_FLAGS_AT: usize = 0;
pub fn first_constants() -> Vec<u128> {
    let mut t = [0u16; 0x48];
    for (k, v) in [(0x45, 3), (0x01, 8), (0x40, 6), (0, 2)] { t[k] = sphyrna_arm::flags(v) as u16 }
    t.chunks(8).map(|c| c.iter().rev().fold(0, |v, w| v << 16 | *w as u128)).collect()
}
const _: () = assert!(CODE > CONSTANTS + 16 * MOST_CONSTANTS);
const _: () = assert!(SPARE % 16 == 0);
