//! What runs the code of a machine. Each is in a program that has no other: `native` in `sphyrna`, the others in modules.
#[cfg(unix)]
pub mod aarch64;
#[cfg(unix)]
pub mod native;
#[cfg(windows)]
#[path = "windows.rs"]
pub mod native;
pub mod x86_64;
