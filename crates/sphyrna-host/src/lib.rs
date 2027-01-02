//! Everything that Linux and Windows do in different ways. What uses this crate does not ask which of them it runs on.
pub mod disk;
pub mod memory;
pub mod names;
pub mod net;
mod overlay;
pub mod random;
pub mod terminal;

/// A piece of memory of this program, which others may change at any time.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Slice { pub at: *mut u8, pub len: usize }
