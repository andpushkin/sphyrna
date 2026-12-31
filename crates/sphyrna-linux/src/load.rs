use crate::mem::{map, up, PAGE};
use crate::syscall::set_brk;
use sphyrna_x86::Cpu;
use std::ffi::{CString, OsStr};
use std::io::{Error, ErrorKind, Result};
use std::os::fd::AsRawFd;
use std::os::unix::{ffi::OsStrExt, fs::FileExt};
use std::path::Path;

struct Image { entry: u64, base: u64, phdr: u64, phnum: u64, end: u64, interp: Option<String>, wx: Vec<(u64, u64)>, stack_x: bool }

fn bad(m: &str) -> Error { Error::new(ErrorKind::InvalidData, m) }
fn num(b: &[u8], at: usize, n: usize) -> u64 {
    b[at..at + n].iter().rev().fold(0, |v, b| v << 8 | *b as u64)
}

fn map_elf(path: &Path, base_for_pie: u64) -> Result<Image> {
    let f = std::fs::File::open(path)?;
    let mut h = [0u8; 64];
    f.read_exact_at(&mut h, 0)?;
    if &h[..6] != b"\x7fELF\x02\x01" || num(&h, 18, 2) != 62 { return Err(bad("not an x86-64 ELF program")) }
    let (kind, entry, phoff, phnum) = (num(&h, 16, 2), num(&h, 24, 8), num(&h, 32, 8), num(&h, 56, 2));
    if num(&h, 54, 2) != 56 { return Err(bad("unexpected program header size")) }
    let mut table = vec![0u8; phnum as usize * 56];
    f.read_exact_at(&mut table, phoff)?;
    let field = |k: usize, at: usize, n: usize| num(&table, k * 56 + at, n);
    let loads: Vec<usize> = (0..phnum as usize).filter(|k| field(*k, 0, 4) == 1).collect();
    let (first, last) = match (loads.first(), loads.last()) { (Some(a), Some(b)) => (*a, *b), _ => return Err(bad("nothing to load")) };
    let low = field(first, 16, 8) & !(PAGE - 1);
    let high = up(field(last, 16, 8) + field(last, 40, 8));

    // Reserve the whole range first, so that the parts stay together.
    let fixed = kind == 2;
    let anon = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
    let at = if fixed { map(low, high - low, 0, anon | libc::MAP_FIXED_NOREPLACE, -1, 0) }
        else { map(base_for_pie, high - low, 0, anon, -1, 0) };
    if at < 0 { return Err(Error::from_raw_os_error(-at as i32)) }
    let base = at as u64 - low;

    let mut image = Image { entry: base + entry, base, phdr: 0, phnum, end: base + high, interp: None, wx: Vec::new(), stack_x: false };
    for k in 0..phnum as usize {
        let (kind, flags, off, va, filesz, memsz) = (field(k, 0, 4), field(k, 4, 4), field(k, 8, 8),
            base + field(k, 16, 8), field(k, 32, 8), field(k, 40, 8));
        if kind == 3 {
            let mut s = vec![0u8; filesz as usize];
            f.read_exact_at(&mut s, off)?;
            s.pop();
            image.interp = Some(String::from_utf8_lossy(&s).into_owned());
        }
        if kind == 0x6474_e551 { image.stack_x = flags & 1 != 0 }
        if kind != 1 { continue }
        if (off..off + filesz).contains(&phoff) { image.phdr = va - off + phoff }
        let prot = (flags >> 2 & 1) as i32 | (flags & 2) as i32 | (flags & 1) as i32 * libc::PROT_EXEC;
        let start = va & !(PAGE - 1);
        let file_end = va + filesz;
        if flags & 3 == 3 { image.wx.push((start, up(va + memsz) - start)) }
        if filesz != 0 {
            let r = map(start, up(file_end) - start, prot, libc::MAP_PRIVATE | libc::MAP_FIXED, f.as_raw_fd(), (off - (va - start)) as i64);
            if r < 0 { return Err(Error::from_raw_os_error(-r as i32)) }
        }
        if memsz > filesz {
            let zero_from = if filesz != 0 { up(file_end) } else { start };
            if filesz != 0 && prot & libc::PROT_WRITE != 0 {
                unsafe { std::ptr::write_bytes(file_end as *mut u8, 0, (zero_from - file_end) as usize) }
            }
            if up(va + memsz) > zero_from {
                let r = map(zero_from, up(va + memsz) - zero_from, prot, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED, -1, 0);
                if r < 0 { return Err(Error::from_raw_os_error(-r as i32)) }
            }
        }
    }
    Ok(image)
}

/// Load the program and its dynamic linker, and build the first stack.
/// Also gives the ranges (address, length) that can be both written and run.
pub fn load(path: &Path, args: &[impl AsRef<OsStr>], env: &[(impl AsRef<OsStr>, impl AsRef<OsStr>)]) -> Result<(Cpu, Vec<(u64, u64)>)> {
    let main = map_elf(path, 0x5555_5555_4000)?;
    let linker = match &main.interp {
        Some(p) => Some(map_elf(&crate::host_path(Path::new(p)), 0)
            .map_err(|e| Error::new(e.kind(), format!("{p}: {e} (is --sysroot right?)")))?),
        None => None,
    };
    set_brk(main.end)?;

    const STACK: u64 = 8 << 20;
    let s = map(0x7fff_ff00_0000 - STACK, STACK, 3, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0);
    if s < 0 { return Err(Error::from_raw_os_error(-s as i32)) }
    let mut sp = s as u64 + STACK - 16;
    let mut put = |b: &[u8]| {
        sp -= b.len() as u64;
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), sp as *mut u8, b.len()) }
        sp
    };
    let text = |s: &OsStr| CString::new(s.as_bytes()).map_err(|_| bad("NUL in an argument")).map(|s| s.into_bytes_with_nul());
    let argv = args.iter().map(|a| Ok(put(&text(a.as_ref())?))).collect::<Result<Vec<_>>>()?;
    let mut envp = Vec::new();
    for (k, v) in env {
        let mut l = k.as_ref().to_os_string();
        l.push("=");
        l.push(v);
        envp.push(put(&text(&l)?));
    }
    let platform = put(b"x86_64\0");
    let execfn = put(&text(path.as_os_str())?);
    let mut seed = [0u8; 16];
    unsafe { libc::getrandom(seed.as_mut_ptr() as _, 16, 0) };
    let random = put(&seed);
    let ids = unsafe { [libc::getuid(), libc::geteuid(), libc::getgid(), libc::getegid()] };

    let mut words = vec![argv.len() as u64];
    words.extend(&argv);
    words.push(0);
    words.extend(&envp);
    words.push(0);
    for (k, v) in [
        (3, main.phdr), (4, 56), (5, main.phnum), (6, PAGE), (7, linker.as_ref().map_or(0, |l| l.base)), (8, 0),
        (9, main.entry), (11, ids[0] as u64), (12, ids[1] as u64), (13, ids[2] as u64), (14, ids[3] as u64),
        (15, platform), (16, sphyrna_x86::cpuid(1, 0)[3] as u64), (17, 100), (23, 0), (25, random), (31, execfn), (0, 0),
    ] { words.extend([k, v]) }
    let sp = (sp - words.len() as u64 * 8) & !15;
    unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), sp as *mut u64, words.len()) }

    let mut wx = main.wx;
    if let Some(l) = &linker { wx.extend(&l.wx) }
    if main.stack_x { wx.push((s as u64, STACK)) }
    let mut cpu = Cpu { rip: linker.map_or(main.entry, |l| l.entry), ..Cpu::default() };
    cpu.gpr[4] = sp;
    Ok((cpu, wx))
}
