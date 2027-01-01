//! One program for x86 on the kernel of this computer. `sphyrna PROGRAM` starts this.
use sphyrna::begin;

fn main() {
    begin();
    let args = std::env::args_os().skip(1);
    #[cfg(target_arch = "aarch64")]
    sphyrna::program::main(args.peekable());
    #[cfg(not(target_arch = "aarch64"))]
    program(args)
}

/// An x86-64 program on x86-64: there is nothing to translate, so it takes the place of this one.
#[cfg(not(target_arch = "aarch64"))]
fn program(mut args: impl Iterator<Item = std::ffi::OsString>) {
    use sphyrna::fail;
    use std::os::unix::process::CommandExt;
    let a = args.next().filter(|a| !a.as_encoded_bytes().starts_with(b"-"))
        .unwrap_or_else(|| fail("usage: sphyrna PROGRAM [ARGUMENTS]      runs it as it is: options are for computers with another processor\n       sphyrna docker ...\n       sphyrna boot --help"));
    // A name without a directory is a file here, as on other computers, not one that is searched for.
    let path = std::fs::canonicalize(&a).unwrap_or_else(|e| fail(&format!("{}: {e}", a.display())));
    let e = std::process::Command::new(&path).arg0(&a).args(args).exec();
    fail(&format!("{}: {e}", path.display()))
}
