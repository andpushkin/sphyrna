#!/usr/bin/env python3
"""Tests machines with --bridge, on a bridge of Linux and on a network card, each with another computer on the same network.

   tests/machine/bridge.py x86-64|arm64     what kind of machine

   SPHYRNA  the program to test, by default target/release/sphyrna
   CPUS     how many processors a machine has, by default 1
   MIB      how much is sent in each direction, by default 24
   LIMIT    how many seconds all of it may take, by default 200

The networks are made in namespaces, and nothing outside of them changes. That needs root, or a kernel where everybody may make
namespaces of users. Needs iproute2. Images are kept in target/machine."""
import hashlib, http.server, os, random, re, socket, subprocess, sys, threading, time
from download import UBUNTU, WORK, fetch, ubuntu_kernel
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SPHYRNA = os.environ.get("SPHYRNA", os.path.join(ROOT, "target/release/sphyrna"))
LIMIT = float(os.environ.get("LIMIT", 200))
DATA = random.Random(1).randbytes(1 << 20) * int(os.environ.get("MIB", 24))
CARD, STRANGER = "52:54:00:aa:bb:cc", "02:00:00:00:00:77"

INSIDE = r'''
import ctypes, fcntl, hashlib, os, socket, struct, subprocess, sys, time, traceback, urllib.request
def tell(*what): sys.stdout.write("TEST " + " ".join(map(str, what)) + "\n"); sys.stdout.flush()
def check(name, f):
    try: tell("ok", name, "-", f())
    except Exception as e: tell("failed", name, "-", repr(e))
def ip(*a): subprocess.run(["ip", *a], check=True)
def equal(a, b): assert a == b, f"{a} is not {b}"
def same(url):
    t = time.monotonic(); b = urllib.request.urlopen(url, timeout=60).read(); t = time.monotonic() - t
    equal(hashlib.sha256(b).hexdigest(), SUM); return f"{len(b) / t / 1e6:.0f} MB/s in"
def back(url):
    b = b"x" * SIZE
    t = time.monotonic(); s = urllib.request.urlopen(url, b, timeout=60).read(); t = time.monotonic() - t
    equal(s.decode(), hashlib.sha256(b).hexdigest()); return f"{len(b) / t / 1e6:.0f} MB/s out"
def called(kind, here):
    # The other end connects when it is told to.
    with socket.create_server((here, 77), family=kind) as s:
        s.settimeout(30); tell("call", here)
        c, _ = s.accept(); h = hashlib.sha256()
        while b := c.recv(65536): h.update(b)
        c.sendall(h.hexdigest().encode()); c.close()
    return "answered"
def strangers():
    """What is sent to another computer while this one listens."""
    s = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(3)); s.settimeout(0.2)
    tell("ping"); seen, end = [], time.monotonic() + 3
    while time.monotonic() < end:
        try: f = s.recv(2048)
        except TimeoutError: continue
        seen.append(f[:6].hex(":"))
    assert STRANGER not in seen, seen
    return f"{len(seen)} packets, none of them"
def main():
    subprocess.run(["mount", "-t", "sysfs", "sysfs", "/sys"]); subprocess.run(["mount", "-t", "proc", "proc", "/proc"])
    check("the address of the card", lambda: equal(open("/sys/class/net/eth0/address").read().strip(), CARD))
    ip("link", "set", "lo", "up"); ip("link", "set", "eth0", "up")
    ip("addr", "add", NET + ".2/24", "dev", "eth0"); ip("addr", "add", NET6 + "::2/64", "dev", "eth0", "nodad")
    v4, v6 = f"http://{NET}.1:8000/", f"http://[{NET6}::1]:8000/"
    for name, url in ("IPv4", v4), ("IPv6", v6):
        check(f"get with {name}", lambda: same(url)); check(f"send with {name}", lambda: back(url))
    check("a connection into the machine with IPv4", lambda: called(socket.AF_INET, NET + ".2"))
    check("a connection into the machine with IPv6", lambda: called(socket.AF_INET6, NET6 + "::2"))
    if ALONE: check("what is for others is not heard", strangers)
    tell("end")
try: main()
except BaseException: traceback.print_exc()
sys.stdout.flush(); os.sync()
ctypes.CDLL(None).reboot(0x4321fedc)
'''

class Server(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Length", str(len(DATA))); self.end_headers(); self.wfile.write(DATA)
    def do_POST(self):
        h, left = hashlib.sha256(), int(self.headers["Content-Length"])
        while left and (b := self.rfile.read(min(left, 1 << 20))): h.update(b); left -= len(b)
        self.send_response(200); self.end_headers(); self.wfile.write(h.hexdigest().encode())
    def log_message(self, *_): pass
class Server6(http.server.ThreadingHTTPServer): address_family = socket.AF_INET6

def ip(*a): subprocess.run(["ip", *a], check=True)
def call(to):
    with socket.create_connection((to, 77), timeout=30) as s:
        s.sendall(DATA[:8 << 20]); s.shutdown(socket.SHUT_WR); answer = b""
        while b := s.recv(4096): answer += b
    return answer.decode() == hashlib.sha256(DATA[:8 << 20]).hexdigest()

def other_computer(card, net, net6, orders, answers):
    """Serves on its end of the network, and does what it is told a line at a time."""
    ip("link", "set", card, "up"); ip("addr", "add", net + ".1/24", "dev", card); ip("addr", "add", net6 + "::1/64", "dev", card, "nodad")
    for s in http.server.ThreadingHTTPServer((net + ".1", 8000), Server), Server6((net6 + "::1", 8000), Server): threading.Thread(target=s.serve_forever, daemon=True).start()
    print("ready", file=answers, flush=True)
    for l in orders:
        what, *more = l.split()
        try:
            if what == "call": good = call(more[0])
            else:
                ip("neigh", "replace", net + ".77", "lladdr", STRANGER, "dev", card)
                for _ in range(20): socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b"not for you", (net + ".77", 9)); time.sleep(0.05)
                good = True
        except OSError as e: good = e
        print(good, file=answers, flush=True)

def one(kind, case):
    """In a network namespace of its own."""
    own = os.path.join(WORK, f"bridge-{kind}-{case}"); os.makedirs(own, exist_ok=True)
    number = {"bridge": 1, "card": 2}[case]; net, net6, name = f"10.9.{number}", f"fd09:{number}", f"test{number}"
    (order_out, order_in), (answer_out, answer_in), (go_out, go_in) = os.pipe(), os.pipe(), os.pipe()
    # This shows the networks of where it was mounted.
    subprocess.run(["mount", "-t", "sysfs", "sysfs", "/sys"], check=True)
    ip("link", "set", "lo", "up")
    far = name if case == "bridge" else "far"
    pid = os.fork()
    if pid == 0:
        for f in order_in, answer_out, go_in: os.close(f)
        if case == "card": os.unshare(os.CLONE_NEWNET); os.write(answer_in, b"elsewhere\n")
        os.read(go_out, 1)
        try: other_computer(far, net, net6, os.fdopen(order_out), os.fdopen(answer_in, "w"))
        finally: os._exit(0)
    for f in order_out, answer_in: os.close(f)
    answers, orders = os.fdopen(answer_out), os.fdopen(order_in, "w")
    if case == "bridge": ip("link", "add", name, "type", "bridge")
    else:
        ip("link", "add", name, "type", "veth", "peer", "name", far); answers.readline()
        ip("link", "set", far, "netns", str(pid)); ip("link", "set", name, "up")
    os.write(go_in, b"x"); assert answers.readline().strip() == "ready"

    arch = {"x86-64": "amd64", "arm64": "arm64"}[kind]
    root, kernel = fetch(UBUNTU, f"ubuntu-26.04-minimal-cloudimg-{arch}.squashfs", "SHA256SUMS"), ubuntu_kernel(arch)
    settings = dict(SUM=hashlib.sha256(DATA).hexdigest(), SIZE=len(DATA), NET=net, NET6=net6, CARD=CARD, STRANGER=STRANGER, ALONE=case == "card")
    b = ("".join(f"{k} = {v!r}\n" for k, v in settings.items()) + INSIDE).encode()
    script = os.path.join(own, "script")
    with open(script, "wb") as f: f.write(b + b"\n" * (-len(b) % 4096))
    p = subprocess.Popen([SPHYRNA, "boot", "--memory", "1024", "--cpus", os.environ.get("CPUS", "1"), "--bridge", f"{name},{CARD}", "--kernel", kernel, "--append",
        "console=ttyS0 quiet root=/dev/vda rootfstype=squashfs ro mitigations=off net.ifnames=0 panic=-1 init=/usr/bin/python3 -- /dev/vdb",
        "--disk", root + ",ro", "--disk", script + ",ro"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    limit = threading.Timer(LIMIT, p.kill); limit.start()
    said, good, ended = [], 0, False
    bad = []
    for l in p.stdout:
        l = l.decode(errors="replace").strip(); said.append(l)
        if m := re.search(r"TEST (ok|failed) (.*)", l):
            print(f"{'ok    ' if m[1] == 'ok' else 'FAILED'}  {case}: {m[2].removesuffix(' - None')}", flush=True)
            if m[1] == "ok": good += 1
            else: bad.append(m[2])
        elif m := re.search(r"TEST (call|ping)(.*)", l):
            print(m[1], m[2], file=orders, flush=True)
            if (a := answers.readline().strip()) != "True": bad.append(f"the other computer: {a}"); print(f"FAILED  {case}: {bad[-1]}", flush=True)
        elif "TEST end" in l: ended = True
    code = p.wait(); limit.cancel(); orders.close(); os.waitpid(pid, 0)
    # A port of the bridge goes with the machine.
    left = [n for n in os.listdir("/sys/class/net") if n.startswith("sphyrna")]
    if left: bad.append(f"{left} is still there")
    if code or not ended or bad: print(f"FAILED  {case}: {bad}, exit code {code}. The last that it said:", *said[-30:], sep="\n  ", flush=True); return 1
    print(f"{case}: {good} checks passed", flush=True)
    return 0

def main():
    if len(sys.argv) == 3: sys.exit(one(*sys.argv[1:]))
    if len(sys.argv) != 2 or sys.argv[1] not in ("x86-64", "arm64"): sys.exit(__doc__)
    # Both use these.
    arch = {"x86-64": "amd64", "arm64": "arm64"}[sys.argv[1]]
    fetch(UBUNTU, f"ubuntu-26.04-minimal-cloudimg-{arch}.squashfs", "SHA256SUMS"); ubuntu_kernel(arch)
    apart = ["unshare", "--mount", "--net"] if os.geteuid() == 0 else ["unshare", "--user", "--map-root-user", "--mount", "--net"]
    sys.exit(any([p.wait() for p in [subprocess.Popen([*apart, sys.executable, __file__, sys.argv[1], case]) for case in ("bridge", "card")]]))
main()
