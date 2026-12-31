#!/bin/bash
# Builds the programs in tests/x86 for x86-64 and runs them in every mode of `app`.
#
#   CC       a compiler for x86-64, by default that of gcc-x86-64-linux-gnu
#   LIBS     the x86-64 libraries to run with, by default those of libc6-amd64-cross
#   SPHYRNA  the program to test
set -euo pipefail
cd "$(dirname "$0")/.."
CC=${CC:-x86_64-linux-gnu-gcc} LIBS=${LIBS:-/usr/x86_64-linux-gnu/lib} SPHYRNA=${SPHYRNA:-target/release/sphyrna}
out=$PWD/target/programs
rm -rf "$out"; mkdir -p "$out/root/lib" "$out/root/usr/lib"
for d in lib64 lib/x86_64-linux-gnu usr/lib/x86_64-linux-gnu; do ln -s "$LIBS" "$out/root/$d"; done
$CC -O2 -mavx2 -mfma -o "$out/avx" tests/x86/avx.c -lm
$CC -O2 -o "$out/signals" tests/x86/signals.c
$CC -O2 -o "$out/native" tests/x86/native.c -lm
bad=0
for mode in "" --interp --ordered; do for t in avx signals native; do
    # shellcheck disable=SC2086
    if timeout 120 "$SPHYRNA" $mode --sysroot "$out/root" "$out/$t" >"$out/log" 2>&1; then echo "ok      $t $mode"
    else echo "FAILED  $t $mode, exit code $?"; tail -20 "$out/log"; bad=1; fi
done; done
exit $bad
