//! Memory of this program.
use std::io::{Error, Result};
use std::ops::Range;

const HUGE: usize = 2 << 20;

/// Zeros that stay as long as the program. Only `parts` may be used. `huge`: begins at a multiple of 2 MiB, with large pages if there are any.
#[cfg(unix)]
pub fn reserve(size: usize, _parts: &[Range<usize>], huge: bool) -> Result<*mut u8> {
    // Linux gives memory only where something is written, so the parts make no difference.
    // SAFETY: a new mapping. What is cut off at both ends is not used by anyone.
    unsafe {
        let p = libc::mmap(std::ptr::null_mut(), size + if huge { HUGE } else { 0 }, libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0);
        if p == libc::MAP_FAILED { return Err(Error::last_os_error()) }
        if !huge { return Ok(p as *mut u8) }
        let p = (p as *mut u8).add((p as usize).next_multiple_of(HUGE) - p as usize);
        libc::madvise(p as _, size, libc::MADV_HUGEPAGE);
        Ok(p)
    }
}
/// As above. Windows has large pages only for administrators.
#[cfg(windows)]
pub fn reserve(size: usize, parts: &[Range<usize>], huge: bool) -> Result<*mut u8> {
    use windows_sys::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
    // SAFETY: a new range of addresses, and the parts are inside of it. Nobody uses it yet if it is given back.
    unsafe {
        let all = VirtualAlloc(std::ptr::null(), size + if huge { HUGE } else { 0 }, MEM_RESERVE, PAGE_READWRITE) as *mut u8;
        if all.is_null() { return Err(Error::last_os_error()) }
        let p = if huge { all.add((all as usize).next_multiple_of(HUGE) - all as usize) } else { all };
        for r in parts.iter().filter(|r| !r.is_empty()) {
            assert!(r.end <= size);
            if VirtualAlloc(p.add(r.start) as _, r.len(), MEM_COMMIT, PAGE_READWRITE).is_null() {
                let e = Error::last_os_error();
                VirtualFree(all as _, 0, MEM_RELEASE);
                return Err(e)
            }
        }
        Ok(p)
    }
}

#[test]
fn zeros_where_they_are_wanted() {
    let p = reserve(6 << 20, &[0..2 << 20, 4 << 20..6 << 20], true).unwrap();
    assert_eq!(p as usize % (2 << 20), 0);
    // SAFETY: in the parts that were asked for.
    for at in [0, (2 << 20) - 1, 4 << 20, (6 << 20) - 1] { unsafe { assert_eq!(p.add(at).read(), 0); p.add(at).write(7); assert_eq!(p.add(at).read(), 7) } }
}
/// Windows promises only what there is. Linux does not count what nobody has written to.
#[cfg(windows)]
#[test]
fn too_much() { assert!(reserve(1 << 46, &[0..1 << 46], false).is_err()) }
