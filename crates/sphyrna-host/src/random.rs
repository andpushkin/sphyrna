//! Random numbers that nobody can guess.
use std::io::{Error, ErrorKind, Result};

pub fn fill(b: &mut [u8]) -> Result<()> {
    let mut done = 0;
    while done < b.len() {
        let rest = &mut b[done..];
        // SAFETY: the kernel writes only into `rest`.
        let n = unsafe { libc::getrandom(rest.as_mut_ptr() as _, rest.len(), 0) };
        if n >= 0 { done += n as usize; continue }
        let e = Error::last_os_error();
        if e.kind() != ErrorKind::Interrupted { return Err(e) }
    }
    Ok(())
}

#[test]
fn numbers() {
    let mut b = [0; 64];
    fill(&mut b).unwrap();
    assert!(b.iter().any(|b| *b != 0));
}
