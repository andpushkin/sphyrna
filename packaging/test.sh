#!/bin/bash
# Installs the packages in dist/ in containers of distributions, and uses each once: on arm64 for an x86-64 program, on
# x86-64 for a small arm64 machine.
#
#   packaging/test.sh                all
#   packaging/test.sh debian:11      only this
#
# Needs docker and curl; on arm64 gcc-x86-64-linux-gnu, on x86-64 cpio and /dev/kvm.
set -euo pipefail
cd "$(dirname "$0")/.."

declare -A packages=(
    [debian:11]=deb [debian:stable]=deb [ubuntu:22.04]=deb [ubuntu:latest]=deb
    [almalinux:8]=rpm [almalinux:10]=rpm [fedora:latest]=rpm [opensuse/leap:latest]=rpm
    [archlinux:latest]=pkg.tar.zst
    [alpine:latest]=apk
    [busybox:latest]=tar.gz
)
files=$PWD/target/packages/files; mkdir -p "$files"
kvm=()
if [ "$(uname -m)" = x86_64 ]; then
    [ -e "$files/initrd" ] || tests/boot/alpine.sh "$files"
    kvm=(--device /dev/kvm)
else
    # There is no official image for others.
    unset 'packages[archlinux:latest]'
    x86_64-linux-gnu-gcc -static -O2 -mavx2 -mfma -o "$files/avx" tests/x86/avx.c -lm
fi
images=("$@")
[ ${#images[@]} -gt 0 ] || images=("${!packages[@]}")
for image in "${images[@]}"; do
    compgen -G "dist/*.${packages[$image]}" >/dev/null || { echo "there is no package for $image, see build.sh"; exit 1; }
done
logs=$(mktemp -d); trap 'rm -rf "$logs"' EXIT
declare -A jobs
for image in "${images[@]}"; do
    timeout -k 10 600 docker run --rm --init "${kvm[@]}" -v "$PWD/dist:/dist:ro" -v "$files:/files:ro" -v "$PWD/packaging/use.sh:/use.sh:ro" \
        "$image" sh -x /use.sh "${packages[$image]}" >"$logs/${image//[:\/]/-}" 2>&1 &
    jobs[$image]=$!
done
result=0
for image in "${!jobs[@]}"; do
    if wait "${jobs[$image]}"; then echo "$image: passed, $(tail -n 1 "$logs/${image//[:\/]/-}")"
    else result=1; echo "$image: FAILED"; tail -n 40 "$logs/${image//[:\/]/-}" | sed 's/^/    /'; fi
done
exit $result
