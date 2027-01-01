//! Machines that are translated or interpreted. `sphyrna boot` starts this.
use sphyrna::{begin, boot, emulate};

fn main() {
    begin();
    boot::main(std::env::args_os().skip(1), Some(emulate::ALL))
}
