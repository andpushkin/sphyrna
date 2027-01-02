//! Machines that the processor of this computer runs itself, with the Windows Hypervisor Platform.
use crate::boot::{Devices, Engine, Options};
use sphyrna_mem::End;
use std::fs::File;

pub const ENGINE: Engine = Engine { guest: "x86_64", native: true, run };

fn run(_: Option<&File>, _: Options, _: Devices) -> End { crate::later("sphyrna boot") }
