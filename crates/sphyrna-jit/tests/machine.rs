//! The run loop of translated machines, with a kernel of a few instructions. In a process of its own, as it takes the signals.
#![cfg(target_arch = "aarch64")]
use sphyrna_jit::full;
use sphyrna_mem::{Bus, End, PcBus, Ram};
use sphyrna_x86::sys::{Sys, Table};
use sphyrna_x86::Cpu;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

/// A device that interrupts when it is written to. Any port ends the machine.
struct Bell { rung: bool, over: Option<End>, slept: Arc<AtomicBool> }
impl Bus for Bell {
    fn read(&mut self, _: u64, _: usize) -> u64 { 0 }
    fn write(&mut self, _: u64, _: usize, _: u64) { self.rung = true }
    fn over(&self) -> Option<End> { self.over }
    fn poll(&mut self) -> bool { self.rung }
    fn sleep(&mut self) { if self.rung { self.slept.store(true, Relaxed) } }
}
impl PcBus for Bell {
    fn port_in(&mut self, _: u16, _: usize) -> u32 { 0 }
    fn port_out(&mut self, _: u16, _: usize, _: u32) { self.over = Some(End::Off) }
    fn msr_read(&mut self, _: u32) -> Option<u64> { None }
    fn msr_write(&mut self, _: u32, _: u64) -> Option<()> { None }
    fn interrupt(&mut self) -> Option<u8> { std::mem::take(&mut self.rung).then_some(0x20) }
}

/// `sti; hlt` with an interrupt that waits already: the processor must not go to sleep first, as nothing would wake it.
#[test]
fn no_sleep_while_an_interrupt_waits() {
    const HIGH: u64 = 0xffff_8000_0000_0000;
    for interpret in [true, false] {
        let ram = Arc::new(Ram::new(4 << 20).unwrap());
        // The first 1 GiB is at the start of the upper half.
        ram.write(0x1800, 0x5003u64);
        ram.write(0x5000, 0x183u64);
        ram.write(0x6010, 0x00af_9b00_0000_ffffu64);
        ram.write(0x7200, 0x10u64 << 16 | 0x8e00 << 32 | 0x9000);
        ram.write(0x7208, 0xffff_8000u64);
        ram.write_bytes(0x8000, &[0x89, 0x03, 0xfb, 0xf4, 0xeb, 0xfe]); // mov [rbx], eax; sti; hlt; jmp to itself
        ram.write_bytes(0x9000, &[0xe6, 0x01, 0xf4]); // out 1, al; hlt
        let slept = Arc::new(AtomicBool::new(false));
        let mut s = Sys::new(ram, Box::new(Bell { rung: false, over: None, slept: slept.clone() }), 0x1000);
        s.gdt = Table { base: HIGH + 0x6000, limit: 0x17 };
        s.idt = Table { base: HIGH + 0x7000, limit: 0xfff };
        s.sel = [0, 0x10, 0, 0, 0, 0];
        let mut c = Cpu { sys: Some(Box::new(s)), rip: HIGH + 0x8000, iflag: 0, ..Cpu::default() };
        (c.gpr[3], c.gpr[4]) = (HIGH + 0x2000_0000, HIGH + 0xa000);
        let (c, pending) = full::flag(Box::leak(Box::new(c)));
        assert_eq!(full::run(c, pending, interpret), End::Off);
        assert!(!slept.load(Relaxed), "it slept, interpret: {interpret}");
    }
}
