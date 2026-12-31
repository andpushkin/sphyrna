# seam

A design for a virtualizer in Rust with the flexibility of QEMU/KVM and, where
the workload allows it, the speed of box86/box64. The first target is x86-64
guests on arm64 Linux hosts.

**Status:** `app` mode works: it runs x86-64 Linux programs on arm64 Linux, without KVM
(steps 1 to 3 of the [plan](docs/DESIGN.md#10-order-of-work), except tier 1). There is no
virtual *machine* yet: the modes `full`, `hybrid` and `native` are only a design. This is a
young program with [known gaps](docs/STATUS.md#known-gaps). `seam` is a working name.

On a Galaxy S20 FE, compared with the same program built for arm64:

| | speed |
|---|---|
| glmark2, OpenGL ES on the phone's GPU | 99 % |
| Chocolate Doom, `-timedemo` | 81 % |
| 7-Zip, one thread / four threads | 67 % / 57 % |

Eight small loops, built for three levels of x86-64 ([details](docs/STATUS.md#compared-with-box64-and-qemu)):

| | seam | box64 | QEMU |
|---|---|---|---|
| x86-64-v1 (SSE2) | 52 % | 50 % | 10 % |
| x86-64-v2 (SSE4.2) | 55 % | 53 % | 10 % |
| x86-64-v3 (AVX2) | 61 % | 57 % | 11 % |

The idea in one sentence: box86 is fast because it changes from one instruction
set to the other at a *cheap place* (a library call), and QEMU is flexible
because it does so at a *general place* (the hardware), so let each machine
choose the place, with one translator and one set of devices behind all of them.

- [docs/DESIGN.md](docs/DESIGN.md): the design
- [docs/STATUS.md](docs/STATUS.md): what works, how it was tested, and what is missing
- [docs/MEASUREMENTS.md](docs/MEASUREMENTS.md): what was measured before the design, and what follows from it
- [experiments/costs](experiments/costs): the benchmark behind the design

## Use

```sh
cargo build --release
target/release/seam ./static-x86-64-program
target/release/seam --sysroot DIR DIR/usr/bin/program    # DIR: files of an x86-64 system
```

- `--sysroot DIR`: look for files there first, such as the x86-64 `libc.so.6`
- `--native LIST`: the libraries to take from the host, of `gles,egl,gl,vulkan,x11,sdl2,c,m`; `none` for none. All by default
- `--cpu v1|v2|v3`: the level of x86-64 that programs find; v3 (AVX2) by default
- `--ordered`: x86 memory ordering from the start, not only once there is a second thread
- `--interp`: interpret, do not translate. Slow; the reference for tests
- `SEAM_STATS=1`, `SEAM_TRACE=1`: say more

`seam` is no sandbox: the program has all the rights of the user who starts it.

## Benchmarks

`tests/bench/compare.py` compares seam with box64 and QEMU. The one behind the design:

```sh
cd experiments/costs
cargo run --release -- 7    # the number of the CPU to measure; arm64 Linux with LRCPC
```
