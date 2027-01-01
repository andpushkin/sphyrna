//! Containers, and machines that KVM runs alone. Everything else is in other programs, which this one starts.
use sphyrna::{begin, boot, docker, module};

fn main() {
    begin();
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "boot").is_some() { boot::main(args, None) }
    if args.next_if(|a| a == "docker").is_some() { docker::main(args) }
    if args.next_if(|a| a == "machine").is_some() { docker::machine(args) }
    if args.next_if(|a| a == "--version").is_some() { println!("sphyrna {}", env!("CARGO_PKG_VERSION")); return }
    module("sphyrna-program", args)
}
