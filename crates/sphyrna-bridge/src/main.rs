//! Connects one machine to a network of this computer, and ends. Only the administrator may do that, so this is a program of its own
//! that runs with those rights, and looks whether the user was allowed to have this network.
//!
//!   sphyrna-bridge NETWORK MAC      with a Unix socket as its output
//!
//! Through the socket goes what packets are read from and written to, with the size of the header in front of them as the only byte.
use rustix::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use rustix::net::{self, AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType};
use rustix::thread::{self, CapabilitySet, CapabilitySets};
use sphyrna_bridge::{allows, kind, mac, text, Kind, Mac, RULES};
use std::fs::File;
use std::io::{Error, IoSlice, Read, Result};
use std::os::unix::fs::MetadataExt;

fn fail(m: &str) -> ! {
    eprintln!("{m}");
    std::process::exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).filter_map(|a| a.into_string().ok()).collect();
    let [name, address] = &args[..] else { fail("sphyrna starts this program itself: see sphyrna bridge --help") };
    let address = mac(address).unwrap_or_else(|| fail("the address of a machine's card begins with 52:54:00"));
    let kind = kind(name).unwrap_or_else(|e| fail(&e));
    let user = rustix::process::getuid();
    if !user.is_root() && !rules().is_ok_and(|r| allows(&r, name, user.as_raw())) {
        fail(&format!("nobody has allowed you to connect machines to {name}. An administrator can: sudo sphyrna bridge {name}"))
    }
    let connected = match kind {
        Kind::Bridge => bridge(name, address).map(|f| (f, 12)),
        Kind::Card => card(name, address).map(|f| (f, 10)),
    };
    let (f, head) = connected.unwrap_or_else(|e| match e.raw_os_error() {
        Some(libc::EPERM) => {
            let own = std::env::current_exe().unwrap_or_default();
            fail(&format!("{0} has no rights. The packages give it those; otherwise: sudo chown root {0} && sudo chmod u+s {0}", own.display()))
        }
        _ => fail(&format!("{name}: {e}")),
    });
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut with = SendAncillaryBuffer::new(&mut space);
    let given = [f.as_fd()];
    with.push(SendAncillaryMessage::ScmRights(&given));
    if let Err(e) = net::sendmsg(std::io::stdout(), &[IoSlice::new(&[head])], &mut with, SendFlags::empty()) { fail(&format!("sphyrna does not listen: {e}")) }
}

/// The rules, if nobody but the administrator can have written them.
fn rules() -> Result<String> {
    let mut f = File::open(RULES)?;
    let m = f.metadata()?;
    if m.uid() != 0 || m.mode() & 0o022 != 0 { fail(&format!("others than the administrator can change {RULES}")) }
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    Ok(s)
}

/// Become the user again, but for the right to change networks.
fn step_down() -> Result<()> {
    let (user, group) = (rustix::process::getuid(), rustix::process::getgid());
    if user.is_root() { return Ok(()) }
    thread::set_keep_capabilities(true)?;
    thread::set_thread_res_gid(group, group, group)?;
    thread::set_thread_res_uid(user, user, user)?;
    let all = thread::capabilities(None)?.permitted;
    let few = all & (CapabilitySet::NET_ADMIN | CapabilitySet::NET_RAW);
    Ok(thread::set_capabilities(None, CapabilitySets { effective: few, permitted: few, inheritable: CapabilitySet::empty() })?)
}

/// What the kernel calls `ifreq`: a name, and something about it.
#[repr(C)]
struct Ask { name: [u8; 16], value: [u8; 24] }
impl Ask {
    fn new(name: &str, value: &[u8]) -> Ask {
        let mut a = Ask { name: [0; 16], value: [0; 24] };
        a.name[..name.len()].copy_from_slice(name.as_bytes());
        a.value[..value.len()].copy_from_slice(value);
        a
    }
}
fn checked(r: libc::c_int) -> Result<()> { if r < 0 { Err(Error::last_os_error()) } else { Ok(()) } }
fn ask(f: &impl AsRawFd, what: u64, a: &mut Ask) -> Result<()> {
    // SAFETY: all requests that come here take an `ifreq`, which has this size.
    checked(unsafe { libc::ioctl(f.as_raw_fd(), what as _, a as *mut Ask) })
}
fn option<T>(f: &impl AsRawFd, level: i32, what: i32, v: &T) -> Result<()> {
    // SAFETY: the kernel reads no more than the size that it is told.
    checked(unsafe { libc::setsockopt(f.as_raw_fd(), level, what, v as *const T as _, size_of::<T>() as _) })
}

const ADD_TO_BRIDGE: u64 = 0x89a2;
/// One more port for a bridge, which goes away with the last program that has it open.
fn bridge(name: &str, guest: Mac) -> Result<OwnedFd> {
    let tap = File::options().read(true).write(true).open("/dev/net/tun")?;
    let mtu = about(name, "mtu")?;
    step_down()?;
    let mut a = Ask::new("sphyrna%d", &((libc::IFF_TAP | libc::IFF_NO_PI | libc::IFF_VNET_HDR) as u16).to_ne_bytes());
    ask(&tap, libc::TUNSETIFF as _, &mut a)?;
    let port = String::from_utf8_lossy(&a.name).trim_end_matches('\0').to_owned();
    // SAFETY: the one takes the address of a number, the other a number: large packets and sums that were not calculated are welcome.
    checked(unsafe { libc::ioctl(tap.as_raw_fd(), libc::TUNSETVNETHDRSZ as _, &12i32) })?;
    checked(unsafe { libc::ioctl(tap.as_raw_fd(), libc::TUNSETOFFLOAD as _, (libc::TUN_F_CSUM | libc::TUN_F_TSO4 | libc::TUN_F_TSO6) as libc::c_ulong) })?;
    let any = net::socket_with(AddressFamily::INET, SocketType::DGRAM, SocketFlags::CLOEXEC, None)?;
    // A bridge takes the smallest address of its ports for itself, and should not take this one.
    let mut own = [1, 0, 0xfe, 0, 0, 0, 0, 0];
    own[..2].copy_from_slice(&1u16.to_ne_bytes());
    own[3..].copy_from_slice(&guest[1..]);
    ask(&any, libc::SIOCSIFHWADDR as _, &mut Ask::new(&port, &own))?;
    ask(&any, libc::SIOCSIFMTU as _, &mut Ask::new(&port, &mtu.to_ne_bytes()))?;
    ask(&any, ADD_TO_BRIDGE, &mut Ask::new(name, &about(&port, "ifindex")?.to_ne_bytes()))?;
    ask(&any, libc::SIOCSIFFLAGS as _, &mut Ask::new(&port, &(libc::IFF_UP as u16).to_ne_bytes()))?;
    Ok(tap.into())
}
/// A number that the kernel tells about a network card.
fn about(name: &str, what: &str) -> Result<i32> {
    std::fs::read_to_string(format!("/sys/class/net/{name}/{what}"))?.trim().parse().map_err(|_| Error::from_raw_os_error(libc::ENODEV))
}

const LOCK_FILTER: i32 = 44;
const ADD_MEMBERSHIP: i32 = 1;
const HEADER: i32 = 15;
/// What `ADD_MEMBERSHIP` takes, and its kinds: every group, and one more address.
#[repr(C)]
struct Member { card: i32, kind: u16, len: u16, address: [u8; 8] }
const GROUPS: u16 = 2;
const ADDRESS: u16 = 3;

/// A socket on a card that only hears what is for the machine or for everybody, whoever has it later.
fn card(name: &str, guest: Mac) -> Result<OwnedFd> {
    let card = about(name, "ifindex")?;
    // This computer may be a machine of an emulator itself. What is for it is not for its machines.
    if std::fs::read_to_string(format!("/sys/class/net/{name}/address"))?.trim() == text(guest) { fail(&format!("{} is the address of {name} itself", text(guest))) }
    step_down()?;
    // For no protocol at first, so that it hears nothing.
    // SAFETY: a new descriptor or an error.
    let f = unsafe {
        let f = libc::socket(libc::AF_PACKET, libc::SOCK_RAW | libc::SOCK_CLOEXEC, 0);
        checked(f)?;
        OwnedFd::from_raw_fd(f)
    };
    let (high, low) = (u32::from_be_bytes([guest[0], guest[1], guest[2], guest[3]]), u16::from_be_bytes([guest[4], guest[5]]) as u32);
    let step = |code: u32, jt, jf, k| libc::sock_filter { code: code as u16, jt, jf, k };
    use libc::{BPF_ABS, BPF_B, BPF_H, BPF_JEQ, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_RET, BPF_W};
    let mut filter = [
        step(BPF_LD | BPF_B | BPF_ABS, 0, 0, 0),
        // For a group, which everybody is, too.
        step(BPF_JMP | BPF_JSET | BPF_K, 4, 0, 1),
        step(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0),
        step(BPF_JMP | BPF_JEQ | BPF_K, 0, 3, high),
        step(BPF_LD | BPF_H | BPF_ABS, 0, 0, 4),
        step(BPF_JMP | BPF_JEQ | BPF_K, 0, 1, low),
        step(BPF_RET | BPF_K, 0, 0, 1 << 18),
        step(BPF_RET | BPF_K, 0, 0, 0),
    ];
    option(&f, libc::SOL_SOCKET, libc::SO_ATTACH_FILTER, &libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() })?;
    option(&f, libc::SOL_SOCKET, LOCK_FILTER, &1i32)?;
    option(&f, libc::SOL_PACKET, HEADER, &1i32)?;
    // SAFETY: plain numbers, of which zero is one.
    let mut to: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    (to.sll_family, to.sll_protocol, to.sll_ifindex) = (libc::AF_PACKET as u16, (libc::ETH_P_ALL as u16).to_be(), card);
    // SAFETY: the address of a packet socket, with its size.
    checked(unsafe { libc::bind(f.as_raw_fd(), &raw const to as _, size_of_val(&to) as _) })?;
    let mut address = [0; 8];
    address[..6].copy_from_slice(&guest);
    for (kind, len) in [(ADDRESS, 6), (GROUPS, 0)] { option(&f, libc::SOL_PACKET, ADD_MEMBERSHIP, &Member { card, kind, len, address })? }
    Ok(f)
}
