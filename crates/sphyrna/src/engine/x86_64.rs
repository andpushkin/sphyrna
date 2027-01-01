//! Machines for x86-64, translated or interpreted.
use crate::boot::{load, Devices, Engine, Options};
use crate::fail;
use sphyrna_mem::{End, PcBus};
use std::fs::File;

pub const ENGINE: Engine = Engine { guest: "x86_64", native: false, run };

fn run(kernel: Option<&File>, o: Options, devices: Devices) -> End {
    use sphyrna_machine::pc::Machine;
    use sphyrna_x86::sys::{run::flag, Sys, Table};
    use sphyrna_x86::Cpu;
    let processors = o.processors;
    let mut m = Machine::new(o.memory, processors).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    for d in devices(&m.ram, &m.kick) { m.add(d) }
    m.describe();
    #[cfg(target_arch = "aarch64")]
    let interpret = o.interpret;
    #[cfg(target_arch = "aarch64")]
    if let Some(l) = &o.level { sphyrna_x86::limit(crate::program::cpu_level(Some(l))) }
    #[cfg(target_arch = "aarch64")]
    if let Some(s) = &o.x87 { crate::program::x87(Some(s)) }
    let start = load(&mut m, kernel, o);
    let ram = m.ram.clone();
    let mut all = m.processors().into_iter();
    let first = all.next().expect("a processor");
    let seats = first.seats();
    #[cfg(target_arch = "aarch64")]
    let run = {
        // All processors share what is translated.
        let store = (!interpret).then(|| sphyrna_jit::full::Store::new(processors));
        move |c, pending| match &store { Some(s) => sphyrna_jit::full::run(c, pending, s), None => sphyrna_x86::sys::run::interpret(c, pending) }
    };
    #[cfg(target_arch = "x86_64")]
    let run = sphyrna_x86::sys::run::interpret;
    // The others wait until the guest starts them. When one has come to its end, the machine has.
    for p in all {
        let (ram, seats) = (ram.clone(), seats.clone());
        let (id, kick, run) = (p.number().0, p.kick(), run.clone());
        std::thread::Builder::new().name(format!("processor {id}")).spawn(move || {
            let (c, pending) = flag(Box::leak(Box::new(Cpu::power_on(ram, Box::new(p)))));
            kick.attach(pending);
            seats.end(run(c, pending))
        }).unwrap_or_else(|e| fail(&format!("cannot start a processor: {e}")));
    }

    let kick = first.kick();
    let mut s = Sys::new(ram, Box::new(first), start.cr3);
    s.gdt = Table { base: start.gdt, limit: start.gdt_limit };
    // Protection, but no paging.
    if start.bits == 32 { (s.cr0, s.cr4, s.efer) = (0x33, 0, 0) }
    let mut c = Cpu { rip: start.rip, iflag: 0, sys: Some(Box::new(s)), ..Cpu::kernel(0x10, 0x18, start.bits) };
    c.gpr[6] = start.rsi;
    let (c, pending) = flag(Box::leak(Box::new(c)));
    kick.attach(pending);
    run(c, pending)
}
