//! Machines whose code is translated or interpreted.
use crate::boot::{load, load_arm, Devices, Emulators, Options};
use crate::fail;
use sphyrna_machine::arm;
use sphyrna_mem::End;
use std::fs::File;

pub const ALL: Emulators = Emulators { x86, arm64 };

/// A machine for x86-64, translated or interpreted.
fn x86(kernel: Option<&File>, o: Options, devices: Devices) -> End {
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
/// A machine for arm64, translated: on x86-64 inside of a KVM machine.
fn arm64(kernel: Option<&File>, o: Options, devices: Devices) -> End {
    use sphyrna_arm::{Cpu, Sys};
    if o.processors > 1 { fail("a translated machine has one processor only") }
    let mut m = arm::Machine::new(o.memory).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    for d in devices(&m.ram, &m.kick) { m.add(d) }
    let start = load_arm(&mut m, kernel, &o);
    let (ram, kick) = (m.ram.clone(), m.kick.clone());
    let make = || {
        let mut c = Cpu::new(Sys::new(ram.clone(), Box::new(m)));
        c.pc = start.pc;
        c.x[0] = start.x0;
        c
    };
    #[cfg(target_arch = "x86_64")]
    if !o.interpret {
        let broken = |e: std::io::Error| -> ! { fail(&format!("KVM: {e} (--interp does without it, slowly)")) };
        let mut p = sphyrna_kvm::x86::Processor::new(&ram, make).unwrap_or_else(|e| broken(e));
        kick.attach(p.pending());
        return p.run().unwrap_or_else(|e| broken(e))
    }
    #[cfg(target_arch = "aarch64")]
    if !o.interpret {
        let mut p = sphyrna_jit::arm::Processor::new(make());
        kick.attach(p.pending());
        return p.run()
    }
    let mut c = make();
    static PENDING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    kick.attach(&PENDING);
    sphyrna_arm::run(&mut c, &PENDING)
}
