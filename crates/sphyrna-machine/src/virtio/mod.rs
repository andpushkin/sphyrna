//! virtio 1.x devices behind a window of memory ("virtio-mmio"), and their queues in guest memory.
mod block;
mod entropy;
mod net;
mod share;

pub use block::{Access, Block};
pub use entropy::Entropy;
pub use net::Net;
pub use share::Share;

use sphyrna_mem::Ram;
use std::sync::atomic::{fence, Ordering::SeqCst};

/// A piece of guest memory: address and length.
pub type Piece = (u64, u32);

/// One request: what the device reads, then what it writes.
#[derive(Default)]
pub struct Request { pub head: u16, pub input: Vec<Piece>, pub output: Vec<Piece> }

#[derive(Default, Clone)]
pub struct Queue {
    size: u32,
    ready: bool,
    descriptors: u64,
    available: u64,
    used: u64,
    next: u16,
    done: u16,
    /// `done` when the guest was last told.
    told: u16,
}
const MOST: u32 = 256;
impl Queue {
    pub fn pop(&mut self, ram: &Ram) -> Option<Request> {
        if !self.ready || ram.read::<u16>(self.available + 2) == self.next { return None }
        let mask = self.size as u16 - 1;
        let head: u16 = ram.read(self.available + 4 + 2 * (self.next & mask) as u64);
        self.next = self.next.wrapping_add(1);
        let mut r = Request { head, ..Request::default() };
        let (mut table, mut size, mut n) = (self.descriptors, self.size, head as u32);
        // No longer than a ring can be, whatever the guest wrote.
        for _ in 0..1024 {
            if n >= size { break }
            let d = table + 16 * n as u64;
            let (at, len, flags) = (ram.read::<u64>(d), ram.read::<u32>(d + 8), ram.read::<u16>(d + 12));
            if flags & 4 != 0 { (table, size, n) = (at, len / 16, 0); continue }
            if flags & 2 != 0 { r.output.push((at, len)) } else { r.input.push((at, len)) }
            if flags & 1 == 0 { break }
            n = ram.read::<u16>(d + 14) as u32;
        }
        Some(r)
    }
    /// The last one was not needed after all.
    pub fn unpop(&mut self) { self.next = self.next.wrapping_sub(1) }
    /// Give a request back, with this many bytes written.
    pub fn push(&mut self, ram: &Ram, head: u16, len: u32) {
        let e = self.used + 4 + 8 * (self.done & (self.size as u16 - 1)) as u64;
        ram.write(e, head as u32);
        ram.write(e + 4, len);
        self.done = self.done.wrapping_add(1);
        fence(SeqCst);
        ram.write(self.used + 2, self.done);
    }
    /// Whether the guest wants an interrupt for what was given back since the last one.
    fn wanted(&mut self, ram: &Ram, by_index: bool) -> bool {
        if self.done == self.told { return false }
        let old = std::mem::replace(&mut self.told, self.done);
        if !by_index { return ram.read::<u16>(self.available) & 1 == 0 }
        let event: u16 = ram.read(self.available + 4 + 2 * self.size as u64);
        self.done.wrapping_sub(event).wrapping_sub(1) < self.done.wrapping_sub(old)
    }
    /// Ask to be told about the next request.
    fn arm(&self, ram: &Ram) { ram.write(self.used + 4 + 8 * self.size as u64, self.next) }
}

/// `len` bytes of these pieces, after the first `skip`.
pub fn part(v: &[Piece], mut skip: u32, mut len: u32) -> Vec<Piece> {
    let mut to = Vec::with_capacity(v.len());
    for &(at, n) in v {
        if skip >= n { skip -= n; continue }
        let k = (n - skip).min(len);
        if k == 0 { break }
        to.push((at + skip as u64, k));
        (skip, len) = (0, len - k);
    }
    to
}
pub fn total(v: &[Piece]) -> u32 { v.iter().fold(0u32, |s, p| s.saturating_add(p.1)) }
/// Small things only: headers and the like. Says how many bytes there were.
pub fn gather(ram: &Ram, v: &[Piece], to: &mut [u8]) -> usize {
    let mut n = 0;
    for &(at, len) in v { for k in 0..len as u64 { if n == to.len() { return n } to[n] = ram.read(at + k); n += 1 } }
    n
}
pub fn scatter(ram: &Ram, v: &[Piece], from: &[u8]) -> usize {
    let mut n = 0;
    for &(at, len) in v { let k = (len as usize).min(from.len() - n); ram.write_bytes(at, &from[n..n + k]); n += k }
    n
}

pub trait Device: Send {
    fn kind(&self) -> u32;
    fn features(&self) -> u64 { 0 }
    fn queues(&self) -> usize { 1 }
    fn config(&self, _at: u64) -> u8 { 0 }
    /// The driver is ready, and agreed on these features.
    fn start(&mut self, _features: u64) {}
    /// Do what waits in the queues, and give back what other threads have finished.
    fn work(&mut self, q: &mut [Queue], ram: &Ram);
}

const INDIRECT: u64 = 1 << 28;
const EVENT_INDEX: u64 = 1 << 29;
const VERSION_1: u64 = 1 << 32;

pub struct Window {
    device: Box<dyn Device>,
    queues: Vec<Queue>,
    status: u32,
    interrupt: u32,
    select: usize,
    page: [u32; 2],
    features: u64,
}
impl Window {
    pub fn new(device: Box<dyn Device>) -> Window {
        let queues = vec![Queue { size: MOST, ..Queue::default() }; device.queues()];
        Window { device, queues, status: 0, interrupt: 0, select: 0, page: [0; 2], features: 0 }
    }
    fn offered(&self) -> u64 { self.device.features() | INDIRECT | EVENT_INDEX | VERSION_1 }

    /// Whether to signal an interrupt.
    pub fn work(&mut self, ram: &Ram) -> bool {
        if self.status & 4 == 0 { return false }
        let by_index = self.features & EVENT_INDEX != 0;
        self.device.work(&mut self.queues, ram);
        if by_index { for q in self.queues.iter().filter(|q| q.ready) { q.arm(ram) } }
        // A request that came just before that would never be told about.
        fence(SeqCst);
        if by_index { self.device.work(&mut self.queues, ram) }
        let mut tell = false;
        for q in self.queues.iter_mut().filter(|q| q.ready) { tell |= q.wanted(ram, by_index) }
        self.interrupt |= tell as u32;
        tell
    }

    pub fn read(&mut self, at: u64, size: usize) -> u64 {
        if at >= 0x100 { return (0..size as u64).fold(0, |v, k| v | (self.device.config(at - 0x100 + k) as u64) << (8 * k)) }
        let q = self.queues.get(self.select);
        (match at {
            0x00 => u32::from_le_bytes(*b"virt"),
            0x04 => 2,
            0x08 => self.device.kind(),
            0x0c => u32::from_le_bytes(*b"sphy"),
            0x10 => if self.page[0] < 2 { (self.offered() >> (32 * self.page[0])) as u32 } else { 0 },
            0x34 => if q.is_some() { MOST } else { 0 },
            0x44 => q.is_some_and(|q| q.ready) as u32,
            0x60 => self.interrupt,
            0x70 => self.status,
            // Shared memory: there is none, which is a length of -1.
            0xb0..=0xbf => u32::MAX,
            _ => 0,
        }) as u64
    }
    /// Whether to signal an interrupt.
    pub fn write(&mut self, at: u64, v: u32, ram: &Ram) -> bool {
        let half = |old: u64, high: bool| if high { old & 0xffff_ffff | (v as u64) << 32 } else { old & !0xffff_ffff | v as u64 };
        match at {
            0x14 => self.page[0] = v,
            0x24 => self.page[1] = v,
            0x20 => if self.page[1] < 2 { self.features = half(self.features, self.page[1] == 1) & self.offered() },
            0x30 => self.select = v as usize,
            0x50 => return self.work(ram),
            0x64 => self.interrupt &= !v,
            0x70 => {
                self.status = v;
                if v == 0 { self.interrupt = 0; self.features = 0; self.queues.fill(Queue { size: MOST, ..Queue::default() }) }
                if v & 4 != 0 { self.device.start(self.features) }
            }
            _ => {
                let Some(q) = self.queues.get_mut(self.select) else { return false };
                match at {
                    0x38 => if v.is_power_of_two() && v <= MOST { q.size = v },
                    0x44 => q.ready = v & 1 != 0,
                    0x80 | 0x84 => q.descriptors = half(q.descriptors, at & 4 != 0),
                    0x90 | 0x94 => q.available = half(q.available, at & 4 != 0),
                    0xa0 | 0xa4 => q.used = half(q.used, at & 4 != 0),
                    _ => {}
                }
            }
        }
        false
    }
}
