//! `sphyrna boot`: a whole machine that runs a disk image, or a kernel.
use crate::fail;
use sphyrna_machine::net::{Door, Nat};
use sphyrna_machine::virtio::{Access, Block, Entropy, Net, Share};
use sphyrna_machine::virtio::Device;
use sphyrna_machine::{arm, Kick};
use sphyrna_mem::{End, Ram};
use std::ffi::OsString;
use std::fs::File;
use std::io::IsTerminal;
use std::sync::Arc;

const USAGE: &str = "usage: sphyrna boot IMAGE[,ro|,temporary] [OPTION]...                      a disk or a CD with a boot loader for UEFI, x86-64 or arm64\n       sphyrna boot --kernel FILE [--initrd FILE] [OPTION]...\noptions: [--append TEXT] [--memory MIB] [--cpus N] [--cpu v1|v2|v3] [--x87 f80|f64] [--interp]\n                 [--disk FILE[,ro|,temporary]]... [--net] [--forward SOCKET|[ADDRESS:]PORT=GUESTPORT]... [--publish DOCKERSOCKET]\n                 [--share NAME=DIRECTORY]...\nCtrl-A x stops the machine. Ctrl-A s changes between the screen and the serial port of an image.";

pub fn main(mut args: impl Iterator<Item = OsString>) -> ! {
    let mut o = Options { interpret: false, processors: 1, memory: 2048 << 20, append: None, initrd: None };
    let mut kernel = None;
    let mut disks = vec![];
    let mut shares = vec![];
    let (mut net, mut doors) = (false, vec![]);
    let mut publish = None;
    while let Some(a) = args.next() {
        let a = a.to_string_lossy().into_owned();
        let mut value = || args.next().unwrap_or_else(|| fail(&format!("{a} needs a value\n{USAGE}")));
        match a.as_str() {
            "--kernel" => kernel = Some(open(value())),
            "--initrd" => o.initrd = Some(open(value())),
            "--append" => o.append = Some(value().to_string_lossy().into_owned()),
            "--memory" => o.memory = value().to_str().and_then(|s| s.parse::<u64>().ok()).filter(|m| *m < 1 << 40).unwrap_or_else(|| fail("--memory needs a number of MiB")) << 20,
            "--cpus" => o.processors = value().to_str().and_then(|s| s.parse().ok()).filter(|n| (1..=64).contains(n)).unwrap_or_else(|| fail("--cpus needs a number up to 64")),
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
            "--interp" => o.interpret = true,
            #[cfg(target_arch = "aarch64")]
            "--x87" => crate::app::x87(value().to_str()),
            #[cfg(target_arch = "aarch64")]
            "--cpu" => sphyrna_x86::limit(crate::app::cpu_level(value().to_str())),
            _ if !a.starts_with('-') => disks.insert(0, a),
            _ => { eprintln!("{USAGE}"); std::process::exit(if a == "--help" || a == "-h" { 0 } else { 127 }) }
        }
    }
    if kernel.is_none() && (disks.is_empty() || o.initrd.is_some()) { fail(USAGE) }
    let images = disks.clone();
    // What is around the processor is the same for all.
    let devices = move |ram: &Arc<Ram>, kick: &Arc<Kick>| {
        let mut all: Vec<Box<dyn Device>> = vec![];
        for d in disks {
            let (path, access) = path_of(&d);
            let access = access.unwrap_or_else(|| if is_cd(path) { Access::Read } else { Access::Write });
            all.push(Box::new(Block::new(path.as_ref(), access, ram.clone(), kick.clone()).unwrap_or_else(|e| fail(&format!("{path}: {e}")))));
        }
        all.push(Box::new(Entropy::new().unwrap_or_else(|e| fail(&format!("/dev/urandom: {e}")))));
        if net || !doors.is_empty() {
            let n = Nat::new(kick.clone(), doors).unwrap_or_else(|e| fail(&format!("no network: {e}")));
            if let Some(p) = publish { crate::docker::publish(p.into(), n.doors()) }
            all.push(Box::new(Net::new(n)));
        }
        for s in shares {
            let (tag, dir) = s.split_once('=').unwrap_or_else(|| fail(&format!("--share {s}: say NAME=DIRECTORY")));
            all.push(Box::new(Share::new(dir.as_ref(), tag).unwrap_or_else(|e| fail(&format!("{dir}: {e}")))));
        }
        all
    };
    // An image says by its boot loader what it is for.
    let for_arm = match &kernel { Some(k) => arm::boot::is_kernel(k), None => images.iter().find_map(|d| sphyrna_machine::uefi::guest(&open(path_of(d).0.into())).ok()?).is_some_and(|g| std::ptr::eq(g, &sphyrna_machine::uefi::ARM)) };
    let end = if for_arm { arm64(kernel.as_ref(), o, devices) } else { x86(kernel.as_ref(), o, devices) };
    sphyrna_machine::terminal::restore();
    std::process::exit(match end { End::Off => 0, End::Reset => 3 })
}

/// What a kernel is told if nobody says anything else.
const USUAL: &str = "console=ttyS0";
struct Options { interpret: bool, processors: usize, memory: u64, append: Option<String>, initrd: Option<File> }

/// The file of a disk, and how it is used if that is said.
fn path_of(d: &str) -> (&str, Option<Access>) { match d.rsplit_once(',') { Some((p, "ro")) => (p, Some(Access::Read)), Some((p, "temporary")) => (p, Some(Access::Temporary)), _ => (d, None) } }
/// Whether this is the image of a CD, which nobody writes to.
fn is_cd(path: &str) -> bool {
    use std::os::unix::fs::FileExt;
    let mut b = [0; 5];
    File::open(path).is_ok_and(|f| f.read_exact_at(&mut b, 0x8001).is_ok()) && &b == b"CD001"
}

/// Puts the kernel into memory, or the firmware that looks for one on the disks.
fn load(m: &mut sphyrna_machine::pc::Machine, kernel: Option<&File>, o: Options) -> sphyrna_machine::pc::boot::Start {
    match kernel {
        Some(k) => sphyrna_machine::pc::boot::linux(&m.ram, k, o.initrd.as_ref(), &with_reboot(o.append.unwrap_or(USUAL.into()))).unwrap_or_else(|e| fail(&format!("cannot load the kernel: {e}"))),
        // No services of the firmware are left for a kernel. What is no terminal cannot show a screen.
        None => {
            let append = o.append.or_else(|| (!std::io::stdout().is_terminal()).then(|| USUAL.into()));
            let serial = append.is_some();
            m.image(&format!("{} efi=noruntime", with_reboot(append.unwrap_or_default()).trim()), serial).unwrap_or_else(|e| fail(&format!("cannot start: {e}")))
        }
    }
}

/// A machine for x86-64, translated or interpreted.
fn emulated(kernel: Option<&File>, o: Options, devices: impl FnOnce(&Arc<Ram>, &Arc<Kick>) -> Vec<Box<dyn Device>>) -> End {
    use sphyrna_machine::pc::Machine;
    use sphyrna_x86::sys::{Sys, Table};
    use sphyrna_x86::Cpu;
    if o.processors > 1 { fail("an x86-64 machine has one processor only") }
    let mut m = Machine::new(o.memory).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    for d in devices(&m.ram, &m.kick) { m.add(d) }
    m.describe();
    #[cfg(target_arch = "aarch64")]
    let interpret = o.interpret;
    let start = load(&mut m, kernel, o);
    let (ram, kick) = (m.ram.clone(), m.kick.clone());

    let mut s = Sys::new(ram, Box::new(m), start.cr3);
    s.gdt = Table { base: start.gdt, limit: start.gdt_limit };
    // Protection, but no paging.
    if start.bits == 32 { (s.cr0, s.cr4, s.efer) = (0x33, 0, 0) }
    let mut c = Cpu { rip: start.rip, iflag: 0, sys: Some(Box::new(s)), ..Cpu::kernel(0x10, 0x18, start.bits) };
    c.gpr[6] = start.rsi;
    let (c, pending) = sphyrna_x86::sys::run::flag(Box::leak(Box::new(c)));
    kick.attach(pending);
    #[cfg(target_arch = "aarch64")]
    let end = sphyrna_jit::full::run(c, pending, interpret);
    #[cfg(target_arch = "x86_64")]
    let end = sphyrna_x86::sys::run::interpret(c, pending);
    end
}
#[cfg(target_arch = "aarch64")]
use emulated as x86;
/// A machine for x86-64, by KVM, or interpreted.
#[cfg(target_arch = "x86_64")]
fn x86(kernel: Option<&File>, o: Options, devices: impl FnOnce(&Arc<Ram>, &Arc<Kick>) -> Vec<Box<dyn Device>>) -> End {
    if o.interpret { return emulated(kernel, o, devices) }
    let run = move || -> std::io::Result<End> {
        use sphyrna_machine::pc::Machine;
        let vm = sphyrna_kvm::pc::Vm::new(o.processors)?;
        let mut m = Machine::native(o.memory, o.processors, vm.raise()?)?;
        for d in devices(&m.ram, &m.kick) { m.add(d) }
        m.describe();
        let start = load(&mut m, kernel, o);
        vm.run(m, start)
    };
    run().unwrap_or_else(|e| fail(&format!("KVM: {e} (--interp does without it, slowly)")))
}
/// Without fixed ACPI hardware Linux prefers UEFI or the BIOS for a reset, which are not here.
fn with_reboot(mut line: String) -> String {
    if !line.split(' ').any(|w| w.starts_with("reboot=")) {
        // What comes after "--" is for the first program.
        let at = line.find(" -- ").unwrap_or(line.len());
        line.insert_str(at, " reboot=a")
    }
    line
}

/// As `load`, for arm64.
fn load_arm(m: &mut arm::Machine, kernel: Option<&File>, o: &Options) -> arm::boot::Start {
    let line = o.append.as_deref().unwrap_or(USUAL);
    match kernel {
        Some(k) => arm::boot::linux(&m.ram, k, o.initrd.as_ref(), |i| m.describe(line, i)).unwrap_or_else(|e| fail(&format!("cannot load the kernel: {e}"))),
        // Kernels with random addresses keep their page tables from programs, which makes every system call slower.
        None => m.image(&format!("{line} nokaslr")).unwrap_or_else(|e| fail(&format!("cannot start: {e}"))),
    }
}

/// A machine for arm64: by KVM alone on an arm64 computer, translated inside of a KVM machine on x86-64.
fn arm64(kernel: Option<&File>, o: Options, devices: impl FnOnce(&Arc<Ram>, &Arc<Kick>) -> Vec<Box<dyn Device>>) -> End {
    use sphyrna_arm::{Cpu, Sys};
    #[cfg(target_arch = "aarch64")]
    if !o.interpret && std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok() { return native(kernel, o, devices).unwrap_or_else(|e| fail(&format!("KVM: {e}"))) }
    if o.processors > 1 { fail("a translated machine has one processor only") }
    let mut m = arm::Machine::new(o.memory).unwrap_or_else(|e| fail(&format!("cannot make the machine: {e}")));
    for d in devices(&m.ram, &m.kick) { m.add(d) }
    let start = load_arm(&mut m, kernel, &o);
    let (ram, kick) = (m.ram.clone(), m.kick.clone());
    let make = || {
        let mut c = Cpu::new(Sys::new(ram.clone(), Box::new(m)));
        c.pc = start.pc;
        c.x[0] = start.x0;
        c
    };
    #[cfg(target_arch = "x86_64")]
    if !o.interpret {
        let broken = |e: std::io::Error| -> ! { fail(&format!("KVM: {e} (--interp does without it, slowly)")) };
        let mut p = sphyrna_kvm::x86::Processor::new(&ram, make).unwrap_or_else(|e| broken(e));
        kick.attach(p.pending());
        return p.run().unwrap_or_else(|e| broken(e))
    }
    #[cfg(target_arch = "aarch64")]
    if !o.interpret {
        let mut p = sphyrna_jit::arm::Processor::new(make());
        kick.attach(p.pending());
        return p.run()
    }
    let mut c = make();
    static PENDING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    kick.attach(&PENDING);
    sphyrna_arm::run(&mut c, &PENDING)
}

#[cfg(target_arch = "aarch64")]
fn native(kernel: Option<&File>, o: Options, devices: impl FnOnce(&Arc<Ram>, &Arc<Kick>) -> Vec<Box<dyn Device>>) -> std::io::Result<End> {
    let vm = sphyrna_kvm::native::Vm::new(o.processors)?;
    let mut m = arm::Machine::native(o.memory, o.processors, vm.kind, vm.raise()?)?;
    for d in devices(&m.ram, &m.kick) { m.add(d) }
    let start = load_arm(&mut m, kernel, &o);
    vm.run(m, start)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn address(s: &str) -> (String, u16) {
        let (Door::Tcp(l), to) = door(s) else { panic!("{s}: not a port") };
        (l.local_addr().unwrap().ip().to_string(), to)
    }

    #[test]
    fn ports() {
        assert_eq!(address("0=80"), ("127.0.0.1".into(), 80));
        assert_eq!(address("0.0.0.0:0=65535"), ("0.0.0.0".into(), 65535));
    }

    /// A socket that nobody listens on any more makes room for a new one.
    #[test]
    fn sockets() {
        let path = std::env::temp_dir().join(format!("sphyrna-door-{}", std::process::id()));
        drop(UnixListener::bind(&path).unwrap());
        let (d, to) = door(&format!("{}=22", path.display()));
        let connects = std::os::unix::net::UnixStream::connect(&path).is_ok();
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(d, Door::Unix(_)) && connects);
        assert_eq!(to, 22);
    }
}
