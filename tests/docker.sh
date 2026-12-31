#!/bin/bash
# Runs a command in the container of tests/Dockerfile, with this directory, as this user, and with KVM if there is one:
#
#   tests/docker.sh cargo test --release --locked --workspace
#   tests/docker.sh sh -c "cargo build --release --locked && tests/programs.sh"      on arm64
#
# What it builds is in target/docker.
set -euo pipefail
cd "$(dirname "$0")/.."
build() { docker build -q --build-arg "TARGETARCH=$(uname -m | sed 's/aarch64/arm64/; s/x86_64/amd64/')" - <tests/Dockerfile; }
# Registries and archives fail now and then.
image=$(build || build || build)
mkdir -p target/docker
kvm=(); [ ! -e /dev/kvm ] || kvm=(--device /dev/kvm --group-add "$(stat -c %g /dev/kvm)")
# sphyrna is a kernel to its programs, and calls what Docker's filter does not know.
exec docker run --rm --user "$(id -u):$(id -g)" --security-opt seccomp=unconfined "${kvm[@]}" \
    -e RUSTFLAGS -e CARGO_TERM_COLOR -v "$PWD:/sphyrna" "$image" "$@"
