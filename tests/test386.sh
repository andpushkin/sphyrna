#!/bin/bash
# Runs test386.asm, a program by others that tests what processors did before 64 bits: real mode, protected mode, tasks and
# programs for 8086. It prints the results of some 45,000 calculations, and they have to be those of its reference.
# Needs curl, nasm and cargo. What it loads and builds is in target/test386.
set -euo pipefail
cd "$(dirname "$0")/.."
commit=cfd052d1e64d5375dea5a681c1eadeed64ceda2c
dir=$PWD/target/test386
mkdir -p "$dir"
if [ ! -d "$dir/$commit" ]; then
    curl -fsSL --retry 5 --retry-all-errors "https://codeload.github.com/barotto/test386.asm/tar.gz/$commit" -o "$dir/source.tar.gz"
    echo "7e6658d5f3013a9b481fa12f7d497ec5db45e8015beabab41b6f7e46613e85aa  $dir/source.tar.gz" | sha256sum --check --quiet
    mkdir -p "$dir/new" && tar -xzf "$dir/source.tar.gz" -C "$dir/new" --strip-components 1 && mv "$dir/new" "$dir/$commit"
fi
# Port 0xe9 is for text here. `BOCHS` leaves out one check, of an `arpl` that has nothing to write in memory that it may not write to.
settings=$dir/$commit/src/configuration.asm
sed -i 's/^OUT_PORT equ .*/OUT_PORT equ 0xe9/; s/^ROM128 equ .*/ROM128 equ 1/; s/^BOCHS equ .*/BOCHS equ 1/' "$settings"
nasm -i "$dir/$commit/src/" -f bin -w-all -o "$dir/rom" "$dir/$commit/src/test386.asm"
cargo build --release --locked -p sphyrna-x86 --example rom
"${CARGO_TARGET_DIR:-target}/release/examples/rom" "$dir/rom" >"$dir/out" 2>"$dir/steps" || { tail "$dir/steps"; exit 1; }
# The last step is for a program that got to its end.
grep -q 'halted in step 0xff' "$dir/steps" || { tail "$dir/steps"; exit 1; }
cmp "$dir/out" "$dir/$commit/test386-EE-reference.txt"
echo "all $(wc -l <"$dir/out") results are right"
