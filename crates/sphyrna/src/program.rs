//! One x86-64 or 32-bit x86 program, on the kernel of this computer.
use crate::fail;
use sphyrna_jit::Exit;
use sphyrna_linux::Flow;
use sphyrna_x86::{Cpu, Trap};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static INTERP: AtomicBool = AtomicBool::new(false);

const USAGE: &str = "usage: sphyrna [--interp] [--ordered] [--cpu v1|v2|v3] [--x87 f80|f64] [--native LIST] [--sysroot DIR] [--argv0 NAME] [--] PROGRAM [ARGUMENTS]\n       sphyrna boot --help";

pub fn main(mut args: std::iter::Peekable<impl Iterator<Item = OsString>>) {
    let (mut interp, mut ordered, mut sysroot, mut argv0, mut program, mut native) = (false, false, None::<PathBuf>, None, None, None::<String>);
    let mut level = 3;
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--interp") => { interp = true; INTERP.store(true, Relaxed) }
            Some("--ordered") => ordered = true,
            Some("--cpu") => level = cpu_level(args.next().as_ref().and_then(|s| s.to_str())),
            Some("--x87") => x87(args.next().as_ref().and_then(|s| s.to_str())),
            Some("--native") => native = args.next().and_then(|s| s.into_string().ok()),
            Some("--sysroot") => sysroot = args.next().map(Into::into),
            Some("--argv0") => argv0 = args.next(),
            Some("--") => { program = args.next(); break }
            Some("-h" | "--help") => { println!("{USAGE}"); return }
            Some(s) if s.starts_with("--") => fail(&format!("unknown option {s}\n{USAGE}")),
            _ => { program = Some(a); break }
        }
    }
    let Some(program) = program else { fail(USAGE) };
    let path = std::fs::canonicalize(&program).unwrap_or_else(|e| fail(&format!("{}: {e}", program.display())));
    let sysroot = sysroot.map(|s| std::fs::canonicalize(&s).unwrap_or_else(|e| fail(&format!("{}: {e}", s.display()))));
    let mut argv = vec![argv0.unwrap_or(program)];
    argv.extend(args);

    let mut again = vec!["sphyrna".to_string()];
    if interp { again.push("--interp".into()) }
    if ordered { again.push("--ordered".into()) }
    sphyrna_x86::limit(level);
    if sphyrna_jit::INEXACT.load(Relaxed) { again.extend(["--x87".into(), "f64".into()]) }
    if level != 3 { again.extend(["--cpu".into(), format!("v{level}")]) }
    if let Some(l) = native {
        sphyrna_thunk::only(l.split(',').map(Into::into).collect());
        again.extend(["--native".into(), l]);
    }
    let _ = sphyrna_thunk::NESTED.set(nested);
    let _ = sphyrna_thunk::HOST_PATH.set(sphyrna_linux::host_path);
    if let Some(s) = &sysroot { again.extend(["--sysroot".into(), s.display().to_string()]) }
    sphyrna_linux::init(sphyrna_linux::Process { exe: path.clone(), sysroot, again, fork: sphyrna_jit::fork, spawn, unguard: sphyrna_jit::unguard, library: sphyrna_thunk::library });
    let env: Vec<_> = std::env::vars_os().collect();
    let (mut cpu, wx) = sphyrna_linux::load(&path, &argv, &env).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
    sphyrna_jit::set_width(cpu.bits as u32);
    for (at, len) in wx { sphyrna_jit::changed(at, len, true) }
    // Without this, x86 ordering starts with the first thread or shared mapping.
    cpu.ordered = ordered as u64;
    run(&mut cpu);
    // The main thread ended alone; the others go on.
    sphyrna_linux::Tids::default().end();
    unsafe { libc::syscall(libc::SYS_exit, 0) };
}

/// How numbers of x87 are calculated: exactly, or with those of the host.
pub fn x87(s: Option<&str>) {
    match s { Some("f80") => {} Some("f64") => sphyrna_jit::INEXACT.store(true, Relaxed), _ => fail("--x87 needs f80 (exact) or f64 (fast)") }
}
pub fn cpu_level(s: Option<&str>) -> u8 {
    match s { Some("v1") => 1, Some("v2") => 2, Some("v3") => 3, _ => fail("--cpu needs v1, v2 or v3: the level of x86-64 that programs find") }
}

fn spawn(mut cpu: Cpu, tids: sphyrna_linux::Tids) -> i32 {
    let (tx, rx) = std::sync::mpsc::channel();
    // As much stack as a native thread would have: native libraries use it.
    let thread = std::thread::Builder::new().stack_size(8 << 20).spawn(move || {
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as i32; // glibc has gettid() since 2.30 only
        tids.begin(tid);
        tx.send(tid).unwrap();
        run(&mut cpu);
        tids.end();
    });
    if thread.is_err() { return -libc::EAGAIN }
    rx.recv().unwrap_or(-libc::EAGAIN)
}

/// Run until the thread ends.
fn run(c: &mut Cpu) {
    let mut t = sphyrna_jit::Thread::new(INTERP.load(Relaxed));
    sphyrna_linux::attach(c);
    if go(&mut t, c) { fail("a callback ended that never began") }
}

/// A callback from native code, in the middle of `go`.
fn nested(c: &mut Cpu) {
    if !go(unsafe { &mut *sphyrna_jit::current() }, c) { fail("a thread ended inside a callback from native code") }
}

/// True at the end of a callback, false at the end of the thread.
fn go(t: &mut sphyrna_jit::Thread, c: &mut Cpu) -> bool {
    loop {
        match t.run(c) {
            Exit::Trap(Trap::Syscall) => match sphyrna_linux::syscall(c) {
                Flow::Next => {}
                Flow::ThreadExit => return false,
                Flow::Exit(n) => {
                    if std::env::var_os("SPHYRNA_STATS").is_some() { eprintln!("sphyrna: {}", sphyrna_jit::stats()) }
                    unsafe { libc::_exit(n) }
                }
                Flow::CodeChanged(at, len, wx) => sphyrna_jit::changed(at, len, wx),
                Flow::Moved(at, len, to, now) => { sphyrna_jit::changed(at, len, false); sphyrna_jit::changed(to, now, false) }
                Flow::Mapped(at, len, fd, offset) => sphyrna_jit::mapped(at, len, fd, offset),
            },
            Exit::Return => return true,
            Exit::Pending => sphyrna_linux::deliver(c, None),
            Exit::Fault(sig, code, at) => fault(c, sig, code, at),
            Exit::Trap(t) => trap(c, t),
        }
    }
}

fn fault(c: &mut Cpu, sig: i32, code: i32, at: u64) {
    if std::env::var_os("SPHYRNA_TRACE").is_some() { eprintln!("sphyrna: signal {sig} at address {at:#x}, at {:#x}: {}", c.rip, sphyrna_jit::decode(c.rip)) }
    sphyrna_linux::fault(c, sig, code, at)
}

/// An instruction that did not finish, as the signal that Linux makes of it.
fn trap(c: &mut Cpu, t: Trap) {
    let at = c.rip;
    match t {
        Trap::Divide => fault(c, libc::SIGFPE, 1, at),
        Trap::Undefined => fault(c, libc::SIGILL, 2, at),
        Trap::Privileged => fault(c, libc::SIGSEGV, 128, 0),
        Trap::Breakpoint => { c.rip += 1; fault(c, libc::SIGTRAP, 128, 0) }
        // What segments do not allow.
        Trap::Fault(f) => fault(c, if matches!(f.vector, 11 | 12) { libc::SIGBUS } else { libc::SIGSEGV }, 128, 0),
        t => fail(&format!("{t:?} at {at:#x}: {}", sphyrna_jit::decode(at))),
    }
}
