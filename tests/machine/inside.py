"""The first program of the machine that `run.py` boots, which puts `SETTINGS` in front of it. Everything runs as root in here."""
import ctypes, hashlib, mmap, os, platform, random, signal, socket, struct, subprocess, sys, threading, time, traceback, urllib.request
MIB = 1 << 20
os.environ["PATH"] = "/usr/sbin:/usr/bin:/sbin:/bin"
def run(*command): subprocess.run(command, check=True)
def tell(*what): sys.stdout.write("TEST " + " ".join(map(str, what)) + "\n"); sys.stdout.flush()
checks = []
def check(f): checks.append(f); return f
def equal(a, b): assert a == b, f"{a} is not {b}"
def at_once(n, f):
    """Runs f(0) to f(n - 1) in threads. What goes wrong there goes wrong here."""
    wrong = []
    def one(k):
        try: f(k)
        except BaseException as e: wrong.append(f"{k}: {e!r}")
    all_ = [threading.Thread(target=one, args=(k,)) for k in range(n)]
    for t in all_: t.start()
    for t in all_: t.join()
    assert not wrong, wrong

LOOPS = {
    "x86_64": {
        "a jump to itself": "ebfe",
        "a condition that goes back": "31c0 74fc",  # xor eax, eax; jz
        "a test at the top": "31c0 7401 90 90 ebf8",  # xor eax, eax; jz over one nop; nop; nop; jmp
        "parts out of order": "31c0 eb03 90 ebf9 7401 90 ebf8",
        "a call": "58 e8faffffff",  # pop rax; call
        "a register": "488d05f9ffffff ffe0",  # lea rax, [rip - 7]; jmp rax
        "a return": "488d05f9ffffff 50 c3",
    },
    "aarch64": {
        "a jump to itself": "00000014",
        "a condition that goes back": "000080d2 e0ffffb4",  # mov x0, 0; cbz x0
        "a test at the top": "000080d2 400000b4 1f2003d5 1f2003d5 fcffff17",  # mov x0, 0; cbz x0 over one nop; nop; nop; b
        "a call": "00000094",
        "a register": "00000010 00001fd6",  # adr x0, .; br x0
        "a return": "1e000010 c0035fd6",  # adr x30, .; ret
    },
}[platform.machine()]
def calendar():
    """The time as the machine's battery-backed clock has it."""
    if platform.machine() != "aarch64" or os.path.exists("/dev/rtc0"): return time.time()
    # Ubuntu has the driver as a module, and this image is without modules: ask the clock itself, a PL031.
    f = os.open("/dev/mem", os.O_RDWR | os.O_SYNC)
    return ctypes.c_uint32.from_buffer(mmap.mmap(f, 4096, offset=0xe101_0000)).value
@check
def a_signal_ends_every_loop():
    # Nothing but the clock's interrupt can get the processor back from any of them. If it does not come, this is the last that is heard.
    for name, code in LOOPS.items():
        tell("begins loop:", name)
        code = bytes.fromhex(code)
        pid = os.fork()
        if pid == 0:
            m = mmap.mmap(-1, 4096, prot=mmap.PROT_READ | mmap.PROT_WRITE | mmap.PROT_EXEC)
            m[:len(code)] = code
            signal.setitimer(signal.ITIMER_REAL, 0.1)
            ctypes.CFUNCTYPE(None)(ctypes.addressof(ctypes.c_char.from_buffer(m)))()
            os._exit(1)
        equal((name, os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])), (name, -signal.SIGALRM))

# A 32-bit program, for the address 0x10054. It ends with 0, or with the number of what went wrong, xor 99:
#   1. `getpid` by the way in that the kernel's auxiliary vector has is the same as by `int 0x80`;
#   2. a segment with a base, from `set_thread_area`, leads to its place;
#   3. the handler of a signal changes the stack where the signal came;
#   4. 64-bit code, after a far jump, sets eax and returns;
#   5. `daa` adds decimal digits;
#   6. an address goes around at 32 bits.
NARROW = bytes.fromhex("""
    89e6ad8d748604ad85c075fbad89c1ad85c90f84e300000083f92075ef89c5b814000000ffd589c7b814000000cd804339c70f85c300000083ec4089
    e3c703ffffffff8d442420894304c743080f000000c7430c51000000b8f3000000cd808b038d04c5030000008ee8c744242434120000bb0200000065
    813d040000003412000075776a006a006a00685901010089e1bb0a00000031d2b843000000cd8089fbb90a000000b825000000cd80bb03000000837c
    24040a754231c0ea650101003300bb040000003defcdab89752db058046727433c2575238db42400010000b8c0ffffff43c704244d00000083bc0640
    ffffff4d7505bb6300000083f363b801000000cd808b4424048b4c2424894104c348b8efcdab8967452301488d0da0ffffff6a235148cb
""")
def a_32_bit_program():
    size = 84 + len(NARROW)
    header = b"\x7fELF\1\1\1" + bytes(9) + struct.pack("<HHIIIIIHHHHHH", 2, 3, 1, 0x10054, 52, 0, 0, 52, 32, 1, 0, 0, 0)
    with open("/tmp/narrow", "wb") as f: f.write(header + struct.pack("<8I", 1, 0, 0x10000, 0x10000, size, size, 7, 4096) + NARROW)
    os.chmod("/tmp/narrow", 0o755)
    for _ in range(20): equal(subprocess.run(["/tmp/narrow"]).returncode, 0)
if platform.machine() == "x86_64": check(a_32_bit_program)

@check
def sleeping_and_waking():
    t = time.monotonic()
    for _ in range(200): time.sleep(0.005)
    t = time.monotonic() - t
    assert 1 <= t < 6, f"200 times 5 ms took {t:.2f} s"
    tell("clock", calendar())

@check
def programs_and_pipes():
    want = hashlib.sha256(b"x" * 100000).hexdigest()
    def one(k):
        for _ in range(5):
            equal(subprocess.run(["sha256sum"], input=b"x" * 100000, capture_output=True, check=True).stdout.split()[0].decode(), want)
    at_once(8, one)

@check
def a_disk():
    def part(k):
        with open("/dev/vdc", "r+b", buffering=0) as f:
            f.seek(8 * k * MIB)
            f.write(random.Random(k).randbytes(8 * MIB))
            os.fsync(f.fileno())
    at_once(8, part)
    with open("/proc/sys/vm/drop_caches", "w") as f: f.write("3")
    with open("/dev/vdc", "rb") as f: read = hashlib.file_digest(f, "sha256").hexdigest()
    h = hashlib.sha256()
    for k in range(8): h.update(random.Random(k).randbytes(8 * MIB))
    equal(read, h.hexdigest())
    tell("written", read)

@check
def a_file_system():
    run("mkfs.ext4", "-q", "/dev/vdd")
    run("mount", "/dev/vdd", "/mnt")
    content = lambda k: random.Random(k).randbytes(k * 997 % 300000)
    def some(k):
        for n in range(k, 400, 8):
            with open(f"/mnt/{n}", "wb") as f: f.write(content(n))
    at_once(8, some)
    for n in range(0, 400, 3): os.remove(f"/mnt/{n}")
    run("umount", "/mnt")
    run("fsck.ext4", "-fn", "/dev/vdd")
    run("mount", "/dev/vdd", "/mnt")
    for n in range(400):
        if n % 3:
            with open(f"/mnt/{n}", "rb") as f: equal((n, f.read() == content(n)), (n, True))
    run("umount", "/mnt")

@check
def the_network():
    def get(k):
        h = hashlib.sha256()
        with urllib.request.urlopen(SETTINGS["url"], timeout=60) as r:
            # Some are slow, so that their windows close.
            while b := r.read(MIB if k % 2 else 30000):
                h.update(b)
                if k == 4: time.sleep(0.002)
        equal(h.hexdigest(), SETTINGS["sum"])
    at_once(6, get)
    data = random.Random(7).randbytes(12 * MIB)
    def put(_):
        with urllib.request.urlopen(SETTINGS["url"], data=data, timeout=60) as r: equal(r.read().decode(), hashlib.sha256(data).hexdigest())
    at_once(4, put)

@check
def a_visitor():
    with socket.create_server(("", 77)) as s:
        s.settimeout(60)
        tell("door")
        c, _ = s.accept()
        with c:
            h = hashlib.sha256()
            while b := c.recv(65536): h.update(b)
            c.sendall(h.hexdigest().encode())

def with_program(name, disk):
    def one():
        with open(disk, "rb") as f, open("/tmp/" + name, "wb") as to: to.write(f.read())
        os.chmod("/tmp/" + name, 0o755)
        run("/tmp/" + name, "0.5")
    one.__name__ = "the program " + name
    return one
for k, name in enumerate(SETTINGS["programs"]): check(with_program(name, "/dev/vd" + "efgh"[k]))

def with_file(name):
    def one():
        with open("/tmp/" + name, "w") as f: f.write(SETTINGS["files"][name])
        run(sys.executable, "/tmp/" + name)
    one.__name__ = "tests/boot/" + name
    return one
for name in SETTINGS["files"]:
    if name != "inside.py": check(with_file(name))

try:
    for kind, at in [("proc", "/proc"), ("sysfs", "/sys"), ("tmpfs", "/tmp"), ("tmpfs", "/run")]:
        if not os.path.ismount(at): run("mount", "-t", kind, kind, at)
    run("ip", "link", "set", "lo", "up")
    run("ip", "link", "set", "eth0", "up")
    run("ip", "address", "add", "10.0.2.15/24", "dev", "eth0")
    run("ip", "route", "add", "default", "via", "10.0.2.2")
    for c in checks:
        name = c.__name__.replace("_", " ")
        tell("begins", name)
        try: c(); tell("ok", name)
        except BaseException as e: traceback.print_exc(); tell("failed", f"{name}: {e}")
    tell("count", len(checks))
except BaseException: traceback.print_exc()
os.sync()
with open("/proc/sysrq-trigger", "w") as f: f.write("o")
time.sleep(60)
