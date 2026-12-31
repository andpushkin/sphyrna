# sphyrna

A design for a virtualizer in Rust with the flexibility of QEMU/KVM and, where
the workload allows it, the speed of box86/box64. The first target is x86-64
guests on arm64 Linux hosts.

**Status:** two modes work, both without KVM:

- `app`: runs x86-64 Linux programs on arm64 Linux, like box64;
- `full`: a whole x86-64 machine. It boots Ubuntu 26.04 to the login, runs its programs and powers off.

On top of `full`, `sphyrna docker` runs x86-64 containers with the ordinary, unchanged Docker.

The modes `hybrid` and `native`, KVM and guests of other architectures are only a
[design](docs/DESIGN.md). This is a young program with [known gaps](docs/STATUS.md#known-gaps).


On a Galaxy S20 FE, compared with the same program built for arm64:

| | speed |
|---|---|
| glmark2, OpenGL ES on the phone's GPU | 99 % |
| Chocolate Doom, `-timedemo` | 81 % |
| 7-Zip, one thread / four threads | 67 % / 57 % |

Eight small loops, built for three levels of x86-64 ([details](docs/STATUS.md#compared-with-box64-and-qemu)):

| | sphyrna | box64 | QEMU |
|---|---|---|---|
| x86-64-v1 (SSE2) | 52 % | 50 % | 10 % |
| x86-64-v2 (SSE4.2) | 55 % | 53 % | 10 % |
| x86-64-v3 (AVX2) | 61 % | 57 % | 11 % |

A whole machine, first boot of the Ubuntu cloud image, one processor
([details](docs/STATUS.md#a-whole-machine)):

| | sphyrna | QEMU (TCG) |
|---|---|---|
| to the login prompt | 51–58 s | 246–251 s |
| Python loop | 1.8 s | 8.9 s |
| start 300 programs | 0.9 s | 7.0 s |
| `docker run alpine true` | 1.6 s | 9.0 s |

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
target/release/sphyrna ./static-x86-64-program
target/release/sphyrna --sysroot DIR DIR/usr/bin/program    # DIR: files of an x86-64 system
```

- `--sysroot DIR`: look for files there first, such as the x86-64 `libc.so.6`
- `--native LIST`: the libraries to take from the host, of `gles,egl,gl,vulkan,x11,sdl2,c,m`; `none` for none. All by default
- `--cpu v1|v2|v3`: the level of x86-64 that programs find; v3 (AVX2) by default
- `--ordered`: x86 memory ordering from the start, not only once there is a second thread
- `--interp`: interpret, do not translate. Slow; the reference for tests
- `SPHYRNA_STATS=1`, `SPHYRNA_TRACE=1`: say more

x86-64 containers. `sphyrna docker` is the ordinary `docker` command, with a machine made for it:

```sh
target/release/sphyrna docker run -it --rm ubuntu bash
target/release/sphyrna docker run -d --name web -p 8080:80 -v ~/site:/usr/share/nginx/html nginx
target/release/sphyrna docker exec -it web sh
```

The first use makes the machine: it downloads Ubuntu's minimal image and installs Ubuntu's own Docker in it, which
takes about three minutes. It needs the `docker` command and `curl` on this computer, but no Docker daemon and no root.
`sphyrna machine start|stop|status|remove` is for the machine itself; it keeps running until it is stopped.

- `-p` opens the port on 127.0.0.1. `SPHYRNA_PUBLISH=0.0.0.0` lets other computers in
- `-v` works for paths below your home directory. `SPHYRNA_SHARE=/other/dir` shares another one instead, and an empty value none
- `SPHYRNA_MEMORY=3072`: memory of the machine in MiB. These three count when the machine starts

A whole machine, from a kernel (bzImage) and raw disk images:

```sh
target/release/sphyrna boot --kernel vmlinuz --append "console=ttyS0 root=/dev/vda1" --disk ubuntu.raw,temporary
```

- `--disk FILE`, `FILE,ro` or `FILE,temporary`: the last keeps no changes. More than one is possible
- `--net`: a network card with a way out, without root. `--forward 2222=22` leads a port here to one of the guest
- `--share NAME=DIRECTORY`: for `mount -t virtiofs NAME /somewhere` in the guest
- `--initrd FILE`, `--memory MIB` (up to 3072), `--cpu`, `--interp`
- Ctrl-A x stops the machine. The exit code is 0 after a power off and 3 after a reset

`sphyrna` in `app` mode is no sandbox: the program has all the rights of the user who starts it.

## Benchmarks

`tests/bench/compare.py` compares sphyrna with box64 and QEMU. The one behind the design:

```sh
cd experiments/costs
cargo run --release -- 7    # the number of the CPU to measure; arm64 Linux with LRCPC
```
