//! Which module a job needs. That follows from the architecture that a file says it is for, so there is no list of modules here.
use crate::fail;
use std::ffi::OsString;
use std::fs::File;
use std::os::unix::{fs::FileExt, process::CommandExt};
use std::path::PathBuf;
use std::process::Command;

pub const USAGE: &str = "usage: sphyrna [OPTION]... [--] PROGRAM [ARGUMENTS]\n       sphyrna docker ...\n       sphyrna boot --help\n       sphyrna bridge --help\noptions, for programs of another processor: [--interp] [--ordered] [--cpu v1|v2|v3] [--x87 f80|f64] [--native LIST] [--sysroot DIR] [--argv0 NAME]";
/// Options before a program that have a value.
const VALUES: [&str; 5] = ["--cpu", "--x87", "--native", "--sysroot", "--argv0"];

/// The architecture of an ELF file, as Rust and `uname -m` call it. 32-bit x86 belongs to x86-64.
fn architecture(head: &[u8; 20]) -> Option<&'static str> {
    if !head.starts_with(b"\x7fELF") { return None }
    Some(match if head[5] == 2 { u16::from_be_bytes([head[18], head[19]]) } else { u16::from_le_bytes([head[18], head[19]]) } {
        3 | 62 => "x86_64",
        183 => "aarch64",
        40 => "arm",
        243 => "riscv64",
        258 => "loongarch64",
        _ => "unknown",
    })
}

/// Where the program is in the arguments.
fn position(args: &[OsString]) -> Option<usize> {
    let mut at = 0;
    while let Some(a) = args.get(at) {
        if a == "--" { at += 1; break }
        if !a.as_encoded_bytes().starts_with(b"-") { break }
        at += if VALUES.iter().any(|v| a == v) { 2 } else { 1 };
    }
    (at < args.len()).then_some(at)
}

/// Runs one program: a module does it, or this computer if it is for that.
pub fn program(args: Vec<OsString>) -> ! {
    if args.first().is_some_and(|a| a == "--help" || a == "-h") { println!("{USAGE}"); std::process::exit(0) }
    let at = position(&args).unwrap_or_else(|| fail(USAGE));
    let name = &args[at];
    let bad = |e: std::io::Error| -> ! { fail(&format!("{}: {e}", name.display())) };
    // A name without a directory is a file here, and not one that is searched for.
    let path = std::fs::canonicalize(name).unwrap_or_else(|e| bad(e));
    let mut head = [0; 20];
    // What is too short or cannot be read is the kernel's to refuse.
    let _ = File::open(&path).and_then(|f| f.read_exact_at(&mut head, 0));
    match architecture(&head) {
        Some(a) if a != std::env::consts::ARCH => module("program", a, args),
        _ if args[..at].iter().any(|a| a != "--") => fail(&format!("{} is not for another processor, so it needs no options", name.display())),
        _ => bad(Command::new(&path).arg0(name).args(&args[at + 1..]).exec()),
    }
}

/// Another program of sphyrna. It is next to this one, or in `lib`.
pub fn find(name: &str) -> Option<PathBuf> {
    let own = std::env::current_exe().unwrap_or_else(|e| fail(&format!("cannot find this program: {e}")));
    let dir = own.parent().unwrap_or(&own);
    [dir.join(name), dir.join("../lib/sphyrna").join(name)].into_iter().find(|p| p.exists())
}

/// The module for a kind of job and an architecture takes the place of this program. So memory has only what the job needs.
pub fn module(kind: &str, architecture: &str, args: Vec<OsString>) -> ! {
    let name = format!("sphyrna-{kind}-{architecture}");
    let Some(path) = find(&name) else { fail(&format!("there is no {name}, which a {kind} for {architecture} needs on this computer")) };
    let e = Command::new(&path).arg0("sphyrna").args(args).exec();
    fail(&format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs() {
        let at = |s: &str| position(&s.split_whitespace().map(Into::into).collect::<Vec<_>>());
        assert_eq!(at("ls -l"), Some(0));
        assert_eq!(at("--interp --cpu v2 ls --cpu"), Some(3));
        assert_eq!(at("--argv0 -sh -- -strange"), Some(3));
        assert_eq!(at("--interp"), None);
        assert_eq!(at("--sysroot"), None);
        assert_eq!(at("--"), None);
    }

    #[test]
    fn architectures() {
        let head = |order: u8, number: [u8; 2]| {
            let mut h = [0; 20];
            h[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, order]);
            h[18..].copy_from_slice(&number);
            architecture(&h)
        };
        assert_eq!(head(1, [62, 0]), Some("x86_64"));
        assert_eq!(head(1, [3, 0]), Some("x86_64"));
        assert_eq!(head(1, [183, 0]), Some("aarch64"));
        assert_eq!(head(2, [0, 21]), Some("unknown"));
        assert_eq!(architecture(b"#!/bin/sh\n          "), None);
        let mut own = [0; 20];
        File::open("/proc/self/exe").unwrap().read_exact_at(&mut own, 0).unwrap();
        assert_eq!(architecture(&own), Some(std::env::consts::ARCH));
    }
}
