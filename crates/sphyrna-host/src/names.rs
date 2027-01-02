//! Who knows the names of computers.
use std::net::Ipv4Addr;

/// The name server of this computer.
#[cfg(unix)]
pub fn server() -> Option<Ipv4Addr> { first(&std::fs::read_to_string("/etc/resolv.conf").ok()?) }
/// Of all adapters that lead somewhere, that of the one which Windows prefers.
#[cfg(windows)]
pub fn server() -> Option<Ipv4Addr> {
    use windows_sys::Win32::NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp};
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    // Numbers of 64 bits, as the list has to begin at a multiple of 8.
    let mut b = vec![0u64; 2048];
    // SAFETY: the system writes a list into `b` that points to itself, and nobody changes it while it is read.
    unsafe {
        loop {
            let mut size = (b.len() * 8) as u32;
            let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
            match GetAdaptersAddresses(AF_INET as u32, flags, std::ptr::null(), b.as_mut_ptr() as _, &mut size) {
                0 => break,
                // The list is longer.
                111 if b.len() < 1 << 20 => b.resize((size as usize).div_ceil(8).max(2 * b.len()), 0),
                _ => return None,
            }
        }
        let mut best = None;
        let mut a = b.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(d) = a.as_ref() {
            a = d.Next;
            if d.OperStatus != IfOperStatusUp || d.FirstGatewayAddress.is_null() { continue }
            let Some(s) = d.FirstDnsServerAddress.as_ref() else { continue };
            if (*s.Address.lpSockaddr).sa_family != AF_INET { continue }
            let to = Ipv4Addr::from((*(s.Address.lpSockaddr as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes());
            if best.is_none_or(|(m, _)| d.Ipv4Metric < m) { best = Some((d.Ipv4Metric, to)) }
        }
        best.map(|b| b.1)
    }
}
#[cfg(any(unix, test))]
fn first(t: &str) -> Option<Ipv4Addr> { t.lines().filter_map(|l| l.strip_prefix("nameserver")?.trim().parse().ok()).next() }

#[test]
fn first_server() {
    assert_eq!(first("# nameserver 1.1.1.1\nsearch example.org\nnameserver fe80::1\nnameserver \t10.0.0.1 \nnameserver 10.0.0.2\n"), Some([10, 0, 0, 1].into()));
    assert_eq!(first("search example.org"), None);
}
/// A computer without a network has none.
#[test]
fn this_computer() { if let Some(a) = server() { assert!(!a.is_unspecified() && !a.is_multicast(), "{a}"); println!("{a}") } else { eprintln!("not tested: no name server") } }
