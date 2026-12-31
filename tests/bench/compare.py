#!/usr/bin/env python3
"""Speed of bench.c with sphyrna, box64 and QEMU, in percent of the same source built for this machine.

Build it for arm64, and for x86-64 at each level (dynamic: box64 cannot run static programs):

    gcc -O3 -ffp-contract=off -o DIR/bench.arm bench.c -lm
    x86_64-linux-gnu-gcc -O3 -ffp-contract=off -march=x86-64-v3 -o DIR/bench.v3 bench.c -lm

    compare.py [--cpu N] [--sphyrna X] [--box64 X] [--qemu X] DIR SYSROOT v1 v2 v3

SYSROOT has the files of an x86-64 system. All run one after another on one processor.
A `!` marks a result that differs from the native one. An engine whose program is not found is left out.
"""
import argparse
import math
import os
import shutil
import subprocess

p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument("--cpu", default="7")
p.add_argument("--sphyrna", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../target/release/sphyrna"))
p.add_argument("--box64", default="box64")
p.add_argument("--qemu", default="qemu-x86_64")
p.add_argument("dir")
p.add_argument("sysroot")
p.add_argument("level", nargs="+")
a = p.parse_args()

env = {**os.environ, "BOX64_LOG": "0", "BOX64_NOBANNER": "1", "BOX64_LD_LIBRARY_PATH": f"{a.sysroot}/usr/lib/x86_64-linux-gnu"}
engines = {"sphyrna": [a.sphyrna, "--sysroot", a.sysroot], "box64": [a.box64], "qemu": [a.qemu, "-cpu", "max", "-L", a.sysroot]}
engines = {n: c for n, c in engines.items() if shutil.which(c[0])}


def run(cmd):
    r = subprocess.run(["taskset", "-c", a.cpu, "timeout", "30", *cmd], capture_output=True, text=True, env=env)
    lines = [l.split() for l in r.stdout.splitlines()]
    return {l[0]: (l[1], float(l[2])) for l in lines if len(l) == 3}, f"exit {r.returncode} {r.stderr.strip()[-200:]}"


native, why = run([f"{a.dir}/bench.arm"])
if not native:
    raise SystemExit(f"bench.arm: {why}")
for level in a.level:
    results = {e: run([*c, f"{a.dir}/bench.{level}"]) for e, c in engines.items()}
    print(f"\n{level:11}" + "".join(f"{e:>10}" for e in results))
    ratios = {e: [] for e in results}
    for test, (check, speed) in native.items():
        row = f"{test:11}"
        for e, (r, _) in results.items():
            if test in r:
                ratios[e].append(r[test][1] / speed)
                row += f"{100 * ratios[e][-1]:9.0f}" + ("%" if r[test][0] == check else "!")
            else:
                row += f"{'-':>10}"
        print(row)
    whole = {e: len(x) == len(native) for e, x in ratios.items()}
    print(f"{'geo. mean':11}" + "".join(f"{100 * math.exp(sum(map(math.log, x)) / len(x)):9.0f}%" if whole[e] else f"{'-':>10}" for e, x in ratios.items()))
    for e in results:
        if not whole[e]:
            print(f"  {e}: {results[e][1]}")
