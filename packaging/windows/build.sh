#!/bin/bash
# Builds the packages for Windows, on Linux, and puts them into dist/: an installer, made with Inno Setup, and a .zip.
#
#   packaging/windows/build.sh [x86_64]          also tries the installer, with Wine
#
# Needs docker.
set -euo pipefail
cd "$(dirname "$0")/../.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=${1:-x86_64}
case $arch in
    x86_64) target=x86_64-pc-windows-gnu ;;
    aarch64) echo "there is no program for arm64 Windows yet: see docs/superpowers/plans"; exit 1 ;;
    *) echo "for x86_64 or aarch64"; exit 1 ;;
esac
name=sphyrna-$VERSION-windows-$arch
out=target/packages/windows
rm -rf "$out"; mkdir -p "$out/$name" dist; rm -f "dist/$name"*
dev/run.sh cargo build --release --locked --target $target -p sphyrna --bin sphyrna
dev/run.sh sh -euc '
    x86_64-w64-mingw32-strip -o "$1/sphyrna.exe" "target/dev/$2/release/sphyrna.exe"
    x86_64-w64-mingw32-objdump -p "$1/sphyrna.exe" | sed -n "s/.*DLL Name: //p" | tr A-Z a-z | sort -u >"$1.dlls"' sh "$out/$name" $target
# It is one file: only what every Windows has, and the hypervisor is looked for when it is needed.
echo "needs $(tr '\n' ' ' <"$out/$name.dlls")"
if grep -vE '^(kernel32|ntdll|ws2_32|bcrypt|bcryptprimitives|iphlpapi|advapi32|userenv|msvcrt|ucrtbase|api-ms-win-[a-z0-9-]*)\.dll$' "$out/$name.dlls"; then echo "does not belong there"; exit 1; fi
# The large picture of the icon is a PNG, which has to be in the program just as it is in the file.
python3 - packaging/windows/sphyrna.ico "$out/$name/sphyrna.exe" <<'E'
import sys
icon, program = (open(f, "rb").read() for f in sys.argv[1:])
if icon[icon.index(b"\x89PNG"):] not in program: sys.exit("sphyrna.exe has no icon")
E
cp LICENSE README.md "$out/$name/"
dev/run.sh sh -euc 'cd "$1" && zip -qr "$2.zip" "$2"' sh "$out" "$name"
image=$(docker build -q - <packaging/windows/Dockerfile)
# Wine wants its files to belong to who runs it, so this is root, and what it makes is given away.
docker run --rm --init -v "$PWD:/sphyrna" -w /sphyrna "$image" xvfb-run -a bash -euc '
    wine "C:\\inno\\ISCC.exe" --quiet-progress "/DVersion=$1" "/DArch=$6" "/DFolder=Z:\\sphyrna\\$2" "/OZ:\\tmp" "Z:\\sphyrna\\packaging\\windows\\sphyrna.iss"
    packaging/windows/test.sh "/tmp/$3-setup.exe"
    install -o "$4" -g "$5" -m 755 "/tmp/$3-setup.exe" "$2/"' bash "$VERSION" "$out/$name" "$name" "$(id -u)" "$(id -g)" $arch
mv "$out/$name.zip" dist/; mv "$out/$name/$name-setup.exe" dist/
ls -l dist/$name*
