//! Random numbers from the host.
use super::{Device, Queue};
use sphyrna_mem::Ram;
use std::fs::File;

pub struct Entropy(File);
impl Entropy { pub fn new() -> std::io::Result<Entropy> { Ok(Entropy(File::open("/dev/urandom")?)) } }
impl Device for Entropy {
    fn kind(&self) -> u32 { 4 }
    fn work(&mut self, q: &mut [Queue], ram: &Ram) {
        while let Some(r) = q[0].pop(ram) {
            let n = ram.transfer(&self.0, None, &r.output, false).unwrap_or(0);
            q[0].push(ram, r.head, n as u32);
        }
    }
}

#[test]
fn numbers() {
    let ram = Ram::new(1).unwrap();
    let (mut d, q) = super::driver::Driver::new(0x1000);
    d.ask(&ram, &[], &[(0x5000, 64)]);
    Entropy::new().unwrap().work(&mut [q], &ram);
    assert_eq!(d.taken(&ram), Some((0, 64)));
    assert!((0..8).any(|k| ram.read::<u64>(0x5000 + 8 * k) != 0));
}
