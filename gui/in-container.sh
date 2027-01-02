#!/bin/bash
# Runs a command in a container with everything that the window program is built and looked at with, as the person who
# calls it: gui/in-container.sh cargo test. Needs docker. The rest is in gui/Dockerfile.
set -euo pipefail
cd "$(dirname "$0")/.."
image=$(docker build -q - < gui/Dockerfile)
# D-Bus, which the window manager needs, only talks to people who have an account.
mkdir -p gui/target
printf 'root:x:0:0::/root:/bin/sh\nme:x:%s:%s::/tmp:/bin/sh\n' "$(id -u)" "$(id -g)" > gui/target/passwd
exec docker run --rm --init --user "$(id -u):$(id -g)" -v "$PWD:$PWD" -v "$PWD/gui/target/passwd:/etc/passwd:ro" -w "$PWD/gui" \
    -e HOME=/tmp -e RUSTFLAGS -e "CARGO_HOME=$PWD/gui/target/cargo" ${GUI_OPTIONS:-} "$image" "$@"
