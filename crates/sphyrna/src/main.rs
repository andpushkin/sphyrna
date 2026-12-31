#[cfg(target_arch = "aarch64")]
mod app;
mod boot;
#[cfg(target_arch = "aarch64")]
mod docker;

fn main() {
    // Rust ignores it, and the guest would inherit that.
    // SAFETY: before there are other threads.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "boot").is_some() { boot::main(args) }
    #[cfg(target_arch = "aarch64")]
    {
        if args.next_if(|a| a == "docker").is_some() { docker::main(args) }
        if args.next_if(|a| a == "machine").is_some() { docker::machine(args) }
        app::main(args)
    }
    #[cfg(not(target_arch = "aarch64"))]
    fail("on this computer there is only `sphyrna boot`, for kernels of arm64; see sphyrna boot --help")
}

fn fail(m: &str) -> ! {
    eprintln!("sphyrna: {m}");
    std::process::exit(127)
}
