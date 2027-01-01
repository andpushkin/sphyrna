//! Puts a Linux kernel into memory as a boot loader would: Documentation/arch/arm64/booting.rst.
use sphyrna_mem::Ram;
use std::borrow::Cow;
use std::fs::File;
use std::io::{Error, Read, Result, Seek};

/// The processor starts at `pc`, with the address of the machine's description in x0.
pub struct Start { pub pc: u64, pub x0: u64 }

pub const TREE: u64 = 0x10_0000;
const KERNEL: u64 = super::FIRST;

fn bad(s: &str) -> Error { Error::other(s.to_string()) }

fn gzip(b: &[u8]) -> Result<Vec<u8>> {
    if b.len() < 18 || b[..3] != [0x1f, 0x8b, 8] { return Err(bad("this is not a gzip file")) }
    let flags = b[3];
    let mut at = 10;
    if flags & 4 != 0 { at += 2 + u16::from_le_bytes([b[at], b[at + 1]]) as usize }
    for f in [8, 16] { if flags & f != 0 { at += b[at.min(b.len())..].iter().position(|c| *c == 0).ok_or_else(|| bad("the file is damaged"))? + 1 } }
    if flags & 2 != 0 { at += 2 }
    miniz_oxide::inflate::decompress_to_vec(b.get(at..).unwrap_or(&[])).map_err(|e| bad(&format!("the kernel cannot be unpacked: {e}")))
}
fn word(b: &[u8], at: usize) -> usize { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize }
fn is_image(b: &[u8]) -> bool { b.len() > 64 && &b[56..60] == b"ARM\x64" }

fn unpack(kind: &[u8], b: &[u8]) -> Result<Vec<u8>> {
    match kind {
        b"gzip" => gzip(b),
        b"zstd" => {
            let mut v = vec![];
            ruzstd::decoding::StreamingDecoder::new(b).map_err(|e| e.to_string()).and_then(|mut d| d.read_to_end(&mut v).map_err(|e| e.to_string()))
                .map_err(|e| bad(&format!("the kernel cannot be unpacked: {e}")))?;
            Ok(v)
        }
        _ => Err(bad(&format!("the kernel is packed with {}; only gzip and zstd are known here", String::from_utf8_lossy(kind)))),
    }
}
/// The part of an EFI program that has this name. Ubuntu wraps its kernels in one that chooses a device tree.
fn section<'a>(b: &'a [u8], name: &[u8; 8]) -> Option<&'a [u8]> {
    let half = |at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().unwrap()) as usize);
    let pe = word(b.get(60..64)?, 0);
    let first = pe + 24 + half(pe + 20)?;
    let head = (0..half(pe + 6)?).map_while(|n| b.get(first + 40 * n..first + 40 * n + 40)).find(|h| &h[..8] == name)?;
    let part = b.get(word(head, 20)..)?;
    part.get(..word(head, 16).min(word(head, 8)))
}

/// The kernel as it is in memory, if the file has one for arm64: plain, packed with gzip, or inside of an EFI program.
fn image(b: &[u8]) -> Result<Option<Cow<'_, [u8]>>> {
    if is_image(b) { return Ok(Some(b.into())) }
    if b.starts_with(&[0x1f, 0x8b]) { let v = gzip(b)?; return Ok(is_image(&v).then_some(v.into())) }
    if b.len() <= 64 || !b.starts_with(b"MZ") { return Ok(None) }
    if &b[4..8] == b"zimg" {
        let kind = &b[24..56];
        let kind = &kind[..kind.iter().position(|c| *c == 0).unwrap_or(kind.len())];
        let part = b.get(word(b, 8)..).and_then(|p| p.get(..word(b, 12))).ok_or_else(|| bad("the file is shorter than it says"))?;
        let v = unpack(kind, part)?;
        return Ok(is_image(&v).then_some(v.into()))
    }
    // What is inside is a kernel itself, not one more wrapper.
    match section(b, b".linux\0\0") {
        Some(b) if is_image(b) || b.starts_with(&[0x1f, 0x8b]) || b.len() > 64 && &b[4..8] == b"zimg" => image(b),
        _ => Ok(None),
    }
}
/// Whether a file has a kernel for arm64.
pub fn is_kernel(mut f: &File) -> bool {
    let mut b = vec![];
    let _ = f.take(4096).read_to_end(&mut b);
    let _ = f.rewind();
    if b.len() < 64 { return false }
    // One for x86 is never packed as a whole; as an EFI program it says that it is for x86.
    let arm = || b.get(word(&b, 60)..).is_some_and(|p| p.starts_with(b"PE\0\0\x64\xaa"));
    &b[56..60] == b"ARM\x64" || b.starts_with(&[0x1f, 0x8b]) || b.starts_with(b"MZ") && (&b[4..8] == b"zimg" || arm())
}

/// `describe` makes the device tree, for these bytes of an initrd.
pub fn linux(ram: &Ram, mut kernel: &File, initrd: Option<&File>, describe: impl FnOnce(Option<(u64, u64)>) -> Vec<u8>) -> Result<Start> {
    let mut b = vec![];
    kernel.read_to_end(&mut b)?;
    let b = image(&b)?.ok_or_else(|| bad("this is not a Linux kernel for arm64"))?;
    let quad = |at: usize| word(&b, at) as u64 | (word(&b, at + 4) as u64) << 32;
    if word(&b, 24) & 1 != 0 { return Err(bad("this kernel is big-endian")) }
    let at = KERNEL + quad(8);
    let end = at + quad(16).max(b.len() as u64);
    if end > ram.low() { return Err(bad("not enough memory for this kernel")) }
    ram.write_bytes(at, &b);
    let mut place = None;
    if let Some(mut f) = initrd {
        let mut b = vec![];
        f.read_to_end(&mut b)?;
        let to = ram.low().checked_sub(b.len() as u64).map(|a| a & !0xfff).filter(|a| *a > end).ok_or_else(|| bad("not enough memory for the initrd"))?;
        ram.write_bytes(to, &b);
        place = Some((to, to + b.len() as u64));
    }
    let tree = describe(place);
    if tree.len() as u64 > KERNEL - TREE { return Err(bad("the kernel's command line is too long")) }
    ram.write_bytes(TREE, &tree);
    Ok(Start { pc: at, x0: TREE })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Vec<u8> {
        let mut b: Vec<u8> = (0..200).collect();
        b[56..60].copy_from_slice(b"ARM\x64");
        b
    }
    /// One block that is not packed.
    fn zstd(b: &[u8]) -> Vec<u8> {
        let size = (b.len() as u32) << 3 | 1;
        [&[0x28, 0xb5, 0x2f, 0xfd, 0x20, b.len() as u8], &size.to_le_bytes()[..3], b].concat()
    }
    fn gz(b: &[u8]) -> Vec<u8> {
        [&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3][..], &miniz_oxide::deflate::compress_to_vec(b, 6), &[0; 8]].concat()
    }
    fn zimg(kind: &[u8], b: &[u8]) -> Vec<u8> {
        let mut h = vec![0; 80];
        h[..2].copy_from_slice(b"MZ");
        h[4..8].copy_from_slice(b"zimg");
        h[8..12].copy_from_slice(&80u32.to_le_bytes());
        h[12..16].copy_from_slice(&(b.len() as u32).to_le_bytes());
        h[24..24 + kind.len()].copy_from_slice(kind);
        // The size without packing follows, and is not a part of it.
        [&h, b, &[1, 2, 3, 4]].concat()
    }
    fn program(machine: u16, b: &[u8]) -> Vec<u8> {
        let mut h = vec![0; 512];
        h[..2].copy_from_slice(b"MZ");
        h[60] = 64;
        h[64..68].copy_from_slice(b"PE\0\0");
        h[68..70].copy_from_slice(&machine.to_le_bytes());
        h[70] = 2;
        h[84] = 16;
        for (n, name) in [b".text\0\0\0", b".linux\0\0"].into_iter().enumerate() {
            let at = 64 + 24 + 16 + 40 * n;
            h[at..at + 8].copy_from_slice(name);
            // What fills the last sector in the file does not belong to it.
            h[at + 8..at + 12].copy_from_slice(&(b.len() as u32).to_le_bytes());
            h[at + 16..at + 20].copy_from_slice(&(b.len() as u32 + 7).to_le_bytes());
            h[at + 20..at + 24].copy_from_slice(&512u32.to_le_bytes());
        }
        [&h, b, &[0; 7]].concat()
    }
    fn known(b: &[u8]) -> bool {
        use std::io::Write;
        let mut f = File::from(rustix::fs::memfd_create("kernel", rustix::fs::MemfdFlags::empty()).unwrap());
        f.write_all(b).unwrap();
        f.rewind().unwrap();
        let known = is_kernel(&f);
        assert_eq!(f.stream_position().unwrap(), 0);
        known
    }

    #[test]
    fn kernels_in_every_wrapper() {
        let k = plain();
        for b in [k.clone(), gz(&k), zimg(b"gzip", &gz(&k)), zimg(b"zstd", &zstd(&k)), program(0xaa64, &k), program(0xaa64, &zimg(b"zstd", &zstd(&k)))] {
            assert!(known(&b));
            assert_eq!(image(&b).unwrap().unwrap(), k);
        }
        assert!(!known(&program(0x8664, &k)));
        assert!(image(&zimg(b"lz4", &k)).unwrap_err().to_string().contains("lz4"));
    }

    #[test]
    fn damaged_kernels_are_refused() {
        let b = program(0xaa64, &zimg(b"zstd", &zstd(&plain())));
        for n in 0..b.len() - 11 { assert!(!matches!(image(&b[..n]), Ok(Some(_))), "{n} bytes") }
        // Every byte of the headers is wrong once: whatever comes of it, it does not panic.
        for n in 0..600 { for v in [0, 0x7f, 0xff] { let mut b = b.clone(); b[n] = v; let _ = image(&b); known(&b); } }
        // A wrapper in a wrapper is not looked into.
        assert!(image(&program(0xaa64, &b)).unwrap().is_none());
    }
}
