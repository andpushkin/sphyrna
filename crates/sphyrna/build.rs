//! Gives sphyrna.exe its icon. For other systems there is nothing to do.
use std::{env, path::{Path, PathBuf}, process::Command};

fn main() {
    // Made from gui/assets/logo.svg. The installer has the same.
    let folder = Path::new(&env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../packaging/windows");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", folder.join("sphyrna.ico").display());
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" || env::var("CARGO_CFG_TARGET_ENV").unwrap() != "gnu" { return }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let (words, object) = (out.join("icon.rc"), out.join("icon.o"));
    std::fs::write(&words, "1 ICON \"sphyrna.ico\"\n").unwrap();
    // The first name is the one on Linux, the second the one on Windows itself.
    let made = [format!("{}-w64-mingw32-windres", env::var("CARGO_CFG_TARGET_ARCH").unwrap()), "windres".into()].iter()
        .any(|windres| Command::new(windres).current_dir(&folder).arg(&words).arg(&object).status().is_ok_and(|s| s.success()));
    // It runs without an icon just as well. packaging/windows/build.sh looks whether there is one.
    if made { println!("cargo:rustc-link-arg-bin=sphyrna={}", object.display()) } else { println!("cargo:warning=sphyrna.exe gets no icon: windres did not make it") }
}
