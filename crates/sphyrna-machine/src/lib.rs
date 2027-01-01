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

pub use kick::Kick;
pub use seats::Seats;

/// With the gap for the devices, all is below 64 GiB then.
pub const MOST_MEMORY: u64 = 63 << 30;

/// The time, in seconds since 1970.
fn seconds() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }
