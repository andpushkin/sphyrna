//! Segments, and the instructions that change them: those of 16-bit and 32-bit code, in a machine or in a program.
//!
//! In 64-bit code only FS and GS have a base. Nearly all 32-bit code has segments that are all of memory, which
//! `Cpu::flat` says, and then nobody has to look at them either.
use crate::interp::{load, offset, reg, store};
use crate::numbers::{base_of, limit_of};
use crate::sys::Fault;
use crate::{Cpu, VM};
use iced_x86::{Code, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::RwLock;

pub const ES: usize = 0;
pub const CS: usize = 1;
pub const SS: usize = 2;
pub const DS: usize = 3;
pub const FS: usize = 4;
pub const GS: usize = 5;

type Done = Result<(), Fault>;

/// A segment register, with what the processor keeps of the descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub sel: u16,
    /// Bits 40 to 55 of the descriptor: type, privilege, present, and the size of code and stack.
    pub rights: u16,
    pub limit: u32,
    pub base: u64,
}
impl Segment {
    pub const fn flat(sel: u16, rights: u16) -> Segment { Segment { sel, rights, limit: u32::MAX, base: 0 } }
    pub(crate) const NULL: Segment = Segment { sel: 0, rights: 0, limit: 0, base: 0 };
    /// The rights are without the part of the limit that is between them.
    pub fn of(sel: u16, d: u64) -> Segment { Segment { sel, rights: (d >> 40) as u16 & 0xf0ff, limit: limit_of(d), base: base_of(d) } }
    /// As code for 8086 sees it.
    fn real(sel: u16, rights: u16) -> Segment { Segment { sel, rights, limit: 0xffff, base: (sel as u64) << 4 } }
    /// Code is for 32 bits, and a stack uses all of ESP.
    pub fn big(&self) -> bool { self.rights >> 14 & 1 != 0 }
    fn long(&self) -> bool { self.rights >> 13 & 1 != 0 }
    pub(crate) fn there(&self) -> bool { self.rights >> 7 & 1 != 0 }
    pub fn dpl(&self) -> u8 { (self.rights >> 5 & 3) as u8 }
    /// Not a gate or the like.
    pub(crate) fn ordinary(&self) -> bool { self.rights >> 4 & 1 != 0 }
    pub(crate) fn code(&self) -> bool { self.rights >> 3 & 1 != 0 }
    /// Data: it grows down. Code: it runs with the privilege of who calls it.
    pub(crate) fn down(&self) -> bool { self.rights >> 2 & 1 != 0 }
    /// Data: it can be written. Code: it can be read.
    pub(crate) fn more(&self) -> bool { self.rights >> 1 & 1 != 0 }
    fn whole(&self) -> bool { self.base == 0 && self.limit == u32::MAX && self.there() && (self.code() || self.more() && !self.down()) }

    /// Can this be a stack with this privilege?
    pub(crate) fn is_stack(&self, cpl: u8) -> bool { self.ordinary() && !self.code() && self.more() && self.dpl() == cpl }

    pub(crate) fn allows(&self, at: u64, size: usize, write: bool) -> bool {
        let last = at + size as u64 - 1;
        let inside = if !self.code() && self.down() { at > self.limit as u64 && last <= if self.big() { 0xffff_ffff } else { 0xffff } }
            else { last <= self.limit as u64 };
        self.there() && inside && if write { !self.code() && self.more() } else { !self.code() || self.more() }
    }
}

pub(crate) fn missing(sel: u16) -> Fault { Fault { vector: 11, error: Some(sel as u32 & !3), address: 0 } }
pub(crate) fn general(sel: u16) -> Fault { Fault::general(sel as u32 & !3) }
pub(crate) fn index(r: Register) -> usize { r as usize - Register::ES as usize }

/// How another code segment is reached.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum How { Jump, Return }

/// The descriptors that a 32-bit program of Linux has made for itself, with `modify_ldt`.
pub static LOCAL: RwLock<Vec<u64>> = RwLock::new(Vec::new());
/// Code and data of a 32-bit program of Linux, and the first of the three that `set_thread_area` is for.
pub const USER_CODE: u16 = 0x23;
pub const USER_DATA: u16 = 0x2b;
pub const FIRST_TLS: usize = 12;
/// Marks the number of a descriptor as one of `LOCAL`.
pub const LOCAL_ONE: u16 = 1 << 15;

impl Cpu {
    /// A 32-bit program of Linux.
    pub fn narrow_program() -> Cpu {
        let mut c = Cpu { bits: 32, ..Cpu::default() };
        c.seg = [Segment::flat(USER_DATA, 0xc0f3); 6];
        c.seg[CS] = Segment::flat(USER_CODE, 0xc0fb);
        (c.seg[FS], c.seg[GS]) = (Segment::NULL, Segment::NULL);
        c
    }
    /// A kernel with these selectors for its code and its data, all of which is all of memory.
    pub fn kernel(code: u16, data: u16, bits: u8) -> Cpu {
        let mut c = Cpu { bits, ..Cpu::default() };
        c.seg = [Segment::flat(data, 0xc093); 6];
        c.seg[CS] = Segment::flat(code, if bits == 64 { 0xa09b } else { 0xc09b });
        c
    }
    pub fn cpl(&self) -> u8 { self.sys.as_ref().map_or(3, |s| s.cpl) }
    /// Selectors are addresses: before protected mode, and in a program for 8086.
    pub(crate) fn is_8086(&self) -> bool { self.more & VM != 0 || self.sys.as_ref().is_some_and(|s| s.cr0 & 1 == 0) }
    pub fn iopl(&self) -> u8 { (self.more >> 12 & 3) as u8 }

    /// Where a segment begins, for addresses.
    #[inline]
    pub fn base(&self, r: Register) -> u64 {
        match r { Register::FS => self.fs, Register::GS => self.gs, _ if self.flat => 0, _ => self.seg[index(r)].base }
    }
    /// Where the next instruction is, for the page tables.
    #[inline]
    pub fn code_at(&self) -> u64 { if self.flat { self.rip } else { self.seg[CS].base.wrapping_add(self.rip) & 0xffff_ffff } }

    /// After a change of the segments or of the processor's mode.
    pub fn update(&mut self) {
        let long = self.sys.as_ref().is_some_and(|s| s.long());
        self.bits = if long && self.seg[CS].long() { 64 } else if self.seg[CS].big() { 32 } else { 16 };
        // Without a base and a limit, and with nothing that must not be used.
        self.flat = self.bits == 64 || self.seg[..4].iter().all(Segment::whole) && self.seg[SS].big();
    }

    fn descriptor(&mut self, sel: u16) -> Result<u64, Fault> {
        if let Some(s) = &mut self.sys { return s.descriptor(sel, 0) }
        let k = sel as usize >> 3;
        let d = if sel & 4 != 0 { LOCAL.read().unwrap().get(k).copied().unwrap_or(0) } else {
            match k { 4 => 0x00cf_fb00_0000_ffff, 5 => 0x00cf_f300_0000_ffff, _ => k.checked_sub(FIRST_TLS).and_then(|k| self.tls.get(k)).copied().unwrap_or(0) }
        };
        if d == 0 { Err(general(sel)) } else { Ok(d) }
    }

    /// A program has changed a descriptor, and wants to see that in the registers that it is loaded in. `entry` is its number.
    pub fn descriptor_changed(&mut self, entry: u16) {
        for k in [ES, SS, DS, FS, GS] {
            let sel = self.seg[k].sel;
            if sel >> 3 | (sel & 4) << 13 == entry && self.set_segment(k, sel).is_err() && k != SS { self.put_segment(k, Segment::NULL) }
        }
    }

    /// All of them for a 32-bit program, in the order of `seg`, as the kernel finds them in a signal's frame. Those that are not allowed are empty.
    pub fn load_segments(&mut self, sel: [u16; 6]) {
        if self.seg[CS].sel != sel[CS] && self.enter(sel[CS], How::Jump).is_err() { self.seg[CS] = Segment::flat(USER_CODE, 0xc0fb) }
        if self.set_segment(SS, sel[SS]).is_err() { self.seg[SS] = Segment::flat(USER_DATA, 0xc0f3) }
        for k in [ES, DS, FS, GS] { if self.set_segment(k, sel[k]).is_err() { self.put_segment(k, Segment::NULL) } }
        self.update();
    }
    /// Load a segment register, but not CS.
    pub(crate) fn set_segment(&mut self, k: usize, sel: u16) -> Done {
        let cpl = self.cpl();
        let s = if self.more & VM != 0 { Segment::real(sel, 0xf3) }
            else if self.is_8086() { Segment { sel, base: (sel as u64) << 4, ..self.seg[k] } }
            else if sel & !3 == 0 {
                if k == SS && (self.bits != 64 || cpl == 3) { return Err(Fault::general(0)) }
                Segment { sel, ..Segment::NULL }
            } else {
                let s = Segment::of(sel, self.descriptor(sel)?);
                let rpl = (sel & 3) as u8;
                let good = if k == SS { s.is_stack(cpl) && rpl == cpl }
                    else { s.ordinary() && (!s.code() || s.more()) && (s.code() && s.down() || s.dpl() >= cpl.max(rpl)) };
                if !good { return Err(general(sel)) }
                if !s.there() { return Err(Fault { vector: if k == SS { 12 } else { 11 }, ..missing(sel) }) }
                s
            };
        self.put_segment(k, s);
        Ok(())
    }
    pub(crate) fn put_segment(&mut self, k: usize, s: Segment) {
        self.seg[k] = s;
        match k { FS => self.fs = s.base, GS => self.gs = s.base, _ => {} }
        if self.bits != 64 { self.update() }
    }

    /// Load CS. The privilege changes with a return only.
    pub(crate) fn enter(&mut self, sel: u16, how: How) -> Done {
        if self.is_8086() {
            let old = self.seg[CS];
            self.seg[CS] = if self.more & VM != 0 { Segment::real(sel, 0xfb) } else { Segment { sel, base: (sel as u64) << 4, ..old } };
            self.update();
            return Ok(());
        }
        let bad = Err(general(sel));
        if sel & !3 == 0 { return Err(Fault::general(0)) }
        let s = Segment::of(sel, self.descriptor(sel)?);
        let (cpl, rpl) = (self.cpl(), (sel & 3) as u8);
        if !s.ordinary() || !s.code() { return bad }
        let good = match (how, s.down()) {
            (How::Jump, false) => s.dpl() == cpl && rpl <= cpl,
            (How::Jump, true) => s.dpl() <= cpl,
            (How::Return, false) => rpl >= cpl && s.dpl() == rpl,
            (How::Return, true) => rpl >= cpl && s.dpl() <= rpl,
        };
        if !good { return bad }
        if !s.there() { return Err(missing(sel)) }
        let new = if how == How::Return { rpl } else { cpl };
        self.seg[CS] = Segment { sel: sel & !3 | new as u16, ..s };
        if let Some(s) = &mut self.sys { s.cpl = new }
        self.update();
        Ok(())
    }
    /// After a return to a level with less privilege, segments of the old one are not left behind.
    pub(crate) fn leave_segments(&mut self) {
        let cpl = self.cpl();
        for k in [ES, DS, FS, GS] {
            let s = self.seg[k];
            if s.there() && s.dpl() < cpl && !(s.code() && s.down()) { self.put_segment(k, Segment::NULL) }
        }
    }

    /// The bits of RSP that count as the stack's address in this code.
    pub(crate) fn stack_mask(&self, i: &Instruction) -> u64 {
        if !crate::narrow(i) { u64::MAX } else if self.seg[SS].big() { 0xffff_ffff } else { 0xffff }
    }
    /// Move the stack pointer, of which only some bits may count.
    pub(crate) fn set_sp(&mut self, i: &Instruction, v: u64) {
        let m = self.stack_mask(i);
        self.gpr[4] = if m == 0xffff { self.gpr[4] & !m | v & m } else { v & m }
    }
    /// The address of something on the stack.
    pub(crate) fn stack_at(&self, i: &Instruction, v: u64) -> u64 {
        if !crate::narrow(i) { v } else { (v & self.stack_mask(i)).wrapping_add(self.base(Register::SS)) & 0xffff_ffff }
    }

    /// May this be touched, as far as segments say? `at` is the address in the segment.
    pub(crate) fn inside(&self, r: Register, at: u64, size: usize, write: bool) -> Done {
        if self.flat || size == 0 { return Ok(()) }
        let k = index(r);
        if self.seg[k].allows(at, size, write) { Ok(()) } else { Err(Fault { vector: if k == SS { 12 } else { 13 }, error: Some(0), address: 0 }) }
    }
    /// Ask for memory. A program has no answer but the fault itself.
    fn probe(&mut self, a: u64, size: usize, write: bool) -> Done { self.sys.as_mut().map_or(Ok(()), |s| s.probe(a, size, write)) }
    /// `inside` and `probe` for so much of the stack above this address.
    pub(crate) fn probe_stack(&mut self, i: &Instruction, sp: u64, size: usize, write: bool) -> Done {
        self.inside(Register::SS, sp & self.stack_mask(i), size, write)?;
        self.probe(self.stack_at(i, sp), size, write)
    }
    fn pushes(&mut self, i: &Instruction, size: usize, v: &[u64]) -> Done {
        let sp = self.gpr[4].wrapping_sub((size * v.len()) as u64);
        self.probe_stack(i, sp, size * v.len(), true)?;
        for v in v { crate::interp::push(self, i, size, *v) }
        Ok(())
    }
}

/// For an instruction of 16-bit or 32-bit code: may it touch the memory it wants? Nothing has changed yet.
pub(crate) fn probe(c: &mut Cpu, i: &Instruction) -> Done {
    use Mnemonic::*;
    let stack = i.stack_pointer_increment();
    if let Some(n) = (0..i.op_count()).find(|n| i.op_kind(*n) == OpKind::Memory) {
        let size = match i.memory_size() {
            iced_x86::MemorySize::Xsave | iced_x86::MemorySize::Xsave64 => crate::XSAVE_SIZE as usize,
            m => m.size(),
        };
        match i.mnemonic() {
            Lea | Nop | Prefetchnta | Prefetcht0 | Prefetcht1 | Prefetcht2 | Prefetchw | Prefetch | Invlpg => {}
            _ => {
                let write = writes(i, n);
                let mut at = offset(c, i);
                // `pop` counts from where the stack pointer is afterwards.
                if i.mnemonic() == Pop && matches!(i.memory_base(), Register::ESP | Register::SP) { at = at.wrapping_add(stack as u64) & 0xffff_ffff }
                // A register can name a bit far away from the operand.
                if matches!(i.mnemonic(), Bt | Bts | Btr | Btc) && i.op1_kind() == OpKind::Register {
                    let s = 64 - 8 * size;
                    let far = ((reg(c, i.op1_register()) << s) as i64 >> s) >> (8 * size).trailing_zeros();
                    at = at.wrapping_add((far * size as i64) as u64) & if i.memory_base().size() == 2 || i.memory_index().size() == 2 { 0xffff } else { 0xffff_ffff }
                }
                let r = i.memory_segment();
                c.inside(r, at, size, write)?;
                let a = at.wrapping_add(c.base(r)) & 0xffff_ffff;
                c.probe(a, size.max(1), write)?
            }
        }
    }
    let sp = c.gpr[4];
    match i.mnemonic() {
        Leave => c.probe_stack(i, c.gpr[5], crate::interp::stack_size(i), false),
        Enter => {
            let n = (i.immediate8_2nd() as usize % 32 + 1) * crate::interp::stack_size(i);
            c.probe_stack(i, sp.wrapping_sub(n as u64), n, true)?;
            // Nothing is written at the end of the new frame, but it has to be possible.
            c.probe_stack(i, sp.wrapping_sub(n as u64 + i.immediate16() as u64), 1, true)
        }
        _ if stack < 0 => c.probe_stack(i, sp.wrapping_add(stack as i64 as u64), -stack as usize, true),
        // What `ret n` lets go is not read.
        Ret => c.probe_stack(i, sp, crate::interp::stack_size(i), false),
        _ if stack > 0 => c.probe_stack(i, sp, stack as usize, false),
        _ => Ok(()),
    }
}
/// 1: reads its operand in memory, 2: writes it, by `Code`.
pub(crate) static ACCESS: [AtomicU8; 8192] = [const { AtomicU8::new(0) }; 8192];
/// Does it write this operand, which is in memory?
fn writes(i: &Instruction, n: u32) -> bool {
    let known = &ACCESS[i.code() as usize];
    let k = known.load(Relaxed);
    if k != 0 { return k == 2 }
    let w = !matches!(InstructionInfoFactory::new().info(i).op_access(n), OpAccess::None | OpAccess::NoMemAccess | OpAccess::Read | OpAccess::CondRead);
    known.store(1 + w as u8, Relaxed);
    w
}

/// How many bytes an instruction has for an offset, by its name.
fn far_size(i: &Instruction) -> Option<usize> {
    use Code::*;
    Some(match i.code() {
        Jmp_m1664 | Call_m1664 | Retfq | Retfq_imm16 | Lss_r64_m1664 | Lfs_r64_m1664 | Lgs_r64_m1664 => 8,
        Jmp_ptr1632 | Call_ptr1632 | Jmp_m1632 | Call_m1632 | Retfd | Retfd_imm16
        | Les_r32_m1632 | Lds_r32_m1632 | Lss_r32_m1632 | Lfs_r32_m1632 | Lgs_r32_m1632 => 4,
        Jmp_ptr1616 | Call_ptr1616 | Jmp_m1616 | Call_m1616 | Retfw | Retfw_imm16
        | Les_r16_m1616 | Lds_r16_m1616 | Lss_r16_m1616 | Lfs_r16_m1616 | Lgs_r16_m1616 => 2,
        _ => return None,
    })
}
/// A far pointer in memory: an offset and a selector.
fn far_pointer(c: &mut Cpu, i: &Instruction, n: usize) -> Result<(u64, u16), Fault> {
    let (at, r) = (offset(c, i), i.memory_segment());
    c.inside(r, at, n + 2, false)?;
    let a = crate::interp::address(c, i);
    c.probe(a, n + 2, false)?;
    Ok((load(c, a, n), load(c, a.wrapping_add(n as u64), 2) as u16))
}

/// Run an instruction that has to do with segments. None: it is no such instruction.
pub(crate) fn step(c: &mut Cpu, i: &Instruction) -> Option<Done> {
    use Mnemonic::*;
    Some(match i.mnemonic() {
        Jmp | Call | Retf => { let Some(n) = far_size(i) else { return None }; return Some(far(c, i, n)) }
        Les | Lds | Lss | Lfs | Lgs => far_load(c, i),
        Mov if i.op1_kind() == OpKind::Register && i.op1_register().is_segment_register() => mov_from(c, i),
        Mov if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() => mov_to(c, i),
        Push if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() =>
            { let v = c.seg[index(i.op0_register())].sel as u64; c.pushes(i, -i.stack_pointer_increment() as usize, &[v]).map(|_| c.rip = i.next_ip()) }
        Pop if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() => pop_to(c, i),
        _ => return None,
    })
}

fn far_load(c: &mut Cpu, i: &Instruction) -> Done {
    use Mnemonic::*;
    let Some(n) = far_size(i) else { return Err(Fault::UNDEFINED) };
    let (v, sel) = far_pointer(c, i, n)?;
    c.set_segment(match i.mnemonic() { Les => ES, Lds => DS, Lss => SS, Lfs => FS, _ => GS }, sel)?;
    crate::interp::set_reg(c, i.op0_register(), v);
    c.rip = i.next_ip();
    Ok(())
}
pub(crate) fn mov_from(c: &mut Cpu, i: &Instruction) -> Done {
    let v = c.seg[index(i.op1_register())].sel as u64;
    if i.op0_kind() == OpKind::Memory {
        c.inside(i.memory_segment(), offset(c, i), 2, true)?;
        let a = crate::interp::address(c, i);
        c.probe(a, 2, true)?;
        store(c, a, 2, v)
    } else { crate::interp::set_reg(c, i.op0_register(), v) }
    c.rip = i.next_ip();
    Ok(())
}
pub(crate) fn mov_to(c: &mut Cpu, i: &Instruction) -> Done {
    let k = index(i.op0_register());
    if k == CS { return Err(Fault::UNDEFINED) }
    let v = if i.op1_kind() == OpKind::Memory {
        c.inside(i.memory_segment(), offset(c, i), 2, false)?;
        let a = crate::interp::address(c, i);
        c.probe(a, 2, false)?;
        load(c, a, 2)
    } else { reg(c, i.op1_register()) };
    c.set_segment(k, v as u16)?;
    after_stack(c, k);
    c.rip = i.next_ip();
    Ok(())
}
fn pop_to(c: &mut Cpu, i: &Instruction) -> Done {
    let (k, n) = (index(i.op0_register()), i.stack_pointer_increment() as usize);
    c.probe_stack(i, c.gpr[4], n, false)?;
    let v = load(c, c.stack_at(i, c.gpr[4]), 2);
    // The stack that it came from is the one that the stack pointer belongs to.
    let sp = c.gpr[4];
    c.set_sp(i, sp.wrapping_add(n as u64));
    if let Err(e) = c.set_segment(k, v as u16) { c.gpr[4] = sp; return Err(e) }
    after_stack(c, k);
    c.rip = i.next_ip();
    Ok(())
}
/// Nothing comes between a new stack segment and the new stack pointer.
fn after_stack(c: &mut Cpu, k: usize) { if let (SS, true, Some(s)) = (k, c.bits != 64, &mut c.sys) { s.shadow = true } }

/// Jumps, calls and returns to another segment. `n` bytes are for the offset, and for everything on the stack.
fn far(c: &mut Cpu, i: &Instruction, n: usize) -> Done {
    use Mnemonic::*;
    if i.mnemonic() == Retf {
        let sp = c.gpr[4];
        let more = if i.op_count() == 1 { i.immediate(0) } else { 0 };
        c.probe_stack(i, sp, 2 * n, false)?;
        let at = |k: u64| sp.wrapping_add(k);
        let (to, sel) = (load(c, c.stack_at(i, at(0)), n), load(c, c.stack_at(i, at(n as u64)), n) as u16);
        let rest = 2 * n as u64 + more;
        if c.is_8086() || (sel & 3) as u8 <= c.cpl() {
            c.enter(sel, How::Return)?;
            c.set_sp(i, at(rest));
        } else {
            c.probe_stack(i, at(rest), 2 * n, false)?;
            let (new, ss) = (load(c, c.stack_at(i, at(rest)), n), load(c, c.stack_at(i, at(rest + n as u64)), n) as u16);
            let old = (c.seg, c.cpl());
            c.enter(sel, How::Return)?;
            if let Err(e) = c.return_stack(ss) { c.seg = old.0; if let Some(s) = &mut c.sys { s.cpl = old.1 } c.update(); return Err(e) }
            c.gpr[4] = if c.bits != 64 && !c.seg[SS].big() { c.gpr[4] & !0xffff | new.wrapping_add(more) & 0xffff } else { new.wrapping_add(more) };
            c.leave_segments();
        }
        c.rip = to;
        c.settle();
        return Ok(());
    }
    let (to, sel) = match i.op0_kind() {
        OpKind::Memory => far_pointer(c, i, n)?,
        _ => (if n == 2 { i.far_branch16() as u64 } else { i.far_branch32() as u64 }, i.far_branch_selector()),
    };
    if !c.is_8086() && sel & !3 != 0 && c.sys.is_some() {
        // A task or a gate to one, in which nothing of this instruction counts but the selector.
        let d = c.descriptor(sel)?;
        if d >> 44 & 1 == 0 { return c.far_system(i, sel, d) }
    }
    let back = c.seg[CS].sel;
    if i.mnemonic() == Call {
        // First all that can go wrong with the stack, then the segment.
        c.probe_stack(i, c.gpr[4].wrapping_sub(2 * n as u64), 2 * n, true)?;
        c.enter(sel, How::Jump)?;
        crate::interp::push(c, i, n, back as u64);
        crate::interp::push(c, i, n, i.next_ip());
    } else { c.enter(sel, How::Jump)? }
    c.rip = to;
    c.settle();
    Ok(())
}
impl Cpu {
    /// The stack that a return to less privilege finds.
    pub(crate) fn return_stack(&mut self, ss: u16) -> Done {
        // 64-bit code needs none.
        if self.bits == 64 && ss & !3 == 0 && self.cpl() != 3 { self.seg[SS] = Segment { sel: ss, ..Segment::NULL }; return Ok(()) }
        self.set_segment(SS, ss)
    }
}
