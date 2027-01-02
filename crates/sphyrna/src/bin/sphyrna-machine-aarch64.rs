//! Machines for arm64 that are translated or interpreted. `sphyrna boot` starts this.
#[cfg(unix)]
fn main() {
    sphyrna::begin();
    sphyrna::boot::main(std::env::args_os().skip(1), sphyrna::engine::aarch64::ENGINE)
}
#[cfg(windows)]
fn main() { sphyrna::fail("arm64 machines do not work on Windows yet") }
