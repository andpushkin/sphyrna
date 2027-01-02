//! With `polling`, which reports once and is then asked again. Windows cannot look at what a connection has received without taking it, so a `Stream`
//! keeps that itself.
use super::Event;
use crate::Slice;
use polling::{Event as Wish, Events, Poller};
use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result};
use std::net::{Shutdown, SocketAddrV4, TcpStream, UdpSocket};
use std::os::windows::io::{AsRawSocket, AsSocket, BorrowedSocket, FromRawSocket, RawSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows_sys::Win32::Networking::WinSock as ws;

/// What can be watched.
pub trait Source: AsSocket {}
impl<T: AsSocket> Source for T {}

/// A socket and what is still to be reported about it.
struct Wanted { socket: RawSocket, input: bool, output: bool }
pub struct Waiter { poller: Poller, events: Mutex<Events>, sockets: Mutex<HashMap<u64, Wanted>> }
impl Waiter {
    pub fn new() -> Result<Arc<Waiter>> {
        // Sockets that were not made by Rust need this. To ask twice does no harm.
        // SAFETY: the system fills in `d`.
        let r = unsafe { let mut d = std::mem::zeroed(); ws::WSAStartup(0x202, &mut d) };
        if r != 0 { return Err(Error::from_raw_os_error(r)) }
        Ok(Arc::new(Waiter { poller: Poller::new()?, events: Mutex::new(Events::new()), sockets: Mutex::default() }))
    }
    /// Reports changes of this socket, which must not block, until it is dropped.
    pub fn watch<S: Source>(self: &Arc<Self>, s: S, id: u64) -> Result<Watched<S>> {
        let socket = s.as_socket().as_raw_socket();
        let mut all = self.sockets.lock().unwrap();
        // SAFETY: `Watched` takes it out before the socket is closed.
        unsafe { self.poller.add(socket, Wish::new(id as usize, true, true))? }
        all.insert(id, Wanted { socket, input: true, output: true });
        Ok(Watched { socket: s, waiter: self.clone(), id })
    }
    /// Adds what happened to `to`; nothing after `most`.
    pub fn wait(&self, most: Duration, to: &mut Vec<Event>) -> Result<()> {
        let mut events = self.events.lock().unwrap();
        events.clear();
        self.poller.wait(&mut events, Some(most))?;
        let mut all = self.sockets.lock().unwrap();
        for e in events.iter() {
            // It may be closed by now.
            let Some(w) = all.get_mut(&(e.key as u64)) else { continue };
            // After an error, and after the end of both directions, there is nothing to wait for.
            let over = e.is_err() == Some(true) || e.is_interrupt();
            let (input, output) = (e.readable || over, e.writable || over);
            (w.input, w.output) = (w.input && !input, w.output && !output);
            // All wishes ended with this report, also the one for the other direction.
            if w.input || w.output { self.ask(e.key as u64, w)? }
            to.push(Event { id: e.key as u64, input, output })
        }
        Ok(())
    }
    fn ask(&self, id: u64, w: &Wanted) -> Result<()> {
        // SAFETY: what is in `sockets` is open.
        self.poller.modify(unsafe { BorrowedSocket::borrow_raw(w.socket) }, Wish::new(id as usize, w.input, w.output))
    }
}

/// A socket whose changes are reported.
pub struct Watched<S: Source> { socket: S, waiter: Arc<Waiter>, id: u64 }
impl<S: Source> Watched<S> {
    /// Everything was taken, or the socket is full: report the next change. If there is one already, that is reported.
    pub fn again(&self, input: bool, output: bool) {
        let mut all = self.waiter.sockets.lock().unwrap();
        let Some(w) = all.get_mut(&self.id) else { return };
        if w.input >= input && w.output >= output { return }
        (w.input, w.output) = (w.input || input, w.output || output);
        let _ = self.waiter.ask(self.id, w);
    }
}
impl<S: Source> std::ops::Deref for Watched<S> { type Target = S; fn deref(&self) -> &S { &self.socket } }
impl<S: Source> Drop for Watched<S> {
    fn drop(&mut self) {
        let mut all = self.waiter.sockets.lock().unwrap();
        all.remove(&self.id);
        let _ = self.waiter.poller.delete(&self.socket.as_socket());
    }
}

/// A connection. What it has received can be read as often as necessary, until it is discarded.
pub struct Stream {
    socket: Watched<TcpStream>,
    /// What was received. Before `first` all is discarded, and `next` is where to peek.
    got: Vec<u8>,
    first: usize,
    next: usize,
}
impl Stream {
    /// Begins to connect. The end of that is an output event.
    pub fn connect(to: SocketAddrV4, w: &Arc<Waiter>, id: u64) -> Result<Stream> {
        // SAFETY: a new socket, which belongs to `s` from then on; and the address is there until the end of the call.
        let s = unsafe {
            let s = ws::WSASocketW(ws::AF_INET as i32, ws::SOCK_STREAM, ws::IPPROTO_TCP, std::ptr::null(), 0, ws::WSA_FLAG_OVERLAPPED | ws::WSA_FLAG_NO_HANDLE_INHERIT);
            if s == ws::INVALID_SOCKET { return Err(last()) }
            let s = TcpStream::from_raw_socket(s as RawSocket);
            s.set_nonblocking(true)?;
            let mut a: ws::SOCKADDR_IN = std::mem::zeroed();
            (a.sin_family, a.sin_port, a.sin_addr.S_un.S_addr) = (ws::AF_INET, to.port().to_be(), u32::from_ne_bytes(to.ip().octets()));
            if ws::connect(s.as_raw_socket() as _, &raw const a as _, size_of_val(&a) as i32) != 0 {
                let e = last();
                if e.kind() != ErrorKind::WouldBlock { return Err(e) }
            }
            s
        };
        Stream::from_tcp(s, w, id)
    }
    pub fn from_tcp(s: TcpStream, w: &Arc<Waiter>, id: u64) -> Result<Stream> {
        s.set_nonblocking(true)?;
        let _ = s.set_nodelay(true);
        Ok(Stream { socket: w.watch(s, id)?, got: vec![], first: 0, next: 0 })
    }
    /// Whether it is, after the output event.
    pub fn connected(&self) -> Result<()> {
        if let Some(e) = self.socket.take_error()? { return Err(e) }
        self.socket.peer_addr().map(|_| ())
    }
    /// Sends as much as goes without waiting.
    /// # Safety
    /// The pieces are memory of this program that stays until the end of the call.
    pub unsafe fn send(&self, from: &[Slice]) -> Result<usize> {
        let v: Vec<ws::WSABUF> = from.iter().map(|p| ws::WSABUF { len: p.len as u32, buf: p.at }).collect();
        let mut n = 0;
        let r = ws::WSASend(self.socket.as_raw_socket() as _, v.as_ptr(), v.len() as u32, &mut n, 0, std::ptr::null_mut(), None);
        let r = if r == 0 { Ok(n as usize) } else { Err(last()) };
        // Also if a part was taken: whoever has the rest waits for room.
        if match &r { Ok(n) => *n < from.iter().map(|p| p.len).sum(), Err(e) => e.kind() == ErrorKind::WouldBlock } { self.socket.again(false, true) }
        r
    }
    pub fn write(&self, b: &[u8]) -> Result<usize> {
        // One number of Windows is not enough for more, and no socket takes it at once.
        let b = &b[..b.len().min(1 << 30)];
        // SAFETY: the piece is `b`, which is only read.
        unsafe { self.send(&[Slice { at: b.as_ptr() as *mut u8, len: b.len() }]) }
    }
    /// Receives what is there already, from where the last call ended. 0 is the end. All of it can be received again after `seek`.
    /// # Safety
    /// As `send`.
    pub unsafe fn peek(&mut self, to: &[Slice]) -> Result<usize> {
        if self.next == self.got.len() { self.receive(to.iter().map(|p| p.len).sum())? }
        let mut from = &self.got[self.next..];
        for p in to {
            let n = p.len.min(from.len());
            std::ptr::copy_nonoverlapping(from.as_ptr(), p.at, n);
            from = &from[n..]
        }
        let n = self.got.len() - self.next - from.len();
        self.next += n;
        Ok(n)
    }
    /// Takes up to `most` bytes from the socket, and nothing at the end.
    fn receive(&mut self, most: usize) -> Result<()> {
        // What was discarded makes room. That is never more to move than was received since the last time.
        if self.first >= self.got.len() - self.first {
            self.got.drain(..self.first);
            (self.next, self.first) = (self.next - self.first, 0)
        }
        self.got.reserve(most);
        let room = self.got.spare_capacity_mut();
        // SAFETY: the system writes to `room` only, and says how much.
        let n = unsafe { ws::recv(self.socket.as_raw_socket() as _, room.as_mut_ptr() as _, most.min(room.len()) as i32, 0) };
        if n < 0 {
            let e = last();
            if e.kind() == ErrorKind::WouldBlock { self.socket.again(true, false) }
            return Err(e)
        }
        // SAFETY: so many bytes were written.
        unsafe { self.got.set_len(self.got.len() + n as usize) }
        Ok(())
    }
    /// From where to peek next, in what was not discarded.
    pub fn seek(&mut self, at: u32) { self.next = (self.first + at as usize).min(self.got.len()) }
    /// Takes away the first `n` bytes. `seek` has to come after this.
    pub fn discard(&mut self, n: usize) {
        self.first = (self.first + n).min(self.got.len());
        self.next = self.next.max(self.first)
    }
    /// There is nothing more to send.
    pub fn shutdown(&self) { let _ = self.socket.shutdown(Shutdown::Write); }
}
fn last() -> Error { Error::last_os_error() }

/// An answer that nobody is at a port is not for the next one who listens to this socket.
pub fn no_answers(s: &UdpSocket) -> Result<()> {
    let off = 0u32;
    // SAFETY: the system only reads `off`, and writes the number of bytes.
    let r = unsafe { ws::WSAIoctl(s.as_raw_socket() as _, ws::SIO_UDP_CONNRESET, &raw const off as _, 4, std::ptr::null_mut(), 0, &mut 0, std::ptr::null_mut(), None) };
    if r != 0 { Err(last()) } else { Ok(()) }
}
