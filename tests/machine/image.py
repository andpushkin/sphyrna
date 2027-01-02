#!/usr/bin/env python3
"""Boots a whole image as on a real computer, with its own boot loader, kernel and first programs, and uses it in a terminal.

   image.py x86-64  Ubuntu's small installer CD: its menu of versions, which it gets from the network
   image.py alpine  Alpine's CD for x86-64: a login, and the network
   image.py arm64   the same for arm64
   image.py i386    the same for 32-bit x86. Its boot loader needs a BIOS or a 32-bit UEFI, so its kernel is started without it
   image.py --fetch alpine   only gets the image, and says where it is

   SPHYRNA    the program to test, by default target/release/sphyrna. In WSL this can be sphyrna.exe: see windows.py
   FOLDER     with sphyrna.exe: where the image is, in the folder of windows.py
   OPTIONS    more options for it
   INSTALLER  not empty: the small CD also has to get a whole CD of 2 GB and start its installer. Needs 7 GB of memory
   LIMIT      how many seconds all of it may take, by default 300

Needs curl. The images are kept in target/machine."""
import codecs, fcntl, os, pty, re, select, struct, subprocess, sys, termios, time
from download import WORK, fetch
from windows import WINDOWS, in_old_console, near, path
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SPHYRNA = os.environ.get("SPHYRNA", os.path.join(ROOT, "target/release/sphyrna"))
LIMIT = float(os.environ.get("LIMIT", 300))
INSTALLER = bool(os.environ.get("INSTALLER"))

# What to wait for, and what to type then.
UBUNTU = [
    ("the menu of the boot loader", r"Choose an Ubuntu version to install", "\r"),
    # It gets them from the network.
    ("the menu of versions", r"\[ Ubuntu Server \d\d\.\d\d[^\]]*\]", "\r" * INSTALLER),
]
CHOSEN = [
    ("the whole CD arrives", r"/dev/pmem0' saved", ""),
    ("its installer", r"Willkommen! Bienvenue! Welcome!", ""),
]
ALPINE = [
    ("the boot loader", r"Booting `Linux virt'", ""),
    ("a login", r"localhost login:", "root\r"),
    ("a shell", r"localhost:~# ", "ip link set eth0 up && udhcpc -q -i eth0\r"),
    ("the network", r"lease of 10\.0\.2\.15 obtained", ""),
    ("a shell again", r"localhost:~# ", "wget -q -O - http://dl-cdn.alpinelinux.org/alpine/ | grep -c latest-stable; echo $((6 * 7))-done\r"),
    ("a page from the network", r"\s[1-9]\d*\s+42-done", "poweroff\r"),
]
GUESTS = {
    "x86-64": ("https://cdimage.ubuntu.com/ubuntu-mini-iso/resolute/daily-live/current", "resolute-mini-iso-amd64.iso", "SHA256SUMS",
               ["--memory", "5120" if INSTALLER else "1536"], UBUNTU + CHOSEN * INSTALLER, False),
    "alpine": ("https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64", "alpine-virt-3.25.1-x86_64.iso", "alpine-virt-3.25.1-x86_64.iso.sha256",
               [], ALPINE, True),
    "i386": ("https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86", "alpine-virt-3.25.1-x86.iso", "alpine-virt-3.25.1-x86.iso.sha256",
             [], ALPINE[1:], True),
    "arm64": ("https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/aarch64", "alpine-virt-3.25.1-aarch64.iso", "alpine-virt-3.25.1-aarch64.iso.sha256",
              [], ALPINE, True),
}

def from_cd(image, path):
    """Copies a file of a CD (ISO 9660) to a file next to the image."""
    with open(image, "rb") as f:
        def read(record):
            f.seek(2048 * struct.unpack_from("<I", record, 2)[0])
            return f.read(struct.unpack_from("<I", record, 10)[0])
        f.seek(0x8000 + 156)
        here = f.read(34)
        for part in path.upper().split("/"):
            # Records never cross the end of a block. Names may have been made shorter, without what is not allowed in them.
            d, at, found = read(here), 0, None
            while at < len(d):
                if d[at] == 0: at = (at // 2048 + 1) * 2048; continue
                name = d[at + 33:at + 33 + d[at + 32]].decode("latin-1").split(";")[0].rstrip(".")
                if name == re.sub(r"[^A-Z0-9_.]", "_", part): found = d[at:at + d[at]]
                at += d[at]
            here = found or sys.exit(f"{image} has no {path}")
        to = f"{image}.{path.split('/')[-1]}"
        with open(to, "wb") as o: o.write(read(here))
    return to

def plain(t):
    """The text without colors. A move to the beginning of a line is a new line."""
    t = re.sub(r"\x1b\]\d+;[^\x07\x1b]*(\x07|\x1b\\)", "", t)
    t = re.sub(r"\x1b\[\d*(;1)?H", "\n", t)
    return re.sub(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b[()].|\x1b[=>78cM]", "", t)

def main():
    if sys.argv[1:2] == ["--fetch"]: return print(fetch(*GUESTS[sys.argv[2]][:3]))
    guest = sys.argv[1] if sys.argv[1:] else "x86-64"
    *source, options, steps, ends = GUESTS[guest]
    image = fetch(*source)
    what = [path(near(image, os.path.join(os.environ.get("FOLDER", ""), os.path.basename(image))))]
    if guest == "i386":
        what = ["--kernel", from_cd(image, "boot/vmlinuz-virt"), "--initrd", from_cd(image, "boot/initramfs-virt"), "--disk", image + ",ro",
                "--append", "modules=loop,squashfs,sd-mod,usb-storage console=ttyS0 quiet"]
    command = [SPHYRNA, "boot", *what, "--net", *options, *os.environ.get("OPTIONS", "").split()]
    if WINDOWS: command = in_old_console(command)
    start = time.monotonic()
    pid, fd = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 25, 80, 0, 0))
        os.execvp(command[0], command)
    said, seen, failed = "", 0, None
    decode, rest = codecs.getincrementaldecoder("utf-8")("replace").decode, ""
    def more():
        nonlocal said, rest
        left = start + LIMIT - time.monotonic()
        if left <= 0 or not select.select([fd], [], [], left)[0]: return False
        try: b = os.read(fd, 65536)
        except OSError: return False
        # Windows' console shows nothing before its terminal has said where the cursor is.
        if b"\x1b[6n" in b: os.write(fd, b"\x1b[1;1R")
        # The end may be a part of something that the next piece completes.
        rest += decode(b)
        cut = m.start() if (m := re.search(r"\x1b[\[()]?[0-9;?]*$", rest)) else len(rest)
        said, rest = said + plain(rest[:cut]), rest[cut:]
        return bool(b)
    for name, wanted, typed in steps:
        while not (m := re.search(wanted, said[seen:])):
            # Progress bars are long, and nothing in them is looked for.
            seen = max(seen, len(said) - 20000)
            if not more(): failed = name; break
        if failed: break
        seen += m.end()
        print(f"ok      {name}, {time.monotonic() - start:.1f} s", flush=True)
        # A menu that is just there may still forget keys.
        if typed: time.sleep(0.5); os.write(fd, typed.encode())
    if not failed and ends:
        while more(): pass
        if time.monotonic() - start >= LIMIT: failed = "power off"
        # Codes for the terminal that come when it does not understand them any more are text.
        elif "[999;1H" in said + plain(rest): failed = "a clean terminal"
    if failed or not ends:
        try: os.write(fd, b"\x01x")
        except OSError: pass
        for _ in range(20):
            if select.select([fd], [], [], 0.1)[0]:
                try: os.read(fd, 65536)
                except OSError: break
    gone, status = os.waitpid(pid, os.WNOHANG)
    if not gone: os.kill(pid, 9); _, status = os.waitpid(pid, 0)
    if not failed:
        if os.waitstatus_to_exitcode(status) == 0: print("ok      the end")
        else: failed = f"the end (exit code {os.waitstatus_to_exitcode(status)})"
    if failed: print(f"FAILED  {failed}\n\nThe last that the machine said:\n{(said + plain(rest))[-4000:]}")
    sys.exit(bool(failed))
main()
