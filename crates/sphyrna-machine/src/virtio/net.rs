//! A network card. What is on the other end of the cable is in `crate::net`.
use super::{Device, Queue};
#[cfg(unix)]
use crate::net::Bridge;
use crate::net::{Nat, CARD};
use sphyrna_mem::Ram;

/// The packets from the guest may be large and without checksums, and it takes such packets too:
/// neither side has to cut or to add up data that never leaves this computer.
const FEATURES: u64 = 1 | 1 << 1 | 1 << 5 | 1 << 7 | 1 << 11 | 1 << 16;
/// The same for IPv6, which our own router does not know.
#[cfg(unix)]
const IPV6: u64 = 1 << 8 | 1 << 12;

enum Cable { Nat(Nat), #[cfg(unix)] Bridge(Bridge) }
pub struct Net { cable: Cable, card: [u8; 6] }
impl Net {
    pub fn new(nat: Nat) -> Net { Net { cable: Cable::Nat(nat), card: CARD } }
    #[cfg(unix)]
    /// On a network with others, each card needs an address of its own.
    pub fn bridge(b: Bridge, card: [u8; 6]) -> Net { Net { cable: Cable::Bridge(b), card } }
}
impl Device for Net {
    fn kind(&self) -> u32 { 1 }
    fn features(&self) -> u64 { match self.cable { Cable::Nat(_) => FEATURES, #[cfg(unix)] Cable::Bridge(_) => FEATURES | IPV6 } }
    fn queues(&self) -> usize { 2 }
    fn config(&self, at: u64) -> u8 { match at { 0..=5 => self.card[at as usize], 6 => 1, _ => 0 } }
    fn work(&mut self, q: &mut [Queue], ram: &Ram) {
        while let Some(r) = q[1].pop(ram) {
            match &mut self.cable { Cable::Nat(n) => n.from_guest(ram, &r.input), #[cfg(unix)] Cable::Bridge(b) => b.from_guest(ram, r.input) }
            q[1].push(ram, r.head, 0);
        }
        match &mut self.cable { Cable::Nat(n) => n.to_guest(ram, &mut q[0]), #[cfg(unix)] Cable::Bridge(b) => b.to_guest(ram, &mut q[0]) }
    }
}
