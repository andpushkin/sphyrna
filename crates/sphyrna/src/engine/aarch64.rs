//! Machines for arm64, translated or interpreted. On x86-64 translated code runs inside of a KVM machine.
use crate::boot::{load_arm, Devices, Engine, Options};
use crate::fail;
use sphyrna_arm::{Cpu, Sys};
use sphyrna_machine::arm::{self, Processor};
use sphyrna_mem::{ArmBus, End, Ram};
use std::fs::File;
use std::sync::Arc;

pub const ENGINE: Engine = Engine { guest: "aarch64", native: false, run };

fn run(kernel: Option<&File>, o: Options, devices: Devices) -> End {
    if cfg!(target_arch = "x86_64") && !o.interpret && o.processors > 1 { fail("a machine for arm64 that is translated here has one processor only") }
    let mut m = arm::Machine::new(o.memory, o.processors).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    for d in devices(&m.ram, &m.kick) { m.add(d) }
    let start = load_arm(&mut m, kernel, &o);
    let ram = m.ram.clone();
    let mut all = m.processors().into_iter();
    let first = all.next().expect("a processor");
    let (seats, interpret) = (first.seats(), o.interpret);
    // The others wait until the guest starts them. When one has come to its end, the machine has.
    for p in all {
        let (ram, seats, id) = (ram.clone(), seats.clone(), p.number().0);
        std::thread::Builder::new().name(format!("processor {id}")).spawn(move || seats.end(one(p, ram, interpret, (0, 0))))
            .unwrap_or_else(|e| fail(&format!("cannot start a processor: {e}")));
    }
    one(first, ram, interpret, (start.pc, start.x0))
}

/// Runs a processor until the end of the machine.
fn one(p: Processor, ram: Arc<Ram>, interpret: bool, (pc, x0): (u64, u64)) -> End {
    let (id, kick) = (p.number().0, p.kick());
    let attach = |flag| { kick.attach(flag); ram.crew.attach(id, flag); ram.crew.enter(id, |_| ()) };
    // Nobody has to wait for one that does nothing any more.
    let over = |end| { ram.crew.leave(id); end };
    let make = || {
        let mut c = Cpu::new(Sys::new(ram.clone(), Box::new(p)));
        (c.pc, c.x[0]) = (pc, x0);
        c
    };
    #[cfg(target_arch = "x86_64")]
    if !interpret {
        let broken = |e: std::io::Error| -> ! { fail(&format!("KVM: {e} (--interp does without it, slowly)")) };
        let mut p = sphyrna_kvm::x86::Processor::new(&ram, make).unwrap_or_else(|e| broken(e));
        attach(p.pending());
        return over(p.run().unwrap_or_else(|e| broken(e)))
    }
    #[cfg(target_arch = "aarch64")]
    if !interpret {
        let mut p = sphyrna_jit::arm::Processor::new(make());
        attach(p.pending());
        return over(p.run())
    }
    let mut c = make();
    let pending = Box::leak(Box::new(std::sync::atomic::AtomicU64::new(0)));
    attach(pending);
    over(sphyrna_arm::run(&mut c, pending))
}
