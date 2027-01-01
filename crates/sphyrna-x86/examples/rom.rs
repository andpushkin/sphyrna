//! Runs an image that stands in for the BIOS, from the first instruction after power on, without translation:
//! `rom FILE`. What it writes to port 0x3f8 or 0xe9 comes out here, and port 0x190 or 0x80 is for the number of a step.
//! For programs that test processors, such as test386.asm. It ends with `hlt` while interrupts are off.
use sphyrna_mem::{Bus, End, PcBus, Ram};
use sphyrna_x86::Cpu;
use std::io::Write;
use std::sync::{atomic::AtomicU64, Arc};

#[derive(Default)]
struct Ports { step: u32, over: Option<End> }
impl Bus for Ports {
    fn read(&mut self, _: u64, _: usize) -> u64 { u64::MAX }
    fn write(&mut self, _: u64, _: usize, _: u64) {}
    fn over(&self) -> Option<End> { self.over }
    fn poll(&mut self) -> bool { false }
    fn sleep(&mut self) { eprintln!("halted in step {:#x}", self.step); self.over = Some(End::Off) }
}
impl PcBus for Ports {
    fn port_in(&mut self, port: u16, _: usize) -> u32 { if port == 0x3fd { 0x60 } else { 0 } }
    fn port_out(&mut self, port: u16, _: usize, v: u32) {
        match port {
            0x3f8 | 0xe9 => { let _ = std::io::stdout().write_all(&[v as u8]); }
            0x190 | 0x80 => { self.step = v; eprintln!("step {v:#x}") }
            _ => {}
        }
    }
    fn msr_read(&mut self, _: u32) -> Option<u64> { None }
    fn msr_write(&mut self, _: u32, _: u64) -> Option<()> { None }
    fn interrupt(&mut self) -> Option<u8> { None }
}

fn main() {
    let rom = std::fs::read(std::env::args().nth(1).expect("which file?")).expect("cannot read it");
    let ram = Arc::new(Ram::new(4 << 20).unwrap());
    ram.write_bytes((1 << 20) - rom.len() as u64, &rom);
    let mut c = Cpu::power_on(ram, Box::new(Ports::default()));
    sphyrna_x86::sys::run::interpret(&mut c, Box::leak(Box::new(AtomicU64::new(0))));
    std::io::stdout().flush().unwrap();
    eprintln!("at {:#x}:{:#x}, registers {:x?}", c.seg[1].sel, c.rip, &c.gpr[..8]);
}
