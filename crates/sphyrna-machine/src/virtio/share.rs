//! A directory of the host for the guest (virtio-fs): the messages of FUSE, answered with this user's rights.
//!
//! Each file that the guest knows is a handle here, and names are only looked up one at a time below such
//! a handle, without following links. So the guest cannot name anything outside of the directory.
use super::{gather, part, scatter, total, Device, Piece, Queue, Request};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, RawDir, Stat, Timespec, Timestamps, UTIME_NOW, UTIME_OMIT};
use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::io::Errno;
use sphyrna_mem::Ram;
use std::collections::HashMap;
use std::ffi::CStr;
use std::fs::File;
use std::path::Path;

type Answer = Result<Vec<u8>, Errno>;

struct Node { file: OwnedFd, known: u64, kind: FileType, key: (u64, u64) }

pub struct Share {
    tag: [u8; 36],
    nodes: HashMap<u64, Node>,
    by_key: HashMap<(u64, u64), u64>,
    open: HashMap<u64, File>,
    next: u64,
}
/// How long the guest may believe what it knows about a file, in seconds.
const FRESH: u64 = 1;
/// Longest piece of data in one message.
const MOST: u32 = 1 << 20;

fn u32_at(b: &[u8], at: usize) -> u32 { b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())) }
fn u64_at(b: &[u8], at: usize) -> u64 { b.get(at..at + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap())) }
fn put(v: &[u64]) -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() }
fn attributes(s: &Stat) -> Vec<u8> {
    let mut b = put(&[s.st_ino, s.st_size as u64, s.st_blocks as u64, s.st_atime as u64, s.st_mtime as u64, s.st_ctime as u64]);
    for x in [s.st_atime_nsec as u32, s.st_mtime_nsec as u32, s.st_ctime_nsec as u32, s.st_mode, s.st_nlink as u32, s.st_uid, s.st_gid, s.st_rdev as u32, s.st_blksize as u32, 0] { b.extend(x.to_le_bytes()) }
    b
}
/// The names at the end of a message.
fn name(b: &[u8]) -> Result<(&CStr, &[u8]), Errno> {
    let n = CStr::from_bytes_until_nul(b).map_err(|_| Errno::INVAL)?;
    Ok((n, &b[n.count_bytes() + 1..]))
}
/// One name in a directory, and nothing more.
fn entry(b: &[u8]) -> Result<(&CStr, &[u8]), Errno> {
    let (n, rest) = name(b)?;
    if matches!(n.to_bytes(), b"" | b"." | b"..") || n.to_bytes().contains(&b'/') { return Err(Errno::INVAL) }
    Ok((n, rest))
}
/// A handle that names a file cannot be read; this path opens it again.
fn again(f: &impl AsRawFd) -> String { format!("/proc/self/fd/{}", f.as_raw_fd()) }
fn stat(f: impl AsFd) -> Result<Stat, Errno> { fs::statat(f, c"", AtFlags::EMPTY_PATH) }

impl Share {
    pub fn new(dir: &Path, tag: &str) -> std::io::Result<Share> {
        let mut t = [0; 36];
        if tag.len() > 36 { return Err(std::io::Error::other("the name of a share is too long")) }
        t[..tag.len()].copy_from_slice(tag.as_bytes());
        let file = fs::open(dir, OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
        let s = stat(&file)?;
        let key = (s.st_dev, s.st_ino);
        // The guest sets the modes of new files itself, and each file that it knows is a handle.
        rustix::process::umask(Mode::empty());
        let l = rustix::process::getrlimit(rustix::process::Resource::Nofile);
        let _ = rustix::process::setrlimit(rustix::process::Resource::Nofile, rustix::process::Rlimit { current: l.maximum, maximum: l.maximum });
        Ok(Share { tag: t, nodes: [(1, Node { file, known: 1, kind: FileType::Directory, key })].into(), by_key: [(key, 1)].into(), open: HashMap::new(), next: 2 })
    }
    fn node(&self, id: u64) -> Result<&Node, Errno> { self.nodes.get(&id).ok_or(Errno::STALE) }
    fn file(&self, id: u64) -> Result<&File, Errno> { self.open.get(&id).ok_or(Errno::BADF) }

    fn look(&mut self, dir: u64, n: &CStr) -> Answer {
        let file = fs::openat(&self.node(dir)?.file, n, OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
        let s = stat(&file)?;
        let key = (s.st_dev, s.st_ino);
        let id = *self.by_key.entry(key).or_insert(self.next);
        if id == self.next { self.next += 1 }
        self.nodes.entry(id).or_insert(Node { file, known: 0, kind: FileType::from_raw_mode(s.st_mode), key }).known += 1;
        let mut b = put(&[id, 0, FRESH, FRESH, 0]);
        b.extend(attributes(&s));
        Ok(b)
    }
    fn forget(&mut self, id: u64, n: u64) {
        let Some(x) = self.nodes.get_mut(&id).filter(|_| id != 1) else { return };
        x.known = x.known.saturating_sub(n);
        if x.known == 0 { let k = x.key; self.nodes.remove(&id); self.by_key.remove(&k); }
    }
    fn state(&self, id: u64) -> Answer { let mut b = put(&[FRESH, 0]); b.extend(attributes(&stat(&self.node(id)?.file)?)); Ok(b) }
    fn keep(&mut self, f: File) -> Vec<u8> { self.next += 1; self.open.insert(self.next, f); put(&[self.next, 0]) }

    fn open(&mut self, id: u64, flags: u32, dir: bool) -> Answer {
        let n = self.node(id)?;
        // Anything else is the guest's own business, and opening it here could wait for ever.
        if n.kind != if dir { FileType::Directory } else { FileType::RegularFile } { return Err(Errno::INVAL) }
        let keep = OFlags::RDONLY | OFlags::WRONLY | OFlags::RDWR | OFlags::TRUNC | OFlags::APPEND;
        // The guest says where to write; appending here as well would be wrong.
        let f = OFlags::from_bits_truncate(flags) & keep & !OFlags::APPEND | OFlags::CLOEXEC;
        let f = fs::open(again(&n.file), f, Mode::empty())?;
        Ok(self.keep(f.into()))
    }
    fn change(&mut self, id: u64, b: &[u8]) -> Answer {
        let valid = u32_at(b, 0);
        let n = self.node(id)?;
        let path = again(&n.file);
        if valid & 1 != 0 { fs::chmod(&path, Mode::from_raw_mode(u32_at(b, 68) & 0o7777))? }
        // Only root can give files away. The guest believes that it is, so it is told that all is well.
        if valid & 8 != 0 {
            let size = u64_at(b, 16);
            match self.open.get(&u64_at(b, 8)).filter(|_| valid & 64 != 0) { Some(f) => fs::ftruncate(f, size)?, None => fs::ftruncate(fs::open(&path, OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty())?, size)? }
        }
        if valid & (16 | 32) != 0 {
            let time = |set: u32, now: u32, s: usize, ns: usize| Timespec { tv_sec: if valid & set != 0 { u64_at(b, s) as i64 } else { 0 },
                tv_nsec: (if valid & set == 0 { UTIME_OMIT } else if valid & now != 0 { UTIME_NOW } else { u32_at(b, ns) as _ }) as _ };
            fs::utimensat(fs::CWD, &path, &Timestamps { last_access: time(16, 128, 32, 56), last_modification: time(32, 256, 40, 60) }, AtFlags::empty())?
        }
        self.state(id)
    }

    fn list(&mut self, dir: u64, b: &[u8], room: usize, plus: bool) -> Answer {
        let (from, size) = (u64_at(b, 8), (u32_at(b, 16) as usize).min(room));
        let f = self.file(u64_at(b, 0))?.try_clone().map_err(|_| Errno::MFILE)?;
        fs::seek(&f, fs::SeekFrom::Start(from))?;
        let mut buffer = Vec::with_capacity(32768);
        let mut r = RawDir::new(&f, buffer.spare_capacity_mut());
        let mut to = Vec::with_capacity(size);
        while let Some(e) = r.next() {
            let e = e?;
            let n = e.file_name();
            let front = if plus { 128 } else { 0 };
            if to.len() + (front + 24 + n.count_bytes()).next_multiple_of(8) > size { break }
            if plus {
                // One that is gone by now, or `.` and `..`, which are not looked up: no more than the name.
                let known = if matches!(n.to_bytes(), b"." | b"..") { None } else { self.look(dir, n).ok() };
                to.extend(known.unwrap_or(vec![0; 128]));
            }
            to.extend(put(&[e.ino(), e.next_entry_cookie()]));
            to.extend((n.count_bytes() as u32).to_le_bytes());
            to.extend((e.file_type().as_raw_mode() >> 12 & 15).to_le_bytes());
            to.extend(n.to_bytes());
            to.resize(to.len().next_multiple_of(8), 0);
        }
        Ok(to)
    }

    fn answer(&mut self, ram: &Ram, r: &Request, kind: u32, id: u64, b: &[u8]) -> Answer {
        let none = Ok(vec![]);
        match kind {
            1 => { let (n, _) = entry(b)?; self.look(id, n) }
            3 => self.state(id),
            4 => self.change(id, b),
            5 => Ok(fs::readlinkat(&self.node(id)?.file, c"", vec![])?.into_bytes()),
            6 => { let (n, rest) = entry(b)?; fs::symlinkat(name(rest)?.0, &self.node(id)?.file, n)?; self.look(id, n) }
            8 => {
                let mode = u32_at(b, 0);
                let (n, _) = entry(b.get(16..).ok_or(Errno::INVAL)?)?;
                let t = FileType::from_raw_mode(mode);
                if !matches!(t, FileType::RegularFile | FileType::Fifo | FileType::Socket) { return Err(Errno::PERM) }
                fs::mknodat(&self.node(id)?.file, n, t, Mode::from_raw_mode(mode & 0o7777), 0)?;
                self.look(id, n)
            }
            9 => { let (n, _) = entry(b.get(8..).ok_or(Errno::INVAL)?)?; fs::mkdirat(&self.node(id)?.file, n, Mode::from_raw_mode(u32_at(b, 0) & 0o7777))?; self.look(id, n) }
            10 => { fs::unlinkat(&self.node(id)?.file, entry(b)?.0, AtFlags::empty())?; none }
            11 => { fs::unlinkat(&self.node(id)?.file, entry(b)?.0, AtFlags::REMOVEDIR)?; none }
            12 | 45 => {
                let (skip, how) = if kind == 45 { (16, u32_at(b, 8)) } else { (8, 0) };
                let (from, rest) = entry(b.get(skip..).ok_or(Errno::INVAL)?)?;
                fs::renameat_with(&self.node(id)?.file, from, &self.node(u64_at(b, 0))?.file, entry(rest)?.0, fs::RenameFlags::from_bits_truncate(how))?;
                none
            }
            13 => {
                let (n, _) = entry(b.get(8..).ok_or(Errno::INVAL)?)?;
                fs::linkat(fs::CWD, again(&self.node(u64_at(b, 0))?.file), &self.node(id)?.file, n, AtFlags::SYMLINK_FOLLOW)?;
                self.look(id, n)
            }
            14 | 27 => self.open(id, u32_at(b, 0), kind == 27),
            16 => {
                let len = u32_at(b, 16);
                let data = part(&r.input, 40 + 40, len);
                let n = ram.transfer(self.file(u64_at(b, 0))?, Some(u64_at(b, 8)), &data, true).map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
                Ok(put(&[n as u64]))
            }
            17 => {
                let s = fs::fstatvfs(&self.node(id)?.file)?;
                let mut o = put(&[s.f_blocks, s.f_bfree, s.f_bavail, s.f_files, s.f_ffree]);
                for x in [s.f_bsize as u32, s.f_namemax as u32, s.f_frsize as u32, 0] { o.extend(x.to_le_bytes()) }
                o.resize(80, 0);
                Ok(o)
            }
            18 | 29 => { self.open.remove(&u64_at(b, 0)); none }
            20 | 30 => { let f = self.file(u64_at(b, 0))?; if u32_at(b, 8) & 1 != 0 { fs::fdatasync(f)? } else { fs::fsync(f)? } none }
            26 => {
                // asynchronous reads, O_TRUNC with open, big writes, look at the time of change, directories with
                // attributes if useful, more than one look into a directory, long messages, keep links
                let flags = u32_at(b, 12) & (1 | 1 << 3 | 1 << 5 | 1 << 12 | 1 << 13 | 1 << 14 | 1 << 18 | 1 << 22 | 1 << 23);
                let mut o = vec![];
                for x in [7, 31.min(u32_at(b, 4)), u32_at(b, 8), flags, 64 | 48 << 16, MOST, 1, MOST / 4096] { o.extend(x.to_le_bytes()) }
                o.resize(64, 0);
                Ok(o)
            }
            28 | 44 => self.list(id, b, total(&r.output) as usize - 16, kind == 44),
            35 => {
                let (n, _) = entry(b.get(16..).ok_or(Errno::INVAL)?)?;
                let flags = OFlags::from_bits_truncate(u32_at(b, 0)) & (OFlags::RDONLY | OFlags::WRONLY | OFlags::RDWR | OFlags::TRUNC | OFlags::EXCL);
                let f = fs::openat(&self.node(id)?.file, n, flags | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::from_raw_mode(u32_at(b, 4) & 0o7777))?;
                let mut o = self.look(id, n)?;
                o.extend(self.keep(f.into()));
                Ok(o)
            }
            38 => none,
            43 => { fs::fallocate(self.file(u64_at(b, 0))?, fs::FallocateFlags::from_bits_truncate(u32_at(b, 24)), u64_at(b, 8), u64_at(b, 16))?; none }
            // Locks and extended attributes among them: the guest then does without, or by itself.
            _ => Err(Errno::NOSYS),
        }
    }

    /// Says how long the answer is.
    fn serve(&mut self, ram: &Ram, r: &Request) -> u32 {
        // All but the data to write is short: two names at most.
        let mut b = [0u8; 40 + 88 + 2 * 4096 + 2];
        if gather(ram, &r.input, &mut b[..40]) < 40 { return 0 }
        // Do not look at data that is on its way to a file.
        let most = if u32_at(&b, 4) == 16 { 80 } else { b.len() };
        let n = gather(ram, &r.input, &mut b[..most]);
        let (head, body) = b[..n].split_at(40);
        let (kind, id) = (u32_at(head, 4), u64_at(head, 16));
        match kind {
            2 => { self.forget(id, u64_at(body, 0)); return 0 }
            42 => {
                let count = u32_at(body, 0) as usize;
                let mut all = vec![0; 16 * count.min(65536)];
                let n = gather(ram, &part(&r.input, 48, u32::MAX), &mut all);
                for x in all[..n].chunks_exact(16) { self.forget(u64_at(x, 0), u64_at(x, 8)) }
                return 0;
            }
            36 => return 0,
            _ => {}
        }
        if total(&r.output) < 16 { return 0 }
        let (error, len) = if kind == 15 {
            let to = part(&r.output, 16, u32_at(body, 16));
            match self.file(u64_at(body, 0)).and_then(|f| ram.transfer(f, Some(u64_at(body, 8)), &to, false).map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))) {
                Ok(n) => (0, n as u32), Err(e) => (e.raw_os_error(), 0),
            }
        } else {
            match self.answer(ram, r, kind, id, body) {
                Ok(o) => { let to: Vec<Piece> = part(&r.output, 16, u32::MAX); (0, scatter(ram, &to, &o) as u32) }
                Err(e) => (e.raw_os_error(), 0),
            }
        };
        let mut h = [0; 16];
        h[..4].copy_from_slice(&(16 + len).to_le_bytes());
        h[4..8].copy_from_slice(&(-error).to_le_bytes());
        h[8..].copy_from_slice(&head[8..16]);
        scatter(ram, &part(&r.output, 0, 16), &h);
        16 + len
    }
}
impl Device for Share {
    fn kind(&self) -> u32 { 26 }
    fn queues(&self) -> usize { 2 }
    fn config(&self, at: u64) -> u8 { match at { 0..=35 => self.tag[at as usize], 36 => 1, _ => 0 } }
    fn work(&mut self, q: &mut [Queue], ram: &Ram) {
        for q in q { while let Some(r) = q.pop(ram) { let n = self.serve(ram, &r); q.push(ram, r.head, n) } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    struct Guest { ram: Ram, share: Share }
    impl Guest {
        /// The answer, or the number of an error.
        fn ask(&mut self, kind: u32, id: u64, body: &[&[u8]]) -> Result<Vec<u8>, i32> {
            let body = body.concat();
            let mut m = vec![0; 40];
            m[4..8].copy_from_slice(&kind.to_le_bytes());
            m[8..16].copy_from_slice(&0x1234u64.to_le_bytes());
            m[16..24].copy_from_slice(&id.to_le_bytes());
            m.extend(body);
            self.ram.write_bytes(0x10000, &m);
            let r = Request { head: 0, input: vec![(0x10000, 40), (0x10028, m.len() as u32 - 40)], output: vec![(0x20000, 16), (0x30000, 0x10000)] };
            let n = self.share.serve(&self.ram, &r);
            if n == 0 { return Ok(vec![]) }
            assert_eq!((self.ram.read::<u32>(0x20000), self.ram.read::<u64>(0x20008)), (n, 0x1234));
            match self.ram.read::<u32>(0x20004) as i32 { 0 => Ok((0..n as u64 - 16).map(|k| self.ram.read(0x30000 + k)).collect()), e => Err(-e) }
        }
        fn look(&mut self, dir: u64, name: &str) -> Result<u64, i32> { self.ask(1, dir, &[name.as_bytes(), b"\0"]).map(|r| u64_at(&r, 0)) }
        fn open(&mut self, id: u64, flags: OFlags) -> Result<u64, i32> { self.ask(14, id, &[&flags.bits().to_le_bytes(), &[0; 4]]).map(|r| u64_at(&r, 0)) }
        fn read(&mut self, file: u64, at: u64, n: u32) -> Vec<u8> { self.ask(15, 0, &[&put(&[file, at]), &n.to_le_bytes(), &[0; 20]]).unwrap() }
    }
    fn guest(name: &str) -> (Guest, std::path::PathBuf) {
        let p = std::env::temp_dir().join(format!("sphyrna-{name}-{}", std::process::id()));
        std::fs::create_dir_all(p.join("in/deep")).unwrap();
        std::fs::write(p.join("in/a"), "hello").unwrap();
        symlink("/etc", p.join("in/out")).unwrap();
        (Guest { ram: Ram::new(1).unwrap(), share: Share::new(&p.join("in"), "tag").unwrap() }, p)
    }

    #[test]
    fn files() {
        let (mut g, p) = guest("files");
        assert_eq!([0, 2, 3, 36].map(|k| g.share.config(k)), [b't', b'g', 0, 1]);
        let id = g.look(1, "a").unwrap();
        assert_eq!(g.look(1, "a"), Ok(id));
        let f = g.open(id, OFlags::RDWR).unwrap();
        assert_eq!((g.read(f, 1, 3), g.read(f, 5, 9)), (b"ell".to_vec(), vec![]));
        // Write, make shorter, and close.
        let n = g.ask(16, id, &[&put(&[f, 5]), &6u32.to_le_bytes(), &[0; 20], b" world"]).unwrap();
        assert_eq!(u32_at(&n, 0), 6);
        assert_eq!(std::fs::read(p.join("in/a")).unwrap(), b"hello world");
        let mut b = [0; 88];
        b[0] = 9;
        b[16] = 4;
        b[68..72].copy_from_slice(&0o600u32.to_le_bytes());
        let r = g.ask(4, id, &[&b]).unwrap();
        assert_eq!(u64_at(&r, 24), 4);
        assert_eq!(std::fs::metadata(p.join("in/a")).unwrap().permissions().mode() & 0o777, 0o600);
        g.ask(18, id, &[&put(&[f, 0, 0])]).unwrap();
        assert_eq!(g.ask(15, 0, &[&put(&[f, 0]), &[9, 0, 0, 0], &[0; 20]]), Err(Errno::BADF.raw_os_error()));
        // Unknown after it was forgotten as often as it was looked up.
        g.ask(2, id, &[&put(&[1])]).unwrap();
        assert!(g.ask(3, id, &[]).is_ok());
        g.ask(2, id, &[&put(&[1])]).unwrap();
        assert_eq!(g.ask(3, id, &[]), Err(Errno::STALE.raw_os_error()));
        std::fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn directories() {
        let (mut g, p) = guest("directories");
        let here = p.join("in");
        // Make a directory and a file in it.
        let r = g.ask(9, 1, &[&0o755u32.to_le_bytes(), &[0; 4], b"new\0"]).unwrap();
        let new = u64_at(&r, 0);
        let flags = (OFlags::WRONLY | OFlags::CREATE).bits();
        g.ask(35, new, &[&flags.to_le_bytes(), &0o644u32.to_le_bytes(), &[0; 8], b"f\0"]).unwrap();
        assert!(here.join("new/f").is_file());
        // Its names, all in one answer, and nothing after the last.
        let d = u64_at(&g.ask(27, new, &[&[0; 8]]).unwrap(), 0);
        let mut list = |from: u64| {
            let r = g.ask(28, new, &[&put(&[d, from]), &4096u32.to_le_bytes(), &[0; 20]]).unwrap();
            let (mut at, mut v, mut next) = (0, vec![], from);
            while at < r.len() {
                let n = u32_at(&r, at + 16) as usize;
                v.push(String::from_utf8(r[at + 24..at + 24 + n].to_vec()).unwrap());
                next = u64_at(&r, at + 8);
                at += (24 + n).next_multiple_of(8)
            }
            v.sort();
            (v, next)
        };
        let (names, next) = list(0);
        assert_eq!(names, [".", "..", "f"]);
        assert!(list(next).0.is_empty());
        assert_eq!(g.ask(11, 1, &[b"new\0"]), Err(Errno::NOTEMPTY.raw_os_error()));
        // Move the file up, then remove both.
        g.ask(12, new, &[&put(&[1]), b"f\0g\0"]).unwrap();
        assert!(here.join("g").is_file());
        g.ask(10, 1, &[b"g\0"]).unwrap();
        g.ask(11, 1, &[b"new\0"]).unwrap();
        assert!(!here.join("g").exists() && !here.join("new").exists());
        assert_eq!(g.look(1, "g"), Err(Errno::NOENT.raw_os_error()));
        std::fs::remove_dir_all(p).unwrap();
    }

    /// The guest cannot name anything outside of the directory.
    #[test]
    fn no_way_out() {
        let (mut g, p) = guest("inside");
        std::fs::write(p.join("secret"), "x").unwrap();
        for n in ["..", ".", "", "../secret", "deep/../../secret", "/etc"] { assert_eq!(g.look(1, n), Err(Errno::INVAL.raw_os_error()), "{n}") }
        let deep = g.look(1, "deep").unwrap();
        assert!(g.look(deep, "..").is_err());
        // A link is a link, which the guest follows in its own files.
        let link = g.look(1, "out").unwrap();
        assert_eq!(g.ask(5, link, &[]).unwrap(), b"/etc");
        assert!(g.look(link, "passwd").is_err());
        assert!(g.open(link, OFlags::RDONLY).is_err());
        assert!(g.ask(12, 1, &[&put(&[1]), b"a\0../b\0"]).is_err());
        assert!(g.ask(9, 1, &[&[0; 8], b"../d\0"]).is_err());
        // Messages that are cut off, and unknown ones.
        assert!(g.ask(1, 1, &[b"a"]).is_err());
        assert!(g.ask(12, 1, &[&[0; 3]]).is_err());
        assert_eq!(g.ask(9999, 1, &[]), Err(Errno::NOSYS.raw_os_error()));
        assert_eq!(g.look(77, "a"), Err(Errno::STALE.raw_os_error()));
        std::fs::remove_dir_all(p).unwrap();
    }
}
