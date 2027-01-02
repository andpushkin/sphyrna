<img src="gui/assets/logo.svg" alt="A hammerhead shark, the logo of sphyrna" width="128" align="right">

# sphyrna

[![CI](https://github.com/andpushkin/sphyrna/actions/workflows/ci.yml/badge.svg)](https://github.com/andpushkin/sphyrna/actions/workflows/ci.yml)

A fast emulator and virtualizer in Rust. It runs on arm64 and on x86-64 Linux, and emulates both, with KVM and without it. [On Windows](#on-windows) it runs x86-64 machines.
It never needs root. [Website](https://andpushkin.github.io/sphyrna/) · [speed of every commit](https://andpushkin.github.io/sphyrna/speed.html)

| | on an arm64 computer | on an x86-64 computer |
|---|---|---|
| **x86-64** machines and Docker containers, **with KVM** | KVM is not used | run by the processor itself |
| **x86-64** machines, **without KVM** | translated, containers too | interpreted (`--interp`), slow |
| **x86-64** and 32-bit x86 programs | translated | started as they are |
| **arm64** machines, **with KVM** | run by the processor itself | translated, with KVM's page tables |
| **arm64** machines, **without KVM** | translated | interpreted (`--interp`), slow |

Translated arm64 machines build a Linux kernel 5.5 times as fast as those of QEMU without KVM, and other jobs 2 to 20 times as fast
([what was measured](#speed), with one processor each; with eight the kernel takes 6.1 times as long in QEMU). QEMU has no KVM for a machine of the
other architecture. The aim is the flexibility of QEMU/KVM with, where the workload allows it, the speed of box86/box64.

```sh
sphyrna docker run -it --rm ubuntu bash    # an x86-64 container, with the ordinary, unchanged Docker
sphyrna ./x86-64-program                   # one program, like box64
sphyrna boot ubuntu.iso --net              # a whole machine, x86-64 or arm64, from a CD or a disk as it is
sphyrna boot --kernel vmlinuz --disk ubuntu.raw --append "console=ttyS0 root=/dev/vda1"    # the same with a kernel of your own
sphyrna boot --kernel arm64-Image --disk arm64.raw,temporary --append "console=ttyS0 root=/dev/vda1"  # one for arm64
```

**Status:** a young program with [known gaps](docs/STATUS.md#known-gaps). These work: `app` for single programs,
`full` for a whole x86-64 machine, which boots images of Ubuntu as they are and carries `sphyrna docker`, `full` for a whole arm64 machine
on either kind of computer, which does the same with Alpine's CD, and `native` for machines that KVM runs on a computer of their own kind.
The mode `hybrid`, and KVM for x86-64 machines on arm64, are only a [design](docs/DESIGN.md).

*Sphyrna* is the genus of the hammerhead sharks.

## Install

On Debian 11, Ubuntu 22.04 and later, on arm64 and x86-64, add the [apt repository](https://andpushkin.github.io/sphyrna/apt/):

```sh
sudo curl -fsSL -o /usr/share/keyrings/sphyrna.gpg https://andpushkin.github.io/sphyrna/apt/sphyrna.gpg
sudo curl -fsSL -o /etc/apt/sources.list.d/sphyrna.sources https://andpushkin.github.io/sphyrna/apt/sphyrna.sources
sudo apt update && sudo apt install sphyrna
```

On Fedora, RHEL 8 and later, the [rpm repository](https://andpushkin.github.io/sphyrna/rpm/), which is also for openSUSE:

```sh
sudo curl -fsSL -o /etc/yum.repos.d/sphyrna.repo https://andpushkin.github.io/sphyrna/rpm/sphyrna.repo
sudo dnf install sphyrna
```

From then on it is updated with the rest of the system. For others, each
[release](https://github.com/andpushkin/sphyrna/releases/latest) has packages for arm64 and x86-64:

| | |
|---|---|
| Debian, Ubuntu without the repository | `sudo apt install ./sphyrna_*.deb` |
| Fedora, RHEL without the repository | `sudo dnf install ./sphyrna-[0-9]*.rpm` |
| Arch Linux | `sudo pacman -U sphyrna-[0-9]*.pkg.tar.zst` |
| Alpine | `sudo apk add --allow-untrusted ./sphyrna_*.apk` |
| Any other | programs without libraries in the `.tar.gz`; keep them together |

For Windows on x86-64 there is an installer: see [On Windows](#on-windows).

Alpine's package and the `.tar.gz` cannot take the graphics and C libraries of an arm64 computer for x86-64 programs: use `--sysroot` there.
On x86-64, sphyrna is fast only if you may open `/dev/kvm`.

On a desktop, `sudo apt install sphyrna-gui` (or `dnf`) adds a [window program](docs/GUI.md) for machines, in the way of
VirtualBox.

Every [CI run](https://github.com/andpushkin/sphyrna/actions/workflows/ci.yml?query=branch%3Amain) builds all of them, too: open the
newest one and take `packages-arm64` or `packages-amd64` under *Artifacts* (GitHub asks for a login).
Or build them from the source with `packaging/build.sh`, or only the program:

```sh
cargo install --git https://github.com/andpushkin/sphyrna sphyrna
```

## Speed

Whole machines on an x86-64 computer, compared with QEMU and VirtualBox. Less is better:

| | sphyrna | QEMU 8.2.2 | VirtualBox 7.2.24 |
|---|---|---|---|
| **x86-64 machine**, eight processors | with KVM | with KVM | with its own kernel module |
| boot Ubuntu 26.04 | **3.1 s** | 4.5 s | 6.4 s |
| get 1 GB from this computer by network | **0.74 s** | 1.12 s | 2.64 s |
| read 1 GB from the disk, in this computer's cache | 0.14 s | 0.15 s | 0.77 s |
| start 2000 programs | 0.74 s | 0.78 s | 0.92 s |
| Python loop | 1.03 s | 1.06 s | 1.09 s |
| pack 300 MB with 7-Zip | 2.6 s | 2.7 s | 2.7 s |
| build a small Linux kernel | 24.8 s | 25.6 s | 28.1 s |
| **arm64 machine** | translated, with KVM | translated, without KVM | cannot run it |
| build a small Linux kernel, eight processors | **124 s** | 760 s | |
| start 300 programs, one processor | **0.24 s** | 4.68 s | |
| Python loop, one processor | **0.58 s** | 3.70 s | |

Bold is where sphyrna is clearly faster than both. In the other rows the runs of sphyrna and QEMU overlap: there the processor runs the guest's code itself, in all three.
QEMU and VirtualBox can do much more, such as a graphical screen, Windows, USB and snapshots.

- **Measured with:** Core Ultra 7 155H, Linux 7.0.0-56-generic on the host. The x86-64 machines have 4 GiB, and the best of five runs counts ([all of them](docs/STATUS.md#compared-with-qemu-and-virtualbox)). The
  arm64 machines are from the tables below
- **Again:** `tests/bench/machines_host_x86-64.py` for x86-64

An arm64 GCC in an arm64 Ubuntu container of Docker builds a small Linux kernel on an x86-64 computer, 7-Zip packs 60 MB in the same container, and the new
kernel boots ([details](docs/STATUS.md#a-kernel-built-in-an-arm64-container-on-x86-64)):

| | processors | build | 7-Zip | boot |
|---|---|---|---|---|
| **sphyrna**, Docker in a machine, with KVM | 1 | **518 s** | **31 s** | **0.12 s** |
| **sphyrna**, the same | 8 | **124 s** | **25 s** | 0.22 s |
| QEMU, the same machine, without KVM | 1 | 2,875 s | 65 s | 0.22 s |
| QEMU, the same machine, without KVM | 8 | 760 s | 104 s | 0.30 s |
| QEMU, the same machine, with KVM | | refuses: its KVM here is for x86-64 only | | |
| QEMU for single programs (binfmt), the computer's Docker | 1 | 2,131 s | 217 s | cannot |
| QEMU for single programs (binfmt), the computer's Docker | 8 | 486 s | 210 s | cannot |
| no emulator: an x86-64 cross compiler | 1 | 209 s | 20 s | |

With eight processors sphyrna builds 3.9 times as fast as QEMU for single programs, and 6.1 times as fast as QEMU's machine.

- **Measured with:** Core Ultra 7 155H, Linux 7.0.0-56-generic on the host, QEMU 8.2.2, Linux 6.18.71 built by GCC 13.3.0, minimal configuration
- **Again:** `tests/bench/kernel_build_host_x86-64.sh`

The other way round, on a phone without KVM: an x86-64 GCC in an x86-64 Ubuntu builds five large files of the same kernel, and 7-Zip packs
12 MB ([details](docs/STATUS.md#a-kernel-built-in-an-x86-64-machine-on-arm64)):

| | processors | build | 7-Zip |
|---|---|---|---|
| **sphyrna**, a whole machine | 1 | **49 s** | **17 s** |
| **sphyrna**, a whole machine | 4 | **28 s** | **9 s** |
| QEMU, the same machine | 1 | 178 s | 58 s |
| QEMU, the same machine | 4 | 97 s | 36 s |
| no emulator: an arm64 cross compiler for x86-64 | 1 | 6.5 s | 5.0 s |
| no emulator: the arm64 compiler for arm64 | 1 | 6.5 s | 5.0 s |

- **Measured with:** Galaxy S20 FE (Snapdragon 865), Linux 7.3.10 on the host, QEMU 10.2.1 (TCG), Linux 6.18.71 and GCC 15.2.0
- **Again:** `tests/bench/kernel_build_host_arm64.sh`

Small jobs in an arm64 machine on an x86-64 computer, Ubuntu 24.04 with nothing but a shell ([details](docs/STATUS.md#an-arm64-machine-on-x86-64)):

| | sphyrna | QEMU | sphyrna is faster |
|---|---|---|---|
| Python loop | 0.58 s | 3.70 s | 6.4× |
| start 300 programs | 0.24 s | 4.68 s | 20× |
| `gzip` of the Python binary | 0.35 s | 0.89 s | 2.5× |
| AES-128-GCM | 2,518 MB/s | 240 MB/s | 10× |

- **Measured with:** Core Ultra 7 155H, Linux 7.0.0-56-generic on the host, QEMU 8.2.2 without KVM (TCG)
- **Again:** `tests/bench/shell_host_x86-64.sh`

An x86-64 container on the same x86-64 computer, where KVM does the work ([details](docs/STATUS.md#an-x86-64-machine-on-x86-64)):

| | Docker of the computer | sphyrna docker |
|---|---|---|
| Python loop | 0.94 s | 0.96 s |
| `docker run --rm alpine true` | 0.26 s | 0.25 s |

- **Measured with:** Linux 7.0.0-56-generic on the host, Docker 29.1.3, no QEMU
- **Again:** `tests/bench/containers_host_x86-64.sh`

The speed of `native` was not measured: no arm64 computer with KVM was at hand.

The idea in one sentence: box86 is fast because it changes from one instruction
set to the other at a *cheap place* (a library call), and QEMU is flexible
because it does so at a *general place* (the hardware), so let each machine
choose the place, with one translator and one set of devices behind all of them.

- [docs/DESIGN.md](docs/DESIGN.md): the design
- [docs/STATUS.md](docs/STATUS.md): what works, how it was tested, and what is missing
- [docs/GUI.md](docs/GUI.md): the window program for machines, a package of its own
- [docs/NETWORK.md](docs/NETWORK.md): NAT and bridge, and who may use one
- [docs/MODULES.md](docs/MODULES.md): why a job loads one engine only, and what a new architecture needs
- [docs/MULTICORE.md](docs/MULTICORE.md): how machines without KVM get several processors
- [The speed of every commit](https://andpushkin.github.io/sphyrna/speed.html) as graphs, always up to date. [docs/SPEED_HISTORY.md](docs/SPEED_HISTORY.md) says how CI measures it, also for pull requests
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
- `--x87 f80|f64`: exact x87 numbers of 80 bits, the default, or those of this processor: much faster, and the last digits can differ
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
takes about three minutes. It needs the `docker` command and `curl` on this computer, but no Docker daemon and no root. On x86-64 it needs
`/dev/kvm` too. The machine has as many processors as the computer, without those that are less than half as fast as the best.
`sphyrna machine start|stop|status|remove` is for the machine itself; it keeps running until it is stopped.

- `-p` opens the port on 127.0.0.1. `SPHYRNA_PUBLISH=0.0.0.0` lets other computers in
- `-v` works for paths below your home directory. `SPHYRNA_SHARE=/other/dir` shares another one instead, and an empty value none
- `SPHYRNA_MEMORY=3072`: memory of the machine in MiB. `SPHYRNA_CPUS=2`: its processors. These four count when the machine starts

A whole machine, from the image of a CD or of a disk. Its own boot loader starts, as on a real computer with UEFI, and says whether the machine is
one for x86-64 or for arm64:

```sh
sphyrna boot ubuntu-26.04.1-live-server-amd64.iso --memory 3072 --net
sphyrna boot resolute-mini-iso-amd64.iso --memory 5120 --net    # Ubuntu's small CD, which gets the version you choose from the network
sphyrna boot alpine-virt-3.25.1-aarch64.iso --net               # arm64
sphyrna boot ubuntu.raw,temporary --net
```

These were tested, as they come from their makers:

| Image | For | What works |
|---|---|---|
| [Ubuntu's small CD](https://cdimage.ubuntu.com/ubuntu-mini-iso/resolute/daily-live/current/) | x86-64 | its menu, the network, and the installer of the Ubuntu Server 22.04.5 that it gets |
| [Ubuntu Server 26.04.1](https://releases.ubuntu.com/26.04/), live CD | x86-64 | up to its installer |
| [Ubuntu 26.04, minimal cloud image](https://cloud-images.ubuntu.com/minimal/releases/resolute/release/), made a raw one | x86-64, arm64 | a login, the network |
| [Alpine 3.25.1](https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/), `virt` | x86-64, arm64 | a login, the network |

No installation has been done to its end yet.

The image needs a boot loader for UEFI, which those for today's computers have. All of it is in your terminal: an x86-64
machine has a text screen and a keyboard there, and Ctrl-A s changes between them and the serial port. An image that wants the serial port
(`console=ttyS0`) gets it at once, as do arm64 machines, which have no screen, and a pipe instead of a terminal. `--append` adds words to the
command line of Linux. Nothing is written to a CD.

Ubuntu's small CD keeps the whole CD that it gets in memory, so it needs 3 GiB and the size of that: 5120 for a server, more for a desktop.

Or with a kernel (bzImage) of your own, and without a boot loader:

```sh
sphyrna boot --kernel vmlinuz --append "console=ttyS0 root=/dev/vda1" --disk ubuntu.raw,temporary
```

- `--disk FILE`, `FILE,ro` or `FILE,temporary`: the last keeps no changes. More than one is possible
- `--net`: a network card with a way out, without root. `--forward 2222=22` leads a port here to one of the guest
- `--bridge eth0`: a network card on the network of this computer itself, instead of `--net`. Each user has to be allowed to do that once: `sudo sphyrna bridge eth0`. Not for wireless networks. See [docs/NETWORK.md](docs/NETWORK.md)
- `--share NAME=DIRECTORY`: for `mount -t virtiofs NAME /somewhere` in the guest
- `--initrd FILE`, `--memory MIB` (2048 without it, at most 64512), `--interp`, and on arm64 `--cpu`
- `--cpus N`: how many processors the machine has, by default as many as this computer, and at most 64. Up to 0.7.0 the default was 1. Up to 0.5.0 a machine for arm64 on x86-64 computers could have only one
- Ctrl-A x stops the machine. The exit code is 0 after a power off and 3 after a reset

With `--kernel` it is the kernel that decides about the kind of the machine: a bzImage makes one for x86-64, an arm64 `Image` (also packed with
gzip or zstd, as Ubuntu does) one for arm64. An arm64 computer does without `/dev/kvm`, and uses it only for
arm64 machines. An x86-64 computer needs it, or `--interp`, which is slow. Arm64 machines with KVM on x86-64
also need a processor with AVX2, BMI2, FMA, F16C and AES.

### On Windows

`sphyrna boot` also runs on Windows itself, without WSL: x86-64 machines with Linux, on x86-64 Windows 10 (20H2) and later. It was tried on Windows 11 and Windows Server 2025, not on Windows 10. Hyper-V's hypervisor runs the processors. Take
`sphyrna-VERSION-windows-x86_64-setup.exe` or the `.zip` from the [release](https://github.com/andpushkin/sphyrna/releases/latest). Releases have them since 0.8.0.

```bat
sphyrna boot alpine-virt-3.25.1-x86_64.iso --net
sphyrna boot C:\machines\ubuntu.raw,temporary --net --forward 2222=22
```

- The Windows feature *Windows Hypervisor Platform* must be switched on. It is in the Home edition too. The installer offers that, asks for an administrator for it, and Windows has to
  restart once. The uninstaller switches it off again if the installer had switched it on. By hand, as an administrator:
  `dism /online /enable-feature /featurename:HypervisorPlatform /all`
- `FILE,temporary` keeps the changes in a file beside the disk until the machine ends, and in `%TEMP%` if the disk is on a file system without sparse files, such as exFAT.
- The programs are not signed, so Windows warns before it starts the installer.
- Not there yet: arm64 machines, `sphyrna docker`, single programs, the window, `--share`, `--bridge`, `--interp`. `--forward` has ports only

In WSL 2 on Windows all that Linux has works as on other x86-64 computers, if your user may open `/dev/kvm`: `sudo usermod -aG kvm $USER`, and start WSL again.

On x86-64 the options of `sphyrna PROGRAM` do not exist, since the program just runs.

`sphyrna` in `app` mode is no sandbox: the program has all the rights of the user who starts it.

## Benchmarks

On x86-64, against QEMU and against no emulator at all:

```sh
tests/bench/shell_host_x86-64.sh              # small jobs in an arm64 machine; ten minutes
tests/bench/kernel_build_host_x86-64.sh       # a kernel, 7-Zip and a boot in an arm64 container; hours, without arguments
tests/bench/containers_host_x86-64.sh         # x86-64 containers
tests/bench/machines_host_x86-64.py           # an x86-64 machine, against QEMU and VirtualBox; a quarter of an hour, and some more the first time
```

On arm64 `tests/bench/kernel_build_host_arm64.sh` does the same with an x86-64 machine, in half an hour, or ten minutes without QEMU.
There `tests/bench/compare.py` compares sphyrna with box64 and QEMU. The one behind the design:

```sh
cd experiments/costs
cargo run --release -- 7    # the number of the CPU to measure; arm64 Linux with LRCPC
```

## Tests

```sh
cargo test --release --workspace
cargo build --release && tests/programs.sh    # on arm64; needs gcc-x86-64-linux-gnu, gcc-i686-linux-gnu and libc6-dev-i386-cross
tests/machine/run.py arm64                    # boots Ubuntu and tests the whole machine; or x86-64
tests/machine/image.py arm64                  # boots the image of a CD with its own boot loader; or x86-64
tests/docker.sh cargo test --release --workspace    # the first two in a container that has all they need, as in CI
proofs/docker.sh                              # on x86-64; installs Anneal the first time, which takes 4 GB
```

Some unit tests run on arm64 only, others on x86-64 with `/dev/kvm` only; [docs/STATUS.md](docs/STATUS.md#unit-tests) says which.

[Anneal](https://github.com/google/anneal) proves 43 small functions right for all numbers that they are called with. They check guest
addresses, take instructions apart and find places in page tables. The rest is tested, not proven; see
[docs/STATUS.md](docs/STATUS.md#proofs).

## Licence

[MIT](LICENSE)
