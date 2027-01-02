#!/bin/bash
# How fast x86-64 is on an arm64 computer without KVM, in three parts:
#
#   build   builds a small Linux kernel for x86-64 with an x86-64 GCC in an x86-64 Ubuntu
#   7-Zip   packs 12 MB of the kernel's sources, in the same Ubuntu
#   boot    boots the kernel that was just built, until its first program runs; the middle one of five times
#
#   tests/bench/kernel_build_host_arm64.sh [CASE...]      without a case: sphyrna qemu-system cross native
#
#   sphyrna           an x86-64 machine of `sphyrna boot`, which translates. One processor, make -j1
#   sphyrna-smp       the same with $CPUS processors and make -j$CPUS
#   qemu-system       the same machine from the same disk in qemu-system-x86_64 (TCG). One processor, make -j1
#   qemu-system-smp   the same with $CPUS processors and make -j$CPUS
#   cross             nothing is emulated: an arm64 container with a cross compiler and an arm64 7-Zip. make -j1. Needs Docker
#   cross-smp         the same with $CPUS processors and make -j$CPUS
#   native            the same container with its own compiler, which builds the kernel for arm64: what this computer does without x86-64
#   native-smp        the same with $CPUS processors and make -j$CPUS
#
# All is timed by the clock of this computer. What comes before, such as the boot of the machine with the compiler, is not timed.
# Sources are on a disk and what is built goes to memory. The sum of the kernel is shown: the same compiler must make the same kernel
# (that of `native` is another one).
#
#   PART     what to build: `all` for the whole kernel, or directories of it, by default kernel/sched/, five large files. Only `all` can boot
#   SPHYRNA  the program, by default target/release/sphyrna     QEMU   by default qemu-system-x86_64, with its options if it needs some
#   WORK     where files are kept, by default target/bench      CPUS   for the cases with -smp, by default 4
#   KERNEL   the version to build, by default 6.18.71           LIMIT  seconds for one case, by default 14400
#   RUNS     how often each case runs, by default 1
#   FAST     the processors to use, by default the fastest one, and for the cases with -smp the $CPUS fastest
#
# Needs curl, 8 GB of disk and 3 GB of free memory. No root. The first time it makes the disk of the machine, with sphyrna:
# Ubuntu 26.04 for x86-64 with GCC and 7-Zip. "GHz" is the clock of the fastest processor, on average during the build: if it
# differs between the cases, the seconds do not compare. Nothing else should run. Results are added to $WORK/results-arm64.txt.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
SPHYRNA=${SPHYRNA:-$ROOT/target/release/sphyrna} QEMU=${QEMU:-qemu-system-x86_64} WORK=${WORK:-$ROOT/target/bench}
KERNEL=${KERNEL:-6.18.71} CPUS=${CPUS:-4} LIMIT=${LIMIT:-14400} RUNS=${RUNS:-1} PART=${PART:-kernel/sched/}
# fastest N: the processors with the highest clock, such as 7,4
fastest() {
    for f in /sys/devices/system/cpu/cpu[0-9]*; do echo "$(cat "$f/cpufreq/cpuinfo_max_freq" 2>/dev/null || echo 0) ${f##*cpu}"; done |
        sort -k1,1rn -k2,2n | awk -v n="$1" 'NR <= n { printf "%s%s", sep, $2; sep = "," }'
}
ALL="sphyrna sphyrna-smp qemu-system qemu-system-smp cross cross-smp native native-smp"
for c in "$@"; do [[ " $ALL " == *" $c "* ]] || { sed -n '2,/^set /{s/^# \{0,1\}//p}' "$0"; exit 2; }; done
[ "$(uname -m)" = aarch64 ] || { echo "this is for arm64 computers" >&2; exit 1; }
mkdir -p "$WORK"; cd "$WORK"
exec 9>lock; flock -n 9 || { echo "another one runs in $WORK" >&2; exit 1; }
UBUNTU=https://cloud-images.ubuntu.com/minimal/releases/resolute/release
BASE=ubuntu-26.04-minimal-cloudimg-amd64
DISK=x86-64-$KERNEL.raw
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
fetch_sources() { fetch "https://cdn.kernel.org/pub/linux/kernel/v${KERNEL%%.*}.x/linux-$KERNEL.tar.xz" "https://cdn.kernel.org/pub/linux/kernel/v${KERNEL%%.*}.x/sha256sums.asc"; }

# What is timed, the same everywhere. $1: jobs, $2: what to build, $3: for which processor, $4: more for make
cat >work-x86-64.sh <<'X'
set -e
export KBUILD_BUILD_TIMESTAMP="Thu Jan 1 00:00:00 UTC 2026" KBUILD_BUILD_USER=bench KBUILD_BUILD_HOST=bench
make="make -s -C /src O=/out ARCH=$3 $4"
gcc=${4:+x86_64-linux-gnu-}gcc
cat >/out/init.c <<'Y'
#include <fcntl.h>
#include <sys/reboot.h>
#include <unistd.h>
// By the kernel's log, which needs no interrupt: this kernel cannot read how those of a machine without an 8259 are wired.
int main(void) { write(open("/dev/kmsg", O_WRONLY), "<0>BENCH booted\n", 16); reboot(RB_AUTOBOOT); for (;;); }
Y
$gcc -static -Os -s -Wl,--build-id=none -o /out/first /out/init.c
printf '%s\n' "dir /dev 0755 0 0" "nod /dev/console 0600 0 0 c 5 1" "nod /dev/kmsg 0600 0 0 c 1 11" "file /init /out/first 0755 0 0" >/out/files
$make tinyconfig
cat >>/out/.config <<'Y'
CONFIG_64BIT=y
CONFIG_PRINTK=y
CONFIG_TTY=y
CONFIG_BINFMT_ELF=y
CONFIG_BLK_DEV_INITRD=y
CONFIG_INITRAMFS_SOURCE="/out/files"
CONFIG_INITRAMFS_COMPRESSION_NONE=y
CONFIG_SERIAL_8250=y
CONFIG_SERIAL_8250_CONSOLE=y
CONFIG_ACPI=y
CONFIG_KERNEL_GZIP=y
Y
$make olddefconfig
for n in 64BIT PRINTK BINFMT_ELF BLK_DEV_INITRD SERIAL_8250_CONSOLE; do grep -q "^CONFIG_$n=y" /out/.config || { echo "no $n"; exit 1; }; done
$make -j$1 prepare
echo "BENCH compiler $(uname -m) $($gcc --version | head -1)"
what=$2; image=arch/x86/boot/bzImage; [ "$3" != arm64 ] || image=arch/arm64/boot/Image
[ "$what" != all ] || what=${image##*/}
echo "BENCH begin build"
$make -j$1 $what
echo "BENCH end build"
if [ "$2" = all ]; then
    cp /out/$image /result/kernel
    echo "BENCH sum $(sha256sum </result/kernel | cut -c1-16)"
else
    # Names of files and directories are the same, so the objects must be too.
    echo "BENCH sum $(cd /out; find $2 -name '*.o' | sort | xargs cat | sha256sum | cut -c1-16)"
fi
tar cf /out/some.tar -C /src --sort=name kernel mm
truncate -s 12M /out/some.tar
cat /out/some.tar >/dev/null
echo "BENCH begin 7-Zip"
7z a -mx=5 -mmt=$1 -bso0 -bsp0 /out/some.7z /out/some.tar
echo "BENCH end 7-Zip"
7z t -bso0 -bsp0 /out/some.7z
echo "BENCH packed $(stat -c %s /out/some.7z)"
X
PACKAGES="gcc make flex bison bc libc6-dev libelf-dev python3-minimal perl 7zip"

# The disk of the machine: Ubuntu, the compiler, the sources and the work.
make_disk() {
    fetch $UBUNTU/$BASE.squashfs $UBUNTU/SHA256SUMS
    fetch $UBUNTU/unpacked/$BASE-vmlinuz-generic $UBUNTU/unpacked/SHA256SUMS
    fetch_sources
    say "making the disk: Ubuntu, GCC and the sources (some minutes)"
    rm -f new.raw; truncate -s 6G new.raw
    cp "linux-$KERNEL.tar.xz" source.tar.xz; truncate -s %4096 source.tar.xz
    {   echo "PACKAGES='$PACKAGES'"; cat <<'X'
set -e
trap 'echo o >/proc/sysrq-trigger; sleep 60' EXIT
export PATH=/usr/sbin:/usr/bin:/sbin:/bin DEBIAN_FRONTEND=noninteractive R=/mnt
mountpoint -q /proc || mount -t proc proc /proc
mountpoint -q /sys || mount -t sysfs sys /sys
mountpoint -q /dev || mount -t devtmpfs dev /dev
date -s "@$BENCH_NOW" >/dev/null
mount -t tmpfs tmp /tmp
mkfs.ext4 -q -F /dev/vdc; mount /dev/vdc $R; cp -ax / $R
for d in proc sys dev; do mount --rbind /$d $R/$d; done
mount -t tmpfs tmp $R/tmp; mount -t tmpfs run $R/run
ip link set lo up; ip link set eth0 up; ip addr add 10.0.2.15/24 dev eth0; ip route add default via 10.0.2.2
rm -f $R/etc/resolv.conf; echo "nameserver 10.0.2.3" >$R/etc/resolv.conf
apt="chroot $R apt-get -q -y -o Dpkg::Use-Pty=0 -o Acquire::Retries=3 -o Acquire::Languages=none"
$apt update
$apt install --no-install-recommends $PACKAGES
$apt clean
mkdir -p $R/src $R/out $R/result
# What fills the last sector is no part of the archive, and xz takes zeros only by the four.
xz -dc /dev/vdd | tar xf - -C $R/src --strip-components=1
cat >$R/work.sh <<'WORK'
X
        cat work-x86-64.sh; cat <<'X'
WORK
# The first program of the machine: does the work and switches off.
cat >$R/bench-init <<'Y'
#!/bin/bash
trap 'echo o >/proc/sysrq-trigger; sleep 60' EXIT
export PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root
mountpoint -q /proc || mount -t proc proc /proc
mountpoint -q /sys || mount -t sysfs sys /sys
mountpoint -q /dev || mount -t devtmpfs dev /dev
date -s "@$BENCH_NOW" >/dev/null
mount -t tmpfs tmp /tmp; mount -t tmpfs -o size=1500M out /out; mount -t tmpfs result /result
bash /work.sh "$1" "${2//+/ }" x86_64 && tar cf /dev/vdb -C /result .
Y
chmod 755 $R/bench-init
umount -R $R
echo "BENCH done"
X
    } >script
    # The shell reads the line ends after the script as nothing.
    head -c $((4096 - $(stat -c %s script) % 4096)) /dev/zero | tr '\0' '\n' >>script
    timeout 3600 "$SPHYRNA" boot --memory 2048 --net --kernel $BASE-vmlinuz-generic \
        --append "console=ttyS0 quiet net.ifnames=0 panic=-1 mitigations=off BENCH_NOW=$(date +%s) root=/dev/vda rootfstype=squashfs ro init=/bin/bash -- /dev/vdb" \
        --disk $BASE.squashfs,ro --disk script,ro --disk new.raw --disk source.tar.xz,ro </dev/null 2>&1 | tr -d '\r' >prepare.log || true
    grep -q "^BENCH done" prepare.log || { tail -n 30 prepare.log; echo "the disk could not be made; see $WORK/prepare.log" >&2; exit 1; }
    rm script source.tar.xz; mv new.raw "$DISK"; sum_of_work >"$DISK.sum"
    say "the disk is ready"
}
sum_of_work() { { cat work-x86-64.sh; echo "$PACKAGES"; } | sha256sum; }
# The disk has a copy of what is timed: it is made again if that has changed.
need_disk() { [ -e "$DISK" ] && [ "$(sum_of_work)" = "$(cat "$DISK.sum" 2>/dev/null)" ] || make_disk; }

machine() { echo "console=ttyS0 quiet panic=-1 mitigations=off BENCH_NOW=$(date +%s) root=/dev/vda rw init=/bench-init -- $1 ${PART// /+}"; }
qemu() {
    local cpus=$1 mode=single; shift
    [ "$cpus" = 1 ] || mode=multi
    $QEMU -M q35 -accel tcg,thread=$mode -cpu Haswell -smp "$cpus" -nodefaults -no-reboot -display none -serial stdio "$@"
}
qemu_work() {
    qemu "$1" -m 2560 -kernel $BASE-vmlinuz-generic -append "$(machine "$1")" -drive "file=$DISK,format=raw,if=virtio,snapshot=on" -drive file=result.tar,format=raw,if=virtio
}
sphyrna_work() {
    "$SPHYRNA" boot --memory 2560 --cpus "$1" --kernel $BASE-vmlinuz-generic --append "$(machine "$1")" --disk "$DISK,temporary" --disk result.tar
}
# work CASE: the first two parts
work() {
    case $1 in
        sphyrna) sphyrna_work 1 ;;
        sphyrna-smp) sphyrna_work "$CPUS" ;;
        qemu-system) qemu_work 1 ;;
        qemu-system-smp) qemu_work "$CPUS" ;;
        cross) here 1 x86_64 CROSS_COMPILE=x86_64-linux-gnu- ;;
        cross-smp) here "$CPUS" x86_64 CROSS_COMPILE=x86_64-linux-gnu- ;;
        native) here 1 arm64 ;;
        native-smp) here "$CPUS" arm64 ;;
    esac </dev/null 2>&1
}
here() {
    local jobs=$1; shift
    docker run --rm --name sphyrna-bench --cpuset-cpus "$USE" --user "$(id -u):$(id -g)" --network none --tmpfs /out:exec,mode=1777 \
        -v "$PWD/linux-$KERNEL:/src:ro" -v "$PWD/work-x86-64.sh:/work.sh:ro" -v "$PWD/result:/result" sphyrna-bench:x86-64-cross \
        bash /work.sh "$jobs" "$PART" "$@"
}
# boot CASE: the third. The kernel ends with a reset, which ends the machine too
boot() {
    local line="console=ttyS0 quiet reboot=t"
    case $1 in
        sphyrna) "$SPHYRNA" boot --memory 256 --cpus 1 --kernel result/kernel --append "$line" ;;
        sphyrna-smp) "$SPHYRNA" boot --memory 256 --cpus "$CPUS" --kernel result/kernel --append "$line" ;;
        qemu-system) qemu 1 -m 256 -kernel result/kernel -append "$line" ;;
        qemu-system-smp) qemu "$CPUS" -m 256 -kernel result/kernel -append "$line" ;;
    esac </dev/null 2>&1
}
limited() { timeout "$LIMIT" taskset -c "$USE" bash -c '"$@"' run "$@" || true; }
# clock FILE: what the fastest processor does, each second, until somebody ends it
clock() { while sleep 1; do cat /sys/devices/system/cpu/cpu[0-9]*/cpufreq/scaling_cur_freq 2>/dev/null | sort -n | tail -n 1; done >"$1"; }
since() { awk "BEGIN { printf \"%.$2f\", $EPOCHREALTIME - $1 }"; }
measure() {
    local begin=0 l sum=- compiler="" boots="" at watch=; local -A time=([build]=- [7-Zip]=- [boot]=-)
    USE=${FAST:-$(fastest "$([[ "$1" = *-smp ]] && echo "$CPUS" || echo 1)")}
    rm -rf result; mkdir result; rm -f result.tar; truncate -s 64M result.tar
    while IFS= read -r l; do
        l=${l%$'\r'}; echo "$l" >&3
        case $l in
            *"BENCH begin "*) begin=$EPOCHREALTIME; say "$1: ${l##* }"; clock "clock-${l##* }" 3>&- 9>&- & watch=$! ;;
            *"BENCH end "*) time[${l##* }]=$(since "$begin" 1); kill "$watch" 2>/dev/null || true; watch= ;;
            *"BENCH sum "*) sum=${l##* } ;;
            *"BENCH compiler "*) compiler=${l#*BENCH compiler } ;;
        esac
    done 3>"$1.log" < <(limited work "$1")
    [ -z "$watch" ] || kill "$watch" 2>/dev/null || true
    # What a container leaves behind that ran out of time.
    [[ "$1" != cross* && "$1" != native* ]] || docker rm -f sphyrna-bench >/dev/null 2>&1 || true
    if [ "$sum" = - ] || [ "${time[7-Zip]}" = - ]; then printf '%-16s failed: %s\n' "$1" "$(grep . "$1.log" | tail -n 1)" | tee -a results-arm64.txt; return; fi
    if [ "$PART" = all ] && [[ "$1" != cross* && "$1" != native* ]]; then
        tar xf result.tar -C result
        [ "$(sha256sum <result/kernel | cut -c1-16)" = "$sum" ] || { echo "the kernel arrived damaged" >&2; exit 1; }
        say "$1: boot"
        for _ in 1 2 3 4 5; do
            begin=$EPOCHREALTIME at=
            while IFS= read -r l; do echo "$l" >&3; case $l in *"BENCH booted"*) at=$(since "$begin" 2) ;; esac; done 3>>"$1.log" < <(LIMIT=60 limited boot "$1")
            boots+="${at:-never}"$'\n'
        done
        time[boot]=$(printf %s "$boots" | sort -g | sed -n 3p)
    fi
    printf '%-16s %9s %9s %9s %6s   %s   %s\n' "$1" "${time[build]}" "${time[7-Zip]}" "${time[boot]}" "$(awk '$1 { f += $1; n++ } END { if (n) printf "%.1f", f / n / 1e6; else print "-" }' clock-build)" "$sum" "$compiler" | tee -a results-arm64.txt
}
[ $# -gt 0 ] || set -- sphyrna qemu-system cross native
for c; do case $c in
    sphyrna* | qemu-system*) need_disk ;;
    cross* | native*)
        fetch_sources
        [ -d "linux-$KERNEL" ] || { say "unpacking the sources"; mkdir -p unpack; tar xf "linux-$KERNEL.tar.xz" -C unpack; mv "unpack/linux-$KERNEL" .; rmdir unpack; }
        say "making the image with a cross compiler"
        docker build -q -t sphyrna-bench:x86-64-cross - >/dev/null <<X ;;
FROM ubuntu:26.04
RUN apt-get update -q && apt-get install -qy --no-install-recommends $PACKAGES gcc-x86-64-linux-gnu libc6-dev-amd64-cross && rm -rf /var/lib/apt/lists/*
X
esac; done
# `timeout` starts a program, which finds these there.
export SPHYRNA QEMU KERNEL CPUS PART BASE DISK USE; export -f work here boot qemu qemu_work sphyrna_work machine
{ echo "$(tr -d '\0' 2>/dev/null </proc/device-tree/model || echo arm64), Linux $(uname -r); $($QEMU --version 2>/dev/null | head -1 || true); builds of Linux $KERNEL: $PART; load $(cut -d' ' -f1 /proc/loadavg)"
    printf '%-16s %9s %9s %9s %6s   %-16s   %s\n' "in seconds" build 7-Zip boot GHz "the sum" compiler; } | tee -a results-arm64.txt
for _ in $(seq "$RUNS"); do for c; do measure "$c"; done; done
