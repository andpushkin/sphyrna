//! Single functions of the guest's own libraries that native ones replace.
use crate::*;

#[derive(Debug, Clone, Copy)]
pub enum Patch {
    /// Call this instead.
    Always(u32),
    /// Call this, but if the result is no ordinary number do it the guest's way: that sets the guest's
    /// `errno`, and gives the NaN that x86 would.
    Number(u32),
    /// The function is a resolver. What it gives is to be patched in this way.
    Resolver(u32, bool),
}

/// Reads and writes nothing but memory and the result. `memmove` for `memcpy`, as old programs rely on it.
const MEMORY: &[(&str, &str)] = &[("memcpy", "memmove"), ("memmove", "memmove"), ("memset", "memset"), ("memcmp", "memcmp"),
    ("memchr", "memchr"), ("strlen", "strlen"), ("strnlen", "strnlen"), ("strcmp", "strcmp"), ("strncmp", "strncmp"),
    ("strchr", "strchr"), ("strrchr", "strrchr")];

/// The functions to replace in the library that `fd` is, if part of it is mapped at `at` from `offset` on.
pub fn in_file(fd: i32, at: u64, offset: u64) -> Vec<(u64, Patch)> { find(fd, at, offset).unwrap_or_default() }

fn find(fd: i32, at: u64, offset: u64) -> Option<Vec<(u64, Patch)>> {
    let read = |at: u64, len: usize| {
        let mut b = vec![0u8; len];
        (unsafe { libc::pread(fd, b.as_mut_ptr() as _, len, at as i64) } == len as isize).then_some(b)
    };
    let num = |b: &[u8], at: usize, n: usize| b.get(at..at + n).map(|s| s.iter().rev().fold(0u64, |v, x| v << 8 | *x as u64));
    let h = read(0, 64)?;
    if &h[..5] != b"\x7fELF\x02" || num(&h, 18, 2)? != 62 { return None }
    let phs = read(num(&h, 32, 8)?, num(&h, 56, 2)? as usize * 56)?;
    let mut loads = Vec::new();
    let mut dynamic = None;
    for p in phs.chunks(56) {
        let (off, va, size) = (num(p, 8, 8)?, num(p, 16, 8)?, num(p, 32, 8)?);
        match num(p, 0, 4)? { 1 => loads.push((off, va, size)), 2 => dynamic = Some((off, size)), _ => {} }
    }
    let file = |va: u64| loads.iter().find(|(_, v, s)| (*v..v + s).contains(&va)).map(|(o, v, _)| va - v + o);
    let (off, size) = dynamic?;
    let d = read(off, size as usize)?;
    let tag = |t: u64| d.chunks(16).find(|e| num(e, 0, 8) == Some(t)).and_then(|e| num(e, 8, 8));
    let strings = read(file(tag(5)?)?, tag(10)? as usize)?;
    let text = |at: u64| strings.get(at as usize..).and_then(|s| CStr::from_bytes_until_nul(s).ok()).and_then(|s| s.to_str().ok());
    let libc = text(tag(14)?)? == "libc.so.6";
    let math = match text(tag(14)?)? { "libc.so.6" => false, "libm.so.6" if wanted("m") => true, _ => return None };
    // The string table comes after the symbols, as every linker does it.
    let symbols = read(file(tag(6)?)?, (tag(5)? - tag(6)?) as usize)?;
    let base = at - loads.iter().find(|(o, ..)| o & !4095 == offset)?.1 / 4096 * 4096;
    let own = if math { open(&["libm.so.6"])? } else { std::ptr::null_mut() };
    static WANTED: OnceLock<HashMap<&str, (&str, &'static Sig)>> = OnceLock::new();
    let table = WANTED.get_or_init(|| {
        let sig = |s: &str| &*Box::leak(Box::new(Sig::parse(s.as_bytes(), &mut 0).unwrap()));
        let mut m: HashMap<_, _> = lines(include_str!("../tables/m.txt")).map(|(n, s)| (n, (n, sig(s)))).collect();
        for (n, to) in MEMORY { m.insert(n, (to, sig("i:iii"))); }
        m
    });
    let mut out = Vec::new();
    for s in symbols.chunks_exact(24) {
        let (kind, section, value) = (s[4] & 15, num(s, 6, 2)?, num(s, 8, 8)?);
        if section == 0 || !(kind == 2 || kind == 10) { continue }
        if libc && text(num(s, 0, 4)?) == Some("pthread_create") { crate::helper::PTHREAD_CREATE.store(base + value, std::sync::atomic::Ordering::Relaxed) }
        if libc && !wanted("c") { continue }
        let Some((to, sig)) = text(num(s, 0, 4)?).and_then(|n| table.get(n)) else { continue };
        if math == MEMORY.iter().any(|m| m.1 == *to) { continue }
        let host = symbol(own, to);
        if host == 0 { continue }
        let n = register(to, host, sig);
        out.push((base + value, if kind == 10 { Patch::Resolver(n, math) } else if math { Patch::Number(n) } else { Patch::Always(n) }));
    }
    Some(out)
}
