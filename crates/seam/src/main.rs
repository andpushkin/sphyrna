use seam_jit::Exit;
use seam_linux::Flow;
use seam_x86::iced_x86::{Decoder, DecoderOptions};
use seam_x86::{Cpu, Trap};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static INTERP: AtomicBool = AtomicBool::new(false);

const USAGE: &str = "usage: seam [--interp] [--ordered] [--sysroot DIR] [--argv0 NAME] [--] PROGRAM [ARGUMENTS]";

fn main() {
    // Rust ignores it, and the guest would inherit that.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let mut args = std::env::args_os().skip(1);
    let (mut interp, mut ordered, mut sysroot, mut argv0, mut program) = (false, false, None::<PathBuf>, None, None);
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--interp") => { interp = true; INTERP.store(true, Relaxed) }
            Some("--ordered") => ordered = true,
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
    if let Some(s) = &sysroot { again.extend(["--sysroot".into(), s.display().to_string()]) }
    seam_linux::init(seam_linux::Process { exe: path.clone(), sysroot, again, fork: seam_jit::fork, spawn });
    let env: Vec<_> = std::env::vars_os().collect();
    let mut cpu = seam_linux::load(&path, &argv, &env).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
    // Without this, x86 ordering starts with the first thread or shared mapping.
    cpu.ordered = ordered as u64;
    run(&mut cpu);
    // The main thread ended alone; the others go on.
    seam_linux::thread_ended(0);
    unsafe { libc::syscall(libc::SYS_exit, 0) };
}

fn fail(m: &str) -> ! {
    eprintln!("seam: {m}");
    std::process::exit(127)
}

fn spawn(mut cpu: Cpu, clear_tid: u64) -> i32 {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tx.send(unsafe { libc::gettid() }).unwrap();
        run(&mut cpu);
        seam_linux::thread_ended(clear_tid);
    });
    rx.recv().unwrap_or(-libc::EAGAIN)
}

/// Run until the thread ends.
fn run(c: &mut Cpu) {
    if INTERP.load(Relaxed) { return interpret(c) }
    let mut t = seam_jit::Thread::new();
    seam_linux::attach(c);
    loop {
        match t.run(c) {
            Exit::Trap(Trap::Syscall) => match seam_linux::syscall(c) {
                Flow::Next => {}
                Flow::ThreadExit => return,
                Flow::Exit(n) => {
                    if std::env::var_os("SEAM_STATS").is_some() { eprintln!("seam: {}", seam_jit::stats()) }
                    unsafe { libc::_exit(n) }
                }
                Flow::CodeChanged(at, len) => seam_jit::changed(at, len),
            },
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

fn interpret(c: &mut Cpu) {
    let mut decoded = HashMap::new();
    seam_linux::attach(c);
    loop {
        if c.pending != 0 { seam_linux::deliver(c, None) }
        let i = *decoded.entry(c.rip).or_insert_with(|| {
            let bytes = unsafe { std::slice::from_raw_parts(c.rip as *const u8, 15) };
            Decoder::with_ip(64, bytes, c.rip, DecoderOptions::NONE).decode()
        });
        match seam_x86::step(c, &i) {
            Ok(()) => {}
            Err(Trap::Syscall) => match seam_linux::syscall(c) {
                Flow::Next => {}
                Flow::ThreadExit => return,
                Flow::Exit(n) => unsafe { libc::_exit(n) },
                Flow::CodeChanged(..) => decoded.clear(),
            },
            Err(t) => trap(c, t),
        }
    }
}
