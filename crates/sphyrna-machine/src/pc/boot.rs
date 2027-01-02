//! Puts a Linux kernel into memory as a boot loader would, and says how the processor must start:
//! Documentation/arch/x86/boot.rst, the 64-bit protocol, and the 32-bit one for kernels that have no other.
use sphyrna_mem::Ram;
use sphyrna_host::disk::Image;
use std::fs::File;
use std::io::{Error, Read, Result};

/// How the processor begins. In 64-bit code paging maps the first 4 GiB as they are; in 32-bit code there is no paging, and `cr3` is 0.
/// The selectors are 0x10 for code and 0x18 for data.
pub struct Start { pub bits: u8, pub rip: u64, pub rsi: u64, pub cr3: u64, pub gdt: u64, pub gdt_limit: u32 }

const GDT: u64 = 0x6000;
const PARAMS: u64 = 0x7000;
const TABLES: u64 = 0x9000;
const COMMAND: u64 = 0x2_0000;
const SEED: u64 = 0x2_4000;
pub const ACPI: u64 = 0xe_0000;

fn bad(s: &str) -> Error { Error::other(s.to_string()) }

pub fn linux(ram: &Ram, kernel: &File, initrd: Option<&File>, command: &str) -> Result<Start> {
    let mut head = [0u8; 0x290];
    (&mut &*kernel).read_exact(&mut head)?;
    let half = |at: usize| u16::from_le_bytes([head[at], head[at + 1]]);
    let word = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap());
    // Since 2.6.31 it says how much memory it needs.
    if &head[0x202..0x206] != b"HdrS" || half(0x206) < 0x20a { return Err(bad("this is not a Linux kernel for x86 (bzImage) that is new enough")) }
    let wide = half(0x206) >= 0x20c && half(0x236) & 1 != 0;
    if command.len() >= word(0x238) as usize { return Err(bad("the kernel's command line is too long")) }
    let setup = (if head[0x1f1] == 0 { 4 } else { head[0x1f1] as u64 } + 1) * 512;
    let size = kernel.metadata()?.len() - setup;
    let at = u64::from_le_bytes(head[0x258..0x260].try_into().unwrap());
    let end = at + word(0x260) as u64;
    if end > ram.low() { return Err(bad("not enough memory for this kernel")) }
    load(ram, kernel, setup, at, size)?;

    // The header goes into the parameters as it is.
    for (k, b) in head.iter().enumerate().take(0x202 + head[0x201] as usize).skip(0x1f1) { ram.write(PARAMS + k as u64, *b) }
    ram.write(PARAMS + 0x210, 0xffu8);
    ram.write_bytes(COMMAND, command.as_bytes());
    ram.write(PARAMS + 0x228, COMMAND as u32);
    ram.write(PARAMS + 0x70, ACPI);
    // Random numbers for a start. Without them the first program that needs some waits, perhaps for ever.
    let mut seed = [0u8; 32];
    sphyrna_host::random::fill(&mut seed)?;
    ram.write(SEED, 0u64);
    ram.write(SEED + 8, 9u32);
    ram.write(SEED + 12, seed.len() as u32);
    ram.write_bytes(SEED + 16, &seed);
    ram.write(PARAMS + 0x250, SEED);
    if let Some(f) = initrd {
        let size = f.metadata()?.len();
        let at = ram.low().min(word(0x22c) as u64 + 1).checked_sub(size).map(|a| a & !0xfff).filter(|a| *a > end).ok_or_else(|| bad("not enough memory for the initrd"))?;
        load(ram, f, 0, at, size)?;
        ram.write(PARAMS + 0x218, at as u32);
        ram.write(PARAMS + 0x21c, size as u32);
    }
    // What is memory: all but the old PC's hole and the ACPI tables in it.
    let mut map = vec![(0, 0xa_0000, 1), (ACPI, 0x1_0000, 3), (0x10_0000, ram.low() - 0x10_0000, 1)];
    map.extend(ram.pieces().into_iter().skip(1).map(|(at, len)| (at, len, 1)));
    ram.write(PARAMS + 0x1e8, map.len() as u8);
    for (k, (at, len, kind)) in map.into_iter().enumerate() {
        let e = PARAMS + 0x2d0 + 20 * k as u64;
        for (o, v) in [at as u32, (at >> 32) as u32, len as u32, (len as u64 >> 32) as u32, kind].into_iter().enumerate() { ram.write(e + 4 * o as u64, v) }
    }
    for (k, d) in [0u64, 0, if wide { 0x00af_9b00_0000_ffff } else { 0x00cf_9b00_0000_ffff }, 0x00cf_9300_0000_ffff].into_iter().enumerate() { ram.write(GDT + 8 * k as u64, d) }
    if !wide { return Ok(Start { bits: 32, rip: at, rsi: PARAMS, cr3: 0, gdt: GDT, gdt_limit: 0x1f }) }
    ram.write(TABLES, TABLES + 0x1003);
    for g in 0..4 {
        ram.write(TABLES + 0x1000 + 8 * g, TABLES + 0x2003 + 0x1000 * g);
        for k in 0..512 { ram.write(TABLES + 0x2000 + 0x1000 * g + 8 * k, g << 30 | k << 21 | 0x83) }
    }
    Ok(Start { bits: 64, rip: at + 0x200, rsi: PARAMS, cr3: TABLES, gdt: GDT, gdt_limit: 0x1f })
}

fn load(ram: &Ram, f: &File, mut from: u64, mut to: u64, mut size: u64) -> Result<()> {
    let f = Image::from_file(f.try_clone()?);
    while size > 0 {
        match ram.transfer(&f, from, &[(to, size.min(1 << 30) as u32)], false)? {
            0 => return Err(bad("the file is shorter than it says")),
            n => { from += n as u64; to += n as u64; size -= n as u64 }
        }
    }
    Ok(())
}
