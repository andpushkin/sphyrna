//! One instruction in a whole machine: those that only a kernel uses, and for all others the
//! question whether they may touch the memory they want, asked before they change anything.
use super::{Fault, Sys, Table};
use crate::interp::{address, narrow, reg, set_reg, string_at, string_kind, string_mask, string_one};
use crate::numbers::limit_of;
use crate::segments::{self, Segment, ACCESS, CS, SS};
use crate::{Cpu, Trap, VM};
use iced_x86::{Code, Instruction, InstructionInfoOptions, MemorySize, Mnemonic, OpAccess, OpKind, Register};
use sphyrna_mem::clock;
use std::sync::atomic::Ordering::Relaxed;

type Done = Result<(), Fault>;

/// Processor features as a machine offers them: those for programs, and those for kernels.
/// `number`: which processor asks, and of how many.
pub fn cpuid(leaf: u32, sub: u32, number: (usize, usize)) -> [u32; 4] {
    let (me, of) = (number.0 as u32, number.1 as u32);
    // How many bits of the number of a processor tell those of one chip apart.
    let bits = of.next_power_of_two().trailing_zeros();
    let mut r = crate::cpuid(leaf, sub);
    match leaf {
        0 => r[0] = 0x16,
        1 => {
            // PCID, TSC deadline timer, running in a virtual machine.
            r[2] |= 1 << 17 | 1 << 24 | 1 << 31;
            // PSE, MSR, PAE, APIC, SYSENTER, PGE, PAT, CLFLUSH.
            r[3] |= 1 << 3 | 1 << 5 | 1 << 6 | 1 << 9 | 1 << 11 | 1 << 13 | 1 << 16 | 1 << 19;
            r[1] = r[1] & 0xffff | me << 24;
            // There are several in one chip.
            if of > 1 { r[1] |= 1 << (16 + bits); r[3] |= 1 << 28 }
        }
        // The APIC timer runs in all sleep states.
        6 => r = [4, 0, 0, 0],
        // FSGSBASE, TSC_ADJUST, INVPCID; it is said in a register that known leaks are absent.
        7 if sub == 0 => { r[1] |= 1 | 1 << 1 | 1 << 10; r[3] |= 1 << 29 }
        0xb => r = match sub { 0 => [0, 1, 0x100, me], 1 => [bits, of, 0x201, me], _ => [0, 0, sub, me] },
        0x15 => r = [clock::RATIO.1, clock::RATIO.0, clock::host_hz() as u32, 0],
        0x16 => { let m = (clock::hz() / 1_000_000) as u32; r = [m, m, 100, 0] }
        0x4000_0000 => r = [0x4000_0000, u32::from_le_bytes(*b"sphy"), u32::from_le_bytes(*b"rnas"), u32::from_le_bytes(*b"phyr")],
        // Pages of 1 GiB, RDTSCP.
        0x8000_0001 => r[3] |= 1 << 26 | 1 << 27,
        0x8000_0007 => r = [0, 0, 0, 1 << 8],
        0x8000_0008 => r = [0x3027, 0, 0, 0],
        _ => {}
    }
    r
}

fn read_msr(c: &mut Cpu, n: u32) -> Option<u64> {
    let (fs, gs, kernel_gs) = (c.fs, c.gs, c.kernel_gs);
    let s = c.machine();
    Some(match n {
        0x10 => s.tsc(),
        0x174..=0x176 => s.sysenter[n as usize - 0x174],
        0x1a0 => s.misc_enable,
        0x277 => s.pat,
        0xc000_0080 => s.efer,
        0xc000_0081 => s.star,
        0xc000_0082 => s.lstar,
        0xc000_0083 => s.cstar,
        0xc000_0084 => s.sfmask,
        0xc000_0100 => fs,
        0xc000_0101 => gs,
        0xc000_0102 => kernel_gs,
        0xc000_0103 => s.tsc_aux,
        // None of the leaks between programs that newer processors list here.
        0x10a => 1 | 1 << 3 | 1 << 4 | 1 << 5 | 1 << 6 | 1 << 8 | 1 << 13 | 1 << 14 | 1 << 15 | 1 << 17,
        // The version of the microcode, the platform, and debugging aids: nothing there.
        0x17 | 0x8b | 0x1d9 | 0xce | 0x140 | 0x34 => 0,
        // Locked, with nothing turned on.
        0x3a => 1,
        0x3b => s.tsc_adjust,
        _ => return s.bus.get_mut().msr_read(n),
    })
}
fn write_msr(c: &mut Cpu, n: u32, v: u64) -> Option<()> {
    match n { 0xc000_0100 => c.fs = v, 0xc000_0101 => c.gs = v, 0xc000_0102 => c.kernel_gs = v, _ => {
        let s = c.machine();
        match n {
            0x10 => { let old = s.tsc_ahead; s.tsc_ahead = v.wrapping_sub(clock::now()); s.tsc_adjust = s.tsc_adjust.wrapping_add(s.tsc_ahead.wrapping_sub(old)) }
            0x3b => { s.tsc_ahead = s.tsc_ahead.wrapping_add(v.wrapping_sub(s.tsc_adjust)); s.tsc_adjust = v }
            0x174..=0x176 => s.sysenter[n as usize - 0x174] = v,
            0x1a0 => s.misc_enable = v,
            0x277 => s.pat = v,
            0xc000_0080 => { let old = s.efer; if s.long() && v & 1 << 8 == 0 { return None } s.efer = v & 0x901 | s.efer & 0x400; if (old ^ v) & 1 << 11 != 0 { s.flush_all() } }
            0xc000_0081 => s.star = v,
            0xc000_0082 => s.lstar = v,
            0xc000_0083 => s.cstar = v,
            0xc000_0084 => s.sfmask = v,
            0xc000_0103 => s.tsc_aux = v,
            0x8b | 0x79 | 0x1d9 | 0x140 => {}
            // The bus has a clock that nobody can set.
            0x6e0 if v != 0 => { let at = v.wrapping_sub(s.tsc_ahead); return s.bus.get_mut().msr_write(n, at) }
            _ => { s.touched.set(true); return s.bus.get_mut().msr_write(n, v) }
        }
    } }
    Some(())
}

const UNDEFINED: Done = Err(Fault::UNDEFINED);
const GENERAL: Done = Err(Fault::general(0));

impl Cpu {
    /// Code and stack as the fast ways into a kernel and out of it set them: all of memory, whatever the descriptors say.
    fn fixed(&mut self, cs: u16, ss: u16, bits: u8, cpl: u8) {
        let level = (cpl as u16) << 5;
        self.seg[CS] = Segment::flat(cs & !3 | cpl as u16, if bits == 64 { 0xa09b } else { 0xc09b } | level);
        self.seg[SS] = Segment::flat(ss & !3 | cpl as u16, 0xc093 | level);
        self.machine().cpl = cpl;
        if bits == 64 { (self.bits, self.flat) = (64, true) } else { self.update() }
    }
}

/// What 64-bit programs never do. It is apart to keep `step` short, which is half of a system call.
#[cold]
#[inline(never)]
fn rare(c: &mut Cpu, i: &Instruction) -> Done {
    use Mnemonic::*;
    match i.mnemonic() {
        // What the instruction that programs use instead of an interrupt leaves to the kernel: where to go back to.
        Sysenter => {
            let s = c.machine();
            let [cs, sp, to] = s.sysenter;
            if cs & !3 == 0 || s.cr0 & 1 == 0 { return GENERAL }
            let bits = if s.long() { 64 } else { 32 };
            c.fixed(cs as u16, cs as u16 + 8, bits, 0);
            c.iflag = 0;
            c.more &= !VM;
            (c.gpr[4], c.rip) = (sp, to);
            c.settle();
        }
        // For a 64-bit or a 32-bit program. The flags are not touched, and the kernel has prepared them.
        Sysexit | Sysexitq => {
            let wide = i.mnemonic() == Sysexitq;
            let (to, sp) = (c.gpr[2], c.gpr[1]);
            let s = c.machine();
            let base = s.sysenter[0] as u16 & !3;
            if base == 0 { return GENERAL }
            let cs = base + if wide { 32 } else { 16 };
            c.fixed(cs, cs + 8, if wide { 64 } else { 32 }, 3);
            (c.rip, c.gpr[4]) = (to, sp);
            c.settle();
        }
        _ => return UNDEFINED,
    }
    Ok(())
}

/// Run one instruction, decoded at `c.rip`. On a fault nothing has changed but `rep` counters.
pub fn step(c: &mut Cpu, i: &Instruction) -> Done {
    use Mnemonic::*;
    let next = i.next_ip();
    let cpl = c.machine().cpl;
    if let Some(r) = string(c, i) { return r }
    if narrow(i) { if let Some(r) = older(c, i) { return r } }
    match i.mnemonic() {
        Syscall => {
            let flags = c.rflags();
            let wide = c.bits == 64;
            let s = c.machine();
            if s.efer & 1 == 0 || !s.long() { return UNDEFINED }
            let (to, mask, star) = (if wide { s.lstar } else { s.cstar }, s.sfmask, s.star);
            let cs = (star >> 32) as u16 & !3;
            c.fixed(cs, cs + 8, 64, 0);
            c.gpr[1] = next;
            c.gpr[11] = flags;
            c.set_all_flags(flags & !mask, u64::MAX);
            c.rip = to;
            return Ok(());
        }
        Rdtsc | Rdtscp => {
            let (t, aux) = { let s = c.machine(); (s.tsc(), s.tsc_aux) };
            (c.gpr[0], c.gpr[2]) = (t & 0xffff_ffff, t >> 32);
            if i.mnemonic() == Rdtscp { c.gpr[1] = aux & 0xffff_ffff }
        }
        Cpuid => {
            let number = (c.machine().number, c.machine().of);
            let r = cpuid(c.gpr[0] as u32, c.gpr[1] as u32, number);
            for (g, v) in [0, 3, 1, 2].into_iter().zip(r) { c.gpr[g] = v as u64 }
        }
        Pushfq | Pushfd | Pushf => { probe(c, i)?; let f = c.rflags() & !(1 << 16 | VM); crate::interp::push(c, i, -i.stack_pointer_increment() as usize, f) }
        Popfq | Popfd | Popf => {
            probe(c, i)?;
            let n = i.stack_pointer_increment() as usize;
            let f = crate::interp::pop(c, i, n);
            let may = crate::MORE & !(3 << 12 | 1 << 16) | if cpl <= c.iopl() { 1 << 9 } else { 0 } | if cpl == 0 { 3 << 12 } else { 0 };
            c.set_all_flags(f, if n == 2 { may & 0xffff } else { may })
        }
        Int3 => { c.rip = next; return Err(Fault::BREAKPOINT) }
        Int => {
            c.rip = next;
            let f = Fault { vector: i.immediate(0) as u8, error: None, address: 0 };
            return c.deliver(f, true).inspect_err(|_| c.rip = i.ip());
        }
        Rdfsbase => { let v = c.fs; set_reg(c, i.op0_register(), v) }
        Rdgsbase => { let v = c.gs; set_reg(c, i.op0_register(), v) }
        Wrfsbase => c.fs = reg(c, i.op0_register()),
        Wrgsbase => c.gs = reg(c, i.op0_register()),
        Mov if matches!(i.code(), Code::Mov_rm16_Sreg | Code::Mov_r32m16_Sreg | Code::Mov_r64m16_Sreg) => return segments::mov_from(c, i),
        Mov if matches!(i.code(), Code::Mov_Sreg_rm16 | Code::Mov_Sreg_r32m16 | Code::Mov_Sreg_r64m16) => return segments::mov_to(c, i),
        Push | Pop if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() => return segments::step(c, i).unwrap_or(UNDEFINED),
        Retf | Lss | Lfs | Lgs => return segments::step(c, i).unwrap_or(UNDEFINED),
        Lsl | Lar | Verr | Verw => {
            probe(c, i)?;
            let n = i.op_count() - 1;
            let sel = if i.op_kind(n) == OpKind::Memory { let a = address(c, i); crate::interp::load(c, a, 2) } else { reg(c, i.op_register(n)) } as u16;
            let d = if sel & !3 == 0 { None } else { c.machine().descriptor(sel, 0).ok() };
            let long = c.machine().long();
            let d = d.filter(|d| {
                let (s, kind) = (Segment::of(sel, *d), *d >> 40 & 15);
                let known = match i.mnemonic() {
                    Verr => s.ordinary() && (!s.code() || s.more()),
                    Verw => s.ordinary() && !s.code() && s.more(),
                    m => s.ordinary() || matches!(kind, 2 | 9 | 11) || m == Lar && kind == 12 || !long && (matches!(kind, 1 | 3) || m == Lar && matches!(kind, 4 | 5)),
                };
                let conforming = s.ordinary() && s.code() && s.down();
                known && (conforming || s.dpl() >= cpl.max((sel & 3) as u8))
            });
            c.set_flag(crate::Z, d.is_some());
            if let (Some(d), true) = (d, n == 1) { set_reg(c, i.op0_register(), if i.mnemonic() == Lsl { limit_of(d) as u64 } else { d >> 32 & 0xf0_ff00 }) }
        }
        Sgdt | Sidt => {
            let t = if i.mnemonic() == Sgdt { c.machine().gdt } else { c.machine().idt };
            let a = address(c, i);
            let n = if narrow(i) { 4 } else { 8 };
            c.machine().probe(a, 2 + n, true)?;
            crate::interp::store(c, a, 2, t.limit as u64);
            crate::interp::store(c, a.wrapping_add(2), n, t.base)
        }
        Str | Sldt | Smsw => {
            probe(c, i)?;
            let s = c.machine();
            let v = match i.mnemonic() { Str => s.tss_sel as u64, Sldt => s.ldt_sel as u64, _ => s.cr0 };
            if i.op0_kind() == OpKind::Memory { let a = address(c, i); crate::interp::store(c, a, 2, v) } else { set_reg(c, i.op0_register(), v) }
        }
        Emms | Clflush | Clflushopt | Clwb => {}
        Xsetbv if cpl == 0 => {}
        // From here on only for a kernel.
        Cli | Sti if cpl > c.iopl() => return GENERAL,
        Hlt | Sysretq | Sysret | Sysexit | Sysexitq | Swapgs | Lgdt | Lidt | Lldt | Ltr | Lmsw | Clts | Invd | Wbinvd | Wbnoinvd
        | Invlpg | Invpcid | Rdmsr | Wrmsr | Rdpmc | Xsetbv | Monitor | Mwait if cpl != 0 => return GENERAL,
        Mov if i.op_count() == 2 && (0..2).any(|n| i.op_kind(n) == OpKind::Register && (i.op_register(n).is_cr() || i.op_register(n).is_dr())) => {
            if cpl != 0 { return GENERAL }
            control(c, i)?
        }
        Cli => c.iflag = 0,
        Sti => { if c.iflag == 0 { c.machine().shadow = true } c.iflag = 1; c.rip = next; return Ok(()) }
        Hlt => c.machine().halted = true,
        In => {
            let port = if i.op1_kind() == OpKind::Register { c.gpr[2] as u16 } else { i.immediate(1) as u16 };
            let r = i.op0_register();
            may_use_port(c, port, r.size())?;
            let s = c.machine();
            s.touched.set(true);
            let v = s.bus.get_mut().port_in(port, r.size());
            set_reg(c, r, v as u64)
        }
        Out => {
            let port = if i.op0_kind() == OpKind::Register { c.gpr[2] as u16 } else { i.immediate(0) as u16 };
            let r = i.op1_register();
            may_use_port(c, port, r.size())?;
            let v = reg(c, r) as u32;
            let s = c.machine();
            s.touched.set(true);
            s.bus.get_mut().port_out(port, r.size(), v)
        }
        Insb | Insw | Insd | Outsb | Outsw | Outsd => return port_string(c, i),
        Iretq => return c.iret(8, next),
        Iretd => return c.iret(4, next),
        Iret => return c.iret(2, next),
        Sysenter | Sysexit | Sysexitq => return rare(c, i),
        Jmp | Call if i.is_jmp_far() || i.is_jmp_far_indirect() || i.is_call_far() || i.is_call_far_indirect() => return segments::step(c, i).unwrap_or(UNDEFINED),
        Sysretq | Sysret => {
            let wide = i.mnemonic() == Sysretq;
            let (to, flags) = (if wide { c.gpr[1] } else { c.gpr[1] & 0xffff_ffff }, c.gpr[11]);
            if (to as i64) << 16 >> 16 != to as i64 { return GENERAL }
            let s = c.machine();
            let base = (s.star >> 48) as u16;
            if !s.long() { return UNDEFINED }
            c.fixed(base + if wide { 16 } else { 0 }, base + 8, if wide { 64 } else { 32 }, 3);
            c.set_all_flags(flags, u64::MAX);
            c.more &= !(1 << 16);
            c.rip = to;
            c.settle();
            return Ok(());
        }
        Swapgs => std::mem::swap(&mut c.gs, &mut c.kernel_gs),
        Lgdt | Lidt => {
            let a = address(c, i);
            let n = if narrow(i) { 4 } else { 8 };
            c.machine().probe(a, 2 + n, false)?;
            let t = Table { limit: crate::interp::load(c, a, 2) as u32, base: crate::interp::load(c, a.wrapping_add(2), n) };
            // With operands of 16 bits it is an address of 24.
            let t = if matches!(i.code(), Code::Lgdt_m1632_16 | Code::Lidt_m1632_16) { Table { base: t.base & 0xff_ffff, ..t } } else { t };
            if i.mnemonic() == Lgdt { c.machine().gdt = t } else { c.machine().idt = t }
        }
        Lldt | Ltr => {
            probe(c, i)?;
            let sel = if i.op0_kind() == OpKind::Memory { let a = address(c, i); crate::interp::load(c, a, 2) } else { reg(c, i.op0_register()) } as u16;
            if i.mnemonic() == Lldt { c.set_ldt(sel)? } else {
                let s = c.machine();
                let t = s.table(sel)?;
                if !s.long() {
                    let d = s.descriptor(sel, 0)?;
                    if !matches!(d >> 40 & 31, 1 | 9) { return Err(segments::general(sel)) }
                    s.tss_wide = d >> 43 & 1 != 0;
                    s.write_at(0, s.gdt.base + (sel & !7) as u64, 8, d | 1 << 41)?
                } else { s.tss_wide = true }
                (s.tss, s.tss_sel) = (t, sel)
            }
        }
        // The low half of CR0, and only some of that. It cannot leave protected mode.
        Lmsw => {
            probe(c, i)?;
            let v = if i.op0_kind() == OpKind::Memory { let a = address(c, i); crate::interp::load(c, a, 2) } else { reg(c, i.op0_register()) };
            let old = c.machine().cr0;
            set_cr0(c, old & !0xe | v & 0xf)?
        }
        Clts => c.machine().cr0 &= !8,
        Invd | Wbinvd | Wbnoinvd => {}
        Invlpg => { let a = address(c, i); c.machine().flush_page(a) }
        Invpcid => {
            let (kind, a) = (reg(c, i.op0_register()), address(c, i));
            c.machine().probe(a, 16, false)?;
            let (pcid, at) = (crate::interp::load(c, a, 8) as usize & 0xfff, crate::interp::load(c, a.wrapping_add(8), 8));
            let s = c.machine();
            match kind { 0 => s.flush_page(at), 1 => s.flush_pcid(pcid), 2 => s.flush_all(), 3 => s.flush_not_global(), _ => return GENERAL }
        }
        Rdmsr => {
            let n = c.gpr[1] as u32;
            let Some(v) = read_msr(c, n) else { note(c, "rdmsr"); return GENERAL };
            (c.gpr[0], c.gpr[2]) = (v & 0xffff_ffff, v >> 32)
        }
        Wrmsr => {
            let (n, v) = (c.gpr[1] as u32, c.gpr[2] << 32 | c.gpr[0] & 0xffff_ffff);
            if write_msr(c, n, v).is_none() { note(c, "wrmsr"); return GENERAL }
        }
        _ => {
            probe(c, i)?;
            return crate::interp::step(c, i).map_err(|t| match t {
                Trap::Divide => Fault::DIVIDE,
                Trap::Privileged => Fault::general(0),
                Trap::Fault(f) => f,
                Trap::Breakpoint => Fault::BREAKPOINT,
                Trap::Undefined => Fault::UNDEFINED,
                Trap::Unsupported | Trap::Syscall => {
                    if !matches!(i.mnemonic(), Ud0 | Ud1) { eprintln!("sphyrna: at {:#x}: no such instruction here: {i}", i.ip()) }
                    Fault::UNDEFINED
                }
            });
        }
    }
    c.rip = next;
    Ok(())
}

fn note(c: &Cpu, what: &str) {
    if std::env::var_os("SPHYRNA_TRACE").is_some() { eprintln!("sphyrna: {what} {:#x} at {:#x} is not known", c.gpr[1] as u32, c.rip) }
}

fn set_cr0(c: &mut Cpu, v: u64) -> Done {
    let wide = c.bits == 64;
    let s = c.machine();
    let (old, paging) = (s.cr0, v >> 31 & 1 != 0);
    if paging && v & 1 == 0 || wide && !paging { return GENERAL }
    if old >> 31 & 1 != v >> 31 & 1 {
        // Long mode begins and ends with paging.
        let long = paging && s.efer & 1 << 8 != 0;
        if long && s.cr4 & 1 << 5 == 0 { return GENERAL }
        s.efer = s.efer & !(1 << 10) | (long as u64) << 10;
    }
    s.cr0 = v | 0x10;
    if (old ^ v) & (1 << 16 | 1 << 31) != 0 { s.flush_all() }
    if (old ^ v) & 1 != 0 || !wide { c.update(); c.settle() }
    Ok(())
}

/// May a program use these ports? A kernel can give it some.
fn may_use_port(c: &mut Cpu, port: u16, size: usize) -> Done {
    let (cpl, iopl, vm) = (c.cpl(), c.iopl(), c.more & VM != 0);
    let s = c.machine();
    if s.cr0 & 1 == 0 || cpl <= iopl && !vm { return Ok(()) }
    if !s.tss_wide || s.tss.limit < 0x67 { return GENERAL }
    let at = s.read_at(s.tss.base + 0x66, 2)? + port as u64 / 8;
    if at + 1 > s.tss.limit as u64 { return GENERAL }
    let bits = s.read_at(s.tss.base + at, 2)? >> (port % 8);
    if bits & ((1 << size) - 1) != 0 { return GENERAL }
    Ok(())
}
/// Between a port and memory, one element at a time.
fn port_string(c: &mut Cpu, i: &Instruction) -> Done {
    use Mnemonic::*;
    let (into, size) = match i.mnemonic() { Insb => (true, 1), Insw => (true, 2), Insd => (true, 4), Outsb => (false, 1), Outsw => (false, 2), _ => (false, 4) };
    let (w, port, rep) = (string_mask(i), c.gpr[2] as u16, i.has_rep_prefix() || i.has_repne_prefix());
    may_use_port(c, port, size)?;
    let (k, r) = if into { (7, Register::ES) } else { (6, i.memory_segment()) };
    while !rep || c.gpr[1] & w != 0 {
        let at = c.gpr[k] & w;
        c.inside(r, at, size, into)?;
        let (from, to) = string_at(c, i, at, at);
        let s = c.machine();
        s.probe(if into { to } else { from }, size, into)?;
        s.touched.set(true);
        if into { let v = s.bus.get_mut().port_in(port, size); crate::interp::store(c, to, size, v as u64) }
        else { let v = crate::interp::load(c, from, size); c.machine().bus.get_mut().port_out(port, size, v as u32) }
        let step = if c.df & 1 != 0 { (size as u64).wrapping_neg() } else { size as u64 };
        let keep = |old: u64, new: u64| if w == 0xffff { old & !w | new & w } else { new & w };
        c.gpr[k] = keep(c.gpr[k], at.wrapping_add(step));
        if !rep { break }
        c.gpr[1] = keep(c.gpr[1], (c.gpr[1] & w) - 1);
        if c.gpr[1] & w != 0 && c.pending != 0 { return Ok(()) }
    }
    c.rip = i.next_ip();
    Ok(())
}

/// What 16-bit and 32-bit code has for itself. None: the instruction is the same there.
fn older(c: &mut Cpu, i: &Instruction) -> Option<Done> {
    use Mnemonic::*;
    if c.is_8086() {
        let watched = c.more & VM != 0 && c.iopl() != 3;
        match i.mnemonic() {
            Cli | Sti | Pushf | Pushfd | Popf | Popfd | Int | Iret | Iretd if watched => return Some(GENERAL),
            Lsl | Lar | Verr | Verw | Arpl | Str | Sldt | Ltr | Lldt => return Some(UNDEFINED),
            _ => {}
        }
    }
    if let (Into, true) = (i.mnemonic(), c.of()) {
        c.rip = i.next_ip();
        return Some(c.deliver(Fault { vector: 4, error: None, address: 0 }, true).inspect_err(|_| c.rip = i.ip()));
    }
    segments::step(c, i)
}

fn control(c: &mut Cpu, i: &Instruction) -> Done {
    let (to, from) = (i.op0_register(), i.op1_register());
    if to.is_gpr() {
        let s = c.machine();
        let v = match from {
            Register::CR0 => s.cr0, Register::CR2 => s.cr2, Register::CR3 => s.cr3, Register::CR4 => s.cr4, Register::CR8 => s.cr8,
            r if r.is_dr() => s.dr[r.number() & 7],
            _ => return UNDEFINED,
        };
        set_reg(c, to, v);
        return Ok(());
    }
    let v = reg(c, from);
    let s = c.machine();
    match to {
        Register::CR0 => return set_cr0(c, v),
        Register::CR2 => s.cr2 = v,
        Register::CR3 => s.set_cr3(v),
        Register::CR4 => {
            // SMEP, SMAP, LA57 and others that cpuid does not offer.
            if v & !0x7_07ff != 0 || v & 1 << 5 == 0 && s.long() { return GENERAL }
            let old = s.cr4;
            s.cr4 = v;
            if (old ^ v) & (1 << 4 | 1 << 5 | 1 << 7 | 1 << 17) != 0 { s.flush_all() }
        }
        Register::CR8 => s.cr8 = v & 15,
        r if r.is_dr() => s.dr[r.number() & 7] = v,
        _ => return UNDEFINED,
    }
    Ok(())
}

/// Ask for all memory that the instruction will use.
fn probe(c: &mut Cpu, i: &Instruction) -> Done {
    use Mnemonic::*;
    if narrow(i) && !i.memory_index().is_vector_register() { return segments::probe(c, i) }
    let to_mem = (0..i.op_count()).any(|n| i.op_kind(n) == OpKind::Memory);
    if !to_mem && i.stack_pointer_increment() == 0 && i.mnemonic() != Leave { return Ok(()) }
    match i.mnemonic() {
        Lea | Nop | Prefetchnta | Prefetcht0 | Prefetcht1 | Prefetcht2 | Prefetchw | Prefetch => return Ok(()),
        // A register can name a bit far away from the operand.
        Bt | Bts | Btr | Btc if to_mem && i.op1_kind() == OpKind::Register => {
            let size = i.memory_size().size();
            let n = reg(c, i.op1_register()) << (64 - 8 * size) as u32;
            let far = (n as i64 >> (64 - 8 * size)) >> (8 * size).trailing_zeros();
            let a = address(c, i).wrapping_add((far * size as i64) as u64);
            return c.machine().probe(a, size, i.mnemonic() != Bt);
        }
        _ => {}
    }
    // Most have one operand in memory. Whether it is written is the same each time.
    let simple = i.stack_pointer_increment() == 0 && i.mnemonic() != Leave && !i.memory_index().is_vector_register();
    let size = i.memory_size().size();
    let known = &ACCESS[i.code() as usize];
    if simple && size != 0 {
        let k = known.load(Relaxed);
        if k != 0 { let a = address(c, i); return c.machine().probe(a, size, k == 2) }
    }
    let mut writes = false;
    let mut f = c.machine().info.take().expect("used one at a time");
    let mut r = Ok(());
    for m in f.info_options(i, InstructionInfoOptions::NO_REGISTER_USAGE).used_memory() {
        let write = match m.access() { OpAccess::Read | OpAccess::CondRead => false, OpAccess::None | OpAccess::NoMemAccess => continue, _ => true };
        writes |= write;
        let size = match m.memory_size() {
            MemorySize::Xsave | MemorySize::Xsave64 => crate::XSAVE_SIZE as usize,
            m => match m.size() { 0 => { if m != MemorySize::Unknown { eprintln!("sphyrna: size of {m:?} is not known") } 1 } n => n },
        };
        let count = match m.vsib_size() { 0 => 1, n => (i.memory_index().size() / n as usize).min(i.op0_register().size() / size) };
        for k in 0..count {
            let a = m.virtual_address(k, |r, k, size| Some(match r {
                _ if r.is_segment_register() => c.base(r),
                _ if r.is_vector_register() => {
                    let half = if k * size < 16 { c.xmm[r.number()] } else { c.high[r.number()] };
                    let v = (half >> (8 * (k * size % 16))) as u64;
                    if size == 4 { v as i32 as u64 } else { v }
                }
                _ => reg(c, r),
            })).unwrap_or(0);
            r = c.machine().probe(a, size, write);
            if r.is_err() { break }
        }
        if r.is_err() { break }
    }
    c.machine().info = Some(f);
    if simple { known.store(1 + writes as u8, Relaxed) }
    r
}
/// String instructions, which may stop in the middle, after any element.
fn string(c: &mut Cpu, i: &Instruction) -> Option<Done> {
    use Mnemonic::*;
    let (m, size) = string_kind(i)?;
    let rep = i.has_rep_prefix() || i.has_repne_prefix();
    let n = size as u64;
    let w = string_mask(i);
    let src = matches!(m, Movsb | Lodsb | Cmpsb);
    let (seg, write, flat) = (i.memory_segment(), matches!(m, Movsb | Stosb), c.flat);
    // What `string_at` adds for the segments.
    let (bases, whole) = (string_at(c, i, 0, 0), if narrow(i) { 0xffff_ffff } else { u64::MAX });
    loop {
        if rep && c.gpr[1] & w == 0 { break }
        let (si, di) = (c.gpr[6] & w, c.gpr[7] & w);
        let (from, to) = (si.wrapping_add(bases.0) & whole, di.wrapping_add(bases.1) & whole);
        if !flat {
            if src { if let Err(e) = c.inside(seg, si, size, false) { return Some(Err(e)) } }
            if m != Lodsb { if let Err(e) = c.inside(Register::ES, di, size, write) { return Some(Err(e)) } }
        }
        let s = c.machine();
        if src { if let Err(e) = s.probe(from, size, false) { return Some(Err(e)) } }
        if m != Lodsb { if let Err(e) = s.probe(to, size, write) { return Some(Err(e)) } }
        // Not at once if the addresses could begin again at 0.
        if rep && matches!(m, Movsb | Stosb) && c.df & 1 == 0 && flat && (w == u64::MAX || w == 0xffff_ffff && (c.gpr[1] | c.gpr[6] | c.gpr[7]) >> 32 == 0 && from.max(to) < 0xffff_f000) {
            let room = |a: u64| (4096 - (a & 4095)) / n;
            let k = c.gpr[1].min(room(to)).min(if m == Movsb { room(from) } else { u64::MAX });
            if k > 1 && many(c, m, size, k, from, to) {
                c.gpr[1] -= k;
                c.gpr[7] = di.wrapping_add(k * n);
                if m == Movsb { c.gpr[6] = si.wrapping_add(k * n) }
                // Let an interrupt in between two pages.
                if c.gpr[1] != 0 && c.pending != 0 { return Some(Ok(())) }
                continue;
            }
        }
        if !string_one(c, i, m, size) { break }
        if c.pending != 0 { return Some(Ok(())) }
    }
    c.rip = i.next_ip();
    Some(Ok(()))
}
/// Move or fill `k` elements that lie in one page. False if they cannot be done at once.
fn many(c: &mut Cpu, m: Mnemonic, size: usize, k: u64, si: u64, di: u64) -> bool {
    let (len, v) = (k * size as u64, c.gpr[0]);
    let s: &Sys = c.machine();
    let Some(to) = s.ram_at(di, true) else { return false };
    if m == Mnemonic::Stosb { s.ram.fill(to, len, v, size) }
    else { s.ram_at(si, false).is_some_and(|from| s.ram.copy(from, to, len, size as u64)) }
}
