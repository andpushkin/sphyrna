# sphyrna

[![CI](https://github.com/andpushkin/sphyrna/actions/workflows/ci.yml/badge.svg)](https://github.com/andpushkin/sphyrna/actions/workflows/ci.yml)

Runs x86-64 Linux programs, Docker containers and whole machines on arm64 Linux, without KVM and without root.
The other way round it runs whole arm64 machines on x86-64 Linux, with KVM. On arm64 it runs those natively.
Written in Rust. Its aim is the flexibility of QEMU/KVM with, where the workload allows it, the speed of box86/box64.

```sh
sphyrna docker run -it --rm ubuntu bash    # an x86-64 container, with the ordinary, unchanged Docker
sphyrna ./x86-64-program                   # one program, like box64
sphyrna boot --kernel vmlinuz --disk ubuntu.raw --append "console=ttyS0 root=/dev/vda1"    # a whole machine
sphyrna boot --kernel arm64-Image --disk arm64.raw,temporary --append "console=ttyS0 root=/dev/vda1"  # one for arm64, also on x86-64
```

**Status:** a young program with [known gaps](docs/STATUS.md#known-gaps). These work: `app` for single programs,
`full` for a whole x86-64 machine, which boots Ubuntu 26.04 and carries `sphyrna docker`, `full` for a whole arm64 machine
on an x86-64 computer, and `native` for arm64 machines on arm64 with KVM. The mode `hybrid`, and KVM for x86-64 machines,
are only a [design](docs/DESIGN.md).

*Sphyrna* is the genus of the hammerhead sharks.

## Install

There is a package for arm64 and one for x86-64, for Debian 11, Ubuntu 22.04 and later. Take yours from the
[newest release](https://github.com/andpushkin/sphyrna/releases/latest):

```sh
sudo apt install ./sphyrna_*_arm64.deb    # on arm64: everything
sudo apt install ./sphyrna_*_amd64.deb    # on x86-64: `sphyrna boot` for arm64 machines, which is all there is; needs /dev/kvm
```

Every [CI run](https://github.com/andpushkin/sphyrna/actions/workflows/ci.yml?query=branch%3Amain) builds both, too: open the
newest one and take `deb-arm64` or `deb-amd64` under *Artifacts* (GitHub asks for a login), then unpack the zip.
Or build it from the source with `packaging/deb.sh`, or only the program:

```sh
cargo install --git https://github.com/andpushkin/sphyrna sphyrna
```

## Speed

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

An arm64 machine on an x86-64 computer (Core Ultra 7 155H), Ubuntu 24.04 for arm64 with nothing but a shell
([details](docs/STATUS.md#an-arm64-machine-on-x86-64)):

| | sphyrna | QEMU (TCG) | sphyrna is faster |
|---|---|---|---|
| Python loop | 0.68 s | 4.52 s | 6.6× |
| start 300 programs | 0.26 s | 4.75 s | 18× |
| `gzip` of the Python binary | 0.36 s | 1.50 s | 4.2× |
| AES-128-GCM, 1 GB encrypted | 0.41 s | 6.2 s | 15× |

The speed of `native` was not measured: no arm64 computer with KVM was at hand.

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
sphyrna ./static-x86-64-program
sphyrna --sysroot DIR DIR/usr/bin/program    # DIR: files of an x86-64 system
```

- `--sysroot DIR`: look for files there first, such as the x86-64 `libc.so.6`
- `--native LIST`: the libraries to take from the host, of `gles,egl,gl,vulkan,x11,sdl2,c,m`; `none` for none. All by default
- `--cpu v1|v2|v3`: the level of x86-64 that programs find; v3 (AVX2) by default
- `--ordered`: x86 memory ordering from the start, not only once there is a second thread
- `--interp`: interpret, do not translate. Slow; the reference for tests
- `SPHYRNA_STATS=1`, `SPHYRNA_TRACE=1`: say more

x86-64 containers. `sphyrna docker` is the ordinary `docker` command, with a machine made for it:

```sh
sphyrna docker run -it --rm ubuntu bash
sphyrna docker run -d --name web -p 8080:80 -v ~/site:/usr/share/nginx/html nginx
sphyrna docker exec -it web sh
```

The first use makes the machine: it downloads Ubuntu's minimal image and installs Ubuntu's own Docker in it, which
takes about three minutes. It needs the `docker` command and `curl` on this computer, but no Docker daemon and no root.
`sphyrna machine start|stop|status|remove` is for the machine itself; it keeps running until it is stopped.

- `-p` opens the port on 127.0.0.1. `SPHYRNA_PUBLISH=0.0.0.0` lets other computers in
- `-v` works for paths below your home directory. `SPHYRNA_SHARE=/other/dir` shares another one instead, and an empty value none
- `SPHYRNA_MEMORY=3072`: memory of the machine in MiB. These three count when the machine starts

A whole machine, from a kernel (bzImage) and raw disk images:

```sh
sphyrna boot --kernel vmlinuz --append "console=ttyS0 root=/dev/vda1" --disk ubuntu.raw,temporary
```

- `--disk FILE`, `FILE,ro` or `FILE,temporary`: the last keeps no changes. More than one is possible
- `--net`: a network card with a way out, without root. `--forward 2222=22` leads a port here to one of the guest
- `--share NAME=DIRECTORY`: for `mount -t virtiofs NAME /somewhere` in the guest
- `--initrd FILE`, `--memory MIB` (up to 3072), `--cpu`, `--interp`
- `--cpus N`: for arm64 machines on arm64 with KVM only. All others have one processor
- Ctrl-A x stops the machine. The exit code is 0 after a power off and 3 after a reset

The kernel decides what kind of machine it is: a bzImage makes one for x86-64, an arm64 `Image` (also packed with gzip or zstd, as Ubuntu does) one for
arm64. The latter needs `/dev/kvm`, on both kinds of computer. On x86-64 it also needs a processor with AVX2, BMI2, FMA, F16C and AES.

`sphyrna` in `app` mode is no sandbox: the program has all the rights of the user who starts it.

## Benchmarks

`tests/bench/compare.py` compares sphyrna with box64 and QEMU. The one behind the design:

```sh
cd experiments/costs
cargo run --release -- 7    # the number of the CPU to measure; arm64 Linux with LRCPC
```

## Tests

```sh
cargo test --release --workspace
cargo build --release && tests/programs.sh    # on arm64; needs gcc-x86-64-linux-gnu
tests/machine/run.py arm64                    # boots Ubuntu and tests the whole machine; x86-64 on arm64
proofs/verify.sh                              # on x86-64; needs Anneal, which takes 4 GB
```

Some unit tests run on arm64 only, others on x86-64 with `/dev/kvm` only; [docs/STATUS.md](docs/STATUS.md#unit-tests) says which.

[Anneal](https://github.com/google/anneal) proves 41 small functions right for all numbers that they are called with. They check guest
addresses, take instructions apart and find places in page tables. The rest is tested, not proven; see
[docs/STATUS.md](docs/STATUS.md#proofs).

## Licence

[MIT](LICENSE)
