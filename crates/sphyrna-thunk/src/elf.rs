//! An x86-64 library for the guest, made in memory: nothing but names and marks.
use crate::*;

/// The library that the guest is about to open as `path`, if a native one can stand in for it.
pub fn library(path: &std::path::Path) -> Option<&'static [u8]> {
    let file = path.file_name()?.to_str()?;
    // Only where the system's libraries are. A program's own copy stays its own.
    let dir = path.parent()?.to_str()?;
    if !["/lib/x86_64-linux-gnu", "/usr/lib/x86_64-linux-gnu", "/lib64", "/usr/lib64"].contains(&dir) { return None }
    let l = LIBRARIES.iter().find(|l| l.files.contains(&file) && wanted(l.short))?;
    static MADE: Mutex<Vec<(&str, Option<&'static [u8]>)>> = Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap();
    if let Some((_, b)) = made.iter().find(|(s, _)| *s == l.files[0]) { return *b }
    let b = open(l.files).or_else(|| open(l.more)).map(|h| {
        let names: Vec<(&str, u32)> = lines(l.table).filter_map(|(n, _)| {
            let a = symbol(h, n);
            (a != 0).then(|| Some((n, register(n, a, signature(n)?))))?
        }).collect();
        if trace() { eprintln!("sphyrna: {} functions of the native {}", names.len(), l.files[0]) }
        &*build(l.files[0], &names).leak()
    });
    made.push((l.files[0], b));
    b
}

fn build(soname: &str, names: &[(&str, u32)]) -> Vec<u8> {
    let mut strings = vec![0u8];
    let mut text = |s: &str| { let at = strings.len() as u32; strings.extend(s.as_bytes()); strings.push(0); at };
    let so = text(soname);
    let name_at: Vec<u32> = names.iter().map(|(n, _)| text(n)).collect();
    let pad = |v: &mut Vec<u8>, n: usize| while v.len() % n != 0 { v.push(0) };

    let mut f = vec![0u8; 64 + 4 * 56];
    pad(&mut f, 16);
    let code = f.len() as u64;
    for (_, n) in names { f.extend(stub(*n)) }
    let symbols = f.len() as u64;
    f.extend([0; 24]);
    for (k, at) in name_at.iter().enumerate() {
        f.extend(at.to_le_bytes());
        f.extend([0x12, 0]); // global function
        f.extend(1u16.to_le_bytes());
        f.extend((code + 16 * k as u64).to_le_bytes());
        f.extend(16u64.to_le_bytes());
    }
    // The old hash table: buckets of chains of symbols.
    let hash_at = f.len() as u64;
    let hash = |s: &str| s.bytes().fold(0u32, |h, b| { let h = (h << 4).wrapping_add(b as u32); let g = h & 0xf000_0000; (h ^ g >> 24) & !g });
    let n = names.len() + 1;
    let (mut buckets, mut chains) = (vec![0u32; n], vec![0u32; n]);
    for (k, (s, _)) in names.iter().enumerate() {
        let b = hash(s) as usize % n;
        chains[k + 1] = buckets[b];
        buckets[b] = k as u32 + 1;
    }
    for v in [n as u32, n as u32].iter().chain(&buckets).chain(&chains) { f.extend(v.to_le_bytes()) }
    let strings_at = f.len() as u64;
    f.extend(&strings);
    let end = f.len() as u64;
    pad(&mut f, 4096);
    let dynamic = f.len() as u64;
    for (t, v) in [(14, so as u64), (4, hash_at), (5, strings_at), (6, symbols), (10, strings.len() as u64), (11, 24), (0, 0)] {
        f.extend(u64::to_le_bytes(t));
        f.extend(u64::to_le_bytes(v));
    }
    let size = f.len() as u64;
    // Headers.
    let mut h = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
    for v in [3u16, 62] { h.extend(v.to_le_bytes()) }
    h.extend(1u32.to_le_bytes());
    for v in [0u64, 64, 0] { h.extend(v.to_le_bytes()) }
    h.extend(0u32.to_le_bytes());
    for v in [64u16, 56, 4, 64, 0, 0] { h.extend(v.to_le_bytes()) }
    for (kind, flags, at, len) in [(1u32, 5u32, 0, end), (1, 6, dynamic, size - dynamic), (2, 6, dynamic, size - dynamic),
        // The stack need not be executable.
        (0x6474_e551, 6, 0, 0)] {
        h.extend(kind.to_le_bytes());
        h.extend(flags.to_le_bytes());
        for v in [at, at, at, len, len, 4096] { h.extend(v.to_le_bytes()) }
    }
    f[..h.len()].copy_from_slice(&h);
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Find names as a loader does: by the program headers, the dynamic section and the hash table.
    #[test]
    fn names_are_found() {
        let names = [("glClear", 5), ("eglGetProcAddress", 0x1234_5678), ("SDL_Init", 0), ("glClearColor", 9)];
        let f = build("libtest.so.1", &names);
        let num = |at: usize, n: usize| f[at..at + n].iter().rev().fold(0usize, |v, b| v << 8 | *b as usize);
        assert_eq!((&f[..7], num(16, 2), num(18, 2)), (&b"\x7fELF\x02\x01\x01"[..], 3, 62));
        let headers: Vec<_> = (0..num(56, 2)).map(|k| num(32, 8) + 56 * k).collect();
        // What is loaded is inside of the file, and never both writable and executable.
        for h in headers.iter().filter(|h| num(**h, 4) == 1) { assert!(num(h + 8, 8) + num(h + 32, 8) <= f.len() && num(h + 4, 4) & 3 != 3 && num(h + 8, 8) == num(h + 16, 8)) }
        let dynamic = num(headers.iter().find(|h| num(**h, 4) == 2).unwrap() + 8, 8);
        let tag = |t: usize| (0..).map(|k| dynamic + 16 * k).take_while(|d| num(*d, 8) != 0).find(|d| num(*d, 8) == t).map(|d| num(d + 8, 8)).unwrap();
        let (hash, strings, symbols) = (tag(4), tag(5), tag(6));
        let text = |at: usize| std::ffi::CStr::from_bytes_until_nul(&f[strings + at..]).unwrap().to_str().unwrap();
        assert_eq!(text(tag(14)), "libtest.so.1");
        let find = |name: &str| {
            // The hash function of the System V ABI.
            let h = name.bytes().fold(0u32, |h, b| { let h = (h << 4) + b as u32; let g = h & 0xf000_0000; (h ^ if g != 0 { g >> 24 } else { 0 }) & !g }) as usize;
            let buckets = num(hash, 4);
            let mut k = num(hash + 8 + 4 * (h % buckets), 4);
            while k != 0 && text(num(symbols + 24 * k, 4)) != name { k = num(hash + 8 + 4 * (buckets + k), 4) }
            (k != 0).then(|| num(symbols + 24 * k + 8, 8))
        };
        for (n, number) in names { let at = find(n).unwrap(); assert_eq!((at % 16, &f[at..at + 16]), (0, &stub(number)[..]), "{n}") }
        assert_eq!((find("glClea"), find("glFinish")), (None, None));
    }

    /// Only the system's own copies are replaced.
    #[test]
    fn other_libraries_stay() { for p in ["/home/me/libGL.so.1", "/usr/lib/x86_64-linux-gnu/libc.so.6", "/opt/game/libvulkan.so.1", "/"] { assert!(library(std::path::Path::new(p)).is_none()) } }
}
