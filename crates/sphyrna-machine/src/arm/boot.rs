//! Puts a Linux kernel into memory as a boot loader would: Documentation/arch/arm64/booting.rst.
use sphyrna_mem::Ram;
use std::borrow::Cow;
use std::fs::File;
use std::io::{Error, Read, Result, Seek};

/// The processor starts at `pc`, with the address of the machine's description in x0.
pub struct Start { pub pc: u64, pub x0: u64 }

const TREE: u64 = 0x10_0000;
const KERNEL: u64 = super::FIRST;

fn bad(s: &str) -> Error { Error::other(s.to_string()) }

fn unpack(b: &[u8]) -> Result<Vec<u8>> {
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

/// The kernel as it is in memory, if the file has one for arm64: plain, packed with gzip, or packed inside of an EFI program.
fn image(b: &[u8]) -> Result<Option<Cow<'_, [u8]>>> {
    if is_image(b) { return Ok(Some(b.into())) }
    if b.starts_with(&[0x1f, 0x8b]) { let v = unpack(b)?; return Ok(is_image(&v).then_some(v.into())) }
    if b.len() > 64 && b.starts_with(b"MZ") && &b[4..8] == b"zimg" {
        let kind = String::from_utf8_lossy(&b[24..56]);
        let kind = kind.trim_end_matches('\0');
        if kind != "gzip" { return Err(bad(&format!("the kernel is packed with {kind}; only gzip is known here"))) }
        let part = b.get(word(b, 8)..).and_then(|p| p.get(..word(b, 12))).ok_or_else(|| bad("the file is shorter than it says"))?;
        let v = unpack(part)?;
        return Ok(is_image(&v).then_some(v.into()))
    }
    Ok(None)
}
/// Whether a file has a kernel for arm64.
pub fn is_kernel(mut f: &File) -> bool {
    let mut b = [0u8; 64];
    let n = f.read(&mut b).unwrap_or(0);
    let _ = f.rewind();
    // One for x86 is never packed as a whole.
    n == 64 && (&b[56..60] == b"ARM\x64" || b.starts_with(&[0x1f, 0x8b]) || b.starts_with(b"MZ") && &b[4..8] == b"zimg")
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
    if end > ram.size() { return Err(bad("not enough memory for this kernel")) }
    ram.write_bytes(at, &b);
    let mut place = None;
    if let Some(mut f) = initrd {
        let mut b = vec![];
        f.read_to_end(&mut b)?;
        let to = ram.size().checked_sub(b.len() as u64).map(|a| a & !0xfff).filter(|a| *a > end).ok_or_else(|| bad("not enough memory for the initrd"))?;
        ram.write_bytes(to, &b);
        place = Some((to, to + b.len() as u64));
    }
    let tree = describe(place);
    if tree.len() as u64 > KERNEL - TREE { return Err(bad("the kernel's command line is too long")) }
    ram.write_bytes(TREE, &tree);
    Ok(Start { pc: at, x0: TREE })
}
