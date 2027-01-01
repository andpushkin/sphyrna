#!/usr/bin/env python3
"""Whole x86-64 programs on an arm64 computer, by sphyrna, box64 and QEMU, and the same programs for arm64: 7-Zip and OpenSSL.
Once on the fastest processor, and once on all of them with as many threads.

    programs_host_arm64.py [--sphyrna X] [--box64 X] [--qemu X] [--runs N] NATIVE SYSROOT

NATIVE has usr/lib/7zip/7z for arm64, SYSROOT the files of an x86-64 system with usr/lib/7zip/7z and usr/bin/openssl.
openssl for arm64 is that of this computer. The middle one of N runs counts. An engine whose program is not found is left out."""
import argparse, os, re, shutil, statistics, subprocess, sys
p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument("--sphyrna", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../target/release/sphyrna"))
p.add_argument("--box64", default="box64")
p.add_argument("--qemu", default="qemu-x86_64")
p.add_argument("--runs", type=int, default=3)
p.add_argument("native")
p.add_argument("sysroot")
a = p.parse_args()
n = os.cpu_count()
def clock(c):
    try: return int(open(f"/sys/devices/system/cpu/cpu{c}/cpufreq/cpuinfo_max_freq").read())
    except OSError: return 0
fastest = str(max(range(n), key=clock))
env = {**os.environ, "BOX64_LOG": "0", "BOX64_NOBANNER": "1", "BOX64_LD_LIBRARY_PATH": f"{a.sysroot}/usr/lib/x86_64-linux-gnu"}
engines = {"native": None, "sphyrna": [a.sphyrna, "--sysroot", a.sysroot], "box64": [a.box64], "QEMU": [a.qemu, "-cpu", "max", "-L", a.sysroot]}
engines = {k: c for k, c in engines.items() if not c or shutil.which(c[0])}

def seven(t): return ["lib/7zip/7z", "b", "1", f"-mmt{t}", "-md20"], lambda s: float(re.search(r"^Tot:.* (\d+)\s*$", s, re.M)[1])
def openssl(name): return lambda t: (["bin/openssl", "speed", "-seconds", "2", "-bytes", "16384", *(["-multi", str(t)] if t > 1 else []), "-evp", name], lambda s: float(re.search(r"(\d+\.\d+)k\s*$", s.strip())[1]) / 1000)
JOBS = {"7-Zip (MIPS)": seven, "AES-256-GCM (MB/s)": openssl("aes-256-gcm"), "ChaCha20-Poly1305 (MB/s)": openssl("chacha20-poly1305"), "SHA-256 (MB/s)": openssl("sha256")}

def measure(job, engine, threads):
    words, read = JOBS[job](threads)
    if engine: command = [*engine, f"{a.sysroot}/usr/{words[0]}", *words[1:]]
    else: own = f"{a.native}/usr/{words[0]}"; command = [own if os.path.exists(own) else os.path.basename(words[0]), *words[1:]]
    if threads == 1: command = ["taskset", "-c", fastest, *command]
    got = []
    for _ in range(a.runs):
        try: got.append(read(subprocess.run(command, capture_output=True, text=True, env=env, timeout=120).stdout))
        except (TypeError, subprocess.TimeoutExpired): return None
    return statistics.median(got)

for threads in (1, n):
    print(f"\n{'processor ' + fastest if threads == 1 else f'{n} processors, {n} threads':26}" + "".join(f"{e:>16}" for e in engines), flush=True)
    for job in JOBS:
        line, base = f"{job:26}", None
        for e, command in engines.items():
            v = measure(job, command, threads)
            base = base or v
            line += f"{'fails' if v is None else f'{v:.0f} ({100 * v / base:.0f} %)':>16}"
        print(line, flush=True)
