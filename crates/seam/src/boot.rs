//! `seam boot`: a whole machine that runs a kernel.
use crate::fail;
use seam_machine::{boot, Machine};
use seam_mem::End;
use seam_x86::sys::{Sys, Table};
use seam_x86::Cpu;
use std::ffi::OsString;
use std::fs::File;

const USAGE: &str = "usage: seam boot --kernel FILE [--initrd FILE] [--append TEXT] [--memory MIB] [--cpu v1|v2|v3] [--interp]";

pub fn main(mut args: impl Iterator<Item = OsString>) -> ! {
    let mut interpret = false;
    let (mut kernel, mut initrd, mut append, mut memory) = (None, None, String::from("console=ttyS0"), 2048u64);
    while let Some(a) = args.next() {
        let a = a.to_string_lossy().into_owned();
        let mut value = || args.next().unwrap_or_else(|| fail(&format!("{a} needs a value\n{USAGE}")));
        match a.as_str() {
            "--kernel" => kernel = Some(open(value())),
            "--initrd" => initrd = Some(open(value())),
            "--append" => append = value().to_string_lossy().into_owned(),
            "--memory" => memory = value().to_str().and_then(|s| s.parse().ok()).unwrap_or_else(|| fail("--memory needs a number of MiB")),
            "--interp" => interpret = true,
            "--cpu" => seam_x86::limit(crate::cpu_level(value().to_str())),
            _ => { eprintln!("{USAGE}"); std::process::exit(if a == "--help" || a == "-h" { 0 } else { 127 }) }
        }
    }
    let kernel = kernel.unwrap_or_else(|| fail(USAGE));
    let m = Machine::new(memory << 20).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    m.describe();
    let start = boot::linux(&m.ram, &kernel, initrd.as_ref(), &append).unwrap_or_else(|e| fail(&format!("cannot load the kernel: {e}")));
    let (ram, kick) = (m.ram.clone(), m.kick.clone());

    let mut s = Sys::new(ram, Box::new(m), start.cr3);
    s.gdt = Table { base: start.gdt, limit: start.gdt_limit };
    s.sel = [0x18, 0x10, 0x18, 0x18, 0, 0];
    let mut c = Cpu { rip: start.rip, iflag: 0, sys: Some(Box::new(s)), ..Cpu::default() };
    c.gpr[6] = start.rsi;
    let (c, pending) = seam_jit::full::flag(Box::leak(Box::new(c)));
    kick.attach(pending);
    let end = seam_jit::full::run(c, pending, interpret);
    std::process::exit(match end { End::Off => 0, End::Reset => 3 })
}

fn open(p: OsString) -> File { File::open(&p).unwrap_or_else(|e| fail(&format!("{}: {e}", p.display()))) }
