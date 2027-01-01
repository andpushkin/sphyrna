//! The EFI system partition of a disk image: where it is, and the files in it (FAT, only to read).
use std::collections::HashSet;
use std::fs::File;
use std::io::{Error, Result};
use std::os::unix::fs::FileExt;
use std::sync::Arc;

pub const SECTOR: u64 = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part { pub number: u32, pub start: u64, pub sectors: u64, pub id: [u8; 16], pub gpt: bool }

fn word(b: &[u8], at: usize) -> u64 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as u64 }
fn half(b: &[u8], at: usize) -> u64 { u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) as u64 }
fn long(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }
fn bad(s: &str) -> Error { Error::other(s.to_string()) }

/// C12A7328-F81F-11D2-BA4B-00A0C93EC93B
const SYSTEM: [u8; 16] = [0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b];

/// Where a disk with this many sectors can have a boot loader: in its EFI system partitions. Some CDs do not call theirs so, then it is
/// any partition, as for other firmware. Without partitions it is what a CD's own catalog says.
pub fn parts(f: &File, sectors: u64) -> Vec<Part> {
    let all = partitions(f, sectors);
    let system: Vec<Part> = all.iter().filter(|p| p.1).map(|p| p.0.clone()).collect();
    if !system.is_empty() { system } else if !all.is_empty() { all.into_iter().map(|p| p.0).collect() } else { catalog(f, sectors) }
}

/// The boot images for UEFI of a CD (El Torito).
fn catalog(f: &File, sectors: u64) -> Vec<Part> {
    const BLOCK: u64 = 2048;
    let mut b = [0u8; BLOCK as usize];
    let found = (16..32).any(|k| f.read_exact_at(&mut b, k * BLOCK).is_ok() && b[0] == 0 && &b[1..6] == b"CD001" && b[7..].starts_with(b"EL TORITO SPECIFICATION"));
    let at = word(&b, 71) * BLOCK;
    if !found || f.read_exact_at(&mut b, at).is_err() { return vec![] }
    // The first entry says for whom the second one is. After that, sections have a head that says the same about their entries.
    let (mut kind, mut parts) = (b[1], vec![]);
    for e in b.chunks(32).skip(1) {
        if matches!(e[0], 0x90 | 0x91) { kind = e[1]; continue }
        if e[0] != 0x88 || kind != 0xef { continue }
        let start = word(e, 8) * (BLOCK / SECTOR);
        // Old programs write 0 or 1 if it is too large for the field.
        let Some(rest) = sectors.checked_sub(start).filter(|r| start > 0 && *r > 0) else { continue };
        let n = match half(e, 6) { 0 | 1 => rest, n => n.min(rest) };
        parts.push(Part { number: parts.len() as u32 + 1, start, sectors: n, id: [0; 16], gpt: false })
    }
    parts
}

/// All partitions, and whether they are EFI system partitions.
fn partitions(f: &File, sectors: u64) -> Vec<(Part, bool)> {
    let inside = |p: &Part| p.start > 0 && p.sectors > 0 && p.start.checked_add(p.sectors).is_some_and(|e| e <= sectors);
    let mut b = [0u8; 1024];
    if f.read_exact_at(&mut b, 0).is_err() { return vec![] }
    if &b[512..520] == b"EFI PART" {
        let (at, count, size) = (long(&b, 512 + 72), word(&b, 512 + 80).min(1024), word(&b, 512 + 84));
        if !(128..=4096).contains(&size) { return vec![] }
        let mut e = vec![0u8; size as usize];
        return (0..count).filter_map(|k| {
            f.read_exact_at(&mut e, at.checked_mul(SECTOR)?.checked_add(k * size)?).ok()?;
            let (first, last) = (long(&e, 32), long(&e, 40));
            let p = Part { number: k as u32 + 1, start: first, sectors: last.checked_sub(first)?.checked_add(1)?, id: e[16..32].try_into().unwrap(), gpt: true };
            inside(&p).then(|| (p, e[..16] == SYSTEM))
        }).collect()
    }
    if b[510..512] != [0x55, 0xaa] { return vec![] }
    let mut id = [0; 16];
    id[..4].copy_from_slice(&b[440..444]);
    (0..4).map(|k| (k, &b[446 + 16 * k..462 + 16 * k]))
        .map(|(k, e)| (Part { number: k as u32 + 1, start: word(e, 8), sectors: word(e, 12), id, gpt: false }, e[4] == 0xef)).filter(|p| inside(&p.0)).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry { pub name: String, pub directory: bool, pub size: u64, cluster: u32 }

pub struct Fat {
    file: Arc<File>,
    /// Bytes of a cluster, and where the table, the first cluster and the root are in the file.
    cluster: u64,
    data: u64,
    root: (u64, u64),
    first: u32,
    table: Vec<u8>,
    bits: u32,
}
impl Fat {
    pub fn open(file: Arc<File>, p: &Part) -> Result<Fat> {
        let start = p.start * SECTOR;
        let mut b = [0u8; 512];
        file.read_exact_at(&mut b, start)?;
        let (sector, per, reserved, tables) = (half(&b, 11), b[13] as u64, half(&b, 14), b[16] as u64);
        let roots = (half(&b, 17) * 32).next_multiple_of(sector.max(1));
        let size = if half(&b, 22) != 0 { half(&b, 22) } else { word(&b, 36) } * sector;
        let all = if half(&b, 19) != 0 { half(&b, 19) } else { word(&b, 32) } * sector;
        if b[510..512] != [0x55, 0xaa] || ![512, 1024, 2048, 4096].contains(&sector) || !per.is_power_of_two() || tables == 0 || size > 64 << 20 || all > p.sectors * SECTOR {
            return Err(bad("the EFI system partition has no FAT file system"))
        }
        let table_at = reserved * sector;
        let root = table_at + tables * size;
        let data = root + roots;
        let clusters = all.checked_sub(data).ok_or_else(|| bad("the EFI system partition is damaged"))? / (per * sector);
        let bits = match clusters { ..4085 => 12, ..65525 => 16, _ => 32 };
        let mut table = vec![0; size as usize];
        file.read_exact_at(&mut table, start + table_at)?;
        Ok(Fat { file, cluster: per * sector, data: start + data, root: (start + root, roots), first: if bits == 32 { word(&b, 44) as u32 } else { 0 }, table, bits })
    }
    fn next(&self, c: u32) -> Option<u32> {
        let at = c as usize * self.bits as usize / 8;
        let b = self.table.get(at..at + if self.bits == 32 { 4 } else { 2 })?;
        let n = match self.bits {
            12 => half(b, 0) as u32 >> (4 * (c & 1)) & 0xfff,
            16 => half(b, 0) as u32,
            _ => word(b, 0) as u32 & 0xfff_ffff,
        };
        // Free, damaged and last clusters have numbers of their own.
        (n >= 2 && n < (0xfff_fff7 & ((1u64 << self.bits) - 1) as u32)).then_some(n)
    }
    /// Where `size` bytes of a file are in the image: offsets and lengths.
    fn pieces(&self, first: u32, mut size: u64) -> Vec<(u64, u64)> {
        let (mut v, mut c, mut seen): (Vec<(u64, u64)>, _, _) = (vec![], Some(first).filter(|c| *c >= 2), 0);
        while let Some(k) = c {
            // A chain that is longer than the table goes in circles.
            if size == 0 || seen > self.table.len() { break }
            let (at, n) = (self.data + (k as u64 - 2) * self.cluster, size.min(self.cluster));
            match v.last_mut() { Some(l) if l.0 + l.1 == at => l.1 += n, _ => v.push((at, n)) }
            size -= n;
            seen += 1;
            c = self.next(k);
        }
        v
    }
    pub fn root(&self) -> Entry { Entry { name: String::new(), directory: true, size: 0, cluster: self.first } }
    pub fn list(&self, d: &Entry) -> Result<Vec<Entry>> {
        let places = if d.cluster == 0 { vec![self.root] } else { self.pieces(d.cluster, 4 << 20) };
        let mut b = vec![];
        for (at, n) in places { let from = b.len(); b.resize(from + n as usize, 0); self.file.read_exact_at(&mut b[from..], at)? }
        let (mut all, mut long) = (vec![], vec![]);
        for e in b.chunks_exact(32).take_while(|e| e[0] != 0) {
            if e[0] == 0xe5 { long.clear(); continue }
            if e[11] == 0xf {
                // A long name comes before its file, and the last part of it first.
                let part = [&e[1..11], &e[14..26], &e[28..32]].concat();
                long.splice(0..0, part.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0));
                continue
            }
            let name = std::mem::take(&mut long);
            if e[11] & 8 != 0 { continue }
            let text = |b: &[u8]| String::from_utf8_lossy(b).trim_end().to_string();
            let (stem, kind) = (text(&e[..8]), text(&e[8..11]));
            let name = if !name.is_empty() { String::from_utf16_lossy(&name) } else if kind.is_empty() { stem } else { format!("{stem}.{kind}") };
            all.push(Entry { name, directory: e[11] & 16 != 0, size: word(e, 28), cluster: ((half(e, 20) << 16 | half(e, 26)) & if self.bits == 32 { u64::MAX } else { 0xffff }) as u32 })
        }
        Ok(all)
    }
    /// A file by its path from `from`, with `\` between names. Large and small letters are the same.
    pub fn find(&self, from: &[Entry], path: &str) -> Option<Vec<Entry>> {
        let mut at = if path.starts_with(['\\', '/']) || from.is_empty() { vec![self.root()] } else { from.to_vec() };
        for n in path.split(['\\', '/']).filter(|n| !n.is_empty() && *n != ".") {
            if n == ".." { if at.len() > 1 { at.pop(); } continue }
            let d = at.last().filter(|d| d.directory)?;
            at.push(self.list(d).ok()?.into_iter().find(|e| e.name.to_lowercase() == n.to_lowercase())?)
        }
        Some(at)
    }
    /// Where `len` bytes from `at` on are in the image.
    pub fn places(&self, e: &Entry, mut at: u64, len: u64) -> Vec<(u64, u64)> {
        let mut left = len.min(e.size.saturating_sub(at));
        self.pieces(e.cluster, e.size).into_iter().filter_map(|(o, n)| {
            let skip = at.min(n);
            at -= skip;
            let take = (n - skip).min(left);
            left -= take;
            (take > 0).then_some((o + skip, take))
        }).collect()
    }
    pub fn file(&self) -> &File { &self.file }
    /// The whole name of each boot loader for this kind of processor that an operating system has installed.
    pub fn installed(&self, kind: &str) -> Vec<String> {
        let list = |p: &str| self.find(&[], p).and_then(|e| self.list(e.last()?).ok()).unwrap_or_default();
        let mut seen = HashSet::new();
        list("\\EFI").into_iter().filter(|d| d.directory && !d.name.starts_with('.') && !d.name.eq_ignore_ascii_case("boot")).flat_map(|d| {
            let there = list(&format!("\\EFI\\{}", d.name));
            ["shim", "grub", "systemd-boot"].into_iter().map(|n| format!("{n}{kind}.efi")).find(|n| there.iter().any(|e| e.name.eq_ignore_ascii_case(n))).map(|n| format!("\\EFI\\{}\\{n}", d.name))
        }).filter(|n| seen.insert(n.clone())).collect()
    }
}
