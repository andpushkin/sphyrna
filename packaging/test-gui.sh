#!/bin/bash
# Installs the packages in dist-gui/ with those in dist/, in containers of distributions, and looks whether the window program
# finds all its libraries and opens its window on a virtual display.
#
#   packaging/test-gui.sh                 all
#   packaging/test-gui.sh ubuntu:22.04    only this
set -euo pipefail
cd "$(dirname "$0")/.."
declare -A packages=([debian:stable]=deb [ubuntu:22.04]=deb [ubuntu:latest]=deb [fedora:latest]=rpm)
images=("$@"); [ ${#images[@]} -gt 0 ] || images=("${!packages[@]}")
logs=$(mktemp -d); trap 'rm -rf "$logs"' EXIT
declare -A jobs
for image in "${images[@]}"; do
    timeout -k 10 900 docker run --rm -i --init -v "$PWD/dist:/dist:ro" -v "$PWD/dist-gui:/dist-gui:ro" "$image" sh -eux >"$logs/${image//[:\/]/-}" 2>&1 <<'X' &
if command -v apt-get; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q; apt-get install -qy --no-install-recommends /dist/*.deb /dist-gui/*.deb mesa-vulkan-drivers xvfb x11-utils </dev/null
# Some of Fedora's mirrors are very slow: another one, then.
else dnf install -y --setopt=install_weak_deps=False --setopt=fastestmirror=True --setopt=minrate=100k --setopt=timeout=15 /dist/*.rpm /dist-gui/*.rpm mesa-vulkan-drivers xorg-x11-server-Xvfb xwininfo </dev/null; fi
version=$(sphyrna-gui --version)
! ldd /usr/bin/sphyrna-gui | grep "not found"
export XDG_RUNTIME_DIR=/tmp DISPLAY=:7
Xvfb :7 -screen 0 1280x800x24 >/dev/null 2>&1 &
for i in $(seq 60); do xwininfo -root >/dev/null 2>&1 && break; sleep 1; done
sphyrna-gui & gui=$!
for i in $(seq 60); do xwininfo -root -tree | grep '"sphyrna"' && break; kill -0 $gui; sleep 1; done
xwininfo -root -tree | grep '"sphyrna"'
kill $gui
if command -v apt-get; then apt-get remove -qy sphyrna; else dnf remove -y sphyrna; fi
# It does not work without the other one, and goes with it.
[ ! -e /usr/bin/sphyrna-gui ] && [ ! -e /usr/share/applications/sphyrna-gui.desktop ]
echo "$version"
X
    jobs[$image]=$!
done
result=0
for image in "${!jobs[@]}"; do
    if wait "${jobs[$image]}"; then echo "$image: passed, $(grep -o "^sphyrna-gui .*" "$logs/${image//[:\/]/-}" | tail -n 1)"
    else result=1; echo "$image: FAILED"; tail -n 40 "$logs/${image//[:\/]/-}" | sed 's/^/    /'; fi
done
exit $result
