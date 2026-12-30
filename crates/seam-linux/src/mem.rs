//! Mapping guest memory below 2^47, as x86-64 programs expect.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub const PAGE: u64 = 4096;
static NEXT: AtomicU64 = AtomicU64::new(0x7ffe_0000_0000);
static NEXT_LOW: AtomicU64 = AtomicU64::new(0x4000_0000);
const MAP_32BIT: i32 = 0x40;

pub fn up(v: u64) -> u64 { v.wrapping_add(PAGE - 1) & !(PAGE - 1) }

fn raw(addr: u64, len: u64, prot: i32, flags: i32, fd: i32, off: i64) -> i64 {
    // The host never runs guest pages, it runs translations of them.
    let mut prot = prot;
    if prot & libc::PROT_EXEC != 0 { prot = prot & !libc::PROT_EXEC | libc::PROT_READ }
    let r = unsafe { libc::mmap(addr as _, len as usize, prot, flags, fd, off) };
    if r == libc::MAP_FAILED { -(errno() as i64) } else { r as i64 }
}
pub fn errno() -> i32 { std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO) }

pub fn map(addr: u64, len: u64, prot: i32, flags: i32, fd: i32, off: i64) -> i64 {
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
