#!/usr/bin/env python3
"""A few jobs in a machine, each once and then eight of them at the same time: what several processors are good for.

    jobs.py x86-64|arm64 CPUS [qemu]

The machine is Ubuntu's minimal image with Python as its first program, the same in sphyrna and in QEMU (TCG). Times are in seconds by the clock of the machine.

   SPHYRNA  the program to measure, by default target/release/sphyrna
   QEMU     by default qemu-system-x86_64 or qemu-system-aarch64, with options if it needs some
   KERNEL   by default that of Ubuntu 26.04. QEMU cannot start the one for arm64 as it is, and needs it unpacked: an `Image`
   LIMIT    how many seconds all of it may take, by default 300

Needs curl. Images are kept in target/machine, as those of tests/machine/run.py."""
import os, shlex, subprocess, sys, tempfile, time
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../machine"))

def inside():
    import threading
    os.environ["PATH"] = "/usr/bin:/usr/sbin:/bin:/sbin"
    os.system("mount -t proc p /proc; mount -t tmpfs t /tmp; mount -t devtmpfs d /dev 2>/dev/null")
    def times(command, n):
        job = lambda: subprocess.run(["sh", "-c", command], check=True, stdout=subprocess.DEVNULL)
        all = [threading.Thread(target=job) for _ in range(n)]
        begin = time.time()
        for t in all: t.start()
        for t in all: t.join()
        return time.time() - begin
    with open("/tmp/z", "wb") as f: f.write(bytes(30 << 20))
    for name, command in [
        ("a loop in Python", '/usr/bin/python3 -c "print(sum(i*i%7 for i in range(600000)))"'),
        ("sha256sum of 30 MB", "sha256sum /tmp/z"),
        ("60 processes, one after another", "i=0; while [ $i -lt 60 ]; do /bin/true; i=$((i+1)); done"),
        ("30 MB through two pipes", "cat /tmp/z | cat | cat >/dev/null"),
        ("the start of Python, twice", "/usr/bin/python3 -c pass; /usr/bin/python3 -c pass"),
    ]:
        # The first time everything is read from the disk.
        times(command, 1)
        print("BENCH %-32s %6.2f %6.2f" % (name, times(command, 1), times(command, 8)), flush=True)
    with open("/proc/sysrq-trigger", "w") as f: f.write("o")
    time.sleep(20)

if os.getpid() == 1: inside()
if len(sys.argv) not in (3, 4) or sys.argv[1] not in ("x86-64", "arm64") or sys.argv[3:] not in ([], ["qemu"]): sys.exit(__doc__)
from download import UBUNTU, fetch, ubuntu_kernel
kind, cpus = {"x86-64": "amd64", "arm64": "arm64"}[sys.argv[1]], int(sys.argv[2])
root, kernel = fetch(UBUNTU, f"ubuntu-26.04-minimal-cloudimg-{kind}.squashfs", "SHA256SUMS"), os.environ.get("KERNEL") or ubuntu_kernel(kind)
with tempfile.NamedTemporaryFile() as script:
    # Python reads the line ends after it as nothing.
    with open(__file__, "rb") as f: text = f.read()
    script.write(text + b"\n" * (-len(text) % 4096)); script.flush()
    line = "console=%s quiet root=/dev/vda rootfstype=squashfs ro mitigations=off net.ifnames=0 panic=-1 init=/usr/bin/python3 -- /dev/vdb"
    if len(sys.argv) == 3:
        sphyrna = os.environ.get("SPHYRNA") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../target/release/sphyrna")
        command = [sphyrna, "boot", "--memory", "1024", "--cpus", str(cpus), "--kernel", kernel, "--append", line % "ttyS0", "--disk", root + ",ro", "--disk", script.name + ",ro"]
    else:
        name, machine, console = {"amd64": ("x86_64", ["-M", "q35", "-cpu", "Haswell"], "ttyS0"), "arm64": ("aarch64", ["-M", "virt,gic-version=3", "-cpu", "cortex-a76"], "ttyAMA0")}[kind]
        command = shlex.split(os.environ.get("QEMU") or "qemu-system-" + name) + machine + ["-accel", "tcg,thread=" + ("multi" if cpus > 1 else "single"), "-smp", str(cpus), "-m", "1024",
            "-nodefaults", "-display", "none", "-serial", "stdio", "-no-reboot", "-kernel", kernel, "-append", line % console]
        for d in root, script.name: command += ["-drive", f"file={d},format=raw,if=virtio,readonly=on"]
    print("%-32s %6s %6s" % (f"{sys.argv[1]}, {cpus} processor{'s'[:cpus > 1]}, {'sphyrna' if len(sys.argv) == 3 else 'QEMU'}", "one", "eight"), flush=True)
    begin, last, done = time.monotonic(), [], 0
    limit = ["timeout", os.environ.get("LIMIT", "300")]
    with subprocess.Popen(limit + command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace") as p:
        for l in p.stdout:
            last = (last + [l.rstrip()])[-15:]
            if l.startswith("BENCH "): done += 1; print(l[6:].rstrip(), flush=True)
    if p.returncode or done != 5: sys.exit("\n".join(last + [f"exit code {p.returncode}"]))
    print("%-32s %6.1f" % ("all of it, from start to off", time.monotonic() - begin))
