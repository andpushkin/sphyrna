//! What is around the processor: devices, interrupt controllers, and the way a kernel gets started.
//! Nothing here knows how the processor's instructions are run.
//!
//! The devices do not care what the guest is. `pc` is the machine for x86-64 and `arm` that for
//! arm64, each with its own interrupt controllers, description and loader.
pub mod arm;
mod kick;
pub mod net;
mod numbers;
pub mod pc;
mod seats;
mod serial;
pub mod terminal;
pub mod uefi;
pub mod virtio;

pub use kick::{attend, Kick};
pub use seats::Seats;

/// With the gap for the devices, all is below 64 GiB then.
pub const MOST_MEMORY: u64 = 63 << 30;

/// The memory of a machine.
fn memory(size: u64) -> std::io::Result<std::sync::Arc<sphyrna_mem::Ram>> {
    match sphyrna_mem::Ram::new(size) {
        Ok(r) => Ok(std::sync::Arc::new(r)),
        Err(e) => Err(std::io::Error::new(e.kind(), format!("{} MiB of memory for the machine are not there: {e}. --memory asks for less", size >> 20))),
    }
}
#[test]
fn not_enough_memory() {
    let e = memory(1 << 50).err().unwrap().to_string();
    assert!(e.starts_with("1073741824 MiB of memory for the machine are not there: ") && e.ends_with(". --memory asks for less"), "{e}");
}

/// The time, in seconds since 1970.
fn seconds() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }
