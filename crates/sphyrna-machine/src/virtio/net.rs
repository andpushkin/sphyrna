//! A network card. What is on the other end of the cable is in `crate::net`.
use super::{Device, Queue};
use crate::net::Nat;
use sphyrna_mem::Ram;

/// The packets from the guest may be large and without checksums, and it takes such packets too:
/// neither side has to cut or to add up data that never leaves this computer.
const FEATURES: u64 = 1 | 1 << 1 | 1 << 5 | 1 << 7 | 1 << 11 | 1 << 16;
const MAC: [u8; 6] = [0x52, 0x54, 0, 0x5e, 0xa3, 1];

pub struct Net(Nat);
impl Net { pub fn new(nat: Nat) -> Net { Net(nat) } }
impl Device for Net {
    fn kind(&self) -> u32 { 1 }
    fn features(&self) -> u64 { FEATURES }
    fn queues(&self) -> usize { 2 }
    fn config(&self, at: u64) -> u8 { match at { 0..=5 => MAC[at as usize], 6 => 1, _ => 0 } }
    fn work(&mut self, q: &mut [Queue], ram: &Ram) {
        while let Some(r) = q[1].pop(ram) {
            self.0.from_guest(ram, &r.input);
            q[1].push(ram, r.head, 0);
        }
        self.0.to_guest(ram, &mut q[0]);
    }
}
