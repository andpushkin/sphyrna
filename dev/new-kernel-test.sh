#!/bin/bash
# Runs unit tests in a machine of sphyrna with the kernel of Ubuntu 26.04, for what the kernel here is too old for: since Linux 6.9 `--net` leaves received data in
# the kernel, and WSL has 6.6.
#
#   dev/new-kernel-test.sh -p sphyrna-host -p sphyrna-machine [--lib] [-- net]
set -euo pipefail
cd "$(dirname "$0")/.."
build=() more=()
while [ $# -gt 0 ]; do if [ "$1" = -- ]; then shift; more=("$@"); break; fi; build+=("$1"); shift; done
kernel=$(cd tests/machine && python3 -c 'import download; print(download.ubuntu_kernel("amd64"))')
# The machine has no libraries, so the programs bring theirs.
CARGO_TERM_COLOR=never dev/run.sh env CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=-Ctarget-feature=+crt-static KERNEL="$kernel" bash -euo pipefail -c '
    n=0; for a; do [ "$a" != -- ] || break; n=$((n + 1)); done
    build=("${@:1:n}") more=("${@:n+2}")
    cargo build --release --bin sphyrna 2>&1 | grep -E "^error" -A9 || true
    cargo test --release --target x86_64-unknown-linux-gnu --no-run --message-format=json-render-diagnostics "${build[@]}" |
        python3 -c "import json, sys; [print(m[\"executable\"]) for l in sys.stdin if l[0] == \"{\" for m in [json.loads(l)] if m.get(\"executable\") and m[\"profile\"][\"test\"]]" >/tmp/programs
    [ -s /tmp/programs ] || { echo "nothing was built"; exit 1; }
    mkdir -p /tmp/root/{bin,dev,proc,sys,tmp,tests}; cp /bin/busybox /tmp/root/bin; xargs cp -t /tmp/root/tests </tmp/programs; strip /tmp/root/tests/*
    { echo "#!/bin/busybox sh"; echo "/bin/busybox --install -s /bin; mount -t devtmpfs d /dev; mount -t proc p /proc; mount -t sysfs s /sys; mount -t tmpfs t /tmp; ip link set lo up; uname -r"
      echo "for t in /tests/*; do echo \"== \${t##*/}\"; timeout 60 \$t ${more[*]@Q} || echo FAILED; done; echo ALL DONE; poweroff -f"; } >/tmp/root/init
    chmod +x /tmp/root/init; (cd /tmp/root && find . | cpio -o -H newc --quiet) >/tmp/initrd
    timeout 120 target/dev/release/sphyrna boot --kernel "$KERNEL" --initrd /tmp/initrd --cpus 4 --memory 2048 --append "console=ttyS0 quiet panic=-1" </dev/null | tr -d "\r" | tee /tmp/log
    grep -q "^ALL DONE" /tmp/log && ! grep -q "^FAILED" /tmp/log' - "${build[@]}" -- "${more[@]}"
