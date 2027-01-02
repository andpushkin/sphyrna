#!/usr/bin/env python3
"""What the tests of whole machines need to test `sphyrna.exe` from WSL, and one test of its own:

   SPHYRNA=.../sphyrna.exe tests/machine/windows.py flush     what the machine has on its disk stays there when Windows closes the program

   WORK   a folder on a disk of Windows, by default sphyrna-tests in the folder that Windows has for temporary files
   BUSYBOX  a busybox without libraries, if it is not installed"""
import functools, os, shutil, subprocess, sys
WINDOWS = os.environ.get("SPHYRNA", "").endswith(".exe")

def ask(*command): return subprocess.run(command, capture_output=True, text=True, errors="replace", cwd="/mnt/c" if WINDOWS else None).stdout.replace("\r", "").strip()
def path(p):
    """As the program calls it."""
    return ask("wslpath", "-w", p) if WINDOWS else p
@functools.cache
def work():
    d = os.environ.get("WORK") or os.path.join(ask("wslpath", "-u", ask("powershell.exe", "-NoProfile", "-Command", "[IO.Path]::GetTempPath()")), "sphyrna-tests")
    os.makedirs(d, exist_ok=True)
    return d
def near(p, name=None):
    """A file that the program reads fast: on Windows a copy on its own disk, which stays for the next time."""
    if not WINDOWS: return p
    to = os.path.join(work(), name or os.path.basename(p))
    os.makedirs(os.path.dirname(to), exist_ok=True)
    if not os.path.exists(to) or os.path.getsize(to) != os.path.getsize(p): part = f"{to}.{os.getpid()}"; shutil.copyfile(p, part); os.replace(part, to)
    return to
def in_old_console(command):
    """The same in a console that does not understand codes for terminals until a program asks for it."""
    program, options = path(command[0]).replace("'", "''"), subprocess.list2cmdline(command[1:]).replace("'", "''")
    # PowerShell's own way to start a program would change that again.
    return ["powershell.exe", "-NoProfile", "-Command", "$k = Add-Type -Name K -Namespace W -PassThru -MemberDefinition '[DllImport(\"kernel32\")] public static extern IntPtr GetStdHandle(int n); "
            "[DllImport(\"kernel32\")] public static extern bool SetConsoleMode(IntPtr h, uint m);'; [void]$k::SetConsoleMode($k::GetStdHandle(-11), 3); "
            f"$i = [Diagnostics.ProcessStartInfo]::new('{program}', '{options}'); $i.UseShellExecute = $false; $p = [Diagnostics.Process]::Start($i); $p.WaitForExit(); exit $p.ExitCode"]
def left_over():
    """The numbers of all sphyrna.exe that run."""
    return [int(l.split('","')[1]) for l in ask("tasklist.exe", "/fo", "csv", "/nh", "/fi", "imagename eq sphyrna.exe").splitlines() if l.startswith('"')]
def through(port, data):
    """Sends this to a port of Windows' own 127.0.0.1, which is not that of WSL, and says what came back."""
    there, back = os.path.join(work(), f"sent-{port}"), os.path.join(work(), f"received-{port}")
    with open(there, "wb") as f: f.write(data)
    script = f"""$ErrorActionPreference = 'Stop'; $c = [Net.Sockets.TcpClient]::new('127.0.0.1', {port}); $s = $c.GetStream(); $s.ReadTimeout = 60000
$b = [IO.File]::ReadAllBytes('{path(there)}'); $s.Write($b, 0, $b.Length); $c.Client.Shutdown('Send')
$o = [IO.File]::Create('{os.path.join(path(work()), os.path.basename(back))}'); $s.CopyTo($o); $o.Close()"""
    r = subprocess.run(["powershell.exe", "-NoProfile", "-Command", script], capture_output=True, text=True, errors="replace", cwd="/mnt/c")
    if r.returncode: raise OSError(r.stderr.strip())
    with open(back, "rb") as f: answer = f.read()
    os.remove(there); os.remove(back)
    return answer

def flush():
    """The guest writes 64 MiB, calls `sync` and says so. Then the program is asked to end, and made to after 5 seconds."""
    import hashlib, threading, time
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    from download import ubuntu_kernel
    size = 64 << 20
    busybox = os.environ.get("BUSYBOX") or shutil.which("busybox") or sys.exit("needs busybox without libraries (busybox-static), or BUSYBOX")
    init = ("#!/bin/busybox sh\n/bin/busybox mount -t devtmpfs d /dev\nb=/bin/busybox\n"
            "$b dd if=/dev/urandom of=/dev/vda bs=1M count=64 2>/dev/null; $b sync\n$b dd if=/dev/vda bs=1M count=64 2>/dev/null | $b sha256sum | $b sed 's/^/FLUSHED /'\n$b sleep 1000\n")
    with open(busybox, "rb") as f: files = [("bin", 0o40755, b""), ("dev", 0o40755, b""), ("bin/busybox", 0o100755, f.read()), ("init", 0o100755, init.encode()), ("TRAILER!!!", 0, b"")]
    initrd = os.path.join(work(), "flush.initrd")
    with open(initrd, "wb") as f:
        # A cpio archive of the kind `newc`.
        for n, (name, mode, data) in enumerate(files):
            name = name.encode() + b"\0"
            for part in (b"070701" + b"".join(b"%08x" % v for v in (n + 1, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(name), 0)) + name, data): f.write(part + bytes(-len(part) % 4))
    disk = os.path.join(work(), "flush.raw")
    with open(disk, "wb") as f: f.truncate(size)
    before = set(left_over())
    p = subprocess.Popen([os.environ["SPHYRNA"], "boot", "--kernel", path(near(ubuntu_kernel("amd64"))), "--initrd", path(initrd), "--disk", path(disk), "--append", "console=ttyS0 quiet"],
                         stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, cwd=work())
    limit = threading.Timer(60, p.kill); limit.start()
    said, wanted = [], None
    for l in p.stdout:
        said.append(l.decode(errors="replace").strip())
        if said[-1].startswith("FLUSHED "): wanted = said[-1].split()[1]; break
    limit.cancel()
    own = [n for n in left_over() if n not in before]
    if wanted is None or len(own) != 1: print(*said[-30:], own, sep="\n"); sys.exit("FAILED  the machine did not write")
    ask("taskkill.exe", "/PID", str(own[0]))
    for _ in range(50):
        if p.poll() is not None: break
        time.sleep(0.1)
    else: ask("taskkill.exe", "/F", "/PID", str(own[0]))
    p.wait(20)
    with open(disk, "rb") as f: there = hashlib.file_digest(f, "sha256").hexdigest()
    left = [n for n in left_over() if n not in before]
    print(f"{'ok    ' if there == wanted else 'FAILED'}  the disk has what was written\n{'ok    ' if not left else 'FAILED'}  nothing is left of the program")
    os.remove(disk); os.remove(initrd)
    sys.exit(there != wanted or bool(left))
if __name__ == "__main__":
    if sys.argv[1:] != ["flush"] or not WINDOWS: sys.exit(__doc__)
    flush()
