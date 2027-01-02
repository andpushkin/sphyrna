//! The network of a guest, without rights on the host: a small router that ends the guest's
//! connections and makes the same ones with sockets of the host.
//!
//! The guest is 10.0.2.15, the router 10.0.2.2 and the name server 10.0.2.3, all by DHCP. The guest can
//! reach what the host's user can, except the host itself by its loopback address.
#[cfg(unix)]
mod bridge;
mod poll;
mod tcp;

use crate::kick::Kick;
use crate::virtio::{gather, part, scatter, total, Piece, Queue};
#[cfg(unix)]
pub use bridge::Bridge;
use poll::Poll;
use sphyrna_host::net::{udp, Stream, Watched};
use sphyrna_mem::Ram;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{ErrorKind, Result};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{atomic::Ordering::Relaxed, mpsc, Arc};
use std::time::{Duration, Instant};
use tcp::{Flow, Segment, ACK, RST, SYN};

pub type Address = (Ipv4Addr, u16);
const GUEST: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 15);
const ROUTER: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);
const NAMES: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 3);
const MAC: [u8; 6] = [0x52, 0x55, 10, 0, 2, 2];
/// What the guest's card is given as its address.
pub const CARD: [u8; 6] = [0x52, 0x54, 0, 0x5e, 0xa3, 1];

/// Where connections into the guest come from.
pub enum Door { #[cfg(unix)] Unix(UnixListener), Tcp(TcpListener) }

enum Change { Open(Door, u16), Close(u16) }
/// Opens and closes doors while the machine runs, from any thread.
#[derive(Clone)]
pub struct Doors { changes: mpsc::Sender<Change>, poll: Arc<Poll> }
impl Doors {
    pub fn open(&self, d: Door, port: u16) { let _ = self.changes.send(Change::Open(d, port)); self.poll.call() }
    /// Connections that exist go on.
    pub fn close(&self, port: u16) { let _ = self.changes.send(Change::Close(port)); self.poll.call() }
}

/// A door that is watched.
enum Open { #[cfg(unix)] Unix(Watched<UnixListener>), Tcp(Watched<TcpListener>) }
struct Port { socket: Watched<UdpSocket>, guest: Address, used: Instant }

pub struct Nat {
    poll: Arc<Poll>,
    next: u64,
    flows: HashMap<u64, Flow>,
    by_ends: HashMap<(Address, Address), u64>,
    /// Flows that may have something for the guest.
    busy: BTreeSet<u64>,
    ports: HashMap<u64, Port>,
    by_port: HashMap<Address, u64>,
    doors: HashMap<u64, (Open, u16)>,
    changes: (mpsc::Sender<Change>, mpsc::Receiver<Change>),
    /// Small packets for the guest.
    ready: VecDeque<Vec<u8>>,
    /// The guest may give its card another address, which its packets say. Until there is one it has that which it was given: TCP to
    /// all cards would be thrown away, and a guest that only listens says nothing.
    mac: [u8; 6],
    names: SocketAddrV4,
    start: u32,
}

fn sum(b: &[u8], from: u32) -> u16 {
    let mut s = b.chunks(2).fold(from, |s, c| s + u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32);
    while s >> 16 != 0 { s = (s & 0xffff) + (s >> 16) }
    s as u16
}
/// Everything in front of the data of a packet to the guest: virtio, Ethernet, IP, and `own` bytes for the
/// protocol, all zero but the sum of the addresses that TCP wants.
fn header(mac: [u8; 6], from: Ipv4Addr, to: Ipv4Addr, protocol: u8, own: usize, len: u32) -> Vec<u8> {
    let mut b = vec![0u8; 46 + own];
    b[12..18].copy_from_slice(&mac);
    b[18..24].copy_from_slice(&MAC);
    b[24] = 8;
    let ip = &mut b[26..];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&((20 + own + len as usize) as u16).to_be_bytes());
    ip[6] = 0x40;
    ip[8] = 64;
    ip[9] = protocol;
    ip[12..16].copy_from_slice(&from.octets());
    ip[16..20].copy_from_slice(&to.octets());
    let c = !sum(&ip[..20], 0);
    ip[10..12].copy_from_slice(&c.to_be_bytes());
    if protocol == 6 { let c = sum(&ip[12..20], 6 + own as u32 + len); ip[36..38].copy_from_slice(&c.to_be_bytes()) }
    b
}
/// Addresses that the guest must not reach through the host: the host's own loopback, and this small network.
fn closed(a: Ipv4Addr) -> bool { a.is_loopback() || a.is_unspecified() || a.is_broadcast() || a.is_multicast() || a.octets()[..3] == ROUTER.octets()[..3] }

/// The host's name server.
fn names() -> SocketAddrV4 { SocketAddrV4::new(sphyrna_host::names::server().unwrap_or(Ipv4Addr::new(127, 0, 0, 53)), 53) }

impl Nat {
    pub fn new(kick: Arc<Kick>, doors: Vec<(Door, u16)>) -> Result<Nat> {
        let poll = Poll::new(kick)?;
        let mut n = Nat { poll, next: 1, flows: HashMap::new(), by_ends: HashMap::new(), busy: BTreeSet::new(), ports: HashMap::new(), by_port: HashMap::new(),
            doors: HashMap::new(), changes: mpsc::channel(), ready: VecDeque::new(), mac: CARD, names: names(), start: std::process::id() << 12 };
        for (d, port) in doors { n.open(d, port)? }
        Ok(n)
    }
    pub fn doors(&self) -> Doors { Doors { changes: self.changes.0.clone(), poll: self.poll.clone() } }
    fn open(&mut self, d: Door, port: u16) -> Result<()> {
        let id = self.id();
        let d = match d {
            #[cfg(unix)]
            Door::Unix(l) => { l.set_nonblocking(true)?; Open::Unix(self.poll.waiter.watch(l, id)?) }
            Door::Tcp(l) => { l.set_nonblocking(true)?; Open::Tcp(self.poll.waiter.watch(l, id)?) }
        };
        self.doors.insert(id, (d, port));
        Ok(())
    }
    fn id(&mut self) -> u64 { self.next += 1; self.next }
    fn first(&mut self) -> u32 { self.start = self.start.wrapping_mul(0x5bd1_e995).wrapping_add(0x3039); self.start }

    pub fn from_guest(&mut self, ram: &Ram, v: &[Piece]) {
        let mut b = [0u8; 12 + 14 + 60 + 60];
        let n = gather(ram, v, &mut b);
        if n < 26 { return }
        let f = &b[12..n];
        match u16::from_be_bytes([f[12], f[13]]) {
            0x0806 if f.len() >= 42 => self.arp(f),
            0x0800 if f.len() >= 34 => {
                self.mac = f[6..12].try_into().unwrap();
                let ip = &f[14..];
                let front = (ip[0] & 15) as usize * 4;
                let len = u16::from_be_bytes([ip[2], ip[3]]) as usize;
                // Pieces of packets are not put together.
                if ip[0] >> 4 != 4 || front < 20 || len < front || total(v) < 26 + len as u32 || (ip[6] & 0x3f) != 0 || ip[7] != 0 { return }
                let a = |k: usize| Ipv4Addr::new(ip[k], ip[k + 1], ip[k + 2], ip[k + 3]);
                let (from, to) = (a(12), a(16));
                let t = &ip[front..];
                if t.len() < 8 || len < front + 8 { return }
                let ports = (u16::from_be_bytes([t[0], t[1]]), u16::from_be_bytes([t[2], t[3]]));
                let (at, own) = (26 + front as u32, (len - front) as u32);
                match ip[9] {
                    1 => self.ping(ram, v, from, to, t[0], at, own),
                    6 if t.len() >= 20 => self.tcp(ram, v, (from, ports.0), (to, ports.1), t, at, own),
                    17 => self.udp(ram, v, (from, ports.0), (to, ports.1), at, own),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn arp(&mut self, f: &[u8]) {
        let a = &f[14..42];
        let who = Ipv4Addr::new(a[24], a[25], a[26], a[27]);
        if a[7] != 1 || who != ROUTER && who != NAMES { return }
        self.mac = f[6..12].try_into().unwrap();
        let mut b = vec![0u8; 12];
        b.extend_from_slice(&f[6..12]);
        b.extend_from_slice(&MAC);
        b.extend_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 2]);
        b.extend_from_slice(&MAC);
        b.extend_from_slice(&who.octets());
        b.extend_from_slice(&a[8..18]);
        self.ready.push_back(b)
    }

    #[allow(clippy::too_many_arguments)]
    fn ping(&mut self, ram: &Ram, v: &[Piece], from: Ipv4Addr, to: Ipv4Addr, kind: u8, at: u32, len: u32) {
        if kind != 8 || to != ROUTER && to != NAMES || len > 1480 { return }
        let mut d = vec![0u8; len as usize];
        gather(ram, &part(v, at, len), &mut d);
        d[0] = 0;
        d[2..4].fill(0);
        let c = !sum(&d, 0);
        d[2..4].copy_from_slice(&c.to_be_bytes());
        let mut b = header(self.mac, to, from, 1, 0, len);
        b.extend(d);
        self.ready.push_back(b)
    }

    #[allow(clippy::too_many_arguments)]
    fn tcp(&mut self, ram: &Ram, v: &[Piece], guest: Address, peer: Address, t: &[u8], at: u32, own: u32) {
        let front = (t[12] >> 4) as u32 * 4;
        if front < 20 || front > own { return }
        let word = |k: usize| u32::from_be_bytes([t[k], t[k + 1], t[k + 2], t[k + 3]]);
        let len = own - front;
        let mut s = Segment { seq: word(4), ack: word(8), flags: t[13], window: u16::from_be_bytes([t[14], t[15]]), shift: None, mss: None, data: part(v, at + front, len), len };
        if s.flags & SYN != 0 {
            let mut o = &t[20..(front as usize).min(t.len())];
            while o.len() >= 2 {
                match o[0] { 0 => break, 1 => { o = &o[1..]; continue } _ => {} }
                let n = o[1] as usize;
                if n < 2 || n > o.len() { break }
                match (o[0], n) { (2, 4) => s.mss = Some(u16::from_be_bytes([o[2], o[3]])), (3, 3) => s.shift = Some(o[2]), _ => {} }
                o = &o[n..];
            }
        }
        if let Some(id) = self.by_ends.get(&(guest, peer)) {
            self.flows.get_mut(id).expect("a flow for each key").segment(ram, s);
            self.busy.insert(*id);
            return;
        }
        if s.flags & RST != 0 { return }
        if s.flags & (SYN | ACK) == SYN {
            let start = self.first();
            if let Ok((socket, id)) = self.connect(peer) {
                self.keep(id, Flow::new(socket, guest, peer, start, Some(&s)));
                return;
            }
        }
        // Nobody is there.
        let mut b = header(self.mac, peer.0, guest.0, 6, 20, 0);
        (b[0], b[6], b[8]) = (1, 34, 16);
        let r = &mut b[46..];
        r[..2].copy_from_slice(&peer.1.to_be_bytes());
        r[2..4].copy_from_slice(&guest.1.to_be_bytes());
        if s.flags & ACK != 0 { r[4..8].copy_from_slice(&s.ack.to_be_bytes()) }
        r[8..12].copy_from_slice(&s.seq.wrapping_add(s.len + (s.flags & 3 != 0) as u32).to_be_bytes());
        (r[12], r[13]) = (5 << 4, RST | ACK);
        self.ready.push_back(b)
    }
    fn keep(&mut self, id: u64, f: Flow) {
        self.by_ends.insert((f.guest, f.peer), id);
        self.flows.insert(id, f);
        self.busy.insert(id);
    }
    /// Begin to connect. The end of it is an event.
    fn connect(&mut self, to: Address) -> Result<(Stream, u64)> {
        let to = if to == (NAMES, 53) { self.names } else if closed(to.0) { return Err(ErrorKind::ConnectionRefused.into()) } else { SocketAddrV4::new(to.0, to.1) };
        let id = self.id();
        Ok((Stream::connect(to, &self.poll.waiter, id)?, id))
    }

    fn udp(&mut self, ram: &Ram, v: &[Piece], guest: Address, peer: Address, at: u32, own: u32) {
        let data = part(v, at + 8, own - 8);
        if peer.1 == 67 { return self.dhcp(ram, &data) }
        let to = if peer == (NAMES, 53) { self.names } else if closed(peer.0) { return } else { SocketAddrV4::new(peer.0, peer.1) };
        let id = match self.by_port.get(&guest) {
            Some(id) => *id,
            None => {
                let old: Vec<u64> = self.ports.iter().filter(|(_, p)| p.used.elapsed() > Duration::from_secs(120)).map(|(k, _)| *k).collect();
                for k in old { let p = self.ports.remove(&k).unwrap(); self.by_port.remove(&p.guest); }
                let id = self.id();
                let Ok(socket) = udp().and_then(|s| self.poll.waiter.watch(s, id)) else { return };
                self.ports.insert(id, Port { socket, guest, used: Instant::now() });
                self.by_port.insert(guest, id);
                id
            }
        };
        let p = self.ports.get_mut(&id).expect("a port for each key");
        p.used = Instant::now();
        let mut d = vec![0u8; own as usize - 8];
        gather(ram, &data, &mut d);
        let _ = p.socket.send_to(&d, to);
    }
    fn heard(&mut self, id: u64) {
        let Some(p) = self.ports.get_mut(&id) else { return };
        let mut d = vec![0u8; 65536];
        while let Ok((n, SocketAddr::V4(from))) = p.socket.recv_from(&mut d) {
            p.used = Instant::now();
            let peer = if from == self.names { (NAMES, 53) } else { (*from.ip(), from.port()) };
            // Larger ones would have to be cut.
            if n <= 1472 { self.ready.push_back(datagram(self.mac, peer, p.guest, &d[..n])) }
        }
        p.socket.again(true, false)
    }

    fn dhcp(&mut self, ram: &Ram, data: &[Piece]) {
        let mut d = [0u8; 576];
        let n = gather(ram, data, &mut d);
        if n < 244 || d[0] != 1 || d[236..240] != [99, 130, 83, 99] { return }
        let (mut o, mut kind) = (&d[240..n], 0);
        while o.len() >= 3 && o[0] != 255 { if o[0] == 0 { o = &o[1..]; continue } if o[0] == 53 { kind = o[2] } o = o.get(2 + o[1] as usize..).unwrap_or(&[]) }
        let kind = match kind { 1 => 2, 3 => 5, _ => return };
        let mut r = vec![0u8; 240];
        r[..4].copy_from_slice(&[2, 1, 6, 0]);
        r[4..12].copy_from_slice(&d[4..12]);
        r[16..20].copy_from_slice(&GUEST.octets());
        r[20..24].copy_from_slice(&ROUTER.octets());
        r[28..44].copy_from_slice(&d[28..44]);
        r[236..240].copy_from_slice(&d[236..240]);
        r.extend([53, 1, kind]);
        for (code, v) in [(54, ROUTER.octets()), (51, 86400u32.to_be_bytes()), (1, [255, 255, 255, 0]), (3, ROUTER.octets()), (6, NAMES.octets())] { r.extend([code, 4]); r.extend(v) }
        r.push(255);
        r.resize(300, 0);
        self.ready.push_back(datagram(self.mac, (ROUTER, 67), (Ipv4Addr::BROADCAST, 68), &r));
    }

    fn accept(&mut self, id: u64) {
        enum Caller { #[cfg(unix)] Unix(UnixStream), Tcp(TcpStream) }
        while let Some((door, port)) = self.doors.get(&id) {
            let port = *port;
            let s = match door {
                #[cfg(unix)]
                Open::Unix(l) => match l.accept() { Ok((s, _)) => Caller::Unix(s), Err(_) => return l.again(true, false) },
                Open::Tcp(l) => match l.accept() { Ok((s, _)) => Caller::Tcp(s), Err(_) => return l.again(true, false) },
            };
            let id = self.id();
            let start = self.first();
            // Any port that is free will do.
            let guest = (GUEST, port);
            let Some(own) = (0..28000u32).map(|k| 32768 + ((id as u32 + k) % 28000) as u16).find(|p| !self.by_ends.contains_key(&(guest, (ROUTER, *p)))) else { return };
            let w = &self.poll.waiter;
            let s = match s { #[cfg(unix)] Caller::Unix(s) => Stream::from_unix(s, w, id), Caller::Tcp(s) => Stream::from_tcp(s, w, id) };
            if let Ok(s) = s { self.keep(id, Flow::new(s, guest, (ROUTER, own), start, None)) }
        }
    }

    fn events(&mut self) {
        let Some((events, tick)) = self.poll.take() else { return };
        while let Ok(c) = self.changes.1.try_recv() {
            match c {
                Change::Open(d, port) => { let _ = self.open(d, port); }
                Change::Close(port) => self.doors.retain(|_, d| d.1 != port),
            }
        }
        for e in events {
            if let Some(f) = self.flows.get_mut(&e.id) { f.event(e.input, e.output); self.busy.insert(e.id); }
            else if self.ports.contains_key(&e.id) { self.heard(e.id) } else { self.accept(e.id) }
        }
        if tick {
            let mut any = false;
            for (id, f) in &mut self.flows { if f.tick() { self.busy.insert(*id); } any |= f.waits() }
            self.poll.timers.store(any, Relaxed)
        }
    }

    pub fn to_guest(&mut self, ram: &Ram, q: &mut Queue) {
        self.events();
        while !self.ready.is_empty() {
            let Some(r) = q.pop(ram) else { return };
            let b = self.ready.pop_front().unwrap();
            let n = scatter(ram, &r.output, &b);
            q.push(ram, r.head, n as u32);
        }
        let mut from = 0;
        while let Some(id) = self.busy.range(from..).next().or(self.busy.first()).copied() {
            let Some(r) = q.pop(ram) else { return };
            let f = self.flows.get_mut(&id).expect("busy flows exist");
            let sent = f.next(ram, &r.output, self.mac);
            if f.waits() && !self.poll.timers.load(Relaxed) { self.poll.timers.store(true, Relaxed) }
            let gone = f.gone();
            match sent { Some(n) => q.push(ram, r.head, n), None => { q.unpop(); self.busy.remove(&id); } }
            if gone {
                let f = self.flows.remove(&id).unwrap();
                self.by_ends.remove(&(f.guest, f.peer));
                self.busy.remove(&id);
            }
            from = id + 1;
        }
    }
}

fn datagram(mac: [u8; 6], from: Address, to: Address, d: &[u8]) -> Vec<u8> {
    let mut b = header(if to.0.is_broadcast() { [0xff; 6] } else { mac }, from.0, to.0, 17, 8, d.len() as u32);
    b[46..48].copy_from_slice(&from.1.to_be_bytes());
    b[48..50].copy_from_slice(&to.1.to_be_bytes());
    b[50..52].copy_from_slice(&(8 + d.len() as u16).to_be_bytes());
    b.extend_from_slice(d);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::virtio::driver::Driver;
    use std::io::{Read, Write};

    const FIN: u8 = 1;
    const CARD: [u8; 6] = [2, 0, 0, 0, 0, 7];
    fn number(b: &[u8]) -> u32 { b.iter().fold(0, |v, b| v << 8 | *b as u32) }

    /// A guest that sends and gets one packet at a time.
    struct Guest { ram: Ram, nat: Nat, driver: Driver, queue: Queue, waits: bool }
    impl Guest {
        fn new(doors: Vec<(Door, u16)>) -> Guest {
            let (driver, queue) = Driver::new(0x1000);
            Guest { ram: Ram::new(1).unwrap(), nat: Nat::new(Default::default(), doors).unwrap(), driver, queue, waits: false }
        }
        fn send(&mut self, kind: u16, data: &[u8]) {
            let f = [&[0; 12][..], &MAC, &CARD, &kind.to_be_bytes(), data].concat();
            self.ram.write_bytes(0x10000, &f);
            // In two pieces, as Linux does.
            self.nat.from_guest(&self.ram, &[(0x10000, 12), (0x1000c, f.len() as u32 - 12)])
        }
        fn send_ip(&mut self, protocol: u8, to: Ipv4Addr, data: &[u8]) {
            let mut p = vec![0x45, 0];
            p.extend((20 + data.len() as u16).to_be_bytes());
            p.extend([0, 0, 0x40, 0, 64, protocol, 0, 0]);
            p.extend(GUEST.octets());
            p.extend(to.octets());
            p.extend(data);
            self.send(0x800, &p)
        }
        fn send_tcp(&mut self, to: Address, port: u16, seq: u32, ack: u32, flags: u8, data: &[u8]) {
            let mut t = [port.to_be_bytes(), to.1.to_be_bytes()].concat();
            t.extend(seq.to_be_bytes());
            t.extend(ack.to_be_bytes());
            t.extend([5 << 4, flags, 0xff, 0xff, 0, 0, 0, 0]);
            t.extend(data);
            self.send_ip(6, to.0, &t)
        }
        /// The next packet without what virtio puts in front.
        fn get(&mut self) -> Option<Vec<u8>> {
            if !self.waits { self.driver.ask(&self.ram, &[], &[(0x20000, 0x8000)]); self.waits = true }
            self.nat.to_guest(&self.ram, &mut self.queue);
            let (_, n) = self.driver.taken(&self.ram)?;
            self.waits = false;
            Some((12..n as u64).map(|k| self.ram.read(0x20000 + k)).collect())
        }
        /// The first packet for which `f` has an answer.
        fn until<T>(&mut self, mut f: impl FnMut(&[u8]) -> Option<T>) -> T {
            let t = Instant::now();
            loop {
                match self.get() { Some(p) => if let Some(r) = f(&p) { return r }, None => std::thread::sleep(Duration::from_millis(1)) }
                assert!(t.elapsed() < Duration::from_secs(10), "no packet")
            }
        }
        /// The next segment with these flags: its numbers, ports and data.
        fn tcp(&mut self, flags: u8) -> (u32, u32, [u16; 2], Vec<u8>) {
            self.until(|p| {
                check(p, 6);
                let t = &p[34..];
                (t[13] & flags == flags).then(|| (number(&t[4..8]), number(&t[8..12]), [number(&t[..2]) as u16, number(&t[2..4]) as u16], t[(t[12] >> 4) as usize * 4..].to_vec()))
            })
        }
    }
    /// A packet by IP that is right in itself.
    fn check(p: &[u8], protocol: u8) {
        assert_eq!((&p[6..12], &p[12..15], p[23]), (&MAC[..], &[8, 0, 0x45][..], protocol));
        assert_eq!((sum(&p[14..34], 0), number(&p[16..18]) as usize), (0xffff, p.len() - 14));
    }

    /// A guest that only listens, and has said nothing yet, takes what comes from outside only if it is for its card.
    #[test]
    fn a_quiet_guest_is_called_by_its_address() {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let to = door.local_addr().unwrap();
        let mut g = Guest::new(vec![(Door::Tcp(door), 80)]);
        let _s = std::net::TcpStream::connect(to).unwrap();
        assert_eq!(g.until(|p| Some(p[..6].to_vec())), super::CARD);
        // A card with another address is known from its first packet on.
        g.send(0x806, &[0; 28]);
        g.send_ip(17, ROUTER, &[0; 8]);
        let _s = std::net::TcpStream::connect(to).unwrap();
        assert_eq!(g.until(|p| (p[..6] != super::CARD).then(|| p[..6].to_vec())), CARD);
    }

    /// The example of RFC 1071, and a number of bytes that is odd.
    #[test]
    fn sums() {
        assert_eq!(sum(&[0, 1, 0xf2, 3, 0xf4, 0xf5, 0xf6, 0xf7], 0), 0xddf2);
        assert_eq!(sum(&[1, 2, 3], 0), 0x0402);
        assert_eq!(sum(&[0xff; 40], 0xffff), 0xffff);
    }

    #[test]
    fn who_is_there() {
        let mut g = Guest::new(vec![]);
        let ask = |who: Ipv4Addr| [&[0, 1, 8, 0, 6, 4, 0, 1][..], &CARD, &GUEST.octets(), &[0; 6], &who.octets()].concat();
        g.send(0x806, &ask(ROUTER));
        let p = g.get().unwrap();
        assert_eq!((&p[..6], &p[6..12], &p[12..14], p[21]), (&CARD[..], &MAC[..], &[8, 6][..], 2));
        assert_eq!((&p[22..28], &p[28..32], &p[32..38], &p[38..42]), (&MAC[..], &ROUTER.octets()[..], &CARD[..], &GUEST.octets()[..]));
        // Not the guest itself, nor others: it would find its own address in use.
        g.send(0x806, &ask(GUEST));
        g.send(0x806, &ask(Ipv4Addr::new(10, 0, 2, 9)));
        assert!(g.get().is_none());
    }

    #[test]
    fn ping() {
        let mut g = Guest::new(vec![]);
        g.send_ip(1, ROUTER, &[8, 0, 0, 0, 1, 2, 3, 4, 5]);
        let p = g.get().unwrap();
        check(&p, 1);
        assert_eq!((&p[26..30], &p[30..34], sum(&p[34..], 0)), (&ROUTER.octets()[..], &GUEST.octets()[..], 0xffff));
        assert_eq!((p[34], &p[38..]), (0, &[1, 2, 3, 4, 5][..]));
    }

    #[test]
    fn an_address() {
        let mut g = Guest::new(vec![]);
        for (kind, answer) in [(1, 2), (3, 5)] {
            let mut d = vec![0; 240];
            d[..4].copy_from_slice(&[1, 1, 6, 0]);
            d[4..8].copy_from_slice(b"four");
            d[236..].copy_from_slice(&[99, 130, 83, 99]);
            d.extend([0, 12, 1, b'x', 53, 1, kind, 255]);
            let u = [&[0, 68, 0, 67][..], &(8 + d.len() as u16).to_be_bytes(), &[0, 0], &d].concat();
            g.send_ip(17, Ipv4Addr::BROADCAST, &u);
            let p = g.get().unwrap();
            check(&p, 17);
            let d = &p[42..];
            assert_eq!((&p[34..38], &d[4..8], &d[16..20], &d[240..243]), (&[0, 67, 0, 68][..], &b"four"[..], &GUEST.octets()[..], &[53, 1, answer][..]));
        }
    }

    /// Pieces of nonsense do no harm, and get no answer.
    #[test]
    fn broken_packets() {
        let mut g = Guest::new(vec![]);
        for n in 0..70 { g.send(0x800, &vec![0x45; n]); g.send(0x806, &vec![0; n]); g.send(0x86dd, &vec![0; n]) }
        for protocol in [1, 6, 17] { for n in 0..30 { g.send_ip(protocol, ROUTER, &vec![0xff; n]) } }
        while let Some(p) = g.get() { assert_eq!(p[23], 6) }
    }

    /// Neither the host by its loopback address, nor this network.
    #[test]
    fn closed_addresses() {
        for a in ["127.0.0.1", "127.9.9.9", "0.0.0.0", "255.255.255.255", "224.0.0.1", "10.0.2.2", "10.0.2.77"] { assert!(closed(a.parse().unwrap()), "{a}") }
        for a in ["1.1.1.1", "10.0.3.2", "192.168.1.1"] { assert!(!closed(a.parse().unwrap()), "{a}") }
        let mut g = Guest::new(vec![]);
        g.send_tcp((Ipv4Addr::LOCALHOST, 80), 5000, 77, 0, SYN, &[]);
        let (_, ack, ports, _) = g.tcp(RST | ACK);
        assert_eq!((ack, ports), (78, [80, 5000]));
    }

    /// The name server is the one address of the host that the guest reaches, so it is what these talk to.
    #[test]
    fn a_question_by_udp() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut g = Guest::new(vec![]);
        let SocketAddr::V4(at) = server.local_addr().unwrap() else { unreachable!() };
        g.nat.names = at;
        g.send_ip(17, NAMES, &[&[0x12, 0x34, 0, 53, 0, 13, 0, 0][..], b"where"].concat());
        let mut b = [0; 100];
        server.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let (n, from) = server.recv_from(&mut b).unwrap();
        assert_eq!(&b[..n], b"where");
        server.send_to(b"here", from).unwrap();
        let p = g.until(|p| Some(p.to_vec()));
        check(&p, 17);
        assert_eq!((&p[26..30], &p[34..40], &p[42..]), (&NAMES.octets()[..], &[0, 53, 0x12, 0x34, 0, 12][..], &b"here"[..]));
    }

    #[test]
    fn a_connection_from_the_guest() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut g = Guest::new(vec![]);
        let SocketAddr::V4(at) = server.local_addr().unwrap() else { unreachable!() };
        g.nat.names = at;
        let to = (NAMES, 53);
        g.send_tcp(to, 5000, 1000, 0, SYN, &[]);
        let (start, ack, ports, _) = g.tcp(SYN | ACK);
        assert_eq!((ack, ports), (1001, [53, 5000]));
        let theirs = start.wrapping_add(1);
        // The server speaks before the guest knows that it is connected.
        let (mut s, _) = server.accept().unwrap();
        s.write_all(b"yes").unwrap();
        g.send_tcp(to, 5000, 1001, theirs, ACK, b"hello");
        // The same again, with more behind it, as after a loss.
        g.send_tcp(to, 5000, 1001, theirs, ACK, b"hello you");
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut b = [0; 9];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"hello you");
        let (seq, data) = g.until(|p| (p.len() > 54).then(|| (number(&p[38..42]), p[54..].to_vec())));
        assert_eq!((seq, &data[..]), (theirs, &b"yes"[..]));
        // Both ends close.
        g.send_tcp(to, 5000, 1010, theirs + 3, FIN | ACK, &[]);
        assert_eq!(s.read(&mut b).unwrap(), 0);
        drop(s);
        let (seq, ack, ..) = g.tcp(FIN | ACK);
        assert_eq!((seq, ack), (theirs + 3, 1011));
        g.send_tcp(to, 5000, 1011, theirs + 4, ACK, &[]);
        let t = Instant::now();
        while !g.nat.flows.is_empty() { g.get(); assert!(t.elapsed() < Duration::from_secs(10)) }
    }

    /// A guest that was slow says that it has everything, after it was sent once more.
    #[test]
    fn a_late_answer() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut g = Guest::new(vec![]);
        let SocketAddr::V4(at) = server.local_addr().unwrap() else { unreachable!() };
        g.nat.names = at;
        let to = (NAMES, 53);
        g.send_tcp(to, 5000, 1000, 0, SYN, &[]);
        let theirs = g.tcp(SYN | ACK).0.wrapping_add(1);
        g.send_tcp(to, 5000, 1001, theirs, ACK, &[]);
        let (mut s, _) = server.accept().unwrap();
        s.write_all(b"one").unwrap();
        let data = |p: &[u8]| (p.len() > 54).then(|| (number(&p[38..42]), p[54..].to_vec()));
        assert_eq!(g.until(data), (theirs, b"one".to_vec()));
        g.nat.flows.values_mut().next().unwrap().rewind();
        g.send_tcp(to, 5000, 1001, theirs + 3, ACK, &[]);
        s.write_all(b"two").unwrap();
        assert_eq!(g.until(data), (theirs + 3, b"two".to_vec()));
        // The same with the end of it.
        drop(s);
        assert_eq!(g.tcp(FIN).0, theirs + 6);
        g.nat.flows.values_mut().next().unwrap().rewind();
        g.send_tcp(to, 5000, 1001, theirs + 7, FIN | ACK, &[]);
        let t = Instant::now();
        while !g.nat.flows.is_empty() { if let Some(p) = g.get() { assert_eq!((p.len(), p[47] & FIN), (54, 0)) } assert!(t.elapsed() < Duration::from_secs(10)) }
    }

    /// What a guest does not acknowledge is kept in this program on some systems, so there is an end to it, whatever window the guest announces.
    #[test]
    fn a_guest_that_never_acknowledges() {
        const MOST: u32 = 8 << 20;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut g = Guest::new(vec![]);
        let SocketAddr::V4(at) = server.local_addr().unwrap() else { unreachable!() };
        g.nat.names = at;
        let to = (NAMES, 53);
        // A window of 1 GiB: 65535 << 14.
        let mut syn = [&5000u16.to_be_bytes()[..], &53u16.to_be_bytes(), &1000u32.to_be_bytes(), &[0; 4]].concat();
        syn.extend([7 << 4, SYN, 0xff, 0xff, 0, 0, 0, 0, 2, 4, 5, 0xb4, 1, 3, 3, 14]);
        g.send_ip(6, to.0, &syn);
        let theirs = g.tcp(SYN | ACK).0.wrapping_add(1);
        g.send_tcp(to, 5000, 1001, theirs, ACK, &[]);
        let (mut s, _) = server.accept().unwrap();
        let sender = std::thread::spawn(move || { let b = vec![7; 1 << 20]; while s.write_all(&b).is_ok() {} });
        // Until nothing new comes.
        let came = |g: &mut Guest| {
            let (mut most, mut t) = (0, Instant::now());
            while t.elapsed() < Duration::from_millis(500) && most <= 2 * MOST {
                let Some(p) = g.get() else { std::thread::sleep(Duration::from_millis(1)); continue };
                let end = number(&p[38..42]).wrapping_sub(theirs) + p.len() as u32 - 54;
                if end > most { (most, t) = (end, Instant::now()) }
            }
            most
        };
        let first = came(&mut g);
        assert!(first > 0 && first <= MOST, "{first} bytes");
        // It goes on with the first answer.
        g.send_tcp(to, 5000, 1001, theirs + first, ACK, &[]);
        let second = came(&mut g);
        assert!(second > first && second <= first + MOST, "{second} bytes after {first}");
        g.send_tcp(to, 5000, 1001, theirs + first, RST, &[]);
        let t = Instant::now();
        while !g.nat.flows.is_empty() { g.get(); assert!(t.elapsed() < Duration::from_secs(10)) }
        sender.join().unwrap()
    }

    #[test]
    fn a_connection_to_the_guest() {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = door.local_addr().unwrap();
        let mut g = Guest::new(vec![(Door::Tcp(door), 80)]);
        let mut s = std::net::TcpStream::connect(at).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(b"knock").unwrap();
        let (start, _, [from, to], _) = g.tcp(SYN);
        assert_eq!(to, 80);
        let peer = (ROUTER, from);
        g.send_tcp(peer, 80, 500, start + 1, SYN | ACK, &[]);
        let data = g.until(|p| (p.len() > 54).then(|| p[54..].to_vec()));
        assert_eq!(data, b"knock");
        g.send_tcp(peer, 80, 501, start + 6, ACK, b"come in");
        let mut b = [0; 7];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"come in");
        // The guest ends it at once.
        g.send_tcp(peer, 80, 508, start + 6, RST, &[]);
        let t = Instant::now();
        while !g.nat.flows.is_empty() { g.get(); assert!(t.elapsed() < Duration::from_secs(10)) }
        assert!(matches!(s.read(&mut b), Ok(0) | Err(_)));
    }
}
