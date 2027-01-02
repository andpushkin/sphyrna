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

impl Place for File {
    fn len(&self) -> Result<u64> { Ok(self.metadata()?.len()) }
    unsafe fn transfer(&self, offset: u64, pieces: &[Slice], into_file: bool) -> Result<usize> {
        use std::os::fd::AsRawFd;
        // A `Slice` is the same as an `iovec`.
        let (fd, p, n) = (self.as_raw_fd(), pieces.as_ptr() as *const libc::iovec, pieces.len() as i32);
        let r = if into_file { libc::pwritev(fd, p, n, offset as i64) } else { libc::preadv(fd, p, n, offset as i64) };
        if r < 0 { Err(Error::last_os_error()) } else { Ok(r as usize) }
    }
    fn zero(&self, at: u64, len: u64) -> Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: a plain system call. It leaves a hole, which reads as zeros.
        let r = unsafe { libc::fallocate(self.as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, at as i64, len as i64) };
        if r < 0 { Err(Error::last_os_error()) } else { Ok(()) }
    }
    fn flush(&self) -> Result<()> { self.sync_data() }
}

/// A copy that shares its data with the original until one of them changes, and has no name.
fn temporary(f: File, path: &Path) -> Result<Box<dyn Place>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let t = File::options().read(true).write(true).custom_flags(libc::O_TMPFILE).open(dir)?;
    const FICLONE: u64 = 0x4004_9409;
    // SAFETY: both are open files.
    if unsafe { libc::ioctl(t.as_raw_fd(), FICLONE as _, f.as_raw_fd()) } != 0 {
        // The file system cannot share. The kernel copies, and leaves holes out.
        std::io::copy(&mut &f, &mut &t)?;
    }
    Ok(Box::new(t))
}
