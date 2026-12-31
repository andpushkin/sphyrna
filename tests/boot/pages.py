#!/usr/bin/env python3
"""For a program in an arm64 guest on an x86-64 host: when a large page goes, all of it is forgotten.
The kernel then says so once for 2 MiB. Whoever remembers smaller pieces must forget all of them, or the kernel
goes on writing to memory that belongs to somebody else by now. Run it inside of the guest; it ends with 0 if all is well."""
import ctypes, mmap, os, sys
LARGE = 2 << 20
PART = LARGE // 4  # so little that the engine remembers all of it at once
libc = ctypes.CDLL(None, use_errno=True)
libc.mmap.restype = ctypes.c_void_p
libc.madvise.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.c_int]
def place():
    base = libc.mmap(None, ctypes.c_size_t(2 * LARGE), 3, mmap.MAP_PRIVATE | mmap.MAP_ANONYMOUS, -1, ctypes.c_long(0))
    at = (base + LARGE - 1) & -LARGE
    if libc.madvise(at, LARGE, 14): sys.exit("no large pages")  # MADV_HUGEPAGE
    return at
at, others = place(), [place() for _ in range(8)]
zero = os.open("/dev/zero", os.O_RDONLY)
def fill(fd):
    # Here the kernel writes to the memory of this program.
    for k in range(0, PART, 4096):
        if os.preadv(fd, [(ctypes.c_char * 64).from_address(at + k)], 0) != 64: sys.exit("cannot read")
def large():
    with open("/proc/self/smaps") as f: return sum(int(l.split()[1]) for l in f if l.startswith("AnonHugePages"))
bad = 0
for other in others:
    ctypes.memset(at, 1, LARGE)
    if large() < 2048: sys.exit("the kernel gave no large page")
    fill(zero)
    libc.madvise(at, LARGE, 4)  # MADV_DONTNEED
    # This gets the memory that was just given back, and nobody else writes there.
    ctypes.memset(other, 2, LARGE)
    ctypes.memset(at, 1, LARGE)
    fill(zero)
    bad += sum(ctypes.string_at(at + k, 64) != bytes(64) or ctypes.string_at(other + k, 64) != b"\2" * 64 for k in range(0, PART, 4096))
print("large pages:", f"{bad} pages WRONG" if bad else "right")
sys.exit(bad != 0)
