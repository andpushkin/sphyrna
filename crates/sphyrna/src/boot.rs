//! `sphyrna boot`: a whole machine that runs a disk image, or a kernel.
#[cfg(unix)]
use crate::bridge;
use crate::{fail, later};
use sphyrna_host::disk::Image;
#[cfg(unix)]
use sphyrna_machine::{net::Bridge, virtio::Share};
use sphyrna_machine::net::{Door, Nat};
use sphyrna_machine::virtio::{Access, Block, Entropy, Net};
use sphyrna_machine::virtio::Device;
use sphyrna_machine::{arm, Kick};
use sphyrna_mem::{End, Ram};
use std::ffi::OsString;
use std::fs::File;
use std::io::IsTerminal;
use std::sync::Arc;

#[cfg(unix)]
pub const USAGE: &str = "usage: sphyrna boot IMAGE[,ro|,temporary] [OPTION]...                      a disk or a CD with a boot loader for UEFI, x86-64 or arm64\n       sphyrna boot --kernel FILE [--initrd FILE] [OPTION]...\noptions: [--append TEXT] [--memory MIB] [--cpus N] [--cpu v1|v2|v3] [--x87 f80|f64] [--interp]\n                 [--disk FILE[,ro|,temporary]]... [--net] [--bridge NETWORK[,MAC]] [--forward SOCKET|[ADDRESS:]PORT=GUESTPORT]... [--publish DOCKERSOCKET]\n                 [--share NAME=DIRECTORY]...\nCtrl-A x stops the machine. Ctrl-A s changes between the screen and the serial port of an image.";
#[cfg(windows)]
pub const USAGE: &str = "usage: sphyrna boot IMAGE[,ro|,temporary] [OPTION]...                      a disk or a CD with a boot loader for UEFI, x86-64\n       sphyrna boot --kernel FILE [--initrd FILE] [OPTION]...\noptions: [--append TEXT] [--memory MIB] [--cpus N]\n                 [--disk FILE[,ro|,temporary]]... [--net] [--forward [ADDRESS:]PORT=GUESTPORT]...\nCtrl-A x stops the machine. Ctrl-A s changes between the screen and the serial port of an image.";

/// What is around the processor, made once there is memory.
pub type Devices = Box<dyn FnOnce(&Arc<Ram>, &Arc<Kick>) -> Vec<Box<dyn Device>>>;
/// What runs the code of a machine for one architecture. Each program of sphyrna has one: `sphyrna` has KVM, a module translates and interprets.
pub struct Engine { pub guest: &'static str, pub native: bool, pub run: fn(Option<&File>, Options, Devices) -> End }

/// With the arguments after `boot`. What the engine cannot do is for a module.
pub fn main(args: impl Iterator<Item = OsString>, engine: Engine) -> ! {
    let given: Vec<OsString> = args.collect();
    let mut args = given.iter().cloned();
    let mut o = Options { interpret: false, processors: processors(), memory: 2048 << 20, append: None, initrd: None, level: None, x87: None };
    let mut kernel = None;
    let mut disks = vec![];
    let mut shares = vec![];
    let (mut net, mut doors) = (false, vec![]);
    let (mut publish, mut lock, mut bridged) = (None, None, None);
    while let Some(a) = args.next() {
        let a = a.to_string_lossy().into_owned();
        if cfg!(windows) { if let Some(m) = missing(&a) { later(m) } }
        let mut value = || args.next().unwrap_or_else(|| fail(&format!("{a} needs a value\n{USAGE}")));
        match a.as_str() {
            "--kernel" => kernel = Some(open(value())),
            "--initrd" => o.initrd = Some(open(value())),
            "--append" => o.append = Some(value().to_string_lossy().into_owned()),
            "--memory" => o.memory = value().to_str().and_then(|s| s.parse::<u64>().ok()).filter(|m| *m < 1 << 40).unwrap_or_else(|| fail("--memory needs a number of MiB")) << 20,
            "--cpus" => o.processors = value().to_str().and_then(|s| s.parse().ok()).filter(|n| (1..=MOST).contains(n)).unwrap_or_else(|| fail(&format!("--cpus needs a number up to {MOST}"))),
            "--disk" => disks.push(value().to_string_lossy().into_owned()),
            "--lock" => lock = Some(value()),
            "--net" => net = true,
            "--bridge" => bridged = Some(value().to_string_lossy().into_owned()),
            "--forward" => doors.push(value().to_string_lossy().into_owned()),
            "--share" => shares.push(value().to_string_lossy().into_owned()),
            "--publish" => publish = Some(value()),
            "--interp" => o.interpret = true,
            #[cfg(target_arch = "aarch64")]
            "--x87" => o.x87 = Some(value().to_string_lossy().into_owned()),
            #[cfg(target_arch = "aarch64")]
            "--cpu" => o.level = Some(value().to_string_lossy().into_owned()),
            _ if !a.starts_with('-') => disks.insert(0, a),
            _ => { eprintln!("{USAGE}"); std::process::exit(if a == "--help" || a == "-h" { 0 } else { 127 }) }
        }
    }
    if kernel.is_none() && (disks.is_empty() || o.initrd.is_some()) { fail(USAGE) }
    if bridged.is_some() && (net || publish.is_some() || !doors.is_empty()) { fail("a machine has either --bridge, where it is on the network itself, or --net, with --forward for ports that lead to it") }
    // An image says by its boot loader what it is for. Without one, the machine for x86-64 says what is missing.
    let guest = match &kernel {
        Some(k) => if arm::boot::is_kernel(k) { "aarch64" } else { "x86_64" },
        None => disks.iter().find_map(|d| sphyrna_machine::uefi::guest(&Arc::new(Image::from_file(open(path_of(d).0.into())))).ok()?).map_or("x86_64", |g| g.architecture),
    };
    #[cfg(windows)]
    if guest == "aarch64" { fail("arm64 machines do not work on Windows yet") }
    #[cfg(unix)]
    if engine.native && (o.interpret || guest != engine.guest || !kvm()) { crate::launch::module("machine", guest, given) }
    if guest != engine.guest { fail(&format!("this is for {guest}, and not for {}", engine.guest)) }
    // Nothing was touched until here, as a module begins again.
    #[cfg(unix)]
    let bridged = bridged.map(|b| {
        // What makes this machine another one than the others here.
        let what = lock.clone().or_else(|| given.iter().skip_while(|a| *a != "--kernel").nth(1).cloned().filter(|_| disks.is_empty())).unwrap_or_else(|| path_of(&disks[0]).0.into());
        let (name, address) = bridge::wanted(&b, &std::path::absolute(&what).unwrap_or(what.into()).to_string_lossy());
        (bridge::open(&name, address), address)
    });
    if let Some(l) = lock {
        let f = File::options().write(true).create(true).truncate(false).open(l).unwrap_or_else(|e| fail(&format!("--lock: {e}")));
        if f.try_lock().is_err() { fail("this machine runs already") }
        // Held as long as this runs, so that others can see it.
        std::mem::forget(f)
    }
    let doors: Vec<_> = doors.iter().map(|d| door(d)).collect();
    // What is around the processor is the same for all.
    let devices = Box::new(move |ram: &Arc<Ram>, kick: &Arc<Kick>| {
        let mut all: Vec<Box<dyn Device>> = vec![];
        for d in disks {
            let (path, access) = path_of(&d);
            let access = access.unwrap_or_else(|| if is_cd(path) { Access::Read } else { Access::Write });
            all.push(Box::new(Block::new(path.as_ref(), access, ram.clone(), kick.clone()).unwrap_or_else(|e| fail(&format!("{path}: {e}")))));
        }
        all.push(Box::new(Entropy::new().unwrap_or_else(|e| fail(&format!("no random numbers: {e}")))));
        if net || !doors.is_empty() {
            let n = Nat::new(kick.clone(), doors).unwrap_or_else(|e| fail(&format!("no network: {e}")));
            #[cfg(unix)]
            if let Some(p) = publish { crate::docker::publish(p.into(), n.doors()) }
            all.push(Box::new(Net::new(n)));
        }
        #[cfg(unix)]
        if let Some(((to, head), address)) = bridged {
            all.push(Box::new(Net::bridge(Bridge::new(kick.clone(), to, head).unwrap_or_else(|e| fail(&format!("no network: {e}"))), address)));
        }
        #[cfg(unix)]
        for s in shares {
            let (tag, dir) = s.split_once('=').unwrap_or_else(|| fail(&format!("--share {s}: say NAME=DIRECTORY")));
            all.push(Box::new(Share::new(dir.as_ref(), tag).unwrap_or_else(|e| fail(&format!("{dir}: {e}")))));
        }
        all
    });
    let end = (engine.run)(kernel.as_ref(), o, devices);
    sphyrna_machine::terminal::restore();
    std::process::exit(match end { End::Off => 0, End::Reset => 3 })
}

/// What a kernel is told if nobody says anything else.
const USUAL: &str = "console=ttyS0";
pub struct Options {
    pub interpret: bool, pub processors: usize, pub memory: u64, pub append: Option<String>, pub initrd: Option<File>,
    /// Which x86-64 the guest finds, and how x87 is calculated.
    pub level: Option<String>, pub x87: Option<String>,
}

/// What this option is called, if only Linux has it until now. A value comes after `=`.
fn missing(option: &str) -> Option<&'static str> {
    match option.split_once('=').unwrap_or((option, "")) {
        ("--forward", to) => to.contains(['/', '\\']).then_some("--forward with a path"),
        (o, _) => ["--share", "--bridge", "--interp", "--publish"].into_iter().find(|m| *m == o),
    }
}

#[cfg(unix)]
/// Whether the processor can run machines itself. On x86-64 a missing KVM is an error and no reason to be slow.
fn kvm() -> bool { cfg!(target_arch = "x86_64") || File::options().read(true).write(true).open("/dev/kvm").is_ok() }

/// The file of a disk, and how it is used if that is said.
fn path_of(d: &str) -> (&str, Option<Access>) { match d.rsplit_once(',') { Some((p, "ro")) => (p, Some(Access::Read)), Some((p, "temporary")) => (p, Some(Access::Temporary)), _ => (d, None) } }
#[test]
fn names_of_disks() {
    assert!(matches!(path_of(r"C:\Meine Bücher\ubuntu 1.raw,temporary"), (r"C:\Meine Bücher\ubuntu 1.raw", Some(Access::Temporary))));
    assert!(matches!(path_of(r"C:\a,b.raw"), (r"C:\a,b.raw", None)));
    assert!(matches!(path_of("/a,b.iso,ro"), ("/a,b.iso", Some(Access::Read))));
}
/// Whether this is the image of a CD, which nobody writes to.
fn is_cd(path: &str) -> bool {
    let mut b = [0; 5];
    Image::open(path.as_ref(), Access::Read).is_ok_and(|f| f.read_exact_at(&mut b, 0x8001).is_ok()) && &b == b"CD001"
}

/// Puts the kernel into memory, or the firmware that looks for one on the disks.
pub fn load(m: &mut sphyrna_machine::pc::Machine, kernel: Option<&File>, o: Options) -> sphyrna_machine::pc::boot::Start {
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
#[cfg(unix)]
pub fn load_arm(m: &mut arm::Machine, kernel: Option<&File>, o: &Options) -> arm::boot::Start {
    let line = o.append.as_deref().unwrap_or(USUAL);
    match kernel {
        Some(k) => arm::boot::linux(&m.ram, k, o.initrd.as_ref(), |i| m.describe(line, i)).unwrap_or_else(|e| fail(&format!("cannot load the kernel: {e}"))),
        // Kernels with random addresses keep their page tables from programs, which makes every system call slower.
        None => m.image(&format!("{line} nokaslr")).unwrap_or_else(|e| fail(&format!("cannot start: {e}"))),
    }
}

/// As many processors as this program may use here, which is what a machine has if nobody says anything else.
pub fn processors() -> usize { std::thread::available_parallelism().map_or(1, |n| n.get()).min(MOST) }
/// More than that a machine cannot have.
const MOST: usize = 64;
fn open(p: OsString) -> File { File::open(&p).unwrap_or_else(|e| fail(&format!("{}: {e}", p.display()))) }

/// A place on the host that leads to a port of the guest. Ports are open to this computer only, unless an address is given.
fn door(s: &str) -> (Door, u16) {
    let (from, to) = s.rsplit_once('=').and_then(|(a, b)| Some((a, b.parse().ok()?))).unwrap_or_else(|| fail(&format!("--forward {s}: say where from and to, such as 8080=80")));
    let bad = |e| -> ! { fail(&format!("--forward {s}: {e}")) };
    if cfg!(windows) { if let Some(m) = missing(&format!("--forward={s}")) { later(m) } }
    #[cfg(unix)]
    if from.contains('/') {
        // Left over from a machine that ended.
        use std::os::unix::fs::FileTypeExt;
        let socket = std::fs::symlink_metadata(from).is_ok_and(|m| m.file_type().is_socket());
        if socket && std::os::unix::net::UnixStream::connect(from).is_err() { let _ = std::fs::remove_file(from); }
        return (Door::Unix(std::os::unix::net::UnixListener::bind(from).unwrap_or_else(|e| bad(e))), to)
    }
    let door = if from.contains(':') { Door::Tcp(std::net::TcpListener::bind(from).unwrap_or_else(|e| bad(e))) }
    else { Door::Tcp(std::net::TcpListener::bind(("127.0.0.1", from.parse().unwrap_or_else(|_| fail(&format!("--forward {s}: which port?"))))).unwrap_or_else(|e| bad(e))) };
    (door, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(s: &str) -> (String, u16) {
        let (d, to) = door(s);
        let l = match d { Door::Tcp(l) => l, #[cfg(unix)] _ => panic!("{s}: not a port") };
        (l.local_addr().unwrap().ip().to_string(), to)
    }

    #[test]
    fn what_windows_cannot_do() {
        for (a, what) in [("--share", "--share"), ("--bridge", "--bridge"), ("--interp", "--interp"), ("--publish", "--publish"),
            ("--forward=/run/x=22", "--forward with a path"), ("--forward=C:\\x=22", "--forward with a path")] { assert_eq!(missing(a), Some(what), "{a}") }
        for a in ["--net", "--disk", "--forward=8080=80", "--forward=0.0.0.0:8080=80"] { assert_eq!(missing(a), None, "{a}") }
    }

    #[test]
    fn ports() {
        assert_eq!(address("0=80"), ("127.0.0.1".into(), 80));
        // For a program that listens to others, the firewall of Windows asks the person at the computer.
        let all = if cfg!(windows) { "127.0.0.2" } else { "0.0.0.0" };
        assert_eq!(address(&format!("{all}:0=65535")), (all.into(), 65535));
    }

    /// A socket that nobody listens on any more makes room for a new one.
    #[cfg(unix)]
    #[test]
    fn sockets() {
        use std::os::unix::net::UnixListener;
        let path = std::env::temp_dir().join(format!("sphyrna-door-{}", std::process::id()));
        drop(UnixListener::bind(&path).unwrap());
        let (d, to) = door(&format!("{}=22", path.display()));
        let connects = std::os::unix::net::UnixStream::connect(&path).is_ok();
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(d, Door::Unix(_)) && connects);
        assert_eq!(to, 22);
    }
}
