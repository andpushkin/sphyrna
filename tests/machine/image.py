#!/usr/bin/env python3
"""Boots a whole image, Ubuntu's small installer CD, as on a real computer: its own boot loaders, kernel and first programs.

   SPHYRNA  the program to test, by default target/release/sphyrna
   LIMIT    how many seconds all of it may take, by default 200

Needs curl. The image is kept in target/machine."""
import hashlib, os, re, select, subprocess, sys, time
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
WORK = os.path.join(ROOT, "target/machine")
FROM, NAME = "https://cdimage.ubuntu.com/ubuntu-mini-iso/resolute/daily-live/current", "resolute-mini-iso-amd64.iso"
SPHYRNA = os.environ.get("SPHYRNA", os.path.join(ROOT, "target/release/sphyrna"))
LIMIT = float(os.environ.get("LIMIT", 200))

def fetch():
    to = os.path.join(WORK, NAME)
    if os.path.exists(to): return to
    os.makedirs(WORK, exist_ok=True)
    curl = ["curl", "-fsSL", "--retry", "5", "--retry-all-errors"]
    subprocess.run(curl + ["-o", to + ".part", f"{FROM}/{NAME}"], check=True)
    sums = subprocess.run(curl + [f"{FROM}/SHA256SUMS"], check=True, capture_output=True, text=True).stdout
    with open(to + ".part", "rb") as f: own = hashlib.file_digest(f, "sha256").hexdigest()
    if f"{own} *{NAME}\n" not in sums: sys.exit(f"{NAME} arrived damaged")
    os.rename(to + ".part", to)
    return to

# What to wait for, and what to type then.
STEPS = [
    ("the menu of the boot loader", rb"Choose an Ubuntu version to install", b"\x1b[A\x1b[B\r"),
    ("the kernel knows its firmware", rb"efi: EFI v2\.\d+ by sphyrna", b""),
    ("the kernel has the words it was given", rb"Kernel command line: .*console=ttyS0", b""),
    ("the first program", rb"Run /init as init process", b""),
    ("the network", rb"leased 10\.0\.2\.15", b""),
    # Its menu wants a screen. Without one it gives a shell.
    ("a shell", rb"debug shell", b"mkdir /m; mount -t iso9660 /dev/vda /m; echo read $(cat /m/casper/vmlinuz | wc -c); echo $((6 * 7))-done\n"),
    ("the CD can be read", rb"read \d{8}", b""),
    ("commands", rb"42-done", b"echo o > /proc/sysrq-trigger\n"),
]
def main():
    image = fetch()
    start = time.monotonic()
    p = subprocess.Popen([SPHYRNA, "boot", image, "--memory", "1536", "--net"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    said, seen, failed = b"", 0, None
    for name, wanted, typed in STEPS:
        while not (m := re.search(wanted, said[seen:])):
            left = start + LIMIT - time.monotonic()
            b = os.read(p.stdout.fileno(), 65536) if left > 0 and select.select([p.stdout], [], [], left)[0] else b""
            if not b: failed = name; break
            said += b
        if failed: break
        seen += m.end()
        print(f"ok      {name}, {time.monotonic() - start:.1f} s", flush=True)
        if typed: p.stdin.write(typed); p.stdin.flush()
    if not failed:
        try: p.communicate(timeout=60)
        except subprocess.TimeoutExpired: pass
        if p.poll() == 0: print("ok      power off")
        else: failed = f"power off (exit code {p.poll()})"
    p.kill()
    if failed:
        print(f"FAILED  {failed}\n\nThe last that the machine said:\n{said[-4000:].decode(errors='replace')}")
    sys.exit(bool(failed))
main()
