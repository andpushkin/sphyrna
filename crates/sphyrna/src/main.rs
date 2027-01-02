//! The command line, containers, and what the processor of this computer runs itself. Everything else is in modules, which this one starts.
use sphyrna::{begin, boot, engine};
#[cfg(unix)]
use sphyrna::{bridge, docker, launch};

#[cfg(unix)]
fn main() {
    begin();
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "boot").is_some() { boot::main(args, engine::native::ENGINE) }
    if args.next_if(|a| a == "bridge").is_some() { bridge::main(args) }
    if args.next_if(|a| a == "docker").is_some() { docker::main(args) }
    if args.next_if(|a| a == "machine").is_some() { docker::machine(args) }
    if args.next_if(|a| a == "--version").is_some() { println!("sphyrna {}", env!("CARGO_PKG_VERSION")); return }
    launch::program(args.collect())
}

/// Only machines, until now.
#[cfg(windows)]
fn main() {
    begin();
    let mut args = std::env::args_os().skip(1);
    match args.next().as_ref().and_then(|a| a.to_str()) {
        Some("boot") => boot::main(args, engine::native::ENGINE),
        Some("--version") => println!("sphyrna {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => println!("{}", boot::USAGE),
        Some(a @ ("docker" | "machine" | "bridge")) => sphyrna::later(&format!("sphyrna {a}")),
        _ => sphyrna::fail(boot::USAGE),
    }
}
