//! What a machine is: its settings, the folder they are in, and the command that runs it.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// What happens to what the guest writes on a disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    #[default]
    Write,
    /// The guest cannot write, as on a CD.
    Read,
    /// The guest can write, and it is gone when the machine is off.
    Temporary,
}
impl Access {
    pub const ALL: [Access; 3] = [Access::Write, Access::Read, Access::Temporary];
    pub fn name(self) -> &'static str {
        match self { Access::Write => "Normal", Access::Read => "Read only", Access::Temporary => "Changes are lost" }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    /// A path, or the name of a file in the folder of the machine.
    pub file: PathBuf,
    #[serde(default)]
    pub access: Access,
}

/// A port of the computer that leads to one of the guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    /// Where the computer listens: only for itself if this is empty.
    #[serde(default)]
    pub address: String,
    pub host: u16,
    pub guest: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    /// What the guest mounts.
    pub name: String,
    pub folder: PathBuf,
}

/// The settings of a machine, as `machine.json` has them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Machine {
    pub name: String,
    pub notes: String,
    /// In MiB.
    pub memory: u64,
    pub processors: usize,
    /// The first one with a boot loader is started.
    pub disks: Vec<Disk>,
    /// A kernel to start instead, with what belongs to it.
    pub kernel: Option<PathBuf>,
    pub initrd: Option<PathBuf>,
    /// More words for the command line of Linux.
    pub append: String,
    pub network: bool,
    /// The network of this computer that the machine is on itself. Empty for NAT.
    pub bridge: String,
    /// Only for NAT.
    pub forwards: Vec<Forward>,
    pub shares: Vec<Share>,
    /// Which x86-64 the guest finds: v1, v2 or v3. Empty for the usual one.
    pub level: String,
    /// x87 calculates with 64 bits, which is faster and less exact.
    pub quick_x87: bool,
}
impl Default for Machine {
    fn default() -> Machine {
        Machine {
            name: String::new(), notes: String::new(), memory: 2048, processors: 1, disks: vec![], kernel: None, initrd: None, append: String::new(),
            network: true, bridge: String::new(), forwards: vec![], shares: vec![], level: String::new(), quick_x87: false,
        }
    }
}

pub const LEAST_MEMORY: u64 = 128;
pub const MOST_PROCESSORS: usize = 64;

impl Machine {
    /// What is wrong with the settings, if anything is.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() { return Err("The machine needs a name".into()) }
        if self.memory < LEAST_MEMORY { return Err(format!("A machine needs at least {LEAST_MEMORY} MB of memory")) }
        if !(1..=MOST_PROCESSORS).contains(&self.processors) { return Err(format!("A machine has 1 to {MOST_PROCESSORS} processors")) }
        if self.disks.is_empty() && self.kernel.is_none() { return Err("The machine needs a disk, a CD or a kernel to start from".into()) }
        for d in &self.disks {
            let Some(s) = d.file.to_str() else { return Err(format!("{}: the name of this file is not text", d.file.display())) };
            if s.is_empty() { return Err("A disk needs a file".into()) }
            // That would be an option for sphyrna.
            if s.ends_with(",ro") || s.ends_with(",temporary") { return Err(format!("{s}: the name of a disk cannot end like this")) }
        }
        let mut seen = HashSet::new();
        for f in &self.forwards {
            if f.host == 0 || f.guest == 0 { return Err("A port is a number from 1 to 65535".into()) }
            if !seen.insert(f.host) { return Err(format!("Port {} is forwarded twice", f.host)) }
            if !f.address.is_empty() && f.address.parse::<std::net::Ipv4Addr>().is_err() { return Err(format!("{} is no address like 127.0.0.1", f.address)) }
        }
        let mut seen = HashSet::new();
        for s in &self.shares {
            if s.name.is_empty() || s.name.len() > 36 || s.name.contains(['=', ' ', '/', ',']) { return Err(format!("\"{}\" cannot be the name of a shared folder: up to 36 letters, without spaces", s.name)) }
            if !seen.insert(&s.name) { return Err(format!("Two shared folders are named {}", s.name)) }
            if s.folder.as_os_str().is_empty() { return Err(format!("The shared folder {} needs a folder", s.name)) }
        }
        Ok(())
    }

    /// What `sphyrna` is told to run this machine, whose own files are in `folder`.
    pub fn arguments(&self, folder: &Path) -> Vec<String> {
        let text = |p: &Path| folder.join(p).to_string_lossy().into_owned();
        let mut a: Vec<String> = vec!["boot".into()];
        let mut add = |name: &str, value: String| a.extend([name.into(), value]);
        if let Some(k) = &self.kernel {
            add("--kernel", text(k));
            if let Some(i) = &self.initrd { add("--initrd", text(i)) }
        }
        for d in &self.disks {
            let end = match d.access { Access::Write => "", Access::Read => ",ro", Access::Temporary => ",temporary" };
            add("--disk", text(&d.file) + end)
        }
        if !self.append.trim().is_empty() { add("--append", self.append.trim().into()) }
        add("--memory", self.memory.to_string());
        add("--cpus", self.processors.to_string());
        // Only the emulator has these, and only on arm64.
        if cfg!(target_arch = "aarch64") {
            if !self.level.is_empty() { add("--cpu", self.level.clone()) }
            if self.quick_x87 { add("--x87", "f64".into()) }
        }
        if self.network && !self.bridge.is_empty() { add("--bridge", self.bridge.clone()) }
        let nat = self.network && self.bridge.is_empty();
        if nat {
            for f in &self.forwards {
                let address = if f.address.is_empty() { String::new() } else { format!("{}:", f.address) };
                add("--forward", format!("{address}{}={}", f.host, f.guest))
            }
        }
        for s in &self.shares { add("--share", format!("{}={}", s.name, s.folder.display())) }
        if nat { a.push("--net".into()) }
        a
    }

    /// The kind of computer that the guest is made for, as far as its files say.
    pub fn architecture(&self, folder: &Path) -> Option<&'static str> {
        if let Some(k) = &self.kernel {
            return File::open(folder.join(k)).ok().map(|f| if sphyrna_machine::arm::boot::is_kernel(&f) { "aarch64" } else { "x86_64" })
        }
        self.disks.iter().find_map(|d| system_on(&folder.join(&d.file)))
    }
}

/// What a file is that somebody wants to start from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cd,
    Disk,
    Kernel,
    /// An image in a format that sphyrna does not read, and its name.
    Foreign(&'static str),
    Missing,
}
/// What the beginning of a file says about it.
pub fn kind(file: &Path) -> Kind {
    use std::os::unix::fs::FileExt;
    // Reading anything else could wait forever.
    let Some(f) = File::open(file).ok().filter(|f| f.metadata().is_ok_and(|m| m.is_file())) else { return Kind::Missing };
    let has = |at: u64, what: &[u8]| { let mut b = vec![0; what.len()]; f.read_exact_at(&mut b, at).is_ok() && b == what };
    let foreign: [(u64, &[u8], &str); 7] = [
        (0, b"QFI\xfb", "qcow2"), (0, b"KDMV", "VMDK"), (0, b"# Disk DescriptorFile", "VMDK"), (64, &[0x7f, 0x10, 0xda, 0xbe], "VDI"), (0, b"vhdxfile", "VHDX"),
        (0, b"\xfd7zXZ\0", "xz"), (0, b"PK\x03\x04", "zip"),
    ];
    if has(0x8001, b"CD001") { return Kind::Cd }
    if let Some(f) = foreign.iter().find(|f| has(f.0, f.1)) { return Kind::Foreign(f.2) }
    // A disk can begin with anything, so that it only is a kernel if no computer can start from it.
    if system_on(file).is_none() && (has(0x202, b"HdrS") || sphyrna_machine::arm::boot::is_kernel(&f)) { return Kind::Kernel }
    Kind::Disk
}
/// The same in words, with what can be done about it.
pub fn describe(file: &Path) -> Result<String, String> {
    let size = size(file).map_or(String::new(), |(all, _)| bytes(all));
    let system = system_on(file);
    match (kind(file), system) {
        (Kind::Missing, _) => Err("There is no such file".into()),
        (Kind::Foreign(f @ ("xz" | "zip")), _) => Err(format!("This is packed ({f}). Unpack it first")),
        (Kind::Foreign(f), _) => Err(format!("This is an image in the format {f}, and sphyrna reads raw ones: qemu-img convert -O raw makes one")),
        (Kind::Kernel, _) => Ok(format!("A Linux kernel, {size}")),
        (Kind::Cd, Some(s)) => Ok(format!("A CD for {}, {size}", spelled(s))),
        (Kind::Cd, None) => Err(format!("A CD that no machine can start from, as it has nothing for UEFI ({size})")),
        (Kind::Disk, Some(s)) => Ok(format!("A disk with a system for {}, {size}", spelled(s))),
        (Kind::Disk, None) => Ok(format!("A disk without a system, {size}")),
    }
}

/// What kind of computer can start from this disk or CD. `None` if none can.
pub fn system_on(file: &Path) -> Option<&'static str> {
    let f = File::open(file).ok().filter(|f| f.metadata().is_ok_and(|m| m.is_file()))?;
    Some(sphyrna_machine::uefi::guest(&std::sync::Arc::new(sphyrna_host::disk::Image::from_file(f))).ok()??.architecture)
}
/// As people write it.
pub fn spelled(architecture: &str) -> &'static str { if architecture == "aarch64" { "arm64" } else { "x86-64" } }

/// Makes an empty disk that only takes the room that is used.
pub fn make_disk(file: &Path, megabytes: u64) -> io::Result<()> {
    let f = File::options().write(true).create_new(true).open(file)?;
    let end = f.set_len(megabytes << 20);
    if end.is_err() { let _ = fs::remove_file(file); }
    end
}
/// The size of a file, and how much of it takes room.
pub fn size(file: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(file).ok().filter(|m| m.is_file()).map(|m| (m.len(), m.blocks() * 512))
}
/// A number of bytes for people.
pub fn bytes(n: u64) -> String {
    let (mut x, mut unit) = (n as f64, 0);
    while x >= 1000. && unit < 4 { x /= 1024.; unit += 1 }
    let unit = ["bytes", "KB", "MB", "GB", "TB"][unit];
    if x < 10. && (x * 10.).round() % 10. != 0. { format!("{x:.1} {unit}") } else { format!("{x:.0} {unit}") }
}

/// The folder with all machines. Each of them has a folder in it.
#[derive(Clone, Debug)]
pub struct Store { pub root: PathBuf }
pub const SETTINGS: &str = "machine.json";

impl Store {
    pub fn usual() -> Store { Store { root: data_folder().join("machines") } }
    pub fn folder(&self, id: &str) -> PathBuf { self.root.join(id) }
    /// All machines by their names. Those that cannot be read come with what is wrong.
    pub fn all(&self) -> Vec<(String, Result<Machine, String>)> {
        let Ok(dir) = fs::read_dir(&self.root) else { return vec![] };
        let mut all: Vec<_> = dir.flatten().filter(|e| e.path().join(SETTINGS).exists()).filter_map(|e| e.file_name().into_string().ok())
            .map(|id| { let m = self.load(&id); (id, m) }).collect();
        all.sort_by_key(|(id, m)| (m.as_ref().map_or(id.clone(), |m| m.name.clone()).to_lowercase(), id.clone()));
        all
    }
    pub fn load(&self, id: &str) -> Result<Machine, String> {
        let file = self.folder(id).join(SETTINGS);
        let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
    }
    /// Writes the settings so that there are always either the old or the new ones.
    pub fn save(&self, id: &str, m: &Machine) -> io::Result<()> {
        let folder = self.folder(id);
        fs::create_dir_all(&folder)?;
        let new = folder.join(".machine.json.new");
        let f = File::create(&new)?;
        serde_json::to_writer_pretty(&f, m)?;
        f.sync_all()?;
        fs::rename(new, folder.join(SETTINGS))
    }
    /// A folder for a new machine, named as it is.
    pub fn make(&self, name: &str) -> io::Result<String> {
        fs::create_dir_all(&self.root)?;
        let id = folder_name(name);
        for n in 1.. {
            let id = if n == 1 { id.clone() } else { format!("{id}-{n}") };
            match fs::create_dir(self.folder(&id)) {
                Ok(()) => return Ok(id),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }
    /// The disks that are in the folder of the machine, which nobody else needs.
    pub fn own_disks(&self, id: &str, m: &Machine) -> Vec<PathBuf> {
        let folder = self.folder(id);
        m.disks.iter().map(|d| folder.join(&d.file)).filter(|p| p.parent() == Some(&folder) && p.is_file()).collect()
    }
    /// Forgets a machine. Files elsewhere stay as they are; the disks in its folder stay too, if they are to.
    pub fn remove(&self, id: &str, m: &Machine, disks: bool) -> io::Result<()> {
        let folder = self.folder(id);
        if disks { for d in self.own_disks(id, m) { fs::remove_file(d)? } }
        for f in [SETTINGS].into_iter().chain(crate::keeper::FILES) {
            match fs::remove_file(folder.join(f)) { Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e), _ => {} }
        }
        // Only if nothing is left in it.
        let _ = fs::remove_dir(folder);
        Ok(())
    }
}

/// Where programs of this person keep their files.
pub fn data_folder() -> PathBuf {
    let of = |v: &str| std::env::var_os(v).map(PathBuf::from).filter(|p| p.is_absolute());
    of("XDG_DATA_HOME").unwrap_or_else(|| of("HOME").unwrap_or_else(|| "/".into()).join(".local/share")).join("sphyrna")
}
/// A name for a folder that no shell or program has trouble with.
fn folder_name(name: &str) -> String {
    let mut s = String::new();
    for c in name.trim().chars() {
        let c = if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '-' };
        if !(c == '-' && s.ends_with('-')) && !(c == '.' && s.is_empty()) && s.len() < 40 { s.push(c) }
    }
    let s = s.trim_matches('-');
    if s.is_empty() { "machine".into() } else { s.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty folder for a test, which is gone afterwards.
    struct Temporary(PathBuf);
    impl Temporary {
        fn new(name: &str) -> Temporary {
            let p = std::env::temp_dir().join(format!("sphyrna-gui-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Temporary(p)
        }
    }
    impl Drop for Temporary { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

    fn machine() -> Machine { Machine { name: "Debian".into(), disks: vec![Disk { file: "disk.raw".into(), access: Access::Write }], ..Machine::default() } }

    #[test]
    fn the_command() {
        let mut m = machine();
        m.disks.push(Disk { file: "/cd/debian.iso".into(), access: Access::Read });
        m.processors = 4;
        m.forwards.push(Forward { address: String::new(), host: 2222, guest: 22 });
        m.forwards.push(Forward { address: "0.0.0.0".into(), host: 8080, guest: 80 });
        m.shares.push(Share { name: "home".into(), folder: "/home/me".into() });
        let want = "boot --disk /m/disk.raw --disk /cd/debian.iso,ro --memory 2048 --cpus 4 --forward 2222=22 --forward 0.0.0.0:8080=80 --share home=/home/me --net";
        assert_eq!(m.arguments(Path::new("/m")).join(" "), want);
        // On a network of its own it is reached without ports of this computer.
        m.bridge = "br0".into();
        assert!(m.arguments(Path::new("/m")).join(" ").ends_with("--cpus 4 --bridge br0 --share home=/home/me"));
        // Without a network there is nothing to forward to.
        m.network = false;
        assert!(!m.arguments(Path::new("/m")).iter().any(|a| a == "--forward" || a == "--net" || a == "--bridge"));
    }
    #[test]
    fn a_kernel() {
        let m = Machine { kernel: Some("/k/vmlinuz".into()), initrd: Some("initrd".into()), append: " quiet ".into(), network: false, disks: vec![], ..machine() };
        assert_eq!(m.arguments(Path::new("/m")).join(" "), "boot --kernel /k/vmlinuz --initrd /m/initrd --append quiet --memory 2048 --cpus 1");
        assert_eq!(m.check(), Ok(()));
    }
    #[test]
    fn what_is_wrong() {
        let wrong = |f: fn(&mut Machine)| { let mut m = machine(); f(&mut m); m.check().unwrap_err() };
        assert_eq!(machine().check(), Ok(()));
        assert!(wrong(|m| m.name = " ".into()).contains("name"));
        assert!(wrong(|m| m.disks.clear()).contains("start from"));
        assert!(wrong(|m| m.memory = 1).contains("memory"));
        assert!(wrong(|m| m.processors = 65).contains("64"));
        assert!(wrong(|m| m.forwards = vec![Forward { address: String::new(), host: 1, guest: 2 }; 2]).contains("twice"));
        assert!(wrong(|m| m.forwards = vec![Forward { address: "here".into(), host: 1, guest: 2 }]).contains("here"));
        assert!(wrong(|m| m.shares = vec![Share { name: "a b".into(), folder: "/".into() }]).contains("a b"));
    }
    #[test]
    fn kept_and_removed() {
        let t = Temporary::new("store");
        let s = Store { root: t.0.join("machines") };
        assert!(s.all().is_empty());
        let (a, b) = (s.make("My Debian!").unwrap(), s.make("My Debian?").unwrap());
        assert_eq!((a.as_str(), b.as_str()), ("My-Debian", "My-Debian-2"));
        make_disk(&s.folder(&a).join("disk.raw"), 100).unwrap();
        assert_eq!(size(&s.folder(&a).join("disk.raw")), Some((100 << 20, 0)));
        let m = machine();
        s.save(&a, &m).unwrap();
        // One without settings is none.
        assert_eq!(s.all(), [(a.clone(), Ok(m.clone()))]);
        assert!(make_disk(&s.folder(&a).join("disk.raw"), 1).is_err());
        s.remove(&a, &m, false).unwrap();
        assert!(s.all().is_empty() && s.folder(&a).join("disk.raw").exists());
        s.save(&a, &m).unwrap();
        s.remove(&a, &m, true).unwrap();
        assert!(!s.folder(&a).exists());
    }
    #[test]
    fn disks_elsewhere_stay() {
        let t = Temporary::new("elsewhere");
        let s = Store { root: t.0.join("machines") };
        let other = t.0.join("other.raw");
        make_disk(&other, 1).unwrap();
        let m = Machine { disks: vec![Disk { file: other.clone(), access: Access::Write }, Disk { file: "../../other.raw".into(), access: Access::Write }], ..machine() };
        let id = s.make("x").unwrap();
        s.save(&id, &m).unwrap();
        s.remove(&id, &m, true).unwrap();
        assert!(other.exists());
    }
    #[test]
    fn old_settings_can_be_read() {
        let m: Machine = serde_json::from_str(r#"{"name":"a","disks":[{"file":"d"}],"something":1}"#).unwrap();
        assert_eq!((m.memory, m.disks[0].access, m.network, m.bridge.as_str()), (2048, Access::Write, true, ""));
    }
    #[test]
    fn what_files_are() {
        let t = Temporary::new("kinds");
        let with = |name: &str, at: usize, what: &[u8]| { let mut b = vec![0; 0x9000]; b[at..at + what.len()].copy_from_slice(what); let p = t.0.join(name); fs::write(&p, b).unwrap(); p };
        assert_eq!(kind(&with("cd", 0x8001, b"CD001")), Kind::Cd);
        assert_eq!(kind(&with("linux", 0x202, b"HdrS")), Kind::Kernel);
        assert_eq!(kind(&with("arm", 56, b"ARM\x64")), Kind::Kernel);
        assert_eq!(kind(&with("q", 0, b"QFI\xfb")), Kind::Foreign("qcow2"));
        assert_eq!(kind(&with("v", 64, &[0x7f, 0x10, 0xda, 0xbe])), Kind::Foreign("VDI"));
        assert_eq!(kind(&with("empty", 0, b"")), Kind::Disk);
        assert_eq!((kind(&t.0), kind(&t.0.join("nothing"))), (Kind::Missing, Kind::Missing));
        assert_eq!(describe(&t.0.join("empty")).unwrap(), "A disk without a system, 36 KB");
        assert!(describe(&t.0.join("q")).unwrap_err().contains("qemu-img"));
    }
    #[test]
    fn sizes() {
        assert_eq!([0, 1000, 1536, 20 << 30, 999 << 20].map(bytes), ["0 bytes", "1 KB", "1.5 KB", "20 GB", "999 MB"]);
    }
    #[test]
    fn names_of_folders() {
        assert_eq!(["../x", "Ubuntu 26.04", "Мой", "", ".a"].map(folder_name), ["x", "Ubuntu-26.04", "machine", "machine", "a"]);
    }
}
