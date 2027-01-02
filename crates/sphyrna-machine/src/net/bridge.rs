//! The network of a guest that is a computer of its own on the network of this one. Whole packets go from its memory into the kernel
//! and back: through a port of a bridge, or through a socket on a network card. `sphyrna-bridge` opens them, as that needs rights.
use super::poll::Poll;
use crate::kick::Kick;
use crate::virtio::{part, total, Piece, Queue};
use rustix::fd::OwnedFd;
use sphyrna_mem::Ram;
use std::io::{ErrorKind, Result};
use std::sync::Arc;

/// What virtio has in front of each packet. The kernel uses the same, but for the last two bytes, which a socket does not know.
const HEAD: u32 = 12;
pub struct Bridge {
    to: OwnedFd,
    /// How much of the header `to` has.
    head: u32,
    poll: Arc<Poll>,
    /// There may be packets that were not read.
    more: bool,
}
impl Bridge {
    pub fn new(kick: Arc<Kick>, to: OwnedFd, head: u32) -> Result<Bridge> {
        rustix::io::ioctl_fionbio(&to, true)?;
        let poll = Poll::new(kick)?;
        poll.waiter.listen(&to, 1)?;
        Ok(Bridge { to, head, poll, more: true })
    }
    /// A request without that of the header which only the guest knows.
    fn known(&self, v: Vec<Piece>) -> Vec<Piece> {
        if self.head >= HEAD { return v }
        let mut k = part(&v, 0, self.head);
        k.extend(part(&v, HEAD, total(&v).saturating_sub(HEAD)));
        k
    }
    /// What the kernel does not take is lost, as on any network.
    pub fn from_guest(&mut self, ram: &Ram, v: Vec<Piece>) { let _ = ram.stream(&self.to, None, &self.known(v), true); }
    pub fn to_guest(&mut self, ram: &Ram, q: &mut Queue) {
        self.more |= self.poll.take().is_some();
        let mut again = true;
        while self.more {
            let Some(r) = q.pop(ram) else { return };
            match ram.stream(&self.to, None, &self.known(r.output), false) {
                Ok(n) if n as u32 > self.head => q.push(ram, r.head, n as u32 + HEAD - self.head),
                r => {
                    q.unpop();
                    // That the network was down is said once, and is no reason to stop.
                    self.more = again && r.is_err_and(|e| e.kind() != ErrorKind::WouldBlock);
                    again = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::virtio::driver::Driver;
    use rustix::net::{socketpair, AddressFamily, SocketFlags, SocketType};

    /// Whole packets in both directions, with both kinds of headers, and none is lost when the guest has no room.
    #[test]
    fn there_and_back() {
        for head in [10, 12] {
            let (to, network) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None).unwrap();
            let ram = Ram::new(1).unwrap();
            let mut b = Bridge::new(Default::default(), to, head).unwrap();
            let (mut driver, mut queue) = Driver::new(0x1000);
            // The guest's header, whose last two bytes are its own.
            ram.write_bytes(0x10000, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0xaa, 0xbb]);
            ram.write_bytes(0x20000, b"packet");
            b.from_guest(&ram, vec![(0x10000, 12), (0x20000, 6)]);
            let mut got = [0u8; 64];
            let n = rustix::io::read(&network, &mut got).unwrap();
            assert_eq!(got[..n], [&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 0xaa, 0xbb][..head as usize], b"packet"].concat());

            let front = vec![7u8; head as usize];
            for data in [&b"one"[..], b"two"] { rustix::io::write(&network, &[&front[..], data].concat()).unwrap(); }
            for data in [&b"one"[..], b"two"] {
                b.to_guest(&ram, &mut queue);
                assert_eq!(driver.taken(&ram), None);
                driver.ask(&ram, &[], &[(0x30000, 12), (0x40000, 100)]);
                b.to_guest(&ram, &mut queue);
                assert_eq!(driver.taken(&ram).map(|t| t.1), Some(15));
                assert_eq!((0..3).map(|k| ram.read::<u8>(0x40000 + k)).collect::<Vec<_>>(), data);
            }
            driver.ask(&ram, &[], &[(0x30000, 12), (0x40000, 100)]);
            b.to_guest(&ram, &mut queue);
            assert_eq!(driver.taken(&ram), None);
            // The network is gone. There is nothing to wait for.
            drop(network);
            b.more = true;
            b.to_guest(&ram, &mut queue);
            assert!(!b.more && driver.taken(&ram).is_none());
        }
    }
}
