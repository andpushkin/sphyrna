# Measurements

Measured on 2026-12-30 with [`experiments/costs`](../experiments/costs) on a
Samsung Galaxy S20 FE 5G (Snapdragon 865), Linux 7.3.10, 4 KiB pages, no KVM.

- **Measured with:** Linux 7.3.10 on the host. No QEMU: these are costs of the processor and of the kernel, without any emulator
- **Again:** `cd experiments/costs && cargo run --release -- 7`, where 7 is the number of the processor. arm64 Linux with LRCPC only. It gives the first
  two tables; the last one, *Address space*, was made by hand with `mmap` from Python

One iteration is 2 loads, 1 store and a few ALU operations, all hitting the L1
cache, in one thread. This is close to the worst case: real code does more
between its memory accesses, so its slowdown is smaller. Each value is the best
of 7 runs (5 for `mmap` ahead of use). CPU 7 was measured twice; the runs agree
within 3 %, except for dropping a view (2051 and 2324 ns).

## Memory accesses

Nanoseconds per iteration, and the ratio to plain accesses:

| | Cortex-A77, 2.84 GHz | Cortex-A77, 2.42 GHz | Cortex-A55, 1.80 GHz |
|---|---|---|---|
| 8-byte, plain | 1.07 | 1.25 | 4.45 |
| 8-byte, `LDAPR`/`STLR` | 1.07 (1.00×) | 1.25 (1.00×) | 10.21 (2.30×) |
| 8-byte, `DMB` fences | 7.75 (7.26×) | 9.11 (7.26×) | 8.34 (1.88×) |
| 8-byte, software TLB | 2.62 (2.45×) | 3.08 (2.46×) | 16.75 (3.77×) |
| 16-byte, plain | 0.79 | 0.93 | 6.69 |
| 16-byte, as `LDAPR`/`STLR` pairs | 1.93 (2.43×) | 2.17 (2.33×) | 17.27 (2.58×) |
| 16-byte, `DMB` fences | 7.75 (9.78×) | 9.11 (9.78×) | 10.06 (1.50×) |

## Page mappings made from user space

| | A77, 2.84 GHz | A55 |
|---|---|---|
| `SIGSEGV` round trip alone | 6.8 µs | 12.4 µs |
| Page filled on a fault (`SIGSEGV`, `mmap`, retry) | 14.2 µs | 39.1 µs |
| `mmap` ahead of use, 1 page per call | 4.8 µs | 20.9 µs |
| `mmap` ahead of use, 16 pages per call, per page | 0.40 µs | 1.8 µs |
| Dropping a view, per mapped page | 2.1–2.3 µs | 7.6 µs |

Pages are never neighbours of an earlier mapping, so the kernel cannot merge
them. That makes dropping a view look worse than it is for batched mappings.

## What follows

1. **Correct x86 ordering can be the default.** For ordinary 8-byte accesses
   `LDAPR`/`STLR` cost nothing measurable on the big cores. Fences cost 7×.
2. **SSE accesses should be split in two halves**, which costs 2.4×, not fenced,
   which costs 9.8×. The architecture has no ordered 16-byte load at this level.
3. **On the A55 fences are cheaper** than `LDAPR`/`STLR`. Threads move between
   cores, so the code cannot depend on it, and the big cores decide.
4. **A software TLB costs about 0.5 ns per access**: (2.62 − 1.07) / 3.
5. **Using the host MMU without KVM only pays for pages that stay.** Filled on a
   fault, a page needs about 27,000 accesses to pay for itself (14.2 µs / 0.52 ns).
   Filled 16 at a time it needs about 800, or up to 5,000 if the view is dropped
   afterwards.

## Not measured

- Several threads writing to the same cache lines, where ordered stores can cost more.
- Accesses that miss the L1 cache.
- Unaligned `LDAPR`/`STLR`. By the architecture they trap on cores without
  `FEAT_LSE2`, such as these; the cost of that and of the fix-up is not known.
- `LDAPR` takes no offset. The addresses here were computed in advance for all
  variants, so the extra `add` that a translator often needs is not counted.
- Any translated program.

## Address space

The design places guest address `g` at host address `g & (2⁴⁸ − 1)`. Reserving
these ranges with `mmap` from a normal Python process on this phone gave:

| Guest range | Host address | Result |
|---|---|---|
| `ffff800000000000`, 8 TiB, the hole Linux leaves for hypervisors | `800000000000` | free |
| `ffff888000000000`, 8 GiB, direct map | `888000000000` | free |
| `ffffffff80000000`, 1 GiB, kernel text | `ffff80000000` | taken (`EEXIST`) |
| `0000000000400000`, 1 MiB, a program | `400000` | taken (`EEXIST`) |

The host can address all of them. The last two were taken by the test process
itself: the host puts libraries and the stack at the top, and a non-PIE program
at the bottom. So the monitor must first move itself, with its stack, into the
hole. That it can do so completely has not been tried.
