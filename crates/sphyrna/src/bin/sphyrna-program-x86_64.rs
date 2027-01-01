//! One program for x86-64 or 32-bit x86 on the kernel of this computer. `sphyrna PROGRAM` starts this.
fn main() {
    sphyrna::begin();
    #[cfg(target_arch = "aarch64")]
    sphyrna::program::main(std::env::args_os().skip(1).peekable());
    // Nothing starts it there, and the packages do not have it.
    #[cfg(not(target_arch = "aarch64"))]
    sphyrna::fail("this is for computers with another processor")
}
