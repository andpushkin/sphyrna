#!/bin/bash
# Builds the packages of the window program for the processor of this computer, and puts them into dist-gui/.
#
#   packaging/build-gui.sh             all
#   packaging/build-gui.sh deb rpm     only these, of: deb rpm archlinux
#
# Needs docker. The rest is in packaging/Dockerfile.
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

image=$(packaging/docker.sh --image gui)
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:$PWD" -w "$PWD/gui" -e HOME=/tmp -e "CARGO_HOME=$PWD/target/packages/cargo" \
    "$image" cargo build --release --locked --target-dir "$FOLDER"
cp "$FOLDER/release/sphyrna-gui" "$FOLDER/sphyrna-gui"
for f; do packaging/docker.sh nfpm package --config packaging/nfpm-gui.yaml --packager "$f" --target dist-gui/; done
ls -l dist-gui
