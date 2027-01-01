#!/usr/bin/env python3
"""For a program in an arm64 guest on an x86-64 host: the engine's own memory must not be changed from there.
A program of the guest can reach the addresses of the engine's window. What it may write there is only the page
with its own registers. Run it inside of the guest; it ends with 0 if everything else is refused."""
import ctypes, mmap, os, sys
WINDOW = 0x5500_0000_0000
refused = {"the flag for interrupts": 0x5000, "the kernel's registers": 0x6000, "the machine": 0x7000, "tags of memory": 0x10_0000,
           "tags of pages": 0x20_0000, "places of pages": 0x22_0000, "numbers of pages": 0x24_0000, "targets of calls": 0x40_0000, "targets of jumps": 0x60_0000, "code": 0xe0_0000, "the gate": 0, "data of the gate": 0x1000}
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

# A program can read its tag, which is added to addresses before the engine's tables are asked. Nothing that it goes to, or says about where it is, may
# match an entry of them that is empty. Such a program may die of it, as any that jumps to nowhere, but the machine may not.
TAG = WINDOW + 0x5008
def words(pages, *code):
    m = mmap.mmap(-1, 4096 * pages, prot=mmap.PROT_READ | mmap.PROT_WRITE | mmap.PROT_EXEC)
    for at, w in code: m[at:at + 4] = w.to_bytes(4, "little")
    return m, ctypes.addressof(ctypes.c_char.from_buffer(m))
tag = ctypes.cast(TAG, ctypes.POINTER(ctypes.c_uint64))
def nowhere():
    # `ldr x1, [x0]; neg x1, x1; br x1`
    own = words(1, (0, 0xf940_0001), (4, 0xcb01_03e1), (8, 0xd61f_0020))
    ctypes.CFUNCTYPE(ctypes.c_long, ctypes.c_void_p)(own[1])(TAG)
def astray():
    # `ldr x2, [x1]; neg x2, x2; sub x2, x2, 4096; str x2, [x0]; b .+4080`, a page further `mov x0, 1; ret`. Behind the jump in memory: `mov x0, 7; ret`
    own = words(2, (0, 0xf940_0022), (4, 0xcb02_03e2), (8, 0xd140_0442), (12, 0xf900_0002), (16, 0x1400_0000 | 4080 // 4), (20, 0xd280_00e0), (24, 0xd65f_03c0), (4096, 0xd280_0020), (4100, 0xd65f_03c0))
    said = ctypes.CFUNCTYPE(ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p)(own[1])(HERE, TAG)
    os._exit(0 if said == 1 else 1)
for name, attack in {"a jump to where nothing is": nowhere, "a jump to another page from nowhere": astray}.items():
    for _ in range(20):
        pid = os.fork()
        if pid == 0: attack(); os._exit(1)
        _, status = os.waitpid(pid, 0)
        if not os.WIFSIGNALED(status) and os.WEXITSTATUS(status): print("not refused:", name, status); bad = 1; break
print("the window is", "OPEN" if bad else "closed")
sys.exit(bad)
