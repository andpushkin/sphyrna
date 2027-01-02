//! Machines that the processor of this computer runs itself, with KVM.
#[cfg(target_arch = "x86_64")]
use crate::boot::load;
#[cfg(target_arch = "aarch64")]
use crate::boot::load_arm;
use crate::boot::{Devices, Engine, Options};
use crate::fail;
#[cfg(target_arch = "aarch64")]
use sphyrna_machine::arm;
use sphyrna_mem::End;
use std::fs::File;

pub const ENGINE: Engine = Engine { guest: std::env::consts::ARCH, native: true, run };

#[cfg(target_arch = "x86_64")]
fn run(kernel: Option<&File>, o: Options, devices: Devices) -> End {
    let all = move || -> std::io::Result<End> {
        use sphyrna_machine::pc::Machine;
        let vm = sphyrna_kvm::pc::Vm::new(o.processors)?;
        let mut m = Machine::native(o.memory, o.processors, vm.raise()?).unwrap_or_else(|e| fail(&e.to_string()));
        for d in devices(&m.ram, &m.kick) { m.add(d) }
        m.describe();
        let start = load(&mut m, kernel, o);
        vm.run(m, start)
    };
    all().unwrap_or_else(|e| fail(&format!("KVM: {e} (--interp does without it, slowly)")))
}

#[cfg(target_arch = "aarch64")]
fn run(kernel: Option<&File>, o: Options, devices: Devices) -> End {
    let all = move || -> std::io::Result<End> {
        let vm = sphyrna_kvm::native::Vm::new(o.processors)?;
        let mut m = arm::Machine::native(o.memory, o.processors, vm.kind, vm.raise()?).unwrap_or_else(|e| fail(&e.to_string()));
        for d in devices(&m.ram, &m.kick) { m.add(d) }
        let start = load_arm(&mut m, kernel, &o);
        vm.run(m, start)
    };
    all().unwrap_or_else(|e| fail(&format!("KVM: {e}")))
}
