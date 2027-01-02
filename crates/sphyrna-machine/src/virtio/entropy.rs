//! Random numbers from the host.
use super::{Device, Queue};
use sphyrna_mem::Ram;

pub struct Entropy;
impl Entropy { pub fn new() -> std::io::Result<Entropy> { sphyrna_host::random::fill(&mut [0]).map(|_| Entropy) } }
impl Device for Entropy {
    fn kind(&self) -> u32 { 4 }
    fn work(&mut self, q: &mut [Queue], ram: &Ram) {
        while let Some(r) = q[0].pop(ram) {
            // A guest that wants more asks again.
            let (mut b, mut n) = ([0; 4096], 0);
            if sphyrna_host::random::fill(&mut b).is_ok() {
                for (at, len) in &r.output {
                    let len = (*len as usize).min(b.len() - n);
                    if ram.host(*at, len as u64).is_none() { break }
                    ram.write_bytes(*at, &b[n..n + len]);
                    n += len;
                }
            }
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
