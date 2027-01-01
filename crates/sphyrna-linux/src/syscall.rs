//! x86-64 Linux system calls. Most have the same arguments on arm64 under
//! another number. The rest differ in flags, structures or argument order.
use crate::mem::{errno, map, narrow, remap, unmap, up};
use crate::numbers::open_flags;
use crate::{host_path, process, signal};
use libc::*;
use sphyrna_x86::Cpu;
use std::cell::Cell;
use std::ffi::{CStr, CString, OsStr};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Mutex;

pub enum Flow {
    Next,
    /// This thread is over.
    ThreadExit,
    Exit(i32),
    /// Translations of this range are not valid any more.
    /// Memory was mapped or changed: address, length, can it be both written and run?
    CodeChanged(u64, u64, bool),
    /// Memory has moved: from where, how much was there, where to, and how much is there now.
    Moved(u64, u64, u64, u64),
    /// Code was mapped from a file: address, length, file, offset.
    Mapped(u64, u64, i32, u64),
}

thread_local!(static CLEAR_TID: Cell<u64> = const { Cell::new(0) });

struct Brk { start: u64, now: u64, end: u64 }
static BRK: Mutex<Brk> = Mutex::new(Brk { start: 0, now: 0, end: 0 });

pub(crate) fn set_brk(after: u64) -> std::io::Result<()> {
    let room: u64 = if narrow() { 1 << 30 } else { 1 << 32 };
    let a = map(up(after), room, 0, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if a < 0 { return Err(std::io::Error::from_raw_os_error(-a as i32)) }
    *BRK.lock().unwrap() = Brk { start: a as u64, now: a as u64, end: a as u64 + room };
    Ok(())
}
fn brk(to: u64) -> u64 {
    let mut b = BRK.lock().unwrap();
    if to < b.start || to > b.end { return b.now }
    let (old, new) = (up(b.now), up(to));
    let ok = unsafe {
        if new > old { mprotect(old as _, (new - old) as usize, PROT_READ | PROT_WRITE) }
        // Pages given back must read as zero when they return.
        else if new < old {
            madvise(new as _, (old - new) as usize, MADV_DONTNEED) | mprotect(new as _, (old - new) as usize, PROT_NONE)
        } else { 0 }
    };
    if ok == 0 { b.now = to }
    b.now
}

/// A path of the guest, changed if the file is in the sysroot.
/// Open a library that only exists in memory.
fn library(p: u64, flags: u64) -> Option<i64> {
    if p == 0 || narrow() { return None }
    let b = (process().library)(Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(p as _) }.to_bytes())))?;
    unsafe {
        let fd = memfd_create(c"native library".as_ptr(), if flags as i32 & O_CLOEXEC != 0 { MFD_CLOEXEC } else { 0 });
        if fd < 0 || write(fd, b.as_ptr() as _, b.len()) != b.len() as isize { return Some(-(errno() as i64)) }
        lseek(fd, 0, SEEK_SET);
        Some(fd as i64)
    }
}

pub(crate) fn path(p: u64) -> CString {
    if p == 0 { return CString::default() }
    let s = unsafe { CStr::from_ptr(p as _) };
    let b = s.to_bytes();
    if b.first() != Some(&b'/') { return s.to_owned() }
    CString::new(host_path(Path::new(OsStr::from_bytes(b))).as_os_str().as_bytes()).unwrap_or_default()
}

fn write_stat(to: u64, s: &stat) {
    #[repr(C)]
    struct X { dev: u64, ino: u64, nlink: u64, mode: u32, uid: u32, gid: u32, pad: u32, rdev: u64, size: i64,
        blksize: i64, blocks: i64, times: [i64; 6], unused: [i64; 3] }
    let x = X { dev: s.st_dev, ino: s.st_ino, nlink: s.st_nlink as u64, mode: s.st_mode, uid: s.st_uid, gid: s.st_gid,
        pad: 0, rdev: s.st_rdev, size: s.st_size, blksize: s.st_blksize as i64, blocks: s.st_blocks,
        times: [s.st_atime, s.st_atime_nsec, s.st_mtime, s.st_mtime_nsec, s.st_ctime, s.st_ctime_nsec], unused: [0; 3] };
    unsafe { (to as *mut X).write_unaligned(x) }
}

/// `epoll_event` has no padding on x86-64.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Event { events: u32, data: u64 }

/// Where the number of a new thread belongs in the guest's memory, or 0.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Tids { parent: u64, child: u64, clear: u64 }
impl Tids {
    /// To be called by the new thread, before it runs anything of the guest. The one that started it would be too late: a thread can be
    /// over by then and have put a 0 there, for which `pthread_join` waits.
    pub fn begin(self, tid: i32) { for a in [self.parent, self.child] { if a != 0 { unsafe { (a as *mut i32).write(tid) } } } }
    /// To be called by the thread when it is over.
    pub fn end(self) { thread_ended(self.clear) }
}

fn thread_ended(clear_tid: u64) {
    let set = CLEAR_TID.get();
    let a = if set != 0 { set } else { clear_tid };
    if a != 0 {
        unsafe {
            (*(a as *const std::sync::atomic::AtomicU32)).store(0, std::sync::atomic::Ordering::SeqCst);
            libc::syscall(SYS_futex, a, FUTEX_WAKE, i32::MAX, 0, 0, 0);
        }
    }
}

fn set_tls(c: &mut Cpu, tls: u64) -> Result<(), i64> {
    if narrow() { crate::narrow::set_thread_area(c, tls) } else { c.fs = tls; Ok(()) }
}

pub(crate) fn clone(c: &mut Cpu, flags: u64, stack: u64, ptid: u64, ctid: u64, tls: u64) -> i64 {
    const THREAD: u64 = 0x10000;
    let clear = if flags & CLONE_CHILD_CLEARTID as u64 != 0 { ctid } else { 0 };
    if flags & THREAD != 0 {
        let mut child = c.clone();
        child.gpr[0] = 0;
        child.gpr[4] = stack;
        if flags & CLONE_SETTLS as u64 != 0 { if let Err(e) = set_tls(&mut child, tls) { return e } }
        // From here on two threads share the memory.
        c.ordered = 1;
        child.ordered = 1;
        let to = |flag: i32, at: u64| if flags & flag as u64 != 0 { at } else { 0 };
        return (process().spawn)(child, Tids { parent: to(CLONE_PARENT_SETTID, ptid), child: to(CLONE_CHILD_SETTID, ctid), clear }) as i64;
    }
    // A process. vfork is done as fork, which only costs time.
    match (process().fork)() {
        0 => {
            if stack != 0 { c.gpr[4] = stack }
            if flags & CLONE_SETTLS as u64 != 0 { if let Err(e) = set_tls(c, tls) { return e } }
            if flags & CLONE_CHILD_SETTID as u64 != 0 { unsafe { (ctid as *mut i32).write(getpid()) } }
            CLEAR_TID.set(clear);
            0
        }
        -1 => -(errno() as i64),
        pid => {
            if flags & CLONE_PARENT_SETTID as u64 != 0 { unsafe { (ptid as *mut i32).write(pid) } }
            pid as i64
        }
    }
}

fn strings(mut p: u64) -> Vec<CString> {
    let mut v = Vec::new();
    unsafe {
        let next = |p: u64| if narrow() { (p as *const u32).read_unaligned() as u64 } else { (p as *const u64).read_unaligned() };
        while p != 0 && next(p) != 0 {
            v.push(CStr::from_ptr(next(p) as _).to_owned());
            p += if narrow() { 4 } else { 8 };
        }
    }
    v
}

fn execve(p: u64, argv: u64, envp: u64) -> i64 {
    let mut file = path(p);
    let mut args = strings(argv);
    let env = strings(envp);
    for _ in 0..4 {
        let mut head = [0u8; 256];
        let n = match std::fs::File::open(OsStr::from_bytes(file.as_bytes())).and_then(|mut f| f.read(&mut head)) {
            Ok(n) => n,
            Err(e) => return -(e.raw_os_error().unwrap_or(ENOENT) as i64),
        };
        if head.starts_with(b"#!") {
            let line = head[2..n].split(|b| *b == b'\n').next().unwrap_or(b"");
            let line = String::from_utf8_lossy(line).trim().to_string();
            let (prog, rest) = line.split_once(' ').unwrap_or((&line, ""));
            let mut new = vec![CString::new(prog).unwrap()];
            if !rest.is_empty() { new.push(CString::new(rest.trim()).unwrap()) }
            new.push(file);
            new.extend(args.drain(1.min(args.len())..));
            args = new;
            file = CString::new(host_path(Path::new(prog)).as_os_str().as_bytes()).unwrap();
            continue;
        }
        if n > 20 && head.starts_with(b"\x7fELF") && matches!((head[4], head[18]), (2, 62) | (1, 3)) {
            let mut new: Vec<CString> = process().again.iter().map(|s| CString::new(s.as_str()).unwrap()).collect();
            new.push(CString::from(c"--argv0"));
            new.push(args.first().cloned().unwrap_or_default());
            new.push(CString::from(c"--"));
            new.push(file);
            new.extend(args.drain(1.min(args.len())..));
            args = new;
            file = CString::from(c"/proc/self/exe");
        }
        break;
    }
    let ptrs = |v: &[CString]| v.iter().map(|s| s.as_ptr()).chain([std::ptr::null()]).collect::<Vec<_>>();
    unsafe { libc::execve(file.as_ptr(), ptrs(&args).as_ptr(), ptrs(&env).as_ptr()) };
    -(errno() as i64)
}

pub(crate) fn six(a: &[u64]) -> [u64; 6] {
    let mut r = [0; 6];
    r[..a.len()].copy_from_slice(a);
    r
}
/// What can be an argument of a system call.
pub(crate) trait Arg { fn arg(self) -> u64; }
impl Arg for u64 { fn arg(self) -> u64 { self } }
impl Arg for i64 { fn arg(self) -> u64 { self as u64 } }
impl Arg for i32 { fn arg(self) -> u64 { self as i64 as u64 } }
impl Arg for usize { fn arg(self) -> u64 { self as u64 } }
impl<T> Arg for *const T { fn arg(self) -> u64 { self as u64 } }
impl<T> Arg for *mut T { fn arg(self) -> u64 { self as u64 } }


/// Do the system call in `c`, whose `rip` is already after it.
pub fn syscall(c: &mut Cpu) -> Flow {
    let n = c.gpr[0];
    let (r, flow) = if narrow() { crate::narrow::call(c, n as u32) } else { call(c, n, [c.gpr[7], c.gpr[6], c.gpr[2], c.gpr[10], c.gpr[8], c.gpr[9]]) };
    let Some(r) = r else { return flow };
    c.gpr[0] = if narrow() { r as u32 as u64 } else { r as u64 };
    if c.pending != 0 { signal::deliver(c, (r == -(EINTR as i64)).then_some(n)) }
    flow
}

pub(crate) fn unknown(n: u64) -> i64 {
    if std::env::var_os("SPHYRNA_TRACE").is_some() { eprintln!("sphyrna: system call {n} is not implemented") }
    -(ENOSYS as i64)
}

/// A call by its number on x86-64. No result: the registers are what they have to be.
pub(crate) fn call(c: &mut Cpu, n: u64, [a, b, d, e, f, g]: [u64; 6]) -> (Option<i64>, Flow) {
    let mut flow = Flow::Next;
    // SAFETY: the guest has the rights of this process; see section 8 of the design.
    // One expression, so that a path made for an argument lives until the call is over.
    macro_rules! host {
        ($nr:expr $(, $x:expr)*) => { signal::svc($nr, six(&[$(Arg::arg($x)),*])) };
    }
    const CWD: i64 = AT_FDCWD as i64;
    let wx = |prot: u64| prot as i32 & (PROT_WRITE | PROT_EXEC) == PROT_WRITE | PROT_EXEC;
    let r: i64 = match n {
        0 => host!(SYS_read, a, b, d),
        1 => host!(SYS_write, a, b, d),
        2 => library(a, b).unwrap_or_else(|| host!(SYS_openat, CWD, path(a).as_ptr(), open_flags(b), d)),
        3 => host!(SYS_close, a),
        4 | 6 | 5 | 262 => unsafe {
            let mut s: stat = std::mem::zeroed();
            let (r, to) = match n {
                5 => (fstat(a as i32, &mut s), b),
                262 => (fstatat(a as i32, path(b).as_ptr(), &mut s, e as i32), d),
                _ => (fstatat(AT_FDCWD, path(a).as_ptr(), &mut s, if n == 6 { AT_SYMLINK_NOFOLLOW } else { 0 }), b),
            };
            if r == 0 { write_stat(to, &s); 0 } else { -(errno() as i64) }
        },
        7 => {
            let t = timespec { tv_sec: d as i32 as i64 / 1000, tv_nsec: d as i32 as i64 % 1000 * 1_000_000 };
            host!(SYS_ppoll, a, b, if (d as i32) < 0 { std::ptr::null() } else { &t as *const _ }, 0, 8)
        }
        8 => host!(SYS_lseek, a, b, d),
        9 => {
            let r = map(a, b, d as i32, e as i32, f as i32, g as i64);
            if e as i32 & MAP_SHARED != 0 && d as i32 & PROT_WRITE != 0 && c.ordered == 0 && r > 0 {
                // Another process may share it.
                c.ordered = 1;
                flow = Flow::CodeChanged(0, u64::MAX, false);
            } else if r > 0 && d as i32 & (PROT_EXEC | PROT_WRITE) == PROT_EXEC && f as i32 >= 0 && !narrow() { flow = Flow::Mapped(r as u64, up(b), f as i32, g)
            } else if r > 0 { flow = Flow::CodeChanged(r as u64, up(b), wx(d)) }
            r
        }
        10 => {
            let p = if d as i32 & PROT_EXEC != 0 { d as i32 & !PROT_EXEC | PROT_READ } else { d as i32 };
            flow = Flow::CodeChanged(a, up(b), wx(d));
            host!(SYS_mprotect, a, b, p)
        }
        11 => { flow = Flow::CodeChanged(a, up(b), false); unmap(a, b, || host!(SYS_munmap, a, b)) }
        12 => brk(a) as i64,
        13 => signal::sigaction(a, b, d),
        14 => signal::sigprocmask(a, b, d),
        15 => { signal::sigreturn(c); return (None, Flow::Next) }
        16 => host!(SYS_ioctl, a, b, d),
        17 => host!(SYS_pread64, a, b, d, e),
        18 => host!(SYS_pwrite64, a, b, d, e),
        19 => host!(SYS_readv, a, b, d),
        20 => host!(SYS_writev, a, b, d),
        21 => host!(SYS_faccessat, CWD, path(a).as_ptr(), b),
        22 => host!(SYS_pipe2, a, 0),
        23 => {
            let mut t = timespec { tv_sec: 0, tv_nsec: 0 };
            if f != 0 { unsafe { let v = *(f as *const [i64; 2]); t = timespec { tv_sec: v[0], tv_nsec: v[1] * 1000 } } }
            host!(SYS_pselect6, a, b, d, e, if f == 0 { std::ptr::null() } else { &t as *const _ }, 0)
        }
        24 => host!(SYS_sched_yield),
        25 => {
            flow = Flow::CodeChanged(a, up(b), false);
            if narrow() {
                let r = remap(a, b, d, e as i32, f, |flags, to| host!(SYS_mremap, a, b, d, flags, to));
                // Code can have moved as well.
                if r > 0 { flow = Flow::Moved(a, up(b), r as u64, up(d)) }
                r
            } else if e as i32 & (MREMAP_MAYMOVE | MREMAP_FIXED) == MREMAP_MAYMOVE && up(d) > up(b) {
                // Grow in place, or choose the new place ourselves, below 2^47.
                match host!(SYS_mremap, a, b, d, 0) {
                    r if r > 0 => r,
                    _ => match map(0, d, 0, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0) {
                        to if to > 0 => host!(SYS_mremap, a, b, d, MREMAP_MAYMOVE | MREMAP_FIXED, to),
                        e => e,
                    },
                }
            } else { host!(SYS_mremap, a, b, d, e, f) }
        }
        26 => host!(SYS_msync, a, b, d),
        27 => host!(SYS_mincore, a, b, d),
        28 => host!(SYS_madvise, a, b, d),
        32 => host!(SYS_dup, a),
        33 if a == b => match host!(SYS_fcntl, a, F_GETFD) { r if r < 0 => r, _ => b as i64 },
        33 => host!(SYS_dup3, a, b, 0),
        34 => host!(SYS_ppoll, 0, 0, 0, 0, 8),
        35 => host!(SYS_nanosleep, a, b),
        36 => host!(SYS_getitimer, a, b),
        37 => unsafe { alarm(a as u32) as i64 },
        38 => host!(SYS_setitimer, a, b, d),
        39 => host!(SYS_getpid),
        40 => host!(SYS_sendfile, a, b, d, e),
        41 => host!(SYS_socket, a, b, d),
        42 => host!(SYS_connect, a, b, d),
        43 => host!(SYS_accept, a, b, d),
        44 => host!(SYS_sendto, a, b, d, e, f, g),
        45 => host!(SYS_recvfrom, a, b, d, e, f, g),
        46 => host!(SYS_sendmsg, a, b, d),
        47 => host!(SYS_recvmsg, a, b, d),
        48 => host!(SYS_shutdown, a, b),
        49 => host!(SYS_bind, a, b, d),
        50 => host!(SYS_listen, a, b),
        51 => host!(SYS_getsockname, a, b, d),
        52 => host!(SYS_getpeername, a, b, d),
        53 => host!(SYS_socketpair, a, b, d, e),
        54 => host!(SYS_setsockopt, a, b, d, e, f),
        55 => host!(SYS_getsockopt, a, b, d, e, f),
        56 => {
            let was = c.ordered;
            let r = clone(c, a, b, d, e, f);
            if c.ordered != was { flow = Flow::CodeChanged(0, u64::MAX, false) }
            r
        }
        57 | 58 => clone(c, 0, 0, 0, 0, 0),
        59 => execve(a, b, d),
        60 => return (None, Flow::ThreadExit),
        61 => host!(SYS_wait4, a as i32 as i64, b, d, e),
        62 => host!(SYS_kill, a, b),
        63 => unsafe {
            let r = host!(SYS_uname, a);
            let m = if narrow() { &b"i686\0"[..] } else { &b"x86_64\0"[..] };
            if r == 0 { std::ptr::copy_nonoverlapping(m.as_ptr(), (a + 65 * 4) as *mut u8, m.len()) }
            r
        },
        72 => match b as i32 {
            F_GETFL => match host!(SYS_fcntl, a, b) { r if r < 0 => r, r => open_flags(r as u64) as i64 },
            F_SETFL => host!(SYS_fcntl, a, b, open_flags(d)),
            _ => host!(SYS_fcntl, a, b, d),
        },
        73 => host!(SYS_flock, a, b),
        74 => host!(SYS_fsync, a),
        75 => host!(SYS_fdatasync, a),
        76 => host!(SYS_truncate, path(a).as_ptr(), b),
        77 => host!(SYS_ftruncate, a, b),
        79 => host!(SYS_getcwd, a, b),
        80 => host!(SYS_chdir, path(a).as_ptr()),
        81 => host!(SYS_fchdir, a),
        82 => host!(SYS_renameat2, CWD, path(a).as_ptr(), CWD, path(b).as_ptr(), 0),
        83 => host!(SYS_mkdirat, CWD, path(a).as_ptr(), b),
        84 => host!(SYS_unlinkat, CWD, path(a).as_ptr(), AT_REMOVEDIR),
        85 => host!(SYS_openat, CWD, path(a).as_ptr(), O_CREAT | O_WRONLY | O_TRUNC, b),
        86 => host!(SYS_linkat, CWD, path(a).as_ptr(), CWD, path(b).as_ptr(), 0),
        87 => host!(SYS_unlinkat, CWD, path(a).as_ptr(), 0),
        88 => host!(SYS_symlinkat, a, CWD, path(b).as_ptr()),
        89 | 267 => {
            let (dir, p, buf, len) = if n == 89 { (CWD, a, b, d) } else { (a as i64, b, d, e) };
            let is_exe = p != 0 && unsafe { CStr::from_ptr(p as _) }.to_bytes() == b"/proc/self/exe";
            if is_exe {
                let t = process().exe.as_os_str().as_bytes();
                let l = t.len().min(len as usize);
                unsafe { std::ptr::copy_nonoverlapping(t.as_ptr(), buf as *mut u8, l) }
                l as i64
            } else { host!(SYS_readlinkat, dir, path(p).as_ptr(), buf, len) }
        }
        90 => host!(SYS_fchmodat, CWD, path(a).as_ptr(), b),
        91 => host!(SYS_fchmod, a, b),
        92 => host!(SYS_fchownat, CWD, path(a).as_ptr(), b, d, 0),
        93 => host!(SYS_fchown, a, b, d),
        94 => host!(SYS_fchownat, CWD, path(a).as_ptr(), b, d, AT_SYMLINK_NOFOLLOW),
        95 => host!(SYS_umask, a),
        96 => host!(SYS_gettimeofday, a, b),
        97 => host!(SYS_prlimit64, 0, a, 0, b),
        98 => host!(SYS_getrusage, a, b),
        99 => host!(SYS_sysinfo, a),
        100 => host!(SYS_times, a),
        102 => host!(SYS_getuid),
        104 => host!(SYS_getgid),
        105 => host!(SYS_setuid, a),
        106 => host!(SYS_setgid, a),
        107 => host!(SYS_geteuid),
        108 => host!(SYS_getegid),
        109 => host!(SYS_setpgid, a, b),
        110 => host!(SYS_getppid),
        111 => host!(SYS_getpgid, 0),
        112 => host!(SYS_setsid),
        115 => host!(SYS_getgroups, a, b),
        118 => host!(SYS_getresuid, a, b, d),
        120 => host!(SYS_getresgid, a, b, d),
        121 => host!(SYS_getpgid, a),
        124 => host!(SYS_getsid, a),
        127 => host!(SYS_rt_sigpending, a, b),
        128 => host!(SYS_rt_sigtimedwait, a, b, d, e),
        130 => host!(SYS_rt_sigsuspend, a, b),
        131 => signal::sigaltstack(c, a, b),
        113 => host!(SYS_setreuid, a, b),
        114 => host!(SYS_setregid, a, b),
        116 => host!(SYS_setgroups, a, b),
        117 => host!(SYS_setresuid, a, b, d),
        119 => host!(SYS_setresgid, a, b, d),
        122 => host!(SYS_setfsuid, a),
        123 => host!(SYS_setfsgid, a),
        125 => host!(SYS_capget, a, b),
        126 => host!(SYS_capset, a, b),
        129 => host!(SYS_rt_sigqueueinfo, a, b, d),
        132 | 235 => {
            let t = two_times(b, if n == 132 { 0 } else { 1000 });
            host!(SYS_utimensat, CWD, path(a).as_ptr(), t.as_ref().map_or(std::ptr::null(), |t| t.as_ptr()), 0)
        }
        133 => host!(SYS_mknodat, CWD, path(a).as_ptr(), b, d),
        135 => host!(SYS_personality, a),
        137 => host!(SYS_statfs, path(a).as_ptr(), b),
        138 => host!(SYS_fstatfs, a, b),
        140 => host!(SYS_getpriority, a, b),
        141 => host!(SYS_setpriority, a, b, d),
        142 => host!(SYS_sched_setparam, a, b),
        143 => host!(SYS_sched_getparam, a, b),
        144 => host!(SYS_sched_setscheduler, a, b, d),
        145 => host!(SYS_sched_getscheduler, a),
        146 => host!(SYS_sched_get_priority_max, a),
        147 => host!(SYS_sched_get_priority_min, a),
        148 => host!(SYS_sched_rr_get_interval, a, b),
        149 => host!(SYS_mlock, a, b),
        150 => host!(SYS_munlock, a, b),
        151 => host!(SYS_mlockall, a),
        152 => host!(SYS_munlockall),
        157 => host!(SYS_prctl, a, b, d, e, f),
        158 => match a {
            0x1001 => { c.gs = b; 0 }
            0x1002 => { c.fs = b; 0 }
            0x1003 => { unsafe { (b as *mut u64).write_unaligned(c.fs) }; 0 }
            0x1004 => { unsafe { (b as *mut u64).write_unaligned(c.gs) }; 0 }
            _ => -(EINVAL as i64),
        },
        160 => host!(SYS_prlimit64, 0, a, b, 0),
        161 => host!(SYS_chroot, path(a).as_ptr()),
        162 => host!(SYS_sync),
        164 => host!(SYS_settimeofday, a, b),
        165 => host!(SYS_mount, path(a).as_ptr(), path(b).as_ptr(), d, e, f),
        166 => host!(SYS_umount2, path(a).as_ptr(), b),
        170 => host!(SYS_sethostname, a, b),
        186 => host!(SYS_gettid),
        187 => host!(SYS_readahead, a, b, d),
        188 => host!(SYS_setxattr, path(a).as_ptr(), b, d, e, f),
        189 => host!(SYS_lsetxattr, path(a).as_ptr(), b, d, e, f),
        190 => host!(SYS_fsetxattr, a, b, d, e, f),
        191 => host!(SYS_getxattr, path(a).as_ptr(), b, d, e),
        192 => host!(SYS_lgetxattr, path(a).as_ptr(), b, d, e),
        193 => host!(SYS_fgetxattr, a, b, d, e),
        194 => host!(SYS_listxattr, path(a).as_ptr(), b, d),
        195 => host!(SYS_llistxattr, path(a).as_ptr(), b, d),
        196 => host!(SYS_flistxattr, a, b, d),
        197 => host!(SYS_removexattr, path(a).as_ptr(), b),
        198 => host!(SYS_lremovexattr, path(a).as_ptr(), b),
        199 => host!(SYS_fremovexattr, a, b),
        200 => host!(SYS_tkill, a, b),
        201 => unsafe { time(a as *mut _) },
        202 => host!(SYS_futex, a, b, d, e, f, g),
        203 => host!(SYS_sched_setaffinity, a, b, d),
        204 => host!(SYS_sched_getaffinity, a, b, d),
        213 => host!(SYS_epoll_create1, 0),
        217 => host!(SYS_getdents64, a, b, d),
        218 => { CLEAR_TID.set(a); host!(SYS_gettid) }
        221 => host!(SYS_fadvise64, a, b, d, e),
        222 => host!(SYS_timer_create, a, b, d),
        223 => host!(SYS_timer_settime, a, b, d, e),
        224 => host!(SYS_timer_gettime, a, b),
        225 => host!(SYS_timer_getoverrun, a),
        226 => host!(SYS_timer_delete, a),
        227 => host!(SYS_clock_settime, a, b),
        228 => unsafe { if clock_gettime(a as i32, b as *mut _) == 0 { 0 } else { -(errno() as i64) } },
        229 => host!(SYS_clock_getres, a, b),
        230 => host!(SYS_clock_nanosleep, a, b, d, e),
        231 => return (None, Flow::Exit(a as i32)),
        232 | 281 => {
            let count = (d as i32).clamp(0, 1024) as usize;
            let mut buf = vec![epoll_event { events: 0, u64: 0 }; count];
            let r = host!(SYS_epoll_pwait, a, buf.as_mut_ptr(), count, e as i32 as i64, if n == 281 { f } else { 0 }, 8);
            for k in 0..r.max(0) as usize {
                unsafe { (b as *mut Event).add(k).write_unaligned(Event { events: buf[k].events, data: buf[k].u64 }) }
            }
            r
        }
        233 => {
            let ev = if e != 0 { unsafe { (e as *const Event).read_unaligned() } } else { Event { events: 0, data: 0 } };
            let ev = epoll_event { events: ev.events, u64: ev.data };
            host!(SYS_epoll_ctl, a, b, d, &ev as *const _)
        }
        234 => host!(SYS_tgkill, a, b, d),
        247 => host!(SYS_waitid, a, b, d, e, f),
        253 => host!(SYS_inotify_init1, 0),
        254 => host!(SYS_inotify_add_watch, a, path(b).as_ptr(), d),
        255 => host!(SYS_inotify_rm_watch, a, b),
        257 => library(b, d).unwrap_or_else(|| host!(SYS_openat, a as i32 as i64, path(b).as_ptr(), open_flags(d), e)),
        258 => host!(SYS_mkdirat, a as i32 as i64, path(b).as_ptr(), d),
        259 => host!(SYS_mknodat, a as i32 as i64, path(b).as_ptr(), d, e),
        260 => host!(SYS_fchownat, a as i32 as i64, path(b).as_ptr(), d, e, f),
        263 => host!(SYS_unlinkat, a as i32 as i64, path(b).as_ptr(), d),
        264 => host!(SYS_renameat2, a as i32 as i64, path(b).as_ptr(), d as i32 as i64, path(e).as_ptr(), 0),
        265 => host!(SYS_linkat, a as i32 as i64, path(b).as_ptr(), d as i32 as i64, path(e).as_ptr(), f),
        266 => host!(SYS_symlinkat, a, b as i32 as i64, path(d).as_ptr()),
        268 => host!(SYS_fchmodat, a as i32 as i64, path(b).as_ptr(), d),
        269 => host!(SYS_faccessat, a as i32 as i64, path(b).as_ptr(), d),
        270 => host!(SYS_pselect6, a, b, d, e, f, g),
        271 => host!(SYS_ppoll, a, b, d, e, f),
        273 => 0,
        275 => host!(SYS_splice, a, b, d, e, f, g),
        276 => host!(SYS_tee, a, b, d, e),
        277 => host!(SYS_sync_file_range, a, b, d, e),
        278 => host!(SYS_vmsplice, a, b, d, e),
        280 => {
            let p = path(b);
            host!(SYS_utimensat, a as i32 as i64, if b == 0 { std::ptr::null() } else { p.as_ptr() }, d, e)
        }
        282 => host!(SYS_signalfd4, a, b, d, 0),
        283 => host!(SYS_timerfd_create, a, open_flags(b)),
        284 => host!(SYS_eventfd2, a, 0),
        285 => host!(SYS_fallocate, a, b, d, e),
        286 => host!(SYS_timerfd_settime, a, b, d, e),
        287 => host!(SYS_timerfd_gettime, a, b),
        289 => host!(SYS_signalfd4, a, b, d, open_flags(e)),
        288 => host!(SYS_accept4, a, b, d, e),
        290 => host!(SYS_eventfd2, a, b),
        291 => host!(SYS_epoll_create1, a),
        292 => host!(SYS_dup3, a, b, open_flags(d)),
        293 => host!(SYS_pipe2, a, open_flags(b)),
        294 => host!(SYS_inotify_init1, open_flags(a)),
        299 => host!(SYS_recvmmsg, a, b, d, e, f),
        307 => host!(SYS_sendmmsg, a, b, d, e),
        309 => host!(SYS_getcpu, a, b),
        314 => host!(SYS_sched_setattr, a, b, d),
        315 => host!(SYS_sched_getattr, a, b, d, e),
        324 => host!(SYS_membarrier, a, b, d),
        326 => host!(SYS_copy_file_range, a, b, d, e, f, g),
        295 => host!(SYS_preadv, a, b, d, e, f),
        296 => host!(SYS_pwritev, a, b, d, e, f),
        302 => host!(SYS_prlimit64, a, b, d, e),
        316 => host!(SYS_renameat2, a as i32 as i64, path(b).as_ptr(), d as i32 as i64, path(e).as_ptr(), f),
        318 => host!(SYS_getrandom, a, b, d),
        319 => host!(SYS_memfd_create, a, b),
        332 => host!(SYS_statx, a as i32 as i64, path(b).as_ptr(), d, e, f),
        436 => host!(SYS_close_range, a, b, d),
        439 => host!(SYS_faccessat2, a as i32 as i64, path(b).as_ptr(), d, e),
        // rseq and clone3: programs fall back to older calls.
        334 | 435 => -(ENOSYS as i64),
        _ => unknown(n),
    };
    (Some(r), flow)
}
/// The times that older calls take, for `utimensat`. 0 stands for now.
pub(crate) fn two_times(at: u64, unit: i64) -> Option<[timespec; 2]> {
    if at == 0 { return None }
    let v = unsafe { (at as *const [i64; 4]).read_unaligned() };
    Some(if unit == 0 { [timespec { tv_sec: v[0], tv_nsec: 0 }, timespec { tv_sec: v[1], tv_nsec: 0 }] }
        else { [timespec { tv_sec: v[0], tv_nsec: v[1] * unit }, timespec { tv_sec: v[2], tv_nsec: v[3] * unit }] })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `struct stat` as programs for x86-64 have it.
    #[test]
    fn file_status() {
        let mut s: stat = unsafe { std::mem::zeroed() };
        (s.st_dev, s.st_ino, s.st_nlink, s.st_mode, s.st_uid, s.st_gid, s.st_rdev) = (1, 2, 3, 4, 5, 6, 7);
        (s.st_size, s.st_blksize, s.st_blocks, s.st_atime, s.st_mtime_nsec, s.st_ctime) = (8, 9, 10, 11, 12, 13);
        let mut b = [0xffu8; 160];
        write_stat(b.as_mut_ptr() as u64, &s);
        let long = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let short = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        assert_eq!([0, 8, 16, 40, 48, 56, 64, 72, 96, 104].map(long), [1, 2, 3, 7, 8, 9, 10, 11, 12, 13]);
        assert_eq!([24, 28, 32, 36].map(short), [4, 5, 6, 0]);
        assert!(b[120..144].iter().all(|b| *b == 0) && b[144..].iter().all(|b| *b == 0xff));
    }

    #[test]
    fn lists_of_strings() {
        let (a, b) = (c"one", c"two words");
        let v = [a.as_ptr() as u64, b.as_ptr() as u64, 0, 1];
        assert_eq!(strings(v.as_ptr() as u64), [a.to_owned(), b.to_owned()]);
        assert!(strings(0).is_empty() && strings(&raw const v[2] as u64).is_empty());
        assert_eq!(size_of::<Event>(), 12);
    }

    /// The heap grows and shrinks, and what comes back is empty.
    #[test]
    fn heap() {
        set_brk(0x5000_0000_0001).unwrap();
        let start = brk(0);
        assert_eq!((start & 4095, brk(start - 1), brk(start + (1 << 33))), (0, start, start));
        assert_eq!(brk(start + 5000), start + 5000);
        let p = (start + 4096) as *mut u8;
        // SAFETY: the heap has two pages now.
        unsafe { p.write(7); assert_eq!(p.read(), 7) }
        assert_eq!(brk(start + 10), start + 10);
        assert_eq!(brk(start + 5000), start + 5000);
        // SAFETY: as above.
        unsafe { assert_eq!(p.read(), 0) }
    }
}
