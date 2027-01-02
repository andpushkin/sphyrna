//! Machines that the processor of this computer runs itself, with the Windows Hypervisor Platform.
use crate::boot::{load, Devices, Engine, Options};
use crate::fail;
use sphyrna_machine::pc::Machine;
use sphyrna_mem::End;
use std::fs::File;

pub const ENGINE: Engine = Engine { guest: "x86_64", native: true, run };

fn run(kernel: Option<&File>, o: Options, devices: Devices) -> End {
    let all = move || -> std::io::Result<End> {
        let vm = sphyrna_whpx::Vm::new(o.processors)?;
        let mut m = Machine::with_board(o.memory, o.processors, vm.send()?).unwrap_or_else(|e| fail(&e.to_string()));
        for d in devices(&m.ram, &m.kick) { m.add(d) }
        m.describe();
        let start = load(&mut m, kernel, o);
        vm.run(m, start)
    };
    all().unwrap_or_else(|e| fail(&format!("hypervisor: {e}")))
}
