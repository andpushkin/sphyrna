#!/usr/bin/env python3
"""Why one engine is faster than another: times single kinds of work (parts.c) in a machine that runs nothing else, and here.

    parts.py [--cpu N] [--cc GCC] KERNEL NAME=COMMAND...

COMMAND boots a machine; {k} in it stands for KERNEL, one for Linux that all of them can start (QEMU needs a plain arm64 `Image`),
and {i} for the first files it gets, which hold only the program. It needs the serial port as its console, and has to say so to the
kernel. For example:

    parts.py Image "sphyrna=sphyrna boot --cpus 1 --kernel {k} --initrd {i} --append 'console=ttyS0 quiet mitigations=off'" \\
        "QEMU=qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a76 -accel tcg,thread=single -m 2048 -nographic
         -no-reboot -kernel {k} -initrd {i} -append 'console=ttyAMA0 quiet mitigations=off'"

Machines of another kind than this computer need a compiler for theirs (--cc), and then there is no column for this computer.
All of it is on one processor, the fastest if --cpu does not say another."""
import argparse, os, re, shlex, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument("--cpu"); p.add_argument("--cc", default=""); p.add_argument("kernel"); p.add_argument("engines", nargs="+")
a = p.parse_args()
def clock(c):
    try: return int(open(f"/sys/devices/system/cpu/cpu{c}/cpufreq/cpuinfo_max_freq").read())
    except OSError: return 0
cpu = a.cpu or str(max(range(os.cpu_count()), key=clock))

def archive(files):
    """A cpio archive, which is how Linux gets its first files."""
    out = b""
    for n, (name, mode, data) in enumerate([*files, ("TRAILER!!!", 0, b"")]):
        name = name.encode() + b"\0"
        out += b"070701" + b"".join(b"%08x" % v for v in (n + 1, mode, 0, 0, 1, 0, len(data), 0, 0, 5 if name == b"dev/console\0" else 0, 1 if name == b"dev/console\0" else 0, len(name), 0)) + name
        out += b"\0" * (-len(out) % 4) + data
        out += b"\0" * (-len(out) % 4)
    return out

results = {}
with tempfile.TemporaryDirectory() as d:
    program, first = os.path.join(d, "parts"), os.path.join(d, "first")
    subprocess.run([*(shlex.split(a.cc) or ["gcc"]), "-O2", "-static", "-o", program, os.path.join(HERE, "parts.c")], check=True)
    with open(program, "rb") as f, open(first, "wb") as to: to.write(archive([("dev", 0o40755, b""), ("dev/console", 0o20600, b""), ("init", 0o100755, f.read())]))
    for e in [*([] if a.cc else ["native=" + program]), *a.engines]:
        name, command = e.split("=", 1)
        r = subprocess.run(["taskset", "-c", cpu, *(w.format(k=a.kernel, i=first) for w in shlex.split(command))], stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=600)
        results[name] = {k: float(v) for k, v in re.findall(r"PART (\w+) ([\d.]+)", r.stdout)}
        if not results[name]: sys.exit(f"{name} gave no results: {r.stdout[-500:]}{r.stderr[-500:]}")
names = list(results)
print(f"{'nanoseconds':14}" + "".join(f"{n:>12}" for n in names))
for k in results[names[0]]:
    print(f"{k:14}" + "".join(f"{results[n].get(k, float('nan')):12.2f}" for n in names))
