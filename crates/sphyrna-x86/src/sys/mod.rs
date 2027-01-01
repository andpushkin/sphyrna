//! What a processor has beyond the state of a program: control registers, page tables,
//! exceptions and interrupts, and the instructions for them. Kernels have 64 bits, and their programs 64 or 32. A kernel can also
//! run 32-bit code for a moment without paging, as Linux does before it changes the kind of its page tables.
mod mmu;
pub mod run;
mod system;

pub use crate::numbers::{lut_slot, LUT_BITS, TLB_BITS};
use crate::numbers::{base_of, limit_of};
pub use mmu::{Entry, Tables};
pub use system::{cpuid, step};

use crate::{Cpu, MORE};
use sphyrna_mem::{PcBus, Ram};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::Arc;

/// An exception: number, error code, and for a page fault the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault { pub vector: u8, pub error: Option<u32>, pub address: u64 }
impl Fault {
    const fn plain(vector: u8) -> Fault { Fault { vector, error: None, address: 0 } }
    pub const DIVIDE: Fault = Fault::plain(0);
    pub const BREAKPOINT: Fault = Fault::plain(3);
    pub const UNDEFINED: Fault = Fault::plain(6);
    pub const fn general(selector: u32) -> Fault { Fault { vector: 13, error: Some(selector), address: 0 } }
    pub const fn page(address: u64, error: u32) -> Fault { Fault { vector: 14, error: Some(error), address } }
}

/// Address and size of a table in memory.
#[derive(Clone, Copy, Default, Debug)]
pub struct Table { pub base: u64, pub limit: u32 }

pub struct Sys {
    pub ram: Arc<Ram>,
    pub bus: RefCell<Box<dyn PcBus>>,
    /// The bus was used, so an interrupt may wait now.
    pub touched: Cell<bool>,
    pub tables: Box<Tables>,
    pub cpl: u8,
    /// The code segment is one for 32-bit code.
    pub narrow: bool,
    pub cr0: u64, pub cr2: u64, pub cr3: u64, pub cr4: u64, pub cr8: u64,
    pub efer: u64, pub star: u64, pub lstar: u64, pub cstar: u64, pub sfmask: u64,
    pub sysenter: [u64; 3],
    pub pat: u64, pub tsc_aux: u64, pub misc_enable: u64,
    /// What the guest's counter is ahead of `clock::now`.
    pub tsc_ahead: u64,
    pub tsc_adjust: u64,
    pub dr: [u64; 8],
    /// ES, CS, SS, DS, FS, GS.
    pub sel: [u16; 6],
    pub gdt: Table, pub idt: Table,
    pub ldt: Table, pub ldt_sel: u16,
    pub tss: Table, pub tss_sel: u16,
    /// No interrupt before the next instruction is over: the one before was `sti`.
    pub shadow: bool,
    /// Waits for an interrupt after `hlt`.
    pub halted: bool,
    /// Of an instruction that was interpreted in the middle of translated code.
    pub fault: Option<Fault>,
    /// The upper half of the return stack and other shortcuts by virtual address are no longer true.
    pub forget: bool,
    asid: u64,
    next_asid: u16,
    by_pcid: Vec<u16>,
    /// What programs ran in an address space, by its number: 1 for 64 bits, 2 for 32.
    kinds: Vec<u8>,
    /// Entries of the TLB that supervisor code made for pages that are not global.
    soft: Vec<u16>,
    /// 2 MiB regions with entries made from large pages, and whether there was a page of 1 GiB.
    large: HashSet<u64>,
    giant: bool,
    /// Virtual pages that code was run from.
    executed: HashSet<u64>,
    soft_code: bool,
    info: Option<Box<iced_x86::InstructionInfoFactory>>,
}

impl Clone for Sys {
    fn clone(&self) -> Self { panic!("a machine's processor cannot be copied") }
}

impl Sys {
    /// In 64-bit mode with paging, as a loader leaves the processor for a kernel.
    pub fn new(ram: Arc<Ram>, bus: Box<dyn PcBus>, cr3: u64) -> Sys {
        Sys {
            ram, bus: RefCell::new(bus), touched: Cell::new(false), tables: Tables::new(),
            cpl: 0, narrow: false, cr0: 0x8005_0033, cr2: 0, cr3, cr4: 0x6a0, cr8: 0,
            efer: 0xd01, star: 0, lstar: 0, cstar: 0, sfmask: 0, sysenter: [0; 3],
            pat: 0x0007_0406_0007_0406, tsc_aux: 0, misc_enable: 1, tsc_ahead: 0, tsc_adjust: 0,
            dr: [0, 0, 0, 0, 0, 0, 0xffff_0ff0, 0x400], sel: [0; 6],
            gdt: Table::default(), idt: Table::default(), ldt: Table::default(), ldt_sel: 0, tss: Table::default(), tss_sel: 0,
            shadow: false, halted: false, fault: None, forget: false,
            asid: 2, next_asid: 3, by_pcid: { let mut v = vec![0; 4096]; v[0] = 2; v }, kinds: vec![0; 4096], soft: vec![], large: HashSet::new(), giant: false,
            executed: HashSet::new(), soft_code: false, info: Some(Box::new(iced_x86::InstructionInfoFactory::new())),
        }
    }
    pub fn tsc(&self) -> u64 { sphyrna_mem::clock::now().wrapping_add(self.tsc_ahead) }

    fn descriptor(&mut self, sel: u16, n: u64) -> Result<u64, Fault> {
        let t = if sel & 4 != 0 { self.ldt } else { self.gdt };
        let at = (sel & !7) as u64 + 8 * n;
        if at + 7 > t.limit as u64 { return Err(Fault::general(sel as u32 & !3)) }
        self.read_super(t.base.wrapping_add(at))
    }
}
impl Cpu {
    /// The part for a whole machine. Only for code that runs in one.
    pub fn machine(&mut self) -> &mut Sys { self.sys.as_mut().expect("no machine") }

    fn set_all_flags(&mut self, f: u64, may_change: u64) {
        self.set_rflags(f);
        if may_change & 1 << 9 != 0 { self.iflag = f >> 9 & 1 }
        self.more = self.more & !may_change | f & MORE & may_change;
    }

    /// After every way into a program, which may be one for 32 bits.
    #[inline]
    fn settle(&mut self) {
        let s = self.machine();
        if s.cpl != 3 { return }
        s.settle();
        // Translated code relies on this.
        if s.narrow { for v in &mut self.gpr[..8] { *v &= 0xffff_ffff } self.rip &= 0xffff_ffff }
    }

    fn push_super(&mut self, v: u64) -> Result<(), Fault> {
        let at = self.gpr[4].wrapping_sub(8);
        self.machine().write_super(at, v)?;
        self.gpr[4] = at;
        Ok(())
    }

    /// Start the guest's handler. `rip` must be where it is to go on afterwards.
    /// `soft`: by an instruction that asks for it, so the privilege for that is checked.
    pub fn deliver(&mut self, f: Fault, soft: bool) -> Result<(), Fault> {
        let flags = self.rflags();
        let (rip, rsp) = (self.rip, self.gpr[4]);
        let s = self.machine();
        let (vector, was) = (f.vector as u64, s.cpl);
        // A 32-bit kernel would have another kind of table. The short time without paging has none.
        if !s.long() { return Err(Fault::general(0)) }
        let bad = Fault::general(vector as u32 * 8 + 2);
        if vector * 16 + 15 > s.idt.limit as u64 { return Err(bad) }
        let gate = s.idt.base.wrapping_add(vector * 16);
        let (lo, hi) = (s.read_super(gate)?, s.read_super(gate.wrapping_add(8))?);
        let (kind, dpl) = (lo >> 40 & 15, (lo >> 45 & 3) as u8);
        if lo >> 47 & 1 == 0 || kind != 14 && kind != 15 || soft && dpl < was { return Err(bad) }
        let cs = (lo >> 16) as u16;
        let code = s.descriptor(cs, 0)?;
        if code >> 53 & 1 == 0 { return Err(Fault::general(cs as u32 & !3)) }
        let new = (code >> 45 & 3) as u8;
        let stack = match lo >> 32 & 7 {
            0 if new == was => rsp,
            0 => s.read_super(s.tss.base.wrapping_add(4 + 8 * new as u64))?,
            n => s.read_super(s.tss.base.wrapping_add(0x1c + 8 * n))?,
        };
        let (old_cs, old_ss) = (s.sel[1], s.sel[2]);
        s.cpl = new;
        self.gpr[4] = stack & !15;
        let all = [old_ss as u64, rsp, flags, old_cs as u64, rip];
        let pushed = all.into_iter().chain(f.error.map(u64::from)).try_for_each(|v| self.push_super(v));
        if let Err(e) = pushed {
            self.gpr[4] = rsp;
            self.machine().cpl = was;
            return Err(e);
        }
        let s = self.machine();
        s.sel[1] = cs & !3 | new as u16;
        s.narrow = false;
        if new != was { s.sel[2] = new as u16 }
        if f.vector == 14 { s.cr2 = f.address }
        s.halted = false;
        s.shadow = false;
        if kind == 14 { self.iflag = 0 }
        self.more &= !(1 << 8 | 1 << 14 | 1 << 16);
        self.rip = lo & 0xffff | lo >> 32 & 0xffff_0000 | hi << 32;
        Ok(())
    }

    /// `deliver` with what follows if that fails as well. False: the processor has shut down.
    pub fn raise(&mut self, f: Fault) -> bool {
        self.deliver(f, false).is_ok() || self.deliver(Fault { vector: 8, error: Some(0), address: 0 }, false).is_ok()
    }

    /// Back from a handler, or into a program for the first time. There are `size` bytes for each value.
    fn iret(&mut self, size: u64) -> Result<(), Fault> {
        let sp = self.gpr[4];
        let s = self.machine();
        let (was, narrow) = (s.cpl, s.narrow);
        let mut read = |k: u64| s.read_as(sp.wrapping_add(size * k), size as usize);
        let (rip, cs, flags) = (read(0)?, read(1)?, read(2)?);
        // 32-bit code that returns to its own level has no stack there.
        let stack = if narrow && (cs & 3) as u8 == was { None } else { Some((read(3)?, read(4)?)) };
        s.enter(cs as u16)?;
        if let Some((_, ss)) = stack { s.sel[2] = ss as u16 }
        // What a program cannot change by itself.
        let may = MORE & !(3 << 12) | if was == 0 { 1 << 9 | 3 << 12 } else { 0 };
        // The upper half of the flags has nothing, but 32 bits do not say so.
        self.set_all_flags(flags, may);
        self.gpr[4] = stack.map_or(sp.wrapping_add(3 * size), |s| s.0);
        self.rip = rip;
        self.settle();
        Ok(())
    }
}

impl Sys {
    /// Is it in long mode, where paging is always on?
    pub fn long(&self) -> bool { self.efer & 1 << 10 != 0 }
    /// Load CS for code of the same or lower privilege.
    fn enter(&mut self, cs: u16) -> Result<(), Fault> {
        let bad = Err(Fault::general(cs as u32 & !3));
        let d = self.descriptor(cs, 0)?;
        if (cs & 3) < self.cpl as u16 || d >> 43 & 3 != 3 { return bad }
        if d >> 47 & 1 == 0 { return Err(Fault { vector: 11, error: Some(cs as u32 & !3), address: 0 }) }
        let narrow = !self.long() || d >> 53 & 1 == 0;
        if narrow && d >> 54 & 1 == 0 { eprintln!("sphyrna: 16-bit code in a machine is not supported"); return bad }
        if narrow && (base_of(d) != 0 || limit_of(d) != u32::MAX) { eprintln!("sphyrna: 32-bit code that does not begin at address 0 is not supported"); return bad }
        self.narrow = narrow;
        self.sel[1] = cs;
        self.cpl = (cs & 3) as u8;
        Ok(())
    }
    /// The same for a jump or a call, which stays at its level whatever the selector asks for.
    fn jump(&mut self, cs: u16) -> Result<(), Fault> { self.enter(cs & !3 | self.cpl as u16) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sphyrna_mem::Bus;
    use iced_x86::{Decoder, DecoderOptions};

    /// A device that gives back the address, and remembers the last write.
    struct Echo(Arc<std::sync::Mutex<(u64, u64)>>);
    impl Bus for Echo {
        fn read(&mut self, at: u64, _: usize) -> u64 { at }
        fn write(&mut self, at: u64, _: usize, v: u64) { *self.0.lock().unwrap() = (at, v) }
        fn over(&self) -> Option<sphyrna_mem::End> { None }
        fn poll(&mut self) -> bool { false }
        fn sleep(&mut self) {}
    }
    impl PcBus for Echo {
        fn port_in(&mut self, _: u16, _: usize) -> u32 { 7 }
        fn port_out(&mut self, _: u16, _: usize, _: u32) {}
        fn msr_read(&mut self, _: u32) -> Option<u64> { None }
        fn msr_write(&mut self, _: u32, _: u64) -> Option<()> { None }
        fn interrupt(&mut self) -> Option<u8> { None }
    }

    const DEVICE: u64 = 0xf000_0000;
    /// Virtual 0x40_0000 + n pages is physical 0x10_0000 + n pages, for programs. The first 1 GiB is also at
    /// the start of the upper half, for the kernel, and a device at 0x50_0000.
    fn machine() -> (Cpu, Arc<std::sync::Mutex<(u64, u64)>>) {
        let ram = Arc::new(Ram::new(4 << 20).unwrap());
        let w = |at: u64, v: u64| ram.write(at, v);
        w(0x1000, 0x2007);
        w(0x1800, 0x5003);
        w(0x2000, 0x3007);
        w(0x3010, 0x4007);
        for k in 0..16 { w(0x4000 + 8 * k, 0x10_0007 + 0x1000 * k) }
        w(0x4000 + 8 * 9, 0); // not there
        w(0x4000 + 8 * 10, 0x10_a005); // read only
        w(0x4800, DEVICE | 7);
        w(0x5000, 0x83 | 1 << 8);
        // GDT: code and data for the kernel, data and code for programs. IDT: vectors 13 and 14.
        for (k, d) in [0u64, 0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff, 0, 0x00cf_f300_0000_ffff, 0x00af_fb00_0000_ffff].iter().enumerate() { w(0x6000 + 8 * k as u64, *d) }
        for v in [13, 14] { w(0x7000 + 16 * v, 0x10 << 16 | 0x8e00 << 32 | 0x8000 + v); w(0x7008 + 16 * v, 0xffff_8000) }
        ram.write(0x8004, 0x9000u32);
        ram.write(0x8008, 0xffff_8000u32);
        let said = Arc::new(std::sync::Mutex::new((0, 0)));
        let mut s = Sys::new(ram, Box::new(Echo(said.clone())), 0x1000);
        s.gdt = Table { base: HIGH + 0x6000, limit: 0x37 };
        s.idt = Table { base: HIGH + 0x7000, limit: 0xfff };
        s.tss = Table { base: HIGH + 0x8000, limit: 0x67 };
        s.cpl = 3;
        s.sel = [0, 0x33, 0x2b, 0, 0, 0];
        (Cpu { sys: Some(Box::new(s)), rip: 0x40_0000, ..Cpu::default() }, said)
    }
    const HIGH: u64 = 0xffff_8000_0000_0000;

    impl Cpu { fn iret_for_test(&mut self) { self.iret(8).unwrap() } }

    fn run(c: &mut Cpu, code: &[u8]) -> Result<(), Fault> {
        let i = Decoder::with_ip(64, code, c.rip, DecoderOptions::NONE).decode();
        assert_eq!(i.len(), code.len());
        step(c, &i)
    }

    #[test]
    fn page_faults_say_what_was_wrong() {
        let (mut c, _) = machine();
        for (at, write, want) in [(0x40_9000u64, false, 4), (0x40_9000, true, 6), (0x40_a000, true, 7), (HIGH + 0x1000, false, 5), (0x60_0000, false, 4)] {
            assert_eq!(c.machine().probe(at, 8, write), Err(Fault::page(at, want)));
        }
        assert_eq!(c.machine().probe(0x40_a000, 8, false), Ok(()));
        // The part on the page that is there comes first.
        assert_eq!(c.machine().probe(0x40_8ffc, 8, true), Err(Fault::page(0x40_9000, 6)));
        assert_eq!(c.machine().probe(1 << 47, 8, true), Err(Fault::general(0)));
        c.machine().cpl = 0;
        c.machine().probe(HIGH + 0x1000, 8, true).unwrap();
        // Accessed and dirty.
        assert_eq!(c.machine().ram.read::<u64>(0x5000) & 0x60, 0x60);
    }

    #[test]
    fn memory_across_pages_and_devices() {
        let (mut c, said) = machine();
        c.gpr[3] = 0x40_1ffd;
        c.gpr[0] = 0x1122_3344_5566_7788;
        run(&mut c, &[0x48, 0x89, 0x03]).unwrap(); // mov [rbx], rax
        assert_eq!(c.machine().ram.read::<u32>(0x10_2000), 0x2233_4455);
        c.rip = 0x40_0000;
        run(&mut c, &[0x48, 0x8b, 0x0b]).unwrap(); // mov rcx, [rbx]
        assert_eq!(c.gpr[1], c.gpr[0]);
        c.gpr[3] = 0x50_0010;
        run(&mut c, &[0x8b, 0x0b]).unwrap(); // mov ecx, [rbx]
        assert_eq!(c.gpr[1], DEVICE + 0x10);
        run(&mut c, &[0x89, 0x03]).unwrap();
        assert_eq!(*said.lock().unwrap(), (DEVICE + 0x10, 0x5566_7788));
        assert!(c.machine().touched.get());
    }

    #[test]
    fn a_fault_changes_nothing_and_comes_back() {
        let (mut c, _) = machine();
        (c.gpr[4], c.gpr[3]) = (0x40_1000, 0x40_9000);
        let before = c.gpr;
        let f = run(&mut c, &[0xff, 0x33]).unwrap_err(); // push [rbx]
        assert_eq!((f, c.gpr, c.rip), (Fault::page(0x40_9000, 4), before, 0x40_0000));
        c.deliver(f, false).unwrap();
        assert_eq!((c.rip, c.gpr[4], c.iflag), (0xffff_8000_0000_8000 + 14, HIGH + 0x9000 - 48, 0));
        assert_eq!((c.machine().cpl, c.machine().cr2, c.machine().sel[1]), (0, 0x40_9000, 0x10));
        c.gpr[4] += 8;
        run(&mut c, &[0x48, 0xcf]).unwrap(); // iretq
        assert_eq!((c.gpr, c.rip, c.iflag), (before, 0x40_0000, 1));
        assert_eq!(c.machine().cpl, 3);
        assert_eq!(run(&mut c, &[0xfa]), Err(Fault::general(0))); // cli
    }

    /// Run what is at `rip` until it waits, or for so many instructions.
    fn go(c: &mut Cpu, most: usize) -> Result<usize, Fault> {
        let mut d = run::Decoded::default();
        for n in 0..most {
            if c.machine().halted { return Ok(n) }
            if std::mem::take(&mut c.machine().forget) { d.moved() }
            let p = d.place(c)?;
            let i = d.at(c, p)?;
            step(c, &i)?;
        }
        Ok(most)
    }
    /// For the kernel: 32-bit code at 0x38, and for programs at 0x23 in the table of `machine`, where data is at 0x2b and 64-bit code at 0x33.
    fn with_narrow() -> (Cpu, Arc<std::sync::Mutex<(u64, u64)>>) {
        let (mut c, said) = machine();
        let s = c.machine();
        s.ram.write(0x6020, 0x00cf_fb00_0000_ffffu64);
        s.ram.write(0x6038, 0x00cf_9b00_0000_ffffu64);
        s.gdt.limit = 0x3f;
        (c, said)
    }

    /// What Linux does before it changes the kind of its page tables: 32-bit code, paging off and on, and back.
    #[test]
    fn a_moment_without_paging() {
        let (mut c, _) = with_narrow();
        const CODE: [u8; 72] = [
            0x6a, 0x38, 0x68, 0x09, 0x10, 0x0a, 0, 0x48, 0xcb,  // push 0x38; push narrow; retfq
            0x0f, 0x20, 0xc0, 0x0f, 0xba, 0xf0, 31, 0x0f, 0x22, 0xc0, // narrow: mov eax, cr0; btr eax, 31; mov cr0, eax
            0xc7, 0x05, 0, 0x20, 0x0a, 0, 0x78, 0x56, 0x34, 0x12, // mov dword ptr [0xa2000], 0x12345678
            0x51, 0xb9, 0x80, 0, 0, 0xc0, 0x0f, 0x32, 0x89, 0xc3, 0x59, // push ecx; mov ecx, 0xc0000080; rdmsr; mov ebx, eax; pop ecx
            0xb8, 0x20, 0, 0, 0, 0x0f, 0x22, 0xe0,              // mov eax, 0x20; mov cr4, eax
            0x6a, 0x10, 0x68, 0x40, 0x10, 0x0a, 0,              // push 0x10; push wide
            0xb8, 1, 0, 0, 0x80, 0x0f, 0x22, 0xc0, 0xcb,        // mov eax, 0x80000001; mov cr0, eax; retf
            0x48, 0xc7, 0xc7, 1, 0, 0, 0, 0xf4,                 // wide: mov rdi, 1; hlt
        ];
        // The first 2 MiB are where they are.
        c.machine().ram.write(0x3000, 0x83u64);
        c.machine().ram.write_bytes(0xa_1000, &CODE);
        (c.machine().cpl, c.rip, c.gpr[4], c.gpr[1]) = (0, 0xa_1000, 0xa_3000, 0x7777);
        assert_eq!(go(&mut c, 100), Ok(21));
        let (ebx, rest) = (c.gpr[3], (c.gpr[1], c.gpr[4], c.gpr[7], c.rip));
        assert_eq!(rest, (0x7777, 0xa_3000, 1, 0xa_1048));
        let s = c.machine();
        // While paging was off long mode was wanted but not there.
        assert_eq!((ebx & 1 << 8, ebx & 1 << 10, s.long(), s.narrow, s.sel[1]), (1 << 8, 0, true, false, 0x10));
        assert_eq!(s.ram.read::<u32>(0xa_2000), 0x1234_5678);
        // 64-bit code cannot switch paging off.
        c.gpr[0] = 1;
        assert_eq!(run(&mut c, &[0x0f, 0x22, 0xc0]), Err(Fault::general(0)));
    }

    /// A 32-bit program: its stack, its addresses, and its way into the kernel and back.
    #[test]
    fn a_narrow_program() {
        let (mut c, _) = with_narrow();
        let ram = c.machine().ram.clone();
        // iretq to 0x23:0x401000.
        for (k, v) in [0x40_1000u64, 0x23, 0x202, 0x40_3000, 0x2b].into_iter().enumerate() { ram.write(0x9800 + 8 * k as u64, v) }
        (c.machine().cpl, c.machine().narrow, c.gpr[4]) = (0, false, HIGH + 0x9800);
        ram.write_bytes(0x10_1000, &[
            0x60,                                   // pushad
            0x6a, 0xfe, 0x58,                       // push -2; pop eax
            0x41,                                   // inc ecx
            0x65, 0x8b, 0x15, 0x14, 0, 0, 0,        // mov edx, gs:[0x14]
            0x8b, 0x5c, 0xb5, 0xfc,                 // mov ebx, [ebp + esi * 4 - 4]
            0xc8, 16, 0, 0, 0xc9,                   // enter 16, 0; leave
            0xe8, 1, 0, 0, 0, 0xf4,                 // call 1f; hlt
            0xc7, 0x04, 0x24, 0x23, 0x10, 0x40, 0, 0xc3, // 1: mov dword ptr [esp], 2f; ret
            0xcd, 0x0d,                             // 2: int 13
            0x61, 0x90,                             // popad; nop
        ]);
        c.iret_for_test();
        assert_eq!((c.machine().narrow, c.machine().cpl, c.rip, c.gpr[4]), (true, 3, 0x40_1000, 0x40_3000));
        (c.gs, c.gpr[1], c.gpr[5], c.gpr[6]) = (0x40_4000, 0xffff_ffff, 0x40_5008, 0xffff_ffff);
        ram.write(0x10_4014, 0xcafe_f00du32);
        // The index is -1, and the sum goes around at 32 bits.
        ram.write(0x10_5000, 0x1357_2468u32);
        let before = c.gpr;
        // The gate lets programs in.
        ram.write(0x7000 + 16 * 13, 0x10u64 << 16 | 0xee00 << 32 | 0x8000 + 13);
        assert_eq!(go(&mut c, 12), Ok(12));
        assert_eq!((c.gpr[0], c.gpr[1], c.gpr[2], c.gpr[3]), (0xffff_fffe, 0, 0xcafe_f00d, 0x1357_2468));
        // In the kernel, which has 64 bits again, and knows where to go back to.
        assert_eq!((c.rip, c.machine().narrow, c.machine().cpl), (HIGH + 0x8000 + 13, false, 0));
        let saved: [u64; 5] = std::array::from_fn(|k| ram.read(0x9000 - 40 + 8 * k as u64));
        assert_eq!((saved[0], saved[1], saved[3], saved[4]), (0x40_1025, 0x23, 0x40_3000 - 32, 0x2b));
        c.iret_for_test();
        assert_eq!(go(&mut c, 2), Ok(2));
        assert_eq!((c.gpr, c.rip, c.machine().narrow), (before, 0x40_1027, true));
    }

    #[test]
    fn strings_of_narrow_code() {
        let (mut c, _) = with_narrow();
        let ram = c.machine().ram.clone();
        (c.machine().narrow, c.machine().sel[1]) = (true, 0x23);
        for k in 0..64u64 { ram.write(0x10_1000 + k, k as u8) }
        ram.write_bytes(0x10_0000, &[0xf3, 0xa4, 0x67, 0xe2, 0xfd, 0xe3, 0]); // rep movsb; 1: loop (cx) 1b; jecxz +0
        (c.gpr[6], c.gpr[7], c.gpr[1]) = (0x40_1000, 0x40_2001, 40);
        go(&mut c, 1).unwrap();
        assert_eq!((c.gpr[6], c.gpr[7], c.gpr[1]), (0x40_1028, 0x40_2029, 0));
        for k in 0..41u64 { assert_eq!(ram.read::<u8>(0x10_2001 + k), if k < 40 { k as u8 } else { 0 }) }
        // Only the lower half of ECX counts here.
        (c.gpr[1], c.rip) = (0x5_0003, 0x40_0002);
        assert_eq!(go(&mut c, 3), Ok(3));
        assert_eq!((c.gpr[1], c.rip), (0x5_0000, 0x40_0005));
    }

    #[test]
    fn fast_ways_into_the_kernel() {
        let (mut c, _) = with_narrow();
        let ram = c.machine().ram.clone();
        ram.write_bytes(0x10_0000, &[0x0f, 0x34]); // sysenter
        ram.write_bytes(0x8100, &[0x0f, 0x07]); // sysretd
        let s = c.machine();
        (s.narrow, s.sel[1]) = (true, 0x23);
        s.sysenter = [0x10, HIGH + 0x9000, HIGH + 0x8100];
        s.star = 0x23 << 48 | 0x10 << 32;
        (c.gpr[1], c.gpr[11]) = (0xffff_ffff_0040_0002, 0x202);
        go(&mut c, 1).unwrap();
        assert_eq!((c.rip, c.gpr[4], c.iflag), (HIGH + 0x8100, HIGH + 0x9000, 0));
        assert_eq!((c.machine().cpl, c.machine().narrow, c.machine().sel[1], c.machine().sel[2]), (0, false, 0x10, 0x18));
        go(&mut c, 1).unwrap();
        assert_eq!((c.rip, c.iflag, c.machine().cpl, c.machine().narrow, c.machine().sel[1], c.machine().sel[2]), (0x40_0002, 1, 3, true, 0x23, 0x2b));
    }

    #[test]
    fn strings_stop_at_the_fault() {
        let (mut c, _) = machine();
        (c.gpr[6], c.gpr[7], c.gpr[1]) = (0x40_1000, 0x40_8000 - 16, 0x2000);
        let f = run(&mut c, &[0xf3, 0xa4]).unwrap_err(); // rep movsb
        assert_eq!((f, c.gpr[7], c.gpr[1]), (Fault::page(0x40_9000, 6), 0x40_9000, 0x2000 - 0x1010));
    }

    #[test]
    fn address_spaces_keep_their_entries() {
        let (mut c, _) = machine();
        let s = c.machine();
        s.cr4 |= 1 << 17;
        s.ram.write(0x1_1000, 0u64);
        s.probe(0x40_1000, 8, false).unwrap();
        s.set_cr3(0x1_1000 | 5);
        assert!(s.host(0x40_1000, 8, false).is_none());
        assert_eq!(s.probe(0x40_1000, 8, false), Err(Fault::page(0x40_1000, 4)));
        s.set_cr3(0x1000 | 1 << 63);
        assert!(s.host(0x40_1000, 8, false).is_some());
        s.set_cr3(0x1000);
        assert!(s.host(0x40_1000, 8, false).is_none());
        // A write to a page with code goes the long way, and is reported.
        s.probe(0x40_1000, 8, true).unwrap();
        s.protect(0x101);
        assert!(s.host(0x40_1000, 8, true).is_none());
        s.probe(0x40_1000, 8, true).unwrap();
        s.store(0x40_1000, 8, 1);
        assert_eq!(s.ram.take_changed(), [0x101]);
    }
}
