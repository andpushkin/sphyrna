//! What `sphyrna` and its modules are made of. Each has only what it uses: see docs/MODULES.md.
pub mod boot;
#[cfg(unix)]
pub mod bridge;
#[cfg(unix)]
pub mod docker;
pub mod engine;
#[cfg(unix)]
pub mod launch;
#[cfg(all(unix, target_arch = "aarch64"))]
pub mod program;

/// Rust ignores this signal, and the guest would inherit that.
#[cfg(unix)]
pub fn begin() {
    // SAFETY: before there are other threads.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}
#[cfg(windows)]
pub fn begin() {}

pub fn fail(m: &str) -> ! {
    // A machine may have begun already.
    sphyrna_host::terminal::restore();
    eprintln!("sphyrna: {m}");
    std::process::exit(127)
}
/// For what is only there on Linux until now.
pub fn later(what: &str) -> ! { fail(&format!("{what} does not work on Windows yet")) }
