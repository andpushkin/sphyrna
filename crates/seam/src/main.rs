mod boot;
mod docker;

use seam_jit::Exit;
use seam_linux::Flow;
use seam_x86::{Cpu, Trap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static INTERP: AtomicBool = AtomicBool::new(false);

const USAGE: &str = "usage: seam [--interp] [--ordered] [--cpu v1|v2|v3] [--native LIST] [--sysroot DIR] [--argv0 NAME] [--] PROGRAM [ARGUMENTS]\n       seam boot --help";

fn main() {
    // Rust ignores it, and the guest would inherit that.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let mut args = std::env::args_os().skip(1).peekable();
    if args.next_if(|a| a == "boot").is_some() { boot::main(args) }
    if args.next_if(|a| a == "docker").is_some() { docker::main(args) }
    if args.next_if(|a| a == "machine").is_some() { docker::machine(args) }
    let (mut interp, mut ordered, mut sysroot, mut argv0, mut program, mut native) = (false, false, None::<PathBuf>, None, None, None::<String>);
    let mut level = 3;
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--interp") => { interp = true; INTERP.store(true, Relaxed) }
            Some("--ordered") => ordered = true,
            Some("--cpu") => level = cpu_level(args.next().as_ref().and_then(|s| s.to_str())),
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

    let mut again = vec!["seam".to_string()];
    if interp { again.push("--interp".into()) }
    if ordered { again.push("--ordered".into()) }
    seam_x86::limit(level);
    if level != 3 { again.extend(["--cpu".into(), format!("v{level}")]) }
    if let Some(l) = native {
        seam_thunk::only(l.split(',').map(Into::into).collect());
        again.extend(["--native".into(), l]);
    }
    let _ = seam_thunk::NESTED.set(nested);
    let _ = seam_thunk::HOST_PATH.set(seam_linux::host_path);
    if let Some(s) = &sysroot { again.extend(["--sysroot".into(), s.display().to_string()]) }
    seam_linux::init(seam_linux::Process { exe: path.clone(), sysroot, again, fork: seam_jit::fork, spawn, unguard: seam_jit::unguard, library: seam_thunk::library });
    let env: Vec<_> = std::env::vars_os().collect();
    let (mut cpu, wx) = seam_linux::load(&path, &argv, &env).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
    for (at, len) in wx { seam_jit::changed(at, len, true) }
    // Without this, x86 ordering starts with the first thread or shared mapping.
    cpu.ordered = ordered as u64;
    run(&mut cpu);
    // The main thread ended alone; the others go on.
    seam_linux::thread_ended(0);
    unsafe { libc::syscall(libc::SYS_exit, 0) };
}

fn cpu_level(s: Option<&str>) -> u8 {
    match s { Some("v1") => 1, Some("v2") => 2, Some("v3") => 3, _ => fail("--cpu needs v1, v2 or v3: the level of x86-64 that programs find") }
}

fn fail(m: &str) -> ! {
    eprintln!("seam: {m}");
    std::process::exit(127)
}

fn spawn(mut cpu: Cpu, clear_tid: u64) -> i32 {
    let (tx, rx) = std::sync::mpsc::channel();
    // As much stack as a native thread would have: native libraries use it.
    let thread = std::thread::Builder::new().stack_size(8 << 20).spawn(move || {
        tx.send(unsafe { libc::gettid() }).unwrap();
        run(&mut cpu);
        seam_linux::thread_ended(clear_tid);
    });
    if thread.is_err() { return -libc::EAGAIN }
    rx.recv().unwrap_or(-libc::EAGAIN)
}

/// Run until the thread ends.
fn run(c: &mut Cpu) {
    let mut t = seam_jit::Thread::new(INTERP.load(Relaxed));
    seam_linux::attach(c);
    if go(&mut t, c) { fail("a callback ended that never began") }
}

/// A callback from native code, in the middle of `go`.
fn nested(c: &mut Cpu) {
    if !go(unsafe { &mut *seam_jit::current() }, c) { fail("a thread ended inside a callback from native code") }
}

/// True at the end of a callback, false at the end of the thread.
fn go(t: &mut seam_jit::Thread, c: &mut Cpu) -> bool {
    loop {
        match t.run(c) {
            Exit::Trap(Trap::Syscall) => match seam_linux::syscall(c) {
                Flow::Next => {}
                Flow::ThreadExit => return false,
                Flow::Exit(n) => {
                    if std::env::var_os("SEAM_STATS").is_some() { eprintln!("seam: {}", seam_jit::stats()) }
                    unsafe { libc::_exit(n) }
                }
                Flow::CodeChanged(at, len, wx) => seam_jit::changed(at, len, wx),
                Flow::Mapped(at, len, fd, offset) => seam_jit::mapped(at, len, fd, offset),
            },
            Exit::Return => return true,
            Exit::Pending => seam_linux::deliver(c, None),
            Exit::Fault(sig, code, at) => fault(c, sig, code, at),
            Exit::Trap(t) => trap(c, t),
        }
    }
}

fn fault(c: &mut Cpu, sig: i32, code: i32, at: u64) {
    if std::env::var_os("SEAM_TRACE").is_some() { eprintln!("seam: signal {sig} at address {at:#x}, at {:#x}: {}", c.rip, seam_jit::decode(c.rip)) }
    seam_linux::fault(c, sig, code, at)
}

/// An instruction that did not finish, as the signal that Linux makes of it.
fn trap(c: &mut Cpu, t: Trap) {
    let at = c.rip;
    match t {
        Trap::Divide => fault(c, libc::SIGFPE, 1, at),
        Trap::Undefined => fault(c, libc::SIGILL, 2, at),
        Trap::Privileged => fault(c, libc::SIGSEGV, 128, 0),
        Trap::Breakpoint => { c.rip += 1; fault(c, libc::SIGTRAP, 128, 0) }
        t => fail(&format!("{t:?} at {at:#x}: {}", seam_jit::decode(at))),
    }
}
