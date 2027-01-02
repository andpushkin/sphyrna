//! x86-64 machines on x86-64 Windows: the processors run the guest's code themselves, with the Windows Hypervisor Platform (WHPX).
#[cfg(all(windows, target_arch = "x86_64"))]
mod api;
pub mod mmio;
#[cfg(all(windows, target_arch = "x86_64"))]
mod vm;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use vm::Vm;
