#!/bin/bash
# Checks the proofs in proofs/*/ against the source with Anneal, on x86-64 Linux. proofs/docker.sh does this with Docker only. To install it here, which takes 4 GB:
#
#   cargo install cargo-anneal --version 0.2.0-alpha.19 --locked && cargo anneal setup
set -euo pipefail
cd "$(dirname "$0")/.."
# Proofs name lemmas of Anneal and locals that its compiler made, so another version may need other proofs.
want="cargo-anneal 0.2.0-alpha.19"
have=$(cargo anneal --version 2>/dev/null) || { echo "Anneal is not installed; see the top of $0" >&2; exit 2; }
[ "$have" = "$want" ] || { echo "the proofs are for $want, and this is $have" >&2; exit 2; }
out=$PWD/target/proofs
mkdir -p "$out"
check() {
    name=$(basename "$(dirname "$1")")
    if cargo anneal verify --request "$1" --artifacts "$out/$name" --overwrite-artifacts >"$out/$name.log" 2>&1
    then echo "proven  $name"
    else echo "FAILED  $name, exit code $?"; cat "$out/$name.log"; return 1; fi
}
jobs=()
for request in proofs/*/request.json; do check "$request" & jobs+=($!); done
bad=0
for job in "${jobs[@]}"; do wait "$job" || bad=1; done
exit $bad
