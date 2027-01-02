#!/usr/bin/env python3
"""Boots Ubuntu in a machine and tests the whole of it: processor, interrupts, clock, disks, network and power off.

   tests/machine/run.py x86-64|arm64     what kind of machine

   SPHYRNA  the program to test, by default target/release/sphyrna. In WSL this can be sphyrna.exe: see windows.py
   CPUS     how many processors the machine has, by default 1
   PROGRAMS programs without libraries that the machine shall run as well, each with the argument 0.5; they end with 0 if all is well
   LIMIT    how many seconds all of it may take, by default 400

Half of the checks are in `inside.py`, which is the first program of the machine. The other half are here, at the other end
of the network and the disks. Needs curl. Images are kept in target/machine."""
import hashlib, http.server, os, random, re, socket, subprocess, sys, threading, time
from download import UBUNTU, WORK, fetch, ubuntu_kernel
from windows import WINDOWS, near, path, through, work
START = os.getcwd()
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
KIND = {"x86-64": "amd64", "arm64": "arm64"}.get(sys.argv[1] if len(sys.argv) == 2 else "") or sys.exit(__doc__)
# What a run writes. Each kind has its own, so that several can run at the same time.
OWN = os.path.join(work() if WINDOWS else WORK, KIND + os.environ.get("CPUS", "1"))
SPHYRNA = os.environ.get("SPHYRNA", os.path.join(ROOT, "target/release/sphyrna"))
CPUS = int(os.environ.get("CPUS", 1))
LIMIT = float(os.environ.get("LIMIT", 400))
MIB = 1 << 20

def disk(name, content, size=0):
    """A disk that begins with this. What comes after a script must be nothing to its reader, so it is filled with line ends."""
    path = os.path.join(OWN, name)
    with open(path, "wb") as f:
        f.write(content + b"\n" * (-len(content) % 4096))
        if size: f.truncate(size)
    return path

DATA = random.Random(1).randbytes(24 * MIB)
class Server(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Length", str(len(DATA))); self.end_headers()
        self.wfile.write(DATA)
    def do_POST(self):
        h, left = hashlib.sha256(), int(self.headers["Content-Length"])
        while left:
            b = self.rfile.read(min(left, 65536))
            if not b: return
            h.update(b); left -= len(b)
        self.send_response(200); self.end_headers(); self.wfile.write(h.hexdigest().encode())
    def log_message(self, *_): pass

def own_address():
    """The machine cannot reach this computer by its loopback address. Nothing is sent to find another."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s: s.connect(("192.0.2.1", 9)); return s.getsockname()[0]

results, failed = [], []
def check(name, good, what=""):
    results.append(name)
    if not good: failed.append(name)
    print(f"{'ok    ' if good else 'FAILED'}  {name}{'' if good or not what else ': ' + str(what)}", flush=True)
def through_the_door(door):
    """A connection from here into the machine. It answers with the sum of what it got."""
    try:
        if WINDOWS: answer = through(door, DATA[:8 * MIB])
        else:
            with socket.socket(socket.AF_UNIX) as s:
                s.settimeout(60); s.connect(door); s.sendall(DATA[:8 * MIB]); s.shutdown(socket.SHUT_WR)
                answer = b""
                while b := s.recv(4096): answer += b
        check("a connection into the machine", answer.decode() == hashlib.sha256(DATA[:8 * MIB]).hexdigest(), answer)
    except OSError as e: check("a connection into the machine", False, e)

def main():
    os.makedirs(OWN, exist_ok=True)
    root = fetch(UBUNTU, f"ubuntu-26.04-minimal-cloudimg-{KIND}.squashfs", "SHA256SUMS")
    kernel = ubuntu_kernel(KIND)
    server = http.server.ThreadingHTTPServer((own_address(), 0), Server)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # The engine for arm64 machines on x86-64 has something of its own to protect.
    names = ["inside.py"] + (["../boot/pages.py"] + (["../boot/window.py"] if os.uname().machine == "x86_64" else []) if KIND == "arm64" else [])
    files = {}
    for n in names:
        with open(os.path.join(HERE, n)) as f: files[os.path.basename(n)] = f.read()
    programs = os.environ.get("PROGRAMS", "").split()
    settings = {"programs": [os.path.basename(p) for p in programs], "url": "http://%s:%d/" % server.server_address[:2], "sum": hashlib.sha256(DATA).hexdigest(), "files": files}
    script = disk("script", f"SETTINGS = {settings!r}\nexec(compile(SETTINGS['files']['inside.py'], 'inside.py', 'exec'))\n".encode())
    more = []
    for p in programs:
        with open(os.path.join(START, p), "rb") as f: more += ["--disk", path(disk("program-" + os.path.basename(p), f.read())) + ",ro"]
    raw, files_disk, door = disk("raw", b"", 64 * MIB), disk("files", b"", 256 * MIB), "./door"
    # The socket is in the directory where this runs, since the path of a socket has to be short.
    os.chdir(OWN)
    if WINDOWS:
        # There are no such sockets. A port that is free now.
        from windows import ask
        door = int(ask("powershell.exe", "-NoProfile", "-Command", "$l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $l.Start(); $l.LocalEndpoint.Port; $l.Stop()"))
    elif os.path.exists(door): os.remove(door)
    command = [SPHYRNA, "boot", "--memory", "1024", "--cpus", str(CPUS), "--net", "--forward", f"{door}=77", "--kernel", path(near(kernel)), "--append",
               "console=ttyS0 quiet root=/dev/vda rootfstype=squashfs ro mitigations=off net.ifnames=0 panic=-1 init=/usr/bin/python3 -- /dev/vdb",
               "--disk", path(near(root)) + ",ro", "--disk", path(script) + ",ro", "--disk", path(raw), "--disk", path(files_disk)] + more
    start = time.monotonic()
    p = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    late = threading.Event()
    def stop(): late.set(); p.kill()
    limit = threading.Timer(LIMIT, stop); limit.start()
    said, last, count, written, visitor = [], "the start of the machine", None, None, None
    for l in p.stdout:
        l = l.decode(errors="replace").strip()
        said.append(l)
        if m := re.search(r"TEST begins (.*)", l): last = m[1]
        elif m := re.search(r"TEST (ok|failed) (.*?)(?:: (.*))?$", l): check(m[2], m[1] == "ok", m[3]); last = "what comes after: " + m[2]
        elif m := re.search(r"TEST clock (\S+)", l): check("the time of day", abs(float(m[1]) - time.time()) < 5, m[1])
        elif m := re.search(r"TEST written (\S+)", l): written = m[1]
        elif "TEST door" in l: visitor = threading.Thread(target=through_the_door, args=(door,)); visitor.start()
        elif m := re.search(r"TEST count (\d+)", l): count = int(m[1])
    code = p.wait(); limit.cancel()
    if visitor: visitor.join()
    if late.is_set(): check(last, False, f"nothing more in {LIMIT:.0f} s")
    else: check("power off", code == 0 and count is not None, f"exit code {code}, during {last}")
    with open(raw, "rb") as f: check("the disk's file here has what was written", written == hashlib.file_digest(f, "sha256").hexdigest())
    inside = sum(1 for l in said if re.search("TEST (ok|failed) ", l))
    check("no check was left out", count == inside and visitor is not None, f"{inside} of {count}")
    if failed: print("\nThe last that the machine said:", *said[-60:], sep="\n  ")
    print(f"\n{len(results) - len(failed)} of {len(results)} checks passed, {time.monotonic() - start:.0f} s")
    sys.exit(bool(failed))
main()
