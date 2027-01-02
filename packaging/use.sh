#!/bin/sh
# Runs in a container, see test.sh: installs the package of the given kind, uses it once and removes it.
set -eu
case $1 in
    deb) export DEBIAN_FRONTEND=noninteractive; apt-get update -q; apt-get install -qy --no-install-recommends /dist/*.deb ;;
    rpm) if command -v dnf; then dnf install -y --setopt=install_weak_deps=False --setopt=fastestmirror=True --setopt=minrate=100k --setopt=timeout=15 /dist/*.rpm
         else zypper -n --no-gpg-checks install --no-recommends /dist/*.rpm; fi ;;
    pkg.tar.zst) pacman -Sy; pacman -U --noconfirm /dist/*.pkg.tar.zst ;;
    apk) apk add --allow-untrusted /dist/*.apk ;;
    tar.gz) tar xzf /dist/*.tar.gz -C /tmp; mkdir -p /usr/bin; mv /tmp/sphyrna-*/sphyrna /tmp/sphyrna-*/sphyrna-* /usr/bin/ ;;
esac
if [ "$(uname -m)" = x86_64 ]; then
    timeout 120 sphyrna boot --memory 512 --kernel /files/kernel --initrd /files/initrd --append "console=ttyS0 quiet rdinit=/hello" </dev/null | tee /tmp/said
    grep "hello from aarch64" /tmp/said
else
    sphyrna /files/avx
fi
version=$(sphyrna --version)
case $1 in
    deb) apt-get remove -qy sphyrna ;;
    rpm) if command -v dnf; then dnf remove -y sphyrna; else zypper -n remove sphyrna; fi ;;
    pkg.tar.zst) pacman -R --noconfirm sphyrna ;;
    apk) apk del sphyrna ;;
    tar.gz) rm /usr/bin/sphyrna /usr/bin/sphyrna-* ;;
esac
[ ! -e /usr/bin/sphyrna ] && [ ! -e /usr/lib/sphyrna ]
echo "$version"
