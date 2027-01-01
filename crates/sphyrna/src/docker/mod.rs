//! `sphyrna docker ...`: the ordinary `docker` command, with an x86-64 machine for it to talk to.
//!
//! Nothing of Docker is changed. The machine runs Ubuntu with Ubuntu's Docker; it is made at the first use
//! and started when needed. The command on this computer is the one that is installed here, told by
//! `DOCKER_HOST` where the daemon is.
mod ports;
pub use ports::publish;

use crate::fail;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SOURCE: &str = "https://cloud-images.ubuntu.com/minimal/releases/resolute/release";
const ROOT: &str = "ubuntu-26.04-minimal-cloudimg-amd64.squashfs";
const KERNEL: &str = "ubuntu-26.04-minimal-cloudimg-amd64-vmlinuz-generic";
const SETUP: &str = include_str!("setup.sh");
/// A translated processor does not have the faults that Linux works around. A real one may.
const REAL: &str = if cfg!(target_arch = "x86_64") { "" } else { "mitigations=off " };
/// Only what is used takes space.
const DISK: u64 = 64 << 30;

const USAGE: &str = "usage: sphyrna docker ...          any docker command, for x86-64 containers
       sphyrna machine start|stop|status|remove
The machine for Docker is made when it is needed for the first time.";

fn home() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share"))).unwrap_or_else(|| fail("HOME is not set"));
    base.join("sphyrna/docker")
}
fn need<T>(r: std::io::Result<T>, what: impl std::fmt::Display) -> T { r.unwrap_or_else(|e| fail(&format!("{what}: {e}"))) }

/// As many processors as this computer has, without those that are less than half as fast as the best, as phones have them: programs wait for the slowest.
fn processors() -> usize {
    let speed = |k: usize| fs::read_to_string(format!("/sys/devices/system/cpu/cpu{k}/cpu_capacity")).ok()?.trim().parse().ok();
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    fast(&(0..all).map_while(speed).collect::<Vec<u32>>()).unwrap_or(all).min(64)
}
fn fast(speeds: &[u32]) -> Option<usize> { let best = *speeds.iter().max()?; Some(speeds.iter().filter(|s| **s >= best.div_ceil(2)).count()) }

struct Machine { dir: PathBuf }
impl Machine {
    fn new() -> Machine {
        use std::os::unix::fs::DirBuilderExt;
        let dir = home();
        // Who can use the socket can do everything in the machine.
        need(fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir), dir.display());
        Machine { dir }
    }
    fn at(&self, n: &str) -> PathBuf { self.dir.join(n) }
    /// Only one at a time makes, starts or removes the machine.
    fn turn(&self) -> File {
        let f = need(File::create(self.at("turn")), "turn");
        need(f.lock(), "turn");
        f
    }
    /// The running machine holds this lock, whatever way it ends.
    fn running(&self) -> bool {
        File::options().read(true).write(true).create(true).truncate(false).open(self.at("running")).is_ok_and(|f| f.try_lock().is_err())
    }
    /// Does Docker answer?
    fn answers(&self) -> bool {
        let ask = || -> std::io::Result<bool> {
            let mut s = UnixStream::connect(self.at("docker.sock"))?;
            s.set_read_timeout(Some(Duration::from_secs(5)))?;
            s.write_all(b"GET /_ping HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n")?;
            let mut b = [0; 12];
            s.read_exact(&mut b)?;
            Ok(b == *b"HTTP/1.1 200")
        };
        ask().unwrap_or(false)
    }

    /// Another `sphyrna boot`, which goes on without this one.
    fn boot(&self) -> Command {
        let mut c = Command::new(need(std::env::current_exe(), "this program"));
        c.arg("boot").stdin(Stdio::null());
        // SAFETY: setsid is allowed between fork and exec.
        unsafe { c.pre_exec(|| { libc::setsid(); Ok(()) }) };
        c
    }

    fn fetch(&self, dir: &str, name: &str, to: &str) {
        let to = self.at(to);
        if to.exists() { return }
        let from = if dir.is_empty() { SOURCE.to_string() } else { format!("{SOURCE}/{dir}") };
        let run = |c: &mut Command| c.stderr(Stdio::inherit()).output().unwrap_or_else(|e| fail(&format!("cannot run {}: {e}", c.get_program().display())));
        let sums = run(Command::new("curl").args(["-fsSL", &format!("{from}/SHA256SUMS")]));
        let sums = String::from_utf8_lossy(&sums.stdout).into_owned();
        let sum = sums.lines().find_map(|l| l.strip_suffix(name)?.strip_suffix(" *")).unwrap_or_else(|| fail(&format!("{from}: no checksum for {name}")));
        let part = to.with_extension("part");
        if !need(Command::new("curl").args(["-fL", "--progress-bar", "-o"]).arg(&part).arg(format!("{from}/{name}")).status(), "curl").success() { fail(&format!("cannot get {name}")) }
        let is = run(Command::new("sha256sum").arg(&part));
        if !String::from_utf8_lossy(&is.stdout).starts_with(sum) { fail(&format!("{name} arrived damaged: its checksum is wrong")) }
        need(fs::rename(&part, &to), to.display());
    }

    fn make(&self) {
        eprintln!("sphyrna: making a machine for Docker in {} (once; takes some minutes and about 1.5 GB)", self.dir.display());
        self.fetch("", ROOT, "ubuntu.squashfs");
        self.fetch("unpacked", KERNEL, "vmlinuz.first");
        let new = |n: &str, size: u64| { let p = self.at(n); need(File::create(&p).and_then(|f| f.set_len(size)), p.display()); p };
        let disk = new("disk.new", DISK);
        let kernel = new("kernel.new", 64 << 20);
        let script = self.at("setup");
        // The end of a disk is filled with something that a shell passes over.
        let mut s = SETUP.as_bytes().to_vec();
        s.resize(s.len().next_multiple_of(4096), b'\n');
        need(fs::write(&script, s), script.display());
        let with = |p: &Path, how: &str| { let mut s = p.as_os_str().to_owned(); s.push(how); s };
        let mut c = self.boot();
        c.arg("--kernel").arg(self.at("vmlinuz.first")).args(["--memory", "2048", "--net"])
            .args(["--append", "console=ttyS0 quiet root=/dev/vda rootfstype=squashfs ro mitigations=off net.ifnames=0 init=/bin/bash -- /dev/vdc"]);
        for d in [with(&self.at("ubuntu.squashfs"), ",ro"), disk.clone().into(), with(&script, ",ro"), kernel.clone().into()] { c.arg("--disk").arg(d); }
        let mut child = need(c.stdout(Stdio::piped()).spawn(), "sphyrna boot");
        let mut log = need(File::create(self.at("setup.log")), "setup.log");
        let mut good = false;
        for l in BufReader::new(child.stdout.take().unwrap()).split(b'\n').map_while(Result::ok) {
            let _ = log.write_all(&l).and_then(|_| log.write_all(b"\n"));
            let l = String::from_utf8_lossy(&l);
            if let Some((_, l)) = l.split_once("SETUP: ") { let l = l.trim(); good = l == "done"; if !good { eprintln!("sphyrna: {l}") } }
        }
        let _ = child.wait();
        if !good { fail(&format!("the machine could not be made; see {}", self.at("setup.log").display())) }
        self.keep_kernel(&kernel);
        for f in ["setup", "ubuntu.squashfs", "vmlinuz.first", "kernel.new"] { let _ = fs::remove_file(self.at(f)); }
        need(fs::rename(&disk, self.at("disk.raw")), "disk.raw");
    }
    /// The kernel that was installed comes out on a disk: its size, then the file.
    fn keep_kernel(&self, from: &Path) {
        let mut f = need(File::open(from), from.display());
        let mut head = [0; 32];
        need(f.read_exact(&mut head), from.display());
        let size = head.strip_prefix(b"SPHYRNA").and_then(|h| std::str::from_utf8(h).ok()?.trim().parse::<u64>().ok()).filter(|n| *n < 64 << 20)
            .unwrap_or_else(|| fail("the machine gave no kernel"));
        need(f.seek(SeekFrom::Start(32)), from.display());
        need(File::create(self.at("vmlinuz")).and_then(|mut t| std::io::copy(&mut f.take(size), &mut t)), "vmlinuz");
    }

    fn start(&self) {
        if self.running() && self.answers() { return }
        let _turn = self.turn();
        if !self.at("disk.raw").exists() { self.make() }
        if !self.running() {
            let log = need(File::create(self.at("console.log")), "console.log");
            let forward = |name: &str, port: &str| { let mut s = self.at(name).into_os_string(); s.push(port); s };
            // The same directory at the same place, so that `-v` means the same.
            let share = std::env::var("SPHYRNA_SHARE").or(std::env::var("HOME")).ok().filter(|d| d.starts_with('/') && d.len() > 1 && !d.contains([' ', ':', '"']));
            let mount = share.as_ref().map_or(String::new(), |d| format!(" systemd.mount-extra=share:{d}:virtiofs:nofail,x-systemd.before=docker.service"));
            let mut c = self.boot();
            if let Some(d) = &share { c.arg("--share").arg(format!("share={d}")); }
            c.args(["--cpus", &std::env::var("SPHYRNA_CPUS").unwrap_or_else(|_| processors().to_string())]);
            c.arg("--kernel").arg(self.at("vmlinuz")).arg("--lock").arg(self.at("running"))
                .args(["--memory", &std::env::var("SPHYRNA_MEMORY").unwrap_or("2048".into())])
                .args(["--append", &format!("console=ttyS0 root=/dev/vda rw {REAL}net.ifnames=0{mount}")])
                .arg("--disk").arg(self.at("disk.raw"))
                .arg("--forward").arg(forward("docker.sock", "=2375")).arg("--forward").arg(forward("off.sock", "=9"))
                .arg("--publish").arg(self.at("docker.sock"));
            need(c.stderr(need(log.try_clone(), "console.log")).stdout(log).spawn(), "sphyrna boot");
        }
        let begin = Instant::now();
        let mut said = false;
        while !self.answers() {
            if begin.elapsed() > Duration::from_secs(1) && !said { eprintln!("sphyrna: starting the machine"); said = true }
            if begin.elapsed() > Duration::from_secs(3) && !self.running() || begin.elapsed() > Duration::from_secs(180) {
                fail(&format!("the machine does not start; see {}", self.at("console.log").display()))
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    fn stop(&self) {
        let _turn = self.turn();
        if !self.running() { return }
        need(UnixStream::connect(self.at("off.sock")), "off.sock");
        let begin = Instant::now();
        while self.running() {
            if begin.elapsed() > Duration::from_secs(60) { fail("the machine does not stop") }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `sphyrna docker ...`
pub fn main(args: impl Iterator<Item = OsString>) -> ! {
    let m = Machine::new();
    m.start();
    let mut host = OsString::from("unix://");
    host.push(m.at("docker.sock"));
    let e = Command::new("docker").args(args).env("DOCKER_HOST", host).env_remove("DOCKER_CONTEXT").exec();
    fail(&format!("cannot run docker: {e}. The ordinary docker command has to be installed here, its daemon has not"))
}

/// `sphyrna machine ...`
pub fn machine(mut args: impl Iterator<Item = OsString>) -> ! {
    let m = Machine::new();
    match args.next().as_ref().and_then(|a| a.to_str()) {
        Some("start") => m.start(),
        Some("stop") => m.stop(),
        Some("status") => {
            let made = m.at("disk.raw").exists();
            println!("{}", if m.running() { if m.answers() { "running" } else { "starting or stopping" } } else if made { "stopped" } else { "not made yet" });
            println!("files: {}", m.dir.display());
        }
        Some("remove") => {
            eprint!("This deletes the machine with all its containers, images and volumes. Type \"yes\" to go on: ");
            let mut l = String::new();
            if std::io::stdin().read_line(&mut l).is_err() || l.trim() != "yes" { fail("nothing was deleted") }
            m.stop();
            for f in ["disk.raw", "vmlinuz", "docker.sock", "off.sock", "console.log", "setup.log"] { let _ = fs::remove_file(m.at(f)); }
        }
        _ => { eprintln!("{USAGE}"); std::process::exit(127) }
    }
    std::process::exit(0)
}

#[test]
fn which_processors() {
    assert_eq!(fast(&[284, 284, 284, 284, 871, 871, 871, 1024]), Some(4));
    assert_eq!(fast(&[1024; 6]), Some(6));
    assert_eq!(fast(&[512, 1024]), Some(2));
    assert_eq!(fast(&[]), None);
}
