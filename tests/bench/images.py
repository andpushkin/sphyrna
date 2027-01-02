#!/usr/bin/env python3
"""How fast a whole image is: Ubuntu 26.04's minimal disk image as it is downloaded, with its own boot loader and kernel, and a few jobs in it.

    images.py x86-64|arm64 ENGINE...      ENGINE is sphyrna, windows (sphyrna.exe, from WSL) or qemu (with KVM for the computer's own kind, else TCG)

   SPHYRNA      the program for Linux, by default target/release/sphyrna      SPHYRNA_EXE  that for Windows
   RUNS         by default 3; the engines take turns, and the median counts   CPUS, MEMORY  of the machine, by default all of this computer and 2048 MiB
   LIMIT        seconds for one run, by default 300. A run that takes longer is counted and done again, at most twice
   INSIDE       words before each command for Linux, such as `docker exec -i NAME`, where that has KVM or QEMU and this has not

   kernel    from the start of the program until Linux speaks, so firmware and boot loader
   boot      until somebody could log in                                ready     until the first boot has set up the system and the jobs begin
   loop      Python, 5 million rounds of a loop                         loops     as many of them at once as there are processors, 2 million rounds each
   sha256    of 300 MB                                                  gzip      30 MB of Python's library
   programs  starts /bin/true 1000 times, one after the other           disk      reads 512 MB of the disk, which the machine has not in its cache

All is timed by the clock of this computer. A run begins when other programs use less than one processor, or after a minute. Each run begins with a fresh copy of the image, which is made before the clock starts; on Windows it is `,temporary`.
Needs curl, qemu-img, xorriso, and for QEMU its firmware (OVMF, AAVMF). No root."""
import os, re, shlex, statistics, subprocess, sys, threading, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../machine"))
from download import UBUNTU, WORK, fetch
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
KIND, ENGINES = {"x86-64": "amd64", "arm64": "arm64"}.get(sys.argv[1] if sys.argv[1:] else ""), sys.argv[2:]
if not KIND or not ENGINES or not set(ENGINES) <= {"sphyrna", "windows", "qemu"}: sys.exit(__doc__)
get = lambda name, default: os.environ.get(name) or default
SPHYRNA, EXE = os.path.abspath(get("SPHYRNA", os.path.join(ROOT, "target/release/sphyrna"))), os.path.abspath(get("SPHYRNA_EXE", "sphyrna.exe"))
CPUS, MEMORY, RUNS, LIMIT, INSIDE = get("CPUS", str(min(64, len(os.sched_getaffinity(0))))), get("MEMORY", "2048"), int(get("RUNS", 3)), float(get("LIMIT", 300)), shlex.split(get("INSIDE", ""))
# Ends the emulator itself. To stop `docker exec` would leave it running.
END = ["timeout", "-k", "5", str(int(LIMIT))]
STEPS, JOBS = ["kernel", "boot", "ready"], ["loop", "loops", "sha256", "gzip", "programs", "disk"]
SCRIPT = r"""#!/bin/bash
set -E
# The serial port has another name in each kind of machine. The login would throw away what others write there.
for t in ttyAMA0 ttyS0; do stty -F /dev/$t >/dev/null 2>&1 && break; done
systemctl stop serial-getty@$t
say() { printf '\nBENCH %s\n' "$*" >/dev/$t; }
trap 'say "broken, line $LINENO"; poweroff -f' ERR
job() { say "begin $1"; shift; "$@" >/dev/null; say end; }
loop() { python3 -c "
a = 0
for i in range($1): a += i ^ 3"; }
loops() { for _ in $(seq $(nproc)); do loop 2000000 & done; wait; }
sha256() { head -c 300M /dev/zero | sha256sum; }
programs() { for _ in {1..1000}; do /bin/true; done; }
tar -cf /dev/shm/library /usr/lib/python3* 2>/dev/null; truncate -s 30M /dev/shm/library
say "machine Linux $(uname -r), $(nproc) processors, $([ -d /sys/firmware/efi ] && echo UEFI), root on $(findmnt -no SOURCE /)"
job loop loop 5000000; job loops loops; job sha256 sha256; job gzip gzip -c /dev/shm/library; job programs programs
# Ubuntu's own dd cannot read past the cache.
echo 3 >/proc/sys/vm/drop_caches; job disk dd if=/dev/vda of=/dev/null bs=1M count=512 status=none
say over; sync; poweroff -f
"""

def prepare():
    """The image as a raw disk, and a CD with what cloud-init shall do."""
    raw, seed = (os.path.join(WORK, f"images-{KIND}.{k}") for k in ("raw", "iso"))
    image = fetch(UBUNTU, f"ubuntu-26.04-minimal-cloudimg-{KIND}.img", "SHA256SUMS")
    if not os.path.exists(raw): subprocess.run([*INSIDE, "qemu-img", "convert", "-O", "raw", image, raw + ".part"], check=True); os.rename(raw + ".part", raw)
    d = os.path.join(WORK, f"images-{KIND}-seed"); os.makedirs(d, exist_ok=True)
    data = "#cloud-config\nwrite_files:\n- path: /bench\n  permissions: '0755'\n  content: |\n" + "".join(f"    {l}\n" for l in SCRIPT.splitlines()) + "runcmd: [[/bench]]\n"
    for name, text in (("user-data", data), ("meta-data", "instance-id: bench\nlocal-hostname: bench\n")):
        with open(os.path.join(d, name), "w") as f: f.write(text)
    if os.path.exists(seed): os.remove(seed)
    subprocess.run([*INSIDE, "xorriso", "-as", "mkisofs", "-quiet", "-V", "cidata", "-J", "-r", "-o", seed, d], check=True, capture_output=True)
    return raw, seed

def command(engine, raw, seed):
    """What to start, after a fresh copy was made."""
    common = ["--cpus", CPUS, "--memory", MEMORY, "--net", "--append", "console=ttyS0"]
    if engine == "windows":
        import windows; windows.WINDOWS = True
        from windows import near, path
        here = near(seed, f"images-{KIND}.{int(os.path.getmtime(seed))}.iso")
        return [EXE, "boot", path(near(raw)) + ",temporary", "--disk", path(here) + ",ro", *common]
    copy = raw + ".copy"
    subprocess.run(["cp", "--reflink=auto", "--sparse=always", raw, copy], check=True); os.sync()
    if engine == "sphyrna": return [*INSIDE, *END, SPHYRNA, "boot", copy, "--disk", seed + ",ro", *common]
    own = os.uname().machine == {"amd64": "x86_64", "arm64": "aarch64"}[KIND]
    code, vars, program = ("/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd", "qemu-system-x86_64") if KIND == "amd64" else ("/usr/share/AAVMF/AAVMF_CODE.no-secboot.fd", "/usr/share/AAVMF/AAVMF_VARS.fd", "qemu-system-aarch64")
    subprocess.run([*INSIDE, "cp", vars, raw + ".vars"], check=True)
    # With a random address for the kernel Linux keeps its page tables from programs, which slows system calls down. sphyrna gives no such number.
    machine = "q35" if KIND == "amd64" else "virt,gic-version=3,dtb-randomness=off"
    return [*INSIDE, *END, program, "-nodefaults", "-machine", machine, *(["-accel", "kvm", "-cpu", "host"] if own else ["-accel", "tcg,thread=multi", "-cpu", "cortex-a76" if KIND == "arm64" else "max"]),
            "-smp", CPUS, "-m", MEMORY, "-display", "none", "-serial", "stdio", "-drive", f"if=pflash,format=raw,readonly=on,file={code}", "-drive", f"if=pflash,format=raw,file={raw}.vars",
            "-drive", f"if=virtio,format=raw,file={copy}", "-drive", f"if=virtio,format=raw,readonly=on,file={seed}", "-nic", "user,model=virtio-net-pci"]

def quiet():
    """Until others use less than one processor for two seconds, or a minute is over. Says how many they use."""
    def busy():
        with open("/proc/stat") as f: v = [int(x) for x in f.readline().split()[1:9]]
        return sum(v) - v[3] - v[4]
    for _ in range(30):
        before = busy(); time.sleep(2)
        if (used := (busy() - before) / 2 / os.sysconf("SC_CLK_TCK")) < 1: break
    return used

def run(engine, raw, seed):
    """What took how long, or None if it did not get to the end."""
    c, log = command(engine, raw, seed), os.path.join(WORK, f"images-{KIND}-{engine}.log")
    took, job, over, machine, rest, begin = {}, None, False, "", b"", time.monotonic()
    # /mnt/c for Windows, whose programs do not like to begin in a directory of Linux.
    p = subprocess.Popen(c, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, cwd="/mnt/c" if engine == "windows" else None)
    limit = threading.Timer(LIMIT + 10, p.kill); limit.start()
    with open(log, "wb", 0) as f:
        while b := os.read(p.stdout.fileno(), 65536):
            now = time.monotonic(); f.write(b)
            *lines, rest = (rest + b).split(b"\n")
            for name, sign in (("kernel", b"Linux version"), ("boot", b"Login Prompts")):
                if any(sign in l for l in lines): took.setdefault(name, now - begin)
            for l in lines:
                if not (m := re.search(r"BENCH (begin|end|over|machine|broken)\s*(.*)", l.decode(errors="replace").strip())): continue
                if m[1] == "begin": job, since = m[2], now
                elif m[1] == "end": took[job] = now - since
                elif m[1] == "machine": machine = m[2]; took["ready"] = now - begin
                else: over = m[1] == "over"
    p.wait(); limit.cancel()
    return (took if over and {*STEPS, *JOBS} <= set(took) else print(f"{engine} did not do all: {took}", file=sys.stderr, flush=True)), machine

def main():
    os.makedirs(WORK, exist_ok=True)
    raw, seed = prepare()
    all, machines, failed = {e: [] for e in ENGINES}, {}, {e: 0 for e in ENGINES}
    for n in range(RUNS):
        for e in ENGINES:
            for _ in range(3):
                others = quiet()
                took, machines[e] = run(e, raw, seed)
                if took: break
                failed[e] += 1; os.replace(os.path.join(WORK, f"images-{KIND}-{e}.log"), os.path.join(WORK, f"images-{KIND}-{e}-failed.log"))
            else: sys.exit(f"{e} did not get to the end three times")
            all[e].append(took)
            print(f"run {n + 1}, {e} (others used {others:.1f} processors):", ", ".join(f"{k} {v:.2f}" for k, v in took.items()), file=sys.stderr, flush=True)
    for f in (raw + ".copy", raw + ".vars"):
        if os.path.exists(f): os.remove(f)
    for e, m in machines.items(): print(f"{e}: {m}" + (f"; {failed[e]} more runs did not get to the end" if failed[e] else ""))
    print(f"{'seconds, median of ' + str(RUNS):24}" + "".join(f"{e:>26}" for e in ENGINES))
    for j in [*STEPS, *JOBS]:
        v = [sorted(t[j] for t in all[e]) for e in ENGINES]
        print(f"{j:24}" + "".join(f"{f'{statistics.median(t):.2f} ({t[0]:.2f}-{t[-1]:.2f})':>26}" for t in v))
main()
