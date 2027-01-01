//! Exceptions, returns and tasks as processors had them before 64 bits: for 32-bit and 16-bit kernels, for what runs before
//! protected mode, and for programs for 8086.
use super::{Fault, Table};
use crate::segments::{general, missing, How, Segment, CS, DS, ES, FS, GS, SS};
use crate::{Cpu, MORE, VM};
use iced_x86::{Instruction, Mnemonic};

type Done = Result<(), Fault>;

const TF: u64 = 1 << 8;
const IF: u64 = 1 << 9;
const IOPL: u64 = 3 << 12;
const NT: u64 = 1 << 14;
const RF: u64 = 1 << 16;
const AC: u64 = 1 << 18;

fn bad_task(sel: u16) -> Fault { Fault { vector: 10, error: Some(sel as u32 & !3), address: 0 } }

/// Why another task begins.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Switch { Jump, Call, Return }

/// A stack that is being filled, and its privilege.
struct Stack { seg: Segment, sp: u64, cpl: u8 }
impl Stack {
    fn mask(&self) -> u64 { if self.seg.big() { 0xffff_ffff } else { 0xffff } }
    /// The address of something, if the segment has it.
    fn at(&self, sp: u64, size: usize, write: bool) -> Result<u64, Fault> {
        let at = sp & self.mask();
        if !self.seg.allows(at, size, write) { return Err(Fault { vector: 12, error: Some(0), address: 0 }) }
        Ok(self.seg.base.wrapping_add(at) & 0xffff_ffff)
    }
    fn push(&mut self, c: &mut Cpu, size: usize, v: u64) -> Done {
        let sp = self.sp.wrapping_sub(size as u64);
        let a = self.at(sp, size, true)?;
        c.machine().write_at(self.cpl, a, size, v)?;
        self.sp = sp;
        Ok(())
    }
    /// The stack pointer as it has to be in RSP. Some bits do not take part.
    fn pointer(&self, old: u64) -> u64 { let m = self.mask(); if m == 0xffff { old & 0xffff_0000 | self.sp & m } else { self.sp & m } }
}

impl Cpu {
    fn stack(&self) -> Stack { Stack { seg: self.seg[SS], sp: self.gpr[4], cpl: self.cpl() } }
    /// What is at this distance from the top of the stack.
    fn above(&mut self, distance: u64, size: usize) -> Result<u64, Fault> {
        let k = self.stack();
        let a = k.at(k.sp.wrapping_add(distance), size, false)?;
        match &mut self.sys {
            Some(s) => s.read_as(a, size),
            None => Ok(crate::interp::load(self, a, size)),
        }
    }

    /// Where the kernel's stack for this privilege is.
    fn inner_stack(&mut self, cpl: u8) -> Result<Stack, Fault> {
        let s = self.machine();
        let (t, k) = (s.tss.base, cpl as u64);
        let (sp, ss) = if s.tss_wide { (s.read_at(t + 4 + 8 * k, 4)?, s.read_at(t + 8 + 8 * k, 2)?) } else { (s.read_at(t + 2 + 4 * k, 2)?, s.read_at(t + 4 + 4 * k, 2)?) };
        let ss = ss as u16;
        if ss & !3 == 0 { return Err(bad_task(ss)) }
        let seg = Segment::of(ss, s.descriptor(ss, 0).map_err(|_| bad_task(ss))?);
        if !seg.is_stack(cpl) || ss as u8 & 3 != cpl { return Err(bad_task(ss)) }
        if !seg.there() { return Err(Fault { vector: 12, ..missing(ss) }) }
        Ok(Stack { seg, sp, cpl })
    }

    pub(super) fn deliver_old(&mut self, f: Fault, soft: bool) -> Done {
        let (flags, v) = (self.rflags(), f.vector as u64);
        let (was, vm) = (self.cpl(), self.more & VM != 0);
        let (old_cs, old_ss, rip, sp) = (self.seg[CS].sel as u64, self.seg[SS].sel as u64, self.rip, self.gpr[4]);
        let s = self.machine();
        let bad = Fault::general(v as u32 * 8 + 2);
        if s.cr0 & 1 == 0 {
            if v * 4 + 3 > s.idt.limit as u64 { return Err(Fault::general(0)) }
            let to = s.read_at(s.idt.base + v * 4, 4)?;
            let mut k = self.stack();
            for v in [flags, old_cs, rip] { k.push(self, 2, v)? }
            self.gpr[4] = k.pointer(sp);
            self.enter((to >> 16) as u16, How::Jump)?;
            self.rip = to & 0xffff;
            self.iflag = 0;
            self.more &= !(TF | AC | RF);
            self.awake();
            return Ok(());
        }
        if v * 8 + 7 > s.idt.limit as u64 { return Err(bad) }
        let g = s.read_at(s.idt.base.wrapping_add(v * 8) & 0xffff_ffff, 8)?;
        let (kind, sel) = (g >> 40 & 31, (g >> 16) as u16);
        if !matches!(kind, 5 | 6 | 7 | 14 | 15) || soft && ((g >> 45 & 3) as u8) < was { return Err(bad) }
        if g >> 47 & 1 == 0 { return Err(Fault { vector: 11, ..bad }) }
        if f.vector == 14 { s.cr2 = f.address }
        if kind == 5 { return self.switch_task(sel, Switch::Call, f.error, rip) }
        if sel & !3 == 0 { return Err(Fault::general(0)) }
        let size = if kind & 8 != 0 { 4 } else { 2 };
        let code = Segment::of(sel, s.descriptor(sel, 0)?);
        if !code.ordinary() || !code.code() || code.dpl() > was { return Err(general(sel)) }
        if !code.there() { return Err(missing(sel)) }
        let new = if code.down() { was } else { code.dpl() };
        if vm && new != 0 { return Err(general(sel)) }
        let inner = new < was;
        let mut k = if inner { self.inner_stack(new)? } else { self.stack() };
        if vm { for n in [GS, FS, DS, ES] { let v = self.seg[n].sel as u64; k.push(self, size, v)? } }
        if inner { for v in [old_ss, sp] { k.push(self, size, v)? } }
        for v in [flags, old_cs, rip].into_iter().chain(f.error.map(u64::from)) { k.push(self, size, v)? }

        self.more &= !(TF | NT | RF | VM);
        self.machine().cpl = new;
        if vm { for n in [GS, FS, DS, ES] { self.put_segment(n, Segment::NULL) } }
        self.gpr[4] = k.pointer(sp);
        self.seg[SS] = k.seg;
        self.seg[CS] = Segment { sel: sel & !3 | new as u16, ..code };
        self.update();
        self.rip = g & 0xffff | if size == 4 { g >> 32 & 0xffff_0000 } else { 0 };
        if kind & 1 == 0 { self.iflag = 0 }
        self.awake();
        self.settle();
        Ok(())
    }
    fn awake(&mut self) { let s = self.machine(); (s.halted, s.shadow) = (false, false) }

    /// `iret` of code that is not for 64 bits, also in a program without a machine. There are `size` bytes for each value.
    pub(crate) fn iret_old(&mut self, size: usize, next: u64) -> Done {
        let (vm, was, n, sp) = (self.more & VM != 0, self.cpl(), size as u64, self.gpr[4]);
        let low = if size == 2 { 0xffff } else { 0xffff_ffff };
        if vm && self.iopl() != 3 { return Err(Fault::general(0)) }
        if let Some(s) = &mut self.sys { s.in_nmi = false }
        if !self.is_8086() && self.more & NT != 0 && self.sys.as_ref().is_some_and(|s| !s.long()) {
            let s = self.machine();
            let back = s.read_at(s.tss.base, 2)? as u16;
            return self.switch_task(back, Switch::Return, None, next);
        }
        let (rip, cs, flags) = (self.above(0, size)?, self.above(n, size)? as u16, self.above(2 * n, size)?);
        let mut may = MORE & !IOPL;
        if was <= self.iopl() { may |= IF }
        if was == 0 { may |= IOPL | IF }
        let mut k = self.stack();
        if flags & VM != 0 && was == 0 && size == 4 && !self.is_8086() {
            let mut v = [0; 6];
            for (j, v) in v.iter_mut().enumerate() { *v = self.above((3 + j as u64) * n, 4)? }
            self.machine().cpl = 3;
            self.set_all_flags(flags, may);
            self.more |= VM;
            self.enter(cs, How::Return)?;
            for (j, n) in [SS, ES, DS, FS, GS].into_iter().enumerate() { self.set_segment(n, v[j + 1] as u16)? }
            (self.gpr[4], self.rip) = (v[0], rip & 0xffff);
            self.settle();
            return Ok(());
        }
        if self.is_8086() || (cs & 3) as u8 == was {
            self.enter(cs, How::Return)?;
            k.sp = sp.wrapping_add(3 * n);
            self.gpr[4] = k.pointer(sp);
        } else {
            let (new, ss) = (self.above(3 * n, size)?, self.above(4 * n, size)? as u16);
            let old = self.seg;
            self.enter(cs, How::Return)?;
            if let Err(e) = self.return_stack(ss) {
                self.seg = old;
                self.machine().cpl = was;
                self.update();
                return Err(e);
            }
            self.gpr[4] = if self.bits == 64 || self.seg[SS].big() { new } else { sp & 0xffff_0000 | new & 0xffff };
            self.leave_segments();
        }
        self.set_all_flags(self.rflags() & !low | flags & low, may & low);
        self.rip = rip;
        self.settle();
        Ok(())
    }

    /// A jump or call to a descriptor that is no segment: a task, or a gate.
    pub(crate) fn far_system(&mut self, i: &Instruction, sel: u16, d: u64) -> Done {
        let call = i.mnemonic() == Mnemonic::Call;
        let how = if call { Switch::Call } else { Switch::Jump };
        let (kind, cpl) = (d >> 40 & 15, self.cpl());
        if ((d >> 45 & 3) as u8) < cpl.max((sel & 3) as u8) || self.machine().long() { return Err(general(sel)) }
        if d >> 47 & 1 == 0 { return Err(missing(sel)) }
        match kind {
            1 | 3 | 9 | 11 => self.switch_task(sel, how, None, i.next_ip()),
            5 => self.switch_task((d >> 16) as u16, how, None, i.next_ip()),
            4 | 12 => {
                let (to, size) = ((d >> 16) as u16, if kind == 12 { 4 } else { 2 });
                if to & !3 == 0 { return Err(Fault::general(0)) }
                let code = Segment::of(to, self.machine().descriptor(to, 0)?);
                if !code.ordinary() || !code.code() || code.dpl() > cpl { return Err(general(to)) }
                if !code.there() { return Err(missing(to)) }
                let (old_cs, old_ss, sp) = (self.seg[CS].sel as u64, self.seg[SS].sel as u64, self.gpr[4]);
                let mut new = cpl;
                if call && !code.down() && code.dpl() < cpl {
                    new = code.dpl();
                    let count = d >> 32 & 31;
                    let mut all = vec![old_ss, sp];
                    for k in (0..count).rev() { all.push(self.above(k * size as u64, size)?) }
                    let mut k = self.inner_stack(new)?;
                    for v in all.into_iter().chain([old_cs, i.next_ip()]) { k.push(self, size, v)? }
                    self.gpr[4] = k.pointer(sp);
                    self.seg[SS] = k.seg;
                } else {
                    if !code.down() && code.dpl() != cpl { return Err(general(to)) }
                    if call {
                        let mut k = self.stack();
                        for v in [old_cs, i.next_ip()] { k.push(self, size, v)? }
                        self.gpr[4] = k.pointer(sp);
                    }
                }
                self.machine().cpl = new;
                self.seg[CS] = Segment { sel: to & !3 | new as u16, ..code };
                self.update();
                self.rip = d & 0xffff | if size == 4 { d >> 32 & 0xffff_0000 } else { 0 };
                self.settle();
                Ok(())
            }
            _ => Err(general(sel)),
        }
    }

    /// Put away everything of one task, and take out everything of another.
    /// The old one goes on at `next`.
    fn switch_task(&mut self, sel: u16, why: Switch, error: Option<u32>, next: u64) -> Done {
        let (flags, old) = (self.rflags(), self.seg);
        let s = self.machine();
        if sel & 4 != 0 || sel & !3 == 0 { return Err(bad_task(sel)) }
        let d = s.descriptor(sel, 0)?;
        // A task has 32 or 16 bits, and is busy or not.
        let (kind, wide) = (d >> 40 & 31, d >> 43 & 1 != 0);
        if kind & !8 != if why == Switch::Return { 3 } else { 1 } { return Err(if why == Switch::Return { bad_task(sel) } else { general(sel) }) }
        if d >> 47 & 1 == 0 { return Err(missing(sel)) }
        let t = Segment::of(sel, d);
        let size = |wide| if wide { 0x68 } else { 0x2c };
        if (t.limit as usize) < size(wide) - 1 { return Err(bad_task(sel)) }
        let (from, to, was, was_wide) = (s.tss.base, t.base, s.tss_sel, s.tss_wide);
        s.probe_at(0, from, size(was_wide), true)?;
        s.probe_at(0, to, size(wide), true)?;

        let keep = if why == Switch::Return { flags & !NT } else { flags };
        let gpr = self.gpr;
        let s = self.machine();
        let (at, n, segments, step) = if was_wide { (0x20, 4, 0x48, 4) } else { (0x0e, 2, 0x22, 2) };
        for (k, v) in [next, keep].into_iter().chain(gpr[..8].iter().copied()).enumerate() { s.write_at(0, from + at + n * k as u64, n as usize, v)? }
        for (k, g) in old.iter().take(if was_wide { 6 } else { 4 }).enumerate() { s.write_at(0, from + segments + step * k as u64, 2, g.sel as u64)? }
        // Which tasks are busy is in their descriptors.
        if why != Switch::Call { let d = s.descriptor(was, 0)?; s.write_at(0, s.gdt.base + (was & !7) as u64, 8, d & !(1 << 41))? }
        if why != Switch::Return { s.write_at(0, s.gdt.base + (sel & !7) as u64, 8, d | 1 << 41)? }
        if why == Switch::Call { s.write_at(0, to, 2, was as u64)? }
        // As a task of 32 bits has it, from CR3 on.
        let mut word = [0; 26];
        if wide { for (k, w) in word.iter_mut().enumerate().skip(7) { *w = s.read_at(to + 4 * k as u64, 4)? } } else {
            for k in 0..14 { word[8 + k] = s.read_at(to + 0x0e + 2 * k as u64, 2)? | if matches!(k, 2..10) { 0xffff_0000 } else { 0 } }
            word[24] = s.read_at(to + 0x2a, 2)?;
        }

        s.tss = Table { base: to, limit: t.limit };
        (s.tss_sel, s.tss_wide) = (sel, wide);
        s.cr0 |= 8;
        if wide && s.cr0 >> 31 & 1 != 0 && word[7] != s.cr3 { s.set_cr3(word[7]) }
        let flags = word[9] | if why == Switch::Call { NT } else { 0 };
        self.set_all_flags(flags, MORE | IF);
        self.more = self.more & !VM | flags & VM;
        self.rip = word[8];
        self.gpr[..8].copy_from_slice(&word[10..18]);
        let selectors: [u16; 6] = std::array::from_fn(|k| word[18 + k] as u16);
        for (k, sel) in selectors.iter().enumerate() { self.seg[k] = Segment { sel: *sel, ..Segment::NULL } }
        let ldt = word[24] as u16;
        // From here on everything that goes wrong does so in the new task.
        let wrong = |f: Fault| Fault { vector: if f.vector == 13 { 10 } else { f.vector }, ..f };
        self.machine().cpl = 0;
        self.set_ldt(ldt).map_err(wrong)?;
        let cpl = if flags & VM != 0 { 3 } else { (selectors[CS] & 3) as u8 };
        self.machine().cpl = cpl;
        self.enter(selectors[CS], How::Return).map_err(wrong)?;
        for k in [SS, ES, DS, FS, GS] { self.set_segment(k, selectors[k]).map_err(wrong)? }
        self.awake();
        self.settle();
        if let Some(e) = error { let (sp, mut k) = (self.gpr[4], self.stack()); k.push(self, if wide { 4 } else { 2 }, e as u64)?; self.gpr[4] = k.pointer(sp) }
        Ok(())
    }

    pub(super) fn set_ldt(&mut self, sel: u16) -> Done {
        let s = self.machine();
        let t = s.table(sel)?;
        (s.ldt, s.ldt_sel) = (t, sel);
        Ok(())
    }
}
