#!/usr/bin/env python3
"""The speed of every commit, in a table that grows. .github/workflows/speed.yml does all of this; docs/SPEED_HISTORY.md explains it.

    history.py measure --out FILE.csv [--rounds N] [--only GROUP] [--commit X --parent X --date X] OLD NEW
        Two builds of sphyrna by turns on this computer. They are the programs, with their modules next to them.
        On arm64: single x86-64 and 32-bit programs (bench.c), and machines for x86-64 and arm64 (parts.c). On x86-64: machines.
        Needs compilers as in tests/Dockerfile.
    history.py report FILE.csv...
        Writes what became slower or faster, as Markdown. The exit code is 3 if something became slower.
    history.py store DIRECTORY FILE.csv...
        Adds the results to DIRECTORY/YEAR-MONTH.csv, and writes an overview into DIRECTORY/README.md.

Times are the best of all rounds, in nanoseconds. Something became slower only if its time grew by more than LIMIT, and if in addition
every round of the new build was slower than every round of the old one: so a single disturbance counts for nothing. What looks slower then is
measured as often again, and all of these rounds count."""
import argparse, collections, csv, glob, math, os, platform, re, subprocess, sys, tempfile, time
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
LIMIT = 0.07
# For the middle of a whole group, where disturbances of single tests cancel each other.
GROUP_LIMIT = 0.04
FIELDS = ["date", "commit", "parent", "host", "processor", "group", "test", "nanoseconds", "before", "native", "verdict"]
REPOSITORY = "https://github.com/" + os.environ.get("GITHUB_REPOSITORY", "andpushkin/sphyrna")

def build(source, to, *compiler): subprocess.run([*compiler, "-o", to, os.path.join(HERE, source), "-lm"], check=True)

def archive(files):
    """A cpio archive, which is how Linux gets its first files."""
    out = b""
    for n, (name, mode, data) in enumerate([*files, ("TRAILER!!!", 0, b"")]):
        device = name == "dev/console"
        name = name.encode() + b"\0"
        out += b"070701" + b"".join(b"%08x" % v for v in (n + 1, mode, 0, 0, 1, 0, len(data), 0, 0, 5 * device, device, len(name), 0)) + name
        out += b"\0" * (-len(out) % 4) + data
        out += b"\0" * (-len(out) % 4)
    return out

def processor():
    """What the computer has. Only for arm64 it has to be made from numbers."""
    with open("/proc/cpuinfo") as f: s = f.read()
    if m := re.search(r"^model name\s*: (.*)", s, re.M): return m[1]
    return " + ".join(sorted({f"arm64 {a}:{b}" for a, b in re.findall(r"CPU implementer\s*: (\S+).*?CPU part\s*: (\S+)", s, re.S)}))

def fastest(n):
    """That many processors of this computer, as `taskset` wants them, or nothing if it has less."""
    def clock(c):
        try:
            with open(f"/sys/devices/system/cpu/cpu{c}/cpufreq/cpuinfo_max_freq") as f: return int(f.read())
        except OSError: return 0
    all_ = sorted(os.sched_getaffinity(0), key=clock, reverse=True)
    return ",".join(map(str, all_[:n])) if len(all_) >= n else None

def run(command, cpu):
    """What `bench` or `parts` say, as nanoseconds. And for a machine, how long it took until the program in it began."""
    begin, found = time.monotonic(), {}
    p = subprocess.Popen(["taskset", "-c", cpu, "timeout", "-k", "5", "150", *command], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, errors="replace")
    for l in p.stdout:
        if m := re.search(r"PART (\w+) ([\d.]+)", l): found[m[1]] = float(m[2])
        elif l.startswith("BEGIN"): found["boot"] = (time.monotonic() - begin) * 1e9
        # Without a result in its time it says that the speed is 0.
        elif (m := re.fullmatch(r"([\w-]+) [0-9a-f]+ ([\d.]+)\s*", l)) and float(m[2]): found[m[1]] = 1e9 / float(m[2])
    p.wait()
    return found

def judge(o, n):
    """What became of a test, from the times of all rounds before and after."""
    if not n: return "fails"
    if not o: return "new"
    if min(n) > min(o) * (1 + LIMIT) and min(n) > max(o): return "slower"
    if min(o) > min(n) * (1 + LIMIT) and min(o) > max(n): return "faster"
    return "same"

def measure(a):
    arm = platform.machine() == "aarch64"
    one, four, rows = a.cpu or fastest(1), fastest(4), []
    with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", os.path.join(ROOT, "target"))) as d:
        at = lambda *n: os.path.join(d, *n)
        # Each group: what runs here without sphyrna, the arguments for sphyrna, and the processors for both.
        groups = {}
        if arm:
            plain = ["-O3", "-ffp-contract=off"]
            build("bench.c", at("bench"), "gcc", *plain)
            for root, libraries, folders in [("root", a.libraries, ["lib64", "lib/x86_64-linux-gnu", "usr/lib/x86_64-linux-gnu"]), ("root32", a.libraries32, ["lib", "usr/lib"])]:
                for f in folders:
                    os.makedirs(os.path.dirname(at(root, f)), exist_ok=True)
                    os.symlink(libraries, at(root, f))
            for name, root, compiler in [
                ("x86-64-v1", "root", ["x86_64-linux-gnu-gcc", *plain]), ("x86-64-v3", "root", ["x86_64-linux-gnu-gcc", *plain, "-march=x86-64-v3"]),
                ("32-bit SSE", "root32", ["i686-linux-gnu-gcc", "-O2", "-msse2", "-mfpmath=sse"]), ("32-bit x87", "root32", ["i686-linux-gnu-gcc", "-O2"])]:
                file = at(name.replace(" ", "-"))
                build("bench.c", file, *compiler)
                groups["program " + name] = ([at("bench")], ["--sysroot", at(root), file], one)
        build("parts.c", at("parts"), "gcc", "-O2", "-static")
        sys.path.insert(0, os.path.join(ROOT, "tests/machine"))
        from download import ubuntu_kernel
        for guest, kind, compiler in [("x86-64", "amd64", "x86_64-linux-gnu-gcc" if arm else "gcc"), ("arm64", "arm64", "gcc" if arm else "aarch64-linux-gnu-gcc")]:
            if a.only and a.only not in f"machine {guest} with 4 processors": continue
            build("parts.c", at("init-" + kind), compiler, "-O2", "-static")
            with open(at("init-" + kind), "rb") as f, open(at("first-" + kind), "wb") as to:
                to.write(archive([("dev", 0o40755, b""), ("dev/console", 0o20600, b""), ("init", 0o100755, f.read())]))
            line = "console=ttyS0 quiet mitigations=off panic=-1"
            command = ["boot", "--memory", "512", "--kernel", ubuntu_kernel(kind), "--initrd", at("first-" + kind), "--append"]
            groups["machine " + guest] = ([at("parts")], [*command, line], one)
            # On x86-64 the processors of x86-64 machines are the business of the host's Linux.
            if four and (arm or guest == "arm64"): groups[f"machine {guest} with 4 processors"] = ([at("parts"), "together"], [*command, line + " -- together", "--cpus", "4"], four)
        for group, (own, arguments, cpu) in groups.items():
            if a.only and a.only not in group: continue
            native = run(own, cpu)
            old, new = got = collections.defaultdict(list), collections.defaultdict(list)
            def rounds(all_):
                # Who begins changes, in case the computer gets slower or faster.
                for r in all_:
                    for which in (1, 0) if r % 2 else (0, 1):
                        for test, t in run([(a.old, a.new)[which], *arguments], cpu).items(): got[which][test].append(t)
                    print(f"{group}: {r + 1} of {all_.stop}", file=sys.stderr, flush=True)
            tests = lambda: dict.fromkeys([*old, *new])
            rounds(range(a.rounds))
            if any(judge(old[t], new[t]) in ("slower", "fails") for t in tests()) or (mean([min(new[t]) / min(old[t]) for t in tests() if old[t] and new[t]]) or 0) > 1 + GROUP_LIMIT:
                print(f"{group}: something looks slower, so again", file=sys.stderr, flush=True)
                rounds(range(a.rounds, 2 * a.rounds))
            for test in tests():
                o, n = old[test], new[test]
                verdict = judge(o, n)
                number = lambda v: f"{v:.2f}" if v < 1000 else f"{v:.0f}"
                rows.append(dict(zip(FIELDS, [a.date, a.commit, a.parent, "arm64" if arm else "x86-64", processor(), group, test, number(min(n)) if n else "", number(min(o)) if o else "", number(native[test]) if test in native else "", verdict])))
    if not rows: sys.exit("nothing was measured")
    with open(a.out, "w", newline="") as f: write(f, rows)

def write(f, rows):
    w = csv.DictWriter(f, FIELDS, lineterminator="\n")
    w.writeheader()
    w.writerows(rows)
def read(files):
    rows = []
    for name in files:
        with open(name, newline="") as f: rows += csv.DictReader(f)
    return rows

def mean(x): return math.exp(sum(map(math.log, x)) / len(x)) if x else None
def middle(rows, over, under):
    """How many times more time `over` is than `under`, in the geometric mean of all tests that have both."""
    return mean([float(r[over]) / float(r[under]) for r in rows if r[over] and r[under]])
def grouped(rows, *by):
    g = collections.defaultdict(list)
    for r in rows: g[tuple(r[k] for k in by)].append(r)
    return g
def change(v): return "" if v is None else f"{100 * (v - 1):+.1f} %"
def of_native(v): return "" if not v else f"{100 / v:.0f} %"
def readable(t):
    if not t: return ""
    n, unit = next(u for u in ((1e9, "s"), (1e6, "ms"), (1e3, "µs"), (1, "ns")) if float(t) >= u[0] or u[0] == 1)
    return f"{float(t) / n:.3g} {unit}"

def report(a):
    rows = read(a.files)
    bad = [r for r in rows if r["verdict"] in ("slower", "fails")]
    good = [r for r in rows if r["verdict"] == "faster"]
    groups = grouped(rows, "host", "group")
    whole = {k: middle(g, "nanoseconds", "before") for k, g in groups.items()}
    worse = [k for k, v in whole.items() if v and v > 1 + GROUP_LIMIT]
    print("## Speed: " + (f"{len(bad)} test{'s' * (len(bad) > 1)} slower or failing" if bad else "a whole group became slower" if worse else "nothing became slower") + (f", {len(good)} faster" if good else ""))
    print(f"\n`{rows[0]['commit'][:9]}` and the commit before it, `{rows[0]['parent'][:9]}`, by turns on the same computer. Time, so less is better.\n")
    print("| Host | Group | Speed, of native | Time, all tests | |\n|---|---|--:|--:|---|")
    for k, g in groups.items(): print(f"| {k[0]} | {k[1]} | {of_native(middle(g, 'nanoseconds', 'native'))} | {change(whole[k])} | {'**slower**' if k in worse else ''} |")
    def table(some):
        print("| Host | Group | Test | Before | Now | Time | |\n|---|---|---|--:|--:|--:|---|")
        for r in some: print(f"| {r['host']} | {r['group']} | {r['test']} | {readable(r['before'])} | {readable(r['nanoseconds'])} | {change(middle([r], 'nanoseconds', 'before'))} | {r['verdict'] if r['verdict'] != 'same' else ''} |")
    if bad or good: print("\n### What changed\n"); table(bad + good)
    print("\n<details><summary>All tests</summary>\n"); table(rows); print("\n</details>\n")
    print("Computers: " + "; ".join(f"{h}: {p}" for h, p in grouped(rows, "host", "processor")) + f". A test counts as slower if it took {100 * LIMIT:.0f} % more time and every round was slower than all rounds before. "
          f"[What this is]({REPOSITORY}/blob/main/docs/SPEED_HISTORY.md)")
    sys.exit(3 if bad or worse else 0)

def store(a):
    os.makedirs(a.directory, exist_ok=True)
    for (month,), new in grouped([{**r, "month": r["date"][:7]} for r in read(a.files)], "month").items():
        if not re.fullmatch(r"\d{4}-\d\d", month): sys.exit(f"{month!r} is no month")
        file = os.path.join(a.directory, month + ".csv")
        # A repeated measurement takes the place of the first.
        again = {(r["commit"], r["host"]) for r in new}
        old = [r for r in (read([file]) if os.path.exists(file) else []) if (r["commit"], r["host"]) not in again]
        with open(file, "w", newline="") as f: write(f, sorted(old + [{k: r[k] for k in FIELDS} for r in new], key=lambda r: (r["date"], r["commit"], r["host"])))
    rows = read(sorted(glob.glob(os.path.join(a.directory, "*.csv")))[-3:])
    columns = sorted(grouped(rows, "host", "group"))
    commits = sorted(grouped(rows, "date", "commit").items(), reverse=True)[:60]
    with open(os.path.join(a.directory, "README.md"), "w") as f:
        print("# The speed of every commit\n\n[**As graphs**](https://andpushkin.github.io/sphyrna/speed.html)\n\nMade by CI: [what this is]" + f"({REPOSITORY}/blob/main/docs/SPEED_HISTORY.md). The numbers of each test are in the `.csv` files, one for each month.\n\n"
              "In percent of the speed that the same source has on that computer without sphyrna, as the geometric mean of all tests. In brackets, how much more or less **time** it takes than the commit before, measured by turns on the same computer. "
              "Only the brackets say what a commit did: the computers of GitHub differ from one run to the next.\n", file=f)
        print("| Commit | " + " | ".join(f"{g}, on {h}" for h, g in columns) + " | Slower or failed |\n|---|" + "--:|" * len(columns) + "---|", file=f)
        for (date, commit), all_ in commits:
            by = grouped(all_, "host", "group")
            cell = lambda c: f"{of_native(middle(by[c], 'nanoseconds', 'native'))} ({change(middle(by[c], 'nanoseconds', 'before'))})" if c in by else ""
            print(f"| {date[:10]} [`{commit[:9]}`]({REPOSITORY}/commit/{commit}) | " + " | ".join(map(cell, columns)) + " | " + ", ".join(f"{r['test']} ({r['group']}, {r['host']})" for r in all_ if r["verdict"] in ("slower", "fails")) + " |", file=f)

p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
s = p.add_subparsers(required=True)
m = s.add_parser("measure"); m.set_defaults(do=measure)
m.add_argument("--out", required=True); m.add_argument("--rounds", type=int, default=5); m.add_argument("--only"); m.add_argument("--cpu")
m.add_argument("--commit", default="unknown"); m.add_argument("--parent", default="unknown"); m.add_argument("--date", default=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()))
m.add_argument("--libraries", default="/usr/x86_64-linux-gnu/lib"); m.add_argument("--libraries32", default="/usr/i686-linux-gnu/lib")
m.add_argument("old"); m.add_argument("new")
r = s.add_parser("report"); r.set_defaults(do=report); r.add_argument("files", nargs="+")
t = s.add_parser("store"); t.set_defaults(do=store); t.add_argument("directory"); t.add_argument("files", nargs="+")
a = p.parse_args()
a.do(a)
