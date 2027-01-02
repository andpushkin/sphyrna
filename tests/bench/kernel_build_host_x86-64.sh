#!/bin/bash
# How fast arm64 is on an x86-64 computer, in three parts:
#
#   build   builds a Linux kernel with an arm64 GCC in an arm64 Ubuntu container of Docker
#   7-Zip   packs 60 MB of the kernel's sources with one thread for each processor, in the same container
#   boot    boots the kernel that was just built, until its first program runs; the middle one of five times
#
#   tests/bench/kernel_build_host_x86-64.sh [CASE...]      without a case, all of them one after the other
#
#   sphyrna           Docker runs in an arm64 machine of `sphyrna boot`, which uses KVM. One processor, make -j1
#   sphyrna-smp       the same with $CPUS processors and make -j$CPUS
#   qemu-system       the same machine from the same disk in qemu-system-aarch64, without KVM (TCG). One processor, make -j1
#   qemu-system-smp   the same with $CPUS processors and make -j$CPUS
#   qemu-system-kvm   the same with KVM. QEMU refuses: on x86-64 its KVM runs x86-64 machines only
#   qemu-user         the container runs on this computer's Docker, by qemu-user and binfmt_misc. make -j1. It cannot boot a kernel
#   qemu-user-smp     the same with make -j$CPUS
#   cross             nothing is emulated: an x86-64 container with a cross compiler and an x86-64 7-Zip. make -j1
#
# All is timed by the clock of this computer. The boot of the machine with Docker and the configuration of the kernel are not timed.
# Sources are on a disk and what is built goes to memory. The kernel is `tinyconfig`, and still
# less, with a console and one program inside. Its
# sum is shown: where the compiler is the same, the sum must be the same too.
#
#   SPHYRNA  the program, by default target/release/sphyrna     QEMU   by default qemu-system-aarch64
#   WORK     where files are kept, by default target/bench      CPUS   for the -smp cases, by default 8
#   KERNEL   the version to build, by default 6.18.71           LIMIT  seconds for one case, by default 5400
#   RUNS     how often each case runs, by default 1
#   FAST     the processors to use, by default all that are about as fast as the fastest
#
# Needs curl, xz, /dev/kvm, 12 GB of disk and 5 GB of free memory; Docker for the last three cases. No root. The first time it makes the
# disk of the machine, with sphyrna: Ubuntu 26.04 for arm64 with Docker, and in it an image of Ubuntu 24.04 with GCC and 7-Zip.
# "GHz" is how fast the fastest processor was on average during the build. If it differs between the cases, so did the computer: from heat, or
# from a service that turns turbo off when only one processor is busy, such as auto-cpufreq. Then the seconds do not compare.
# For numbers that mean something, nothing else should run. Results are added to $WORK/results.txt.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
SPHYRNA=${SPHYRNA:-$ROOT/target/release/sphyrna} QEMU=${QEMU:-qemu-system-aarch64} WORK=${WORK:-$ROOT/target/bench}
KERNEL=${KERNEL:-6.18.71} CPUS=${CPUS:-8} LIMIT=${LIMIT:-5400} RUNS=${RUNS:-1}
# Fast cores only, where a processor has slow ones too: an engine that wanders gives any number between two.
FAST=${FAST:-$(for f in /sys/devices/system/cpu/cpu[0-9]*; do echo "$(cat "$f/cpufreq/cpuinfo_max_freq" 2>/dev/null || echo 0) ${f##*cpu}"; done | sort -rn | awk 'NR == 1 { most = $1 } $1 >= 0.9 * most { printf "%s%s", sep, $2; sep = "," }')}
ALL="sphyrna sphyrna-smp qemu-system qemu-system-smp qemu-system-kvm qemu-user qemu-user-smp cross"
for c in "$@"; do [[ " $ALL " == *" $c "* ]] || { sed -n '2,/^set /{s/^# \{0,1\}//p}' "$0"; exit 2; }; done
[ "$(uname -m)" = x86_64 ] || { echo "this is for x86-64 computers" >&2; exit 1; }
mkdir -p "$WORK"; cd "$WORK"
UBUNTU=https://cloud-images.ubuntu.com/minimal/releases/resolute/release
BASE=ubuntu-26.04-minimal-cloudimg-arm64
TAG=sphyrna-bench
say() { echo "== $*" >&2; }

# fetch URL SUMS: a file, checked against a list of sums
fetch() {
    local name=${1##*/}
    [ -e "$name" ] && return
    say "downloading $name"
    curl -fsSL --retry 5 --retry-all-errors -o "$name.part" "$1"
    curl -fsSL --retry 5 --retry-all-errors "$2" | grep -E "^$(sha256sum <"$name.part" | cut -d' ' -f1) [ *]$name$" >/dev/null || { echo "$name arrived damaged" >&2; exit 1; }
    mv "$name.part" "$name"
}
# as_disk FILE: standard input as a disk. A shell reads the line ends after a script as nothing.
as_disk() { cat >"$1"; head -c $((4096 - $(stat -c %s "$1") % 4096)) /dev/zero | tr '\0' '\n' >>"$1"; }
# prepare KERNEL COMMANDLINE DISK...: runs a machine that must say BENCH done
prepare() {
    local kernel=$1 line=$2 d args=(); shift 2
    for d; do args+=(--disk "$d"); done
    timeout 1800 "$SPHYRNA" boot --memory 2048 --net --kernel "$kernel" --append "console=ttyS0 quiet net.ifnames=0 panic=-1 BENCH_NOW=$(date +%s) $line" "${args[@]}" </dev/null 2>&1 | tr -d '\r' >prepare.log || true
    grep -q "^BENCH done" prepare.log || { tail -n 30 prepare.log; echo "the disk could not be made; see $WORK/prepare.log" >&2; exit 1; }
}

# What is timed, the same in every container. $1: jobs, $2: more for make
cat >work.sh <<'X'
set -e
export KBUILD_BUILD_TIMESTAMP="Thu Jan 1 00:00:00 UTC 2026" KBUILD_BUILD_USER=bench KBUILD_BUILD_HOST=bench
make="make -s -C /src O=/out ARCH=arm64 $2"
gcc=${2:+aarch64-linux-gnu-}gcc
cat >/out/init.c <<'Y'
#include <stdio.h>
#include <sys/reboot.h>
int main(void) { puts("BENCH booted"); fflush(stdout); reboot(RB_POWER_OFF); for (;;); }
Y
$gcc -static -Os -s -Wl,--build-id=none -o /out/first /out/init.c
printf '%s\n' "dir /dev 0755 0 0" "nod /dev/console 0600 0 0 c 5 1" "file /init /out/first 0755 0 0" >/out/files
$make tinyconfig
cat >>/out/.config <<'Y'
CONFIG_PRINTK=y
CONFIG_TTY=y
CONFIG_BINFMT_ELF=y
CONFIG_BLK_DEV_INITRD=y
CONFIG_INITRAMFS_SOURCE="/out/files"
CONFIG_SERIAL_8250=y
CONFIG_SERIAL_8250_CONSOLE=y
CONFIG_SERIAL_OF_PLATFORM=y
CONFIG_SERIAL_AMBA_PL011=y
CONFIG_SERIAL_AMBA_PL011_CONSOLE=y
CONFIG_INITRAMFS_COMPRESSION_NONE=y
Y
# What an interrupt controller, a serial line and one program do not need, and tinyconfig leaves on once there is a terminal.
for n in INPUT SERIO VT HID_SUPPORT UNIX98_PTYS LEGACY_PTYS LDISC_AUTOLOAD RD_GZIP RD_BZIP2 RD_LZMA RD_XZ RD_LZO RD_LZ4 RD_ZSTD \
    INPUT_KEYBOARD INPUT_MOUSE KEYBOARD_ATKBD MOUSE_PS2 POWER_SUPPLY POWER_RESET DEBUG_KERNEL ELFCORE SERIAL_8250_16550A_VARIANTS SERIAL_8250_FSL; do
    sed -i "/^CONFIG_$n[= ]/d" /out/.config; echo "# CONFIG_$n is not set" >>/out/.config
done
$make olddefconfig
for n in PRINTK BINFMT_ELF BLK_DEV_INITRD SERIAL_OF_PLATFORM SERIAL_AMBA_PL011_CONSOLE; do grep -q "^CONFIG_$n=y" /out/.config || { echo "no $n"; exit 1; }; done
echo "BENCH compiler $(uname -m) $($gcc --version | head -1)"
echo "BENCH begin build"
$make -j$1 Image
echo "BENCH end build"
echo "BENCH sum $(sha256sum </out/arch/arm64/boot/Image | cut -c1-16)"
cp /out/arch/arm64/boot/Image /result/Image
tar cf /out/some.tar -C /src --sort=name kernel mm net/ipv4 fs/ext4 fs/xfs fs/btrfs lib arch/arm64
truncate -s 60M /out/some.tar
cat /out/some.tar >/dev/null
echo "BENCH begin 7-Zip"
7z a -mx=5 -mmt=$1 -bso0 -bsp0 /out/some.7z /out/some.tar
echo "BENCH end 7-Zip"
7z t -bso0 -bsp0 /out/some.7z
echo "BENCH packed $(stat -c %s /out/some.7z)"
X
cat >Dockerfile <<X
FROM ubuntu:24.04
ARG GCC
RUN apt-get update -q && apt-get install -qy --no-install-recommends gcc make flex bison bc libc6-dev python3 perl 7zip \$GCC && rm -rf /var/lib/apt/lists/*
COPY work.sh /work.sh
X

# The machine: Ubuntu, Docker and a kernel, as docker.raw and Image.
make_machine() {
    fetch $UBUNTU/$BASE.squashfs $UBUNTU/SHA256SUMS
    fetch $UBUNTU/unpacked/$BASE-vmlinuz-generic $UBUNTU/unpacked/SHA256SUMS
    say "making the machine: Ubuntu, Docker and a kernel"
    rm -f new.raw; truncate -s 8G new.raw; truncate -s 128M kernel.tar
    as_disk script <<'X'
set -e
trap 'echo o >/proc/sysrq-trigger; sleep 60' EXIT
export PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive R=/mnt
mountpoint -q /proc || mount -t proc proc /proc
mountpoint -q /sys || mount -t sysfs sys /sys
mountpoint -q /dev || mount -t devtmpfs dev /dev
[ -z "$BENCH_NOW" ] || date -s "@$BENCH_NOW" # the driver of the clock is a module
mount -t tmpfs tmp /tmp
mkfs.ext4 -q -F /dev/vdc; mount /dev/vdc $R; cp -ax / $R
for d in proc sys dev; do mount --rbind /$d $R/$d; done
mount -t tmpfs tmp $R/tmp; mount -t tmpfs run $R/run
ip link set lo up; ip link set eth0 up; ip addr add 10.0.2.15/24 dev eth0; ip route add default via 10.0.2.2
rm -f $R/etc/resolv.conf; echo "nameserver 10.0.2.3" >$R/etc/resolv.conf
printf '#!/bin/sh\nexit 101\n' >$R/usr/sbin/policy-rc.d; chmod 755 $R/usr/sbin/policy-rc.d
apt="chroot $R apt-get -q -y -o Dpkg::Use-Pty=0 -o Acquire::Retries=3 -o Acquire::Languages=none"
$apt update
# Only the kernel and its modules, not the 250 MB of firmware for real devices.
k=$(chroot $R apt-cache depends linux-image-virtual | sed -n "s/.*Depends: \(linux-image-[0-9].*\)/\1/p")
$apt install --no-install-recommends docker.io $k zstd
$apt clean
# Plain, as every emulator can load it. Ubuntu's file is an EFI program with one more in it, which has the packed kernel.
cat >$R/tmp/unpack.py <<'Y'
import glob, struct, subprocess, sys
b = open(sorted(glob.glob("/boot/vmlinuz-*"))[-1], "rb").read()
at = b.index(b"MZ\0\0zimg")
start, size = struct.unpack_from("<II", b, at + 8)
kind = b[at + 24:at + 56].rstrip(b"\0").decode()
with open("/tmp/Image", "wb") as f: subprocess.run([kind, "-dc"], input=b[at + start:at + start + size], stdout=f, check=True)
Y
chroot $R python3 /tmp/unpack.py
tar cf /dev/vdd -C $R/tmp Image
# The first program of the machine: starts Docker and nothing else, runs the script in $1, and switches off.
cat >$R/bench-init <<'Y'
#!/bin/bash
trap 'sync; echo o >/proc/sysrq-trigger; sleep 60' EXIT
export PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root
mountpoint -q /proc || mount -t proc proc /proc
mountpoint -q /sys || mount -t sysfs sys /sys
mountpoint -q /dev || mount -t devtmpfs dev /dev
[ -z "$BENCH_NOW" ] || date -s "@$BENCH_NOW" # the driver of the clock is a module
mkdir -p /dev/pts /dev/shm; mount -t devpts pts /dev/pts; mount -t tmpfs shm /dev/shm
mount -t tmpfs run /run; mount -t tmpfs tmp /tmp; mount -t cgroup2 cgroup /sys/fs/cgroup
modprobe overlay
ip link set lo up
dockerd --bridge none --iptables=false --ip6tables=false >/run/dockerd.log 2>&1 &
for n in $(seq 600); do docker version >/dev/null 2>&1 && break; sleep 1; done
docker version >/dev/null 2>&1 || tail -n 20 /run/dockerd.log
. "$@"
Y
chmod 755 $R/bench-init
cat >$R/bench-run <<'Y'
mkdir /tmp/result
docker run --rm --network none --tmpfs /out:exec -v /src:/src:ro -v /tmp/result:/result sphyrna-bench:arm64 bash /work.sh $1
tar cf /dev/vdb -C /tmp/result .
Y
sync; umount -R $R
echo "BENCH done"
X
    prepare $BASE-vmlinuz-generic "root=/dev/vda rootfstype=squashfs ro init=/bin/bash -- /dev/vdb" $BASE.squashfs,ro script,ro new.raw kernel.tar
    tar xf kernel.tar Image; rm kernel.tar script; mv new.raw docker.raw
}
# Its disk with the image of the container and the sources: disk-$KERNEL.raw. The image comes out as image.tar.
make_disk() {
    [ -e docker.raw ] || make_machine
    fetch "https://cdn.kernel.org/pub/linux/kernel/v${KERNEL%%.*}.x/linux-$KERNEL.tar.xz" "https://cdn.kernel.org/pub/linux/kernel/v${KERNEL%%.*}.x/sha256sums.asc"
    say "making the image of the container, and unpacking the sources"
    cp --sparse=always docker.raw new.raw
    truncate -s 1500M image.tar; tar cf files.tar Dockerfile work.sh; truncate -s %4096 files.tar
    cp "linux-$KERNEL.tar.xz" source.tar.xz; truncate -s %4096 source.tar.xz
    as_disk script <<'X'
set -e
ip link set eth0 up; ip addr add 10.0.2.15/24 dev eth0; ip route add default via 10.0.2.2
mkdir -p /root/image /src
tar xf /dev/vdc -C /root/image
DOCKER_BUILDKIT=0 docker build --network host -t sphyrna-bench:arm64 /root/image
# What fills the last sector is no part of the archive, and xz takes zeros only by the four.
xz -dc /dev/vdd | tar xf - -C /src --strip-components=1
docker save sphyrna-bench:arm64 | cat >/dev/vde
echo "BENCH done"
X
    prepare Image "root=/dev/vda rw init=/bench-init -- /dev/vdb" new.raw script,ro files.tar,ro source.tar.xz,ro image.tar
    rm files.tar source.tar.xz script; mv new.raw disk-$KERNEL.raw; cat Dockerfile work.sh | sha256sum >disk-$KERNEL.sum
    say "the disk is ready"
}
# The disk has a copy of what is timed: it is made again if that has changed.
need_disk() { [ -e disk-$KERNEL.raw ] && [ "$(cat Dockerfile work.sh | sha256sum)" = "$(cat disk-$KERNEL.sum 2>/dev/null)" ] || make_disk; }
need_sources() {
    fetch "https://cdn.kernel.org/pub/linux/kernel/v${KERNEL%%.*}.x/linux-$KERNEL.tar.xz" "https://cdn.kernel.org/pub/linux/kernel/v${KERNEL%%.*}.x/sha256sums.asc"
    [ -d "linux-$KERNEL" ] || { say "unpacking the sources"; mkdir -p unpack; tar xf "linux-$KERNEL.tar.xz" -C unpack; mv "unpack/linux-$KERNEL" .; rmdir unpack; }
}

machine() { echo "quiet net.ifnames=0 panic=-1 BENCH_NOW=$(date +%s) root=/dev/vda rw init=/bench-init -- /bench-run $1"; }
qemu() {
    local accel=$1 cpus=$2; shift 2
    $QEMU -M virt,gic-version=3,dtb-randomness=off -accel "$accel" -cpu cortex-a76 -smp "$cpus" -nographic -no-reboot -nic none "$@"
}
qemu_docker() {
    qemu "$1" "$2" -m 2048 -kernel Image -append "console=ttyAMA0 $(machine "$2")" -drive "file=disk-$KERNEL.raw,format=raw,if=none,id=d,snapshot=on" \
        -device virtio-blk-pci,drive=d -drive file=result.tar,format=raw,if=none,id=r -device virtio-blk-pci,drive=r
}
sphyrna_docker() { "$SPHYRNA" boot --memory 2048 --cpus "$1" --kernel Image --append "console=ttyS0 $(machine "$1")" --disk "disk-$KERNEL.raw,temporary" --disk result.tar; }
here() {
    local image=$1; shift
    docker run --rm --name "$TAG" --cpuset-cpus "$FAST" --user "$(id -u):$(id -g)" --network none --tmpfs /out:exec,mode=1777 -v "$PWD/linux-$KERNEL:/src:ro" -v "$PWD/result:/result" $image bash /work.sh "$@"
}
# work CASE: the first two parts
work() {
    case $1 in
        sphyrna) sphyrna_docker 1 ;;
        sphyrna-smp) sphyrna_docker "$CPUS" ;;
        qemu-system) qemu_docker tcg 1 ;;
        qemu-system-smp) qemu_docker tcg,thread=multi "$CPUS" ;;
        qemu-system-kvm) qemu_docker kvm 1 ;;
        qemu-user) here "--platform linux/arm64 $TAG:arm64" 1 ;;
        qemu-user-smp) here "--platform linux/arm64 $TAG:arm64" "$CPUS" ;;
        cross) here $TAG:cross 1 CROSS_COMPILE=aarch64-linux-gnu- ;;
    esac </dev/null 2>&1
}
# boot CASE: the third
boot() {
    case $1 in
        sphyrna) "$SPHYRNA" boot --memory 256 --cpus 1 --kernel result/Image --append "console=ttyS0 quiet" ;;
        sphyrna-smp) "$SPHYRNA" boot --memory 256 --cpus "$CPUS" --kernel result/Image --append "console=ttyS0 quiet" ;;
        qemu-system) qemu tcg 1 -m 256 -kernel result/Image -append "console=ttyAMA0 quiet" ;;
        qemu-system-smp) qemu tcg,thread=multi "$CPUS" -m 256 -kernel result/Image -append "console=ttyAMA0 quiet" ;;
    esac </dev/null 2>&1
}
limited() { timeout "$LIMIT" taskset -c "$FAST" bash -c '"$@"' run "$@" || true; }
# clock FILE: what the fastest processor does, each second, until somebody ends it
clock() { while sleep 1; do cat /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_cur_freq 2>/dev/null | sort -n | tail -n 1; done >"$1"; }
since() { awk "BEGIN { printf \"%.$2f\", $EPOCHREALTIME - $1 }"; }
measure() {
    local begin=0 l sum=- compiler="" boots="" at watch=; local -A time=([build]=- [7-Zip]=- [boot]=-)
    rm -rf result; mkdir result; rm -f result.tar; truncate -s 64M result.tar
    while IFS= read -r l; do
        l=${l%$'\r'}; echo "$l" >&3
        case $l in
            *"BENCH begin "*) begin=$EPOCHREALTIME; say "$1: ${l##* }"; clock "clock-${l##* }" 3>&- & watch=$! ;;
            *"BENCH end "*) time[${l##* }]=$(since "$begin" 1); kill "$watch" 2>/dev/null || true; watch= ;;
            *"BENCH sum "*) sum=${l##* } ;;
            *"BENCH compiler "*) compiler=${l#*BENCH compiler } ;;
        esac
    done 3>"$1.log" < <(limited work "$1")
    [ -z "$watch" ] || kill "$watch" 2>/dev/null || true
    # What a container leaves behind that ran out of time.
    case $1 in qemu-user* | cross) docker rm -f "$TAG" >/dev/null 2>&1 || true ;; esac
    if [ "$sum" = - ]; then printf '%-16s failed: %s\n' "$1" "$(grep . "$1.log" | tail -n 1)" | tee -a results.txt; return; fi
    case $1 in sphyrna* | qemu-system*)
        tar xf result.tar -C result
        [ "$(sha256sum <result/Image | cut -c1-16)" = "$sum" ] || { echo "the kernel arrived damaged" >&2; exit 1; }
        say "$1: boot"
        for _ in 1 2 3 4 5; do
            begin=$EPOCHREALTIME at=
            while IFS= read -r l; do echo "$l" >&3; case $l in *"BENCH booted"*) at=$(since "$begin" 2) ;; esac; done 3>>"$1.log" < <(LIMIT=60 limited boot "$1")
            boots+="${at:-never}"$'\n'
        done
        time[boot]=$(printf %s "$boots" | sort -g | sed -n 3p) ;;
    esac
    printf '%-16s %9s %9s %9s %6s   %s   %s\n' "$1" "${time[build]}" "${time[7-Zip]}" "${time[boot]}" "$(awk '$1 { f += $1; n++ } END { if (n) printf "%.1f", f / n / 1e6; else print "-" }' clock-build)" "$sum" "$compiler" | tee -a results.txt
}
# `timeout` starts a program, which finds these there.
export SPHYRNA QEMU KERNEL CPUS TAG FAST; export -f work boot here qemu qemu_docker sphyrna_docker machine

[ $# -gt 0 ] || set -- $ALL
for c; do case $c in
    sphyrna* | qemu-system*) need_disk ;;
    qemu-user*) need_disk; need_sources; docker load -q -i image.tar >/dev/null ;;
    cross) need_sources; say "making the image with a cross compiler"; mkdir -p image; cp Dockerfile work.sh image; docker build -q --build-arg "GCC=gcc-aarch64-linux-gnu libc6-dev-arm64-cross" -t $TAG:cross image >/dev/null ;;
esac; done
{ echo "$(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -1), Linux $(uname -r); $("$QEMU" --version 2>/dev/null | head -1 || true); builds Linux $KERNEL, minimal config; processors $FAST; load $(cut -d' ' -f1 /proc/loadavg)"
    printf '%-16s %9s %9s %9s %6s   %-16s   %s\n' "in seconds" build 7-Zip boot GHz "the kernel's sum" compiler; } | tee -a results.txt
for _ in $(seq "$RUNS"); do for c; do measure "$c"; done; done
