//! Machines that run with the help of KVM.
// Each kind of host needs other ones of these.
#[allow(dead_code)]
mod numbers;
#[cfg(target_arch = "aarch64")]
pub mod native;
#[cfg(target_arch = "x86_64")]
pub mod pc;
#[cfg(target_arch = "x86_64")]
pub mod x86;

fn ioctl(fd: i32, what: u64, arg: u64) -> std::io::Result<i32> {
    // SAFETY: every caller passes what this request wants.
    let r = unsafe { libc::ioctl(fd, what as _, arg) };
    if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(r) }
}
