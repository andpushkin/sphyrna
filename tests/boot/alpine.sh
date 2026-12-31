#!/bin/bash
# Makes DIRECTORY/kernel and DIRECTORY/initrd, a small arm64 machine of Alpine Linux that says what it is and switches off:
#
#   tests/boot/alpine.sh DIRECTORY
#   sphyrna boot --memory 512 --kernel DIRECTORY/kernel --initrd DIRECTORY/initrd --append "console=ttyS0 quiet rdinit=/hello"
#
# Needs curl and cpio.
set -euo pipefail
from=https://dl-cdn.alpinelinux.org/alpine/v3.22/releases/aarch64/netboot
mkdir -p "$1"; cd "$1"
curl -fsS --retry 5 --retry-all-errors -o kernel "$from/vmlinuz-virt" -o initrd "$from/initramfs-virt"
work=$(mktemp -d); trap 'rm -r "$work"' EXIT
cat >"$work/hello" <<'X'
#!/bin/busybox sh
echo "hello from $(/bin/busybox uname -m)"
/bin/busybox poweroff -f
X
chmod 755 "$work/hello"
# Linux takes archives one after the other. Each begins at a multiple of 4.
truncate -s %4 initrd
(cd "$work" && echo hello | cpio -o -H newc --quiet) >>initrd
