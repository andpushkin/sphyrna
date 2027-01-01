//! A disk in a file. Data goes between the file and the guest's memory without a stop.
use super::{Device, Piece, Queue};
use crate::kick::Kick;
use sphyrna_mem::Ram;
use std::fs::File;
use std::io::Result;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Write,
    Read,
    /// The guest can write, and all of it is forgotten in the end.
    Temporary,
}

struct Job { head: u16, kind: u32, sector: u64, data: Vec<Piece>, status: u64 }
struct Done { head: u16, len: u32, status: u64, result: u8 }

pub struct Block {
    sectors: u64,
    read_only: bool,
    jobs: mpsc::Sender<Job>,
    done: Arc<Mutex<Vec<Done>>>,
    file: Arc<File>,
    /// Writes have to be on the disk when the guest says so. Not for a disk that is forgotten.
    keep: bool,
}

const READ: u32 = 0;
const WRITE: u32 = 1;
const FLUSH: u32 = 4;
const NAME: u32 = 8;
const DISCARD: u32 = 11;
const ZERO: u32 = 13;

/// A copy that shares its data with the original until one of them changes, and has no name.
fn temporary(f: &File, path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let t = File::options().read(true).write(true).custom_flags(libc::O_TMPFILE).open(dir)?;
    const FICLONE: u64 = 0x4004_9409;
    // SAFETY: both are open files.
    if unsafe { libc::ioctl(t.as_raw_fd(), FICLONE as _, f.as_raw_fd()) } != 0 {
        // The file system cannot share. The kernel copies, and leaves holes out.
        std::io::copy(&mut &*f, &mut &t)?;
    }
    Ok(t)
}

impl Block {
    pub fn new(path: &Path, access: Access, ram: Arc<Ram>, kick: Arc<Kick>) -> Result<Block> {
        let f = File::options().read(true).write(access == Access::Write).open(path)?;
        let f = Arc::new(if access == Access::Temporary { temporary(&f, path)? } else { f });
        let sectors = f.metadata()?.len() / 512;
        let (jobs, work) = mpsc::channel::<Job>();
        let done = Arc::new(Mutex::new(Vec::new()));
        let (file, out, keep) = (f.clone(), done.clone(), access == Access::Write);
        std::thread::Builder::new().name("disk".into()).spawn(move || for j in work {
            let d = run(&ram, &file, sectors, keep, j);
            out.lock().unwrap().push(d);
            kick.now();
        })?;
        Ok(Block { sectors, read_only: access == Access::Read, jobs, done, file: f, keep })
    }
}

fn run(ram: &Ram, f: &File, sectors: u64, keep: bool, mut j: Job) -> Done {
    let total: u64 = j.data.iter().map(|d| d.1 as u64).sum();
    let inside = j.sector.checked_add(total.div_ceil(512)).is_some_and(|e| e <= sectors);
    let ok = match j.kind {
        READ | WRITE if inside => {
            let mut at = j.sector * 512;
            loop {
                if j.data.is_empty() { break true }
                match ram.transfer(f, Some(at), &j.data[..j.data.len().min(1024)], j.kind == WRITE) {
                    Ok(0) | Err(_) => break false,
                    Ok(n) => {
                        at += n as u64;
                        // What is left, if the kernel stopped early.
                        let mut n = n as u32;
                        j.data.retain_mut(|d| { let k = n.min(d.1); n -= k; *d = (d.0 + k as u64, d.1 - k); d.1 != 0 });
                    }
                }
            }
        }
        FLUSH => !keep || f.sync_data().is_ok(),
        DISCARD | ZERO => j.data.iter().all(|&(at, len)| (0..len as u64 / 16).all(|k| {
            let (from, n) = (ram.read_long(at + 16 * k), ram.read::<u32>(at + 16 * k + 8) as u64);
            from.checked_add(n).is_some_and(|e| e <= sectors) && {
                // SAFETY: a plain system call. It leaves a hole, which reads as zeros.
                let r = unsafe { libc::fallocate(f.as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, from as i64 * 512, n as i64 * 512) };
                r == 0 || j.kind == DISCARD
            }
        })),
        _ => false,
    };
    Done { head: j.head, len: if j.kind == READ { total as u32 + 1 } else { 1 }, status: j.status, result: !ok as u8 }
}

impl Device for Block {
    fn kind(&self) -> u32 { 2 }
    fn disk(&self) -> Option<crate::uefi::Disk> { Some(crate::uefi::Disk { file: self.file.clone(), sectors: self.sectors, read_only: self.read_only }) }
    fn features(&self) -> u64 {
        // Segments, block size, flush; then read only, or discard and write zeros.
        1 << 2 | 1 << 6 | 1 << 9 | if self.read_only { 1 << 5 } else { 1 << 13 | 1 << 14 }
    }
    fn config(&self, at: u64) -> u8 {
        let field = |start: u64, v: &[u8]| v.get((at.wrapping_sub(start)) as usize).copied();
        field(0, &self.sectors.to_le_bytes())
            .or(field(12, &254u32.to_le_bytes()))
            .or(field(20, &512u32.to_le_bytes()))
            // Most sectors, ranges and alignment of discards, then of zeros, which may leave holes.
            .or(field(36, &[1u32 << 22, 16, 8, 1 << 22, 16].map(u32::to_le_bytes).concat()))
            .or(field(56, &[1])).unwrap_or(0)
    }
    fn work(&mut self, q: &mut [Queue], ram: &Ram) {
        let q = &mut q[0];
        while let Some(mut r) = q.pop(ram) {
            // A header, data, and a byte for the result.
            let (Some(&(head, 16..)), Some(last)) = (r.input.first(), r.output.last_mut()) else { q.push(ram, r.head, 0); continue };
            last.1 -= 1;
            let status = last.0 + last.1 as u64;
            if last.1 == 0 { r.output.pop(); }
            let (kind, sector) = (ram.read::<u32>(head), ram.read_long(head + 8));
            if kind == NAME {
                for (k, b) in b"sphyrna".iter().chain([&0; 16]).take(20).enumerate() { if let Some(d) = r.output.first() { ram.write(d.0 + k as u64, *b) } }
                ram.write(status, 0u8);
                q.push(ram, r.head, 21);
                continue;
            }
            if self.read_only && !matches!(kind, READ | FLUSH) { ram.write(status, 1u8); q.push(ram, r.head, 1); continue }
            let data = if kind == READ { r.output } else { r.input.remove(0); r.input };
            let _ = self.jobs.send(Job { head: r.head, kind, sector, data, status });
        }
        for d in std::mem::take(&mut *self.done.lock().unwrap()) {
            ram.write(d.status, d.result);
            q.push(ram, d.head, d.len);
        }
    }
}
impl Drop for Block { fn drop(&mut self) { if self.keep { let _ = self.file.sync_data(); } } }

#[cfg(test)]
mod tests {
    use super::super::driver::Driver;
    use super::*;
    use std::time::{Duration, Instant};

    struct Disk { ram: Arc<Ram>, kick: Arc<Kick>, driver: Driver, queue: [Queue; 1], block: Block }
    impl Disk {
        fn new(path: &Path, access: Access) -> Disk {
            let (ram, kick) = (Arc::new(Ram::new(1).unwrap()), Arc::new(Kick::default()));
            let (driver, queue) = Driver::new(0x1000);
            Disk { block: Block::new(path, access, ram.clone(), kick.clone()).unwrap(), ram, kick, driver, queue: [queue] }
        }
        /// The result, and how many bytes were written.
        fn ask(&mut self, kind: u32, sector: u64, data: &[Piece]) -> (u8, u32) {
            // A 32-bit kernel has the sector at a multiple of 4.
            self.ram.write(0x5004, kind);
            for k in 0..2 { self.ram.write(0x500c + 4 * k, (sector >> (32 * k)) as u32) }
            self.ram.write(0x5014, 0xffu8);
            let (mut input, mut output) = (vec![(0x5004, 16)], vec![]);
            if matches!(kind, READ | NAME) { output.extend(data) } else { input.extend(data) }
            output.push((0x5014, 1));
            self.driver.ask(&self.ram, &input, &output);
            let t = Instant::now();
            loop {
                self.block.work(&mut self.queue, &self.ram);
                if let Some((_, n)) = self.driver.taken(&self.ram) { return (self.ram.read(0x5014), n) }
                assert!(t.elapsed() < Duration::from_secs(30), "no answer");
                self.kick.sleep(Duration::from_millis(100))
            }
        }
    }
    /// A file with eight sectors, each of them full of its number and 1.
    fn file(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("sphyrna-{name}-{}", std::process::id()));
        std::fs::write(&p, (0..8 * 512).map(|k| (k / 512) as u8 + 1).collect::<Vec<_>>()).unwrap();
        p
    }

    #[test]
    fn reads_and_writes() {
        let p = file("disk");
        let mut d = Disk::new(&p, Access::Write);
        assert_eq!((0..8).fold(0, |v, k| v | (d.block.config(k) as u64) << (8 * k)), 8);
        assert_eq!(d.ask(READ, 2, &[(0x6000, 512), (0x8000, 1024)]), (0, 1537));
        assert_eq!([0x6000, 0x61ff, 0x6200, 0x8000, 0x8200, 0x83ff].map(|a| d.ram.read::<u8>(a)), [3, 3, 0, 4, 5, 5]);
        assert_eq!(d.ask(WRITE, 7, &[(0x6000, 512)]), (0, 1));
        assert_eq!(d.ask(FLUSH, 0, &[]), (0, 1));
        assert_eq!(std::fs::read(&p).unwrap()[7 * 512..], [3; 512]);
        // Beyond the end, also where the number is too large to add to.
        assert_eq!(d.ask(READ, 7, &[(0x6000, 1024)]).0, 1);
        assert_eq!(d.ask(WRITE, u64::MAX, &[(0x6000, 512)]).0, 1);
        // Not memory; and no known request.
        assert_eq!(d.ask(READ, 0, &[(1 << 40, 512)]).0, 1);
        assert_eq!(d.ask(99, 0, &[]).0, 1);
        assert_eq!(d.ask(NAME, 0, &[(0x9000, 20)]), (0, 21));
        assert_eq!(d.ram.read::<u64>(0x9000), u64::from_le_bytes(*b"sphyrna\0"));
        // Zeros in sectors 1 and 2.
        d.ram.write(0x6000, 1u64);
        d.ram.write(0x6008, 2u32);
        assert_eq!(d.ask(ZERO, 0, &[(0x6000, 16)]).0, 0);
        let b = std::fs::read(&p).unwrap();
        assert_eq!((b.len(), b[511], b[512], b[1535], b[1536]), (4096, 1, 0, 0, 4));
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn what_may_not_change() {
        let p = file("kept");
        let before = std::fs::read(&p).unwrap();
        let mut d = Disk::new(&p, Access::Read);
        assert_eq!((d.ask(WRITE, 0, &[(0x6000, 512)]).0, d.ask(ZERO, 0, &[(0x6000, 16)]).0, d.ask(READ, 1, &[(0x6000, 512)]).0), (1, 1, 0));
        // The guest sees its own writes, and nobody else does.
        let mut d = Disk::new(&p, Access::Temporary);
        assert_eq!(d.ask(WRITE, 5, &[(0x6000, 512)]).0, 0);
        assert_eq!(d.ask(READ, 5, &[(0x7000, 512)]).0, 0);
        assert_eq!(d.ram.read::<u8>(0x7000), 0);
        assert_eq!(d.ask(READ, 4, &[(0x7000, 512)]).0, 0);
        assert_eq!(d.ram.read::<u8>(0x7000), 5);
        assert_eq!(std::fs::read(&p).unwrap(), before);
        std::fs::remove_file(p).unwrap();
    }
}
