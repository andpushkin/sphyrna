#!/bin/bash
# How fast small jobs are in an arm64 machine on an x86-64 computer: Ubuntu 24.04 for arm64 with one processor and nothing but a shell.
#
#   tests/bench/shell_host_x86-64.sh [sphyrna|qemu-system]...      without one, both, one after the other
#
# Of RUNS machines, by default 5, it gives the best result of each job. In seconds, but for AES, where more is better.
# The best, because the clock of the processor changes: from heat, or from a service such as auto-cpufreq, which turns turbo off and on.
# QEMU runs without KVM (TCG), since its KVM on x86-64 is for x86-64 machines only.
#
#   SPHYRNA  the program, by default target/release/sphyrna     QEMU   by default qemu-system-aarch64
#   WORK     where files are kept, by default target/bench      RUNS   by default 5
#   ALL=1    shows every result, not only the best
#   FAST     the processors to use, by default all that are about as fast as the fastest
#
# Needs python3, curl, qemu-img, /dev/kvm and 5 GB of disk. No root. For numbers that mean something, nothing else should run.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
SPHYRNA=${SPHYRNA:-$ROOT/target/release/sphyrna} QEMU=${QEMU:-qemu-system-aarch64} WORK=${WORK:-$ROOT/target/bench} RUNS=${RUNS:-5}
# Fast cores only, where a processor has slow ones too: an engine that wanders gives any number between two.
FAST=${FAST:-$(for f in /sys/devices/system/cpu/cpu[0-9]*; do echo "$(cat "$f/cpufreq/cpuinfo_max_freq" 2>/dev/null || echo 0) ${f##*cpu}"; done | sort -rn | awk 'NR == 1 { most = $1 } $1 >= 0.9 * most { printf "%s%s", sep, $2; sep = "," }')}
[ $# -gt 0 ] || set -- sphyrna qemu-system
for c; do case $c in sphyrna | qemu-system) ;; *) sed -n '2,/^set /{s/^# \{0,1\}//p}' "$0"; exit 2 ;; esac; done
mkdir -p "$WORK"; cd "$WORK"
URL=https://cloud-images.ubuntu.com/minimal/releases/noble/release
BASE=ubuntu-24.04-minimal-cloudimg-arm64
# fetch URL NAME: a file of Ubuntu's, checked against the list next to it
fetch() {
    [ -e "$2" ] && return
    echo "== downloading $2" >&2
    curl -fsSL --retry 5 --retry-all-errors -o "$2.part" "$1/$2"
    curl -fsSL --retry 5 --retry-all-errors "$1/SHA256SUMS" | grep -E "^$(sha256sum <"$2.part" | cut -d' ' -f1) [ *]$2$" >/dev/null || { echo "$2 arrived damaged" >&2; exit 1; }
    mv "$2.part" "$2"
}
fetch $URL/unpacked $BASE-vmlinuz-generic
[ -e $BASE.raw ] || { fetch $URL $BASE.img; qemu-img convert -O raw $BASE.img new.raw; mv new.raw $BASE.raw; }

JOBS=(
    "mount -t tmpfs t /mnt; head -c 60M /dev/zero >/mnt/z; python3 -c 'print(1)'; sha256sum /usr/bin/python3.12 >/dev/null"
    "TIMEFORMAT='AT 1 %2R'; time python3 -c 's=0
for i in range(3000000): s+=i*i%7
print(s)'"
    "TIMEFORMAT='AT 2 %2R'; time sha256sum /mnt/z"
    "TIMEFORMAT='AT 3 %2R'; time gzip -c /usr/bin/python3.12 | wc -c"
    "TIMEFORMAT='AT 4 %2R'; time (for i in \$(seq 300); do /bin/true; done)"
    "TIMEFORMAT='AT 5 %2R'; time find /usr | wc -l"
    "TIMEFORMAT='AT 6 %2R'; time find /usr | wc -l"
    "TIMEFORMAT='AT 7 %2R'; time awk 'BEGIN{for(i=0;i<2000000;i++)x+=sin(i)*sqrt(i);print x}'"
    "openssl speed -seconds 1 -bytes 16384 -evp aes-128-gcm 2>/dev/null | awk 'END{printf \"AT 8 %d\\n\", \$NF/1000}'"
)
NAMES=("" "Python, 3 million rounds of a loop" "sha256sum of 60 MB" "gzip of the Python binary" "/bin/true 300 times" "find /usr, first time" "find /usr, second time" "awk, 2 million sin and sqrt" "OpenSSL AES-128-GCM, MB/s")
once() {
    local line="root=/dev/vda1 rw init=/bin/bash"
    case $1 in
        sphyrna) set -- "$SPHYRNA" boot --memory 2048 --cpus 1 --kernel $BASE-vmlinuz-generic --append "console=ttyS0 $line" --disk $BASE.raw,temporary ;;
        # With a random address for the kernel Linux keeps its page tables from programs, which slows system calls down. sphyrna gives none.
        *) set -- "$QEMU" -M virt,gic-version=3,dtb-randomness=off -cpu cortex-a76 -m 2048 -nographic -kernel $BASE-vmlinuz-generic -append "console=ttyAMA0 $line" \
            -drive file=$BASE.raw,format=raw,if=none,id=d,snapshot=on -device virtio-blk-device,drive=d ;;
    esac
    SHELL_ONLY=1 taskset -c "$FAST" python3 "$ROOT/tests/boot/session.py" 300 "${JOBS[@]}" -- "$@"
}
echo "$(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -1); Linux $(uname -r); $("$QEMU" --version 2>/dev/null | head -1 || true); processors $FAST; load $(cut -d' ' -f1 /proc/loadavg)"
declare -A all
for r in $(seq "$RUNS"); do for c; do
    once "$c" >"shell-$c.log"
    ! grep -E "No such file|not found|cannot" "shell-$c.log" || { echo "a job did not run; see $WORK/shell-$c.log" >&2; exit 1; }
    while read -r _ n v; do all[$c$n]+="$v "; done < <(grep '^AT ' "shell-$c.log")
done; done
printf '%-36s' ""; printf '%14s' "$@"; echo
for n in 1 2 3 4 5 6 7 8; do
    printf '%-36s' "${NAMES[n]}"
    for c; do printf '%14s' "$(tr ' ' '\n' <<<"${all[$c$n]:-}" | grep . | sort -g | if [ "$n" = 8 ]; then tail -n 1; else head -n 1; fi)"; done; echo
done
[ -z "${ALL:-}" ] || for k in "${!all[@]}"; do echo "$k: ${all[$k]}"; done | sort
