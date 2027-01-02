//! Sockets that do not block: one place to wait for all of them, and connections whose data stays until it is discarded.
#[cfg(unix)]
#[path = "linux.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
pub use system::{Source, Stream, Waiter, Watched};

/// Something happened to the socket with this number: there is something to read, or its end; and there is room to send, or it is connected.
#[derive(Clone, Copy, Debug, Default)]
pub struct Event { pub id: u64, pub input: bool, pub output: bool }

/// A socket for datagrams with any port that is free.
pub fn udp() -> std::io::Result<std::net::UdpSocket> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0")?;
    s.set_nonblocking(true)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Slice;
    use std::io::{ErrorKind, Read, Result, Write};
    use std::net::{SocketAddr, SocketAddrV4, TcpListener, TcpStream};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn listener() -> (TcpListener, SocketAddrV4) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(a) = l.local_addr().unwrap() else { unreachable!() };
        (l, a)
    }
    /// Both ends of a connection, unless this Linux is older than 6.9.
    fn pair(w: &Arc<Waiter>) -> Option<(Stream, TcpStream)> {
        let (l, a) = listener();
        let other = TcpStream::connect(a).unwrap();
        match Stream::from_tcp(l.accept().unwrap().0, w, 7) {
            Err(e) if e.kind() == ErrorKind::Unsupported => { eprintln!("not tested: this kernel has no SO_PEEK_OFF for TCP"); None }
            s => Some((s.unwrap(), other)),
        }
    }
    /// The next event for which this is so.
    fn event(w: &Waiter, want: impl Fn(&Event) -> bool) {
        let (t, mut v) = (Instant::now(), vec![]);
        while !v.iter().any(|e: &Event| e.id == 7 && want(e)) {
            assert!(t.elapsed() < Duration::from_secs(5), "no event, only {v:?}");
            w.wait(Duration::from_millis(500), &mut v).unwrap()
        }
    }
    fn try_peek(s: &mut Stream, n: usize) -> Result<Vec<u8>> {
        let mut b = vec![0; n];
        // In two pieces, as a guest has them.
        let (at, half) = (b.as_mut_ptr(), n / 2);
        // SAFETY: both pieces are in `b`.
        let n = unsafe { s.peek(&[Slice { at, len: half }, Slice { at: at.add(half), len: n - half }])? };
        b.truncate(n);
        Ok(b)
    }
    fn peek(s: &mut Stream, n: usize) -> Vec<u8> { try_peek(s, n).unwrap() }
    fn is_empty(s: &mut Stream) { assert_eq!(try_peek(s, 4).unwrap_err().kind(), ErrorKind::WouldBlock) }

    #[test]
    fn data_stays_until_it_is_discarded() {
        let w = Waiter::new().unwrap();
        let Some((mut s, mut other)) = pair(&w) else { return };
        other.write_all(b"abcdef").unwrap();
        event(&w, |e| e.input);
        assert_eq!((peek(&mut s, 4), peek(&mut s, 4)), (b"abcd".to_vec(), b"ef".to_vec()));
        is_empty(&mut s);
        s.seek(0);
        assert_eq!(peek(&mut s, 2), b"ab");
        s.discard(3);
        s.seek(0);
        assert_eq!(peek(&mut s, 9), b"def");
        is_empty(&mut s);
        drop(other);
        event(&w, |e| e.input);
        assert_eq!(peek(&mut s, 9), b"");
        // The end does not take away what was not discarded.
        s.seek(0);
        assert_eq!(peek(&mut s, 9), b"def");
        s.seek(1);
        assert_eq!(peek(&mut s, 9), b"ef");
    }

    #[test]
    fn each_change_is_reported() {
        let w = Waiter::new().unwrap();
        let Some((mut s, mut other)) = pair(&w) else { return };
        for k in 0..10 {
            other.write_all(&[k]).unwrap();
            event(&w, |e| e.input);
            assert_eq!(peek(&mut s, 9), [k]);
            s.discard(1);
            s.seek(0);
            is_empty(&mut s);
            let mut v = vec![];
            w.wait(Duration::from_millis(50), &mut v).unwrap();
            assert!(!v.iter().any(|e| e.input), "{k}: {v:?}");
        }
    }

    #[test]
    fn a_full_socket_tells_when_there_is_room() {
        let w = Waiter::new().unwrap();
        let Some((s, mut other)) = pair(&w) else { return };
        let (b, mut n) = (vec![5; 1 << 16], 0);
        loop { match s.write(&b) { Ok(k) => n += k, Err(e) => { assert_eq!(e.kind(), ErrorKind::WouldBlock); break } } }
        // What was reported until now does not count.
        w.wait(Duration::ZERO, &mut vec![]).unwrap();
        let mut all = vec![0; n];
        other.read_exact(&mut all).unwrap();
        event(&w, |e| e.output);
        assert!(all.iter().all(|b| *b == 5) && s.write(&b).unwrap() > 0);
        s.shutdown();
        other.read_to_end(&mut all).unwrap();
    }

    #[test]
    fn connections() {
        let w = Waiter::new().unwrap();
        if pair(&w).is_none() { return }
        let w = Waiter::new().unwrap();
        let (l, a) = listener();
        let s = Stream::connect(a, &w, 7).unwrap();
        event(&w, |e| e.output);
        s.connected().unwrap();
        s.write(b"x").unwrap();
        let mut b = [0];
        l.accept().unwrap().0.read_exact(&mut b).unwrap();
        assert_eq!(b, *b"x");
    }
    #[test]
    fn nobody_listens() {
        let w = Waiter::new().unwrap();
        if pair(&w).is_none() { return }
        let w = Waiter::new().unwrap();
        let a = listener().1;
        // Some systems say so at once.
        let Ok(s) = Stream::connect(a, &w, 7) else { return };
        event(&w, |e| e.output);
        assert!(s.connected().is_err());
    }

    #[test]
    fn datagrams() {
        let w = Waiter::new().unwrap();
        let s = w.watch(udp().unwrap(), 7).unwrap();
        let to = ("127.0.0.1", s.local_addr().unwrap().port());
        for k in 0..3 {
            udp().unwrap().send_to(&[k], to).unwrap();
            event(&w, |e| e.input);
            let mut b = [0; 9];
            assert_eq!((s.recv_from(&mut b).unwrap().0, b[0]), (1, k));
            assert_eq!(s.recv_from(&mut b).unwrap_err().kind(), ErrorKind::WouldBlock);
            s.again(true, false);
        }
    }
}
