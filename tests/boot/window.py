#!/usr/bin/env python3
"""For a program in an arm64 guest on an x86-64 host: the engine's own memory must not be changed from there.
A program of the guest can reach the addresses of the engine's window. What it may write there is only the page
with its own registers. Run it inside of the guest; it ends with 0 if everything else is refused."""
import ctypes, os, sys
WINDOW = 0x5500_0000_0000
refused = {"the flag for interrupts": 0x5000, "the kernel's registers": 0x6000, "the machine": 0x7000, "tags of memory": 0x10_0000,
           "tags of pages": 0x20_0000, "targets of jumps": 0x40_0000, "code": 0xc0_0000, "the gate": 0, "data of the gate": 0x1000}
bad = 0
for name, at in refused.items():
    pid = os.fork()
    if pid == 0:
        p = ctypes.cast(WINDOW + at, ctypes.POINTER(ctypes.c_uint64))
        p[0] = p[0]
        os._exit(0)
    _, status = os.waitpid(pid, 0)
    if not os.WIFSIGNALED(status):
        print("not refused:", name)
        bad = 1
print("the window is", "OPEN" if bad else "closed")
sys.exit(bad)
