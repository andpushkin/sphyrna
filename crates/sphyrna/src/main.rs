#[cfg(target_arch = "aarch64")]
mod app;
mod boot;
mod docker;

fn main() {
    // Rust ignores it, and the guest would inherit that.
    // SAFETY: before there are other threads.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "boot").is_some() { boot::main(args) }
    if args.next_if(|a| a == "docker").is_some() { docker::main(args) }
    if args.next_if(|a| a == "machine").is_some() { docker::machine(args) }
    if args.next_if(|a| a == "--version").is_some() { println!("sphyrna {}", env!("CARGO_PKG_VERSION")); return }
    #[cfg(target_arch = "aarch64")]
    app::main(args);
    #[cfg(not(target_arch = "aarch64"))]
    program(args)
}

/// An x86-64 program on x86-64: there is nothing to translate, so it takes the place of this one.
#[cfg(not(target_arch = "aarch64"))]
fn program(mut args: impl Iterator<Item = std::ffi::OsString>) {
    use std::os::unix::process::CommandExt;
    let a = args.next().filter(|a| !a.as_encoded_bytes().starts_with(b"-"))
        .unwrap_or_else(|| fail("usage: sphyrna PROGRAM [ARGUMENTS]      runs it as it is: options are for computers with another processor\n       sphyrna docker ...\n       sphyrna boot --help"));
    // A name without a directory is a file here, as on other computers, not one that is searched for.
    let path = std::fs::canonicalize(&a).unwrap_or_else(|e| fail(&format!("{}: {e}", a.display())));
    let e = std::process::Command::new(&path).arg0(&a).args(args).exec();
    fail(&format!("{}: {e}", path.display()))
}

fn fail(m: &str) -> ! {
    eprintln!("sphyrna: {m}");
    std::process::exit(127)
}
