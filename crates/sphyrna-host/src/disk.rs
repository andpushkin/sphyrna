//! Disks of machines, which are files here.
use crate::Slice;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Write,
    Read,
    /// The guest can write, and all of it is forgotten in the end.
    Temporary,
}

/// The contents of a disk. Several threads can use it at once.
pub struct Image(Box<dyn Place>);
impl Image {
    pub fn open(path: &Path, access: Access) -> Result<Image> {
        let f = File::options().read(true).write(access == Access::Write).open(path)?;
        Ok(Image(if access == Access::Temporary { temporary(f, path)? } else { Box::new(f) }))
    }
    pub fn from_file(f: File) -> Image { Image(Box::new(f)) }
    pub fn len(&self) -> Result<u64> { self.0.len() }
    /// Moves data between the disk and these pieces of memory without a copy here. Says how many bytes that were, which can be fewer.
    /// # Safety
    /// The pieces are memory of this program that stays until the end of the call.
    pub unsafe fn transfer(&self, offset: u64, pieces: &[Slice], into_file: bool) -> Result<usize> { self.0.transfer(offset, pieces, into_file) }
    pub fn read_exact_at(&self, b: &mut [u8], at: u64) -> Result<()> { self.0.read_exact_at(b, at) }
    pub fn write_all_at(&self, b: &[u8], at: u64) -> Result<()> { self.0.write_all_at(b, at) }
    /// Leaves a hole where the system can.
    pub fn zero(&self, at: u64, len: u64) -> Result<()> { self.0.zero(at, len) }
    /// What was written is on the disk after this.
    pub fn flush(&self) -> Result<()> { self.0.flush() }
}

/// What an `Image` can be made of.
pub(crate) trait Place: Send + Sync {
    fn len(&self) -> Result<u64>;
    /// # Safety
    /// As `Image::transfer`.
    unsafe fn transfer(&self, offset: u64, pieces: &[Slice], into_file: bool) -> Result<usize>;
    fn zero(&self, at: u64, len: u64) -> Result<()>;
    fn flush(&self) -> Result<()>;

    fn read_exact_at(&self, b: &mut [u8], at: u64) -> Result<()> {
        // SAFETY: the piece is `b`.
        unsafe { all(self, Slice { at: b.as_mut_ptr(), len: b.len() }, at, false) }
    }
    fn write_all_at(&self, b: &[u8], at: u64) -> Result<()> {
        // SAFETY: the piece is `b`, which is only read.
        unsafe { all(self, Slice { at: b.as_ptr() as *mut u8, len: b.len() }, at, true) }
    }
}
/// # Safety
/// As `Image::transfer`.
unsafe fn all(p: &(impl Place + ?Sized), mut s: Slice, mut at: u64, into_file: bool) -> Result<()> {
    while s.len > 0 {
        match p.transfer(at, &[s], into_file) {
            Ok(0) => return Err(if into_file { ErrorKind::WriteZero } else { ErrorKind::UnexpectedEof }.into()),
            Ok(n) => { s = Slice { at: s.at.add(n), len: s.len - n }; at += n as u64 }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(unix)]
mod system {
    use super::*;
    use std::os::fd::AsRawFd;

    impl Place for File {
        fn len(&self) -> Result<u64> { Ok(self.metadata()?.len()) }
        unsafe fn transfer(&self, offset: u64, pieces: &[Slice], into_file: bool) -> Result<usize> {
            // A `Slice` is the same as an `iovec`.
            let (fd, p, n) = (self.as_raw_fd(), pieces.as_ptr() as *const libc::iovec, pieces.len() as i32);
            let r = if into_file { libc::pwritev(fd, p, n, offset as i64) } else { libc::preadv(fd, p, n, offset as i64) };
            if r < 0 { Err(Error::last_os_error()) } else { Ok(r as usize) }
        }
        fn zero(&self, at: u64, len: u64) -> Result<()> {
            // SAFETY: a plain system call. It leaves a hole, which reads as zeros.
            let r = unsafe { libc::fallocate(self.as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, at as i64, len as i64) };
            if r < 0 { Err(Error::last_os_error()) } else { Ok(()) }
        }
        fn flush(&self) -> Result<()> { self.sync_data() }
    }
    pub fn scratch(dir: &Path) -> Result<File> {
        use std::os::unix::fs::OpenOptionsExt;
        File::options().read(true).write(true).custom_flags(libc::O_TMPFILE).open(dir)
    }
    /// A copy that shares its data with the original until one of them changes.
    pub fn temporary(f: File, path: &Path) -> Result<Box<dyn Place>> {
        let t = scratch(folder(path))?;
        const FICLONE: u64 = 0x4004_9409;
        // SAFETY: both are open files.
        if unsafe { libc::ioctl(t.as_raw_fd(), FICLONE as _, f.as_raw_fd()) } != 0 {
            // The file system cannot share. The kernel copies, and leaves holes out.
            std::io::copy(&mut &f, &mut &t)?;
        }
        Ok(Box::new(t))
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use crate::overlay::Overlay;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::ERROR_HANDLE_EOF;
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE};
    use windows_sys::Win32::System::Ioctl::{FILE_ZERO_DATA_INFORMATION, FSCTL_SET_SPARSE, FSCTL_SET_ZERO_DATA};
    use windows_sys::Win32::System::IO::{DeviceIoControl, OVERLAPPED};

    /// Windows takes one piece of memory for each call. Up to so many calls are made; from there on it is faster to copy.
    const CALLS: usize = 8;
    const BUFFER: usize = 1 << 20;
    thread_local! { static SPACE: RefCell<Vec<u8>> = const { RefCell::new(vec![]) } }

    /// One call, which can move less. 0 is the end of the file.
    unsafe fn one(f: &File, at: u64, s: Slice, into_file: bool) -> Result<usize> {
        let (mut o, mut n): (OVERLAPPED, u32) = (std::mem::zeroed(), 0);
        o.Anonymous.Anonymous.Offset = at as u32;
        o.Anonymous.Anonymous.OffsetHigh = (at >> 32) as u32;
        let (h, len) = (f.as_raw_handle(), s.len.min(1 << 30) as u32);
        let r = if into_file { WriteFile(h, s.at, len, &mut n, &mut o) } else { ReadFile(h, s.at, len, &mut n, &mut o) };
        if r != 0 { return Ok(n as usize) }
        let e = Error::last_os_error();
        if !into_file && e.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) { Ok(0) } else { Err(e) }
    }
    fn control<T>(f: &File, what: u32, with: Option<&T>) -> Result<()> {
        let (p, len) = with.map_or((std::ptr::null(), 0), |w| (w as *const T as *const c_void, size_of::<T>() as u32));
        // SAFETY: the system only reads `with`.
        let r = unsafe { DeviceIoControl(f.as_raw_handle(), what, p, len, std::ptr::null_mut(), 0, &mut 0, std::ptr::null_mut()) };
        if r == 0 { Err(Error::last_os_error()) } else { Ok(()) }
    }
    impl Place for File {
        fn len(&self) -> Result<u64> { Ok(self.metadata()?.len()) }
        unsafe fn transfer(&self, mut offset: u64, pieces: &[Slice], into_file: bool) -> Result<usize> {
            // The guest's pages are often next to each other.
            let mut v: Vec<Slice> = Vec::with_capacity(pieces.len());
            for p in pieces.iter().filter(|p| p.len > 0) {
                match v.last_mut() { Some(l) if l.at.wrapping_add(l.len) == p.at => l.len += p.len, _ => v.push(*p) }
            }
            if v.len() > CALLS {
                return SPACE.with_borrow_mut(|b| {
                    b.resize(BUFFER, 0);
                    let most = v.iter().map(|p| p.len).sum::<usize>().min(BUFFER);
                    let own = Slice { at: b.as_mut_ptr(), len: most };
                    if into_file { copy(own, &v, true); return one(self, offset, own, true) }
                    let n = one(self, offset, own, false)?;
                    copy(Slice { len: n, ..own }, &v, false);
                    Ok(n)
                })
            }
            let mut done = 0;
            for p in v {
                match one(self, offset, p, into_file) {
                    Ok(n) => { done += n; offset += n as u64; if n < p.len { break } }
                    // What was moved until here counts. The next call says what is wrong.
                    Err(_) if done > 0 => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(done)
        }
        fn zero(&self, at: u64, len: u64) -> Result<()> {
            // Without the first one there would be zeros on the disk instead of a hole. Not every file system can do that.
            let _ = control::<()>(self, FSCTL_SET_SPARSE, None);
            control(self, FSCTL_SET_ZERO_DATA, Some(&FILE_ZERO_DATA_INFORMATION { FileOffset: at as i64, BeyondFinalZero: (at + len) as i64 }))
        }
        fn flush(&self) -> Result<()> { self.sync_data() }
    }
    /// Between `own` and as many of the pieces as it is long.
    unsafe fn copy(mut own: Slice, pieces: &[Slice], into_own: bool) {
        for p in pieces {
            let n = p.len.min(own.len);
            if into_own { std::ptr::copy_nonoverlapping(p.at, own.at, n) } else { std::ptr::copy_nonoverlapping(own.at, p.at, n) }
            own = Slice { at: own.at.add(n), len: own.len - n };
        }
    }
    pub fn scratch(dir: &Path) -> Result<File> { Ok(unnamed(dir)?.0) }
    /// Also whether it can have holes. On exFAT, for example, no file can.
    fn unnamed(dir: &Path) -> Result<(File, bool)> {
        let mut name = [0; 8];
        crate::random::fill(&mut name)?;
        let f = File::options().read(true).write(true).create_new(true).attributes(FILE_ATTRIBUTE_TEMPORARY).custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(dir.join(format!("sphyrna-{:016x}.tmp", u64::from_le_bytes(name))))?;
        let holes = control::<()>(&f, FSCTL_SET_SPARSE, None).is_ok();
        Ok((f, holes))
    }
    /// The changes are in a file of their own, which needs only as much room as they do if it can have holes. So rather one elsewhere than one without.
    pub fn temporary(f: File, path: &Path) -> Result<Box<dyn Place>> {
        let changes = match unnamed(folder(path)) {
            Ok((f, true)) => f,
            beside => match unnamed(&std::env::temp_dir()) { Ok((f, true)) => f, other => beside.or(other)?.0 },
        };
        Ok(Box::new(Overlay::new(f, changes)?))
    }
}
use system::temporary;
/// An empty file in this directory which nobody else finds, and which is gone when it is closed.
pub use system::scratch;
/// Where the file is.
fn folder(path: &Path) -> &Path { path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")) }

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of its own, with a disk in it: bytes that count up to 250. Both go away with this.
    struct Folder(std::path::PathBuf);
    impl Folder {
        fn new(name: &str, size: usize) -> Folder {
            let d = std::env::temp_dir().join(format!("sphyrna {name} é {}", std::process::id()));
            std::fs::create_dir(&d).unwrap();
            std::fs::write(d.join("disk"), content(size)).unwrap();
            Folder(d)
        }
        fn open(&self, a: Access) -> Image { Image::open(&self.0.join("disk"), a).unwrap() }
        fn read(&self) -> Vec<u8> { std::fs::read(self.0.join("disk")).unwrap() }
    }
    impl Drop for Folder { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    fn content(size: usize) -> Vec<u8> { (0..size).map(|k| (k % 251) as u8).collect() }
    /// `n` pieces of `b` with a gap of `gap` bytes after each.
    fn pieces(b: &mut [u8], n: usize, gap: usize) -> Vec<Slice> {
        let len = b.len() / n;
        b.chunks_exact_mut(len).map(|c| Slice { at: c.as_mut_ptr(), len: len - gap }).collect()
    }
    fn bytes(v: &[Slice], n: usize) -> Vec<u8> {
        // SAFETY: only for pieces that exist still.
        v.iter().flat_map(|p| (0..p.len).map(|k| unsafe { p.at.add(k).read() })).take(n).collect()
    }
    /// All of it, in as many calls as it takes.
    fn move_all(i: &Image, mut at: u64, v: &[Slice], into_file: bool) -> usize {
        let (mut v, mut done) = (v.to_vec(), 0);
        loop {
            // SAFETY: as in `bytes`.
            let mut n = unsafe { i.transfer(at, &v, into_file).unwrap() };
            if n == 0 { return done }
            (at, done) = (at + n as u64, done + n);
            v.retain_mut(|p| { let k = n.min(p.len); n -= k; *p = Slice { at: p.at.wrapping_add(k), len: p.len - k }; p.len > 0 });
        }
    }

    #[test]
    fn many_pieces_and_few() {
        const SIZE: usize = 3 << 20;
        let f = Folder::new("pieces", SIZE);
        let i = f.open(Access::Write);
        assert_eq!(i.len().unwrap(), SIZE as u64);
        // Next to each other, apart, and more of them than any buffer has room for.
        for (n, gap, size) in [(1, 0, 4096), (4, 0, 4096), (3, 5, 4096), (200, 0, 1 << 20), (200, 96, 1 << 20), (256, 512, 5 << 20)] {
            let mut b = vec![0; size];
            let v = pieces(&mut b, n, gap);
            let all: usize = v.iter().map(|p| p.len).sum();
            let there = all.min(SIZE - 1000);
            assert_eq!(move_all(&i, 1000, &v, false), there, "{n} {gap}");
            assert!(bytes(&v, there) == content(SIZE)[1000..1000 + there], "{n} {gap}");
        }
        for (n, gap) in [(3, 5), (100, 7)] {
            let mut b = vec![n as u8; 1 << 20];
            let v = pieces(&mut b, n, gap);
            let all = v.iter().map(|p| p.len).sum();
            assert_eq!(move_all(&i, 77, &v, true), all);
            let now = f.read();
            assert!(now[..77] == content(77) && now[77..77 + all].iter().all(|b| *b == n as u8) && now[77 + all..] == content(SIZE)[77 + all..]);
            i.write_all_at(&content(SIZE), 0).unwrap();
        }
    }
    #[test]
    fn the_end() {
        let f = Folder::new("end", 1000);
        let i = f.open(Access::Read);
        let mut b = [0; 100];
        // SAFETY: the piece is in `b`.
        let mut get = |at, n| unsafe { i.transfer(at, &[Slice { at: b.as_mut_ptr(), len: n }], false).unwrap() };
        assert_eq!((get(950, 100), get(1000, 100), get(5000, 100), get(0, 0)), (50, 0, 0, 0));
        assert_eq!(i.read_exact_at(&mut b, 950).unwrap_err().kind(), ErrorKind::UnexpectedEof);
        assert!(i.write_all_at(&b, 0).is_err() && f.read() == content(1000));
    }
    #[test]
    fn zeros() {
        let f = Folder::new("zeros", 1 << 20);
        let i = f.open(Access::Write);
        i.zero(1000, 300_000).unwrap();
        i.flush().unwrap();
        let (b, c) = (f.read(), content(1 << 20));
        assert!(b.len() == c.len() && b[..1000] == c[..1000] && b[1000..301_000].iter().all(|b| *b == 0) && b[301_000..] == c[301_000..]);
    }
    #[test]
    fn a_temporary_one_leaves_nothing() {
        let f = Folder::new("temporary", 8192);
        let i = f.open(Access::Temporary);
        i.write_all_at(&[9; 1024], 512).unwrap();
        let mut b = [0; 2048];
        i.read_exact_at(&mut b, 0).unwrap();
        assert!(b[..512] == content(512) && b[512..1536] == [9; 1024] && b[1536..] == content(2048)[1536..]);
        drop(i);
        assert!(f.read() == content(8192));
        assert_eq!(std::fs::read_dir(&f.0).unwrap().count(), 1);
    }
    /// On exFAT a file cannot have holes, and would need the room of the whole disk for the first change. `SPHYRNA_NO_HOLES` is a folder on such a disk.
    #[cfg(windows)]
    #[test]
    fn changes_go_where_holes_can_be() {
        let Some(d) = std::env::var_os("SPHYRNA_NO_HOLES") else { eprintln!("not tested: there is no SPHYRNA_NO_HOLES"); return };
        let d = std::path::Path::new(&d).join(format!("sphyrna {}", std::process::id()));
        std::fs::create_dir(&d).unwrap();
        let f = Folder(d);
        std::fs::write(f.0.join("disk"), content(8192)).unwrap();
        let i = f.open(Access::Temporary);
        i.write_all_at(&[9; 512], 512).unwrap();
        let mut b = [0; 1024];
        i.read_exact_at(&mut b, 0).unwrap();
        assert!(b[..512] == content(512) && b[512..] == [9; 512]);
        assert_eq!(std::fs::read_dir(&f.0).unwrap().count(), 1, "the changes are beside the disk");
    }
}
