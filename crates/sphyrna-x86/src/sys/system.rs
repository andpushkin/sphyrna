//! One instruction in a whole machine: those that only a kernel uses, and for all others the
//! question whether they may touch the memory they want, asked before they change anything.
use super::{Fault, Sys, Table};
use crate::interp::{address, narrow, reg, set_reg, string_kind, string_mask, string_one};
use crate::numbers::{base_of, limit_of};
use crate::{Cpu, Trap};
use iced_x86::{Code, Instruction, InstructionInfoOptions, MemorySize, Mnemonic, OpAccess, OpKind, Register};
use sphyrna_mem::clock;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

type Done = Result<(), Fault>;

/// Processor features as a machine offers them: those for programs, and those for kernels.
pub fn cpuid(leaf: u32, sub: u32) -> [u32; 4] {
    let mut r = crate::cpuid(leaf, sub);
    match leaf {
        0 => r[0] = 0x16,
        1 => {
            // PCID, TSC deadline timer, running in a virtual machine.
            r[2] |= 1 << 17 | 1 << 24 | 1 << 31;
            // PSE, MSR, PAE, APIC, SYSENTER, PGE, PAT, CLFLUSH.
            r[3] |= 1 << 3 | 1 << 5 | 1 << 6 | 1 << 9 | 1 << 11 | 1 << 13 | 1 << 16 | 1 << 19;
        }
        // The APIC timer runs in all sleep states.
        6 => r = [4, 0, 0, 0],
        // FSGSBASE, TSC_ADJUST, INVPCID; it is said in a register that known leaks are absent.
        7 if sub == 0 => { r[1] |= 1 | 1 << 1 | 1 << 10; r[3] |= 1 << 29 }
        0xb => r = match sub { 0 => [0, 1, 0x100, 0], 1 => [0, 1, 0x201, 0], _ => [0, 0, sub, 0] },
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

/// Changes of the segment that 64-bit programs never cause. They are apart to keep `step` short, which is half of a system call.
#[cold]
#[inline(never)]
fn rare(c: &mut Cpu, i: &Instruction) -> Done {
    use Mnemonic::*;
    let next = i.next_ip();
    match i.mnemonic() {
        // What the instruction that programs use instead of an interrupt leaves to the kernel: where to go back to.
        Sysenter => {
            let s = c.machine();
            let [cs, sp, to] = s.sysenter;
            if cs & !3 == 0 || !s.long() { return GENERAL }
            s.sel[1] = cs as u16 & !3;
            s.sel[2] = s.sel[1] + 8;
            (s.cpl, s.narrow) = (0, false);
            c.iflag = 0;
            c.gpr[4] = sp;
            c.rip = to;
        }
        // To another segment: the address is in the instruction or in memory.
        Jmp | Call => {
            let (to, cs) = if i.op0_kind() == OpKind::Memory {
                let (a, n) = (address(c, i), match i.code() { Code::Jmp_m1664 | Code::Call_m1664 => 8, Code::Jmp_m1632 | Code::Call_m1632 => 4, _ => return UNDEFINED });
                c.machine().probe(a, n + 2, false)?;
                (crate::interp::load(c, a, n), crate::interp::load(c, a.wrapping_add(n as u64), 2) as u16)
            } else { (i.far_branch32() as u64, i.far_branch_selector()) };
            let back = c.machine().sel[1];
            if i.mnemonic() == Call {
                let n = if i.code() == Code::Call_m1664 { 8 } else { 4 };
                let at = c.gpr[4].wrapping_sub(2 * n as u64);
                c.machine().probe(at, 2 * n, true)?;
                c.machine().jump(cs)?;
                crate::interp::store(c, at.wrapping_add(n as u64), n, back as u64);
                crate::interp::store(c, at, n, next);
                c.gpr[4] = at
            } else { c.machine().jump(cs)? }
            c.rip = to;
            c.settle();
        }
        // For a 64-bit or a 32-bit program. The flags are not touched, and the kernel has prepared them.
        Sysexit | Sysexitq => {
            let wide = i.mnemonic() == Sysexitq;
            let (to, sp) = (c.gpr[2], c.gpr[1]);
            let s = c.machine();
            let base = s.sysenter[0] as u16 & !3;
            if base == 0 { return GENERAL }
            s.sel[1] = base + if wide { 32 } else { 16 } | 3;
            s.sel[2] = s.sel[1] + 8;
            (s.cpl, s.narrow) = (3, !wide);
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
    match i.mnemonic() {
        Syscall => {
            let flags = c.rflags();
            let s = c.machine();
            if s.efer & 1 == 0 { return UNDEFINED }
            let (to, mask, star) = (if s.narrow { s.cstar } else { s.lstar }, s.sfmask, s.star);
            s.narrow = false;
            s.sel[1] = (star >> 32) as u16 & !3;
            s.sel[2] = s.sel[1] + 8;
            s.cpl = 0;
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
            let r = cpuid(c.gpr[0] as u32, c.gpr[1] as u32);
            for (g, v) in [0, 3, 1, 2].into_iter().zip(r) { c.gpr[g] = v as u64 }
        }
        Pushfq | Pushfd => { probe(c, i)?; let f = c.rflags() & !(1 << 16); crate::interp::push(c, i, if i.mnemonic() == Pushfq { 8 } else { 4 }, f) }
        Popfq | Popfd => {
            probe(c, i)?;
            let f = crate::interp::pop(c, i, if i.mnemonic() == Popfq { 8 } else { 4 });
            let may = crate::MORE & !(3 << 12 | 1 << 16) | if cpl == 0 { 1 << 9 | 3 << 12 } else { 0 };
            c.set_all_flags(f, may)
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
        Mov if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() => {
            probe(c, i)?;
            let v = if i.op1_kind() == OpKind::Memory { let a = address(c, i); crate::interp::load(c, a, 2) } else { reg(c, i.op1_register()) };
            segment(c, i.op0_register(), v as u16)?
        }
        Mov if i.op1_kind() == OpKind::Register && i.op1_register().is_segment_register() => {
            probe(c, i)?;
            let v = c.machine().sel[seg(i.op1_register())] as u64;
            if i.op0_kind() == OpKind::Memory { let a = address(c, i); crate::interp::store(c, a, 2, v) } else { set_reg(c, i.op0_register(), v) }
        }
        Push if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() => {
            probe(c, i)?;
            let v = c.machine().sel[seg(i.op0_register())] as u64;
            crate::interp::push(c, i, -i.stack_pointer_increment() as usize, v)
        }
        Pop if i.op0_kind() == OpKind::Register && i.op0_register().is_segment_register() => {
            probe(c, i)?;
            let v = crate::interp::load(c, c.gpr[4], 2);
            segment(c, i.op0_register(), v as u16)?;
            crate::interp::pop(c, i, i.stack_pointer_increment() as usize);
        }
        Lsl | Lar | Verr | Verw => {
            probe(c, i)?;
            let n = i.op_count() - 1;
            let sel = if i.op_kind(n) == OpKind::Memory { let a = address(c, i); crate::interp::load(c, a, 2) } else { reg(c, i.op_register(n)) } as u16;
            let d = if sel & !3 == 0 { None } else { c.machine().descriptor(sel, 0).ok() };
            let d = d.filter(|d| (d >> 45 & 3) as u8 >= cpl.max((sel & 3) as u8));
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
        Cli | Sti | Hlt | In | Out | Sysretq | Sysret | Sysexit | Sysexitq | Swapgs | Lgdt | Lidt | Lldt | Ltr | Lmsw | Clts | Invd | Wbinvd | Wbnoinvd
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
            let s = c.machine();
            s.touched.set(true);
            let v = s.bus.get_mut().port_in(port, r.size());
            set_reg(c, r, v as u64)
        }
        Out => {
            let port = if i.op0_kind() == OpKind::Register { c.gpr[2] as u16 } else { i.immediate(0) as u16 };
            let r = i.op1_register();
            let v = reg(c, r) as u32;
            let s = c.machine();
            s.touched.set(true);
            s.bus.get_mut().port_out(port, r.size(), v)
        }
        Iretq => return c.iret(8),
        Iretd => return c.iret(4),
        Retf => {
            let sp = c.gpr[4];
            let more = if i.op_count() == 1 { i.immediate(0) } else { 0 };
            let n = match i.code() { Code::Retfq | Code::Retfq_imm16 => 8, Code::Retfd | Code::Retfd_imm16 => 4, _ => return UNDEFINED };
            let s = c.machine();
            let mut read = |at: u64| s.read_as(sp.wrapping_add(at), n as usize);
            let (rip, cs) = (read(0)?, read(n)? as u16);
            let outer = if (cs & 3) as u8 > cpl { Some((read(2 * n + more)?, read(3 * n + more)?)) } else { None };
            s.enter(cs)?;
            if let Some((_, ss)) = outer { s.sel[2] = ss as u16 }
            c.gpr[4] = outer.map_or(sp.wrapping_add(2 * n + more), |o| o.0);
            c.rip = rip;
            c.settle();
            return Ok(());
        }
        Sysenter | Sysexit | Sysexitq => return rare(c, i),
        Jmp | Call if i.is_jmp_far() || i.is_jmp_far_indirect() || i.is_call_far() || i.is_call_far_indirect() => return rare(c, i),
        Sysretq | Sysret => {
            let wide = i.mnemonic() == Sysretq;
            let (to, flags) = (if wide { c.gpr[1] } else { c.gpr[1] & 0xffff_ffff }, c.gpr[11]);
            if (to as i64) << 16 >> 16 != to as i64 { return GENERAL }
            let s = c.machine();
            let base = (s.star >> 48) as u16;
            s.sel[1] = (base + if wide { 16 } else { 0 }) | 3;
            s.sel[2] = (base + 8) | 3;
            (s.cpl, s.narrow) = (3, !wide);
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
            if i.mnemonic() == Lgdt { c.machine().gdt = t } else { c.machine().idt = t }
        }
        Lldt | Ltr => {
            probe(c, i)?;
            let sel = if i.op0_kind() == OpKind::Memory { let a = address(c, i); crate::interp::load(c, a, 2) } else { reg(c, i.op0_register()) } as u16;
            let s = c.machine();
            let t = if sel & !3 == 0 { Table::default() } else {
                let (lo, hi) = (s.descriptor(sel, 0)?, s.descriptor(sel, 1)?);
                Table { base: base_of(lo) | hi << 32, limit: limit_of(lo) }
            };
            if i.mnemonic() == Ltr { s.tss = t; s.tss_sel = sel } else { s.ldt = t; s.ldt_sel = sel }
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

fn seg(r: Register) -> usize { r as usize - Register::ES as usize }

fn segment(c: &mut Cpu, r: Register, sel: u16) -> Done {
    let s = c.machine();
    let base = if sel & !3 == 0 { 0 } else { let d = s.descriptor(sel, 0)?; if d >> 47 & 1 == 0 { return Err(Fault { vector: 11, error: Some(sel as u32 & !3), address: 0 }) } base_of(d) };
    s.sel[seg(r)] = sel;
    match r { Register::CS => return UNDEFINED, Register::FS => c.fs = base, Register::GS => c.gs = base, _ => {} }
    Ok(())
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
        Register::CR0 => {
            if v & 1 == 0 { eprintln!("sphyrna: the guest goes back to 16-bit mode, which is not supported"); return GENERAL }
            let (old, paging) = (s.cr0, v >> 31 & 1 != 0);
            if old >> 31 & 1 != v >> 31 & 1 {
                // Only 32-bit code can switch paging off, and it is on again only for long mode.
                if !paging && !s.narrow { return GENERAL }
                if paging && (s.efer & 1 << 8 == 0 || s.cr4 & 1 << 5 == 0) { eprintln!("sphyrna: a 32-bit kernel in a machine is not supported"); return GENERAL }
                s.efer = s.efer & !(1 << 10) | (paging as u64) << 10;
            }
            s.cr0 = v | 0x10;
            if (old ^ v) & (1 << 16 | 1 << 31) != 0 { s.flush_all() }
        }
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
                Register::FS => c.fs,
                Register::GS => c.gs,
                _ if r.is_segment_register() => 0,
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
/// 1: reads its operand in memory, 2: writes it, by `Code`.
const CODES: usize = 8192;
static ACCESS: [AtomicU8; CODES] = [const { AtomicU8::new(0) }; CODES];

/// String instructions, which may stop in the middle, after any element.
fn string(c: &mut Cpu, i: &Instruction) -> Option<Done> {
    use Mnemonic::*;
    let (m, size) = string_kind(i)?;
    let rep = i.has_rep_prefix() || i.has_repne_prefix();
    let n = size as u64;
    let w = string_mask(i);
    loop {
        if rep && c.gpr[1] & w == 0 { break }
        let (si, di) = (c.gpr[6] & w, c.gpr[7] & w);
        let src = matches!(m, Movsb | Lodsb | Cmpsb);
        let s = c.machine();
        if src { if let Err(e) = s.probe(si, size, false) { return Some(Err(e)) } }
        if m != Lodsb { if let Err(e) = s.probe(di, size, matches!(m, Movsb | Stosb)) { return Some(Err(e)) } }
        // Not at once if the addresses could begin again at 0.
        if rep && matches!(m, Movsb | Stosb) && c.df & 1 == 0 && (w == u64::MAX || w == 0xffff_ffff && (c.gpr[1] | c.gpr[6] | c.gpr[7]) >> 32 == 0 && si.max(di) < 0xffff_f000) {
            let room = |a: u64| (4096 - (a & 4095)) / n;
            let k = c.gpr[1].min(room(di)).min(if m == Movsb { room(si) } else { u64::MAX });
            if k > 1 && many(c, m, size, k) {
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
fn many(c: &mut Cpu, m: Mnemonic, size: usize, k: u64) -> bool {
    let (len, v, si, di) = (k * size as u64, c.gpr[0], c.gpr[6], c.gpr[7]);
    let s: &Sys = c.machine();
    let Some(to) = s.ram_at(di, true) else { return false };
    if m == Mnemonic::Stosb { s.ram.fill(to, len, v, size) }
    else { s.ram_at(si, false).is_some_and(|from| s.ram.copy(from, to, len, size as u64)) }
}
