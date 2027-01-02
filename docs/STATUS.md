# Status

1 January 2027. Unless it says otherwise, numbers are from one phone, a Galaxy S20 FE (Snapdragon 865,
Linux 7.3, no KVM), with Ubuntu 26.04 programs for x86-64 and arm64.

## The steps of the plan

| | Step | Goal | Result |
|---|---|---|---|
| 1 | Decoder, interpreter, tier 0 | static programs run; both agree on random sequences | reached |
| 2 | Tier 1, ordering, threads, signals | 7-Zip ≥ 50 % of native; litmus tests pass | goal reached **without tier 1**, which does not exist |
| 3 | Thunks | glmark2 ≥ 95 % of native; three games run | reached; "run" means below |
| 4 | `full`: a whole machine, software TLB | Ubuntu boots to a login; faster than QEMU TCG | reached |
| 4b | Docker in that machine | a container from a registry runs | reached |
| | arm64 machines on x86-64, translated inside of KVM | ≥ 2× QEMU TCG | reached |
| | `native`: arm64 machines on arm64 with KVM | ≥ 98 % of QEMU with KVM | works; **speed not measured** |
| | `native`: x86-64 machines on x86-64 with KVM | the same | works |

**Games.** Neverball, Chromium B.S.U. (both OpenGL) and Chocolate Doom with Freedoom start and draw
correctly. Doom also plays its demo to the end. Nobody has *played* them: there was no screen, sound
or input, only a headless desktop and screenshots. `vkcube` draws with Vulkan.

## Speed

Each table says what it was measured with: the computer, the Linux kernel of that computer (the *host*), the version of QEMU, and how to
measure it again. Where it says that there is no script, the commands are a way to measure the same, not a record of what was typed.
There are two computers:

| | Processor | Linux of the host | QEMU |
|---|---|---|---|
| the phone | Snapdragon 865 (Galaxy S20 FE) | 7.3.10, no KVM | 10.2.1 |
| the laptop | Core Ultra 7 155H | 7.0.0-56-generic, with KVM | 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1.20) |

### Programs

- **Measured with:** the phone, Linux 7.3.10, QEMU 10.2.1 (user mode)
- **Again:** `7z b 1 -mmt1 -md20` on one processor (`taskset -c 7`), once for arm64 and once for x86-64 by `sphyrna --sysroot DIR DIR/usr/bin/7z b 1 -mmt1 -md20`,
  with `--ordered` before `--sysroot` for that line, and by `qemu-x86_64 -L DIR`. DIR has the files of Ubuntu 26.04 for x86-64. In the same way
  `glmark2-es2` and `chocolate-doom -timedemo demo1`, which need a desktop. There is no script for this table.

| | native | sphyrna | |
|---|---|---|---|
| 7-Zip `b 1 -mmt1 -md20`, cpu 7 (MIPS) | 7088 | 4833 | 68 % |
| 7-Zip `b 1 -mmt1 -md18`, cpus 4–6 | 6126 | 4120 | 67 % |
| the same with `--ordered` | 5768 | 3500 | 61 % |
| the same with QEMU 10.2.1 (user mode) | 6126 | 609 | 10 % |
| 7-Zip `b 1 -mmt4 -md18`, cpus 4–7 | 21455 | 12134 | 57 % |
| glmark2-es2, 9 scenes, mean of 2 runs | 3278 | 3259 | 99 % |
| … its slowest scene here, `buffer` | 818 | 680 | 83 % |
| Chocolate Doom `-timedemo demo1` (fps) | 1887 | 1523 | 81 % |
| `sin`, `exp` and `pow` in a loop (s) | 0.090 | 0.110 | 0.362 without native libm |
| OpenGL ES with 2,000 small draws per frame (draws/s) | 495,800 | 481,800 | 97 % |

glmark2 mostly measures the GPU and its native driver. It shows that calls into native libraries
cost little, not that translated code is that fast; 7-Zip and Doom show that.

### Compared with box64 and QEMU

`tests/bench`: eight small loops, each built for three levels of x86-64, in percent of the same
source built for arm64. One after another on cpu 7. box86 itself runs only 32-bit programs and is compared
[below](#32-bit-programs). The results were right everywhere.

- **Measured with:** the phone, Linux 7.3.10, QEMU 10.2.1 (user mode), box64 0.3.8
- **Again:** `tests/bench/compare.py DIR SYSROOT v1 v2 v3`; the head of that file says how to build what is in DIR

| | v1: sphyrna | box64 | QEMU | v2: sphyrna | box64 | QEMU | v3: sphyrna | box64 | QEMU |
|---|---|---|---|---|---|---|---|---|---|
| integer | 48 | 48 | 36 | 48 | 48 | 36 | 48 | 48 | 36 |
| bits | 33 | 69 | 9 | 35 | 81 | 10 | 61 | 62 | 17 |
| sort | 81 | 90 | 18 | 84 | 90 | 18 | 81 | 88 | 18 |
| calls | 59 | 27 | 7 | 59 | 27 | 7 | 59 | 27 | 7 |
| scalar-fp | 74 | 42 | 6 | 72 | 42 | 6 | 84 | 41 | 6 |
| float-loop | 100 | 44 | 16 | 100 | 44 | 16 | 100 | 44 | 15 |
| matmul | 97 | 101 | 5 | 96 | 101 | 5 | 236 | 240 | 7 |
| byte-sad | 40 | 24 | 5 | 47 | 35 | 4 | 36 | 34 | 7 |
| **geometric mean** | **62** | **49** | **10** | **64** | **53** | **10** | **75** | **57** | **12** |

More than 100 % for `matmul` means that GCC made a better loop for AVX than for arm64, not that translation is free.

An instruction such as `addsd` keeps what its register has above the result, while arm64 puts zeros there. In up to 0.4.1 each of them was followed by a
merge, and the two rows with single numbers had 40 to 44 %. Now the translator knows where there are zeros anyway, also from one block to the next.

Whole programs, also on cpu 7:

- **Measured with:** the same
- **Again:** `7z b 1 -mmt1 -md20` and `openssl speed -evp aes-256-gcm` (`chacha20-poly1305`, `sha256`), each by `taskset -c 7`: for arm64 as it is, and for x86-64
  by `sphyrna --sysroot DIR`, `box64` and `qemu-x86_64 -cpu max -L DIR`. There is no script for this table.

| | native | sphyrna | box64 | QEMU |
|---|---|---|---|---|
| 7-Zip `b 1 -mmt1 -md20` (MIPS) | 7051 | 4643 (66 %) | 4905 (70 %) | 708 (10 %) |
| OpenSSL AES-256-GCM (MB/s) | 2370 | 1147 (48 %) | aborts | 172 (7 %) |
| … without AES instructions (`--cpu v1`) | | 60 | | |
| OpenSSL ChaCha20-Poly1305 (MB/s) | 800 | 390 (49 %) | aborts | 64 (8 %) |
| OpenSSL SHA-256 (MB/s) | 1681 | 270 (16 %) | aborts | 150 (9 %) |

The same on all eight processors with eight threads, which single programs can use, unlike a translated machine:

- **Measured with:** the same, sphyrna 0.4.0; the middle one of three runs, QEMU's 7-Zip once
- **Again:** `tests/bench/programs_host_arm64.py NATIVE SYSROOT`, which does both tables

| | native | sphyrna | box64 | QEMU |
|---|---|---|---|---|
| 7-Zip `b 1 -mmt8 -md20` (MIPS) | 28364 | 15002 (53 %) | 18462 (65 %) | 2223 (8 %) |
| OpenSSL AES-256-GCM (MB/s) | 11987 | 3835 (32 %) | aborts | 644 (5 %) |
| OpenSSL ChaCha20-Poly1305 (MB/s) | 4031 | 1650 (41 %) | aborts | 249 (6 %) |
| OpenSSL SHA-256 (MB/s) | 9324 | 1134 (12 %) | aborts | 567 (6 %) |

So on 7-Zip box64 is a little faster, mostly in decompression. OpenSSL stops with a signal in this box64; it was
not looked into, and can be the setup here. For SHA-256 the native program uses instructions for it, and sphyrna does not offer those of x86.

### 32-bit programs

The same eight loops for i686, directly, without a machine. Once with SSE2, and once with x87 for all floating point, as compilers do for
old processors. In percent of the program for arm64 from the tables above, so these were built with `-O2` and that one with `-O3`:

- **Measured with:** the phone, Linux 7.3.10, QEMU 10.2.1 (user mode), box86 0.3.9; GCC 14.2.0 and glibc 2.41 of Debian 13 for i386
- **Again:** `i686-linux-gnu-gcc -O2 -msse2 -mfpmath=sse -o DIR/bench.sse bench.c -lm`, the same without both options of SSE for `bench.x87`, then
  `tests/bench/compare.py --box64 BOX86 --qemu QEMU DIR SYSROOT sse x87`, where QEMU is a script that starts `qemu-i386 -cpu max -L SYSROOT`

| | SSE: sphyrna | box86 | QEMU | x87: sphyrna | with `--x87 f64` | box86 | QEMU |
|---|---|---|---|---|---|---|---|
| integer | 16 | 16 | 6 | 32 | 32 | 28 | 25 |
| bits | 12 | 11 | 7 | 12 | 12 | 11 | 7 |
| sort | 65 | 39 | 18 | 65 | 65 | 40 | 18 |
| calls | 61 | 26 | 7 | 61 | 61 | 26 | 7 |
| scalar-fp | 63 | 64 | 6 | 7 | 64 | 62 | 1 |
| float-loop | 100 | 96 | 16 | 17 | 94 | 100 | 5 |
| matmul | 67 | 59 | 5 | 5 | 62 | 52 | 1 |
| byte-sad | 38 | 16 | 5 | 23 | 23 | 11 | 4 |
| **geometric mean** | **43** | **32** | **8** | **19** | **44** | **32** | **5** |

An x87 register has 80 bits, and arm64 has nothing for such numbers. By default sphyrna is exact, and has to do each operation with whole numbers. That is 3 to 7
times as fast as in QEMU, which is exact too. box86 uses numbers of 64 bits instead, so its results can differ in the last digits from those of a real processor.
`--x87 f64` does the same here. Programs with SSE2 are not affected.

Python 3 of Alpine for x86, one job after the other, and a C program that does a bit of everything:

| | sphyrna | QEMU | |
|---|---|---|---|
| a loop | 0.52 s | 7.59 s | 15× |
| floating point | 0.63 s | 5.48 s | 8.7× |
| JSON | 0.24 s | 2.77 s | 12× |
| zlib | 0.09 s | 0.70 s | 7.8× |
| sorting | 0.37 s | 2.99 s | 8.1× |
| the C program | 6.28 s | 15.2 s | 2.4× |

There is no script for this table. It was measured before x87 was translated.

### A whole machine

Ubuntu 26.04 (minimal cloud image, kernel 7.0), its first boot with cloud-init, which also makes SSH keys.
2 GiB, one processor, cpu 7, one after another. QEMU with TCG had the same kernel, disk image and
command line, `-cpu Haswell`, and its devices on PCI.

- **Measured with:** the phone, Linux 7.3.10, QEMU 10.2.1 (TCG); Linux 7.0 in the machine
- **Again:** `tests/boot/session.py 600 -- sphyrna boot --kernel vmlinuz --append "console=ttyS0 root=/dev/vda1" --disk ubuntu.raw,temporary`, which says when the
  kernel is up and when the login prompt comes; the same with the command of QEMU after `--`

| | sphyrna | QEMU | |
|---|---|---|---|
| kernel, to the first program | 2.6–2.9 s | 9.6–9.7 s | 3.5× |
| login prompt | 51–58 s (3 runs) | 246 and 251 s | 4.5× |

The same image as a whole, `sphyrna boot ubuntu.raw,temporary --net`: firmware, shim, GRUB, and then the same. QEMU had OVMF 2025.11 as its firmware.
One run each:

| | sphyrna | QEMU | |
|---|---|---|---|
| power on, to the first program | 3.0 s | 17.8 s | 5.9× |
| login prompt | 54 s | not in 500 s | |

QEMU's guest lost 129 s of that in a timeout of `udevadm settle`, so its login says little about speed.
Ubuntu Server's live CD (26.04.1) gets to the first screen of its installer in 227 s by sphyrna; QEMU was not tried.
Ubuntu's small CD (`resolute-mini-iso-amd64.iso`) shows its menu of versions, which it gets from the network, after 19 s. Alpine's CD for arm64
(3.25.1) gets to its login in 6 s, translated, since this phone has no KVM. `tests/machine/image.py` does both.
In CI, on a runner for x86-64 with KVM, the small CD gets to its menu in 10 s, has Ubuntu Server 22.04.5 (2 GB) from the network after 25 s, and its
installer after 62 s. That installer was not reached on the phone, where the 3.8 GB that it was allowed were not enough for both copies of the CD.

Alpine's CD (3.25.1, `virt`), the same for x86-64 and for arm64, from power on to the login, and then a few jobs in its shell. One run each, in seconds:

- **Measured with:** the phone, Linux 7.3.10, sphyrna 0.4.1, QEMU 10.2.1 (TCG) with OVMF and AAVMF 2025.11; cpu 7, or all eight where it says so
- **Again:** `tests/bench/cd.py LIMIT -- MACHINE...`; its head has the commands

| x86-64, translated | sphyrna | QEMU | | QEMU, 8 processors |
|---|---|---|---|---|
| power on, to the boot loader | 1.3 | 5.4 | 4.3× | 5.5 |
| to the login | 9.3 | 75.4 | 8.1× | 542 |
| shell, 200,000 rounds of a loop | 2.6 | 15.8 | 6.0× | not in time |
| `sha256sum` of 60 MB | 4.5 | 32.2 | 7.2× | |
| `gzip` of 12 MB | 2.4 | 11.3 | 4.8× | |
| BusyBox 300 times | 0.42 | 4.0 | 9.6× | |
| eight times `sha256sum` of 60 MB at once | 29.7 | 223.6 | 7.5× | |

| arm64, without KVM, translated | sphyrna | QEMU | | QEMU, 8 processors |
|---|---|---|---|---|
| power on, to the boot loader | 1.0 | 7.3 | 7.0× | 7.7 |
| to the login | 5.3 | 36.5 | 6.9× | 244 |
| shell, 200,000 rounds of a loop | 1.8 | 9.9 | 5.5× | 15.8 |
| `sha256sum` of 60 MB | 3.1 | 20.4 | 6.7× | 15.8 |
| `gzip` of 12 MB | 2.1 | 5.6 | 2.7× | 5.7 |
| BusyBox 300 times | 0.21 | 2.3 | 11× | 46.8 |
| eight times `sha256sum` of 60 MB at once | 22.4 | 123.2 | 5.5× | 63.9 |

That is sphyrna 0.5.0: up to 0.4.1 such a machine was interpreted, and 3 to 14 times slower than QEMU. All of sphyrna here is with one processor, and
faster with it than QEMU is with eight.
[WHY_FASTER.md](WHY_FASTER.md) says where the difference to QEMU comes from, with times for single kinds of work.
Why the CDs start so much slower with eight processors of QEMU was not looked into. One run each says little about that.

Several processors, in Ubuntu 26.04 with Python as its first program. Each job alone, and then eight of it at the same time, in seconds. One run each:

- **Measured with:** the phone, Linux 7.3.10, sphyrna 0.5.0, QEMU 10.2.1 (TCG, `thread=multi` for more than one). The phone has one fast processor, three that are a little
  slower, and four slow ones. Which of them are used was left to Linux
- **Again:** `tests/bench/jobs.py x86-64|arm64 CPUS [qemu]`

| x86-64, eight at once | sphyrna, 1 processor | 4 | 8 | QEMU, 1 processor | 4 | 8 |
|---|---|---|---|---|---|---|
| a loop in Python | 3.45 | 1.13 | 1.04 | 21.2 | 7.50 | 4.91 |
| `sha256sum` of 30 MB | 3.86 | 1.17 | 1.17 | 21.8 | 6.56 | 5.06 |
| 60 processes, one after another | 0.97 | 0.40 | 0.47 | 6.71 | 2.61 | 2.14 |
| 30 MB through two pipes | 0.35 | 0.13 | 0.17 | 2.81 | 1.17 | 0.87 |
| the start of Python, twice | 1.60 | 0.54 | 0.58 | 7.43 | 2.16 | 1.72 |
| **one alone:** a loop in Python | 0.41 | 0.46 | 0.53 | 1.93 | 9.35 | 3.46 |
| 60 processes, one after another | 0.11 | 0.17 | 0.24 | 0.86 | 6.36 | 8.30 |
| all of it, from start to off | 18.0 | 12.5 | 13.3 | 95.0 | 86.2 | 77.6 |

| arm64, eight at once | sphyrna, 1 processor | 4 | QEMU, 1 processor | 4 |
|---|---|---|---|---|
| a loop in Python | 2.85 | 0.97 | 16.1 | 7.31 |
| `sha256sum` of 30 MB | 0.32 | 0.17 | 6.56 | 3.47 |
| 60 processes, one after another | 0.60 | 0.41 | 9.29 | 5.63 |
| 30 MB through two pipes | 0.23 | 0.12 | 3.76 | 3.09 |
| the start of Python, twice | 1.22 | 0.49 | 9.68 | 4.67 |
| **one alone:** a loop in Python | 0.33 | 0.51 | 1.55 | 2.86 |
| 60 processes, one after another | 0.07 | 0.15 | 1.14 | 15.9 |
| all of it, from start to off | 10.5 | 8.9 | 67.0 | 102.7 |

- With four processors eight jobs are done 1.5 to 3.3 times as fast as with one. The phone's four slow processors add nothing.
- One job alone is slower with several processors: it does not always get the fastest one, and the order of memory accesses costs something.
- QEMU's arm64 machine needs longer for all of it with four processors than with one, and sphyrna's does not.
- [MULTICORE.md](MULTICORE.md) says how it is done.

Then the same machine with nothing but a shell, so that no other program disturbs. One run each:

- **Measured with:** the same
- **Again:** `SHELL_ONLY=1 tests/boot/session.py 600 "time COMMAND"... -- MACHINE...`, with `init=/bin/bash` in the kernel's command line. The first five jobs are those in
  `tests/bench/shell_host_x86-64.sh`

| | sphyrna | QEMU | |
|---|---|---|---|
| Python, 3 million rounds of a loop | 1.80 s | 8.89 s | 4.9× |
| `sha256sum` of 60 MB | 1.02 s | 6.31 s | 6.2× |
| `gzip` of the Python binary | 0.95 s | 3.46 s | 3.6× |
| `/bin/true` 300 times | 0.89 s | 6.97 s | 7.8× |
| `find /usr`, first and second time | 0.73, 0.24 s | 3.41, 1.24 s | 4.7×, 5.2× |
| read 600 MiB from the disk (in the host's cache) | 0.88 s | 14.77 s | 17× |

About 70 % of the boot is now the guest's own translated code; the rest is the TLB, page faults,
translation and interpreted system instructions. box86 and box64 cannot run a whole machine, so they are not in this table.

### Memory of sphyrna itself

Only the engine that a job needs is loaded ([how](MODULES.md)). How much of the files of sphyrna is in memory while they run,
without the guest's memory and what is allocated. Linux can drop nearly all of it at any time, as it is on the disk too:

| | size of the file | in memory | all in one program, 3.0 MB |
|---|---|---|---|
| `sphyrna`, also for machines that KVM runs | 1.3 MB | not measured | not measured |
| `sphyrna-program-x86_64`, one of the loops above | 1.8 MB | 1.6 MB | 2.4 MB |
| `sphyrna-machine-x86_64`, Linux 7.0 | 2.2 MB | 2.0 MB | not measured |
| the same with `--interp` | | 1.9 MB | 2.5 MB, with Linux 5.15 |
| `sphyrna-machine-aarch64`, Linux 7.0 | 1.3 MB | 1.1 MB | not measured |

Starting a module takes 0.6 ms, once.

- **Measured with:** the phone, Linux 7.3.10, which has no KVM
- **Again:** the sums of `Rss` in `/proc/PID/smaps` for the lines with these files. There is no script for this table

### 32-bit programs in an x86-64 machine

Alpine 3.25 for x86 (i386) with Linux 5.15 of Ubuntu 22.04, without KVM, on the phone. That kernel unpacks itself in 32-bit code, so up to
0.4.1 it did not start here. The results of all programs are the same in both.

| | sphyrna, 1 processor | QEMU, 1 processor | QEMU, 4 processors |
|---|---|---|---|
| all of it, with start and power off | 28.5 s | 74.6 s (2.6×) | 78.0 s (2.7×) |
| `sha256sum` | 0.93 s | 4.09 s (4.4×) | 4.13 s (4.4×) |
| `gzip -9` of numbers | 3.85 s | 7.37 s (1.9×) | 4.73 s (1.2×) |
| a loop in `awk`, with x87 numbers | 6.15 s | 15.5 s (2.5×) | 15.4 s (2.5×) |
| `sort` and `md5sum` | 4.78 s | 14.6 s (3.1×) | 12.5 s (2.6×) |
| 1000 programs, one after another | 1.95 s | 7.38 s (3.8×) | 22.8 s (11.7×) |
| four times `gzip -9` at once | 7.63 s | 14.6 s (1.9×) | 4.18 s (0.5×) |

QEMU is faster only where four programs run at once. This was measured before machines of sphyrna without KVM could have more than one processor.

The same programs with a 32-bit kernel too, that of Alpine (Linux 7.3), one processor each:

| | sphyrna | QEMU | |
|---|---|---|---|
| `sha256sum` | 0.99 s | 4.28 s | 4.3× |
| `gzip -9` of numbers | 5.33 s | 10.18 s | 1.9× |
| a loop in `awk`, with x87 numbers | 7.49 s | 17.58 s | 2.3× |
| `sort` and `md5sum` | 5.95 s | 17.79 s | 3.0× |
| 1000 programs, one after another | 3.20 s | 10.10 s | 3.2× |
| four times `gzip -9` at once | 11.99 s | 21.13 s | 1.8× |

Both tables are from before x87 was translated, so `awk` is faster now.

### An arm64 machine on x86-64

Ubuntu 24.04 for arm64 (minimal cloud image, kernel 6.8), one processor, one engine after the other. QEMU with TCG
had the same kernel and disk image, `-M virt,gic-version=3,dtb-randomness=off -cpu cortex-a76`. (With a random address for the kernel
Linux keeps its page tables from programs, which slows system calls down. sphyrna gives no such number, so QEMU does not either.)
The machine has nothing but a shell. The best of five runs, on the fast cores of the processor only:

- **Measured with:** the laptop, Linux 7.0.0-56-generic, QEMU 8.2.2 (TCG; its KVM cannot run arm64 on x86-64)
- **Again:** `tests/bench/shell_host_x86-64.sh`

| | sphyrna | QEMU | sphyrna is faster |
|---|---|---|---|
| Python, 3 million rounds of a loop | 0.58 s | 3.70 s | 6.4× |
| `sha256sum` of 60 MB | 0.08 s | 0.40 s | 5× |
| `gzip` of the Python binary | 0.35 s | 0.89 s | 2.5× |
| `/bin/true` 300 times | 0.24 s | 4.68 s | 20× |
| `find /usr`, first and second time | 0.13, 0.04 s | 0.81, 0.29 s | 6×, 7× |
| `awk`, 2 million `sin` and `sqrt` | 0.20 s | 1.53 s | 7.7× |
| OpenSSL AES-128-GCM, blocks of 16 KiB (more is better) | 2,518 MB/s | 240 MB/s | 10× |

SHA-256 and AES use the instructions that both processors have for them. Earlier tables here had higher factors for some rows, up to 26×. They gave the
middle of three runs, and a service of that computer (`auto-cpufreq`) turns turbo off and on, which had slowed more runs of QEMU.

A boot to the login prompt took 13 to 18 s, of which 2 s or more are for the copy of the disk image that `temporary` makes.
QEMU (as a cortex-a57) had not got there after 55 s.

#### Several processors

Ubuntu 26.04 with Python as its first program. Each job alone, and then eight of it at the same time, in seconds. The best of three, one machine after the other by turns:

- **Measured with:** the laptop, Linux 7.0.0-56-generic, sphyrna 0.6.0, QEMU 8.2.2 (TCG, `thread=multi` for more than one). The laptop has six fast processors with two threads each, eight
  slower ones and two slow ones. Which of them are used was left to Linux
- **Again:** `tests/bench/jobs.py arm64 CPUS [qemu]`. For QEMU `KERNEL` has to be an unpacked `Image`; here both had that

| eight at once | sphyrna, 1 processor | 4 | 8 | QEMU, 1 processor | 4 | 8 |
|---|---|---|---|---|---|---|
| a loop in Python | 0.69 | 0.24 | 0.28 | 7.53 | 1.60 | 1.16 |
| `sha256sum` of 30 MB | 0.49 | 0.15 | 0.16 | 2.88 | 0.82 | 0.73 |
| 60 processes, one after another | 0.25 | 0.10 | 0.11 | 13.1 | 3.05 | 2.50 |
| 30 MB through two pipes | 0.10 | 0.04 | 0.05 | 2.33 | 0.84 | 0.88 |
| the start of Python, twice | 0.38 | 0.12 | 0.19 | 3.80 | 1.03 | 0.95 |
| **one alone:** a loop in Python | 0.09 | 0.10 | 0.19 | 0.66 | 0.63 | 0.67 |
| `sha256sum` of 30 MB | 0.06 | 0.09 | 0.11 | 0.34 | 0.35 | 0.36 |
| 60 processes, one after another | 0.03 | 0.04 | 0.05 | 1.10 | 1.22 | 1.27 |
| the start of Python, twice | 0.04 | 0.10 | 0.10 | 0.40 | 0.40 | 0.45 |
| all of it, from start to off | 7.0 | 5.1 | 7.8 | 48.3 | 27.4 | 23.4 |

- With four processors eight jobs are done 2.5 to 3.3 times as fast as with one.
- Eight are no better than four for jobs as short as these. Each processor translates a program for itself, and not all processors of the laptop are fast. Which of the two matters more was not
  measured. A long job gains more: see the next table.
- This laptop turns turbo off and on, so the same loop takes 0.08 or 0.19 s, with one processor too.

The same in WSL 2, whose KVM runs inside of Hyper-V and shows no PCID there ([what sphyrna does then](#how-arm64-machines-work-on-x86-64)). The middle one of three runs:

- **Measured with:** the PC, a Ryzen 9 7940HX with Windows 11, Linux 6.6.87.1-microsoft-standard-WSL2, sphyrna shortly before 0.8.0, QEMU 10.2.1 (TCG, `thread=multi` for more than one)
- **Again:** as above

| eight at once | sphyrna, 1 processor | 4 | QEMU, 1 processor | 4 | sphyrna is faster with 1 | with 4 |
|---|---|---|---|---|---|---|
| a loop in Python | 0.91 | 0.32 | 5.43 | 2.52 | 6.0× | 7.9× |
| `sha256sum` of 30 MB | 0.49 | 0.18 | 3.19 | 1.44 | 6.5× | 8.0× |
| 60 processes, one after another | 0.34 | 0.15 | 2.71 | 2.78 | 8.0× | 19× |
| 30 MB through two pipes | 0.16 | 0.07 | 1.07 | 1.39 | 6.7× | 20× |
| the start of Python, twice | 0.49 | 0.19 | 2.70 | 1.70 | 5.5× | 8.9× |
| **one alone:** a loop in Python | 0.11 | 0.22 | 0.63 | 0.73 | 5.7× | 3.3× |
| 60 processes, one after another | 0.04 | 0.06 | 0.33 | 0.66 | 8× | 11× |
| all of it, from start to off | 7.3 | 6.5 | 24.8 | 25.5 | 3.4× | 3.9× |

#### A whole image

Ubuntu 26.04's minimal image for arm64 as it is downloaded, with its own boot loader and kernel. sphyrna and QEMU took turns. The middle one of three runs, and in brackets the fastest and
the slowest, in seconds:

- **Measured with:** the PC, a Ryzen 9 7940HX with Windows 11, in WSL 2 (Linux 6.6.87.1-microsoft-standard-WSL2), sphyrna shortly before 0.8.0, QEMU 10.2.1 (TCG, `thread=multi`, cortex-a76, AAVMF);
  Linux 7.0.0-48-generic in the machine, with four processors and 2 GiB
- **Again:** `CPUS=4 tests/bench/images.py arm64 sphyrna qemu`

| | sphyrna | QEMU | sphyrna is faster |
|---|---|---|---|
| until Linux starts: firmware and boot loader | 1.57 (1.48–1.71) | 13.84 (13.27–13.88) | 8.8× |
| until somebody could log in | 11.39 (10.06–14.89) | 54.67 (51.56–55.08) | 4.8× |
| until its first boot has set up the system | 14.57 (14.07–21.88) | 66.27 (62.85–66.75) | 4.5× |
| Python, 5 million rounds of a loop | 0.94 (0.92–1.39) | 4.67 (4.64–4.93) | 5.0× |
| four such loops at once, 2 million rounds each | 0.47 (0.47–0.66) | 3.31 (2.82–3.58) | 7.0× |
| `sha256sum` of 300 MB | 0.71 (0.66–0.85) | 3.90 (3.86–4.31) | 5.5× |
| `gzip` of 30 MB | 1.04 (1.01–1.08) | 2.72 (2.68–2.82) | 2.6× |
| `/bin/true` 1000 times | 1.69 (1.68–1.86) | 13.24 (13.19–13.75) | 7.8× |
| read 512 MB of the disk | 2.62 (0.54–4.15) | 0.80 (0.76–2.94) | not clear |

- The first runs came soon after the computer had started, and the disk was slow in both then. In three more runs of sphyrna alone it took 0.66 s (0.60–1.27), and the rest was as in the table.
- Before these runs QEMU stopped once in its firmware and did nothing for more than three minutes. That run is not in the table.
- Up to 0.7.0 the boot loader was interpreted, and it took 19 s until Linux started. `gzip` took 5.0 s, as `uqsub` was interpreted.

### A kernel built in an arm64 container on x86-64

The same Ubuntu 24.04 container for arm64 builds Linux 6.18.71 with its own GCC, packs 60 MB of the sources with 7-Zip, and the new kernel boots
until its first program runs. The configuration is `tinyconfig` and a console, with even less. One run each, one engine after the other, on the
fast cores only. The boot is the middle one of five.

- **Measured with:** the laptop, Linux 7.0.0-56-generic, Docker 29.1.3, QEMU 8.2.2; GCC 13.3.0 in all containers
- **Again:** `tests/bench/kernel_build_host_x86-64.sh`, or with the names of some cases, such as `sphyrna qemu-system`. All of them take two hours and a half

| case | where the container runs | processors | build | 7-Zip | boot | clock |
|---|---|---|---|---|---|---|
| `sphyrna` | Docker in a machine of sphyrna, with KVM | 1 | 518 s | 30.9 s | 0.12 s | 3.6 GHz |
| `sphyrna-smp` | the same | 8 | 124 s | 25.3 s | 0.22 s | 3.5 GHz |
| `qemu-system` | the same disk in a machine of QEMU, without KVM | 1 | 2,875 s | 64.7 s | 0.22 s | 3.6 GHz |
| `qemu-system-smp` | the same | 8 | 760 s | 104.3 s | 0.30 s | 3.5 GHz |
| `qemu-system-kvm` | the same with KVM | | `invalid accelerator kvm` | | | |
| `qemu-user` | the computer's Docker with `binfmt_misc` and QEMU | 1 | 2,131 s | 217.3 s | cannot | 3.8 GHz |
| `qemu-user-smp` | the same | 8 | 486 s | 210.3 s | cannot | 3.5 GHz |
| `cross` | no emulator: an x86-64 container with a cross compiler and an x86-64 7-Zip | 1 | 209 s | 19.8 s | | 3.7 GHz |

- With one processor each, sphyrna builds 5.5 times as fast as QEMU's machine and 4.1 times as fast as QEMU for single programs. It needs 2.5 times as long as
  the cross compiler, which is another program and so only a hint at what translation costs.
- With eight processors each, sphyrna builds 6.1 times as fast as QEMU's machine and 3.9 times as fast as QEMU for single programs. The row with eight processors of sphyrna was
  measured a day after the others, with a newer version of it, and nothing else was measured again.
- sphyrna with eight processors builds 4.2 times as fast as with one. 7-Zip gains little from more processors for so small a file.
- All arm64 compilers made the same kernel, to the last bit (`ba9b321416a16349`). That of the cross compiler differs.
- The clock is the average of the fastest processor in each second of the build. QEMU for single programs is the one that the
  computer's `binfmt_misc` has, here also 8.2.2.

### A kernel built in an x86-64 machine on arm64

The opposite of the last table, and without KVM: `sphyrna boot` translates a whole x86-64 machine. In it GCC builds `kernel/sched/` of Linux for x86-64,
five large files, and 7-Zip packs 12 MB of sources with one thread for each processor. Sources are on a disk, and what is built goes to memory.
All is timed by the clock of the phone, on its fastest processor; a machine with four processors has the four fastest.

- **Measured with:** the phone, Linux 7.3.10, QEMU 10.2.1 (TCG, `-cpu Haswell`); Linux 7.0 and GCC 15.2.0 of Ubuntu 26.04 in the machine and in the containers
- **Again:** `tests/bench/kernel_build_host_arm64.sh`, or with the names of some cases. `PART=all` builds the whole kernel

| case | what runs | processors | build | 7-Zip |
|---|---|---|---|---|
| `sphyrna` | a machine of sphyrna | 1 | 49.0, 48.4, 48.8 s | 17.7, 17.3, 17.5 s |
| `sphyrna-smp` | the same | 4 | 28.4, 27.6 s | 9.3, 9.1 s |
| | the same, with the four slow processors too, before the last change for several processors | 8 | 41.8 s | 9.3 s |
| `qemu-system` | the same disk in a machine of QEMU | 1 | 177.9 s | 58.4 s |
| `qemu-system-smp` | the same | 4 | 96.9 s | 35.8 s |
| | the same, with the four slow processors too | 8 | 141.5 s | 34.4 s |
| `cross` | no emulator: an arm64 container with a cross compiler for x86-64 | 1 | 6.5, 6.5, 6.5 s | 5.0 s |
| `cross-smp` | the same | 8 | 4.2 s | 3.4 s |
| `native` | no emulator: the same container with its own compiler, for an arm64 kernel | 1 | 6.6, 6.5 s | 5.1, 5.0 s |
| `native-smp` | the same | 8 | 4.1 s | 3.5 s |

- With one processor each, sphyrna builds 3.6 times as fast as QEMU and packs 3.3 times as fast. With four it builds 3.5 times as fast, and packs 3.9 times as fast.
  On the day of the runs with four, one processor of sphyrna needed 50.6 and 49.7 s, and 17.7 and 18.8 s for 7-Zip.
- Five files, one of them larger than the others, do not get more out of four processors: the cross compiler becomes 1.55 times as fast with eight, sphyrna 1.8 times with four.
- `make prepare` before that, which is not in the table, starts thousands of small programs one after another. Before that change it took 149 s with one processor, 141 s with four, and 218 s with eight, as the slow ones get
  their part of them. So `sphyrna docker` leaves those out.
- 0.4.0 is as fast as 0.3.1, which the table is from: 49.8 and 49.3 s against 48.3 and 49.4 s, one after the other on the same day.
- All compilers for x86-64 made the same objects, to the last bit (`14b6252f3c340157`).
- It needs 7.5 times as long as the cross compiler. That is much more than in the small loops above, and than the 2.5 times of arm64 on x86-64.
  Two things make that up. One file (`kernel/sched/fair.c`) compiled by GCC alone took 1.38 s natively, 4.35 s by sphyrna without a machine (`app`),
  and 19.2 s by QEMU for single programs. So translation costs 3.2 times here: GCC is a large program that runs little of its code often, and for that
  file 2.1 million instructions were translated. The machine costs the rest, about 2.4 times more, mostly for the check of each address
  in software: 65 % of the time was in translated code of programs, 11 % in that of the kernel and 20 % in sphyrna itself.

With `PART=all`, the whole kernel (`tinyconfig` with a console, ACPI and one program), one run each:

| case | build | boot |
|---|---|---|
| `sphyrna` | 2,260 s | 0.24 s |
| `qemu-system` | not measured | 1.09 s, with its BIOS |
| `cross` | 326 s | |
| `native`, a kernel for arm64 | 243 s | |

The boot is that of a kernel from the cross compiler, the middle one of five. The sums of whole kernels differ between `sphyrna` and `cross`, as the name of the
compiler is in the kernel.

### An arm64 machine on arm64

There the processor runs the guest's code itself, and the kernel does interrupts, timers and calls to the firmware. **No speed was measured**,
because no arm64 computer with KVM was at hand. That it works was tested on a computer that QEMU emulates (`virtualization=on`), with
Alpine Linux as host and guest: three processors, a disk, power off and reset, with GICv3 and with GICv2.

### An x86-64 machine on x86-64

There too the processor runs the guest's code itself. The same Python container (`python:3.13-alpine`) by the Docker
of the computer and by `sphyrna docker`, in turn, the best of five runs:

- **Measured with:** the laptop, Linux 7.0.0-56-generic, Docker 29.1.3 on both sides. No QEMU: it was not compared
- **Again:** `tests/bench/containers_host_x86-64.sh`

| | Docker of the computer | sphyrna docker |
|---|---|---|
| Python, 20 million rounds of a loop | 0.94 s | 0.96 s |
| SHA-256 of 190 MB | 0.08 s | 0.09 s |
| zlib, 60 MB | 0.15 s | 0.15 s |
| `docker run --rm alpine true` | 0.26 s | 0.25 s |

The machine itself starts in 3 to 4 s.

Interpreted (`--interp`), it is only for computers without `/dev/kvm`, and for tests: about 25 million instructions a second. The kernel of Ubuntu 26.04
takes 100 s, and starting a program from a compressed disk image can take minutes. `tests/machine/run.py` passes its first four checks that way and
then runs out of 25 minutes.

#### Compared with QEMU and VirtualBox

All three boot the same disk, Ubuntu 26.04's minimal image with its own boot loader, and the same jobs run in it then. They take turns, five times. The best of each, and in brackets the worst, in seconds:

- **Measured with:** the laptop, Linux 7.0.0-56-generic, sphyrna 0.6.0, QEMU 8.2.2 with KVM, VirtualBox 7.2.24; Linux 7.0.0-48-generic in the machine, with eight processors and 4 GiB. The desktop of the
  laptop was in use
- **Again:** `tests/bench/machines_host_x86-64.py`. On Linux 7.0 VirtualBox has to be 7.2.8 or later: the module of 7.0.16, which Ubuntu 24.04 has, cannot be built there

| | sphyrna | QEMU | VirtualBox | sphyrna is faster than QEMU | than VirtualBox |
|---|---|---|---|---|---|
| start of the program until Ubuntu has started its services | 3.09 (4.01) | 4.51 (5.49) | 6.44 (11.35) | 1.5× | 2.1× |
| get 1 GB from this computer | 0.74 (0.83) | 1.12 (2.64) | 2.64 (4.92) | 1.5× | 3.6× |
| read 1 GB of the disk, in this computer's cache | 0.14 (0.15) | 0.15 (0.32) | 0.77 (1.39) | not clear | 5.5× |
| `/bin/true` 2000 times | 0.74 (1.24) | 0.78 (1.72) | 0.92 (1.51) | not clear | not clear |
| Python, 20 million rounds of a loop | 1.03 (2.36) | 1.06 (1.19) | 1.09 (2.33) | not clear | not clear |
| 7-Zip, 300 MB, all processors | 2.58 (2.83) | 2.67 (4.73) | 2.70 (4.99) | not clear | not clear |
| build Linux 6.18.71, `tinyconfig`, in memory | 24.8 (28.8) | 25.6 (28.5) | 28.1 (30.3) | not clear | not clear |

- A factor is given where the slowest run of sphyrna was faster than the fastest of the other. Elsewhere the runs overlap, so they show no difference: the processor runs the guest's code itself in all three, and
  the laptop changes its clock.
- QEMU had OVMF as firmware, `-cpu host`, a disk and a network card of virtio, and the network that needs no root (`-nic user`). With a bridge, which needs root, its network can be faster. That was not measured.
- VirtualBox had EFI as firmware, VT-x with nested paging, a disk and a network card of virtio, and NAT.

#### Whole images, on Windows, in WSL and in QEMU

Ubuntu 26.04's minimal image as it is downloaded, with its own boot loader and kernel, on the same computer: by `sphyrna.exe` on Windows, where Hyper-V's hypervisor runs the
processors, and in WSL 2, whose KVM runs inside of Hyper-V. They took turns. The middle one of three runs, and in brackets the fastest and the slowest, in seconds:

- **Measured with:** the PC, a Ryzen 9 7940HX with Windows 11, Linux 6.6.87.1-microsoft-standard-WSL2, sphyrna shortly before 0.8.0, QEMU 10.2.1 with KVM and OVMF; Linux 7.0.0-48-generic in
  the machine, with 32 processors, as many as the computer has, and 2 GiB
- **Again:** `tests/bench/images.py x86-64 windows sphyrna qemu`

| | sphyrna, Windows | sphyrna, WSL | QEMU, WSL |
|---|---|---|---|
| until Linux starts: firmware and boot loader | 0.67 (0.64–0.71) | 0.48 (0.44–0.51) | 2.91 (2.84–2.93) |
| until somebody could log in | 4.03 (4.00–4.29) | 10.24 (10.06–11.17) | 11.26 (10.55–12.16) |
| until its first boot has set up the system | 7.07 (6.91–7.64) | 13.96 (13.79–14.97) | 14.82 (14.53–16.22) |
| Python, 5 million rounds of a loop | 0.28 (0.27–0.28) | 0.28 (0.27–0.29) | 0.28 (0.27–0.29) |
| 32 such loops at once, 2 million rounds each | 0.32 (0.31–0.56) | 0.68 (0.46–0.69) | 0.60 (0.35–0.73) |
| `sha256sum` of 300 MB | 0.21 (0.20–0.25) | 0.23 (0.22–0.24) | 0.23 (0.21–0.23) |
| `gzip` of 30 MB | 0.64 (0.64–0.65) | 0.66 (0.65–0.66) | 0.65 (0.65–0.67) |
| `/bin/true` 1000 times | 0.68 (0.67–0.74) | 0.91 (0.90–0.92) | 0.91 (0.91–0.92) |
| read 512 MB of the disk | 0.24 (0.23–0.27) | 0.96 (0.88–1.98) | 1.07 (0.75–1.47) |

- On Windows it is faster where the machine has to do with its devices and page tables, as there is one hypervisor and not two. Programs that only compute are as fast everywhere.
- The image was on a disk of Windows for `sphyrna.exe` and on WSL's own for the others, and was in the computer's cache.

#### Small jobs, on Windows and in WSL

A machine with a small program instead of a distribution, which times single things. sphyrna on Windows and sphyrna with WSL's KVM took turns, the middle one of five rounds:

- **Measured with:** the same PC and sphyrna as above
- **Again:** `tests/bench/small.py`

| | Windows, 1 processor | WSL, 1 processor | Windows, 4 processors | WSL, 4 processors |
|---|---|---|---|---|
| until the first program runs | 0.34 s | 0.37 s | 0.32 s | 0.47 s |
| one round of a loop | 0.84 µs | 0.81 µs | 0.85 µs | 0.80 µs |
| start a program | 0.30 ms | 0.41 ms | 0.40 ms | 0.58 ms |
| read 4 KiB of the disk | 32 µs | 97 µs | 44 µs | 104 µs |
| read the disk | 3645 MB/s | 2736 MB/s | 3228 MB/s | 1865 MB/s |
| write to it | 2153 MB/s | 1818 MB/s | 2088 MB/s | 1738 MB/s |
| network | 507 MB/s | 428 MB/s | 504 MB/s | 626 MB/s |

- The loop is 4 % slower on Windows. With a high priority for the program it was the same. The reason is not known.
- A machine that does nothing uses 0.10 % of one processor on Windows, and 168 MB.

### Network and containers

200 MB between a program in the guest and one on the same phone; QEMU with its user-mode network (TCG):

- **Measured with:** the phone, Linux 7.3.10. The version of QEMU was not written down for this table and the next; the others of these days had 10.2.1
- **Again:** in an x86-64 machine with `--net`, `curl` a file of 200 MB from a web server on the host, and send one there. There is no script for this table.

| | sphyrna | QEMU | |
|---|---|---|---|
| to the guest | 434 MB/s | 25 MB/s | 18× |
| from the guest | 473 MB/s | 13 MB/s | 36× |

The machine that `sphyrna docker` makes, the same disk in both, on cpu 7:

- **Measured with:** the same
- **Again:** `time sphyrna machine start`, then `time sphyrna docker run --rm alpine true` and so on. For QEMU, a machine of `qemu-system-x86_64` with the
  same `disk.raw` and `vmlinuz`, which are in the directory that `sphyrna machine status` names. There is no script for this table.

| | sphyrna | QEMU | |
|---|---|---|---|
| start until Docker answers | 19 s | 112–114 s | 5.9× |
| `docker run --rm alpine true`, first and second | 2.8, 1.6 s | 11–12, 9.0 s | 4×, 5.5× |
| `docker exec box true` | 0.25–0.33 s | 1.2–1.3 s | 4× |
| `docker run` of a Python loop | 4.7 s | 23.3 s | 5.0× |

The same with more processors, which Linux chose among all of the phone's. The default there is four. One start each, or two:

- **Measured with:** the phone, sphyrna 0.5.0. The build is `docker build` with four jobs at the same time, each `sha256sum` of 60 MB and a loop of the shell
- **Again:** `SPHYRNA_CPUS=4 sphyrna machine start` and so on. There is no script for this table

| processors | 1 | 2 | 4 |
|---|---|---|---|
| start until Docker answers | 17.9 s | 16.3 s | 15.9, 15.7 s |
| `docker run --rm alpine true`, first and later | 3.3, 2.0 s | 3.3, 1.8 s | 3.0, 1.6–2.0 s |
| eight of them at once | 12.8 s | 9.2 s | 6.8–8.1 s |
| a build with four jobs | 25.0 s | 16.8 s | 12.9, 12.6 s |

An idle machine takes 1 to 2 % of one processor, and about 1 GB of memory after some use.

## Tests

- **Random instruction sequences**, `sphyrna-fuzz`: translated and interpreted code agree, with and
  without `--ordered`. The interpreter was compared with QEMU for 699 kinds of instructions. The differences
  left are in cases where QEMU seems wrong: which of two NaNs an operation gives; `rcl` and `rcr` of 8 and 16 bits by
  as many places as change nothing; and `pcmpestri` and `pcmpestrm` with lengths of 64 bits, of which QEMU takes 32
  (these four are left out of the runs). That is from reading Intel's manual:
  **no real x86 processor was at hand**, which the design asks for.
- **32-bit instruction sequences**, `sphyrna-fuzz --narrow`: 709 kinds of instructions, run directly and by `tests/machine/narrow.py` as the only
  program of a machine, give the same as QEMU, translated and interpreted. Two more things are left out, which QEMU 10.2 seems to get
  wrong: `aam` with a number above 127, and the `rcl` and `rcr` above.
- **16-bit instruction sequences**, `sphyrna-fuzz --tiny`: 707 kinds in segments that the program makes for them. Here `movbe` and `crc32` are left
  out as well: QEMU takes their size from the prefix alone.
- **MMX**, `sphyrna-fuzz --mmx`: 87 kinds, in 32- and 64-bit programs, all like QEMU.
- **x87**, `sphyrna-fuzz --x87`: sequences with all ways of rounding, memory operands, pops and comparisons, in 32- and 64-bit programs and in a machine. All like
  QEMU, but for the sign of a NaN in rare cases of `fscale`. With less precision than 64 bits QEMU also rounds what is only loaded, so that is left out.
  `--doubles` has those with the same results in 64 bits, for `--x87 f64`. `tests/x86/x87.c` has known results, and the stack with faults and signals.
- **What is above single numbers** in XMM registers, `sphyrna-fuzz --scalar`: scalar SSE and AVX in few registers, with jumps between. All like QEMU. Two mistakes put into
  the translator on purpose were found by it.
- **The processor before 64 bits**, `tests/test386.sh`: a test suite for the 80386 that starts in real mode, like a BIOS, and goes through segments, privilege
  levels, gates, paging, task switches, code for the 8086, and arithmetic. All of its 44,926 lines of results are as expected.
- **32-bit programs**, `tests/x86/narrow.c`, with musl and with glibc: segments of a program's own with limits, far calls to 32- and 16-bit code, both forms of a
  signal's frame, threads. QEMU fails three of its checks: it does not look at limits, and gives other numbers for two faults.
- **Several processors**, `tests/processors.c`: threads count in the same place with all kinds of atomic instructions, run code that another thread changes, and lose pages
  that another thread takes away. As a program in all modes, and in machines for x86-64 and arm64 with four processors, on both kinds of computers.
- **Memory ordering**, `tests/litmus.c`: ten tests, 27 to 47 million rounds each, and no
  outcome that x86 forbids. In CI also in machines with four processors, for x86-64 and for arm64 on both kinds of computers, where the accesses ask for their order. The same source built for arm64 shows 8 of the 10 forbidden outcomes on this
  phone, so the test can find them. It never shows LB and IRIW, so for these two the test says little.
- **Signals, faults, self-modifying code**, `tests/x86/signals.c`: 20 checks, in all modes.
- **AVX state**, `tests/x86/avx.c`: upper halves of registers across faults, signals, system calls and threads,
  and `xsave`. Passes in all modes, and with QEMU.
- **Native libraries**: `tests/x86/native.c`, `gles.c` (the picture is the same to the bit) and `sdl.c`.
- **Programs**: bash, coreutils, perl, Python, sqlite3, openssl, 7-Zip, and GCC 15, which built these tests.

The files in `tests/x86` need an x86-64 compiler, and are not run by `cargo test`.

For arm64 guests:

- **Random instructions**, `sphyrna-fuzz-arm`: the same sequences run here and in QEMU, and registers, flags, memory and the
  exceptions are compared. More than 200,000 sequences of integer, memory, atomic, floating-point and SIMD
  instructions were compared; what differed was looked into and repaired. One sequence differs only in the company of others, also when it is interpreted: it
  reads memory outside of what a sequence is given.
- **Ubuntu 24.04** boots, all units start, and hashes, AES and sums of `sin` and `sqrt` are the same as on the host.
- **The engine's own memory**, `tests/boot/window.py`: run inside of the guest, it checks that programs cannot change it, nor
  through it the code of others.
- **Large pages**, `tests/boot/pages.py`: run inside of the guest, it checks that all of such a page is forgotten when it goes.

## Modules

`tests/modules.sh` looks at the functions in the built programs: each has its own engine and no other. `packaging/build.sh` runs it on what it packs, in CI for both
kinds of computer. It found a program with a foreign engine when it was given one.

## A whole machine, tested in CI

`tests/machine/run.py x86-64` or `arm64` boots Ubuntu 26.04 with the installed program, and works without root. A small
program is the first one of the machine; the script talks to it from outside. Together they check that a signal ends loops of
every form (some of them kept interrupts out in 0.1.0), a 32-bit program with its system calls, segments, signals and jumps to
64-bit code, the time of day, sleeping, eight threads with programs and pipes, a
disk and a file system with `e2fsck`, six downloads of 24 MB and four uploads of 12 MB at a time, a connection into the
machine, what the disk's file has afterwards, and the power off. CI does this for x86-64 machines on arm64 and on
x86-64, and for arm64 machines on x86-64, before anything is released, next to `sphyrna docker` with two containers on both kinds of
computers and the packages in four distributions.

`tests/machine/image.py` boots images as they are, through a terminal: Ubuntu's small CD for x86-64 up to its menu, and on x86-64 computers also the
whole CD that this gets and starts, and Alpine's CDs for both up to a page from the network. Alpine's CD for 32-bit x86 (Linux 7.3) does the same,
with its kernel started by `--kernel`. By hand, without KVM: Linux 6.1 of Debian 12 for i686, with PAE and without.

On Windows CI boots the small machine of `tests/bench/small.py` with one, four and all processors, on Windows Server with Hyper-V's hypervisor. `run.py` and `image.py` passed by hand on
Windows 11, with one and with four processors.

## Packages

`packaging/build.sh` needs nothing but Docker: compilers and tools are in `packaging/Dockerfile`. It builds all five for the computer's own architecture: `.deb`, `.rpm` and Arch Linux with a program for glibc 2.28 and later,
Alpine and `.tar.gz` with a static one. `packaging/test.sh` installs them in containers of Debian 11 and stable, Ubuntu 22.04 and newest,
AlmaLinux 8 and 10, Fedora, openSUSE, Arch Linux, Alpine and BusyBox, and uses each: for an x86-64 program on arm64, for a small arm64 machine on
x86-64. CI does both for each commit. Arch Linux has no official image for arm64, so that package is built but not tested.

`packaging/windows/build.sh` makes the installer and the `.zip` for Windows, on Linux, and tries the installer with Wine. `packaging/windows/test.sh` installs it on a real Windows in CI, uses it and
uninstalls it, and looks whether the feature of Windows is switched on and off again. The icon of both is `packaging/windows/sphyrna.ico`, made from
`gui/assets/logo.svg`; `crates/sphyrna/build.rs` puts it into `sphyrna.exe`.

The [website](https://andpushkin.github.io/sphyrna/) is `site/index.html`. The workflow *Page* publishes it, together with an apt and an
rpm repository of the newest release's packages (`packaging/deb/repo.sh`, `packaging/rpm/repo.sh`), after it has installed from both
(`packaging/test-repos.sh`). They are signed with the key in the secret `REPO_SIGNING_KEY`. Three things are needed once:

1. *Settings, Pages, Source*: "GitHub Actions".
2. *Settings, Environments, github-pages, Deployment branches*: only `main`. So no other branch can get the key. GitHub may have set this already, but not
   if the environment was made by a workflow.
3. The key, as a secret of that environment. It is the one that also signs the repositories of squeezefs,
   `7202E4845569822FECCC4B54CE175EC4ECD22FF4`, and it must stay the same:

```sh
gpg --batch --armor --export-secret-keys 7202E4845569822FECCC4B54CE175EC4ECD22FF4 |
    gh secret set REPO_SIGNING_KEY --env github-pages -R andpushkin/sphyrna
```

## Unit tests

There are 256 tests for arm64, x86-64 and Windows together. No computer runs all of them with `cargo test --workspace`:

| Crate | Tests | What they compare with | Where they run |
|---|---|---|---|
| `sphyrna-arm` | 35 | the manual, FIPS 180 and 197, small programs | everywhere |
| `sphyrna-machine` | 77 | drivers written for the tests, Linux's idea of the tables, UEFI's specification | everywhere |
| `sphyrna-kvm` | 18 | another decoder of x86-64, the interpreter for arm64, a small x86-64 guest | x86-64, with `/dev/kvm` |
| `sphyrna-x86` | 41 | the manual, FIPS 197, small programs | everywhere |
| `sphyrna-jit` | 12 | a real x86-64 processor, the interpreter for arm64, kernels of a few instructions | arm64 |
| `sphyrna-thunk`, `sphyrna-linux` | 6, 8 | the tables and structures of x86-64 | arm64 |
| `sphyrna-a64` | 3 | an assembler, the definition of logical immediates | everywhere; the assembler on arm64 only |
| `sphyrna-mem`, `sphyrna` | 9, 9 | | everywhere; one of `sphyrna` on arm64 |
| `sphyrna-host`, `sphyrna-bridge` | 28, 3 | | everywhere; `sphyrna-bridge` on Linux only, one of `sphyrna-host` on Windows only |
| `sphyrna-whpx` | 7 | small x86-64 guests | Windows, with its hypervisor |

CI runs them on Ubuntu 26.04 for both architectures: `tests/docker.sh` is a container of it, and the computer that runs the container has it too, so its kernel is that of 26.04.
For Windows they are built on Linux and run on Windows, by `dev/windows-test.sh`: 160 of them, in CI on Windows Server.

QEMU's user mode runs the tests for arm64 on x86-64, but not those of `sphyrna-jit`: they need `process_vm_readv`, which it does
not have. Ubuntu for arm64 under `sphyrna boot` runs those as well.

## Proofs

`proofs/verify.sh` checks proofs with [Anneal](https://github.com/google/anneal) 0.2.0-alpha.19, which reads what the compiler made of
a Rust function and lets Lean check a proof about it. For each of these 43 functions it is proven that it returns, does nothing
undefined, and gives the result that `Spec.lean` describes in the arithmetic of natural numbers. That holds for all arguments
that `Spec.lean` allows, which are all that the function is called with; that nobody calls it with others is not proven.

| Proof | Functions | What they are for |
|---|---|---|
| `bounds` | `fits` | whether an access is inside of the RAM of a machine |
| `arm` | `bits`, `bit`, `signed`, `flags`, `nzcv`, `cond_holds`, `logic_flags`, `shift`, `extend`, `el`, `word`, `key` | fields of instructions, flags and conditions, shifted and extended operands |
| `a64` | `fits12`, `fits_mem` | which constants fit in an instruction |
| `kvm` | `register`, `control`, `index`, `slot`, `page_slot`, `each`, `halves`, `words`, `quads`, `is_branch`, `is_direct`, `ends`, `reads_flags`, `is_high`, `bias` | page tables, places in caches, constants for vectors, kinds of instructions, where the guest's addresses go |
| `linux` | `up`, `bit`, `open_flags` | pages, sets of signals, the flags of `open` on both architectures |
| `machine` | `number` | the numbers of processors, as their registers have them |
| `x86` | `mask`, `sext`, `element`, `times2`, `tlb_slot`, `lut_slot`, `canonical`, `base_of`, `limit_of` | operands, a step of AES, addresses and segments |

For arm64 machines on x86-64, `kvm` proves more about the numbers that are added to the guest's addresses (`places` in its `Spec.lean`): with the one for its
end, each address but the first 2 MiB of the kernel's gets a place that x86-64 has; two addresses never get the same one; no number does for both ends; and a
kernel at low addresses stops at each use of a high one. So what moves itself from low to high addresses is interpreted.

The functions are in `src/bounds.rs` of `sphyrna-mem` and in `src/numbers.rs` of the other crates. `Ram::host` asks `fits` before it makes a
pointer to RAM of a machine. That it asks, and that the mapping is as big as it says, is not proven.

Nothing else in sphyrna is proven. This version of Anneal, which calls itself experimental, takes functions of whole numbers,
`bool` and `char` only. It refuses tuples, `Option`, structures, floating point, pointers, closures, division, and calls, those into
`core` too; and the proofs here cannot deal with loops. So the arithmetic with flags, products and quotients, CRC, floating
point, AES and all that touches memory have unit tests instead.

To prove one more function:

1. Put it in `src/numbers.rs` of its crate, which uses nothing else of the crate.
2. Add its name to `roots` in `proofs/NAME/request.json`, and what it should do to `Spec.lean`.
3. Run `proofs/ways.py NAME`. It writes `Ways.lean`: every way through each function and its result. Lean checks these, so the proof does
   not depend on the script.
4. Say in `Proof.lean` why these results are what `Spec.lean` wants, and run `proofs/docker.sh`.

After a change of a function, steps 3 and 4 are needed again, also when both forms are right.

## How arm64 machines work on arm64 without KVM

With KVM the processor runs them itself. Without it, `sphyrna-jit`'s module `arm` translates, and all of that is in one ordinary process.

- The guest's registers, its stack pointer, its flags and its vector registers are in the host's registers of the same name. Only x15 to x18 are in memory,
  because the translator needs four for itself. Most instructions are copied as they are, others with another register instead of one of these four.
- Each access looks its address up in a table of 512 pages for programs and of 1024 for the kernel, six to eight instructions. What is not there is taken from
  larger tables by a short piece of code, and if they do not have it either, from the guest's page tables. The larger tables keep the pages of other
  address spaces, so that a program finds its own again when its turn comes.
- `ldxr` remembers what it read, and `stxr` is a compare-and-swap with that. A value that changed and changed back in between is not noticed.
- Code of programs is known by its physical address and works wherever it is mapped. Code of the kernel is known by its virtual address, which is in it.
- The guest says itself when code changed (`ic ivau`), so its memory does not have to be protected from writing. Each such instruction stands for 4 KiB.
- The interpreter says which instructions there are. So the guest sees the same processor on all computers, also if this one could do more.
  An instruction that this computer does not have is interpreted after the first try.
- Accesses to devices, most system instructions, pairs of exclusive accesses, and accesses over the end of a page are interpreted.

## How arm64 machines work on x86-64

The translated code runs inside of a KVM machine, as in Captive. In ring 0 of that machine is sphyrna itself, at its ordinary addresses:
translator, interpreter and devices are ordinary Rust code, and system calls of theirs go through to the host. In ring 3 is the
translated code. It has page tables made from those of the guest, so an access of the guest is one instruction of the
host, and the processor does the translation of addresses. Each address space of the guest has page tables and a PCID of its own.
Each processor of the guest has such a KVM machine for itself ([why](MULTICORE.md#arm64-machines-on-x86-64)). Where there is no PCID, as in WSL on some
processors, the host forgets what it knows of addresses at each change, which costs time. `SPHYRNA_PCID=0` is for tests of that.

- The guest's addresses need all that x86-64 has. A fixed number in the base of `gs` moves them to where they fit.
  That is for Intel's processors. Those of AMD refuse many of the guest's addresses before they add the base, so there the number is a
  second register of each access, loaded just before it. `SPHYRNA_GS=0` chooses that way on Intel's processors too, for tests.
- Twelve registers and thirteen vector registers of the guest are in registers of the host all the time.
- Blocks are known by their physical address, so programs that share a library share its translation.
- A branch to another page jumps straight to the code for it, after a look at whether the page is still the same one. Returns and calls through
  registers look in a table by the guest's address. Both leave ring 3 only if they find nothing.
- What a block needs rarely, such as the way to the interpreter, is apart from the code that runs all the time.
- What the host cannot do in the same way is interpreted: accesses to devices, system instructions, new NaNs, invalid operations.

The engine needs some memory of its own at an address in ring 3, the *window*, and a program of the guest can reach it at
0x5500_0000_0000. It can only read there, but for the page with its own registers. Linux gives such an address only to a program that asks for it.

## How native calls work

`tools/thunks.py` lets the C++ compiler itself say what every function in a header takes. There are
about 6,400 functions in `crates/sphyrna-thunk/tables`. When the program opens such a library, it gets one made in memory,
whose functions are only marks; the translator puts the native call there. On x86-64 a function may
change most registers, so little has to be saved.

- **Pointers to functions** become small pieces of native code, and the other way round.
- **Pointers inside structures** need no description. The guest's memory is never executable on the host, so a
  native library that calls such a pointer faults at exactly that address, and `sphyrna` goes on there.
- **Threads of a native library** (SDL2's timers and sound) get a partner: a real thread of the
  guest that runs the callback, so its thread-local data is right.
- **libc and libm** stay the guest's own. Only `memcpy`, `strlen` and the like, and functions such as `sin`,
  are replaced. If the result is zero, tiny, infinite or no number, the guest's own code runs, which sets its `errno`.

## Newer instructions

The program finds a processor of level x86-64-v3, called a Haswell: up to AVX2, BMI1 and 2, FMA, F16C, AES and
PCLMULQDQ. `--cpu v1` or `v2` offers less. A 256-bit operation is two of 128 bits. The lower halves are always in
registers of the host; the upper halves are in memory between blocks and in v8 to v15 inside one. They are stored
at the end of a block, and only if the code that follows can read them. If an instruction faults before that,
the signal handler takes them from the registers.

A few rare instructions have no template and are interpreted, which is much slower: gathers, masked
moves, `pdep`, `pext`, `bextr`, the string comparisons of SSE4.2, `mpsadbw`, `phminposuw`, `aeskeygenassist`.

## Deliberately not like x86

- **Ordering starts with the second thread** or the first shared writable mapping. Before that nobody can see a difference.
- **`push`, `pop`, `call` and `ret` are never ordered.** A program that hands data to another
  thread only through these could break. None is known.
- **Native libraries order their own memory accesses as arm64 does.**
- **NaN**: sign and payload of a new NaN are arm64's in translated code.

## Known gaps

In `full` mode, and for x86-64 machines with KVM:

- At most 63 GiB of memory. A locked instruction at an address that is not aligned is not one step for the other processors. No graphics, no devices on PCI: a text screen, a keyboard, a serial port, disks, a network card, a shared directory and random numbers.
- The firmware is a small UEFI of sphyrna's own. It starts boot loaders from an EFI system partition, and Linux after them. It has no BIOS
  for old images, no Secure Boot and no services for a running system (`efi=noruntime`), and forgets its variables. Windows does not start.
- Only machines that start from an image have the screen and the keyboard, in a terminal, and only in text mode with 80 columns. The keyboard is a US one.
- A machine with a lot of memory needs as much on this computer once it has used it. Ubuntu's small CD fills 5 GiB with the CD of a server, twice 2 GB.
- x86-64 machines have no 8259 interrupt controller. A kernel whose ACPI does not work, such as a very small one without PCI, gets no interrupts of
  the serial port: its own messages appear, those of programs do not.
- With `--net` the network is IPv4 only, with TCP, UDP and ping to the router. The guest can reach other computers as this user can, but
  not this computer's loopback address. `--bridge` has none of these limits, but [others](NETWORK.md): not with wireless cards, and on a card
  the machine and this computer do not reach each other.
- Shared directories have no extended attributes, and giving a file to another user does nothing but says it did.
  A slow disk of the host makes the guest wait.

On Windows:

- Only `sphyrna boot`, and only x86-64 machines on x86-64. No arm64 machines, `sphyrna docker`, single programs, window, `--share`, `--bridge` or `--interp`, and `--forward` has ports only.
- Tried on Windows 11 with AMD, and in CI on Windows Server with AMD. A machine went on after the computer had slept, tried by hand on Windows 11. Not tried: Intel, and Windows 10.
- The programs are not signed.

Arm64 machines:

- At most 63 GiB of memory, and no screen: a serial port only. `hybrid` and snapshots do not exist.
- The first 2 MiB of the guest's memory are not told to it, and 512 GiB of a program's addresses from 0x5500_0000_0000 do not work as they should
  on x86-64: see above.
- The processor is an ARMv8.0 with LSE, CRC32, AES, PMULL, SHA-1, SHA-256, PAN and LDAPR. No SVE, half precision, or pointer authentication.
- On x86-64, flush-to-zero and default NaN are interpreted, which is slow. The flags for underflow and for denormal numbers can differ from those of arm64.
- The guest's kernel gets no random address, and no debug registers or performance counters.
- `native` gives the guest no SVE and no pointer authentication, even where the processor has them.
- Page sizes of 16 and 64 KiB in the guest are for `native` only.
- KVM keeps the guest's code in the machine, but on x86-64 sphyrna's own code is in ring 0 of the same machine and does the
  system calls. It is new and nobody has audited it. Do not run a hostile guest.

With `sphyrna docker`:

- `-p` for UDP, and `-p 127.0.0.1:…`, work inside of the machine only. Without an address, a port is open to this computer only anyway.
- `-v` with a path outside of the shared directory gives an empty directory of the machine.
- A container with `--network host` that may also read raw packets, which is Docker's default, could listen to
  the commands that go to Docker. Use that option only with images that you trust.
- The machine has your home directory. What breaks out of a container has it too, as with `docker` itself.
- Only raw disk images.
- No SMEP and SMAP, no nested virtualization, no performance counters.
- Without KVM the translator's correctness is what holds a hostile guest. Do not run one.
- Without KVM, all code of 16 bits or in segments with a base or a limit is interpreted.
- The firmware starts 64-bit boot loaders only. A 32-bit system needs `--kernel`, and mostly `--initrd`.

In both:

- No AVX-512, SHA or ADX.
- Code of 16 bits, or in segments with a base or a limit, is interpreted.
- 32-bit programs cannot use native libraries of the computer.
- No tier 1: loops are not optimised across blocks.
- The rounding modes and flush-to-zero of `MXCSR` are ignored in translated code, also by `roundps` and the like if they ask for the current mode.
- The cache for translated code is 128 MiB and never emptied; when full, the program ends.
- Code that overwrites instructions a few bytes ahead in the same block runs the old ones once. Code that is
  written through a second mapping of the same memory is not noticed.
- After a signal in the middle of a block the flags the handler sees can be old.
- `long double` in calls to native libraries, `clone3`, `ptrace`, `seccomp` and some rarer system calls.
- `longjmp` or `pthread_exit` out of a callback from a native library.
- Libraries that use Xlib or XCB from the inside (GTK, Qt) are untested, and `libxcb` is not native.
