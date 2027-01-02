//! Who knows the names of computers.
use std::net::Ipv4Addr;

/// The name server of this computer.
#[cfg(unix)]
pub fn server() -> Option<Ipv4Addr> { first(&std::fs::read_to_string("/etc/resolv.conf").ok()?) }
#[cfg(windows)]
pub fn server() -> Option<Ipv4Addr> { None }
#[cfg(any(unix, test))]
fn first(t: &str) -> Option<Ipv4Addr> { t.lines().filter_map(|l| l.strip_prefix("nameserver")?.trim().parse().ok()).next() }

#[test]
fn first_server() {
    assert_eq!(first("# nameserver 1.1.1.1\nsearch example.org\nnameserver fe80::1\nnameserver \t10.0.0.1 \nnameserver 10.0.0.2\n"), Some([10, 0, 0, 1].into()));
    assert_eq!(first("search example.org"), None);
}
