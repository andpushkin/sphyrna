# sphyrna on Windows: the first version

Status: approved on 2027-01-02, and built on the same day. This is the design as it was approved; *What was found out* has what the work showed since.
How fast it is, and what is missing, is in [STATUS.md](../../STATUS.md#whole-images-on-windows-in-wsl-and-in-qemu).

## What and why

sphyrna shall run on Windows itself, without WSL, and it shall be **fast** there. That is the wish behind all of this: where a choice
below is between less work and more speed for the guest, speed wins, if a measurement shows that there is a difference.

The first version is `sphyrna boot` for x86-64 Linux machines on x86-64 Windows:

```
PS C:\vm> sphyrna boot alpine-virt-3.25.1-x86_64.iso --net --cpus 4
PS C:\vm> sphyrna boot ubuntu.raw,temporary --net --forward 2222=22
PS C:\vm> sphyrna boot --kernel vmlinuz --disk ubuntu.raw --append "console=ttyS0 root=/dev/vda1"
```

It looks and behaves as on Linux: the same options, the same screen in the terminal, Ctrl-A x and Ctrl-A s, exit code 0 after a power off and 3
after a reset.

### In it

- Images with a boot loader for UEFI, and `--kernel` with `--initrd` and `--append`
- `--cpus` up to 64, `--memory`
- `--disk` with `ro` and `temporary`
- `--net`, and `--forward [ADDRESS:]PORT=GUESTPORT`
- The text screen, the keyboard and the serial port in Windows Terminal and the usual console, and pipes instead of a terminal

### Not in it, but later

In this order: `sphyrna docker`, the window program, then `--share`, `--bridge` and `--interp`, and arm64 machines last. Their translator runs code of its own in
ring 0 of a KVM machine, and that code makes Linux's system calls. It needs a design of its own.

Each of these says so and ends with code 127, for example `sphyrna: --share does not work on Windows yet`. Nothing is ignored silently.

### Not wanted

- **Slower or less safe on Linux.** The Linux version keeps its behaviour and its speed. All its tests pass after every step.
- **A program that needs an administrator.** Only switching on the Windows feature needs one, once.
- **A fallback that is slow without a word.** Without the hypervisor it is an error that says what to do.
- Windows as a guest, and Windows on arm64, are other projects.

## Approaches

| | What | For | Against |
|---|---|---|---|
| **A, chosen** | A Windows program that uses the Windows Hypervisor Platform (WHPX) | one hypervisor below the guest; needs no WSL | much work: memory, disks, network and terminal need a version for Windows |
| B | A small `sphyrna.exe` that gives everything to the Linux version in WSL2 | little work, arm64 machines early | a machine in a machine. [A report](https://forum.proxmox.com/threads/proxmox-nested-in-kvm-in-wsl2-on-windows-host-works-on-intel-cpus-uselessly-slow-on-amd-cpus.184744/) calls a similar setup "uselessly slow" on AMD. Needs WSL2 |
| C | Interpret, without a hypervisor | works everywhere | far too slow |

A was chosen because speed is the aim.

## What was measured

With a throwaway program on a Ryzen 9 7940HX, Windows 10.0.26300, one processor:

| | |
|---|---|
| 2·10⁹ turns of a loop, in a machine | 383 to 393 ms |
| the same on Windows itself | 384 ms |
| a write to a port that stops the guest, and going on after it | 2.5 µs |
| a write to a device's memory that stops it, and going on | 2.7 µs |

So computing is no problem, and the number of stops is what this design has to keep small.

**What was found out** later, in steps 1 and 7:

- *Doorbells* let a guest signal a device without a stop. In the test they never rang. A second test hung without any output, and only a restart of Windows ended its
  processes. The reason was not found, so nothing uses doorbells.
- Guests start in 64-bit mode. Other processors start as on a real computer, by messages between their APICs, which the hypervisor carries.
- An interrupt costs about 21 µs until the guest knows of it, and 6 µs of that are the call (on an EPYC in CI). So fewer of them is what counts: a queue that had work is
  watched for 50 µs.
- The clock: the first choice works. Linux finds Hyper-V's interface and learns the right frequency from it. Without that interface it is told 0 Hz.
- Answers for `cpuid` can be put into the hypervisor's list only for all processors at once. Leaves that differ between processors cost an exit.
- The first use of each page of memory is expensive. With 400 MiB prepared ahead, a small machine in CI booted in 0.60 instead of 1.59 s. So memory is now prepared when it
  is first used, 2 MiB at a time.
- A page of device registers that the guest may read (*Fewer stops*) made it slower, so it is not there.
- GitHub's Windows runners have the hypervisor, so CI boots machines there.

## Parts

```
sphyrna.exe boot
  ├─ sphyrna            command line; engine/native.rs picks KVM or WHPX when it is built
  ├─ sphyrna-whpx  NEW  processors: partition, exits, interrupts
  ├─ sphyrna-machine    devices, firmware, network: no calls to the system of their own any more
  ├─ sphyrna-mem        the guest's memory
  └─ sphyrna-host  NEW  everything that Linux and Windows do in different ways
```

### 1. `sphyrna-host`: what the two systems do differently

One crate with a small interface and two implementations, chosen by `cfg`. Without it, `cfg` would be spread over a dozen files.
The Linux half is today's code, moved and not rewritten.

| Part | Linux, as today | Windows |
|---|---|---|
| memory | `mmap` | `VirtualAlloc` |
| moving data between files and guest memory | `preadv`, `pwritev` | `ReadFile`, `WriteFile` at an offset |
| reading and writing files at a place | `read_exact_at` | `seek_read`, `seek_write` in a loop |
| holes in disks | `fallocate` | `FSCTL_SET_SPARSE`, `FSCTL_SET_ZERO_DATA` |
| temporary disks | `O_TMPFILE`, `FICLONE` | see *Disks* |
| random numbers | `/dev/urandom` | `BCryptGenRandom` |
| the terminal | `termios` | console modes, see *Terminal* |
| sockets and waiting for them | `epoll`, `SO_PEEK_OFF` | see *Network* |
| the name server | `/etc/resolv.conf` | `GetAdaptersAddresses` |

`share.rs`, `net/bridge.rs`, `docker`, `program` and everything for arm64 hosts are built on Linux only. `libc` and `rustix` become dependencies for Linux
only, and Windows gets `windows-sys`.

### 2. Memory

`Ram` keeps its rules: no references into the guest's memory, and every address checked in one file.

- The whole range is reserved with its gap below 4 GiB, and only the pieces that are RAM are committed.
- Windows counts committed memory at once, also if nothing has used it. If there is not enough, the error says how much was asked for and names `--memory`.
- Large pages need a right that users do not have by default, so the first version does without them. Step 7 measures what they would bring.

### 3. `sphyrna-whpx`: the processors

It has the same three functions as `sphyrna_kvm::pc::Vm`: `new(processors)`, `raise()` and `run(machine, start)`. So `engine/native.rs` stays nearly the same.

**Finding the hypervisor.** `WinHvPlatform.dll` is loaded while the program runs, and not linked: otherwise Windows refuses to start
the program where it is missing, with a message that helps nobody. Without the feature, people see:

```
sphyrna: Windows Hypervisor Platform is switched off. Switch it on as an administrator, and restart Windows:
    dism /online /enable-feature /featurename:HypervisorPlatform /all
```

**Interrupts.** The hypervisor has the APIC of each processor with its timer, as KVM does now. The I/O APIC is ours: `apic::Board` exists and is in use for
translated machines. `Carrier` gets a third kind, which takes the `Message` that the board makes and gives it to `WHvRequestInterrupt`. All our devices
signal by edges, so nobody has to be told about the end of an interrupt.

**Exits.** One thread for each processor, and the main thread takes in what other threads have done, as in `pc.rs`:

| Exit | What happens |
|---|---|
| port | the exit has the size, direction, port and `rax`; then `Machine::port_in` and `port_out` |
| memory of a device | WHPX gives the instruction's bytes but does not take it apart as KVM does. `iced-x86`, which is in the workspace, decodes the forms of `mov` that drivers use |
| anything else of these two, such as `rep outs` | Microsoft's `WinHvEmulation.dll`: slow, rare, and complete |
| `cpuid`, registers (MSR) | only those that we ask for, see below |
| a triple fault | a reset, as with KVM |
| a reason that we do not know | an error with its number and the address, and the machine ends |

The write that tells a virtio device about new requests is the most frequent exit. Its value does not matter to us, so it costs no question for the guest's registers.

**`cpuid`.** What the processors say about themselves follows the rules of `describe` in `pc.rs`, which moves to where both engines can use it. Each
program that starts asks `cpuid` many times, so answers go into the hypervisor's own list wherever it allows that, and an exit is only for those that it cannot hold.

**The clock.** Linux has to learn the frequency of the time stamp counter, since there is no old timer to measure it with. First choice: the hypervisor's own
interface for guests of Hyper-V, which Linux knows. Second: to answer as KVM does for its clock. Step 1 decides.

**The end.** Processors are cancelled, their threads joined and the partition deleted before the program ends. If a processor does not come back in two seconds,
the program says so and ends anyway.

### 4. Disks

- **Data goes straight** between the file and the guest's memory. Windows has no call for many pieces at once that fits here, so neighbouring pieces are joined
  first. If many are left, one read or write goes through a buffer of 1 MiB. From how many pieces on that is faster is measured.
- **`temporary`**: Linux makes a copy that shares its data, and most disks of Windows cannot do that. Instead of copying an image of many GB, changes go into a sparse
  file that Windows deletes at the end, and a map says which sectors are there. It starts at once. The firmware has to read through the same map, so
  `uefi::Disk` gets this type instead of a `File`.
- **Flush** is `FlushFileBuffers`. What the guest was told to be on the disk is there.

### 5. Network

NAT stays as it is: a router in the program, without rights and without a driver. Three things differ:

- **Waiting**: the crate `polling` instead of `epoll`. It reports once and is then asked again, which `Poll` hides.
- **Data that the guest has not confirmed yet** stays in Linux's socket, by `SO_PEEK_OFF`. Windows has no such thing. So each connection gets a buffer of its own,
  which costs one more copy. The interface for both is: receive at an offset, throw away from the front, send.
- **UDP**: Windows reports that a port is unreachable as an error of the *next* receive, and the loop in `heard` would stop there. This is switched off
  (`SIO_UDP_CONNRESET`).

`--forward` with a path for a Unix socket is an error for now.

### 6. Fewer stops

- Linux's virtio drivers already leave out signals while we work on a queue (`EVENT_INDEX`). That stays.
- New: when a queue had work, the main thread watches it for a short time before it asks to be told again. A busy disk or network then needs hardly any signals. It has a
  budget, as `Kick` has, so that an idle machine stays idle.
- The guest stops twice more for each interrupt, to ask for its reason and to confirm it. For one small request that is about 8 µs in all, if all stops cost what
  was measured. If step 7 finds that this matters, the page of the device is given to the guest for reading, so that the question costs nothing.

virtio on PCI would save these two stops as well. It is much more work, so it is not in the first version.

### 7. Terminal

- Input: no echo, no lines, keys as the sequences that terminals of Linux send (`ENABLE_VIRTUAL_TERMINAL_INPUT`). Rust's own `stdin` takes Ctrl-Z for the end and its
  `stdout` refuses bytes that are no whole UTF-8 characters, so both are read and written by Windows' calls.
- Output: `ENABLE_VIRTUAL_TERMINAL_PROCESSING`, and UTF-8.
- All settings are put back at the end, also after an error and when the window is closed.

## Building and packages

- Target `x86_64-pc-windows-gnu`, so that Linux, WSL and CI can all build it with `gcc-mingw-w64-x86-64`. Nobody needs Visual Studio.
- A release gets two files: an installer, `sphyrna-VERSION-windows-x86_64-setup.exe`, and `sphyrna-VERSION-windows-x86_64.zip` with `sphyrna.exe`, which needs no other files. winget can come later.
- The installer is made with **Inno Setup 7** (decided by Andrei on 2027-01-02), its 64-bit edition. It needs no administrator: it installs for this user, or for all if that is chosen.
  It puts `sphyrna` into the `PATH`, and the uninstaller takes out exactly that again. If the Windows Hypervisor Platform is missing, it offers to switch that on,
  which asks for an administrator and needs a restart. Images and disks of the user are never touched.
- What belongs to one kind of package is in a folder of its own: `packaging/{deb,rpm,windows}`. Every kind is made for arm64 and x86-64 (decided by Andrei on 2027-01-02).
- Neither is signed, so Windows may warn about them after a download. The README says that.

### arm64 Windows

Wanted, and not part of this first version. What was tried on 2027-01-02 with `cargo check --target aarch64-pc-windows-gnullvm`:

- Memory, disks, network, terminal, firmware, devices and both interpreters compile without a change.
- The translator (`sphyrna-jit`), which makes x86-64 machines fast on arm64, uses Linux's `mmap` and signals, and needs a version for Windows.
- arm64 machines at full speed need an engine with WHPX for arm64, as `sphyrna_kvm::native` is one with KVM.
- There is no arm64 Windows here to measure on. CI has runners for it; whether they offer the hypervisor is to be found out.

A package that only interprets would work but be slow, which is not what this is for, so there is none until the translator works there.

## Tests

- **Linux**: everything that exists, without changes, on both architectures, and `tests/modules.sh`.
- **Parts on Windows**: the unit tests of `sphyrna-host`, `sphyrna-mem` and `sphyrna-machine` run on a Windows runner of GitHub. They need no hypervisor.
  The map of temporary disks and the buffer of connections are ordinary code and are tested on Linux, too.
- **The engine**: `a_small_guest` from `pc.rs`, for WHPX. And each form of `mov` against what `WinHvEmulation.dll` makes of it.
- **Whole machines**: `tests/machine/run.py x86-64` learns to start `sphyrna.exe`. From WSL this works with `SPHYRNA=…/sphyrna.exe`, as WSL starts Windows programs. Images have to be on
  a disk of Windows.
- **In CI** the last two need WHPX on GitHub's runners. Whether it is there is not known; a small workflow finds out. If not, they run on a real computer before each release,
  and STATUS.md says so.
- Every test with a hypervisor has a time limit inside of the program, since an attempt has already left processes that Windows could not end.

## Fast enough?

WSL2 on the same computer is the comparison: it is Linux on the same hypervisor, made by Microsoft. Both get the same number of processors and as much memory, and the best of five runs counts.

| Job | Goal |
|---|---|
| Python loop, 7-Zip, a small Linux kernel | at most 5 % slower than WSL2 |
| start 2000 programs | at most 10 % slower |
| read 1 GB from the disk, get 1 GB by network | not slower |
| boot Ubuntu to its login | at most 5 s |
| a machine that does nothing | below 1 % of one processor |

These numbers are a proposal. WSL2 was not measured yet, so some may turn out too easy or too hard. Results go to STATUS.md, also where a goal is missed.

## Steps

Each ends with something that works and is checked before the next one begins.

1. **Can it be done?** A throwaway program, after a restart of Windows: start in 64-bit mode, several processors, interrupts and what they cost, the clock. One question for each run, with a time limit.
   If one of them has no answer, this design changes before anything is built on it.
2. **`sphyrna-host` on Linux.** Code is moved, nothing else. All tests pass, and the speed is that of before.
3. **Its Windows half**, with unit tests, and CI that builds and runs them.
4. **The engine.** A kernel with `--kernel` and an initrd says something on the serial port, first with one processor, then with several.
5. **Disks, firmware and terminal.** Alpine's CD boots to a login, and a cloud image of Ubuntu too.
6. **Network.** `run.py` passes.
7. **Speed.** The table above is measured, and what is too slow is improved.
8. **Package and documents**: the installer, the zip, README, STATUS.md, MODULES.md.

## Risks

| | What then |
|---|---|
| Step 1 finds no way to start processors or to set the clock | compare with how QEMU and crosvm use WHPX, which both do; then decide again |
| Interrupts cost much more than an exit | fewer of them: collect what devices have done, for some microseconds |
| Windows delays threads that wait, so that disks answer late | watch a little longer before sleeping, within the budget |
| An error in our use of WHPX leaves processes that cannot be ended | time limits, and an orderly end as described above |
| The split into `sphyrna-host` makes Linux slower | the graphs of the speed of every commit show it; step 2 is not done until they do not |

## Calls of mine to check

Nobody asked for these; they can all be changed:

- the goals in *Fast enough?*, and WSL2 as the comparison
- one crate for the differences, instead of `cfg` in each file
- the GNU target instead of Microsoft's, and a plain zip without a signature
- changes of `temporary` disks in a sparse file instead of a copy
- the order of what comes later, with `sphyrna docker` first
