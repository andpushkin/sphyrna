//! A disk whose changes are kept beside it, and forgotten in the end.
use crate::disk::Place;
use crate::Slice;
use std::fs::File;
use std::io::{ErrorKind, Result};
use std::ops::Range;
use std::sync::Mutex;

const SECTOR: u64 = 512;

/// Two files of the same size. Each sector is in `changes` if its bit is set, and otherwise in `base`.
pub(crate) struct Overlay { base: File, changes: File, sectors: u64, changed: Mutex<Vec<u64>> }
// Linux can copy a file without its data, and needs this only for the tests.
#[cfg_attr(all(unix, not(test)), allow(dead_code))]
impl Overlay {
    /// `changes` is empty.
    pub fn new(base: File, changes: File) -> Result<Overlay> {
        let len = base.metadata()?.len();
        changes.set_len(len)?;
        let sectors = len / SECTOR;
        Ok(Overlay { base, changes, sectors, changed: Mutex::new(vec![0; sectors.div_ceil(64) as usize]) })
    }
}
impl Overlay {
    /// The sectors of a change, which has to be whole ones of this disk.
    fn whole(&self, at: u64, len: u64) -> Result<Range<u64>> {
        let end = at.checked_add(len).filter(|e| at % SECTOR == 0 && e % SECTOR == 0 && e / SECTOR <= self.sectors).ok_or(ErrorKind::InvalidInput)?;
        Ok(at / SECTOR..end / SECTOR)
    }
    fn mark(&self, sectors: Range<u64>) {
        let mut c = self.changed.lock().unwrap();
        for s in sectors { c[s as usize / 64] |= 1 << (s % 64) }
    }
    /// Whether the sector at this place has changed, and how many bytes from there on, up to `len`, are in the same file.
    fn run(&self, at: u64, len: u64) -> (bool, u64) {
        let c = self.changed.lock().unwrap();
        let word = |s: u64| c.get((s / 64) as usize).copied().unwrap_or(0);
        let (mut s, end) = (at / SECTOR, at.saturating_add(len));
        let changed = word(s) >> (s % 64) & 1 != 0;
        while s < end.div_ceil(SECTOR) {
            // Up to the next bit that is not the same, or the next word.
            let same = (if changed { !word(s) } else { word(s) } >> (s % 64)).trailing_zeros() as u64;
            let n = same.min(64 - s % 64);
            s += n;
            if s % 64 != 0 || n == 0 { break }
        }
        (changed, s.saturating_mul(SECTOR).min(end) - at)
    }
}
impl Place for Overlay {
    fn len(&self) -> Result<u64> { self.base.metadata().map(|m| m.len()) }
    unsafe fn transfer(&self, offset: u64, pieces: &[Slice], into_file: bool) -> Result<usize> {
        let total = pieces.iter().map(|p| p.len as u64).sum();
        if !into_file {
            // Never from both files in one call.
            let (changed, n) = self.run(offset, total);
            return if changed { &self.changes } else { &self.base }.transfer(offset, &first(pieces, n as usize), false);
        }
        let sectors = self.whole(offset, total)?;
        // To the end, as half a sector could not be marked.
        let mut done = 0;
        while done < total as usize {
            match self.changes.transfer(offset + done as u64, &after(pieces, done), true)? { 0 => return Err(ErrorKind::WriteZero.into()), n => done += n }
        }
        self.mark(sectors);
        Ok(done)
    }
    fn zero(&self, at: u64, len: u64) -> Result<()> {
        let sectors = self.whole(at, len)?;
        self.changes.zero(at, len)?;
        self.mark(sectors);
        Ok(())
    }
    /// Nobody needs the changes later.
    fn flush(&self) -> Result<()> { Ok(()) }
}
/// The first `n` bytes of these pieces.
fn first(pieces: &[Slice], mut n: usize) -> Vec<Slice> {
    pieces.iter().map(|p| { let len = p.len.min(n); n -= len; Slice { at: p.at, len } }).filter(|p| p.len > 0).collect()
}
/// What comes after the first `n` bytes.
fn after(pieces: &[Slice], mut n: usize) -> Vec<Slice> {
    pieces.iter().map(|p| { let k = p.len.min(n); n -= k; Slice { at: p.at.wrapping_add(k), len: p.len - k } }).filter(|p| p.len > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Two files that go away with this: eight sectors, each of them full of its number and 1, and the changes.
    struct Files(PathBuf, PathBuf);
    impl Files {
        fn new(name: &str) -> Files {
            let p = |what| std::env::temp_dir().join(format!("sphyrna-{what}-{name}-{}", std::process::id()));
            std::fs::write(p("base"), before()).unwrap();
            Files(p("base"), p("changes"))
        }
        fn overlay(&self) -> Overlay {
            let changes = File::options().read(true).write(true).create(true).truncate(true).open(&self.1).unwrap();
            Overlay::new(File::open(&self.0).unwrap(), changes).unwrap()
        }
    }
    impl Drop for Files { fn drop(&mut self) { for p in [&self.0, &self.1] { let _ = std::fs::remove_file(p); } } }
    fn before() -> Vec<u8> { (0..8 * 512).map(|k| (k / 512) as u8 + 1).collect() }
    /// The first byte of each sector, after a look whether the others are the same.
    fn firsts(o: &Overlay) -> Vec<u8> {
        let mut b = [0; 8 * 512];
        o.read_exact_at(&mut b, 0).unwrap();
        b.chunks(512).map(|s| { assert!(s.iter().all(|b| *b == s[0])); s[0] }).collect()
    }

    #[test]
    fn changes_hide_the_original() {
        let f = Files::new("hide");
        let o = f.overlay();
        assert_eq!(firsts(&o), [1, 2, 3, 4, 5, 6, 7, 8]);
        o.write_all_at(&[9; 1024], 2 * 512).unwrap();
        assert_eq!(firsts(&o), [1, 2, 9, 9, 5, 6, 7, 8]);
        // Any place and length can be read, as the firmware does.
        let mut b = [0; 4];
        o.read_exact_at(&mut b, 4 * 512 - 2).unwrap();
        assert_eq!(b, [9, 9, 5, 5]);
        assert_eq!(std::fs::read(&f.0).unwrap(), before());
    }
    #[test]
    fn zeros_hide_it_too() {
        let f = Files::new("zeros");
        let o = f.overlay();
        o.write_all_at(&[9; 512], 512).unwrap();
        o.zero(512, 1024).unwrap();
        assert_eq!(firsts(&o), [1, 0, 0, 4, 5, 6, 7, 8]);
        assert_eq!(std::fs::read(&f.0).unwrap(), before());
    }
    /// As the guest asks: several pieces at once, which do not end where sectors do.
    #[test]
    fn pieces() {
        let f = Files::new("pieces");
        let o = f.overlay();
        let mut b = [[7u8; 300], [7; 300], [7; 300], [7; 300]];
        let p = b.as_mut_ptr() as *mut u8;
        let piece = |at: usize, len| Slice { at: p.wrapping_add(at), len };
        // SAFETY: all pieces are in `b`.
        unsafe {
            assert_eq!(o.transfer(512, &[piece(0, 100), piece(300, 300), piece(600, 112)], true).unwrap(), 512);
            assert_eq!(firsts(&o), [1, 7, 3, 4, 5, 6, 7, 8]);
            // It stops where the other file begins.
            assert_eq!(o.transfer(0, &[piece(0, 300), piece(0, 0), piece(300, 900)], false).unwrap(), 512);
        }
        assert_eq!((b[0], b[1][211], b[1][212]), ([1; 300], 1, 7));
    }
    #[test]
    fn runs() {
        let f = Files::new("runs");
        let o = f.overlay();
        *o.changed.lock().unwrap() = vec![0; 4];
        o.mark(60..130);
        o.mark(191..192);
        for (at, same, end) in [(0, false, 60), (59, false, 60), (60, true, 130), (64, true, 130), (129, true, 130), (130, false, 191), (191, true, 192), (192, false, 256)] {
            assert_eq!(o.run(at * 512 + 5, (256 - at) * 512 - 5), (same, (end - at) * 512 - 5), "{at}");
            assert_eq!(o.run(at * 512, 100), (same, 100), "{at}");
        }
    }
    #[test]
    fn only_whole_sectors() {
        let f = Files::new("whole");
        let o = f.overlay();
        for (at, n) in [(0, 100), (7, 512), (8 * 512, 512), (u64::MAX - 511, 512)] { assert_eq!(o.write_all_at(&vec![1; n], at).unwrap_err().kind(), ErrorKind::InvalidInput, "{at}"); }
        for (at, n) in [(0, 100), (7, 512), (7 * 512, 1024), (u64::MAX - 511, 512)] { assert_eq!(o.zero(at, n).unwrap_err().kind(), ErrorKind::InvalidInput, "{at}"); }
        assert_eq!(firsts(&o), [1, 2, 3, 4, 5, 6, 7, 8]);
    }
    #[test]
    fn beyond_the_end() {
        let f = Files::new("end");
        let mut b = [0; 1024];
        assert_eq!(f.overlay().read_exact_at(&mut b, 7 * 512).unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
}
