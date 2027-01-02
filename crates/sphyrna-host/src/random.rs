//! Random numbers that nobody can guess.
use std::io::{Error, Result};

#[cfg(unix)]
pub fn fill(b: &mut [u8]) -> Result<()> {
    let mut done = 0;
    while done < b.len() {
        let rest = &mut b[done..];
        // SAFETY: the kernel writes only into `rest`.
        let n = unsafe { libc::getrandom(rest.as_mut_ptr() as _, rest.len(), 0) };
        if n >= 0 { done += n as usize; continue }
        let e = Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted { return Err(e) }
    }
    Ok(())
}
#[cfg(windows)]
pub fn fill(b: &mut [u8]) -> Result<()> {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    for c in b.chunks_mut(1 << 30) {
        // SAFETY: the system writes only into `c`.
        let r = unsafe { BCryptGenRandom(std::ptr::null_mut(), c.as_mut_ptr(), c.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if r < 0 { return Err(Error::other(format!("BCryptGenRandom says {r:#x}"))) }
    }
    Ok(())
}

#[test]
fn numbers() {
    let mut b = [0; 64];
    fill(&mut b).unwrap();
    assert!(b.iter().any(|b| *b != 0));
}
