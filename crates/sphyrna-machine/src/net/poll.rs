//! Waits for the host's sockets on a thread, and calls the processor when there is something to do.
use crate::kick::Kick;
use rustix::event::{epoll, Timespec};
use rustix::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::io::Result;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Default)]
pub struct Event { pub id: u64, pub input: bool, pub output: bool }

pub struct Poll {
    fd: OwnedFd,
    kick: Arc<Kick>,
    events: Mutex<Vec<Event>>,
    any: AtomicBool,
    /// Something is under way that needs a look by the clock.
    pub timers: AtomicBool,
    tick: AtomicBool,
}
const TICK: i64 = 100;
impl Poll {
    pub fn new(kick: Arc<Kick>) -> Result<Arc<Poll>> {
        let p = Arc::new(Poll { fd: epoll::create(epoll::CreateFlags::CLOEXEC)?, kick, events: Mutex::default(), any: AtomicBool::new(false),
            timers: AtomicBool::new(false), tick: AtomicBool::new(false) });
        let q = p.clone();
        std::thread::Builder::new().name("network".into()).spawn(move || {
            let mut v = Vec::with_capacity(64);
            loop {
                let most = if q.timers.load(Relaxed) { TICK } else { 1000 };
                v.clear();
                let r = epoll::wait(&q.fd, rustix::buffer::spare_capacity(&mut v), Some(&Timespec { tv_sec: most / 1000, tv_nsec: most % 1000 * 1_000_000 }));
                if q.timers.load(Relaxed) && v.is_empty() { q.tick.store(true, Relaxed) } else if r.is_err() || v.is_empty() { continue }
                q.events.lock().unwrap().extend(v.iter().map(|e| {
                    use epoll::EventFlags as F;
                    let f = e.flags;
                    Event { id: e.data.u64(), input: f.intersects(F::IN | F::RDHUP | F::HUP | F::ERR), output: f.intersects(F::OUT | F::HUP | F::ERR) }
                }));
                q.call()
            }
        })?;
        Ok(p)
    }
    /// Let the processor look.
    pub fn call(&self) { self.any.store(true, Release); self.kick.now() }
    /// Report changes of this socket under `id`.
    pub fn add(&self, s: impl AsFd, id: u64) -> Result<()> {
        use epoll::EventFlags as F;
        Ok(epoll::add(&self.fd, s, epoll::EventData::new_u64(id), F::IN | F::OUT | F::RDHUP | F::ET)?)
    }
    /// Report under `id` that there is something to read.
    pub fn listen(&self, s: impl AsFd, id: u64) -> Result<()> {
        use epoll::EventFlags as F;
        Ok(epoll::add(&self.fd, s, epoll::EventData::new_u64(id), F::IN | F::ET)?)
    }
    /// What happened since the last call, and whether to look at the clock.
    pub fn take(&self) -> Option<(Vec<Event>, bool)> {
        if !self.any.swap(false, Acquire) { return None }
        Some((std::mem::take(&mut *self.events.lock().unwrap()), self.tick.swap(false, Relaxed)))
    }
}

/// From where in the socket's waiting data to peek next.
pub fn peek_from(s: BorrowedFd, at: u32) -> Result<()> {
    let at = at as i32;
    // SAFETY: a plain option with a number.
    let r = unsafe { libc::setsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEEK_OFF, &raw const at as _, 4) };
    if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}
/// Take away data that was peeked at.
pub fn discard(s: BorrowedFd, mut n: usize, tcp: bool) {
    let mut b = [0u8; 16384];
    while n > 0 {
        // SAFETY: with MSG_TRUNC, TCP drops the data and leaves the buffer alone; otherwise the length is that of the buffer at most.
        let r = unsafe { if tcp { libc::recv(s.as_raw_fd(), std::ptr::null_mut(), n, libc::MSG_TRUNC | libc::MSG_DONTWAIT) }
            else { libc::recv(s.as_raw_fd(), b.as_mut_ptr() as _, n.min(b.len()), libc::MSG_DONTWAIT) } };
        if r <= 0 { return }
        n -= r as usize;
    }
}
