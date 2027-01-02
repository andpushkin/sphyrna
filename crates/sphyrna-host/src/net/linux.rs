//! With `epoll`. What a connection has received stays in the kernel, which Linux lets one look at from any place on: with TCP since 6.9. Before that,
//! which is also what WSL has, a `Stream` keeps it itself.
use super::{kept::Kept, Event};
use crate::Slice;
use rustix::event::{epoll::{self, EventFlags as F}, Timespec};
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::net::{self as sock, sockopt, AddressFamily, SocketFlags, SocketType};
use std::io::{Error, ErrorKind, Result};
use std::mem::MaybeUninit;
use std::net::{SocketAddrV4, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

/// What can be watched.
pub trait Source: AsFd {}
impl<T: AsFd> Source for T {}

pub struct Waiter(OwnedFd);
impl Waiter {
    pub fn new() -> Result<Arc<Waiter>> { Ok(Arc::new(Waiter(epoll::create(epoll::CreateFlags::CLOEXEC)?))) }
    /// Reports changes of this socket, which must not block, until it is dropped.
    pub fn watch<S: Source>(self: &Arc<Self>, s: S, id: u64) -> Result<Watched<S>> {
        epoll::add(&self.0, &s, epoll::EventData::new_u64(id), F::IN | F::OUT | F::RDHUP | F::ET)?;
        // Linux forgets a socket that is closed.
        Ok(Watched(s))
    }
    /// Reports only that there is something to read.
    pub fn listen(&self, s: impl AsFd, id: u64) -> Result<()> { Ok(epoll::add(&self.0, s, epoll::EventData::new_u64(id), F::IN | F::ET)?) }
    /// Adds what happened to `to`; nothing after `most`.
    pub fn wait(&self, most: Duration, to: &mut Vec<Event>) -> Result<()> {
        let mut b = [MaybeUninit::uninit(); 64];
        let (v, _) = epoll::wait(&self.0, &mut b, Some(&Timespec { tv_sec: most.as_secs() as i64, tv_nsec: most.subsec_nanos() as _ }))?;
        to.extend(v.iter().map(|e| {
            let f = e.flags;
            Event { id: e.data.u64(), input: f.intersects(F::IN | F::RDHUP | F::HUP | F::ERR), output: f.intersects(F::OUT | F::HUP | F::ERR) }
        }));
        Ok(())
    }
}

/// A socket whose changes are reported.
pub struct Watched<S>(S);
impl<S> Watched<S> {
    /// Everything was taken, or the socket is full: report the next change. Linux does that without being asked.
    pub fn again(&self, _input: bool, _output: bool) {}
}
impl<S> std::ops::Deref for Watched<S> { type Target = S; fn deref(&self) -> &S { &self.0 } }

/// A connection. What it has received can be read as often as necessary, until it is discarded.
pub struct Stream { socket: Watched<OwnedFd>, tcp: bool, kept: Option<Kept> }
impl Stream {
    /// Begins to connect. The end of that is an output event.
    pub fn connect(to: SocketAddrV4, w: &Arc<Waiter>, id: u64) -> Result<Stream> {
        let s = sock::socket_with(AddressFamily::INET, SocketType::STREAM, SocketFlags::NONBLOCK | SocketFlags::CLOEXEC, None)?;
        sockopt::set_tcp_nodelay(&s, true)?;
        let kept = kept(&s)?;
        match sock::connect(&s, &to) { Ok(()) | Err(rustix::io::Errno::INPROGRESS) => {} Err(e) => return Err(e.into()) }
        Ok(Stream { socket: w.watch(s, id)?, tcp: true, kept })
    }
    pub fn from_tcp(s: TcpStream, w: &Arc<Waiter>, id: u64) -> Result<Stream> {
        let _ = s.set_nodelay(true);
        let kept = kept(&s)?;
        Ok(Stream { socket: w.watch(s.into(), id)?, tcp: true, kept })
    }
    pub fn from_unix(s: UnixStream, w: &Arc<Waiter>, id: u64) -> Result<Stream> {
        peek_from(&s, 0)?;
        Ok(Stream { socket: w.watch(s.into(), id)?, tcp: false, kept: None })
    }
    /// Whether it is, after the output event.
    pub fn connected(&self) -> Result<()> { Ok(sockopt::socket_error(&*self.socket)??) }
    /// Sends as much as goes without waiting.
    /// # Safety
    /// The pieces are memory of this program that stays until the end of the call.
    pub unsafe fn send(&self, from: &[Slice]) -> Result<usize> {
        let m = message(from);
        result(libc::sendmsg(self.socket.as_raw_fd(), &m, libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL))
    }
    pub fn write(&self, b: &[u8]) -> Result<usize> {
        // SAFETY: the piece is `b`, which is only read.
        unsafe { self.send(&[Slice { at: b.as_ptr() as *mut u8, len: b.len() }]) }
    }
    /// Receives what is there already, from where the last call ended. 0 is the end. All of it can be received again after `seek`.
    /// # Safety
    /// As `send`.
    pub unsafe fn peek(&mut self, to: &[Slice]) -> Result<usize> {
        if let Some(k) = &mut self.kept {
            if k.is_seen() {
                let room = k.room(to.iter().map(|p| p.len).sum());
                let n = result(libc::recv(self.socket.as_raw_fd(), room.as_mut_ptr() as _, room.len(), libc::MSG_DONTWAIT))?;
                k.came(n)
            }
            return Ok(k.look(to))
        }
        let mut m = message(to);
        result(libc::recvmsg(self.socket.as_raw_fd(), &mut m, libc::MSG_DONTWAIT | libc::MSG_PEEK))
    }
    /// From where to peek next, in what was not discarded.
    pub fn seek(&mut self, at: u32) { match &mut self.kept { Some(k) => k.seek(at), None => { let _ = peek_from(&*self.socket, at); } } }
    /// Takes away the first `n` bytes. `seek` has to come after this.
    pub fn discard(&mut self, mut n: usize) {
        if let Some(k) = &mut self.kept { return k.discard(n) }
        let mut b = [0u8; 16384];
        let s = self.socket.as_raw_fd();
        while n > 0 {
            // SAFETY: with MSG_TRUNC, TCP drops the data and leaves the buffer alone; otherwise the length is that of the buffer at most.
            let r = unsafe { if self.tcp { libc::recv(s, std::ptr::null_mut(), n, libc::MSG_TRUNC | libc::MSG_DONTWAIT) }
                else { libc::recv(s, b.as_mut_ptr() as _, n.min(b.len()), libc::MSG_DONTWAIT) } };
            if r <= 0 { return }
            n -= r as usize;
        }
    }
    /// As on a Linux that is too old to do it. Before anything was received.
    #[cfg(test)]
    pub fn keep(&mut self) { self.kept = Some(Kept::default()) }
    /// There is nothing more to send.
    pub fn shutdown(&self) { let _ = sock::shutdown(&*self.socket, sock::Shutdown::Write); }
}

fn message(pieces: &[Slice]) -> libc::msghdr {
    // SAFETY: all else in the header may be zero.
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    // A `Slice` is the same as an `iovec`.
    m.msg_iov = pieces.as_ptr() as *mut libc::iovec;
    m.msg_iovlen = pieces.len() as _;
    m
}
fn result(r: isize) -> Result<usize> { if r < 0 { Err(Error::last_os_error()) } else { Ok(r as usize) } }
/// Where a connection by TCP keeps what it has received, if Linux cannot do it.
fn kept(s: &impl AsFd) -> Result<Option<Kept>> {
    match peek_from(s, 0) { Ok(()) => Ok(None), Err(e) if e.kind() == ErrorKind::Unsupported => Ok(Some(Kept::default())), Err(e) => Err(e) }
}
/// TCP has this since Linux 6.9.
fn peek_from(s: &impl AsFd, at: u32) -> Result<()> {
    let at = at as i32;
    // SAFETY: a plain option with a number.
    let r = unsafe { libc::setsockopt(s.as_fd().as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEEK_OFF, &raw const at as _, 4) };
    if r < 0 { Err(Error::last_os_error()) } else { Ok(()) }
}
