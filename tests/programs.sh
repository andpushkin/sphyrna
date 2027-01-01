#!/bin/bash
# Builds the programs in tests/x86 for x86-64, and narrow.c and x87.c for 32 bits, and runs them in every mode of `app`.
#
#   CC       a compiler for x86-64, by default that of gcc-x86-64-linux-gnu
#   LIBS     the x86-64 libraries to run with, by default those of libc6-amd64-cross
#   CC32, LIBS32  the same for 32 bits: gcc-i686-linux-gnu, libc6-dev-i386-cross
#   SPHYRNA  the program to test
set -euo pipefail
# One of the programs has a child that crashes.
ulimit -c 0
cd "$(dirname "$0")/.."
CC=${CC:-x86_64-linux-gnu-gcc} LIBS=${LIBS:-/usr/x86_64-linux-gnu/lib} SPHYRNA=${SPHYRNA:-target/release/sphyrna}
CC32=${CC32:-i686-linux-gnu-gcc} LIBS32=${LIBS32:-/usr/i686-linux-gnu/lib}
out=$PWD/target/programs
rm -rf "$out"; mkdir -p "$out/root/lib" "$out/root/usr/lib"
for d in lib64 lib/x86_64-linux-gnu usr/lib/x86_64-linux-gnu; do ln -s "$LIBS" "$out/root/$d"; done
mkdir -p "$out/root32"
for d in lib usr/lib; do mkdir -p "$out/root32/$(dirname $d)"; ln -s "$LIBS32" "$out/root32/$d"; done
$CC -O2 -mavx2 -mfma -o "$out/avx" tests/x86/avx.c -lm
$CC -O2 -o "$out/signals" tests/x86/signals.c
$CC -O2 -o "$out/native" tests/x86/native.c -lm
$CC -O2 -o "$out/x87" tests/x86/x87.c -lm
$CC -O2 -pthread -mcx16 -o "$out/processors" tests/x86/processors.c
$CC32 -O2 -pthread -o "$out/narrow" tests/x86/narrow.c
$CC32 -O2 -o "$out/x87-32" tests/x86/x87.c -lm
bad=0
for mode in "" --interp --ordered; do for t in avx signals native x87 processors narrow x87-32; do
    root=$out/root; case $t in narrow | *-32) root=$out/root32;; esac
    # shellcheck disable=SC2086
    if timeout 120 "$SPHYRNA" $mode --sysroot "$root" "$out/$t" >"$out/log" 2>&1; then echo "ok      $t $mode"
    else echo "FAILED  $t $mode, exit code $?"; tail -20 "$out/log"; bad=1; fi
done; done
# Not exact, and the program knows it.
for t in x87 x87-32; do
    root=$out/root; case $t in *-32) root=$out/root32;; esac
    if "$SPHYRNA" --x87 f64 --sysroot "$root" "$out/$t" fast >"$out/log" 2>&1; then echo "ok      $t --x87 f64"
    else echo "FAILED  $t --x87 f64, exit code $?"; tail -20 "$out/log"; bad=1; fi
done
exit $bad
