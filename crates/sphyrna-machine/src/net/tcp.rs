//! One TCP connection: the guest's end is spoken here, the other end is a socket of the host.
//!
//! What the guest sends goes from its memory to the socket. What comes in stays in the socket until
//! the guest has acknowledged it, so this needs no buffer, and what got lost is read again.
use super::poll::{discard, peek_from};
use super::{header, Address};
use crate::virtio::{part, scatter, Piece};
use rustix::fd::{AsFd, OwnedFd};
use sphyrna_mem::Ram;
use std::collections::VecDeque;
use std::io::{ErrorKind, Result};
use std::time::{Duration, Instant};

pub const FIN: u8 = 1;
pub const SYN: u8 = 2;
pub const RST: u8 = 4;
pub const ACK: u8 = 16;
/// The room that the guest is told about at most, and `1 << SHIFT` is the unit.
const ROOM: usize = 1 << 20;
const SHIFT: u8 = 5;
/// Headers in front of data: virtio, Ethernet, IP, TCP.
const FRONT: u32 = 12 + 14 + 20 + 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    /// The host connects, the guest waits.
    Host,
    /// A connection to the guest: it has to accept.
    Guest,
    Open,
    /// To be forgotten, after telling the guest or not.
    Reset,
    Gone,
}

pub struct Segment { pub seq: u32, pub ack: u32, pub flags: u8, pub window: u16, pub shift: Option<u8>, pub mss: Option<u16>, pub data: Vec<Piece>, pub len: u32 }

pub struct Flow {
    socket: OwnedFd,
    tcp: bool,
    pub guest: Address,
    pub peer: Address,
    state: State,
    // To the guest: acknowledged, sent, and how much it takes.
    una: u32,
    nxt: u32,
    /// The end of all that was ever sent, which is more than `nxt` while something is sent again; and the end of FIN, once it was.
    top: u32,
    end: Option<u32>,
    window: u32,
    shift: u8,
    mss: u32,
    /// SYN is sent; it is not acknowledged yet, and the only thing sent; FIN is sent.
    greeted: bool,
    opening: bool,
    ended: bool,
    readable: bool,
    /// The host's end has no more.
    over: bool,
    since: Instant,
    tries: u32,
    same: u8,
    // From the guest.
    expect: u32,
    /// What the socket did not take at once.
    left: VecDeque<u8>,
    /// The guest has no more; and the socket was told.
    last: bool,
    shut: bool,
    answer: bool,
    told: u32,
}

impl Flow {
    /// `syn`: the guest's request. Without it, the connection goes to the guest.
    pub fn new(socket: OwnedFd, tcp: bool, guest: Address, peer: Address, start: u32, syn: Option<&Segment>) -> Result<Flow> {
        peek_from(socket.as_fd(), 0)?;
        let mut f = Flow { socket, tcp, guest, peer, state: State::Guest, una: start, nxt: start, top: start, end: None, window: 0, shift: 0, mss: 1460, greeted: false, opening: false, ended: false,
            readable: false, over: false, since: Instant::now(), tries: 0, same: 0, expect: 0, left: VecDeque::new(), last: false, shut: false, answer: false, told: 0 };
        if let Some(s) = syn { f.state = State::Host; f.hello(s) }
        Ok(f)
    }
    fn hello(&mut self, s: &Segment) {
        self.expect = s.seq.wrapping_add(1);
        self.window = s.window as u32;
        self.shift = s.shift.unwrap_or(0).min(14);
        self.mss = s.mss.unwrap_or(536).clamp(64, 1460) as u32;
    }
    pub fn gone(&self) -> bool { self.state == State::Gone }
    /// Does something have to come back from the guest, or from the host's connecting?
    pub fn waits(&self) -> bool { self.nxt != self.una }

    pub fn event(&mut self, input: bool, output: bool) {
        if self.state == State::Host && output {
            match rustix::net::sockopt::socket_error(&self.socket) { Ok(Ok(())) => self.state = State::Open, _ => { self.state = State::Reset; return } }
        }
        self.readable |= input;
        if output { self.empty() }
    }
    /// Send what was left over.
    fn empty(&mut self) {
        while !self.left.is_empty() {
            match rustix::net::send(&self.socket, self.left.as_slices().0, rustix::net::SendFlags::DONTWAIT | rustix::net::SendFlags::NOSIGNAL) {
                Ok(n) => { self.left.drain(..n); }
                Err(rustix::io::Errno::AGAIN) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => { self.state = State::Reset; return }
            }
        }
        if (self.told as usize) < ROOM / 2 && self.left.len() < ROOM / 2 { self.answer = true }
        self.finish()
    }
    fn finish(&mut self) {
        if self.last && !self.shut && self.left.is_empty() && self.state == State::Open {
            self.shut = true;
            let _ = rustix::net::shutdown(&self.socket, rustix::net::Shutdown::Write);
        }
    }
    /// Send again from the last acknowledged byte on.
    pub(super) fn rewind(&mut self) {
        if self.opening { (self.opening, self.greeted) = (false, false) }
        self.nxt = self.una;
        (self.ended, self.over, self.readable, self.same) = (false, false, true, 0);
        self.since = Instant::now();
        let _ = peek_from(self.socket.as_fd(), 0);
    }
    pub fn tick(&mut self) -> bool {
        if !self.waits() || self.since.elapsed() < Duration::from_millis(300 << self.tries) { return false }
        self.tries += 1;
        if self.tries > 6 { self.state = State::Reset } else { self.rewind() }
        true
    }

    pub fn segment(&mut self, ram: &Ram, s: Segment) {
        if s.flags & RST != 0 { self.state = State::Gone; return }
        match self.state {
            State::Reset | State::Gone | State::Host => return,
            State::Guest => {
                if s.flags & (SYN | ACK) != SYN | ACK || s.ack != self.nxt { return }
                self.hello(&s);
                self.una = s.ack;
                self.opening = false;
                self.state = State::Open;
                (self.answer, self.readable, self.tries) = (true, true, 0);
                return;
            }
            State::Open => {}
        }
        if s.flags & SYN != 0 { return }
        if s.flags & ACK != 0 { self.acknowledged(&s) }
        let end = s.seq.wrapping_add(s.len);
        let old = self.expect.wrapping_sub(s.seq);
        if s.len > 0 || s.flags & FIN != 0 || old != 0 { self.answer = true }
        // Before what is expected, or after a gap.
        if old > s.len { return }
        if old < s.len && !self.last {
            let data = part(&s.data, old, s.len - old);
            let mut n = 0;
            if self.left.is_empty() {
                match ram.send(&self.socket, &data) {
                    Ok(k) => n = k as u32,
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                    Err(_) => { self.state = State::Reset; return }
                }
            }
            if n < s.len - old && self.left.len() < ROOM + 65536 {
                for (at, k) in part(&data, n, u32::MAX) { self.left.extend((0..k as u64).map(|o| ram.read::<u8>(at + o))); n += k }
            }
            self.expect = self.expect.wrapping_add(n);
        }
        if s.flags & FIN != 0 && self.expect == end && !self.last {
            self.last = true;
            self.expect = self.expect.wrapping_add(1);
            self.finish()
        }
    }
    fn acknowledged(&mut self, s: &Segment) {
        let window = (s.window as u32) << self.shift;
        let n = s.ack.wrapping_sub(self.una);
        // While it is sent again the guest can say that it had it all, but SYN has to be sent first.
        let sent = if self.greeted { self.top } else { self.nxt }.wrapping_sub(self.una);
        if n != 0 && n <= sent {
            if n > self.nxt.wrapping_sub(self.una) {
                self.nxt = s.ack;
                if self.end == Some(s.ack) { (self.ended, self.over) = (true, true) }
            }
            // SYN and FIN count as a byte each, and are not in the socket.
            let mut data = n;
            if self.opening { self.opening = false; data -= 1 }
            if self.ended && s.ack == self.nxt { data -= 1 }
            if data > 0 {
                discard(self.socket.as_fd(), data as usize, self.tcp);
                let ahead = self.nxt.wrapping_sub(s.ack) - (self.ended && s.ack != self.nxt) as u32;
                let _ = peek_from(self.socket.as_fd(), ahead);
            }
            self.una = s.ack;
            (self.since, self.tries, self.same) = (Instant::now(), 0, 0);
        } else if n == 0 && s.len == 0 && window == self.window && self.waits() && s.flags & FIN == 0 {
            self.same = self.same.saturating_add(1);
            if self.same == 3 { self.rewind() }
        }
        self.window = window;
    }

    fn put(&mut self, ram: &Ram, to: &[Piece], mac: [u8; 6], flags: u8, len: u32) {
        let room = ROOM.saturating_sub(self.left.len());
        let window = if flags & SYN != 0 { room.min(65535) } else { room >> SHIFT };
        self.told = room as u32;
        let mut b = header(mac, self.peer.0, self.guest.0, 6, if flags & SYN != 0 { 28 } else { 20 }, len);
        // The guest gets as much as it can take, and is told where packets would have been cut.
        b[0] = 1;
        if len > self.mss { b[1] = 1; b[2] = (FRONT - 12) as u8; b[4..6].copy_from_slice(&(self.mss as u16).to_le_bytes()) }
        (b[6], b[8]) = (34, 16);
        let t = 46;
        b[t..t + 2].copy_from_slice(&self.peer.1.to_be_bytes());
        b[t + 2..t + 4].copy_from_slice(&self.guest.1.to_be_bytes());
        b[t + 4..t + 8].copy_from_slice(&self.nxt.to_be_bytes());
        if flags & ACK != 0 { b[t + 8..t + 12].copy_from_slice(&self.expect.to_be_bytes()) }
        b[t + 12] = if flags & SYN != 0 { 7 << 4 } else { 5 << 4 };
        b[t + 13] = flags;
        b[t + 14..t + 16].copy_from_slice(&(window as u16).to_be_bytes());
        if flags & SYN != 0 { b[t + 20..t + 28].copy_from_slice(&[2, 4, 5, 0xb4, 1, 3, 3, SHIFT]) }
        scatter(ram, to, &b);
        self.nxt = self.nxt.wrapping_add(len + (flags & (SYN | FIN) != 0) as u32);
        if flags & FIN != 0 { self.end = Some(self.nxt) }
        if self.nxt.wrapping_sub(self.una) > self.top.wrapping_sub(self.una) { self.top = self.nxt }
        if flags & ACK != 0 { self.answer = false }
    }

    /// Give the next packet to the guest, if there is one, in these pieces. Says how long it is.
    pub fn next(&mut self, ram: &Ram, to: &[Piece], mac: [u8; 6]) -> Option<u32> {
        match self.state {
            State::Gone | State::Host => return None,
            State::Reset => { self.put(ram, to, mac, RST | ACK, 0); self.state = State::Gone; return Some(FRONT) }
            State::Guest | State::Open if !self.greeted => {
                self.greeted = true;
                self.opening = true;
                self.since = Instant::now();
                self.put(ram, to, mac, if self.state == State::Guest { SYN } else { SYN | ACK }, 0);
                return Some(FRONT + 8);
            }
            State::Guest => return None,
            State::Open => {}
        }
        let sent = self.nxt.wrapping_sub(self.una);
        if self.readable && !self.over && !self.opening && self.window > sent {
            let most = (self.window - sent).min(crate::virtio::total(to).saturating_sub(FRONT)).min(65000 / self.mss * self.mss);
            match ram.peek(&self.socket, &part(to, FRONT, most)) {
                Ok(0) => self.over = true,
                Ok(n) => {
                    if !self.waits() { self.since = Instant::now() }
                    self.put(ram, to, mac, ACK | 8, n as u32);
                    return Some(FRONT + n as u32);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => self.readable = false,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => { self.state = State::Reset; return self.next(ram, to, mac) }
            }
        }
        if self.over && !self.ended {
            self.ended = true;
            if !self.waits() { self.since = Instant::now() }
            self.put(ram, to, mac, FIN | ACK, 0);
            return Some(FRONT);
        }
        let done = self.ended && !self.waits() && self.shut;
        if self.answer { self.put(ram, to, mac, ACK, 0); if done { self.state = State::Gone } return Some(FRONT) }
        if done { self.state = State::Gone }
        None
    }
}
