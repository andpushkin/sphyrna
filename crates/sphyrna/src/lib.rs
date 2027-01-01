//! What the programs `sphyrna`, `sphyrna-emulate` and `sphyrna-program` are made of. Each has only what it uses.
pub mod boot;
pub mod docker;
pub mod emulate;
#[cfg(target_arch = "aarch64")]
pub mod program;
use std::ffi::OsString;

/// Rust ignores this signal, and the guest would inherit that.
pub fn begin() {
    // SAFETY: before there are other threads.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

pub fn fail(m: &str) -> ! {
    eprintln!("sphyrna: {m}");
    std::process::exit(127)
}

/// Another program of sphyrna takes the place of this one. So memory has only what the job needs. It is next to this one, or in `lib`.
pub fn module(name: &str, args: impl IntoIterator<Item = OsString>) -> ! {
    use std::os::unix::process::CommandExt;
    let own = std::env::current_exe().unwrap_or_else(|e| fail(&format!("cannot find this program: {e}")));
    let dir = own.parent().unwrap_or(&own);
    let places = [dir.join(name), dir.join("../lib/sphyrna").join(name)];
    let Some(path) = places.iter().find(|p| p.exists()) else { fail(&format!("{} is missing. It belongs to sphyrna", places[0].display())) };
    let e = std::process::Command::new(path).arg0("sphyrna").args(args).exec();
    fail(&format!("{}: {e}", path.display()))
}
