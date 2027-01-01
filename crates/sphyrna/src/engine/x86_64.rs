//! Machines for x86-64, translated or interpreted.
use crate::boot::{load, Devices, Engine, Options};
use crate::fail;
use sphyrna_mem::End;
use std::fs::File;

pub const ENGINE: Engine = Engine { guest: "x86_64", native: false, run };

fn run(kernel: Option<&File>, o: Options, devices: Devices) -> End {
    use sphyrna_machine::pc::Machine;
    use sphyrna_x86::sys::{Sys, Table};
    use sphyrna_x86::Cpu;
    if o.processors > 1 { fail("an x86-64 machine has one processor only") }
    let mut m = Machine::new(o.memory).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    for d in devices(&m.ram, &m.kick) { m.add(d) }
    m.describe();
    #[cfg(target_arch = "aarch64")]
    let interpret = o.interpret;
    #[cfg(target_arch = "aarch64")]
    if let Some(l) = &o.level { sphyrna_x86::limit(crate::program::cpu_level(Some(l))) }
    #[cfg(target_arch = "aarch64")]
    if let Some(s) = &o.x87 { crate::program::x87(Some(s)) }
    let start = load(&mut m, kernel, o);
    let (ram, kick) = (m.ram.clone(), m.kick.clone());

    let mut s = Sys::new(ram, Box::new(m), start.cr3);
    s.gdt = Table { base: start.gdt, limit: start.gdt_limit };
    // Protection, but no paging.
    if start.bits == 32 { (s.cr0, s.cr4, s.efer) = (0x33, 0, 0) }
    let mut c = Cpu { rip: start.rip, iflag: 0, sys: Some(Box::new(s)), ..Cpu::kernel(0x10, 0x18, start.bits) };
    c.gpr[6] = start.rsi;
    let (c, pending) = sphyrna_x86::sys::run::flag(Box::leak(Box::new(c)));
    kick.attach(pending);
    #[cfg(target_arch = "aarch64")]
    let end = sphyrna_jit::full::run(c, pending, interpret);
    #[cfg(target_arch = "x86_64")]
    let end = sphyrna_x86::sys::run::interpret(c, pending);
    end
}
