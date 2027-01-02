//! What `sphyrna` and its modules are made of. Each has only what it uses: see docs/MODULES.md.
pub mod boot;
pub mod bridge;
pub mod docker;
pub mod engine;
pub mod launch;
#[cfg(target_arch = "aarch64")]
pub mod program;

/// Rust ignores this signal, and the guest would inherit that.
pub fn begin() {
    // SAFETY: before there are other threads.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

pub fn fail(m: &str) -> ! {
    eprintln!("sphyrna: {m}");
    std::process::exit(127)
}
