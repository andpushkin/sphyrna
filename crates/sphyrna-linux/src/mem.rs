//! Mapping guest memory below 2^47, as x86-64 programs expect, or below 4 GiB for 32-bit programs.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};

pub const PAGE: u64 = 4096;
static NEXT: AtomicU64 = AtomicU64::new(0x7ffe_0000_0000);
static NEXT_LOW: AtomicU64 = AtomicU64::new(0x4000_0000);
const MAP_32BIT: i32 = 0x40;

pub use crate::numbers::up;

fn raw(addr: u64, len: u64, prot: i32, flags: i32, fd: i32, off: i64) -> i64 {
    // The host never runs guest pages, it runs translations of them.
    let mut prot = prot;
    if prot & libc::PROT_EXEC != 0 { prot = prot & !libc::PROT_EXEC | libc::PROT_READ }
    let r = unsafe { libc::mmap(addr as _, len as usize, prot, flags, fd, off) };
    if r == libc::MAP_FAILED { -(errno() as i64) } else { r as i64 }
}
pub fn errno() -> i32 { std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO) }

static NARROW: AtomicBool = AtomicBool::new(false);
/// Is it a 32-bit program?
pub fn narrow() -> bool { NARROW.load(Relaxed) }
pub fn set_narrow() { NARROW.store(true, Relaxed) }

/// What a 32-bit program has mapped, as ranges from and to an address. It has so little room that it has to be used again, and this
/// program itself has nothing there.
pub struct Space { used: BTreeMap<u64, u64> }
static SPACE: Mutex<Space> = Mutex::new(Space { used: BTreeMap::new() });
/// No address of a 32-bit program is higher. The stack is there, and below it is where to look for room first.
pub const TOP: u64 = 0xffff_e000;
const UNDER_STACK: u64 = 0xf7ff_f000;
const LOWEST: u64 = 0x1_0000;
impl Space {
    fn give(&mut self, from: u64, to: u64) {
        let hit: Vec<(u64, u64)> = self.used.range(..to).rev().take_while(|(_, b)| **b > from).map(|(a, b)| (*a, *b)).collect();
        for (a, b) in hit {
            self.used.remove(&a);
            if a < from { self.used.insert(a, from); }
            if b > to { self.used.insert(to, b); }
        }
    }
    fn take(&mut self, from: u64, to: u64) {
        self.give(from, to);
        // One with its neighbours, as far as they touch.
        let from = match self.used.range(..from).next_back() { Some((a, b)) if *b == from => *a, _ => from };
        let to = self.used.remove(&to).unwrap_or(to);
        self.used.insert(from, to);
    }
    fn free(&self, from: u64, to: u64) -> bool { from >= LOWEST && to <= TOP && self.used.range(..to).next_back().is_none_or(|(_, b)| *b <= from) }
    /// The highest free range with this length that ends below `top`.
    fn gap(&self, len: u64, top: u64) -> Option<u64> {
        let mut end = top;
        for (a, b) in self.used.range(..top).rev() {
            if *b + len <= end { break }
            end = end.min(*a);
        }
        end.checked_sub(len).filter(|a| *a >= LOWEST)
    }
    fn room(&self, len: u64) -> Option<u64> { self.gap(len, UNDER_STACK).or_else(|| self.gap(len, TOP)) }
}
fn space() -> MutexGuard<'static, Space> { SPACE.lock().unwrap() }
const NO_MEMORY: i64 = -(libc::ENOMEM as i64);

fn map_low(addr: u64, len: u64, prot: i32, flags: i32, fd: i32, off: i64) -> i64 {
    let len = up(len);
    if len == 0 { return -(libc::EINVAL as i64) }
    if len > TOP { return NO_MEMORY }
    let mut s = space();
    let fixed = flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0;
    let hint = addr & !(PAGE - 1);
    let (at, flags) = if fixed { if addr + len > 1 << 32 { return NO_MEMORY } (addr, flags) }
        else if s.free(hint, hint + len) { (hint, flags | libc::MAP_FIXED_NOREPLACE) }
        else { match s.room(len) { Some(a) => (a, flags | libc::MAP_FIXED_NOREPLACE), None => return NO_MEMORY } };
    let r = raw(at, len, prot, flags, fd, off);
    if r > 0 { s.take(at, at + len) }
    r
}
/// `call` is the system call itself.
pub fn unmap(addr: u64, len: u64, call: impl FnOnce() -> i64) -> i64 {
    if !narrow() { return call() }
    let mut s = space();
    let r = call();
    if r == 0 { s.give(addr, addr + up(len)) }
    r
}
/// `mremap` of a 32-bit program. `call` is the system call, with its flags and the new address.
pub fn remap(addr: u64, old: u64, new: u64, flags: i32, to: u64, call: impl Fn(i32, u64) -> i64) -> i64 {
    let (old, new) = (up(old), up(new));
    let mut s = space();
    let fixed = flags & libc::MREMAP_FIXED != 0;
    if new == 0 || new > TOP || fixed && to + new > 1 << 32 { return -(libc::EINVAL as i64) }
    let mut r = NO_MEMORY;
    // In place, which must not go over the end.
    if !fixed && (new <= old || s.free(addr + old, addr + new)) { r = call(0, 0) }
    if r < 0 && flags & libc::MREMAP_MAYMOVE != 0 {
        let to = if fixed { to } else { match s.room(new) { Some(a) => a, None => return NO_MEMORY } };
        r = call(libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED, to);
    }
    if r > 0 { s.give(addr, addr + old); s.take(r as u64, r as u64 + new) }
    r
}
/// For memory that other calls map: somewhere with enough room, or where the program wants it.
pub fn place(want: u64, len: u64, call: impl FnOnce(u64) -> i64) -> i64 {
    let mut s = space();
    let Some(at) = (if want != 0 { Some(want) } else { s.room(up(len)) }) else { return NO_MEMORY };
    let r = call(at);
    if r > 0 { s.take(at, at + up(len)) }
    r
}

pub fn map(addr: u64, len: u64, prot: i32, flags: i32, fd: i32, off: i64) -> i64 {
    if narrow() { return map_low(addr, len, prot, flags & !MAP_32BIT, fd, off) }
    let low = flags & MAP_32BIT != 0;
    let flags = flags & !MAP_32BIT;
    if flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0 { return raw(addr, len, prot, flags, fd, off) }
    let len = up(len);
    if len == 0 { return -(libc::EINVAL as i64) }
    if addr != 0 && !low {
        let r = raw(addr & !(PAGE - 1), len, prot, flags | libc::MAP_FIXED_NOREPLACE, fd, off);
        if r > 0 { return r }
    }
    // Go down from the top (or up from 1 GiB) and take the first free range.
    let mut step = len;
    loop {
        let at = if low {
            let a = NEXT_LOW.fetch_add(step, Relaxed);
            if a + len > 1 << 31 { return -(libc::ENOMEM as i64) }
            a
        } else {
            let a = NEXT.fetch_sub(step, Relaxed) - step;
            if a < 1 << 32 { return -(libc::ENOMEM as i64) }
            a
        };
        match raw(at, len, prot, flags | libc::MAP_FIXED_NOREPLACE, fd, off) {
            r if r == -(libc::EEXIST as i64) => step = (step * 2).min(1 << 30).max(len),
            r => return r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_for_narrow_programs() {
        let mut s = Space { used: BTreeMap::new() };
        let list = |s: &Space| s.used.iter().map(|(a, b)| (*a, *b)).collect::<Vec<_>>();
        s.take(0x8000_0000, 0x8000_4000);
        s.take(0x8000_4000, 0x8000_5000);
        s.take(0x7fff_f000, 0x8000_0000);
        assert_eq!(list(&s), [(0x7fff_f000, 0x8000_5000)]);
        s.give(0x8000_1000, 0x8000_2000);
        assert_eq!(list(&s), [(0x7fff_f000, 0x8000_1000), (0x8000_2000, 0x8000_5000)]);
        assert!(s.free(0x8000_1000, 0x8000_2000) && !s.free(0x8000_1000, 0x8000_3000) && !s.free(0, 0x1000));
        // The highest place that is large enough.
        assert_eq!((s.gap(0x1000, 0x8000_5000), s.gap(0x2000, 0x8000_5000), s.gap(0x1000, 0x8000_7000)), (Some(0x8000_1000), Some(0x7fff_d000), Some(0x8000_6000)));
        s.take(0x8000_0000, 0x8000_3000);
        assert_eq!(list(&s), [(0x7fff_f000, 0x8000_5000)]);
        s.give(0, TOP);
        assert!(list(&s).is_empty());
        s.take(LOWEST, UNDER_STACK - 0x1000);
        assert_eq!((s.room(0x1000), s.room(0x2000), s.room(0x1000_0000)), (Some(UNDER_STACK - 0x1000), Some(TOP - 0x2000), None));
    }
}
