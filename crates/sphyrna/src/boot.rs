//! `sphyrna boot`: a whole machine that runs a kernel.
use crate::fail;
use sphyrna_machine::net::{Door, Nat};
use sphyrna_machine::virtio::{Access, Block, Entropy, Net, Share};
use sphyrna_machine::pc::{boot, Machine};
use sphyrna_mem::End;
use sphyrna_x86::sys::{Sys, Table};
use sphyrna_x86::Cpu;
use std::ffi::OsString;
use std::fs::File;

const USAGE: &str = "usage: sphyrna boot --kernel FILE [--initrd FILE] [--append TEXT] [--memory MIB] [--cpu v1|v2|v3] [--interp]\n                 [--disk FILE[,ro|,temporary]]... [--net] [--forward SOCKET|[ADDRESS:]PORT=GUESTPORT]... [--publish DOCKERSOCKET]\n                 [--share NAME=DIRECTORY]...\nCtrl-A x stops the machine.";

pub fn main(mut args: impl Iterator<Item = OsString>) -> ! {
    let mut interpret = false;
    let (mut kernel, mut initrd, mut append, mut memory) = (None, None, String::from("console=ttyS0"), 2048u64);
    let mut disks = vec![];
    let mut shares = vec![];
    let (mut net, mut doors, mut publish) = (false, vec![], None);
    while let Some(a) = args.next() {
        let a = a.to_string_lossy().into_owned();
        let mut value = || args.next().unwrap_or_else(|| fail(&format!("{a} needs a value\n{USAGE}")));
        match a.as_str() {
            "--kernel" => kernel = Some(open(value())),
            "--initrd" => initrd = Some(open(value())),
            "--append" => append = value().to_string_lossy().into_owned(),
            "--memory" => memory = value().to_str().and_then(|s| s.parse().ok()).unwrap_or_else(|| fail("--memory needs a number of MiB")),
            "--disk" => disks.push(value().to_string_lossy().into_owned()),
            // Held as long as this runs, so that others can see it.
            "--lock" => {
                let f = File::options().write(true).create(true).truncate(false).open(value()).unwrap_or_else(|e| fail(&format!("--lock: {e}")));
                if f.try_lock().is_err() { fail("this machine runs already") }
                std::mem::forget(f)
            }
            "--net" => net = true,
            "--forward" => doors.push(door(&value().to_string_lossy())),
            "--share" => shares.push(value().to_string_lossy().into_owned()),
            "--publish" => publish = Some(value()),
            "--interp" => interpret = true,
            "--cpu" => sphyrna_x86::limit(crate::cpu_level(value().to_str())),
            _ => { eprintln!("{USAGE}"); std::process::exit(if a == "--help" || a == "-h" { 0 } else { 127 }) }
        }
    }
    let kernel = kernel.unwrap_or_else(|| fail(USAGE));
    let mut m = Machine::new(memory << 20).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    for d in disks {
        let (path, access) = match d.rsplit_once(',') { Some((p, "ro")) => (p, Access::Read), Some((p, "temporary")) => (p, Access::Temporary), _ => (&d[..], Access::Write) };
        let b = Block::new(path.as_ref(), access, m.ram.clone(), m.kick.clone()).unwrap_or_else(|e| fail(&format!("{path}: {e}")));
        m.add(Box::new(b));
    }
    m.add(Box::new(Entropy::new().unwrap_or_else(|e| fail(&format!("/dev/urandom: {e}")))));
    if net || !doors.is_empty() {
        let n = Nat::new(m.kick.clone(), doors).unwrap_or_else(|e| fail(&format!("no network: {e}")));
        if let Some(p) = publish { crate::docker::publish(p.into(), n.doors()) }
        m.add(Box::new(Net::new(n)));
    }
    for s in shares {
        let (tag, dir) = s.split_once('=').unwrap_or_else(|| fail(&format!("--share {s}: say NAME=DIRECTORY")));
        m.add(Box::new(Share::new(dir.as_ref(), tag).unwrap_or_else(|e| fail(&format!("{dir}: {e}")))));
    }
    m.describe();
    // Without fixed ACPI hardware Linux prefers UEFI or the BIOS for a reset, which are not here.
    if !append.split(' ').any(|w| w.starts_with("reboot=")) { append.push_str(" reboot=a") }
    let start = boot::linux(&m.ram, &kernel, initrd.as_ref(), &append).unwrap_or_else(|e| fail(&format!("cannot load the kernel: {e}")));
    let (ram, kick) = (m.ram.clone(), m.kick.clone());

    let mut s = Sys::new(ram, Box::new(m), start.cr3);
    s.gdt = Table { base: start.gdt, limit: start.gdt_limit };
    s.sel = [0x18, 0x10, 0x18, 0x18, 0, 0];
    let mut c = Cpu { rip: start.rip, iflag: 0, sys: Some(Box::new(s)), ..Cpu::default() };
    c.gpr[6] = start.rsi;
    let (c, pending) = sphyrna_jit::full::flag(Box::leak(Box::new(c)));
    kick.attach(pending);
    let end = sphyrna_jit::full::run(c, pending, interpret);
    sphyrna_machine::terminal::restore();
    std::process::exit(match end { End::Off => 0, End::Reset => 3 })
}

fn open(p: OsString) -> File { File::open(&p).unwrap_or_else(|e| fail(&format!("{}: {e}", p.display()))) }

/// A place on the host that leads to a port of the guest. Ports are open to this computer only, unless an address is given.
fn door(s: &str) -> (Door, u16) {
    let (from, to) = s.rsplit_once('=').and_then(|(a, b)| Some((a, b.parse().ok()?))).unwrap_or_else(|| fail(&format!("--forward {s}: say where from and to, such as 8080=80")));
    let bad = |e| -> ! { fail(&format!("--forward {s}: {e}")) };
    let door = if from.contains('/') {
        // Left over from a machine that ended.
        use std::os::unix::fs::FileTypeExt;
        let socket = std::fs::symlink_metadata(from).is_ok_and(|m| m.file_type().is_socket());
        if socket && std::os::unix::net::UnixStream::connect(from).is_err() { let _ = std::fs::remove_file(from); }
        Door::Unix(std::os::unix::net::UnixListener::bind(from).unwrap_or_else(|e| bad(e)))
    } else if from.contains(':') { Door::Tcp(std::net::TcpListener::bind(from).unwrap_or_else(|e| bad(e))) }
    else { Door::Tcp(std::net::TcpListener::bind(("127.0.0.1", from.parse().unwrap_or_else(|_| fail(&format!("--forward {s}: which port?"))))).unwrap_or_else(|e| bad(e))) };
    (door, to)
}
