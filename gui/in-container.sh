#!/bin/bash
# Runs a command in a container with everything that the window program is built and looked at with, as the person who
# calls it: gui/in-container.sh cargo test. Takes Rust from this computer.
set -euo pipefail
cd "$(dirname "$0")/.."
docker image inspect sphyrna-gui-dev > /dev/null 2>&1 || docker build -t sphyrna-gui-dev - < gui/Dockerfile
cargo=${CARGO_HOME:-$HOME/.cargo} rustup=${RUSTUP_HOME:-$HOME/.rustup}
# D-Bus, which the window manager needs, only talks to people who have an account.
mkdir -p gui/target
printf 'root:x:0:0::/root:/bin/sh\nme:x:%s:%s::/tmp:/bin/sh\n' "$(id -u)" "$(id -g)" > gui/target/passwd
exec docker run --rm --init --user "$(id -u):$(id -g)" -v "$PWD:$PWD" -v "$PWD/gui/target/passwd:/etc/passwd:ro" -w "$PWD/gui" -v "$cargo:$cargo" -v "$rustup:$rustup:ro" \
    -e HOME=/tmp -e RUSTFLAGS -e "CARGO_HOME=$cargo" -e "RUSTUP_HOME=$rustup" -e "PATH=$cargo/bin:/usr/local/bin:/usr/bin:/bin" \
    ${GUI_OPTIONS:-} sphyrna-gui-dev "$@"
