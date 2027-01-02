#!/usr/bin/env python3
"""How fast an x86-64 machine is on an x86-64 computer: in sphyrna and in QEMU, whose machines KVM runs, and in VirtualBox.

   tests/bench/machines_host_x86-64.py [sphyrna] [qemu] [virtualbox]      without a name, all three

All boot the same disk, Ubuntu 26.04's minimal image, with its own boot loader, and the same jobs run by themselves then:

   boot      from the start of the program until Ubuntu has started its services
   loop      Python, 20 million rounds of a loop; one processor
   programs  starts /bin/true 2000 times, one after the other
   disk      reads 1 GB of the disk, past the cache of the machine but not past that of this computer
   network   gets 1 GB from this computer
   7-Zip     packs 300 MB of the kernel's sources, with all processors of the machine
   kernel    builds a small Linux kernel (tinyconfig for x86-64) in memory, with make -j$CPUS

All is timed by the clock of this computer. They take turns RUNS times and the best result of each counts. Nothing that a machine
writes to the disk is kept. arm64 is not here, since VirtualBox runs only machines of the computer's own kind.

   SPHYRNA  the program, by default target/release/sphyrna     RUNS    by default 5
   QEMU     by default qemu-system-x86_64                      OVMF    the directory of its firmware, by default /usr/share/OVMF
   WORK     where files are kept, by default target/bench      CPUS    processors of the machine, by default 8 or what FAST has
   KERNEL   the version to build, by default 6.18.71           MEMORY  of the machine, in MiB, by default 4096
   LIMIT    seconds for one machine, by default 900
   FAST     the processors to use, by default all that are about as fast as the fastest

Needs curl, qemu-img, /dev/kvm, 15 GB of disk, for QEMU the firmware OVMF, and for VirtualBox its kernel module: on Linux 7.0 that
of 7.2.8 or later. No root. The first time it makes the disk, with sphyrna:
it installs GCC and 7-Zip from Ubuntu. VirtualBox gets settings of its own in $WORK, so that your machines are not touched.
For numbers that mean something, nothing else should run."""
import glob, hashlib, http.server, os, re, shutil, socket, subprocess, sys, tempfile, threading, time
ALL = ("sphyrna", "qemu", "virtualbox")
if not set(sys.argv[1:]) <= set(ALL): sys.exit(__doc__)
if os.uname().machine != "x86_64": sys.exit("this is for x86-64 computers")
ENGINES = [e for e in ALL if e in (sys.argv[1:] or ALL)]
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
def setting(name, default): return type(default)(os.environ.get(name) or default)
def fast():
    """Fast cores only, where a processor has slow ones too: otherwise luck decides."""
    speeds = {}
    for n in os.sched_getaffinity(0):
        try: speeds[n] = int(open(f"/sys/devices/system/cpu/cpu{n}/cpufreq/cpuinfo_max_freq").read())
        except OSError: speeds[n] = 0
    return ",".join(str(n) for n in sorted(speeds) if speeds[n] >= 0.9 * max(speeds.values()))
SPHYRNA = os.path.abspath(setting("SPHYRNA", os.path.join(ROOT, "target/release/sphyrna")))
QEMU, OVMF = setting("QEMU", "qemu-system-x86_64"), setting("OVMF", "/usr/share/OVMF")
WORK = os.path.abspath(setting("WORK", os.path.join(ROOT, "target/bench")))
KERNEL, RUNS, MEMORY, LIMIT, FAST = setting("KERNEL", "6.18.71"), setting("RUNS", 5), setting("MEMORY", 4096), setting("LIMIT", 900), setting("FAST", fast())
ALLOWED = {n for p in FAST.split(",") for n in range(int(p.split("-")[0]), int(p.split("-")[-1]) + 1)}
CPUS = setting("CPUS", min(8, len(ALLOWED)))
UBUNTU, IMAGE = "https://cloud-images.ubuntu.com/minimal/releases/resolute/release", "ubuntu-26.04-minimal-cloudimg-amd64.img"
KERNELS, SOURCE = f"https://cdn.kernel.org/pub/linux/kernel/v{KERNEL.split('.')[0]}.x", f"linux-{KERNEL}.tar.xz"
JOBS = ["boot", "loop", "programs", "disk", "network", "7-Zip", "kernel"]
CURL = ["curl", "-fsSL", "--retry", "5", "--retry-all-errors"]

# What the disk has: it says that the boot is over, and gets the jobs from the address that is the answer.
STARTER = r"""#!/bin/bash
exec >/dev/ttyS0 2>&1 </dev/ttyS0
stty -echo
echo "BENCH up"
read -r url
# The network may need a moment more than the boot.
for _ in {1..300}; do python3 -c 'import sys, urllib.request; sys.stdout.buffer.write(urllib.request.urlopen(sys.argv[1] + "worker", timeout=2).read())' "$url" >/run/worker 2>/dev/null && break; sleep 0.1; done
exec bash /run/worker "$url" </dev/null
"""
# The jobs. They say on the serial port when they begin and end.
WORKER = r"""
url=$1
set -Eeo pipefail
trap 'echo "BENCH broken, line $LINENO"; sync; systemctl poweroff --force --force' ERR
job() { echo "BENCH begin $1"; shift; "$@"; echo "BENCH end"; }
loop() { python3 -c '
a = 0
for i in range(20_000_000): a += i ^ 3'; }
programs() { for _ in {1..2000}; do /bin/true; done; }
disk() { python3 -c '
import mmap, os
f, b, n = os.open("/bench/data", os.O_RDONLY | os.O_DIRECT), mmap.mmap(-1, 1 << 20), 0
while k := os.readv(f, [b]): n += k
assert n == 1 << 30'; }
network() { python3 -c '
import sys, urllib.request
n = 0
with urllib.request.urlopen(sys.argv[1] + "zeros") as f:
    while b := f.read(1 << 20): n += len(b)
assert n == 1 << 30' "$url"; }
pack() { 7z a -mx=3 -mmt="$(nproc)" /out/x.7z /out/sources >/dev/null; rm /out/x.7z; }
kernel() { make -s -C /bench/linux O=/out/build ARCH=x86 -j"$(nproc)" bzImage >/dev/null; [ -s /out/build/arch/x86/boot/bzImage ]; }
mkdir -p /out; mount -t tmpfs -o size=75% none /out
echo "BENCH machine Linux $(uname -r), $(nproc) processors"
job loop loop; job programs programs; job disk disk; job network network
head -c 300M /bench/data >/out/sources; job 7-Zip pack; rm /out/sources
make -s -C /bench/linux O=/out/build ARCH=x86 tinyconfig >/dev/null
job kernel kernel
echo "BENCH over"
systemctl poweroff --force --force
"""
SETUP = r"""#!/bin/bash
# The first boot: makes the disk ready.
exec >/dev/ttyS0 2>&1 </dev/null
set -ex
export DEBIAN_FRONTEND=noninteractive
for _ in 1 2 3; do apt-get -q update && break; sleep 5; done
apt-get -qy install --no-install-recommends gcc make flex bison bc libelf-dev libc6-dev xz-utils 7zip
apt-get clean
mkdir -p /bench/linux
python3 -c 'import sys, shutil, urllib.request; shutil.copyfileobj(urllib.request.urlopen(sys.argv[1]), sys.stdout.buffer)' URLsource | xz -dc >/bench/linux.tar
tar -xf /bench/linux.tar -C /bench/linux --strip-components=1
head -c 1G /bench/linux.tar >/bench/data; rm /bench/linux.tar
python3 -c 'import sys, shutil, urllib.request; shutil.copyfileobj(urllib.request.urlopen(sys.argv[1]), sys.stdout.buffer)' URLstarter >/bench/starter
chmod +x /bench/starter
# Nothing that looks for the card or the disk of one of them, and nothing that works at times of its own.
rm -f /etc/netplan/*; printf 'network: {version: 2, ethernets: {any: {match: {name: "e*"}, dhcp4: true}}}\n' >/etc/netplan/50-bench.yaml
chmod 600 /etc/netplan/50-bench.yaml
touch /etc/cloud/cloud-init.disabled
systemctl disable apt-daily.timer apt-daily-upgrade.timer
systemctl mask unattended-upgrades.service snapd.service snapd.socket snapd.seeded.service || true
cat >/etc/systemd/system/bench.service <<'X'
[Unit]
After=multi-user.target
[Service]
Type=oneshot
ExecStart=/bench/starter
[Install]
WantedBy=graphical.target
X
systemctl set-default graphical.target
systemctl enable bench.service
systemctl mask serial-getty@ttyS0.service
sync
echo "BENCH ready"
"""

def say(*t): print("==", *t, file=sys.stderr, flush=True)
def fetch(base, name, sums):
    if os.path.exists(name): return
    say("downloading", name)
    subprocess.run(CURL + ["-o", name + ".part", f"{base}/{name}"], check=True)
    listed = subprocess.run(CURL + [f"{base}/{sums}"], check=True, capture_output=True, text=True).stdout
    with open(name + ".part", "rb") as f: own = hashlib.file_digest(f, "sha256").hexdigest()
    if not any(l.replace("*", "").split() == [own, name] for l in listed.splitlines()): sys.exit(f"{name} arrived damaged")
    os.rename(name + ".part", name)

class Server(http.server.BaseHTTPRequestHandler):
    texts = {}
    def do_GET(self):
        name = self.path.lstrip("/")
        text = self.texts.get(name)
        if text is None and name not in ("source", "zeros"): return self.send_error(404)
        size = len(text) if text is not None else os.path.getsize(SOURCE) if name == "source" else 1 << 30
        self.send_response(200); self.send_header("Content-Length", str(size)); self.end_headers()
        if text is not None: self.wfile.write(text)
        elif name == "source":
            with open(SOURCE, "rb") as f: shutil.copyfileobj(f, self.wfile, 1 << 20)
        else:
            for _ in range(1 << 10): self.wfile.write(ZEROS)
    def log_message(self, *_): pass
ZEROS = bytes(1 << 20)
def serve():
    """A server that the machines reach. The loopback address is their own. Nothing is sent to find another."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s: s.connect(("192.0.2.1", 9)); own = s.getsockname()[0]
    s = http.server.ThreadingHTTPServer((own, setting("PORT", 18765)), Server)
    s.daemon_threads = True
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return "http://%s:%d/" % s.server_address[:2]

def listen(lines, kill, limit, log):
    """Yields what a machine says, each line with its time."""
    timer = threading.Timer(limit, kill); timer.start()
    try:
        with open(log, "wb") as f:
            for l in lines:
                now = time.monotonic(); f.write(l); f.flush()
                yield now, l.decode(errors="replace").strip()
    except OSError: pass
    finally: timer.cancel()
def pinned(): os.sched_setaffinity(0, ALLOWED)
def sphyrna(*options): return subprocess.Popen([SPHYRNA, "boot", *options], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, preexec_fn=pinned)

def qemu():
    """What one has to ask for to have it fast: KVM, the computer's own processor, devices of virtio. The rest is as QEMU has it by default."""
    shutil.copy(os.path.join(OVMF, "OVMF_VARS_4M.fd"), "machines-vars.fd")
    return subprocess.Popen([QEMU, "-nodefaults", "-no-user-config", "-machine", "q35,accel=kvm", "-cpu", "host", "-smp", str(CPUS), "-m", str(MEMORY), "-display", "none", "-serial", "stdio",
        "-drive", f"if=pflash,format=raw,readonly=on,file={OVMF}/OVMF_CODE_4M.fd", "-drive", "if=pflash,format=raw,file=machines-vars.fd",
        "-drive", "if=virtio,format=raw,file=machines-copy.raw", "-nic", "user,model=virtio-net-pci"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, preexec_fn=pinned)

def prepare(url):
    made = hashlib.sha256((STARTER + SETUP + KERNEL + IMAGE).encode()).hexdigest()[:12]
    disk = f"machines-{made}.raw"
    if os.path.exists(disk): return disk
    fetch(UBUNTU, IMAGE, "SHA256SUMS"); fetch(KERNELS, SOURCE, "sha256sums.asc")
    say("making the disk, which takes some minutes; see", os.path.join(WORK, "machines-prepare.log"))
    subprocess.run(["qemu-img", "convert", "-O", "raw", IMAGE, disk + ".part"], check=True)
    os.truncate(disk + ".part", 10 << 30)
    setup = SETUP.replace("URL", url)
    Server.texts.update({"starter": STARTER.encode(), "meta-data": b"instance-id: bench\nlocal-hostname: bench\n", "vendor-data": b"",
        "user-data": ("#cloud-config\nwrite_files:\n- path: /setup\n  permissions: '0755'\n  content: |\n" + "".join(f"    {l}\n" for l in setup.splitlines())
                      + "runcmd: [[/setup]]\npower_state: {mode: poweroff, delay: now, condition: true}\n").encode()})
    p = sphyrna(disk + ".part", "--cpus", str(CPUS), "--memory", str(MEMORY), "--net", "--append",
                # A login prompt takes the serial port from all others.
                f"console=ttyS0 systemd.mask=serial-getty@ttyS0.service ds=nocloud;s={url}")
    ready = any([l == "BENCH ready" for _, l in listen(p.stdout, p.kill, 1800, "machines-prepare.log")])
    if p.wait() or not ready: sys.exit(f"the disk could not be made; see {WORK}/machines-prepare.log")
    os.rename(disk + ".part", disk)
    return disk

class VirtualBox:
    """One machine in settings of its own."""
    def __init__(self, disk):
        if not shutil.which("VBoxManage"): sys.exit("VirtualBox is not installed")
        os.environ.update(VBOX_USER_HOME=os.path.join(WORK, "virtualbox"), VBOX_IPC_SOCKETID="sphyrna-bench")
        self.vdi = os.path.join(WORK, disk.replace(".raw", ".vdi"))
        # The path of a socket has to be short.
        self.directory = tempfile.mkdtemp(prefix="bench-")
        self.door = os.path.join(self.directory, "serial")
        self.manage("unregistervm", "bench", "--delete", check=False)
        if not os.path.exists(self.vdi):
            say("copying the disk for VirtualBox")
            self.manage("convertfromraw", disk, self.vdi + ".part", "--format", "VDI"); os.rename(self.vdi + ".part", self.vdi)
        self.manage("createvm", "--name", "bench", "--ostype", "Ubuntu_64", "--basefolder", os.path.join(WORK, "virtualbox"), "--register")
        self.manage("modifyvm", "bench", "--cpus", CPUS, "--memory", MEMORY, "--firmware", "efi", "--ioapic", "on", "--paravirtprovider", "kvm", "--rtcuseutc", "on",
                    "--graphicscontroller", "vmsvga", "--audio-enabled", "off", "--nic1", "nat", "--nictype1", "virtio", "--uart1", "0x3F8", 4, "--uartmode1", "client", self.door)
        # Ubuntu starts without an initrd, so it has to know the disk by itself: it does for virtio only.
        self.manage("storagectl", "bench", "--name", "disks", "--add", "virtio-scsi", "--controller", "VirtIO", "--hostiocache", "on", "--bootable", "on")
        # An immutable disk forgets at each start what was written.
        self.manage("storageattach", "bench", "--storagectl", "disks", "--port", 0, "--device", 0, "--type", "hdd", "--medium", self.vdi, "--mtype", "immutable")
    def manage(self, *a, check=True):
        r = subprocess.run(["VBoxManage", "-q", *map(str, a)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if check and r.returncode: self.remove(); sys.exit(f"VBoxManage {a[0]}:\n{r.stdout}")
        return r.stdout
    def start(self):
        with socket.socket(socket.AF_UNIX) as s:
            if os.path.exists(self.door): os.remove(self.door)
            s.bind(self.door); s.listen(); s.settimeout(0.5)
            self.said = open("virtualbox-program.log", "w+")
            p = subprocess.Popen(["VBoxHeadless", "--startvm", "bench", "--vrde", "off"], stdin=subprocess.DEVNULL, stdout=self.said, stderr=subprocess.STDOUT, preexec_fn=pinned)
            end = time.monotonic() + 60
            while True:
                try: c, _ = s.accept(); break
                except TimeoutError:
                    if p.poll() is None and time.monotonic() < end: continue
                    p.kill(); p.wait(); self.said.seek(0); text = self.said.read().strip()
                    self.remove(); sys.exit(f"VirtualBox does not start its machine:\n{text}")
        c.settimeout(None)
        return p, c.makefile("rb"), c.makefile("wb")
    def stop(self): subprocess.run(["VBoxManage", "-q", "controlvm", "bench", "poweroff"], capture_output=True)
    def remove(self):
        # The disk stays for the next time.
        for a in (["storageattach", "bench", "--storagectl", "disks", "--port", "0", "--device", "0", "--medium", "none"], ["unregistervm", "bench", "--delete"], ["closemedium", "disk", self.vdi]):
            subprocess.run(["VBoxManage", "-q", *a], capture_output=True)
        shutil.rmtree(self.directory, ignore_errors=True)

def run(engine, disk, box, url):
    """Boots once, and gives the seconds of each job."""
    if engine != "virtualbox":
        # With `,temporary` sphyrna does this itself, and where the file system cannot share data that takes longer than the boot.
        subprocess.run(["cp", "--reflink=auto", "--sparse=always", disk, "machines-copy.raw"], check=True); os.sync()
    begin = time.monotonic()
    if engine == "sphyrna":
        p = sphyrna("machines-copy.raw", "--cpus", str(CPUS), "--memory", str(MEMORY), "--net"); lines, answer, kill = p.stdout, p.stdin, p.kill
    elif engine == "qemu": p = qemu(); lines, answer, kill = p.stdout, p.stdin, p.kill
    else: p, lines, answer = box.start(); kill = box.stop
    log, took, job, machine, over = f"machines-run-{engine}.log", {}, None, "", False
    for now, l in listen(lines, kill, LIMIT, log):
        if not (m := re.search(r"BENCH (up|begin|end|machine|over|broken)\s*(.*)", l)): continue
        if m[1] == "up": took["boot"] = now - begin; answer.write(url.encode() + b"\n"); answer.flush()
        elif m[1] == "begin": job, since = m[2], now
        elif m[1] == "end": took[job] = now - since; say(f"{engine}: {job} {took[job]:.2f} s")
        elif m[1] == "machine": machine = m[2]; say(f"{engine}: boot {took['boot']:.2f} s; {machine}")
        else: over = m[1] == "over"
    try: p.wait(60)
    except subprocess.TimeoutExpired: kill(); p.kill(); p.wait()
    if not over or set(took) != set(JOBS): raise RuntimeError(f"{engine} did not do all; see {WORK}/{log}")
    return took, machine

def main():
    os.makedirs(WORK, exist_ok=True); os.chdir(WORK)
    if "virtualbox" in ENGINES and not os.path.exists("/dev/vboxdrv"):
        sys.exit("VirtualBox cannot start machines: there is no /dev/vboxdrv, so its kernel module is not loaded. `machines_host_x86-64.py sphyrna qemu` measures the others.")
    if "qemu" in ENGINES and not (shutil.which(QEMU) and os.path.exists(f"{OVMF}/OVMF_CODE_4M.fd")):
        sys.exit(f"there is no {QEMU}, or no OVMF_CODE_4M.fd in {OVMF}. `machines_host_x86-64.py sphyrna virtualbox` measures the others.")
    url = serve()
    disk = prepare(url)
    Server.texts = {"worker": WORKER.encode()}
    box, all, machine = None, {e: [] for e in ENGINES}, ""
    try:
        if "virtualbox" in ENGINES: box = VirtualBox(disk)
        for _ in range(RUNS):
            for e in ENGINES: took, machine = run(e, disk, box, url); all[e].append(took)
    except RuntimeError as e: sys.exit(str(e))
    finally:
        if box: box.remove()
        for f in ("machines-copy.raw", "machines-vars.fd"):
            if os.path.exists(f): os.remove(f)
    model = re.search(r"model name\s*: (.*)", open("/proc/cpuinfo").read())[1]
    versions = []
    if "qemu" in ENGINES: versions.append("QEMU " + re.search(r"version (\S+)", subprocess.run([QEMU, "--version"], capture_output=True, text=True).stdout)[1] + " with KVM")
    if box: versions.append("VirtualBox " + subprocess.run(["VBoxManage", "--version"], capture_output=True, text=True).stdout.split()[-1])
    print("; ".join([model, f"Linux {os.uname().release}", *versions, f"in the machine {machine}, {MEMORY} MiB", f"best of {RUNS}", f"load {os.getloadavg()[0]:.1f}", "seconds, and all runs"]))
    print(f"{'':10}" + "".join(f"{e:>28}" for e in ENGINES))
    for j in JOBS:
        times = [sorted(t[j] for t in all[e]) for e in ENGINES]
        print(f"{j:10}" + "".join(f"{f'{t[0]:.2f} ({t[0]:.2f}-{t[-1]:.2f})':>28}" for t in times))
main()
