#!/bin/bash
# Builds dist/sphyrna_VERSION_arm64.deb. Needs Rust and dpkg-deb.
#
#   packaging/deb.sh         with the libc of this computer: the package needs that version or a later one
#   packaging/deb.sh old     in a container with glibc 2.28, for all distributions since 2019. Needs docker
set -euo pipefail
cd "$(dirname "$0")/.."
[ "$(uname -m)" = aarch64 ] || { echo "sphyrna runs on arm64 only"; exit 1; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ "${1:-}" = old ]; then
    target=target/old; mkdir -p "$target/cargo"
    docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:$PWD" -w "$PWD" \
        -v "${RUSTUP_HOME:-$HOME/.rustup}:/rustup:ro" -v "${CARGO_HOME:-$HOME/.cargo}/bin:/cargo/bin:ro" \
        -e RUSTUP_HOME=/rustup -e RUSTUP_TOOLCHAIN=stable -e "CARGO_HOME=$PWD/$target/cargo" \
        quay.io/pypa/manylinux_2_28_aarch64 \
        sh -c 'PATH=/cargo/bin:$PATH exec cargo build --release --locked --bin sphyrna --target-dir "$1"' sh "$target"
else
    target=target; cargo build --release --locked --bin sphyrna
fi

root=target/deb; rm -rf "$root"
install -D "$target/release/sphyrna" "$root/usr/bin/sphyrna"
strip "$root/usr/bin/sphyrna"
libc=$(objdump -T "$root/usr/bin/sphyrna" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
doc=$root/usr/share/doc/sphyrna
install -Dm644 LICENSE "$doc/copyright"
install -m644 README.md docs/*.md "$doc/"
sed -i 's/](docs\//](/g' "$doc/README.md"
mkdir "$root/DEBIAN"
cat >"$root/DEBIAN/control" <<Y
Package: sphyrna
Version: $version
Architecture: arm64
Section: otherosfs
Priority: optional
Maintainer: Andrei Pushkin <andpushkin@users.noreply.github.com>
Homepage: https://github.com/andpushkin/sphyrna
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: libc6 (>= ${libc#GLIBC_}), libgcc-s1
Recommends: docker-cli | docker-ce-cli | docker.io, curl, ca-certificates
Description: Runs x86-64 programs, containers and machines on arm64
 A virtualizer that needs neither KVM nor root. It runs x86-64 Linux programs
 directly, with the graphics and C libraries of this computer, and whole x86-64
 machines. "sphyrna docker" runs x86-64 containers with the ordinary docker
 command, in a machine that it makes on first use.
Y
find "$root" -type d -exec chmod 755 {} +
mkdir -p dist; rm -f dist/*.deb
dpkg-deb --root-owner-group -Zxz --build "$root" dist/ 
dpkg-deb --info dist/*.deb
