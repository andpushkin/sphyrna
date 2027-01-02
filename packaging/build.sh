#!/bin/bash
# Builds all packages for the processor of this computer, arm64 or x86-64, and puts them into dist/:
# .deb, .rpm, for Arch Linux and Alpine, and a .tar.gz with programs that need no libraries.
#
#   packaging/build.sh             all
#   packaging/build.sh deb rpm     only these, of: deb rpm archlinux apk tar.gz
#
# Needs docker, Rust and nfpm (https://nfpm.goreleaser.com).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
machine=$(uname -m)
case $machine in
    x86_64) ARCH=amd64 ;;
    aarch64) ARCH=arm64 ;;
    *) echo "sphyrna runs on arm64 and x86-64 only"; exit 1 ;;
esac
export VERSION ARCH
[ $# -gt 0 ] || set -- deb rpm archlinux apk tar.gz
out=target/packages
rm -rf dist
mkdir -p "$out" dist

# The one that people start, and those that it starts.
MODULES=(sphyrna-machine-x86_64 sphyrna-machine-aarch64)
[ "$machine" = x86_64 ] || MODULES+=(sphyrna-program-x86_64)
# build FOLDER IMAGE [OPTION]...: the programs, made in a container, in FOLDER
build() {
    local folder=$1 image=$2 p; shift 2
    rm -rf "${folder:?}/modules"; mkdir -p "$folder/modules"
    docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:$PWD" -w "$PWD" -e "CARGO_HOME=$PWD/$out/cargo" "$@" "$image" \
        sh -c 'PATH=/cargo/bin:$PATH exec cargo build --release --locked -p sphyrna -p sphyrna-bridge --target-dir "$1"' sh "$folder"
    tests/modules.sh "$folder/release"
    strip -o "$folder/sphyrna" "$folder/release/sphyrna"
    strip -o "$folder/sphyrna-bridge" "$folder/release/sphyrna-bridge"
    for p in "${MODULES[@]}"; do strip -o "$folder/modules/$p" "$folder/release/$p"; done
}
wanted() { local k; for k in "${formats[@]}"; do case " $* " in *" $k "*) return ;; esac; done; return 1; }
formats=("$@")
# With glibc 2.28 of 2018, so that the program also runs on older distributions.
if wanted deb rpm archlinux; then
    build "$out/glibc" "quay.io/pypa/manylinux_2_28_$machine" -v "${RUSTUP_HOME:-$HOME/.rustup}:/rustup:ro" -v "${CARGO_HOME:-$HOME/.cargo}/bin:/cargo/bin:ro" \
        -e RUSTUP_HOME=/rustup -e "RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-stable}"
fi
# Without any library, for Alpine and everything else. It cannot take libraries of the computer for x86-64 programs.
if wanted apk tar.gz; then build "$out/static" rust:1-alpine; fi

for f in "${formats[@]}"; do
    case $f in apk | tar.gz) export FOLDER=$out/static ;; *) export FOLDER=$out/glibc ;; esac
    if [ "$f" = tar.gz ]; then
        name=sphyrna-$VERSION-linux-$machine
        rm -rf "${out:?}/$name"; mkdir "$out/$name"
        cp -r "$FOLDER/sphyrna" "$FOLDER/sphyrna-bridge" "$FOLDER"/modules/* README.md LICENSE docs "$out/$name/"
        tar -C "$out" --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"
    else nfpm package --config packaging/nfpm.yaml --packager "$f" --target dist/; fi
done
ls -l dist
