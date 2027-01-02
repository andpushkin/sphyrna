//! What a window and the keeper of a machine tell each other, over a socket: a letter, a length and that many bytes.
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// To the keeper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    /// What was on the console, and everything that comes.
    Watch,
    /// Only how the machine is.
    Ask,
    /// What was typed.
    Type(Vec<u8>),
    /// To the screen or the serial port, whichever is not shown.
    Switch,
    Pause,
    Resume,
    Reset,
    Off,
}
/// From the keeper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// What was there before. No terminal is to answer this.
    Past(Vec<u8>),
    Output(Vec<u8>),
    Status(Status),
    /// The machine is off.
    End(End),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The process that is the machine.
    pub process: u32,
    pub paused: bool,
    /// When it was started, in seconds since 1970.
    pub since: u64,
}
/// How a machine ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    /// Nobody wanted that, and it was not the guest that turned it off.
    pub failed: bool,
    /// The last that it said.
    pub words: String,
}

/// More than anything that is sent at once.
const MOST: usize = 4 << 20;

fn put(to: &mut impl Write, kind: u8, b: &[u8]) -> io::Result<()> {
    let mut m = Vec::with_capacity(b.len() + 5);
    m.push(kind);
    m.extend((b.len() as u32).to_le_bytes());
    m.extend(b);
    to.write_all(&m)
}
fn get(from: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 5];
    from.read_exact(&mut head)?;
    let n = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if n > MOST { return Err(io::ErrorKind::InvalidData.into()) }
    let mut b = vec![0; n];
    from.read_exact(&mut b)?;
    Ok((head[0], b))
}
impl Order {
    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let (kind, b): (u8, &[u8]) = match self {
            Order::Watch => (b'w', &[]), Order::Ask => (b'a', &[]), Order::Type(b) => (b't', b), Order::Switch => (b's', &[]),
            Order::Pause => (b'p', &[]), Order::Resume => (b'c', &[]), Order::Reset => (b'r', &[]), Order::Off => (b'x', &[]),
        };
        put(to, kind, b)
    }
    pub fn read(from: &mut impl Read) -> io::Result<Order> {
        let (kind, b) = get(from)?;
        Ok(match kind {
            b'w' => Order::Watch, b'a' => Order::Ask, b't' => Order::Type(b), b's' => Order::Switch,
            b'p' => Order::Pause, b'c' => Order::Resume, b'r' => Order::Reset, b'x' => Order::Off,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        })
    }
}
impl News {
    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        match self {
            News::Past(b) => put(to, b'h', b),
            News::Output(b) => put(to, b'o', b),
            News::Status(s) => put(to, b's', &serde_json::to_vec(s)?),
            News::End(e) => put(to, b'e', &serde_json::to_vec(e)?),
        }
    }
    pub fn read(from: &mut impl Read) -> io::Result<News> {
        let (kind, b) = get(from)?;
        Ok(match kind {
            b'h' => News::Past(b), b'o' => News::Output(b), b's' => News::Status(serde_json::from_slice(&b)?), b'e' => News::End(serde_json::from_slice(&b)?),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        })
    }
}

/// Where the keeper of a machine listens. Only this person gets into the folder.
pub fn socket(folder: &Path, id: &str) -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(p) => p.join("sphyrna").join(format!("{id}.sock")),
        None => folder.join("keeper.sock"),
    }
}
/// How a machine is, or `None` if it is off.
pub fn status(socket: &Path) -> Option<Status> {
    let mut s = UnixStream::connect(socket).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    Order::Ask.write(&mut s).ok()?;
    loop { if let News::Status(s) = News::read(&mut s).ok()? { return Some(s) } }
}
/// Tells a machine something, whether anybody looks at it or not.
pub fn tell(socket: &Path, order: Order) -> io::Result<()> { order.write(&mut UnixStream::connect(socket)?) }

/// A window's connection to a running machine.
pub struct Link { stream: UnixStream }
impl Link {
    /// What comes from the machine arrives in the channel, which is closed at the end.
    pub fn watch(socket: &Path) -> io::Result<(Link, async_channel::Receiver<News>)> {
        let stream = UnixStream::connect(socket)?;
        Order::Watch.write(&mut &stream)?;
        let mut from = io::BufReader::with_capacity(1 << 16, stream.try_clone()?);
        let (to, news) = async_channel::unbounded();
        std::thread::Builder::new().name("link".into()).spawn(move || while let Ok(n) = News::read(&mut from) { if to.send_blocking(n).is_err() { break } })?;
        Ok((Link { stream }, news))
    }
    pub fn tell(&self, order: Order) -> io::Result<()> { order.write(&mut &self.stream) }
}
// The thread has a descriptor of its own, and ends with the connection.
impl Drop for Link { fn drop(&mut self) { let _ = self.stream.shutdown(std::net::Shutdown::Both); } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn there_and_back() {
        let mut b = vec![];
        let orders = [Order::Watch, Order::Ask, Order::Type(b"ls\r".to_vec()), Order::Switch, Order::Pause, Order::Resume, Order::Reset, Order::Off];
        for o in &orders { o.write(&mut b).unwrap() }
        let mut from = &b[..];
        for o in &orders { assert_eq!(Order::read(&mut from).unwrap(), *o) }
        assert!(from.is_empty() && Order::read(&mut from).is_err());
        let news = [News::Past(vec![]), News::Output(vec![27; 9]), News::Status(Status { process: 7, paused: true, since: 1 }), News::End(End { failed: true, words: "no".into() })];
        b.clear();
        for n in &news { n.write(&mut b).unwrap() }
        let mut from = &b[..];
        for n in &news { assert_eq!(News::read(&mut from).unwrap(), *n) }
    }
    #[test]
    fn nonsense_is_refused() {
        assert!(Order::read(&mut &b"?\0\0\0\0"[..]).is_err());
        // Nobody makes room for what was never sent.
        assert!(News::read(&mut &b"o\xff\xff\xff\xff"[..]).is_err());
    }
}
