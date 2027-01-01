//! Machines for arm64, translated or interpreted. On x86-64 translated code runs inside of a KVM machine.
use crate::boot::{load_arm, Devices, Engine, Options};
use crate::fail;
use sphyrna_arm::{Cpu, Sys};
use sphyrna_machine::arm;
use sphyrna_mem::End;
use std::fs::File;

pub const ENGINE: Engine = Engine { guest: "aarch64", native: false, run };

fn run(kernel: Option<&File>, o: Options, devices: Devices) -> End {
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
