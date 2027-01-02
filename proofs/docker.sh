#!/bin/bash
# Checks the proofs in the container of proofs/Dockerfile. The first time it installs Anneal in target/anneal, which takes 4 GB.
set -euo pipefail
cd "$(dirname "$0")/.."
image=$(docker build -q - <proofs/Dockerfile)
mkdir -p target/anneal
# Anneal runs its tools in a sandbox of bubblewrap, and that needs what Docker forbids: namespaces, and a /proc without covers.
exec docker run --rm --init --user "$(id -u):$(id -g)" --security-opt seccomp=unconfined --security-opt apparmor=unconfined --security-opt systempaths=unconfined \
    -v "$PWD:$PWD" -w "$PWD" -e "HOME=$PWD/target/anneal" "$image" bash -euc '
        PATH=$HOME/.cargo/bin:$PATH
        version=$(sed -n "s/^want=\"cargo-anneal \(.*\)\"/\1/p" proofs/verify.sh)
        if [ "$(cargo anneal --version 2>/dev/null)" != "cargo-anneal $version" ]; then cargo install cargo-anneal --version "$version" --locked; cargo anneal setup; fi
        exec proofs/verify.sh'
