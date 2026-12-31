#!/bin/bash
# Installs sphyrna from the repositories in FOLDER/apt and FOLDER/rpm, in containers, with the commands of the website.
#
#   packaging/test-repos.sh FOLDER [IMAGE]...
#
# Needs docker and python3, which serves them at a port of 127.0.0.1.
set -euo pipefail
site=$(cd "$1" && pwd); shift
[ $# -gt 0 ] || set -- debian:stable ubuntu:22.04 fedora:latest almalinux:8 opensuse/leap:latest
port=8765
python3 -m http.server $port --bind 127.0.0.1 --directory "$site" >/dev/null 2>&1 & server=$!
log=$(mktemp); trap 'kill $server; rm -f "$log"' EXIT
real=https://andpushkin.github.io/sphyrna here=http://127.0.0.1:$port
for image; do
    docker run --rm -i --network host -e "real=$real" -e "here=$here" "$image" sh -eux >"$log" 2>&1 <<'X' || { tail -n 40 "$log"; echo "$image: FAILED"; exit 1; }
if command -v apt-get; then
    apt-get update -q; apt-get install -qy --no-install-recommends curl ca-certificates
    curl -fsSL -o /usr/share/keyrings/sphyrna.gpg $here/apt/sphyrna.gpg
    curl -fsSL $here/apt/sphyrna.sources | sed "s|$real|$here|" >/etc/apt/sources.list.d/sphyrna.sources
    apt-get update -q; apt-get install -qy --no-install-recommends sphyrna </dev/null
elif command -v zypper; then
    curl -fsSL $here/rpm/sphyrna.repo | sed "s|$real|$here|" >/etc/zypp/repos.d/sphyrna.repo
    zypper --gpg-auto-import-keys -n refresh; zypper -n install --no-recommends sphyrna </dev/null
else
    curl -fsSL $here/rpm/sphyrna.repo | sed "s|$real|$here|" >/etc/yum.repos.d/sphyrna.repo
    dnf install -y --setopt=install_weak_deps=False sphyrna </dev/null
fi
sphyrna boot --help 2>&1 | grep usage
command -v sphyrna
X
    echo "$image: passed"
done
