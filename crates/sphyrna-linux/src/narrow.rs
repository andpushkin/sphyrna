//! System calls of 32-bit programs. They have numbers of their own, and everything in their structures that is a `long` or a
//! pointer has 4 bytes, and 64-bit numbers stand at multiples of 4. Calls without any of that are done like those for x86-64.
use crate::mem::{errno, place, PAGE};
use crate::numbers::open_flags;
use crate::syscall::{call as wide, clone, path, six, unknown, Arg, Flow};
use crate::{narrow_signal, signal};
use libc::*;
use sphyrna_x86::segments::{self, FIRST_TLS, LOCAL};
use sphyrna_x86::Cpu;
use std::collections::HashMap;
use std::sync::Mutex;

// SAFETY, for all of this file: the guest has the rights of this process; see section 8 of the design.
pub(crate) fn get<T: Copy>(a: u64) -> T { unsafe { (a as *const T).read_unaligned() } }
pub(crate) fn put<T>(a: u64, v: T) { unsafe { (a as *mut T).write_unaligned(v) } }
/// A signed number with 32 bits, as 64.
fn sx(v: u64) -> u64 { v as u32 as i32 as i64 as u64 }
/// A 64-bit number in two registers.
fn two(low: u64, high: u64) -> u64 { low & 0xffff_ffff | high << 32 }
/// User and group numbers once had 16 bits, and all of them meant nobody.
fn id16(v: u64) -> u64 { if v as u16 == 0xffff { u32::MAX as u64 } else { v & 0xffff } }
fn result(r: i32) -> i64 { if r < 0 { -(errno() as i64) } else { r as i64 } }

macro_rules! host {
    ($nr:expr $(, $x:expr)*) => { signal::svc($nr, six(&[$(Arg::arg($x)),*])) };
}

// Times: seconds, and then nanoseconds or microseconds.
type Small = [i32; 2];
fn time_in(a: u64, unit: i64) -> Option<timespec> { (a != 0).then(|| { let t: Small = get(a); timespec { tv_sec: t[0] as i64, tv_nsec: t[1] as i64 * unit } }) }
fn time_out(a: u64, t: &timespec) { if a != 0 { put::<Small>(a, [t.tv_sec as i32, t.tv_nsec as i32]) } }
fn or_null<T>(t: &Option<T>) -> *const T { t.as_ref().map_or(std::ptr::null(), |t| t) }
/// Four numbers: what `setitimer` and timers take.
fn four_in(a: u64) -> Option<[i64; 4]> { (a != 0).then(|| get::<[i32; 4]>(a).map(i64::from)) }
fn four_out(a: u64, v: &[i64; 4]) { if a != 0 { put(a, v.map(|v| v as i32)) } }

fn stat64_out(a: u64, s: &stat) {
    let mut w = [0u32; 24];
    let mut wide = |k: usize, v: u64| (w[k], w[k + 1]) = (v as u32, (v >> 32) as u32);
    wide(0, s.st_dev); wide(8, s.st_rdev); wide(11, s.st_size as u64); wide(14, s.st_blocks as u64); wide(22, s.st_ino);
    (w[3], w[4], w[5], w[6], w[7], w[13]) = (s.st_ino as u32, s.st_mode, s.st_nlink, s.st_uid, s.st_gid, s.st_blksize as u32);
    for (k, v) in [s.st_atime, s.st_atime_nsec, s.st_mtime, s.st_mtime_nsec, s.st_ctime, s.st_ctime_nsec].into_iter().enumerate() { w[16 + k] = v as u32 }
    put(a, w)
}
/// The same for programs from before large files.
fn stat_out(a: u64, s: &stat) -> i64 {
    if s.st_size > i32::MAX as i64 { return -(EOVERFLOW as i64) }
    let mut w = [0u32; 16];
    (w[0], w[1], w[2], w[3]) = (s.st_dev as u32, s.st_ino as u32, s.st_mode & 0xffff | s.st_nlink << 16, s.st_uid & 0xffff | s.st_gid << 16);
    (w[4], w[5], w[6], w[7]) = (s.st_rdev as u32, s.st_size as u32, s.st_blksize as u32, s.st_blocks as u32);
    for (k, v) in [s.st_atime, s.st_atime_nsec, s.st_mtime, s.st_mtime_nsec, s.st_ctime, s.st_ctime_nsec].into_iter().enumerate() { w[8 + k] = v as u32 }
    put(a, w);
    0
}
fn stat_of(dir: u64, p: Option<u64>, flags: i32) -> Result<stat, i64> {
    let mut s: stat = unsafe { std::mem::zeroed() };
    let r = unsafe { match p { Some(p) => fstatat(dir as i32, path(p).as_ptr(), &mut s, flags), None => fstat(dir as i32, &mut s) } };
    if r == 0 { Ok(s) } else { Err(-(errno() as i64)) }
}
fn statfs_out(a: u64, s: &[u64; 15], large: bool) -> i64 {
    // On arm64: type, block size, blocks, free, available, files, free files, identity, length of names, fragment size, flags.
    let mut w = vec![s[0] as u32, s[1] as u32];
    for v in &s[2..7] {
        if large { w.extend([*v as u32, (*v >> 32) as u32]) } else { w.push(if *v == u64::MAX { u32::MAX } else { (*v).min(u32::MAX as u64 - 1) as u32 }) }
    }
    w.extend([s[7] as u32, (s[7] >> 32) as u32, s[8] as u32, s[9] as u32, s[10] as u32, 0, 0, 0, 0]);
    for (k, v) in w.into_iter().enumerate() { put(a + 4 * k as u64, v) }
    0
}
fn usage_out(a: u64, u: &[i64; 18]) { if a != 0 { put(a, u.map(|v| v as i32)) } }

/// Where reading a directory goes on is a number of 63 bits in some file systems, and here it has to be one of 31. So large ones are
/// kept here, and the program gets a place in this list. The oldest are forgotten.
struct Places { all: Vec<u64>, next: usize, known: HashMap<u64, u32> }
static PLACES: Mutex<Option<Places>> = Mutex::new(None);
const FIRST_PLACE: u32 = 0x7000_0000;
const MANY_PLACES: usize = 1 << 20;
fn place_out(at: u64) -> u32 {
    if at < FIRST_PLACE as u64 { return at as u32 }
    let mut p = PLACES.lock().unwrap();
    let p = p.get_or_insert_with(|| Places { all: vec![], next: 0, known: HashMap::new() });
    if let Some(k) = p.known.get(&at) { return *k }
    let k = p.next;
    p.next = (k + 1) % MANY_PLACES;
    if k == p.all.len() { p.all.push(at) } else { p.known.remove(&std::mem::replace(&mut p.all[k], at)); }
    p.known.insert(at, FIRST_PLACE + k as u32);
    FIRST_PLACE + k as u32
}
/// Back again, if it is a directory.
fn seek(fd: u64, to: i64, from: u64) -> i64 {
    let k = to - FIRST_PLACE as i64;
    let mut to = to;
    if from == SEEK_SET as u64 && (0..MANY_PLACES as i64).contains(&k) && stat_of(fd, None, 0).is_ok_and(|s| s.st_mode & S_IFMT == S_IFDIR) {
        if let Some(at) = PLACES.lock().unwrap().as_ref().and_then(|p| p.all.get(k as usize)) { to = *at as i64 }
    }
    let r = host!(SYS_lseek, fd, to, from);
    if r >= FIRST_PLACE as i64 && stat_of(fd, None, 0).is_ok_and(|s| s.st_mode & S_IFMT == S_IFDIR) { place_out(r as u64) as i64 } else { r }
}
/// What is in a directory: number, place of the next, length of this entry, kind, and name. Once the kind came last.
fn entries(fd: u64, to: u64, size: u64, old: bool) -> i64 {
    let r = host!(SYS_getdents64, fd, to, size);
    let (mut at, mut out) = (0, 0);
    while (at as i64) < r {
        let e = to + at;
        let (ino, next, len): (u64, u64, u16) = (get(e), get(e + 8), get(e + 16));
        at += len as u64;
        if !old { put(e + 8, place_out(next) as u64); continue }
        let (kind, from): (u8, *const u8) = (get(e + 18), (e + 19) as _);
        // This is never longer than what it was, so the entries can be changed where they are.
        unsafe {
            let n = strlen(from.cast());
            let d = to + out;
            std::ptr::copy(from, (d + 10) as *mut u8, n + 1);
            let len = (10 + n as u64 + 2 + 3) & !3;
            put(d, ino as u32); put(d + 4, place_out(next)); put(d + 8, len as u16); put(d + len - 1, kind);
            out += len;
        }
    }
    if old && r > 0 { out as i64 } else { r }
}

fn vectors(a: u64, n: u64) -> Vec<iovec> {
    (0..n.min(1024)).map(|k| { let [base, len]: [u32; 2] = get(a + 8 * k); iovec { iov_base: base as u64 as _, iov_len: len as usize } }).collect()
}

/// Notes that go with a message, from 12 bytes before each and 4 as the unit to 16 and 8, or the other way.
fn notes(from: &[u8], narrow: bool) -> Vec<u8> {
    let (head, unit, to_head, to_unit) = if narrow { (12, 4, 16, 8) } else { (16, 8, 12, 4) };
    let (mut at, mut out) = (0, Vec::new());
    while at + head <= from.len() {
        let len = if narrow { u32::from_le_bytes(from[at..at + 4].try_into().unwrap()) as usize } else { u64::from_le_bytes(from[at..at + 8].try_into().unwrap()) as usize };
        if len < head || at + len > from.len() { break }
        let kind = &from[at + head - 8..at + head];
        let mut data = from[at + head..at + len].to_vec();
        // The time when it came is the one thing in here that has `long` in it.
        if !narrow && kind == [1, 0, 0, 0, 29, 0, 0, 0] && data.len() == 16 { data.copy_within(8..12, 4); data.truncate(8) }
        let size = (to_head + data.len()) as u64;
        out.extend(if narrow { size.to_le_bytes().to_vec() } else { (size as u32).to_le_bytes().to_vec() });
        out.extend(kind);
        out.extend(data);
        while out.len() % to_unit != 0 { out.push(0) }
        at += len.next_multiple_of(unit);
    }
    out
}
fn message(fd: u64, at: u64, flags: u64, send: bool) -> i64 {
    let [name, name_len, iov, iov_len, control, control_len, _]: [u32; 7] = get(at);
    let mut v = vectors(iov as u64, iov_len as u64);
    let mut extra = if control_len == 0 { vec![] } else if send {
        notes(unsafe { std::slice::from_raw_parts(control as u64 as *const u8, control_len as usize) }, true)
    } else { vec![0; control_len as usize * 2 + 16] };
    let mut m: msghdr = unsafe { std::mem::zeroed() };
    (m.msg_name, m.msg_namelen, m.msg_iov, m.msg_iovlen) = (name as u64 as _, name_len, v.as_mut_ptr(), v.len() as _);
    (m.msg_control, m.msg_controllen) = (if extra.is_empty() { std::ptr::null_mut() } else { extra.as_mut_ptr() as _ }, extra.len() as _);
    if send { return host!(SYS_sendmsg, fd, &raw const m, flags) }
    let r = host!(SYS_recvmsg, fd, &raw mut m, flags);
    if r >= 0 {
        let mut got = notes(&extra[..m.msg_controllen as usize], false);
        if got.len() > control_len as usize { m.msg_flags |= MSG_CTRUNC; got.truncate(control_len as usize) }
        unsafe { std::ptr::copy_nonoverlapping(got.as_ptr(), control as u64 as *mut u8, got.len()) }
        put(at + 4, m.msg_namelen);
        put(at + 20, got.len() as u32);
        put(at + 24, m.msg_flags);
    }
    r
}
/// Several messages with one call, each with the number of its bytes behind it.
fn messages(fd: u64, at: u64, n: u64, flags: u64, send: bool) -> i64 {
    const WAIT_FOR_ONE: u64 = 0x1_0000;
    let mut f = flags & !WAIT_FOR_ONE;
    for k in 0..n {
        let m = at + 32 * k;
        let r = message(fd, m, f, send);
        if r < 0 { return if k == 0 { r } else { k as i64 } }
        put(m + 28, r as u32);
        if flags & WAIT_FOR_ONE != 0 { f |= MSG_DONTWAIT as u64 }
    }
    n as i64
}
fn set_option(fd: u64, level: u64, name: u64, v: u64, len: u64) -> i64 {
    match (level as i32, name as i32) {
        (SOL_SOCKET, SO_RCVTIMEO | SO_SNDTIMEO) if len == 8 => { let t: [i64; 2] = get::<Small>(v).map(i64::from); host!(SYS_setsockopt, fd, level, name, &raw const t, 16) }
        (SOL_SOCKET, SO_ATTACH_FILTER | SO_ATTACH_REUSEPORT_CBPF) if len == 8 => { let [n, p]: [u32; 2] = get(v); let f = [n as u64 & 0xffff, p as u64]; host!(SYS_setsockopt, fd, level, name, &raw const f, 16) }
        _ => host!(SYS_setsockopt, fd, level, name, v, len),
    }
}
fn get_option(fd: u64, level: u64, name: u64, v: u64, len: u64) -> i64 {
    if level as i32 == SOL_SOCKET && matches!(name as i32, SO_RCVTIMEO | SO_SNDTIMEO) && get::<u32>(len) == 8 {
        let (mut t, mut n) = ([0i64; 2], 16u32);
        let r = host!(SYS_getsockopt, fd, level, name, &raw mut t, &raw mut n);
        if r == 0 { put(v, t.map(|v| v as i32)) }
        return r
    }
    host!(SYS_getsockopt, fd, level, name, v, len)
}

fn locks(fd: u64, cmd: u64, at: u64) -> i64 {
    // Kind and origin, start, length, process: packed, with 4 or 8 bytes for the two in the middle.
    let large = cmd >= 12;
    let (start, len, pid) = if large { (get::<i64>(at + 4), get::<i64>(at + 12), 20) } else { (get::<i32>(at + 4) as i64, get::<i32>(at + 8) as i64, 12) };
    let mut f: flock = unsafe { std::mem::zeroed() };
    (f.l_type, f.l_whence, f.l_start, f.l_len, f.l_pid) = (get(at), get(at + 2), start, len, get(at + pid));
    let cmd = match cmd { 12 => 5, 13 => 6, 14 => 7, c => c };
    let r = host!(SYS_fcntl, fd, cmd, &raw mut f);
    if r == 0 && matches!(cmd, 5 | 36) {
        put(at, f.l_type); put(at + 2, f.l_whence);
        if large { put(at + 4, f.l_start); put(at + 12, f.l_len) } else { put(at + 4, f.l_start as i32); put(at + 8, f.l_len as i32) }
        put(at + pid, f.l_pid)
    }
    r
}

fn ioctl(fd: u64, what: u64, a: u64) -> i64 {
    // Some have the size of a `long` in their number.
    let what = match what { 0x8004_6601 => 0x8008_6601, 0x4004_6602 => 0x4008_6602, 0x8004_7601 => 0x8008_7601, 0x4004_7602 => 0x4008_7602,
        0x8004_1272 => 0x8008_1272, 0x8004_1270 => 0x8008_1270, 0x4004_1271 => 0x4008_1271, w => w };
    match what {
        // A list of network interfaces, with 32 bytes for each, and here 40.
        0x8912 => {
            let [len, to]: [u32; 2] = get(a);
            let mut all = vec![0u8; if to == 0 { 0 } else { len as usize / 32 * 40 }];
            let mut c = [all.len() as u64, if to == 0 { 0 } else { all.as_mut_ptr() as u64 }];
            let r = host!(SYS_ioctl, fd, what, c.as_mut_ptr());
            if r >= 0 {
                let n = c[0] as u32 as usize / 40;
                put(a, n as u32 * 32);
                if to != 0 { for k in 0..n { unsafe { std::ptr::copy_nonoverlapping(all[40 * k..].as_ptr(), (to as u64 + 32 * k as u64) as *mut u8, 32) } } }
            }
            r
        }
        // One of them: a name, and then an address, a number, or a pointer.
        0x8910..=0x894f | 0x8b00..=0x8bff => {
            let mut b = [0u8; 40];
            unsafe { std::ptr::copy_nonoverlapping(a as *const u8, b.as_mut_ptr(), 32) };
            let pointer = what == 0x8946;
            if pointer { b[20..24].fill(0) }
            let r = host!(SYS_ioctl, fd, what, b.as_mut_ptr());
            if r >= 0 && !pointer { unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), a as *mut u8, 32) } }
            r
        }
        _ => host!(SYS_ioctl, fd, what, a),
    }
}

/// Sets of files have one bit for each, and here they are read and written in units of 4 bytes.
fn select(n: u64, sets: [u64; 3], t: Option<timespec>, mask: u64) -> (i64, Option<timespec>) {
    let n = (n as i32).clamp(0, 1 << 20) as usize;
    let words = n.div_ceil(32);
    let mut own = sets.map(|s| (0..words.next_multiple_of(2)).map(|k| if s != 0 && k < words { get::<u32>(s + 4 * k as u64) } else { 0 }).collect::<Vec<_>>());
    let p = [0, 1, 2].map(|k| if sets[k] == 0 { std::ptr::null_mut() } else { own[k].as_mut_ptr() });
    let mut t = t;
    let mask = [mask, 8];
    let r = host!(SYS_pselect6, n, p[0], p[1], p[2], t.as_mut().map_or(std::ptr::null_mut(), |t| t as *mut timespec), &raw const mask);
    if r >= 0 { for (s, own) in sets.iter().zip(&own) { if *s != 0 { for (k, v) in own[..words].iter().enumerate() { put(s + 4 * k as u64, *v) } } } }
    (r, t)
}

/// Does this kind of `futex` have a time as its fourth argument, and not a number?
fn futex_waits(op: u64) -> bool { matches!(op & 127, 0 | 6 | 9 | 11 | 13) }

/// Segments of a thread's own. The program says what it wants in a structure with the number, base, limit and kind.
pub(crate) fn set_thread_area(c: &mut Cpu, at: u64) -> Result<(), i64> {
    let [number, base, limit, kind]: [u32; 4] = get(at);
    let k = if number == u32::MAX { match c.tls.iter().position(|d| *d == 0) { Some(k) => k, None => return Err(-(ESRCH as i64)) } }
        else { (number as usize).wrapping_sub(FIRST_TLS) };
    if k >= 3 { return Err(-(EINVAL as i64)) }
    if number == u32::MAX { put(at, (FIRST_TLS + k) as u32) }
    c.tls[k] = descriptor(base, limit, kind);
    c.descriptor_changed((FIRST_TLS + k) as u16);
    Ok(())
}
fn descriptor(base: u32, limit: u32, kind: u32) -> u64 {
    let bit = |k: u32| (kind >> k & 1) as u64;
    // Nothing at all: the way to take one away.
    if base == 0 && limit == 0 && (kind & 0x7f == 0x28 || kind & 0x7f == 0) { return 0 }
    let (b, l) = (base as u64, limit as u64);
    let rights = 1 | (bit(3) ^ 1) << 1 | (kind as u64 >> 1 & 3) << 2 | 7 << 4 | (bit(5) ^ 1) << 7;
    l & 0xffff | (b & 0xff_ffff) << 16 | rights << 40 | (l >> 16 & 15) << 48 | bit(6) << 52 | bit(0) << 54 | bit(4) << 55 | (b >> 24) << 56
}
fn get_thread_area(c: &Cpu, at: u64) -> i64 {
    let number: u32 = get(at);
    let Some(d) = (number as usize).checked_sub(FIRST_TLS).and_then(|k| c.tls.get(k)) else { return -(EINVAL as i64) };
    let bit = |k: u32| (d >> k & 1) as u32;
    let base = (d >> 16 & 0xff_ffff | d >> 56 << 24) as u32;
    let kind = if *d == 0 { 0x28 } else { bit(54) | ((d >> 42 & 3) as u32) << 1 | (bit(41) ^ 1) << 3 | bit(55) << 4 | (bit(47) ^ 1) << 5 | bit(52) << 6 };
    put(at, [number, base, (d & 0xffff | d >> 32 & 0xf_0000) as u32, kind]);
    0
}
fn modify_ldt(c: &mut Cpu, what: u64, at: u64, size: u64) -> i64 {
    let mut l = LOCAL.write().unwrap();
    match what {
        0 => {
            let n = (size / 8).min(l.len() as u64);
            for k in 0..n { put(at + 8 * k, l[k as usize]) }
            8 * n as i64
        }
        1 | 0x11 if size == 16 => {
            let [number, base, limit, kind]: [u32; 4] = get(at);
            if number >= 8192 { return -(EINVAL as i64) }
            if l.len() <= number as usize { l.resize(number as usize + 1, 0) }
            l[number as usize] = descriptor(base, limit, kind);
            drop(l);
            c.descriptor_changed(number as u16 | segments::LOCAL_ONE);
            0
        }
        1 | 0x11 => -(EINVAL as i64),
        _ => -(ENOSYS as i64),
    }
}

/// Calls for the network that were one, with the arguments in memory.
fn socketcall(c: &mut Cpu, n: u64, at: u64) -> (Option<i64>, Flow) {
    const CALLS: [(u32, usize); 21] = [(0, 0), (359, 3), (361, 3), (362, 3), (363, 2), (0, 3), (367, 3), (368, 3), (360, 4), (0, 4), (0, 4), (369, 6), (371, 6),
        (373, 2), (366, 5), (365, 5), (370, 3), (372, 3), (364, 4), (337, 5), (345, 4)];
    let Some((nr, count)) = CALLS.get(n as usize) else { return (Some(-(EINVAL as i64)), Flow::Next) };
    let mut a = [0u64; 6];
    for (k, a) in a[..*count].iter_mut().enumerate() { *a = get::<u32>(at + 4 * k as u64) as u64 }
    match n {
        5 => (Some(host!(SYS_accept, a[0], a[1], a[2])), Flow::Next),
        9 => (Some(host!(SYS_sendto, a[0], a[1], a[2], a[3], 0, 0)), Flow::Next),
        10 => (Some(host!(SYS_recvfrom, a[0], a[1], a[2], a[3], 0, 0)), Flow::Next),
        _ => by_number(c, *nr, a),
    }
}
/// Memory, and counters, that processes share.
fn ipc(n: u64, [a, b, d, p, e]: [u64; 5]) -> (i64, Flow) {
    let r = match n & 0xffff {
        1 => host!(SYS_semop, a, p, b),
        2 => host!(SYS_semget, a, b, d),
        3 => host!(SYS_semctl, a, b, d & !0x100, get::<u32>(p) as u64),
        4 => { let t = time_in(e, 1); host!(SYS_semtimedop, a, p, b, or_null(&t)) }
        21 => {
            let mut s: shmid_ds = unsafe { std::mem::zeroed() };
            if unsafe { shmctl(a as i32, IPC_STAT, &mut s) } < 0 { return (-(errno() as i64), Flow::Next) }
            let at = place(p, s.shm_segsz as u64, |at| host!(SYS_shmat, a, at, b));
            if at < 0 { return (at, Flow::Next) }
            put(d, at as u32);
            return (0, Flow::CodeChanged(at as u64, s.shm_segsz as u64, false))
        }
        // How long it was is not known, so this range is not used again.
        22 => host!(SYS_shmdt, p),
        23 => host!(SYS_shmget, a, b, d),
        24 if matches!(b & !0x100, 0 | 11 | 12) => host!(SYS_shmctl, a, b & !0x100, 0),
        _ => return (unknown(117), Flow::Next),
    };
    (r, Flow::Next)
}

/// Do the call with this number.
pub(crate) fn call(c: &mut Cpu, n: u32) -> (Option<i64>, Flow) {
    let a = [3, 1, 2, 6, 7, 5].map(|k| c.gpr[k] & 0xffff_ffff);
    by_number(c, n, a)
}
fn by_number(c: &mut Cpu, n: u32, [a, b, d, e, f, g]: [u64; 6]) -> (Option<i64>, Flow) {
    let null = std::ptr::null::<u8>();
    // Those that are the same by another number.
    let same = match n {
        1 => 60, 2 => 57, 3 => 0, 4 => 1, 5 => 2, 6 => 3, 8 => 85, 9 => 86, 10 => 87, 11 => 59, 12 => 80, 14 => 133, 15 => 90, 20 => 39, 27 => 37, 29 => 34,
        33 => 21, 36 => 162, 37 => 62, 38 => 82, 39 => 83, 40 => 84, 41 => 32, 42 => 22, 45 => 12, 49 => 107, 50 => 108, 52 => 166, 57 => 109, 60 => 95, 61 => 161,
        63 => 33, 64 => 110, 65 => 111, 66 => 112, 74 => 170, 83 => 88, 85 => 89, 91 => 11, 94 => 91, 96 => 140, 97 => 141, 118 => 74, 122 => 63, 125 => 10,
        132 => 121, 133 => 81, 136 => 135, 143 => 73, 144 => 26, 147 => 124, 148 => 75, 150 => 149, 151 => 150, 152 => 151, 153 => 152,
        154 => 142, 155 => 143, 156 => 144, 157 => 145, 158 => 24, 159 => 146, 160 => 147, 163 => 25, 168 => 7, 172 => 157, 175 => 14, 176 => 127, 179 => 130, 183 => 79,
        184 => 125, 185 => 126, 190 => 58, 198 => 94, 199 => 102, 200 => 104, 201 => 107, 202 => 108, 203 => 113, 204 => 114, 205 => 115, 206 => 116, 207 => 93, 208 => 117, 209 => 118,
        210 => 119, 211 => 120, 212 => 92, 213 => 105, 214 => 106, 215 => 122, 216 => 123, 218 => 27, 219 => 28, 224 => 186,
        226..=237 => n as u64 - 226 + 188, 238 => 200, 239 => 40, 241 => 203, 242 => 204, 252 => 231, 254 => 213, 255 => 233, 256 => 232, 258 => 218,
        262 => 225, 263 => 226, 270 => 234, 291 => 253, 292 => 254, 293 => 255, 295 => 257, 296 => 258, 297 => 259, 298 => 260, 301 => 263, 302 => 264, 303 => 265,
        304 => 266, 305 => 267, 306 => 268, 307 => 269, 311 => 273, 313 => 275, 315 => 276, 318 => 309, 319 => 281, 321 => 282, 322 => 283, 323 => 284, 327 => 289, 328 => 290,
        329 => 291, 330 => 292, 331 => 293, 332 => 294, 340 => 302, 351 => 314, 352 => 315, 353 => 316, 355 => 318, 356 => 319, 359 => 41, 360 => 53, 361 => 49, 362 => 42,
        363 => 50, 364 => 288, 367 => 51, 368 => 52, 369 => 44, 371 => 45, 373 => 48, 375 => 324, 377 => 326, 383 => 332, 386 => 334,
        403 => 228, 404 => 227, 406 => 229, 407 => 230, 408 => 224, 409 => 223, 410 => 287, 411 => 286, 412 => 280, 414 => 271, 422 => 202, 423 => 148,
        435 => 435, 436 => 436, 439 => 439,
        _ => u64::MAX,
    };
    if same != u64::MAX { return wide(c, same, [a, b, d, e, f, g]) }
    let mut flow = Flow::Next;
    let r: i64 = match n {
        7 => host!(SYS_wait4, sx(a), b, d, 0),
        13 => { let t = unsafe { time(std::ptr::null_mut()) }; if a != 0 { put(a, t as i32) } t }
        19 => match seek(a, sx(b) as i64, d) { r if r > i32::MAX as i64 => -(EOVERFLOW as i64), r => r },
        140 => { let r = seek(a, two(d, b) as i64, f); if r >= 0 { put(e, r); 0 } else { r } }
        30 | 271 | 299 | 320 => {
            // Two times of seconds, microseconds or nanoseconds, for a file by its name.
            let (dir, p, at, unit) = match n { 30 => (AT_FDCWD as u64, a, b, 0), 271 => (AT_FDCWD as u64, a, b, 1000), 299 => (sx(a), b, d, 1000), _ => (sx(a), b, d, 1) };
            let t = (at != 0).then(|| {
                let v: [i32; 4] = if unit == 0 { let [x, y]: Small = get(at); [x, 0, y, 0] } else { get(at) };
                [0, 2].map(|k| timespec { tv_sec: v[k] as i64, tv_nsec: v[k + 1] as i64 * unit.max(1) })
            });
            let name = path(p);
            host!(SYS_utimensat, dir, if p == 0 { null } else { name.as_ptr().cast() }, or_null(&t), if n == 320 { e } else { 0 })
        }
        43 => {
            let mut t = [0i64; 4];
            let r = host!(SYS_times, t.as_mut_ptr());
            four_out(a, &t);
            r as i32 as i64 & 0x7fff_ffff
        }
        54 => ioctl(a, b, d),
        55 | 221 if matches!(b, 5..=7 | 12..=14) => locks(a, b, d),
        55 | 221 => return wide(c, 72, [a, b, d, 0, 0, 0]),
        67 | 72 | 73 | 126 | 174 | 177 | 178 | 186 | 421 => return (Some(narrow_signal::call(c, n, [a, b, d, e])), flow),
        119 | 173 => { narrow_signal::sigreturn(c, n == 173); return (None, flow) }
        // Once user and group numbers had 16 bits.
        16 => host!(SYS_fchownat, AT_FDCWD, path(a).as_ptr(), id16(b), id16(d), AT_SYMLINK_NOFOLLOW),
        182 => host!(SYS_fchownat, AT_FDCWD, path(a).as_ptr(), id16(b), id16(d), 0),
        95 => host!(SYS_fchown, a, id16(b), id16(d)),
        23 => host!(SYS_setuid, id16(a)),
        46 => host!(SYS_setgid, id16(a)),
        24 => host!(SYS_getuid).min(0xfffe),
        47 => host!(SYS_getgid).min(0xfffe),
        70 => host!(SYS_setreuid, id16(a), id16(b)),
        71 => host!(SYS_setregid, id16(a), id16(b)),
        164 => host!(SYS_setresuid, id16(a), id16(b), id16(d)),
        170 => host!(SYS_setresgid, id16(a), id16(b), id16(d)),
        80 => {
            let mut v = vec![0u32; 65536];
            let r = host!(SYS_getgroups, if a == 0 { 0 } else { v.len() }, v.as_mut_ptr());
            if a == 0 || r < 0 { r } else if r > a as i64 { -(EINVAL as i64) } else { for k in 0..r as usize { put(b + 2 * k as u64, v[k] as u16) } r }
        }
        75 => { let [x, y] = get::<[u32; 2]>(b).map(|v| if v == u32::MAX { u64::MAX } else { v as u64 }); let l = [x, y]; host!(SYS_prlimit64, 0, a, &raw const l, 0) }
        76 | 191 => {
            let mut l = [0u64; 2];
            let r = host!(SYS_prlimit64, 0, a, 0, l.as_mut_ptr());
            if r == 0 { put(b, l.map(|v| v.min(if n == 76 { i32::MAX as u64 } else { u32::MAX as u64 }) as u32)) }
            r
        }
        77 => { let mut u = [0i64; 18]; let r = host!(SYS_getrusage, a, u.as_mut_ptr()); if r == 0 { usage_out(b, &u) } r }
        114 => { let mut u = [0i64; 18]; let r = host!(SYS_wait4, sx(a), b, d, u.as_mut_ptr()); if r > 0 { usage_out(e, &u) } r }
        284 => {
            let (mut u, mut i) = ([0i64; 18], [0u64; 16]);
            let r = host!(SYS_waitid, a, sx(b), i.as_mut_ptr(), e, u.as_mut_ptr());
            if r == 0 { if d != 0 { put(d, narrow_signal::info_out(&i)) } usage_out(f, &u) }
            r
        }
        78 => { let mut t = [0i64; 2]; let r = host!(SYS_gettimeofday, t.as_mut_ptr(), b); if a != 0 { put(a, t.map(|v| v as i32)) } r }
        79 => { let t = (a != 0).then(|| get::<Small>(a).map(i64::from)); host!(SYS_settimeofday, or_null(&t), b) }
        82 | 142 => {
            let [n, x, y, z, at] = if n == 82 { get::<[u32; 5]>(a).map(u64::from) } else { [a, b, d, e, f] };
            let (r, left) = select(n, [x, y, z], time_in(at, 1000), 0);
            if let Some(t) = left { put::<Small>(at, [t.tv_sec as i32, (t.tv_nsec / 1000) as i32]) }
            r
        }
        308 | 413 => {
            let t = if n == 308 { time_in(f, 1) } else { (f != 0).then(|| get(f)) };
            let mask = if g == 0 { 0 } else { get::<u32>(g) as u64 };
            let (r, left) = select(a, [b, d, e], t, mask);
            if let Some(t) = left { if n == 308 { time_out(f, &t) } else { put(f, t) } }
            r
        }
        309 => { let t = time_in(d, 1); let r = host!(SYS_ppoll, a, b, or_null(&t), e, 8); if let Some(t) = t { time_out(d, &t) } r }
        90 => { let [at, len, prot, flags, fd, off] = get::<[u32; 6]>(a).map(u64::from); return wide(c, 9, [at, len, prot, flags, fd, off]) }
        192 => return wide(c, 9, [a, b, d, e, f, g * PAGE]),
        92 | 193 => host!(SYS_truncate, path(a).as_ptr(), if n == 92 { sx(b) } else { two(b, d) }),
        93 | 194 => host!(SYS_ftruncate, a, if n == 93 { sx(b) } else { two(b, d) }),
        99 | 100 | 268 | 269 => {
            let (mut s, large) = ([0u64; 15], n > 200);
            let r = if matches!(n, 99 | 268) { host!(SYS_statfs, path(a).as_ptr(), s.as_mut_ptr()) } else { host!(SYS_fstatfs, a, s.as_mut_ptr()) };
            if r == 0 { statfs_out(if large { d } else { b }, &s, large) } else { r }
        }
        102 => return socketcall(c, a, b),
        117 => { let (r, f) = ipc(a, [b, d, e, f, g]); flow = f; r }
        365 => get_option(a, b, d, e, f),
        366 => set_option(a, b, d, e, f),
        370 => message(a, b, d, true),
        372 => message(a, b, d, false),
        337 | 417 => messages(a, b, d, e, false),
        345 => messages(a, b, d, e, true),
        104 => { let v = four_in(b); let mut old = [0; 4]; let r = host!(SYS_setitimer, a, or_null(&v), old.as_mut_ptr()); if r == 0 { four_out(d, &old) } r }
        105 => { let mut v = [0; 4]; let r = host!(SYS_getitimer, a, v.as_mut_ptr()); if r == 0 { four_out(b, &v) } r }
        106..=108 | 195..=197 | 300 => {
            let s = match n { 108 | 197 => stat_of(a, None, 0), 107 | 196 => stat_of(AT_FDCWD as u64, Some(a), AT_SYMLINK_NOFOLLOW), 300 => stat_of(a, Some(b), e as i32), _ => stat_of(AT_FDCWD as u64, Some(a), 0) };
            match s { Ok(s) if n < 109 => stat_out(b, &s), Ok(s) => { stat64_out(if n == 300 { d } else { b }, &s); 0 } Err(e) => e }
        }
        116 => {
            let mut s: sysinfo = unsafe { std::mem::zeroed() };
            let r = host!(SYS_sysinfo, &raw mut s);
            // So that all of them fit.
            let (most, mut unit) = (s.totalram.max(s.totalswap), s.mem_unit as u64);
            while most * s.mem_unit as u64 / unit > u32::MAX as u64 { unit *= 2 }
            let m = |v: u64| (v * s.mem_unit as u64 / unit) as u32;
            if r == 0 {
                let l = s.loads;
                put(a, [s.uptime as u32, l[0] as u32, l[1] as u32, l[2] as u32, m(s.totalram), m(s.freeram), m(s.sharedram), m(s.bufferram), m(s.totalswap), m(s.freeswap),
                    s.procs as u32, m(s.totalhigh), m(s.freehigh), unit as u32, 0, 0])
            }
            r
        }
        120 => {
            let was = c.ordered;
            // The order of the last two is another one here.
            let r = clone(c, a, b, d, f, e);
            if c.ordered != was { flow = Flow::CodeChanged(0, u64::MAX, false) }
            r
        }
        123 => modify_ldt(c, a, b, d),
        243 => set_thread_area(c, a).err().unwrap_or(0),
        244 => get_thread_area(c, a),
        141 => entries(a, b, d, true),
        220 => entries(a, b, d, false),
        145 => { let v = vectors(b, d); host!(SYS_readv, a, v.as_ptr(), v.len()) }
        146 => { let v = vectors(b, d); host!(SYS_writev, a, v.as_ptr(), v.len()) }
        333 => { let v = vectors(b, d); host!(SYS_preadv, a, v.as_ptr(), v.len(), two(e, f), 0) }
        334 => { let v = vectors(b, d); host!(SYS_pwritev, a, v.as_ptr(), v.len(), two(e, f), 0) }
        316 => { let v = vectors(b, d); host!(SYS_vmsplice, a, v.as_ptr(), v.len(), e) }
        180 => host!(SYS_pread64, a, b, d, two(e, f)),
        181 => host!(SYS_pwrite64, a, b, d, two(e, f)),
        187 => {
            let mut at = if d == 0 { 0 } else { get::<i32>(d) as i64 };
            let r = host!(SYS_sendfile, a, b, if d == 0 { std::ptr::null_mut() } else { &raw mut at }, e);
            if d != 0 && r >= 0 { put(d, at as i32) }
            r
        }
        225 => host!(SYS_readahead, a, two(b, d), e),
        250 => host!(SYS_fadvise64, a, two(b, d), e, f),
        272 => host!(SYS_fadvise64, a, two(b, d), two(e, f), g),
        314 => host!(SYS_sync_file_range, a, two(b, d), two(e, f), g),
        324 => host!(SYS_fallocate, a, b, two(d, e), two(f, g)),
        161 => { let mut t: timespec = unsafe { std::mem::zeroed() }; let r = host!(SYS_sched_rr_get_interval, a, &raw mut t); if r == 0 { time_out(b, &t) } r }
        162 | 267 => {
            let (clock, flags, from, to) = if n == 162 { (CLOCK_MONOTONIC as u64, 0, a, b) } else { (a, b, d, e) };
            let (t, mut left) = (time_in(from, 1), timespec { tv_sec: 0, tv_nsec: 0 });
            let r = host!(SYS_clock_nanosleep, clock, flags, or_null(&t), &raw mut left);
            if r == -(EINTR as i64) { time_out(to, &left) }
            r
        }
        240 => if futex_waits(b) { let t = time_in(e, 1); host!(SYS_futex, a, b, d, or_null(&t), f, g) } else { host!(SYS_futex, a, b, d, e, f, g) },
        259 => {
            let ev = (b != 0).then(|| { let w: [u32; 4] = get(b); [w[0] as u64, w[1] as u64 | (w[2] as u64) << 32, w[3] as u64, 0, 0, 0, 0, 0] });
            host!(SYS_timer_create, a, or_null(&ev), d)
        }
        260 | 325 => {
            let (v, mut old) = (four_in(d), [0; 4]);
            let r = host!(if n == 260 { SYS_timer_settime } else { SYS_timerfd_settime }, a, b, or_null(&v), old.as_mut_ptr());
            if r == 0 { four_out(e, &old) }
            r
        }
        261 | 326 => { let mut v = [0; 4]; let r = host!(if n == 261 { SYS_timer_gettime } else { SYS_timerfd_gettime }, a, v.as_mut_ptr()); if r == 0 { four_out(b, &v) } r }
        264 => { let t = time_in(b, 1); host!(SYS_clock_settime, a, or_null(&t)) }
        265 | 266 => {
            let mut t = timespec { tv_sec: 0, tv_nsec: 0 };
            let r = result(unsafe { if n == 265 { clock_gettime(a as i32, &mut t) } else { clock_getres(a as i32, &mut t) } });
            if r == 0 { time_out(b, &t) }
            r
        }
        384 => -(EINVAL as i64),
        420 => host!(SYS_semtimedop, a, b, d, e),
        434 => host!(SYS_pidfd_open, a, b),
        437 => { let mut h: [u64; 3] = get(d); h[0] = open_flags(h[0]); host!(SYS_openat2, sx(a), path(b).as_ptr(), h.as_ptr(), e) }
        // For programs that see a small kernel's answer as a reason to do without.
        _ => unknown(n as u64),
    };
    (Some(r), flow)
}
