//! `sphyrna bridge`, which says who may connect machines to the networks of this computer, and the way to one of them.
use crate::{fail, launch};
use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
use sphyrna_bridge::{all, allows, kind, mac, text, Kind, Mac, RULES};
use std::ffi::OsString;
use std::io::{IoSliceMut, Write};
use std::os::fd::OwnedFd;
use std::os::unix::{fs::PermissionsExt, net::UnixStream};
use std::process::Command;

const USAGE: &str = "usage: sphyrna bridge                         which networks there are for machines, and whether you may use them\n       sudo sphyrna bridge NETWORK [USER]     allow yourself, or USER, or everybody, to connect machines to this one";

pub fn main(args: impl Iterator<Item = OsString>) -> ! {
    let args: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    match &args[..] {
        [] => list(),
        [a, ..] if a.starts_with('-') => println!("{USAGE}"),
        [name] => allow(name, None),
        [name, user] => allow(name, Some(user)),
        _ => fail(USAGE),
    }
    std::process::exit(0)
}

fn list() {
    let rules = std::fs::read_to_string(RULES).unwrap_or_default();
    let user = rustix::process::getuid();
    let all = all();
    if all.is_empty() { println!("There is no network that a machine can be connected to: that takes a bridge, or a card with a cable.") }
    for (name, kind) in all {
        let what = match kind { Kind::Bridge => "a bridge", Kind::Card => "a network card" };
        let may = if user.is_root() || allows(&rules, &name, user.as_raw()) { "allowed".into() } else { format!("not allowed yet: sudo sphyrna bridge {name}") };
        println!("{name:<15} {what:<14} {may}")
    }
}

/// Adds a rule for somebody: who is named, or who called `sudo` or `pkexec`.
fn allow(name: &str, user: Option<&str>) {
    if let Err(e) = kind(name) { fail(&e) }
    if !rustix::process::geteuid().is_root() { fail(&format!("only an administrator can allow that: sudo sphyrna bridge {name}")) }
    let caller = || ["SUDO_UID", "PKEXEC_UID"].iter().find_map(|v| std::env::var(v).ok());
    let who = match user {
        Some("everybody") => "everybody".into(),
        Some(u) => {
            let id = Command::new("id").args(["-u", "--", u]).output().ok().filter(|o| o.status.success()).and_then(|o| String::from_utf8(o.stdout).ok());
            id.unwrap_or_else(|| fail(&format!("there is no user {u}"))).trim().to_owned()
        }
        None => caller().filter(|u| u.parse::<u32>().is_ok_and(|u| u != 0)).unwrap_or_else(|| fail(&format!("say for whom: sphyrna bridge {name} USER"))),
    };
    let old = std::fs::read_to_string(RULES).unwrap_or_default();
    if who.parse().is_ok_and(|u| allows(&old, name, u)) || old.lines().any(|l| l.split_whitespace().eq([name, &who])) { println!("That was allowed already."); return }
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(std::path::Path::new(RULES).parent().expect("a file in a directory"))?;
        let mut f = std::fs::File::options().append(true).create(true).open(RULES)?;
        if old.is_empty() { writeln!(f, "# Who may connect machines of sphyrna to which network: its name, and the number of a user or \"everybody\".")? }
        else if !old.ends_with('\n') { writeln!(f)? }
        writeln!(f, "{name} {who}")?;
        // Everybody may read it, and nobody else may write it, whatever the mask of files is.
        f.set_permissions(PermissionsExt::from_mode(0o644))
    };
    write().unwrap_or_else(|e| fail(&format!("{RULES}: {e}")));
    println!("Allowed. To take it back, remove the line \"{name} {who}\" from {RULES}.")
}

/// A network and the address of the machine's card on it, as `--bridge` has them. Without an address it is made from `what`, and is
/// the same each time: the network may have given the machine a name or a number for it.
pub fn wanted(s: &str, what: &str) -> (String, Mac) {
    let (name, address) = match s.split_once(',') { Some((n, a)) => (n, Some(a)), None => (s, None) };
    let address = match address {
        Some(a) => mac(&a.to_ascii_lowercase()).unwrap_or_else(|| fail(&format!("--bridge {s}: an address is like 52:54:00:12:34:56, and begins like that"))),
        None => {
            let computer = std::fs::read_to_string("/etc/machine-id").unwrap_or_default();
            let n = computer.bytes().chain(what.bytes()).fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
            let n = (n ^ n >> 32).to_be_bytes();
            [0x52, 0x54, 0, n[5], n[6], n[7]]
        }
    };
    (name.to_owned(), address)
}

/// What packets are read from and written to, and how long their header is. A small program that has the rights opens it.
pub fn open(name: &str, address: Mac) -> (OwnedFd, u32) {
    if let Err(e) = kind(name) { fail(&format!("--bridge: {e}")) }
    let bad = |e: std::io::Error| -> ! { fail(&format!("--bridge {name}: {e}")) };
    let path = launch::find("sphyrna-bridge").unwrap_or_else(|| fail("there is no sphyrna-bridge, which --bridge needs"));
    let (own, its) = UnixStream::pair().unwrap_or_else(|e| bad(e));
    // What is wrong it says itself.
    let r = Command::new(&path).args([name, &text(address)]).stdout(OwnedFd::from(its)).stderr(std::process::Stdio::piped()).output().unwrap_or_else(|e| bad(e));
    if !r.status.success() { fail(&format!("--bridge: {}", String::from_utf8_lossy(&r.stderr).trim())) }
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let (mut with, mut head) = (RecvAncillaryBuffer::new(&mut space), [0]);
    rustix::net::recvmsg(&own, &mut [IoSliceMut::new(&mut head)], &mut with, RecvFlags::CMSG_CLOEXEC).unwrap_or_else(|e| bad(e.into()));
    let f = with.drain().find_map(|m| match m { RecvAncillaryMessage::ScmRights(mut f) => f.next(), _ => None });
    (f.unwrap_or_else(|| fail(&format!("--bridge {name}: {} gave nothing", path.display()))), head[0] as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let (name, a) = wanted("eth0", "/machines/one");
        assert_eq!((name.as_str(), &a[..3], mac(&text(a))), ("eth0", &[0x52, 0x54, 0][..], Some(a)));
        assert_eq!(wanted("br0", "/machines/one").1, a);
        assert_ne!(wanted("eth0", "/machines/two").1, a);
        assert_eq!(wanted("eth0,52:54:00:AB:cd:01", ""), ("eth0".into(), [0x52, 0x54, 0, 0xab, 0xcd, 1]));
    }
}
