#!/usr/bin/env python3
"""How fast a small x86-64 machine is, on Linux and on Windows: a kernel of Ubuntu with nothing but a shell, which does a few jobs.

   tests/bench/small.py make DIR [PROGRAM]...      in the container of dev/: writes `kernel` and `initrd` to DIR. The programs, which
                                                   have no libraries, run in a machine with several processors too, with the argument 0.5; each
                                                   ends with 0 if all is well
   tests/bench/small.py run DIR SPHYRNA [OPTION]...    boots that with a program for this system, and makes `disk.raw`. OPTIONs are for `sphyrna boot`, such as --cpus 4

   ROUNDS  how often, by default 3; the median counts      LIMIT  seconds for one round, by default 120
   DISK    what follows the name of the disk, such as ,temporary. Without it the disk is changed
   SLOW=1  less work, for an engine that interprets         MODULE=1  SPHYRNA is a module, such as sphyrna-machine-x86_64

   boot      from the start of the program until the first program of the machine runs
   loop      one round of a loop in a shell                 program  starting /bin/true once
   small     reading 4 KiB from the disk, one after the other
   read, write, network    a stream in large pieces: from the disk, to it, and from the machine to this computer through --forward

All is timed by the clock of this computer. Files of the disk are in the cache of this computer. It fails if the machine does not do all of it, does not
have as many processors as it should, its clock is wrong or complained about, or what is typed while it reads the disk takes more than half a second. Needs only Python for `run`, and no root."""
import json, os, re, socket, statistics, subprocess, sys, threading, time
HERE = os.path.dirname(os.path.abspath(__file__))
SLOW = os.environ.get("SLOW") == "1"
WORK = dict(LOOP=20_000, PROGRAMS=100, READ=512, SMALL=2_000, WRITE=128, SEND=128) if SLOW else dict(LOOP=3_000_000, PROGRAMS=3_000, READ=512, SMALL=20_000, WRITE=128, SEND=512)
INIT = r"""#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t devtmpfs d /dev; mount -t proc p /proc; mount -t sysfs s /sys; mount -t tmpfs t /tmp
echo "BENCH up"
broken() { echo "BENCH broken: $1"; cat /tmp/out; poweroff -f; }
job() { echo "BENCH begin $1"; shift; "$@" >/tmp/out 2>&1 || broken "$*"; echo "BENCH end"; }
loop() { i=0; while [ $i -lt $LOOP ]; do i=$((i + 1)); done; }
programs() { i=0; while [ $i -lt $PROGRAMS ]; do /bin/true; i=$((i + 1)); done; }
echo "BENCH time $(cut -d" " -f1 /proc/uptime)"
echo "BENCH processors $(nproc)"
echo "BENCH clock $(cat /sys/devices/system/clocksource/clocksource0/current_clocksource)"
job loop loop
job programs programs
job read dd if=/dev/vda of=/dev/null bs=1M count=$READ iflag=direct
job small dd if=/dev/vda of=/dev/null bs=4k count=$SMALL iflag=direct
job write dd if=/dev/zero of=/dev/vda bs=1M count=$WRITE oflag=direct
ip link set lo up; ip addr add 10.0.2.15/24 dev eth0; ip link set eth0 up; ip route add default via 10.0.2.2
mkdir /tmp/www; truncate -s ${SEND}M /tmp/www/data; httpd -p 80 -h /tmp/www
echo "BENCH serves"
read -r go </dev/ttyS0
echo "BENCH time $(cut -d" " -f1 /proc/uptime)"
# Who types is heard at once, however busy the disk is.
busy=; for n in 1 2 3 4; do while :; do dd if=/dev/vda of=/dev/null bs=4k iflag=direct 2>/dev/null; done & busy="$busy $!"; done
i=0; while [ $i -lt 5 ]; do sleep 0.2; echo "BENCH types"; read -r go </dev/ttyS0; echo "BENCH typed"; i=$((i + 1)); done
kill $busy; killall dd 2>/dev/null
[ $(nproc) = 1 ] || for p in /programs/*; do [ -x "$p" ] && job "${p##*/}" "$p" 0.5; done
# Linux says the first of these to every guest of Hyper-V that is not told more, and then takes the clock of Hyper-V.
dmesg | grep -v 'unstable due to running on Hyper-V' | grep -iE 'unstable|calibration failed|soft lockup|rcu.*stall|BUG:' | sed 's/^/BENCH complains /'
echo "BENCH done"; poweroff -f
"""

def make(to, programs):
    import shutil, tempfile
    sys.path.insert(0, os.path.join(HERE, "../machine"))
    from download import ubuntu_kernel
    os.makedirs(to, exist_ok=True)
    shutil.copyfile(ubuntu_kernel("amd64"), os.path.join(to, "kernel"))
    with tempfile.TemporaryDirectory() as root:
        for d in ("bin", "dev", "proc", "sys", "tmp", "programs"): os.mkdir(os.path.join(root, d))
        shutil.copy("/bin/busybox", os.path.join(root, "bin"))
        for p in programs: shutil.copy(p, os.path.join(root, "programs"))
        with open(os.path.join(root, "init"), "w") as f: f.write(INIT)
        os.chmod(os.path.join(root, "init"), 0o755)
        with open(os.path.join(to, "initrd"), "wb") as f: subprocess.run("find . | cpio -o -H newc --quiet", shell=True, cwd=root, stdout=f, check=True)

def receive(port):
    """All that the machine sends, and how long that took. It may need a moment until somebody listens there."""
    b = bytearray(1 << 20)
    for _ in range(100):
        with socket.create_connection(("127.0.0.1", port), timeout=30) as s:
            n, begin = 0, time.monotonic()
            try:
                s.sendall(b"GET /data HTTP/1.0\r\n\r\n")
                while k := s.recv_into(b): n += k
            except ConnectionError: pass
            # And a few words before it.
            if n > WORK["SEND"] << 20: return time.monotonic() - begin
        time.sleep(0.1)
    raise RuntimeError(f"only {n} bytes came")

def once(folder, program, options):
    with socket.socket() as s: s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]
    file = lambda n: os.path.join(folder, n)
    words = "console=ttyS0 quiet panic=-1 " + " ".join(f"{k}={v}" for k, v in WORK.items())
    command = [program, *([] if os.environ.get("MODULE") == "1" else ["boot"]), "--kernel", file("kernel"), "--initrd", file("initrd"), "--disk", file("disk.raw") + os.environ.get("DISK", ""),
               "--net", "--forward", f"{port}=80", "--memory", "1024", "--append", words, *options]
    said, took, times, heard, processors, clock, done, begin = [], {}, [], [], None, None, False, time.monotonic()
    p = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    limit = threading.Timer(float(os.environ.get("LIMIT") or 120), p.kill); limit.start()
    for l in p.stdout:
        now, l = time.monotonic(), l.decode(errors="replace").strip()
        said.append(l)
        if l == "BENCH up": took["boot"] = now - begin
        elif m := re.match("BENCH begin (.*)", l): job, since = m[1], now
        elif l == "BENCH end": took[job] = now - since
        elif m := re.match(r"BENCH processors (\d+)", l): processors = int(m[1])
        elif m := re.match(r"BENCH clock (.*)", l): clock = m[1]
        elif m := re.match(r"BENCH time ([\d.]+)", l): times.append((now, float(m[1])))
        elif l == "BENCH serves":
            try: took["network"] = receive(port)
            except (OSError, RuntimeError) as e: said.append(f"network: {e}"); p.kill(); break
            p.stdin.write(b"\n"); p.stdin.flush()
        elif l == "BENCH types": since = now; p.stdin.write(b"\n"); p.stdin.flush()
        elif l == "BENCH typed": heard.append(now - since)
        elif l == "BENCH done": done = True
    off = time.monotonic(); said += [l.decode(errors="replace").strip() for l in p.stdout]; code = p.wait(); limit.cancel()
    wanted = int(options[options.index("--cpus") + 1]) if "--cpus" in options else min(64, len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count())
    # Seconds by the clock of this computer and by that of the machine, which says it in steps of 10 ms.
    here, there = (b - a for a, b in zip(*times)) if len(times) == 2 else (0, 0)
    wrong = [w for w, bad in ((f"{here:.3f} s here are {there:.2f} s there", abs(here - there) > 0.05 + here / 1000), ("it did not do all", not done), (f"exit code {code}", code != 0),
                             (f"what was typed took {', '.join(f'{t:.2f}' for t in heard)} s", len(heard) != 5 or max(heard) > (5 if SLOW else 0.5)), (f"{processors} processors", processors != wanted),
                             ("it complains", any(l.startswith("BENCH complains") for l in said))) if bad]
    if wrong: print("The last that the machine said:", *said[-60:], "WRONG: " + ", ".join(wrong), sep="\n  "); sys.exit(1)
    # What the engine has counted, with SPHYRNA_STATS.
    for l in said:
        if l.startswith("sphyrna: ") and os.environ.get("SPHYRNA_STATS"): print(l)
    w = WORK
    return {"boot s": took["boot"], "loop us": took["loop"] / w["LOOP"] * 1e6, "program ms": took["programs"] / w["PROGRAMS"] * 1e3, "small us": took["small"] / w["SMALL"] * 1e6,
            "read MB/s": w["READ"] / took["read"], "write MB/s": w["WRITE"] / took["write"], "network MB/s": w["SEND"] / took["network"]}, clock

def run(folder, program, options):
    all, disk = [], os.path.join(folder, "disk.raw")
    if not os.path.exists(disk) or os.path.getsize(disk) != 512 << 20:
        with open(disk, "wb") as f:
            for _ in range(512): f.write(os.urandom(1 << 20))
    for n in range(int(os.environ.get("ROUNDS") or 3)):
        r, clock = once(folder, program, options); all.append(r)
        print(f"round {n + 1}, clock {clock}:", ", ".join(f"{k} {v:.4g}" for k, v in r.items()), flush=True)
    print("median:", json.dumps({k: float(f"{statistics.median(r[k] for r in all):.4g}") for k in all[0]}))

if len(sys.argv) > 2 and sys.argv[1] == "make": make(sys.argv[2], sys.argv[3:])
elif len(sys.argv) > 3 and sys.argv[1] == "run": run(sys.argv[2], sys.argv[3], sys.argv[4:])
else: sys.exit(__doc__)
