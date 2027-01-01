//! The run loop of translated machines, with a kernel of a few instructions. In a process of its own, as it takes the signals.
#![cfg(target_arch = "aarch64")]
use sphyrna_jit::full;
use sphyrna_mem::{Bus, End, PcBus, Ram};
use sphyrna_x86::sys::{run::interpret as interpret_all, Sys, Table};
use sphyrna_x86::Cpu;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// A device that interrupts when it is written to, or when somebody else says so. Any port ends the machine.
struct Bell { rung: Arc<AtomicBool>, over: Option<End>, slept: Arc<AtomicBool> }
impl Bus for Bell {
    fn read(&mut self, _: u64, _: usize) -> u64 { 0 }
    fn write(&mut self, _: u64, _: usize, _: u64) { self.rung.store(true, SeqCst) }
    fn over(&self) -> Option<End> { self.over }
    fn poll(&mut self) -> bool { self.rung.load(SeqCst) }
    fn sleep(&mut self) { if self.rung.load(SeqCst) { self.slept.store(true, SeqCst) } }
}
impl PcBus for Bell {
    fn port_in(&mut self, _: u16, _: usize) -> u32 { 0 }
    fn port_out(&mut self, _: u16, _: usize, _: u32) { self.over = Some(End::Off) }
    fn msr_read(&mut self, _: u32) -> Option<u64> { None }
    fn msr_write(&mut self, _: u32, _: u64) -> Option<()> { None }
    fn interrupt(&mut self) -> Option<u8> { self.rung.swap(false, SeqCst).then_some(0x20) }
}

const HIGH: u64 = 0xffff_8000_0000_0000;
/// Run this code with a handler for the interrupt that ends the machine. `ring`: how long until the device interrupts by itself.
/// Says whether the processor went to sleep while an interrupt waited.
fn run(code: &[u8], flags: u64, ring: Option<Duration>, interpret: bool) -> bool {
    let ram = Arc::new(Ram::new(4 << 20).unwrap());
    // The first 1 GiB is at the start of the upper half.
    ram.write(0x1800, 0x5003u64);
    ram.write(0x5000, 0x183u64);
    ram.write(0x6010, 0x00af_9b00_0000_ffffu64);
    ram.write(0x7200, 0x10u64 << 16 | 0x8e00 << 32 | 0x9000);
    ram.write(0x7208, 0xffff_8000u64);
    ram.write_bytes(0x8000, code);
    ram.write_bytes(0x9000, &[0xe6, 0x01, 0xf4]); // out 1, al; hlt
    let (rung, slept) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let mut s = Sys::new(ram, Box::new(Bell { rung: rung.clone(), over: None, slept: slept.clone() }), 0x1000);
    s.gdt = Table { base: HIGH + 0x6000, limit: 0x17 };
    s.idt = Table { base: HIGH + 0x7000, limit: 0xfff };
    let mut c = Cpu { sys: Some(Box::new(s)), rip: HIGH + 0x8000, iflag: flags, ..Cpu::kernel(0x10, 0, 64) };
    (c.gpr[3], c.gpr[4]) = (HIGH + 0x2000_0000, HIGH + 0xa000);
    let (c, pending) = full::flag(Box::leak(Box::new(c)));
    let (done, over) = mpsc::channel();
    std::thread::spawn(move || done.send(if interpret { interpret_all(c, pending) } else { full::run(c, pending, &full::Store::new(1)) }));
    if let Some(t) = ring { std::thread::sleep(t); rung.store(true, SeqCst); pending.store(1, SeqCst) }
    assert_eq!(over.recv_timeout(Duration::from_secs(10)).expect("the interrupt never came"), End::Off);
    slept.load(SeqCst)
}

/// `sti; hlt` with an interrupt that waits already: the processor must not go to sleep first, as nothing would wake it.
#[test]
fn no_sleep_while_an_interrupt_waits() {
    // mov [rbx], eax; sti; hlt; jmp to itself
    for interpret in [true, false] { assert!(!run(&[0x89, 0x03, 0xfb, 0xf4, 0xeb, 0xfe], 0, None, interpret), "interpret: {interpret}") }
}

/// An interrupt ends every loop, whatever way it goes back.
#[test]
fn interrupts_in_loops() {
    let loops: [&[u8]; 6] = [
        &[0xeb, 0xfe], // jmp to itself
        &[0x31, 0xc0, 0x74, 0xfc], // xor eax, eax; jz back
        // The test comes first, and the way back is a jump: xor eax, eax; jz over hlt; hlt; nop; jmp back
        &[0x31, 0xc0, 0x74, 0x01, 0xf4, 0x90, 0xeb, 0xf8],
        // The same with two parts that are not in their order: xor eax, eax; jmp 2; 1: nop; jmp to the start; 2: jz 3; hlt; 3: jmp 1
        &[0x31, 0xc0, 0xeb, 0x03, 0x90, 0xeb, 0xf9, 0x74, 0x01, 0xf4, 0xeb, 0xf8],
        &[0x58, 0xe8, 0xfa, 0xff, 0xff, 0xff], // pop rax; call back
        &[0x48, 0x8d, 0x05, 0xf9, 0xff, 0xff, 0xff, 0xff, 0xe0], // lea rax, [back]; jmp rax
    ];
    for (n, code) in loops.into_iter().enumerate() {
        for interpret in [true, false] { eprintln!("loop {n}, interpret: {interpret}"); run(code, 1, Some(Duration::from_millis(50)), interpret); }
    }
}
