#!/bin/bash
# How fast x86-64 containers are on an x86-64 computer: with `sphyrna docker`, whose machine KVM runs, and with the Docker of the computer.
#
#   tests/bench/containers_host_x86-64.sh
#
# The two take turns RUNS times, by default 5, and the best result of each counts: with fast and slow cores there are two speeds.
# SPHYRNA is the program, by default target/release/sphyrna. Needs docker with its daemon, and /dev/kvm. In seconds.
set -euo pipefail
SPHYRNA=${SPHYRNA:-$(cd "$(dirname "$0")/../.." && pwd)/target/release/sphyrna} RUNS=${RUNS:-5}
IMAGE=python:3.13-alpine
program='
import time, hashlib, zlib
def job(n, f): s = time.perf_counter(); f(); print("AT", n, f"{time.perf_counter() - s:.2f}")
def loop():
    a = 0
    for i in range(20_000_000): a += i ^ 3
d = bytes(range(256)) * 4096 * 60
job(1, loop); job(2, lambda: [hashlib.sha256(d) for _ in range(3)]); job(3, lambda: zlib.compress(d[:60 << 20], 6))'
engine() { if [ "$1" = sphyrna ]; then shift; "$SPHYRNA" docker "$@"; else shift; docker "$@"; fi; }
for e in docker sphyrna; do for i in $IMAGE alpine; do engine $e image inspect $i >/dev/null 2>&1 || engine $e pull -q $i >/dev/null; done; done
echo "$(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -1); Linux $(uname -r), Docker $(docker version --format '{{.Server.Version}}'); in the machine Linux $("$SPHYRNA" docker run --rm alpine uname -r), Docker $("$SPHYRNA" docker version --format '{{.Server.Version}}'); no QEMU; load $(cut -d' ' -f1 /proc/loadavg)"
declare -A all
for _ in $(seq "$RUNS"); do for e in docker sphyrna; do
    said=$(engine $e run --rm $IMAGE python -c "$program")
    while read -r _ n v; do all[$e$n]+="$v "; done <<<"$said"
    begin=$EPOCHREALTIME; engine $e run --rm alpine true; all[${e}4]+="$(awk "BEGIN { printf \"%.2f\", $EPOCHREALTIME - $begin }") "
done; done
names=("" "Python, 20 million rounds of a loop" "SHA-256 of 190 MB" "zlib, 60 MB" "docker run --rm alpine true")
printf '%-36s%10s%10s\n' "" docker sphyrna
for n in 1 2 3 4; do printf '%-36s' "${names[n]}"; for e in docker sphyrna; do printf '%10s' "$(tr ' ' '\n' <<<"${all[$e$n]}" | grep . | sort -g | head -1)"; done; echo; done
