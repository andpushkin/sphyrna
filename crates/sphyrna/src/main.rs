//! The command line, containers, and what the processor of this computer runs itself. Everything else is in modules, which this one starts.
use sphyrna::{begin, boot, bridge, docker, engine, launch};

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
