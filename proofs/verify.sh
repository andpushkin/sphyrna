#!/bin/bash
# Checks the proofs in proofs/*/ against the source with Anneal, on x86-64 Linux. To install it, which takes 4 GB:
#
#   cargo install cargo-anneal --version 0.2.0-alpha.19 --locked && cargo anneal setup
set -euo pipefail
cd "$(dirname "$0")/.."
# Proofs name lemmas of Anneal and locals that its compiler made, so another version may need other proofs.
want="cargo-anneal 0.2.0-alpha.19"
have=$(cargo anneal --version 2>/dev/null) || { echo "Anneal is not installed; see the top of $0" >&2; exit 2; }
[ "$have" = "$want" ] || { echo "the proofs are for $want, and this is $have" >&2; exit 2; }
bad=0
for request in proofs/*/request.json; do
    name=$(basename "$(dirname "$request")") out=$PWD/target/proofs
    mkdir -p "$out"
    if cargo anneal verify --request "$request" --artifacts "$out/$name" --overwrite-artifacts >"$out/$name.log" 2>&1
    then echo "proven  $name"
    else echo "FAILED  $name, exit code $?"; cat "$out/$name.log"; bad=1; fi
done
exit $bad
