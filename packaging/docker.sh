#!/bin/bash
# Runs a command with the tools for packages, in this directory and as this user:
#
#   packaging/docker.sh nfpm package ...
#   packaging/docker.sh --image glibc       builds a part of packaging/Dockerfile and says what it is called
set -euo pipefail
here=$PWD
cd "$(dirname "$0")/.."
image() {
    # Registries and archives fail now and then.
    for _ in 1 2 3; do docker build -q --target "$1" --build-arg "MACHINE=$(uname -m)" - <packaging/Dockerfile && return; done
    return 1
}
if [ "$1" = --image ]; then image "$2"; exit; fi
tools=$(image tools)
exec docker run --rm --init --user "$(id -u):$(id -g)" -v "$PWD:$PWD" -w "$here" -e HOME=/tmp -e VERSION -e ARCH -e FOLDER -e REPO_SIGNING_KEY "$tools" "$@"
