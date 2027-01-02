//! virtio 1.x devices behind a window of memory ("virtio-mmio"), and their queues in guest memory.
mod block;
mod entropy;
mod net;
#[cfg(unix)]
mod share;

pub use block::{Access, Block};
pub use entropy::Entropy;
pub use net::Net;
#[cfg(unix)]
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
        // Processors other than that of the guest may see the request later than its number.
        fence(SeqCst);
        let mask = self.size as u16 - 1;
        let head: u16 = ram.read(self.available + 4 + 2 * (self.next & mask) as u64);
        self.next = self.next.wrapping_add(1);
        let mut r = Request { head, ..Request::default() };
        let (mut table, mut size, mut n) = (self.descriptors, self.size, head as u32);
        // No longer than a ring can be, whatever the guest wrote.
        for _ in 0..1024 {
            if n >= size { break }
            let d = |k: u64| table.wrapping_add(16 * n as u64 + k);
            let (at, len, flags) = (ram.read::<u64>(d(0)), ram.read::<u32>(d(8)), ram.read::<u16>(d(12)));
            if flags & 4 != 0 { (table, size, n) = (at, len / 16, 0); continue }
            if flags & 2 != 0 { r.output.push((at, len)) } else { r.input.push((at, len)) }
            if flags & 1 == 0 { break }
            n = ram.read::<u16>(d(14)) as u32;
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
    /// What the firmware can start from.
    fn disk(&self) -> Option<crate::uefi::Disk> { None }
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
    /// Somebody calls `look` again and again after each call of the guest, and `work` in the end.
    pub watched: bool,
    shown: Option<Shown>,
}
/// A page with what `read` says, for a guest that reads it without us.
struct Shown(*mut u8);
// SAFETY: it stays as long as the program, and only its window writes to it.
unsafe impl Send for Shown {}
impl Shown {
    // SAFETY: only `Window` calls this, with places in the page.
    fn put(&self, at: u64, v: u32) { unsafe { (self.0.add(at as usize) as *mut u32).write_volatile(v) } }
}
impl Window {
    pub fn new(device: Box<dyn Device>) -> Window {
        let queues = vec![Queue { size: MOST, ..Queue::default() }; device.queues()];
        Window { device, queues, status: 0, interrupt: 0, select: 0, page: [0; 2], features: 0, watched: false, shown: None }
    }
    fn offered(&self) -> u64 { self.device.features() | INDIRECT | EVENT_INDEX | VERSION_1 }

    /// Whether to signal an interrupt.
    pub fn work(&mut self, ram: &Ram) -> bool {
        if self.status & 4 == 0 { return false }
        let by_index = self.features & EVENT_INDEX != 0;
        self.device.work(&mut self.queues, ram);
        while by_index {
            for q in self.queues.iter().filter(|q| q.ready) { q.arm(ram) }
            // A request that came just before that would never be told about.
            fence(SeqCst);
            let asked: Vec<u16> = self.queues.iter().map(|q| q.next).collect();
            self.device.work(&mut self.queues, ram);
            // Nor would one after those that were found now.
            if self.queues.iter().map(|q| q.next).eq(asked) { break }
        }
        self.tell(ram)
    }
    /// Do what waits, but do not ask to be told of more. Whether there was something, and whether to signal an interrupt.
    pub fn look(&mut self, ram: &Ram) -> (bool, bool) {
        if self.status & 4 == 0 { return (false, false) }
        let all = |w: &Window| w.queues.iter().fold(0u32, |n, q| n.wrapping_add(q.next as u32).wrapping_add((q.done as u32) << 16));
        let before = all(self);
        self.device.work(&mut self.queues, ram);
        if all(self) == before { return (false, false) }
        (true, self.tell(ram))
    }
    fn tell(&mut self, ram: &Ram) -> bool {
        // The guest asks for an interrupt and looks for what was given back once more. Here it is the other way round: what was given
        // back must be seen before its wish is read, or both miss it.
        fence(SeqCst);
        let by_index = self.features & EVENT_INDEX != 0;
        let mut tell = false;
        for q in self.queues.iter_mut().filter(|q| q.ready) { tell |= q.wanted(ram, by_index) }
        self.interrupt |= tell as u32;
        self.show_interrupt();
        tell
    }

    /// A page with what `read` says, kept up to date from now on.
    pub fn show(&mut self) -> std::io::Result<*mut u8> {
        let p = sphyrna_host::memory::reserve(4096, &[0..4096], false)?;
        self.shown = Some(Shown(p));
        self.show_all();
        Ok(p)
    }
    fn show_all(&mut self) { for at in (0..0x200).step_by(4) { let v = self.read(at, 4) as u32; if let Some(s) = &self.shown { s.put(at, v) } } }
    fn show_interrupt(&self) { if let Some(s) = &self.shown { s.put(0x60, self.interrupt) } }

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
        match at {
            0x50 => return if self.watched { self.look(ram).1 } else { self.work(ram) },
            0x64 => { self.interrupt &= !v; self.show_interrupt() }
            _ => { self.set(at, v); if self.shown.is_some() { self.show_all() } }
        }
        false
    }
    fn set(&mut self, at: u64, v: u32) {
        let half = |old: u64, high: bool| if high { old & 0xffff_ffff | (v as u64) << 32 } else { old & !0xffff_ffff | v as u64 };
        match at {
            0x14 => self.page[0] = v,
            0x24 => self.page[1] = v,
            0x20 => if self.page[1] < 2 { self.features = half(self.features, self.page[1] == 1) & self.offered() },
            0x30 => self.select = v as usize,
            0x70 => {
                self.status = v;
                if v == 0 { self.interrupt = 0; self.features = 0; self.queues.fill(Queue { size: MOST, ..Queue::default() }) }
                if v & 4 != 0 { self.device.start(self.features) }
            }
            _ => {
                let Some(q) = self.queues.get_mut(self.select) else { return };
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
    }
}

/// The guest's side of a queue, for tests.
#[cfg(test)]
pub(crate) mod driver {
    use super::*;

    pub struct Driver { at: u64, next: u16, seen: u16, free: u16 }
    const SIZE: u16 = 8;
    impl Driver {
        /// The queue is in the three pages from `at` on.
        pub fn new(at: u64) -> (Driver, Queue) {
            (Driver { at, next: 0, seen: 0, free: 0 }, Queue { size: SIZE as u32, ready: true, descriptors: at, available: at + 0x1000, used: at + 0x2000, ..Queue::default() })
        }
        pub fn describe(&self, ram: &Ram, n: u16, p: Piece, flags: u16, next: u16) {
            let d = self.at + 16 * n as u64;
            ram.write(d, p.0);
            ram.write(d + 8, p.1);
            ram.write(d + 12, flags);
            ram.write(d + 14, next)
        }
        /// Make the descriptor `head` and those behind it a request.
        pub fn offer(&mut self, ram: &Ram, head: u16) {
            ram.write(self.at + 0x1004 + 2 * (self.next % SIZE) as u64, head);
            self.next = self.next.wrapping_add(1);
            ram.write(self.at + 0x1002, self.next)
        }
        /// A request with these pieces, in the next free descriptors.
        pub fn ask(&mut self, ram: &Ram, input: &[Piece], output: &[Piece]) -> u16 {
            let (head, n) = (self.free, input.len() + output.len());
            for (k, p) in input.iter().chain(output).enumerate() {
                let own = (head + k as u16) % SIZE;
                self.describe(ram, own, *p, (k + 1 < n) as u16 | if k < input.len() { 0 } else { 2 }, (own + 1) % SIZE)
            }
            self.free = (head + n as u16) % SIZE;
            self.offer(ram, head);
            head
        }
        /// What came back next: which one, and how many bytes were written.
        pub fn taken(&mut self, ram: &Ram) -> Option<(u16, u32)> {
            if ram.read::<u16>(self.at + 0x2002) == self.seen { return None }
            let e = self.at + 0x2004 + 8 * (self.seen % SIZE) as u64;
            self.seen = self.seen.wrapping_add(1);
            Some((ram.read::<u32>(e) as u16, ram.read(e + 4)))
        }
        pub fn flags(&self, ram: &Ram, v: u16) { ram.write(self.at + 0x1000, v) }
        /// Interrupt when this many were given back.
        pub fn event(&self, ram: &Ram, v: u16) { ram.write(self.at + 0x1004 + 2 * SIZE as u64, v) }
        pub fn armed(&self, ram: &Ram) -> u16 { ram.read(self.at + 0x2004 + 8 * SIZE as u64) }
    }
}

#[cfg(test)]
mod tests {
    use super::driver::Driver;
    use super::*;

    #[test]
    fn pieces() {
        let v = [(0x100, 4), (0x200, 0), (0x300, 6)];
        assert_eq!(total(&v), 10);
        assert_eq!(total(&[(0, u32::MAX), (0, 2)]), u32::MAX);
        assert_eq!(part(&v, 0, 4), [(0x100, 4)]);
        assert_eq!(part(&v, 2, 5), [(0x102, 2), (0x300, 3)]);
        assert_eq!(part(&v, 4, 100), [(0x300, 6)]);
        assert_eq!(part(&v, 10, 1), []);
        let ram = Ram::new(1).unwrap();
        assert_eq!(scatter(&ram, &v, b"abcdefgh"), 8);
        assert_eq!((ram.read::<u8>(0x103), ram.read::<u8>(0x300), ram.read::<u8>(0x304)), (b'd', b'e', 0));
        let mut b = [1; 12];
        assert_eq!(gather(&ram, &v, &mut b), 10);
        assert_eq!(&b, b"abcdefgh\0\0\x01\x01");
        assert_eq!(gather(&ram, &v, &mut b[..3]), 3);
    }

    #[test]
    fn requests() {
        let ram = Ram::new(1).unwrap();
        let (mut d, mut q) = Driver::new(0x1000);
        assert!(q.pop(&ram).is_none());
        // More than once around the ring.
        for k in 0..20u32 {
            let head = d.ask(&ram, &[(0x5000, 16), (0x6000, k)], &[(0x7000, 1)]);
            let r = q.pop(&ram).unwrap();
            assert_eq!((r.head, &r.input[..], &r.output[..]), (head, &[(0x5000, 16), (0x6000, k)][..], &[(0x7000, 1)][..]));
            assert!(q.pop(&ram).is_none() && d.taken(&ram).is_none());
            q.push(&ram, r.head, k);
            assert_eq!(d.taken(&ram), Some((head, k)));
        }
        // One that is given back to the guest's side is there again.
        let head = d.ask(&ram, &[(1, 1)], &[]);
        assert_eq!(q.pop(&ram).unwrap().head, head);
        q.unpop();
        assert_eq!(q.pop(&ram).unwrap().head, head);
    }

    #[test]
    fn requests_by_a_table() {
        let ram = Ram::new(1).unwrap();
        let (mut d, mut q) = Driver::new(0x1000);
        let table = Driver::new(0x5000).0;
        table.describe(&ram, 0, (0x100, 1), 1, 2);
        table.describe(&ram, 2, (0x200, 2), 2, 0);
        d.describe(&ram, 3, (0x5000, 48), 4, 0);
        d.offer(&ram, 3);
        let r = q.pop(&ram).unwrap();
        assert_eq!((r.head, r.input, r.output), (3, vec![(0x100, 1)], vec![(0x200, 2)]));
    }

    /// Whatever the guest writes, a request ends.
    #[test]
    fn broken_requests() {
        let ram = Ram::new(1).unwrap();
        let (mut d, mut q) = Driver::new(0x1000);
        // A ring of descriptors; one that is not there; tables in themselves.
        d.describe(&ram, 0, (0x100, 1), 1, 0);
        d.offer(&ram, 0);
        assert_eq!(q.pop(&ram).unwrap().input.len(), 1024);
        d.offer(&ram, 99);
        let r = q.pop(&ram).unwrap();
        assert_eq!((r.head, r.input.len(), r.output.len()), (99, 0, 0));
        d.describe(&ram, 1, (0x1010, 16), 4, 0);
        d.offer(&ram, 1);
        assert_eq!(q.pop(&ram).unwrap().input.len(), 0);
        d.describe(&ram, 2, (u64::MAX - 7, 160), 4, 0);
        d.offer(&ram, 2);
        assert!(q.pop(&ram).is_some());
    }

    #[test]
    fn interrupts() {
        let ram = Ram::new(1).unwrap();
        let (d, mut q) = Driver::new(0x1000);
        assert!(!q.wanted(&ram, false));
        q.push(&ram, 0, 0);
        assert!(q.wanted(&ram, false) && !q.wanted(&ram, false));
        d.flags(&ram, 1);
        q.push(&ram, 0, 0);
        assert!(!q.wanted(&ram, false));
        // By index: when the third is there, and not before. Two were given back.
        d.event(&ram, 3);
        q.push(&ram, 0, 0);
        assert!(!q.wanted(&ram, true));
        q.push(&ram, 0, 0);
        q.push(&ram, 0, 0);
        assert!(q.wanted(&ram, true));
        q.push(&ram, 0, 0);
        assert!(!q.wanted(&ram, true));
    }

    /// Gives back what it gets.
    struct Echo(u64);
    impl Device for Echo {
        fn kind(&self) -> u32 { 77 }
        fn features(&self) -> u64 { 5 }
        fn config(&self, at: u64) -> u8 { at as u8 + 1 }
        fn start(&mut self, f: u64) { self.0 = f }
        fn work(&mut self, q: &mut [Queue], ram: &Ram) {
            while let Some(r) = q[0].pop(ram) {
                let mut b = [0; 64];
                let n = gather(ram, &r.input, &mut b);
                let n = scatter(ram, &r.output, &b[..n]);
                q[0].push(ram, r.head, n as u32)
            }
        }
    }

    /// As a driver begins.
    #[test]
    fn a_window() {
        let ram = Ram::new(1).unwrap();
        let mut w = Window::new(Box::new(Echo(0)));
        assert_eq!([0, 4, 8, 0x34, 0x44, 0x70, 0xb0].map(|a| w.read(a, 4)), [0x7472_6976, 2, 77, 256, 0, 0, 0xffff_ffff]);
        assert_eq!((w.read(0x100, 4), w.read(0x102, 2), w.read(0x107, 1)), (0x0403_0201, 0x0403, 8));
        let mut offered = 0;
        for k in 0..3 { w.write(0x14, k, &ram); offered |= (w.read(0x10, 4) as u128) << (32 * k) }
        assert_eq!(offered, (VERSION_1 | EVENT_INDEX | INDIRECT | 5) as u128);
        // What was not offered cannot be had.
        for (page, v) in [(0, !0), (1, !0)] { w.write(0x24, page, &ram); w.write(0x20, v, &ram); }
        assert_eq!(w.features as u128, offered);
        let mut d = Driver::new(0x1000).0;
        for (at, v) in [(0x30, 0), (0x38, 7), (0x38, 512), (0x38, 8), (0x80, 0x1000), (0x90, 0x2000), (0xa0, 0x3000), (0x44, 1)] { w.write(at, v, &ram); }
        assert_eq!((w.queues[0].size, w.read(0x44, 4)), (8, 1));
        ram.write(0x5000, 0x1234u16);
        d.ask(&ram, &[(0x5000, 2)], &[(0x6000, 8)]);
        // Not before the driver is ready.
        assert!(!w.write(0x50, 0, &ram) && d.taken(&ram).is_none());
        w.write(0x70, 15, &ram);
        assert!(w.write(0x50, 0, &ram));
        assert_eq!((d.taken(&ram), ram.read::<u16>(0x6000), d.armed(&ram)), (Some((0, 2)), 0x1234, 1));
        assert_eq!(w.read(0x60, 4), 1);
        w.write(0x64, 1, &ram);
        assert_eq!(w.read(0x60, 4), 0);
        // There is no second queue.
        w.write(0x30, 1, &ram);
        assert!(!w.write(0x44, 1, &ram) && w.read(0x34, 4) == 0);
        w.write(0x70, 0, &ram);
        w.write(0x30, 0, &ram);
        assert_eq!((w.read(0x44, 4), w.features), (0, 0));
    }

    /// Its guest has another processor: that one asks for more while the first request is being looked for.
    struct Busy { guest: Driver, times: u32 }
    impl Device for Busy {
        fn kind(&self) -> u32 { 78 }
        fn work(&mut self, q: &mut [Queue], ram: &Ram) {
            self.times += 1;
            if self.times == 2 { self.guest.ask(ram, &[(0x5000, 1)], &[]); }
            while let Some(r) = q[0].pop(ram) { q[0].push(ram, r.head, 0) }
        }
    }

    /// The guest says nothing about a request after the one that the device asked to be told of. So it must always be the next.
    #[test]
    fn told_about_the_next_request() {
        let ram = Ram::new(1).unwrap();
        let (guest, q) = Driver::new(0x1000);
        let mut w = Window::new(Box::new(Busy { guest, times: 0 }));
        (w.status, w.features, w.queues) = (15, EVENT_INDEX, vec![q]);
        w.work(&ram);
        assert_eq!((w.queues[0].next, ram.read::<u16>(0x3000 + 4 + 8 * 8)), (1, 1));
    }

    /// Who looks by itself does not ask to be told. The last look before it stops is `work`, which asks, and sees what came just before.
    #[test]
    fn looked_at_without_asking() {
        let ram = Ram::new(1).unwrap();
        let (mut guest, q) = Driver::new(0x1000);
        let mut w = Window::new(Box::new(Echo(0)));
        (w.status, w.features, w.queues) = (15, EVENT_INDEX, vec![q]);
        w.work(&ram);
        assert_eq!(guest.armed(&ram), 0);
        assert_eq!(w.look(&ram), (false, false));
        guest.ask(&ram, &[(0x5000, 1)], &[]);
        assert_eq!(w.look(&ram), (true, true));
        assert_eq!((guest.taken(&ram), guest.armed(&ram), w.read(0x60, 4)), (Some((0, 0)), 0, 1));
        // This one does not want an interrupt yet, and comes after the last look.
        guest.ask(&ram, &[(0x5000, 1)], &[]);
        assert!(!w.work(&ram));
        assert_eq!((guest.taken(&ram), guest.armed(&ram)), (Some((1, 0)), 2));
        // With a watch, a call of the guest is only a look.
        w.watched = true;
        guest.ask(&ram, &[(0x5000, 1)], &[]);
        w.write(0x50, 0, &ram);
        assert_eq!((guest.taken(&ram), guest.armed(&ram)), (Some((2, 0)), 2));
        // Not before the driver is ready.
        w.status = 0;
        guest.ask(&ram, &[(0x5000, 1)], &[]);
        assert_eq!((w.look(&ram), guest.taken(&ram)), ((false, false), None));
    }

    /// The page that the guest reads without us always says what `read` says.
    #[test]
    fn the_same_in_memory() {
        let ram = Ram::new(1).unwrap();
        let mut w = Window::new(Box::new(Echo(0)));
        let page = w.show().unwrap() as *const u8;
        let same = |w: &mut Window| {
            for at in (0..0x200).step_by(4) {
                // SAFETY: a page that stays as long as the program.
                let there = unsafe { (page.add(at) as *const u32).read_volatile() };
                assert_eq!(there as u64, w.read(at as u64, 4) & 0xffff_ffff, "{at:#x}")
            }
        };
        same(&mut w);
        let mut d = Driver::new(0x1000).0;
        for (at, v) in [(0x14, 1), (0x24, 1), (0x20, 1), (0x14, 0), (0x30, 1), (0x30, 0), (0x38, 8), (0x80, 0x1000), (0x90, 0x2000), (0xa0, 0x3000), (0x44, 1), (0x70, 15)] { w.write(at, v, &ram); same(&mut w) }
        // An interrupt by a call, by a look and by `work`, and the answer to each.
        for k in 0..3 {
            d.event(&ram, k);
            d.ask(&ram, &[(0x5000, 2)], &[]);
            assert!(match k { 0 => w.write(0x50, 0, &ram), 1 => w.look(&ram).1, _ => w.work(&ram) });
            assert_eq!(w.read(0x60, 4), 1);
            same(&mut w);
            w.write(0x64, 1, &ram);
            same(&mut w);
        }
        w.write(0x70, 0, &ram);
        same(&mut w);
    }
}
