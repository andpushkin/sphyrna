#!/bin/bash
# Checks that each program of sphyrna has its own engine and no other. Needs programs with symbols, as cargo builds them, and nm.
#
#   tests/modules.sh [FOLDER]      by default target/release
set -euo pipefail
cd "$(dirname "$0")/.."
folder=${1:-target/release} bad=0
host=$(uname -m)

# check PROGRAM HAS... -- HASNOT...: functions by the beginning of their names. Small ones of the standard library that only mention a type do not count.
check() {
    local p=$1 names n want=1; shift
    names=$(nm -C "$folder/$p")
    for n; do
        if [ "$n" = -- ]; then want=0; continue; fi
        if grep -q "^[0-9a-f]* [tT] <*$n" <<<"$names"; then has=1; else has=0; fi
        [ $has = $want ] || { echo "WRONG   $p: $n $([ $want = 1 ] && echo "is missing" || echo "does not belong there")"; bad=1; }
    done
    echo "looked  $p"
}
x86=sphyrna_x86:: arm=sphyrna_arm:: kvm=sphyrna_kvm::
if [ "$host" = x86_64 ]; then
    check sphyrna $kvm -- $x86 $arm sphyrna_kvm::x86::
    check sphyrna-machine-x86_64 $x86 -- $arm $kvm
    # Its translated code runs in a KVM machine.
    check sphyrna-machine-aarch64 $arm sphyrna_kvm::x86:: -- $x86 sphyrna_kvm::pc::
else
    check sphyrna $kvm -- $x86 $arm sphyrna_jit:: sphyrna_linux::
    check sphyrna-machine-x86_64 $x86 sphyrna_jit::full:: -- $arm $kvm sphyrna_linux:: sphyrna_jit::arm::
    check sphyrna-machine-aarch64 $arm sphyrna_jit::arm:: -- $x86 $kvm sphyrna_linux:: sphyrna_jit::full::
    check sphyrna-program-x86_64 $x86 sphyrna_linux:: -- $arm $kvm sphyrna_machine:: sphyrna_jit::arm::
fi
[ $bad = 0 ] && echo "each has one engine"
exit $bad
