#!/usr/bin/env python3
"""For a program in an arm64 guest on an x86-64 host: the engine's own memory must not be changed from there.
A program of the guest can reach the addresses of the engine's window. What it may write there is only the page
with its own registers. Run it inside of the guest; it ends with 0 if everything else is refused."""
import ctypes, mmap, os, sys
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

# A program can say wrongly where its code is. That may lead itself astray, but must not change code for others who share it:
# `str x1, [x0]; b 1f; nop; 1: mov x0, N; ret; nop; mov x0, 3; ret` in pages of their own. The first says that it is another one,
# and the others that they begin a little later than they do.
HERE = WINDOW + 0x41c0
def page(n):
    m = mmap.mmap(-1, 4096, prot=mmap.PROT_READ | mmap.PROT_WRITE | mmap.PROT_EXEC)
    for k, w in enumerate([0xf900_0001, 0x1400_0002, 0xd503_201f, 0xd280_0000 | n << 5, 0xd65f_03c0, 0xd503_201f, 0xd280_0060, 0xd65f_03c0]): m[4 * k:4 * k + 4] = w.to_bytes(4, "little")
    return m, ctypes.addressof(ctypes.c_char.from_buffer(m))
harmless = ctypes.create_string_buffer(8)
other = page(2)
for wrong in [None, 4, 8, 12]:
    own = page(1)
    call = ctypes.CFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p)(own[1])
    call(HERE, other[1] if wrong is None else own[1] + wrong)
    if (said := call(ctypes.addressof(harmless), 0)) != 1:
        print("not refused: a jump for all, to", "another page" if wrong is None else f"{wrong} bytes further", "- result", said)
        bad = 1
print("the window is", "OPEN" if bad else "closed")
sys.exit(bad)
