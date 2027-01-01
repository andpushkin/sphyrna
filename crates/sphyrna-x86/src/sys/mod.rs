//! What a processor has beyond the state of a program: control registers, page tables,
//! exceptions and interrupts, and the instructions for them. Kernels can have 64, 32 or 16 bits; `legacy` is for the latter two.
mod legacy;
mod mmu;
pub mod run;
mod system;

pub use crate::numbers::{lut_slot, LUT_BITS, TLB_BITS};
use crate::numbers::{base_of, limit_of};
use crate::segments::{How, Segment, CS, SS};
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
    pub cr0: u64, pub cr2: u64, pub cr3: u64, pub cr4: u64, pub cr8: u64,
    pub efer: u64, pub star: u64, pub lstar: u64, pub cstar: u64, pub sfmask: u64,
    pub sysenter: [u64; 3],
    pub pat: u64, pub tsc_aux: u64, pub misc_enable: u64,
    /// What the guest's counter is ahead of `clock::now`.
    pub tsc_ahead: u64,
    pub tsc_adjust: u64,
    pub dr: [u64; 8],
    pub gdt: Table, pub idt: Table,
    pub ldt: Table, pub ldt_sel: u16,
    pub tss: Table, pub tss_sel: u16,
    /// The task's segment is one for 32 bits, not 16. In long mode there is only one kind.
    tss_wide: bool,
    /// No interrupt before the next instruction is over: the one before was `sti`.
    pub shadow: bool,
    /// Waits for an interrupt after `hlt`.
    pub halted: bool,
    /// Which processor this is, and of how many.
    pub number: usize,
    pub of: usize,
    /// Waits until another processor starts it.
    pub parked: bool,
    /// An interrupt that cannot be kept out waits, and whether the handler of one runs, which no other can interrupt.
    pub nmi: bool,
    pub in_nmi: bool,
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
    /// Regions of 2 MiB and of 1 GiB with entries made from large pages.
    large: HashSet<u64>,
    giant: HashSet<u64>,
    /// Virtual pages that code was run from.
    executed: HashSet<u64>,
    soft_code: bool,
    /// What `Crew::times` was.
    times: u64,
    info: Option<Box<iced_x86::InstructionInfoFactory>>,
}

impl Clone for Sys {
    fn clone(&self) -> Self { panic!("a machine's processor cannot be copied") }
}

impl Sys {
    /// In 64-bit mode with paging, as a loader leaves the processor for a kernel.
    pub fn new(ram: Arc<Ram>, bus: Box<dyn PcBus>, cr3: u64) -> Sys {
        let (number, of) = bus.number();
        Sys {
            number, of, parked: number > 0, nmi: false, in_nmi: false,
            ram, bus: RefCell::new(bus), touched: Cell::new(false), tables: Tables::new(),
            cpl: 0, cr0: 0x8005_0033, cr2: 0, cr3, cr4: 0x6a0, cr8: 0,
            efer: 0xd01, star: 0, lstar: 0, cstar: 0, sfmask: 0, sysenter: [0; 3],
            pat: 0x0007_0406_0007_0406, tsc_aux: 0, misc_enable: 1, tsc_ahead: 0, tsc_adjust: 0,
            dr: [0, 0, 0, 0, 0, 0, 0xffff_0ff0, 0x400],
            gdt: Table::default(), idt: Table::default(), ldt: Table::default(), ldt_sel: 0, tss: Table::default(), tss_sel: 0, tss_wide: true,
            shadow: false, halted: false, fault: None, forget: false,
            asid: 2, next_asid: 3, by_pcid: { let mut v = vec![0; 4096]; v[0] = 2; v }, kinds: vec![0; 4096], soft: vec![], large: HashSet::new(), giant: HashSet::new(),
            executed: HashSet::new(), soft_code: false, times: 0, info: Some(Box::new(iced_x86::InstructionInfoFactory::new())),
        }
    }
    pub fn tsc(&self) -> u64 { sphyrna_mem::clock::now().wrapping_add(self.tsc_ahead) }

    pub(crate) fn descriptor(&mut self, sel: u16, n: u64) -> Result<u64, Fault> {
        let t = if sel & 4 != 0 { self.ldt } else { self.gdt };
        let at = (sel & !7) as u64 + 8 * n;
        if at + 7 > t.limit as u64 { return Err(Fault::general(sel as u32 & !3)) }
        self.read_super(t.base.wrapping_add(at))
    }
    /// What a selector for a task or for a local table stands for.
    fn table(&mut self, sel: u16) -> Result<Table, Fault> {
        if sel & !3 == 0 { return Ok(Table::default()) }
        let lo = self.descriptor(sel, 0)?;
        let hi = if self.long() { self.descriptor(sel, 1)? } else { 0 };
        Ok(Table { base: base_of(lo) | hi << 32, limit: limit_of(lo) })
    }
}
impl Cpu {
    /// As after power on, but with the first instruction below 1 MiB: in real mode, at F000:FFF0.
    pub fn power_on(ram: Arc<Ram>, bus: Box<dyn PcBus>) -> Cpu {
        let mut c = Cpu { sys: Some(Box::new(Sys::new(ram, bus, 0))), ..Cpu::default() };
        c.init();
        c
    }
    /// What INIT does: the same, but clocks and numbers with a point stay.
    pub fn init(&mut self) {
        let s = self.machine();
        (s.cr0, s.cr2, s.cr3, s.cr4, s.cr8, s.efer, s.cpl) = (0x10, 0, 0, 0, 0, 0, 0);
        s.dr = [0, 0, 0, 0, 0, 0, 0xffff_0ff0, 0x400];
        (s.gdt, s.ldt, s.tss) = (Table::default(), Table::default(), Table::default());
        s.idt = Table { base: 0, limit: 0x3ff };
        (s.ldt_sel, s.tss_sel, s.tss_wide) = (0, 0, true);
        (s.shadow, s.halted, s.fault, s.nmi, s.in_nmi) = (false, false, None, false, false);
        s.flush_all();
        self.gpr = [0; 16];
        self.set_all_flags(2, !0);
        self.seg = [Segment { sel: 0, rights: 0x93, limit: 0xffff, base: 0 }; 6];
        self.begin(0xf000, 0xfff0);
    }
    /// Go on in this segment, with code for 16 bits.
    fn begin(&mut self, sel: u16, rip: u64) {
        self.seg[CS] = Segment { sel, rights: 0x9b, limit: 0xffff, base: (sel as u64) << 4 };
        self.rip = rip;
        self.update();
    }
    /// What another processor wants.
    fn answer(&mut self, call: sphyrna_mem::Call) {
        use sphyrna_mem::Call;
        match call {
            Call::Nmi => self.machine().nmi = true,
            Call::Init => { self.init(); self.machine().parked = true }
            Call::Start(page) => if std::mem::take(&mut self.machine().parked) { self.begin((page as u16) << 8, 0) },
        }
    }

    /// The part for a whole machine. Only for code that runs in one.
    pub fn machine(&mut self) -> &mut Sys { self.sys.as_mut().expect("no machine") }

    pub(crate) fn set_all_flags(&mut self, f: u64, may_change: u64) {
        self.set_rflags(f);
        if may_change & 1 << 9 != 0 { self.iflag = f >> 9 & 1 }
        self.more = self.more & !may_change | f & MORE & may_change;
    }

    /// After every way into other code, which may be for 32 bits.
    #[inline]
    pub(crate) fn settle(&mut self) {
        let bits = self.bits;
        if let Some(s) = &mut self.sys { if s.cpl == 3 { s.settle(bits) } }
        // Translated code relies on this.
        if bits != 64 { for v in &mut self.gpr[..8] { *v &= 0xffff_ffff } self.rip &= 0xffff_ffff }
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
        if !self.machine().long() { return self.deliver_old(f, soft) }
        let flags = self.rflags();
        let (rip, rsp) = (self.rip, self.gpr[4]);
        let (old_cs, old_ss) = (self.seg[CS].sel, self.seg[SS].sel);
        let s = self.machine();
        let (vector, was) = (f.vector as u64, s.cpl);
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
        s.cpl = new;
        self.gpr[4] = stack & !15;
        let all = [old_ss as u64, rsp, flags, old_cs as u64, rip];
        let pushed = all.into_iter().chain(f.error.map(u64::from)).try_for_each(|v| self.push_super(v));
        if let Err(e) = pushed {
            self.gpr[4] = rsp;
            self.machine().cpl = was;
            return Err(e);
        }
        self.seg[CS] = Segment { sel: cs & !3 | new as u16, ..Segment::of(cs, code) };
        (self.bits, self.flat) = (64, true);
        if new != was { self.seg[SS] = Segment::flat(new as u16, 0) }
        let s = self.machine();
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
    pub(crate) fn iret(&mut self, size: u64, next: u64) -> Result<(), Fault> {
        if self.bits != 64 { return self.iret_old(size as usize, next) }
        let sp = self.gpr[4];
        let s = self.machine();
        s.in_nmi = false;
        let was = s.cpl;
        let mut v = [0; 5];
        for (k, v) in v.iter_mut().enumerate() { *v = s.read_as(sp.wrapping_add(size * k as u64), size as usize)? }
        let [rip, cs, flags, rsp, ss] = v;
        let old = self.seg;
        self.enter(cs as u16, How::Return)?;
        let now = self.cpl();
        if self.bits == 64 { self.seg[SS] = Segment::flat(ss as u16, 0xc093 | (now as u16) << 5) }
        else if let Err(e) = self.return_stack(ss as u16) {
            self.seg = old;
            self.machine().cpl = was;
            self.update();
            return Err(e);
        } else if now != was { self.leave_segments() }
        // What a program cannot change by itself.
        let may = MORE & !(3 << 12) | if was == 0 { 1 << 9 | 3 << 12 } else { 0 };
        // The upper half of the flags has nothing, but 32 bits do not say so.
        self.set_all_flags(flags, may);
        self.gpr[4] = rsp;
        self.rip = rip;
        self.settle();
        Ok(())
    }
}

impl Sys {
    /// Is it in long mode, where paging is always on?
    pub fn long(&self) -> bool { self.efer & 1 << 10 != 0 }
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
        (Cpu { sys: Some(Box::new(s)), rip: 0x40_0000, ..Cpu::default() }, said)
    }
    const HIGH: u64 = 0xffff_8000_0000_0000;

    impl Cpu { fn iret_for_test(&mut self) { self.iret(8, 0).unwrap() } }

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
        assert_eq!((c.machine().cpl, c.machine().cr2, c.seg[1].sel), (0, 0x40_9000, 0x10));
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

    fn as_narrow(c: &mut Cpu) {
        let n = Cpu::narrow_program();
        (c.seg, c.bits, c.flat) = (n.seg, n.bits, n.flat);
    }

    /// From power on to protected mode, with segments that are not all of memory, and with code of 16 bits in between.
    #[test]
    fn real_mode_and_segments() {
        const CODE: [u8; 89] = [
            0xbc, 0, 0x70, 0xcd, 0x21,                           // mov sp, 0x7000; int 0x21
            0xb8, 0, 9, 0x8e, 0xc0,                              // mov ax, 0x900; mov es, ax
            0x26, 0xc7, 6, 0x10, 0, 0x78, 0x56,                  // mov word ptr es:[0x10], 0x5678
            0x66, 0x0f, 1, 0x16, 0, 6,                           // lgdtd [0x600]
            0x0f, 0x20, 0xc0, 0x0c, 1, 0x0f, 0x22, 0xc0,         // mov eax, cr0; or al, 1; mov cr0, eax
            0x66, 0xea, 0x27, 0x7c, 0, 0, 8, 0,                  // jmp 8:wide
            0x66, 0xb8, 0x10, 0, 0x8e, 0xd8,                     // wide: mov ax, 0x10; mov ds, ax
            0x66, 0xb8, 0x18, 0, 0x8e, 0xd0, 0x8e, 0xc0,         // mov ax, 0x18; mov ss, ax; mov es, ax
            0xbc, 0, 0x70, 0, 0,                                 // mov esp, 0x7000
            0x8b, 0x0d, 0x10, 0, 0, 0,                           // mov ecx, [0x10]
            0x26, 0x8b, 0x15, 0x10, 0x90, 0, 0,                  // mov edx, es:[0x9010]
            0x9a, 0, 0, 0, 0, 0x20, 0,                           // call 0x20:0
            0xa1, 0x1d, 0, 0, 0, 0xf4,                           // mov eax, [0x1d]; hlt
            0xbe, 0xcd, 0xab, 0x66, 0xcb,                        // at 0x20:0, with 16 bits: mov si, 0xabcd; retfd
        ];
        let ram = Arc::new(Ram::new(4 << 20).unwrap());
        ram.write_bytes(0xf_fff0, &[0xea, 0, 0x7c, 0, 0]); // jmp 0:0x7c00
        ram.write_bytes(0x7c00, &CODE);
        ram.write(0x21 * 4, 0x0050_0004u32);
        ram.write_bytes(0x504, &[0xbb, 0x34, 0x12, 0xcf]); // mov bx, 0x1234; iret
        ram.write(0x600, 0x27u64 | 0x800 << 16);
        // All of memory as code and as data, 32 bytes at 0x9000, and the end of the code above for 16 bits.
        for (k, d) in [0x00cf_9b00_0000_ffffu64, 0x0040_9300_9000_001f, 0x00cf_9300_0000_ffff, 0x0000_9b00_7c54_ffff].into_iter().enumerate() { ram.write(0x808 + 8 * k as u64, d) }
        let mut c = Cpu::power_on(ram, Box::new(Echo(Default::default())));
        assert_eq!((c.bits, c.flat, c.code_at()), (16, false, 0xf_fff0));
        assert_eq!(go(&mut c, 50), Err(Fault::general(0)));
        // It wanted one byte more than the segment has, and nothing has changed.
        assert_eq!((c.bits, c.flat, c.rip, c.gpr[0]), (32, false, 0x7c4e, 0x18));
        assert_eq!((c.gpr[1], c.gpr[2], c.gpr[3], c.gpr[4], c.gpr[6]), (0x5678, 0x5678, 0x1234, 0x7000, 0xabcd));
        assert_eq!((c.seg[1].sel, c.seg[3].base, c.seg[3].limit), (8, 0x9000, 0x1f));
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
        assert_eq!((ebx & 1 << 8, ebx & 1 << 10, s.long()), (1 << 8, 0, true));
        assert_eq!(s.ram.read::<u32>(0xa_2000), 0x1234_5678);
        assert_eq!((c.bits, c.seg[1].sel), (64, 0x10));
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
        (c.machine().cpl, c.gpr[4]) = (0, HIGH + 0x9800);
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
        assert_eq!((c.bits, c.machine().cpl, c.rip, c.gpr[4]), (32, 3, 0x40_1000, 0x40_3000));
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
        assert_eq!((c.rip, c.bits, c.machine().cpl), (HIGH + 0x8000 + 13, 64, 0));
        let saved: [u64; 5] = std::array::from_fn(|k| ram.read(0x9000 - 40 + 8 * k as u64));
        assert_eq!((saved[0], saved[1], saved[3], saved[4]), (0x40_1025, 0x23, 0x40_3000 - 32, 0x2b));
        c.iret_for_test();
        assert_eq!(go(&mut c, 2), Ok(2));
        assert_eq!((c.gpr, c.rip, c.bits), (before, 0x40_1027, 32));
    }

    #[test]
    fn strings_of_narrow_code() {
        let (mut c, _) = with_narrow();
        let ram = c.machine().ram.clone();
        as_narrow(&mut c);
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
        as_narrow(&mut c);
        let s = c.machine();
        s.sysenter = [0x10, HIGH + 0x9000, HIGH + 0x8100];
        s.star = 0x23 << 48 | 0x10 << 32;
        (c.gpr[1], c.gpr[11]) = (0xffff_ffff_0040_0002, 0x202);
        go(&mut c, 1).unwrap();
        assert_eq!((c.rip, c.gpr[4], c.iflag), (HIGH + 0x8100, HIGH + 0x9000, 0));
        assert_eq!((c.machine().cpl, c.bits, c.seg[1].sel, c.seg[2].sel), (0, 64, 0x10, 0x18));
        go(&mut c, 1).unwrap();
        assert_eq!((c.rip, c.iflag, c.machine().cpl, c.bits, c.seg[1].sel, c.seg[2].sel), (0x40_0002, 1, 3, 32, 0x23, 0x2b));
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
        assert!(s.ram.has_changed());
        s.ram.changes(|p| assert_eq!(p, 0x101));
    }

    /// One address in a page of 1 GiB stands for all of it, and for nothing else.
    #[test]
    fn flush_of_a_giant_page() {
        let (mut c, _) = machine();
        let s = c.machine();
        s.cpl = 0;
        s.probe(HIGH + 0x1000, 8, false).unwrap();
        s.probe(HIGH + 0x2000, 8, false).unwrap();
        s.probe(0x40_1000, 8, false).unwrap();
        s.forget = false;
        s.flush_page(0x40_3000);
        assert!(!s.forget && s.host(HIGH + 0x1000, 8, false).is_some());
        s.flush_page(0x40_1000);
        assert!(!s.forget && s.host(0x40_1000, 8, false).is_none() && s.host(HIGH + 0x2000, 8, false).is_some());
        s.flush_page(HIGH + 0x5000);
        assert!(s.forget && s.host(HIGH + 0x1000, 8, false).is_none() && s.host(HIGH + 0x2000, 8, false).is_none());
    }

    /// Two processors count in the same place, on a page that is watched, so that they do not write there directly.
    #[test]
    fn locked_on_a_page_with_code() {
        const TIMES: u64 = 20_000;
        let (mut c, _) = machine();
        let ram = c.machine().ram.clone();
        ram.write_bytes(0x10_0000, &[
            0x66, 0xf0, 0xff, 0x47, 2, // 1: lock inc word [rdi+2]
            0x48, 0x8d, 0x58, 1, // 2: lea rbx, [rax+1]
            0x48, 0x8d, 0x4a, 1, // lea rcx, [rdx+1]
            0xf0, 0x48, 0x0f, 0xc7, 0x4f, 16, // lock cmpxchg16b [rdi+16]
            0x75, 0xf0, // jne 2b
            0xff, 0xce, // dec esi
            0x75, 0xe7, // jne 1b
            0xf4, // hlt, which a program may not
        ]);
        ram.watch(0x101, true);
        std::thread::scope(|s| for _ in 0..2 {
            s.spawn(|| {
                let (mut c, _) = machine();
                c.machine().ram = ram.clone();
                (c.rip, c.gpr[6], c.gpr[7], c.gpr[0], c.gpr[2]) = (0x40_0000, TIMES, 0x40_1000, 0, 0);
                assert_eq!(go(&mut c, usize::MAX), Err(Fault::general(0)));
            });
        });
        assert_eq!((ram.read::<u16>(0x10_1002), ram.read::<u64>(0x10_1010), ram.read::<u64>(0x10_1018)), (2 * TIMES as u16, 2 * TIMES, 2 * TIMES));
        assert!(ram.has_changed());
    }
}
