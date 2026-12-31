//! What is around the processor: devices, interrupt controllers, and the way a kernel gets started.
//! Nothing here knows how the processor's instructions are run.
//!
//! The devices do not care what the guest is. `pc` is the machine for x86-64; one for another
//! architecture is a module beside it, with its own interrupt controllers, description and loader.
mod kick;
pub mod net;
pub mod pc;
mod serial;
pub mod terminal;
pub mod virtio;

pub use kick::Kick;
