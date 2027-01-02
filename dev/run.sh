#!/bin/bash
# Runs a command in the container for developers (dev/Dockerfile), in this directory, as this user, and with KVM if there is one:
#
#   dev/run.sh cargo test --release --workspace
#   dev/run.sh cargo build --release --target x86_64-pc-windows-gnu -p sphyrna --bin sphyrna
#   dev/run.sh                                             a shell
#
# What it builds is in target/dev. Programs for Windows are built here and run outside: see dev/windows-test.sh.
set -euo pipefail
here=$PWD
cd "$(dirname "$0")/.."
image=$(docker build -q - <dev/Dockerfile)
mkdir -p target/dev
options=(); [ ! -e /dev/kvm ] || options+=(--device /dev/kvm --group-add "$(stat -c %g /dev/kvm)")
[ ! -t 0 ] || options+=(-it)
# sphyrna is a kernel to its programs, and calls what Docker's filter does not know. Files without a name need a file system that has them.
exec docker run --rm --init --user "$(id -u):$(id -g)" --security-opt seccomp=unconfined --tmpfs /tmp:exec,mode=1777 "${options[@]}" \
    -e RUSTFLAGS -e CARGO_TERM_COLOR -e HOME=/tmp -e "CARGO_HOME=$PWD/target/dev/cargo" -e "CARGO_TARGET_DIR=$PWD/target/dev" \
    -v "$PWD:$PWD" -w "$here" "$image" "${@:-bash}"
