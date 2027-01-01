//! What only a whole machine has: system registers, exceptions, and the instructions for them.
use crate::mmu::{Access, Known, KNOWN, NOTHING, EL0, READ, WRITE};
pub use crate::numbers::key;
use crate::{bit, bits, Cpu, Trap, R};
use sphyrna_mem::{ArmBus, Ram, ALL};
use std::sync::atomic::{fence, Ordering::SeqCst};
use std::sync::Arc;

/// Something that code made from the guest's memory or page tables has to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// All page table entries may have changed.
    All,
    /// Those of an address space.
    Space(u16),
    /// Those for a page, in an address space or in all.
    Page(u64, Option<u16>),
    /// Code changed, at a physical page or anywhere.
    Code(u64),
    AllCode,
    /// Another address space, or paging was switched.
    Switch,
}

impl Note {
    /// As one number, in which other processors are told of it: the kind in the lowest three bits, 16 bits for an address space, and the number of a page.
    pub fn word(self) -> u64 {
        let page = |at: u64| at << 8 >> 20 << 19;
        match self {
            Note::All => 0,
            Note::Space(a) => 1 | (a as u64) << 3,
            Note::Page(at, None) => 2 | page(at),
            Note::Page(at, Some(a)) => 3 | (a as u64) << 3 | page(at),
            Note::Code(at) => 4 | page(at),
            Note::AllCode => 5,
            Note::Switch => 6,
        }
    }
    pub fn from_word(w: u64) -> Note {
        let (space, page) = ((w >> 3) as u16, w >> 19 << 12);
        match w & 7 {
            0 => Note::All,
            1 => Note::Space(space),
            // The upper half has ones above.
            2 => Note::Page(crate::signed(page, 56), None),
            3 => Note::Page(crate::signed(page, 56), Some(space)),
            4 => Note::Code(page),
            5 => Note::AllCode,
            _ => Note::Switch,
        }
    }
}

const PAN_BIT: u64 = 1 << 22;

/// An address space of its own for what all of them share.
pub const GLOBAL: u32 = 1 << 16;

#[repr(align(4096))]
pub struct Sys {
    pub ram: Arc<Ram>,
    pub bus: Box<dyn ArmBus>,
    pub sctlr: u64,
    pub tcr: u64,
    pub ttbr: [u64; 2],
    vbar: u64,
    cpacr: u64,
    /// Registers that only remember what was written.
    plain: [u64; PLAIN.len()],
    pub notes: Vec<Note>,
    /// The machine was asked for something that can change whether an interrupt waits.
    pub asked: bool,
    pub known: Box<[Known; KNOWN]>,
    /// Which processor this is, and of how many.
    pub number: (usize, usize),
    affinity: u32,
    /// What all others have to be told of before the next `dsb` is over.
    owed: Vec<u64>,
    /// Switched off, until another one starts it.
    pub off: bool,
}

fn name(k: u32) -> (u32, u32, u32, u32) { (k >> 11 & 7, k >> 7 & 15, k >> 3 & 15, k & 7) }

pub const TPIDR_EL0: u32 = key(3, 3, 13, 0, 2);
pub const TPIDRRO_EL0: u32 = key(3, 3, 13, 0, 3);
pub const TPIDR_EL1: u32 = key(3, 0, 13, 0, 4);
pub const SP_EL0: u32 = key(3, 0, 4, 1, 0);
pub const DAIF: u32 = key(3, 3, 4, 2, 1);
pub const NZCV: u32 = key(3, 3, 4, 2, 0);
pub const FPCR: u32 = key(3, 3, 4, 4, 0);
pub const FPSR: u32 = key(3, 3, 4, 4, 1);
pub const CNTVCT: u32 = key(3, 3, 14, 0, 2);
pub const CNTFRQ: u32 = key(3, 3, 14, 0, 0);
pub const CTR: u32 = key(3, 3, 0, 0, 1);
pub const DCZID: u32 = key(3, 3, 0, 0, 7);
pub const ELR: u32 = key(3, 0, 4, 0, 1);
pub const SPSR: u32 = key(3, 0, 4, 0, 0);
const SCTLR: u32 = key(3, 0, 1, 0, 0);
const CPACR: u32 = key(3, 0, 1, 0, 2);
pub const TTBR0: u32 = key(3, 0, 2, 0, 0);
pub const TTBR1: u32 = key(3, 0, 2, 0, 1);
const TCR: u32 = key(3, 0, 2, 0, 2);
pub const ESR: u32 = key(3, 0, 5, 2, 0);
pub const FAR: u32 = key(3, 0, 6, 0, 0);
const VBAR: u32 = key(3, 0, 12, 0, 0);
const PAR: u32 = key(3, 0, 7, 4, 0);
const MAIR: u32 = key(3, 0, 10, 2, 0);
pub const PAN: u32 = key(3, 0, 4, 2, 3);
const CURRENT_EL: u32 = key(3, 0, 4, 2, 2);
const SPSEL: u32 = key(3, 0, 4, 2, 0);
const CLIDR: u32 = key(3, 1, 0, 0, 1);
const CCSIDR: u32 = key(3, 1, 0, 0, 0);
const AIDR: u32 = key(3, 1, 0, 0, 7);
const MPIDR: u32 = key(3, 0, 0, 0, 5);
const OSLSR: u32 = key(2, 0, 1, 1, 4);
const PLAIN: [u32; 11] = [
    PAR, MAIR,
    key(3, 0, 13, 0, 1), // CONTEXTIDR
    key(3, 0, 5, 1, 0), key(3, 0, 5, 1, 1), // AFSR0, AFSR1
    key(3, 0, 10, 3, 0), // AMAIR
    key(3, 0, 14, 1, 0), // CNTKCTL
    key(3, 2, 0, 0, 0), // CSSELR
    key(2, 0, 0, 2, 2), // MDSCR
    key(3, 0, 1, 0, 1), // ACTLR
    key(3, 3, 9, 14, 0), // PMUSERENR
];
/// Counters of EL0: CNTKCTL lets it read them.
const KCTL: usize = 6;

pub const CTR_VALUE: u64 = 1 << 31 | 1 << 28 | 4 << 24 | 4 << 20 | 4 << 16 | 3 << 14 | 10;

/// Registers that describe the processor: of no known make, so that nobody works around the faults of a real one.
fn identity(k: u32) -> Option<u64> {
    if k == key(3, 0, 0, 0, 0) { return Some(0x000f_0510) }
    if k == key(3, 0, 0, 0, 6) { return Some(0) }
    Some(match k.checked_sub(key(3, 0, 0, 1, 0))? {
        // The registers of 32-bit programs, which there are not.
        0x00..=0x17 => 0,
        // PFR0: interrupts by system registers; branch predictors and page tables are safe from others (CSV2, CSV3).
        0x18 => 0x11 | 1 << 24 | 1 << 56 | 1 << 60,
        0x19..=0x1f => 0,
        // DFR0: the smallest debug unit there may be, and no counters.
        0x20 => 6 | 1 << 12 | 1 << 20,
        0x21..=0x27 => 0,
        // ISAR0: AES and PMULL, SHA-1, SHA-256, CRC32, atomics.
        0x28 => 2 << 4 | 1 << 8 | 1 << 12 | 1 << 16 | 2 << 20,
        // ISAR1: LDAPR.
        0x29 => 1 << 20,
        0x2a..=0x2f => 0,
        // MMFR0: 40 bits, address spaces of 16 bits, only pages of 4 KiB.
        0x30 => 2 | 2 << 4 | 0xf << 24,
        // MMFR1: PAN, with its forms of `at`.
        0x31 => 2 << 20,
        0x32..=0x37 => 0,
        _ => return None,
    })
}

/// What SCTLR has when a processor starts.
const SCTLR_START: u64 = 0x30d0_0980;

impl Sys {
    pub fn new(ram: Arc<Ram>, bus: Box<dyn ArmBus>) -> Sys {
        let (number, affinity, off) = (bus.number(), bus.affinity(), bus.is_off());
        Sys { number, affinity, off, owed: vec![], ram, bus, sctlr: SCTLR_START, tcr: 0, ttbr: [0; 2], vbar: 0, cpacr: 0, plain: [0; PLAIN.len()], notes: vec![], asked: true, known: Box::new([NOTHING; KNOWN]) }
    }
    pub fn fp_allowed(&self, el: u64) -> bool { let n = self.cpacr >> 20 & 3; n == 3 || n == 1 && el == 1 }
    /// EL0 may read the counter itself.
    pub fn counter_allowed(&self) -> bool { self.plain[KCTL] & 2 != 0 }
    /// Whether there are other processors.
    pub fn many(&self) -> bool { self.number.1 > 1 }
    /// The interpreter keeps the order of memory accesses that way where the guest asks for one.
    pub(crate) fn order(&self) { if self.many() { fence(SeqCst) } }
    /// Another processor says that this is not valid any more.
    fn told(&mut self, w: u64) {
        if w == ALL { self.forget(); self.notes.extend([Note::All, Note::AllCode]); return }
        let n = Note::from_word(w);
        match n { Note::Page(va, _) => self.forget_page(va), Note::All | Note::Space(_) => self.forget(), _ => {} }
        self.notes.push(n)
    }
}

/// More than one processor. What a processor knows of page tables and code is its own, so others have to ask it to forget something. They do that
/// when they come to a `dsb`, as the architecture has it.
impl Cpu {
    /// Something for the others, if `all` of them are meant.
    fn note(&mut self, n: Note, all: bool) {
        self.sys.notes.push(n);
        let w = n.word();
        // Each line of a page with new code is told.
        if all && self.sys.many() && self.sys.owed.last() != Some(&w) { self.sys.owed.push(w); self.owes = 1 }
    }
    /// A `dsb`: the others have forgotten what this one has told since the last, when this is over.
    fn settle(&mut self) {
        self.owes = 0;
        let owed = std::mem::take(&mut self.sys.owed);
        if owed.is_empty() { return }
        let (me, n) = self.sys.number;
        self.outside(|s| s.ram.crew.tell((u64::MAX >> (64 - n)) & !(1 << me), &owed))
    }
    /// Do what others have asked for.
    pub fn serve(&mut self) { if self.sys.many() { let ram = self.sys.ram.clone(); ram.crew.serve(self.sys.number.0, |w| self.sys.told(w)) } }
    /// Do this while others do not have to wait for this processor.
    pub fn outside<T>(&mut self, f: impl FnOnce(&mut Sys) -> T) -> T {
        if !self.sys.many() { return f(&mut self.sys) }
        let (ram, me) = (self.sys.ram.clone(), self.sys.number.0);
        ram.crew.leave(me);
        let r = f(&mut self.sys);
        ram.crew.enter(me, |w| self.sys.told(w));
        r
    }
    /// As after power on, with this in x0.
    pub(crate) fn begin(&mut self, pc: u64, x0: u64) {
        self.x = [0; 32];
        (self.pc, self.x[0]) = (pc, x0);
        (self.el, self.own_sp, self.sp_el0, self.sp_el1, self.daif, self.pan, self.exclusive[0]) = (1, 1, 0, 0, 0x3c0, 0, 1);
        let s = &mut self.sys;
        (s.sctlr, s.tcr, s.ttbr, s.cpacr, s.off) = (SCTLR_START, 0, [0; 2], 0, false);
        s.forget();
        s.notes.extend([Note::All, Note::AllCode, Note::Switch])
    }
}

impl Cpu {
    pub(crate) fn fp_allowed(&self) -> R { if self.sys.fp_allowed(self.el) { Ok(()) } else { Err(Trap::NoFp) } }

    fn pstate(&self) -> u64 { (self.nzcv() as u64) << 28 | self.pan | self.daif | if self.el == 0 { 0 } else { 4 | self.own_sp } }
    /// Change to a level and a stack pointer.
    fn level(&mut self, el: u64, own_sp: u64) {
        if self.el & self.own_sp != 0 { self.sp_el1 = self.x[31] } else { self.sp_el0 = self.x[31] }
        (self.el, self.own_sp) = (el, own_sp);
        self.x[31] = if el & own_sp != 0 { self.sp_el1 } else { self.sp_el0 };
    }
    /// Go to the handler of the guest's kernel. `kind`: 0 for what an instruction caused, 0x80 for an interrupt.
    fn enter(&mut self, kind: u64, back: u64) {
        (self.elr, self.spsr) = (back, self.pstate());
        self.pc = self.sys.vbar + kind + if self.el == 0 { 0x400 } else { 0x200 * self.own_sp };
        self.level(1, 1);
        self.daif = 0x3c0;
        if self.sys.sctlr >> 23 & 1 == 0 { self.pan = PAN_BIT }
        self.exclusive[0] = 1;
    }
    /// An instruction ended with a trap that the guest's kernel handles. Not for `Hvc` and `Wait`.
    pub fn raise(&mut self, t: Trap) {
        let same = |ec: u64| ec + self.el;
        let (ec, iss, far) = match t {
            Trap::Svc(n) => (0x15, n as u64, None),
            Trap::Brk(n) => (0x3c, n as u64, None),
            Trap::System(s) => (0x18, s as u64, None),
            Trap::NoFp => (7, 0x1e0_0000, None),
            Trap::Data(a, s) => (same(0x24), s as u64, Some(a)),
            Trap::Fetch(a, s) => (same(0x20), s as u64, Some(a)),
            Trap::Unaligned => (0x22, 0, Some(self.pc)),
            _ => (0, 0, None),
        };
        self.esr = ec << 26 | 1 << 25 | iss;
        if let Some(a) = far { self.far = a }
        self.enter(0, if matches!(t, Trap::Svc(_)) { self.pc + 4 } else { self.pc })
    }
    /// Accept an interrupt if it is allowed now.
    pub fn interrupt(&mut self) -> bool {
        let yes = self.waiting != 0 && self.daif & 0x80 == 0;
        if yes { self.enter(0x80, self.pc) }
        yes
    }
    pub fn exception_return(&mut self) {
        let state = self.spsr;
        self.set_nzcv((state >> 28) as u32 & 15);
        self.daif = state & 0x3c0;
        self.pan = state & PAN_BIT;
        self.level(state >> 2 & 1, state & 1);
        self.exclusive[0] = 1;
        self.pc = self.elr;
    }
    /// Look for interrupts, and take in what other threads did.
    pub fn poll(&mut self) { self.sys.asked = false; self.waiting = self.sys.bus.poll() as u64 }

    fn reg_read(&mut self, k: u32) -> Option<u64> {
        let s = &self.sys;
        Some(match k {
            TPIDR_EL0 => self.thread[0],
            TPIDRRO_EL0 => self.thread[1],
            TPIDR_EL1 => self.kernel_thread,
            SP_EL0 if self.own_sp == 1 => self.sp_el0,
            FPCR => self.fpcr as u64,
            FPSR => self.fpsr as u64,
            NZCV => (self.nzcv() as u64) << 28,
            DAIF => self.daif,
            PAN => self.pan,
            CURRENT_EL => self.el << 2,
            SPSEL => self.own_sp,
            CTR => CTR_VALUE,
            DCZID => 4,
            ELR => self.elr,
            SPSR => self.spsr,
            SCTLR => s.sctlr,
            CPACR => s.cpacr,
            TTBR0 => s.ttbr[0],
            TTBR1 => s.ttbr[1],
            TCR => s.tcr,
            ESR => self.esr,
            FAR => self.far,
            VBAR => s.vbar,
            // One level of cache is described: 32 KiB each.
            CLIDR => 1 << 27 | 1 << 24 | 1 << 21 | 3,
            CCSIDR => 127 << 13 | 3 << 3 | 2,
            AIDR => 0,
            // OSLSR: not locked. Other debug registers are zero.
            OSLSR => 8,
            MPIDR => 1 << 31 | s.affinity as u64,
            _ => if let Some(n) = PLAIN.iter().position(|p| *p == k) { s.plain[n] }
                else if let Some(v) = identity(k) { v }
                else if k >> 14 == 2 { 0 }
                else { self.sys.asked = true; return if k >> 14 == 3 { self.sys.bus.reg_read(name(k)) } else { None } },
        })
    }
    fn reg_write(&mut self, k: u32, v: u64) -> Option<()> {
        let s = &mut self.sys;
        match k {
            TPIDR_EL0 => self.thread[0] = v,
            TPIDRRO_EL0 => self.thread[1] = v,
            TPIDR_EL1 => self.kernel_thread = v,
            SP_EL0 if self.own_sp == 1 => self.sp_el0 = v,
            FPCR => self.fpcr = v as u32 & 0x7c0_0000,
            FPSR => self.fpsr = v as u32 & 0xf800_009f,
            NZCV => self.set_nzcv((v >> 28) as u32 & 15),
            DAIF => self.daif = v & 0x3c0,
            PAN => self.pan = v & PAN_BIT,
            SPSEL => self.level(1, v & 1),
            ELR => self.elr = v,
            SPSR => self.spsr = v,
            SCTLR => { s.sctlr = v; s.forget(); s.notes.push(Note::Switch) }
            CPACR => s.cpacr = v,
            TTBR0 => { s.ttbr[0] = v; s.notes.push(Note::Switch) }
            TTBR1 => { s.ttbr[1] = v; s.notes.push(Note::Switch) }
            TCR => { s.tcr = v; s.forget(); s.notes.push(Note::Switch) }
            ESR => self.esr = v,
            FAR => self.far = v,
            VBAR => s.vbar = v,
            _ => if let Some(n) = PLAIN.iter().position(|p| *p == k) { s.plain[n] = v }
                else if k >> 14 == 2 {}
                else { s.asked = true; return if k >> 14 == 3 { s.bus.reg_write(name(k), v) } else { None } },
        }
        Some(())
    }

    /// `at`: put a translation, or why there is none, into PAR.
    fn translate(&mut self, va: u64, user: bool, write: bool, pan: bool) {
        let status = match self.sys.walk(va) {
            Err(s) => Err(s),
            Ok(l) => {
                let want = if write { WRITE } else { READ };
                let bad = l.may >> if user { EL0 } else { 0 } & want == 0 || pan && self.pan != 0 && !user && l.may & READ << EL0 != 0;
                if bad { Err(15) } else { Ok(l.page) }
            }
        };
        self.sys.plain[0] = match status { Ok(p) => p | 0xff << 56 | 1 << 11 | 3 << 7, Err(s) => 1 << 11 | (s as u64) << 1 | 1 };
    }
}
pub(crate) fn exec(c: &mut Cpu, i: u32) -> R {
    let (read, op0, op1, crn, crm, op2, t) = (bit(i, 21), bits(i, 19, 2), bits(i, 16, 3), bits(i, 12, 4), bits(i, 8, 4), bits(i, 5, 3), bits(i, 0, 5));
    let el0 = c.el == 0;
    let trapped = Trap::System(op0 << 20 | op2 << 17 | op1 << 14 | crn << 10 | t << 5 | crm << 1 | read as u32);
    if bits(i, 22, 2) != 0 { return Err(Trap::Undefined) }
    match op0 {
        0 => {
            if read || t != 31 { return Err(Trap::Undefined) }
            match (crn, op1) {
                (2, 3) => if (crm, op2) == (0, 3) { return Err(Trap::Wait) },
                (3, 3) => match op2 {
                    2 => c.exclusive[0] = 1,
                    4 | 5 => { c.sys.order(); if op2 == 4 && c.owes != 0 { c.settle() } }
                    _ => {}
                },
                (4, _) => {
                    match (op1, op2) {
                        (3, 6) if !el0 => c.daif |= (crm as u64) << 6,
                        (3, 7) if !el0 => c.daif &= !((crm as u64) << 6),
                        (0, 5) if !el0 => c.level(1, crm as u64 & 1),
                        (0, 4) if !el0 => c.pan = (crm as u64 & 1) << 22,
                        _ => return Err(Trap::Undefined),
                    }
                }
                _ => return Err(Trap::Undefined),
            }
        }
        1 => {
            let v = c.r(t);
            if read { return Err(Trap::Undefined) }
            match (op1, crn, crm, op2) {
                // dc zva
                (3, 7, 4, 1) => {
                    if el0 && c.sys.sctlr >> 14 & 1 == 0 { return Err(trapped) }
                    let at = v & !63;
                    for k in 0..8 { c.store(at + 8 * k, 8, 0, false)? }
                }
                // ic ivau
                (3, 7, 5, 1) => {
                    if el0 && c.sys.sctlr >> 26 & 1 == 0 { return Err(trapped) }
                    c.find(v, Access::Read, false)?;
                    if let Ok(l) = c.sys.walk(v) { c.note(Note::Code(l.page), true) }
                }
                // Other operations on caches of data: there is nothing to do.
                (3, 7, 10..=14, 1) => if el0 && c.sys.sctlr >> 26 & 1 == 0 { return Err(trapped) },
                _ if el0 => return Err(Trap::Undefined),
                (0, 7, 1 | 5, 0) => c.note(Note::AllCode, crm == 1),
                (0, 7, 6 | 10 | 14, 1 | 2) => {}
                (0, 7, 8, 0..=3) => c.translate(v, op2 & 2 != 0, op2 & 1 != 0, false),
                (0, 7, 9, 0 | 1) => c.translate(v, false, op2 & 1 != 0, true),
                (0, 8, 1 | 3 | 7, _) => {
                    let va = crate::signed(v << 12, 56);
                    if op2 & 1 != 0 { c.sys.forget_page(va) } else { c.sys.forget() }
                    let space = (v >> 48) as u16;
                    let n = match op2 { 0 => Note::All, 2 => Note::Space(space), 1 | 5 => Note::Page(va, Some(space)), 3 | 7 => Note::Page(va, None), _ => return Err(Trap::Undefined) };
                    c.note(n, crm != 7)
                }
                _ => return Err(Trap::Undefined),
            }
        }
        _ => {
            let k = key(op0, op1, crn, crm, op2);
            if el0 {
                match k {
                    TPIDR_EL0 | NZCV | FPCR | FPSR => {}
                    TPIDRRO_EL0 | DCZID if read => {}
                    CTR if read => if c.sys.sctlr >> 15 & 1 == 0 { return Err(trapped) },
                    CNTVCT | CNTFRQ if read => if c.sys.plain[KCTL] & 3 == 0 || k == CNTVCT && !c.sys.counter_allowed() { return Err(trapped) },
                    _ => return Err(Trap::Undefined),
                }
            }
            if matches!(k, FPCR | FPSR) { c.fp_allowed()? }
            if read { let v = c.reg_read(k).ok_or(Trap::Undefined)?; c.set(t, v) }
            else { let v = c.r(t); c.reg_write(k, v).ok_or(Trap::Undefined)? }
        }
    }
    Ok(())
}
