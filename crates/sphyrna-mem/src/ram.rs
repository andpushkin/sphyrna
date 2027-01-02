use crate::bounds::fits;
use crate::Crew;
use sphyrna_host::{disk::Image, memory::reserve, Slice};
use std::os::fd::AsRawFd;
use std::sync::atomic::{fence, AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering::*};
use std::sync::Mutex;

/// The guest's memory, from physical address 0.
///
/// The guest and the devices change it at any time, so nothing here ever gives out a Rust reference
/// to it. Every address is checked, and the few lines with raw pointers are all in this file.
pub struct Ram {
    base: *mut u8,
    size: u64,
    notes: &'static [Note],
    changed: Mutex<Vec<u64>>,
    /// How many changes nobody has dealt with yet.
    any: AtomicU64,
    settling: Mutex<()>,
    /// The processors that use this memory.
    pub crew: Crew,
}
const WATCHED: u64 = 1;
const SETTLED: u64 = 2;
/// What is known of a page.
#[repr(C)]
struct Note {
    /// `WATCHED`: an engine keeps something made from the contents, such as translated code. `SETTLED`: all processors know that. Above these a number that
    /// grows with each change while that is so, and when it ends. So what was made from the contents is still right if the number is the one from before.
    state: AtomicU64,
    /// One bit for each processor that may write there without asking.
    writers: AtomicU64,
}
// SAFETY: all access is by atomic operations or by the kernel.
unsafe impl Send for Ram {}
unsafe impl Sync for Ram {}

/// Numbers that memory can hold in any state. Other processors see what is read and written here in the order that x86 promises.
pub trait Plain: Copy {
    fn get(p: *mut u8) -> Self;
    fn put(self, p: *mut u8);
    /// Puts `new` there if this is what is there. Otherwise says what is.
    fn replace(self, p: *mut u8, new: Self) -> Result<Self, Self>;
}
macro_rules! plain { ($($t:ty, $a:ty);*) => { $(impl Plain for $t {
    // SAFETY: only `Ram` calls these, with an aligned pointer into its memory.
    fn get(p: *mut u8) -> Self { unsafe { (*(p as *const $a)).load(Acquire) } }
    fn put(self, p: *mut u8) { unsafe { (*(p as *const $a)).store(self, Release) } }
    fn replace(self, p: *mut u8, new: Self) -> Result<Self, Self> { unsafe { (*(p as *const $a)).compare_exchange(self, new, SeqCst, SeqCst) } }
})* } }
plain!(u8, AtomicU8; u16, AtomicU16; u32, AtomicU32; u64, AtomicU64);

const HUGE: usize = 2 << 20;
/// Devices are in the last GiB below 4 GiB. Memory that does not fit below them goes on after them.
const GAP: std::ops::Range<u64> = 3 << 30..4 << 30;

impl Ram {
    /// `size` is rounded up to 2 MiB, so that the host can use large pages.
    pub fn new(size: u64) -> std::io::Result<Ram> {
        let size = (size as usize).next_multiple_of(HUGE);
        // The gap has addresses here too, which nothing uses: so a place in the guest's memory is always as far from the beginning as its address says.
        let size = if size as u64 > GAP.start { size + (GAP.end - GAP.start) as usize } else { size };
        let all = Ram { base: std::ptr::null_mut(), size: size as u64, notes: &[], changed: Mutex::new(vec![]), any: AtomicU64::new(0), settling: Mutex::new(()), crew: Crew::default() };
        let base = reserve(size, &all.pieces().iter().map(|(at, len)| *at as usize..(at + len) as usize).collect::<Vec<_>>(), true)?;
        // There are notes for the gap too, as somebody may ask for them.
        let n = size >> 12;
        let notes = reserve(n * size_of::<Note>(), std::slice::from_ref(&(0..n * size_of::<Note>())), false)?;
        // SAFETY: it stays as long as the program. All zeros is a good note.
        let notes = unsafe { std::slice::from_raw_parts(notes as *const Note, n) };
        Ok(Ram { base, notes, ..all })
    }
    /// Where the last piece ends.
    pub fn size(&self) -> u64 { self.size }
    /// Where the first piece ends, which begins at 0.
    pub fn low(&self) -> u64 { self.size.min(GAP.start) }
    /// All pieces: addresses and lengths.
    pub fn pieces(&self) -> Vec<(u64, u64)> { [(0, self.low()), (GAP.end, self.size.saturating_sub(GAP.end))].into_iter().filter(|p| p.1 > 0).collect() }

    /// Where the host has `len` bytes at `at`, if all of them are RAM.
    pub fn host(&self, at: u64, len: u64) -> Option<*mut u8> {
        // SAFETY: inside of the mapping, which `fits` is proven to say.
        (fits(at, len, self.size) && (self.size <= GAP.start || at >= GAP.end || fits(at, len, GAP.start))).then(|| unsafe { self.base.add(at as usize) })
    }

    /// An aligned number. What is not RAM reads as all ones, as on a bus without a device.
    pub fn read<T: Plain + Default + std::ops::Not<Output = T>>(&self, at: u64) -> T {
        let n = std::mem::size_of::<T>() as u64;
        match self.host(at, n) { Some(p) if at % n == 0 => T::get(p), _ => !T::default() }
    }
    /// The 16 bytes from any address on, as far as there are. Instructions are read this way.
    pub fn bytes(&self, at: u64) -> [u8; 16] {
        let (first, shift) = (at & !7, 8 * (at & 7) as u32);
        let two = self.read::<u64>(first) as u128 | (self.read::<u64>(first.wrapping_add(8)) as u128) << 64;
        let v = if shift == 0 { two } else { two >> shift | (self.read::<u64>(first.wrapping_add(16)) as u128) << (128 - shift) };
        v.to_le_bytes()
    }
    /// A number of 64 bits at a multiple of 4, which is enough for 32-bit programs.
    pub fn read_long(&self, at: u64) -> u64 { self.read::<u32>(at) as u64 | (self.read::<u32>(at.wrapping_add(4)) as u64) << 32 }
    pub fn write<T: Plain>(&self, at: u64, v: T) {
        let n = std::mem::size_of::<T>() as u64;
        if let Some(p) = self.host(at, n) { if at % n == 0 { v.put(p); self.wrote(at, n) } }
    }
    /// Change an aligned number in one step, which no other processor can come between. Gives back what was there, or nothing if this is not RAM.
    pub fn update<T: Plain>(&self, at: u64, mut f: impl FnMut(T) -> T) -> Option<T> {
        let n = std::mem::size_of::<T>() as u64;
        let p = self.host(at, n).filter(|_| at % n == 0)?;
        let mut old = T::get(p);
        while let Err(v) = old.replace(p, f(old)) { old = v }
        self.wrote(at, n);
        Some(old)
    }
    /// Mark an entry of a page table as a processor does, which is no change of its page. False if it is no longer the one that was `seen`.
    pub fn mark<T: Plain>(&self, at: u64, seen: T, marked: T) -> bool {
        self.host(at, std::mem::size_of::<T>() as u64).filter(|_| at % std::mem::size_of::<T>() as u64 == 0).is_some_and(|p| seen.replace(p, marked).is_ok())
    }
    /// What would come after the last address of all goes nowhere.
    pub fn write_bytes(&self, at: u64, b: &[u8]) { for (a, b) in (at..=u64::MAX).zip(b) { self.write(a, *b) } }

    /// Copy forwards, as `rep movs` does with elements of `unit` bytes. False if that is not the same as a plain copy.
    pub fn copy(&self, from: u64, to: u64, len: u64, unit: u64) -> bool {
        if to > from && to - from < len || from > to && from - to < unit { return false }
        let (Some(a), Some(b)) = (self.host(from, len), self.host(to, len)) else { return false };
        self.order();
        // SAFETY: both are RAM.
        unsafe { std::ptr::copy(a, b, len as usize) }
        self.wrote(to, len);
        true
    }
    /// Fill with the lowest `unit` bytes of `v`. False if it is not RAM.
    pub fn fill(&self, to: u64, len: u64, v: u64, unit: usize) -> bool {
        let Some(p) = self.host(to, len) else { return false };
        let b = v.to_le_bytes();
        self.order();
        // SAFETY: the range is RAM.
        unsafe {
            if b[..unit].iter().all(|x| *x == b[0]) { p.write_bytes(b[0], len as usize) }
            else { for k in 0..len as usize { p.add(k).write(b[k % unit]) } }
        }
        self.wrote(to, len);
        true
    }

    /// The pieces as the kernel wants them, if all are RAM.
    fn vectors(&self, v: &[(u64, u32)]) -> std::io::Result<Vec<Slice>> {
        v.iter().map(|&(at, len)| Some(Slice { at: self.host(at, len as u64)?, len: len as usize }))
            .collect::<Option<_>>().ok_or_else(|| std::io::Error::from_raw_os_error(libc::EFAULT))
    }
    fn wrote_pieces(&self, v: &[(u64, u32)], mut left: u64) { for &(at, len) in v { let n = left.min(len as u64); self.wrote(at, n); left -= n } }

    /// Let the kernel move data between a disk and the pieces of memory in `to`, without a copy here.
    /// Says how many bytes were moved.
    pub fn transfer(&self, f: &Image, offset: u64, to: &[(u64, u32)], into_file: bool) -> std::io::Result<usize> {
        // SAFETY: every piece was checked to be RAM.
        let n = unsafe { f.transfer(offset, &self.vectors(to)?, into_file)? };
        if !into_file { self.wrote_pieces(to, n as u64) }
        Ok(n)
    }
    /// The same with anything that Linux has a number for. What has no places has no `offset`.
    pub fn stream(&self, f: &impl AsRawFd, offset: Option<u64>, to: &[(u64, u32)], into_file: bool) -> std::io::Result<usize> {
        let v = self.vectors(to)?;
        // A `Slice` is the same as an `iovec`.
        let (fd, p, n) = (f.as_raw_fd(), v.as_ptr() as *const libc::iovec, v.len() as i32);
        // SAFETY: every piece was checked to be RAM.
        let r = unsafe { match (offset, into_file) {
            (Some(o), true) => libc::pwritev(fd, p, n, o as i64),
            (Some(o), false) => libc::preadv(fd, p, n, o as i64),
            (None, true) => libc::writev(fd, p, n),
            (None, false) => libc::readv(fd, p, n),
        } };
        if r < 0 { return Err(std::io::Error::last_os_error()) }
        if !into_file { self.wrote_pieces(to, r as u64) }
        Ok(r as usize)
    }
    /// Send these pieces over a socket, as much as goes without waiting.
    pub fn send(&self, s: &impl AsRawFd, from: &[(u64, u32)]) -> std::io::Result<usize> { self.message(s, from, true) }
    /// Receive from a socket what is there already, and leave it there.
    pub fn peek(&self, s: &impl AsRawFd, to: &[(u64, u32)]) -> std::io::Result<usize> {
        let n = self.message(s, to, false)?;
        self.wrote_pieces(to, n as u64);
        Ok(n)
    }
    fn message(&self, s: &impl AsRawFd, pieces: &[(u64, u32)], send: bool) -> std::io::Result<usize> {
        let mut v = self.vectors(pieces)?;
        // SAFETY: every piece was checked to be RAM, and all else in the header may be zero.
        let r = unsafe {
            let mut m: libc::msghdr = std::mem::zeroed();
            m.msg_iov = v.as_mut_ptr() as *mut libc::iovec;
            m.msg_iovlen = v.len() as _;
            if send { libc::sendmsg(s.as_raw_fd(), &m, libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) }
            else { libc::recvmsg(s.as_raw_fd(), &mut m, libc::MSG_DONTWAIT | libc::MSG_PEEK) }
        };
        if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(r as usize) }
    }

    /// Ask to be told when this page changes in another way than by the engine itself.
    pub fn watch(&self, page: u64, on: bool) {
        let Some(n) = self.notes.get(page as usize) else { return };
        if on { n.state.fetch_or(WATCHED, SeqCst); return fence(SeqCst) }
        let mut v = n.state.load(SeqCst);
        while v & WATCHED != 0 { match n.state.compare_exchange(v, (v | WATCHED | SETTLED) + 1, SeqCst, SeqCst) { Ok(_) => break, Err(now) => v = now } }
    }
    pub fn is_watched(&self, page: u64) -> bool { self.notes.get(page as usize).is_some_and(|n| n.state.load(SeqCst) & WATCHED != 0) }
    /// A number that is another one after each change of a watched page. To be read before the page is watched, and that before its contents are read.
    pub fn version(&self, page: u64) -> u64 { self.notes.get(page as usize).map_or(0, |n| n.state.load(Acquire) >> 2) }
    /// Whether the page is watched and nobody writes there without telling any more.
    pub fn is_settled(&self, page: u64) -> bool { self.notes.get(page as usize).is_some_and(|n| n.state.load(SeqCst) & SETTLED != 0) }
    /// Watch the page, and have all who may write there forget that. Of several who want this at once each comes back when it is so. `me` must be outside.
    pub fn settle(&self, page: u64, me: usize) {
        let Some(n) = self.notes.get(page as usize) else { return };
        let _one = self.settling.lock().unwrap();
        while !self.is_settled(page) {
            self.watch(page, true);
            self.crew.ask(self.take_writers(page, me), page);
            // Unless it is over already.
            let v = n.state.load(SeqCst);
            if v & WATCHED != 0 { let _ = n.state.compare_exchange(v, v | SETTLED, SeqCst, SeqCst); }
        }
    }
    /// This processor may write to the page from now on, unless it is watched: that has to be looked at afterwards.
    pub fn writes(&self, page: u64, processor: usize) { if self.crew.many() { if let Some(n) = self.notes.get(page as usize) { n.writers.fetch_or(1 << processor, SeqCst); } } }
    /// The others who may write to this page, which is watched now. They have to be asked to forget that.
    fn take_writers(&self, page: u64, me: usize) -> u64 { self.notes.get(page as usize).map_or(0, |n| n.writers.swap(0, SeqCst) & !(1 << me)) }
    /// Other processors see what comes before this before what comes after it.
    fn order(&self) { if self.crew.many() { fence(SeqCst) } }
    /// Something wrote there.
    pub fn wrote(&self, at: u64, len: u64) {
        if len == 0 { return }
        // First the contents, then the look at the note. Who watches does it the other way round.
        self.order();
        for p in at >> 12..=(at + len - 1) >> 12 {
            if self.is_watched(p) {
                self.notes[p as usize].state.fetch_add(4, SeqCst);
                let mut c = self.changed.lock().unwrap();
                // One is enough until somebody takes it.
                if c.last() != Some(&p) { c.push(p); self.any.fetch_add(1, SeqCst); }
            }
        }
    }
    /// Whether a change of a watched page has not been dealt with.
    pub fn has_changed(&self) -> bool { self.any.load(SeqCst) != 0 }
    /// Calls `f` with each watched page that has changed, and then watches it no longer. Only when all of that is done `has_changed` is false.
    pub fn changes(&self, mut f: impl FnMut(u64)) {
        while self.has_changed() {
            let pages = std::mem::take(&mut *self.changed.lock().unwrap());
            if pages.is_empty() { std::thread::yield_now(); continue }
            let n = pages.len() as u64;
            for p in pages { f(p); self.watch(p, false) }
            self.any.fetch_sub(n, SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory is only used when something is written, so a test can have much of it.
    #[test]
    fn around_the_devices() {
        let r = Ram::new(5 << 30).unwrap();
        assert_eq!((r.size(), r.low(), r.pieces()), (6 << 30, 3 << 30, vec![(0, 3 << 30), (4 << 30, 2 << 30)]));
        for (at, there) in [((3 << 30) - 8, true), (3 << 30, false), ((4 << 30) - 8, false), (4 << 30, true), ((6 << 30) - 8, true), (6 << 30, false)] {
            r.write(at, 5u64);
            assert_eq!(r.read::<u64>(at), if there { 5 } else { u64::MAX }, "{at:x}");
        }
        for (at, len) in [((3 << 30) - 8, 16), ((3 << 30) - 8, (1 << 30) + 16), ((4 << 30) - 8, 16), (0, 6 << 30)] { assert!(r.host(at, len).is_none()) }
        let r = Ram::new(3 << 30).unwrap();
        assert_eq!((r.size(), r.pieces()), (3 << 30, vec![(0, 3 << 30)]));
    }

    #[test]
    fn bounds_and_watching() {
        let r = Ram::new(1).unwrap();
        assert_eq!(r.size(), 2 << 20);
        r.write(r.size() - 8, 7u64);
        assert_eq!(r.read::<u64>(r.size() - 8), 7);
        r.write(r.size() - 4, 7u64);
        assert_eq!(r.read::<u64>(r.size()), u64::MAX);
        assert!(r.host(u64::MAX, 2).is_none());
        let changes = || { let mut v = vec![]; r.changes(|p| v.push(p)); v };
        assert!(changes().is_empty());
        let old = r.version(3);
        r.watch(3, true);
        assert_eq!(r.version(3), old);
        r.wrote(0x2fff, 2);
        r.wrote(0x4000, 1);
        assert!(r.version(3) != old && r.version(4) == 0);
        let now = r.version(3);
        assert_eq!(changes(), [3]);
        assert!(!r.is_watched(3) && r.version(3) != now && changes().is_empty());
    }

    #[test]
    fn bytes_from_anywhere() {
        let r = Ram::new(1).unwrap();
        for k in 0..64u64 { r.write(0x100 + k, k as u8) }
        for k in 0..32u8 { assert_eq!(r.bytes(0x100 + k as u64), std::array::from_fn(|n| k + n as u8)) }
        r.write(r.size() - 1, 7u8);
        let last = r.bytes(r.size() - 1);
        assert_eq!((last[0], last[1], last[15]), (7, 0xff, 0xff));
    }

    /// Several processors count in the same place, and none gets lost. Nor does an entry come back that another one has removed.
    #[test]
    fn in_one_step() {
        let r = Ram::new(1).unwrap();
        r.watch(0, true);
        std::thread::scope(|s| for _ in 0..4 {
            s.spawn(|| for _ in 0..20_000 { r.update(8, |v: u16| v.wrapping_add(1)); r.update(16, |v: u64| v + 1); });
        });
        assert_eq!((r.read::<u16>(8), r.read::<u64>(16)), (80_000u32 as u16, 80_000));
        assert!(r.has_changed());
        assert!(r.update(9, |v: u16| v).is_none() && r.update(r.size(), |v: u8| v).is_none());
        std::thread::scope(|s| {
            s.spawn(|| for _ in 0..50_000 { r.write(24, 1u64); r.write(24, 0u64); });
            s.spawn(|| for _ in 0..50_000 {
                let e = r.read::<u64>(24);
                if e & 1 != 0 { r.mark(24, e, e | 0x20); }
                assert_ne!(r.read::<u64>(24), 0x20);
            });
        });
        assert!(!r.mark(24, 5u64, 7));
    }

    #[test]
    fn files() {
        let r = Ram::new(1).unwrap();
        let f = Image::from_file(std::fs::File::open("/proc/self/exe").unwrap());
        r.watch(1, true);
        assert_eq!(r.transfer(&f, 0, &[(0x100, 4), (0x1000, 4)], false).unwrap(), 8);
        assert_eq!(r.read::<u32>(0x100), u32::from_le_bytes(*b"\x7fELF"));
        assert!(r.has_changed());
        r.changes(|p| assert_eq!(p, 1));
        assert!(r.transfer(&f, 0, &[(r.size() - 2, 4)], false).is_err());
    }
}
