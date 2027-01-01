#!/usr/bin/env python3
"""Runs a 32-bit program of `sphyrna-fuzz --narrow` in a machine and passes on what it writes.

   tests/machine/narrow.py [options of `sphyrna boot`] PROGRAM

   SPHYRNA  the program to test, by default target/release/sphyrna
   KERNEL   the kernel, by default the one of `run.py x86-64`, which has to fetch it first. An older one is quicker to interpret

The program is the first one of the machine and there is no other."""
import os, struct, subprocess, sys, tempfile
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SPHYRNA = os.environ.get("SPHYRNA", os.path.join(ROOT, "target/release/sphyrna"))
KERNEL = os.environ.get("KERNEL", os.path.join(ROOT, "target/machine/ubuntu-26.04-minimal-cloudimg-amd64-vmlinuz-generic"))

def entry(name, mode, content):
    """A file in an archive for the kernel."""
    fields = [1, mode, 0, 0, 1, 0, len(content), 0, 0, 0, 0, len(name) + 1, 0]
    head = b"070701" + b"".join(b"%08X" % f for f in fields) + name + b"\0"
    return head + bytes(-len(head) % 4) + content + bytes(-len(content) % 4)

if len(sys.argv) < 2: sys.exit(__doc__)
*options, program = sys.argv[1:]
with open(program, "rb") as f: content = f.read()
# It writes its second segment, where the results are.
size = struct.unpack_from("<I", content, 52 + 32 + 16)[0]
with tempfile.NamedTemporaryFile() as archive:
    archive.write(entry(b"init", 0o100755, content) + entry(b"TRAILER!!!", 0, b"")); archive.flush()
    p = subprocess.run([SPHYRNA, "boot", "--memory", "512", *options, "--kernel", KERNEL, "--initrd", archive.name,
        "--append", "console=ttyS0 loglevel=0 mitigations=off panic=-1"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
# The kernel puts a return before every line end.
out = p.stdout.replace(b"\r\n", b"\n")
sys.stdout.buffer.write(out[:size])
if len(out) < size: sys.exit("the machine did not finish")
