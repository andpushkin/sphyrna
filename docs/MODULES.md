# Modules

sphyrna shall run guests of many architectures on computers of many architectures. One job needs one of them. So a job loads one, and
what the others need costs it nothing: no memory, no time at the start, and no errors of theirs.

## The rule

**One program has one engine.** An engine is what runs the guest's code:

| program | engine | for |
|---|---|---|
| `sphyrna` | native: KVM, or Linux itself for a program | guests of the computer's own architecture |
| `sphyrna-machine-x86_64` | translator and interpreter for x86 | x86-64 and 32-bit machines |
| `sphyrna-machine-aarch64` | translator and interpreter for arm64 | arm64 machines |
| `sphyrna-program-x86_64` | translator and interpreter for x86, Linux's system calls | single x86-64 and 32-bit programs, on arm64 |

`sphyrna-bridge` is no engine. It is apart because it has [rights](NETWORK.md#who-may-do-that) that nothing else here should have.

People start `sphyrna` only. It looks at the kernel, disk or program, which says what architecture it is for. If that is the computer's own, and there is KVM
for a machine, it goes on alone. Otherwise a module **takes the place** of it in the same process (`execve`). So the native engine is gone when an emulator begins,
and the other way round there never was one. Process number, terminal, open files and signals stay.

The name of a module is `sphyrna-KIND-ARCHITECTURE`, with the architecture as `uname -m` says it. `sphyrna` makes that name from what it read, and looks for the
file next to itself and in `../lib/sphyrna`. It has no list of modules, so a new one needs no change there, and one that is not installed is an error with its name:

    sphyrna: there is no sphyrna-program-riscv64, which a program for riscv64 needs on this computer

A module gets the arguments as they were given. There is no other interface between the two, and so nothing that has to stay compatible except the command line.

## Guest and host

Which host a module is for is decided when it is built, as for every program. So there are never pairs in a name or in memory: of N guests and M hosts, a computer
has N modules, and a job loads one.

The translator and the interpreter of a guest stay together. A translator needs the interpreter for rare instructions, and both have the same processor state.

## Linux and Windows as hosts

What the two do in different ways is in the crate `sphyrna-host`: memory, random numbers, the terminal, files of disks, and waiting for sockets. The devices and
boards in `sphyrna-machine` use it, and do not ask which system they are on. On Linux it is a thin layer over the calls that were there before.

`sphyrna-whpx` is the native engine on Windows: **Hyper-V's hypervisor** runs the processors, as KVM does on Linux. Programs reach it through the *Windows Hypervisor Platform*
(WHPX), a part of Windows that is also in the Home edition and needs no administrator once it is switched on. The manager, the services and the virtual switches of Hyper-V
are not used. The hypervisor does the local APICs and their timers; the I/O APIC and all devices are sphyrna's own.
[The design](superpowers/specs/2027-01-02-windows-host-design.md) has the rest. It is new, and not in a release yet. [How fast it is](STATUS.md#whole-images-on-windows-in-wsl-and-in-qemu).

## Why programs and not libraries

| | programs | libraries that are loaded (`dlopen`) |
|---|---|---|
| interface | the command line | functions; Rust has no stable form for them, so they would have to be those of C |
| `unsafe` | none | at each call between the two |
| the static packages (`.tar.gz`, Alpine) | work | cannot load any |
| speed | calls inside of an engine are ordinary and inlined | calls through pointers, also for each access to a device |
| start | 0.6 ms, once | less |
| on the disk | what several need, such as the devices, is in each: about 1 MB | once |

The memory of two machines of the same kind is shared by Linux, as for every program that runs twice.

## A new guest architecture

For riscv64, as an example:

1. A crate `sphyrna-riscv64` with the state of the processor and an **interpreter**. It works on all hosts at once, and is what translators are tested against.
2. The board in `sphyrna-machine`: interrupt controller, timer, how a kernel is loaded. Disks, network and the rest are there already. The firmware needs a `Guest`.
3. `crates/sphyrna/src/engine/riscv64.rs` with an `Engine`, and `src/bin/sphyrna-machine-riscv64.rs` with five lines.
4. How a kernel without a disk is recognised, in `boot.rs`. Programs and disks are known by the numbers in `launch.rs` and `uefi`.
5. A line in `packaging/build.sh`.
6. Later a **translator** for each host where speed matters. That is the large part: there is one for each pair, because what makes them fast is how well
   one processor fits on the other ([why](WHY_FASTER.md)).

Nothing of this changes an existing module. And a new **host** needs its native engine, and translators for the guests that it shall run fast.

## Packages

All modules for a host are in one package now: they are 2 MB each, and what is not used stays on the disk. When there are many, each can have a package of its own, such as
`sphyrna-riscv64`, without any change in the programs.

## Test

`tests/modules.sh` looks into the built programs, and fails if one has the engine of another.
