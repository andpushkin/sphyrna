//! An x86-64 or 32-bit x86 Linux process on an arm64 Linux kernel: loading programs, and
//! system calls. Guest addresses are host addresses.
// It runs programs for x86-64 on arm64 only.
#![cfg(target_arch = "aarch64")]
mod load;
mod mem;
mod narrow;
mod narrow_signal;
mod numbers;
mod signal;
mod syscall;

pub use load::load;
pub use signal::{attach, deliver, die, fault};
pub use syscall::{syscall, Flow, Tids};

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What is the same for all threads of the guest.
pub struct Process {
    /// The program as the guest sees it, for /proc/self/exe.
    pub exe: PathBuf,
    /// Where an x86-64 system's files are. Used before the real path if the file is there.
    pub sysroot: Option<PathBuf>,
    /// How to start this program again, for `execve` of another x86-64 program.
    pub again: Vec<String>,
    pub fork: fn() -> i32,
    /// Lift the write protection of translated code. Says if there was any.
    pub unguard: fn() -> bool,
    /// The contents of a library that is not a file, for the path of the guest.
    pub library: fn(&Path) -> Option<&'static [u8]>,
    /// Starts a thread of the guest and gives back its id.
    pub spawn: fn(sphyrna_x86::Cpu, tids: Tids) -> i32,
}

static PROCESS: OnceLock<Process> = OnceLock::new();

pub fn init(p: Process) {
    if PROCESS.set(p).is_err() { panic!("only one guest process at a time") }
}
pub(crate) fn process() -> &'static Process { PROCESS.get().expect("init() comes first") }

/// The host path for a path of the guest.
pub fn host_path(p: &Path) -> PathBuf {
    if p == Path::new("/proc/self/exe") { return process().exe.clone() }
    if let (Some(root), Ok(rel)) = (&process().sysroot, p.strip_prefix("/")) {
        let q = root.join(rel);
        if q.symlink_metadata().is_ok() { return resolve(root, q) }
    }
    p.to_path_buf()
}

/// Absolute links inside the sysroot mean files of the sysroot.
fn resolve(root: &Path, mut p: PathBuf) -> PathBuf {
    for _ in 0..8 {
        match std::fs::read_link(&p) {
            Ok(t) if t.is_absolute() => p = root.join(t.strip_prefix("/").unwrap()),
            Ok(t) => p = p.parent().unwrap().join(t),
            Err(_) => break,
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A thread that is over before `clone` returns leaves a 0 where its number was, as `pthread_join` expects.
    #[test]
    fn short_threads() {
        fn at_once(_: sphyrna_x86::Cpu, tids: Tids) -> i32 {
            std::thread::spawn(move || { tids.begin(7); tids.end() }).join().unwrap();
            7
        }
        init(Process { exe: "".into(), sysroot: None, again: vec![], fork: || -1, unguard: || false, library: |_| None, spawn: at_once });
        let (mut parent, mut child) = (1i32, 1i32);
        let (p, q) = (&raw mut parent as u64, &raw mut child as u64);
        let clone = |flags: i32, ptid, ctid| {
            let mut c = sphyrna_x86::Cpu::default();
            // rax, rdi, rsi, rdx, r10
            (c.gpr[0], c.gpr[7], c.gpr[6], c.gpr[2], c.gpr[10]) = (56, (libc::CLONE_THREAD | libc::CLONE_VM | flags) as u64, 0x1000, ptid, ctid);
            syscall(&mut c);
            c.gpr[0]
        };
        // As glibc does it: one place for both.
        assert_eq!(clone(libc::CLONE_PARENT_SETTID | libc::CLONE_CHILD_CLEARTID, p, p), 7);
        assert_eq!(unsafe { (p as *const i32).read_volatile() }, 0);
        // Only what the flags ask for is written.
        assert_eq!(clone(libc::CLONE_CHILD_SETTID, p, q), 7);
        assert_eq!(unsafe { ((p as *const i32).read_volatile(), (q as *const i32).read_volatile()) }, (0, 7));
    }

    /// Links inside of the sysroot stay there, whatever they say.
    #[test]
    fn links() {
        let root = std::env::temp_dir().join(format!("sphyrna-root-{}", std::process::id()));
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("lib/real"), "").unwrap();
        symlink("/lib/real", root.join("lib/absolute")).unwrap();
        symlink("absolute", root.join("lib/relative")).unwrap();
        symlink("/lib/round", root.join("lib/round")).unwrap();
        for n in ["real", "absolute", "relative"] { assert_eq!(resolve(&root, root.join("lib").join(n)), root.join("lib/real")) }
        // In a circle it ends somewhere.
        assert_eq!(resolve(&root, root.join("lib/round")), root.join("lib/round"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
