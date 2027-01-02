#!/bin/bash
# Builds the packages of the window program for the processor of this computer, and puts them into dist-gui/.
#
#   packaging/build-gui.sh             all
#   packaging/build-gui.sh deb rpm     only these, of: deb rpm archlinux
#
# Needs docker, Rust and nfpm (https://nfpm.goreleaser.com).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ "$(sed -n 's/^version = "\(.*\)"/\1/p' gui/Cargo.toml | head -1)" = "$VERSION" ] || { echo "gui/Cargo.toml has another version than Cargo.toml"; exit 1; }
case $(uname -m) in
    x86_64) ARCH=amd64 ;;
    aarch64) ARCH=arm64 ;;
    *) echo "sphyrna runs on arm64 and x86-64 only"; exit 1 ;;
esac
FOLDER=$PWD/target/packages/gui
export VERSION ARCH FOLDER
[ $# -gt 0 ] || set -- deb rpm archlinux
rm -rf dist-gui
mkdir -p "$FOLDER" dist-gui

# With glibc 2.35 of 2022, so that the program also runs on older distributions.
docker build -q -t sphyrna-gui-build - >/dev/null <<'D'
FROM ubuntu:22.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates gcc g++ libc6-dev pkg-config cmake \
    libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libwayland-dev libx11-dev libfontconfig-dev libfreetype-dev && rm -rf /var/lib/apt/lists/*
D
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:$PWD" -w "$PWD/gui" -v "${RUSTUP_HOME:-$HOME/.rustup}:/rustup:ro" -v "${CARGO_HOME:-$HOME/.cargo}/bin:/cargo/bin:ro" \
    -e HOME=/tmp -e RUSTUP_HOME=/rustup -e "RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-stable}" -e "CARGO_HOME=$PWD/target/packages/cargo" -e PATH=/cargo/bin:/usr/bin:/bin \
    sphyrna-gui-build cargo build --release --locked --target-dir "$FOLDER"
cp "$FOLDER/release/sphyrna-gui" "$FOLDER/sphyrna-gui"
for f; do nfpm package --config packaging/nfpm-gui.yaml --packager "$f" --target dist-gui/; done
ls -l dist-gui
