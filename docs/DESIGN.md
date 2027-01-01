# Design

## 1. The idea

QEMU can run any system on any other, with any devices. box86 and box64 run x86
programs on arm at a speed that is often good enough for games. Neither can do
what the other does, for one reason: **where they change from one instruction
set (ISA) to the other**.

| | Changes the ISA at | Pays for | Cannot do |
|---|---|---|---|
| QEMU with TCG | the hardware | translated kernel, translated libraries, a software MMU | be fast |
| box86/box64 | the library call | the program's own code only | run a kernel, isolate, take snapshots |
| KVM | nowhere | almost nothing | run another ISA |

Call that place the *seam*. The further up it is, the less code is translated.
The lower it is, the more general the machine.

**sphyrna lets each machine choose the place.** One translator, one device model
and one configuration format serve all positions:

| Mode | Seam at | Guest | Needs KVM |
|---|---|---|---|
| `app` | library and system call | one x86 Linux program on the host's kernel | no |
| `hybrid` | library and system call, inside a VM | arm64 kernel, x86 programs | yes |
| `full` | hardware | any x86 system, unmodified; on x86-64 any arm64 system | no, but much faster with it; for arm64 systems yes |
| `native` | none | a system with the host's ISA | yes |

A user should not have to know this table. `sphyrna run` takes the highest position
that can run what it was given, and says which one it took.

### What the speed can be

This has to be said plainly: **`full` mode will not reach the speed of box86.** Most
of box86's advantage is the code it does not translate, and an unmodified x86
system has to be translated as a whole. The speed of box86 comes with `app` and
`hybrid`. In `full` mode the aim is to be clearly faster than QEMU.

box86 is also not at native speed everywhere. Its author's
[comparison](https://box86.org/2022/03/box86-box64-vs-qemu-vs-fex-vs-rosetta2/)
from 2022, on a Raspberry Pi 400, higher is better. These numbers are not ours: the versions of QEMU and Linux, and how to measure them again, are
to be looked for there:

| x86-64 | QEMU user | FEX | box64 | native | box64 / native |
|---|---|---|---|---|---|
| 7-Zip | 931 | 1486 | 3084 | 5787 | 53 % |
| dav1d, 1 thread | 11.24 | 27.28 | 49.72 | 185.57 | 27 % |
| glmark2 (work is in the GPU) | 4 | 164 | 178 | 181 | 98 % |

### What exists already

- **box64, FEX**: `app` mode.
- **[muvm](https://github.com/AsahiLinux/muvm) with FEX or box64, and Rosetta in
  Linux VMs**: `hybrid` mode. It is proven, so it is not a research risk here.
- **[Captive](https://www.usenix.org/system/files/atc19-spink.pdf)** (Edinburgh, 2019):
  `full` mode with the translated code running inside a KVM guest, so that the
  hardware MMU can be used. arm64 on x86-64: 2.21× the speed of QEMU for SPEC
  CPU2006 integer, 6.49× for floating point.
- **[Risotto](https://research-repository.st-andrews.ac.uk/handle/10023/26704)**
  (2023): proven mappings of x86 memory ordering to arm.

What a short search did not find is one system that covers all positions, a
snapshot that moves between KVM on x86 and translation on arm (section 7), and
native code inside an unmodified foreign system (section 6). Those are the new
parts. The first two are mostly engineering; the third is a risk.

## 2. Goals

| Mode | Goal | Compared with |
|---|---|---|
| `app`, work in the GPU or in native libraries | ≥ 95 % | native |
| `app`, integer code | ≥ 50 % | native |
| `hybrid` | ≥ 95 % | `app` |
| `full` with KVM | ≥ 2× | QEMU TCG, same guest |
| `full` without KVM | ≥ 1.3× | QEMU TCG, same guest |
| `native` | ≥ 98 % | QEMU with KVM |

These are goals. What has been built, and how fast it is, is in [STATUS.md](STATUS.md).

Correct by default: x86 memory ordering, precise exceptions and 80-bit x87. Each
shortcut is an option that names what it breaks.

**Not goals** for the first version: hosts other than arm64 Linux (x86-64 Linux for arm64 systems
only), guests other than x86-64, i386 and arm64, nested virtualization, AVX-512, old PC hardware
(floppy, ISA, Cirrus), and being cycle-accurate.

## 3. Parts

```
      app            hybrid              full               native
       │                │                  │                   │
┌──────┴──────┐  ┌──────┴───────────┐ ┌────┴─────────┐         │
│ syscalls,   │  │ arm64 guest      │ │ x86 platform │         │
│ thunks      │  │ kernel, runs     │ │ APIC, ACPI,  │         │
│             │  │ `app` inside     │ │ page tables  │         │
└──────┬──────┘  └──────┬───────────┘ └────┬─────────┘         │
       └────────┬───────┴──────────────────┤                   │
        ┌───────┴───────────────┐          │                   │
        │ translator            │          │                   │
        │ x86 → IR → arm64      │          │                   │
        └───────────────────────┘          │                   │
        ┌──────────────────────────────────┴───────────────────┴──┐
        │ machine: memory, virtio devices, snapshots, control API │
        └──────────────────────────────────────────────────────────┘
          host: KVM   |   helper module   |   plain user space
```

| Crate | Contents | `unsafe` |
|---|---|---|
| `sphyrna-x86` | guest state, instruction semantics as IR | no |
| `sphyrna-ir` | IR, optimizer, register allocation | no |
| `sphyrna-a64` | arm64 encoder | no |
| `sphyrna-jit` | code cache, block linking, entry and exit | yes |
| `sphyrna-mem` | guest memory, the views of section 5 | yes |
| `sphyrna-thunk` | calls into native libraries | yes |
| `sphyrna-arm` | arm64 guest state, and an interpreter: the reference, and for what is rare | little |
| `sphyrna-kvm` | machines with KVM: natively on a computer of their own kind, arm64 also translated on x86-64 | yes |
| `sphyrna-linux` | x86 Linux system calls on arm64 Linux | some |
| `sphyrna-stub` | `no_std` supervisor inside the VM for `full` mode | yes |
| `sphyrna-machine` | devices; the platform of each guest architecture, now `pc`; snapshots | little |
| `sphyrna` | command line, configuration, control API | no |

**Three programs.** Only what a job needs is loaded. `sphyrna` has the command line, containers, and the machines that KVM runs
alone. For others it starts `sphyrna-emulate`, which translates and interprets machines, or `sphyrna-program` for a single
program; each takes the place of `sphyrna` in the same process. They are found next to it, or in `../lib/sphyrna`. Programs and not
libraries that are loaded at run time, because Rust has no stable interface for those, they would need `unsafe`, and the static packages could not use them.

From elsewhere: [rust-vmm](https://github.com/rust-vmm) for KVM, guest memory and
virtio queues, `iced-x86` for decoding, and device back ends over vhost-user, so
that existing ones work and a device can run in its own process.

The translator is not built on Cranelift or LLVM. It must hold sixteen
guest registers in fixed host registers across all blocks, translate cold code in
microseconds and recover the guest state at any faulting instruction. Fitting a
general compiler to that is more work than a small one made for it.

## 4. The translator

**Registers.** The 16 general registers and 16 XMM registers of x86-64 live in fixed
arm64 registers all the time. arm64 has 31 and 32, so nothing is spilled between
blocks. This is one of the main reasons why box64 is faster than QEMU's TCG, which
goes through state in memory at block borders.

**Two tiers.**

- *Tier 0* translates one block at a time from templates, with flags removed when
  the same block overwrites them. All code starts here.
- *Tier 1* takes hot traces, across branches and loops, into the IR: flags
  computed only where they are read, `cmp` + `jcc` as one compare and branch,
  addresses combined, ordering decisions of section 5.

There is no interpreter in the product. A slow, simple one exists for tests, as the
reference that both tiers are compared with.

**Flags.** N, Z, C and V stay in the arm64 flags where possible. The carry after a
subtraction is inverted between the two, and the first target has no
`FEAT_FlagM` to flip it cheaply, so each block tracks which form it holds. PF and AF
are computed only when read, which is rare.

**Branches.** Direct branches are patched into direct jumps. `call`/`ret` use `BL`/`RET`
with a check, so that the host's return predictor works. Other indirect
branches have a one-entry inline cache, then a hash table.

**Exceptions and interrupts.** Each block keeps a side table from host address to
guest instruction and pending state. A fault looks the state up there, so the fast path
pays nothing. Interrupts are taken at block borders; every loop contains one.

**Changing code.** Pages with translated code are write-protected, and a write drops
their translations. A page that is written often, as by a JavaScript engine,
changes to blocks that compare their source bytes on entry.

**Code cache.** Written through one mapping and run through another, never writable
and executable at once. It is stored on disk under a hash of the guest code, the
translator version and the options, so that a second start is fast.

**x87** is computed with 80 bits, by translated code with whole numbers. `--x87 f64` uses the
hardware, as box86 does: about ten times faster and enough for most games, but not exact.

## 5. Memory

Three problems decide the speed of loads and stores. The numbers are from
[MEASUREMENTS.md](MEASUREMENTS.md).

### 5.1 Ordering

x86 promises other threads more about the order of accesses than arm64 does.

| Access | Translated to | Cost on Cortex-A77 |
|---|---|---|
| up to 8 bytes | `LDAPR` / `STLR` | 1.00× |
| 16 bytes | two halves of the above | 2.4× |
| unaligned | the instruction traps once, then its site is changed to fences | 7–10× |
| `lock` prefix | LSE atomics with acquire and release | not measured |

So ordering is **on by default**. box64's documentation gives "no special handling"
as the default of its `STRONGMEM` option. On this processor that saves nothing for
ordinary accesses, and wrong ordering shows up as rare crashes in threaded programs.

Hosts that can switch a thread to x86 ordering in hardware use that instead.
Hosts without `LRCPC` use fences.

An option `ordering = "relaxed-sse"` leaves 16-byte accesses unordered. It is unsafe
in principle and rarely in practice.

### 5.2 Translation of addresses

In `app` and `hybrid` mode the guest's addresses are the host's addresses, and
there is nothing to do.

In `full` mode the guest has its own page tables. QEMU looks each access up in a
software TLB, which costs about 0.5 ns on the phone, or 2.5× in a loop of only memory
accesses. The alternative is to let the host's MMU do it. A guest address `g`
is placed at `g & (2⁴⁸ − 1)`:

- **User code**: addresses are in the lower half already. No extra instruction.
- **Kernel code**: without KVM one `and`; with KVM none, because arm64 has a second
  page table for the upper half, just where x86 kernels live.
- **The monitor** lives in the 8 TiB that Linux keeps free for
  hypervisors at `ffff800000000000`. The host starts it elsewhere, in the way of the
  guest's kernel, so its first act is to move itself there with its stack. For guests
  without such a hole it looks for an unused range. If it finds none, it uses the
  software TLB.

How the page tables are filled depends on the host:

| Host | Filled by | Notes |
|---|---|---|
| A. KVM | `sphyrna-stub` at EL1, writing arm64 page tables directly | as in Captive; one ASID per guest address space and privilege |
| B. no KVM, helper module | a small kernel module that sets and clears many entries per call | not measured; to be tried before it is relied on |
| C. no KVM, no module | software TLB, and `mmap` for pages that stay | see below |

On host C a page filled on a fault costs 14 µs, which takes about 27,000 accesses to
earn back. Filled 16 at a time it is 0.4 µs. Therefore:

- everything starts with the software TLB;
- a guest address space gets a direct view once its user code has run for a while;
- the view is filled in groups of 16 pages, ahead of use, from the guest's page table;
- each virtual CPU keeps one view, and a process that runs briefly never gets it.

This is why the goal for `full` without KVM is only 1.3×.

### 5.3 Page size

Translated code in KVM chooses its own page size, so 4 KiB guests work on hosts with 16 or
64 KiB pages. `app` mode needs a 4 KiB host, and suggests `hybrid` on others.

## 6. Native code

### 6.1 Thunks (`app` and `hybrid`)

As in box86: when an x86 program loads `libGL.so.1`, `libvulkan`, `libSDL2`, `libc` or
another known library, it gets a stub whose functions call the host's own library.

box86 and box64 write these wrappers largely by hand. Here they are **generated** from the
C headers, plus a small file per library for what headers do not say: callbacks,
variadic functions, structures with a different layout, ownership. A function that
the generator cannot prove safe is not wrapped until someone describes it. An
unknown library is translated, never guessed at.

In `hybrid` mode the thunks call the arm64 libraries of the guest. Graphics leave the
VM through virtio-gpu: native context where the driver has it, Venus otherwise.

### 6.2 Islands (`full`)

An unmodified x86 system cannot call host libraries: they expect the host's kernel,
address space and threads. But a large part of the time in many programs goes to
small loops such as `memcpy`, AES, SHA and CRC. Those can be native.

The difficulty is that the guest kernel may interrupt at any point, and must then
see a valid x86 state to save, and perhaps continue on another CPU. x86 already has
instructions like that. `rep movsb` can be interrupted half way,
because its progress is in `rsi`, `rdi` and `rcx`. So the rule is:

> An island behaves like a `rep` instruction. Whenever it can be interrupted,
> its whole state is in guest registers and guest memory.

It works in steps of at most 4 KiB, and writes its progress back after each. A page fault
inside it is an ordinary guest page fault. The guest's kernel needs no change
and cannot tell. Anything that makes system calls, uses thread-local data or calls
back is excluded.

Islands are found in two ways:

1. A guest package with an x86 library whose functions contain a marker instruction.
   Explicit and safe. First version.
2. A hash of the function's bytes, for known builds of glibc or OpenSSL. No change in
   the guest, but a list to maintain. Later, if 1 shows that it is worth it.

## 7. Flexibility

**Devices.** virtio (block, net, fs, gpu, sound, input, vsock, balloon), NVMe, a serial
port, xHCI, TPM. Windows guests use the existing virtio drivers. Any device can run in
its own process through vhost-user, or as a WebAssembly component for quick custom ones.
VFIO passes real devices through where the host has an IOMMU and KVM.

**Configuration.** One TOML file, or the same as flags. Not QEMU's command line.

```toml
[machine]
mode   = "auto"          # app | hybrid | full | native
cpu    = "x86-64-v2"
cpus   = 4
memory = "4G"

[translator]
ordering = "strict"      # or "relaxed-sse"
x87      = "f80"         # or "f64"

[[disk]]
image = "debian.qcow2"

[[net]]
type = "user"
forward = ["2222:22"]
```

**Control.** A socket with a typed, versioned API: pause, add and remove devices, snapshot,
statistics. The command line uses the same API. A gdb server shows guest registers in
every mode.

**Snapshots across hosts.** The saved state is always the x86 state: registers,
memory, devices. Never translated code or host registers. A `full` machine can therefore
be saved on an x86 host under KVM and continued on an arm64 host by translation, and
back. That needs a CPU model that both sides can provide, chosen when the machine is
created. It would let the same image run at full speed on a server and be examined
on a phone.

**Docker.** Not changed, and not known to the translator. `sphyrna docker` gives it an environment: a `full` machine with
Ubuntu's Docker, and the ordinary command of the host pointed to it. What stops at the edge of a machine is carried over
from outside: published ports by asking Docker what it publishes, directories by virtio-fs at the same path.

### 7.1 Other engines and other guests

Two things are to come later, and the parts are cut so that each is an addition, not a change:

- **KVM on another host.** Memory, devices and boot code know nothing of how instructions
  are run. A KVM engine calls the same `Bus` for the same accesses.
- **Guests of other architectures**: arm64, RISC-V and so on.

What a new guest architecture needs, and what it finds:

| Part | For all guests | Per architecture |
|---|---|---|
| `sphyrna-mem` | RAM, `Bus`: device accesses, waiting, power off | what else its processor can ask, as x86's `PcBus`: ports, MSRs, vectors |
| `sphyrna-machine` | virtio, serial port, terminal, waking up | a module beside `pc`: interrupt controllers, ACPI or device tree, the kernel's boot protocol, and for x86-64 the firmware (`uefi`) |
| processor state, interpreter, page tables | | a crate beside `sphyrna-x86` |
| `sphyrna-a64` | the encoder for the host | |
| `sphyrna-jit` | code memory | for x86-64 `block.rs` and what belongs to it, for arm64 the module `arm` |

The second architecture in `sphyrna-jit` showed that the line is further down than expected. An arm64 guest on an arm64 host needs
little translation: most instructions are copied, except those that touch memory, the program counter or system registers. So it shares
only the memory for code with the translator for x86-64, whose register map and flags are those of x86, and
[`docs/STATUS.md`](STATUS.md#how-arm64-machines-work-on-arm64-without-kvm) says how it works. RISC-V has no flags and 31 registers, so it
fits the host with one or two registers in memory.

Only x86's stronger memory ordering makes `app` mode hard; arm64 and RISC-V guests are as weakly
ordered as the host, or nearly so.

## 8. Security

| Mode | A hostile guest is held by |
|---|---|
| `native`, `hybrid` | KVM and the device processes' sandbox |
| `full` with KVM | the same; the translator runs inside the VM |
| `full` without KVM | the correctness of the translator, then the process sandbox (seccomp, namespaces) |
| `app` | **nothing**; the program has the user's rights, as in box86 |

The last two rows must be in the user's documentation, not only here. In `full` mode
without KVM the direct view must never contain a page of the monitor that translated
code can write, because that code runs with the same rights as the monitor.

## 9. Hosts without KVM, and the S20 FE

`/dev/kvm` needs the kernel to start at the exception level EL2. On many phones the
firmware keeps EL2 for itself. The first development machine, a Galaxy S20 FE 5G
running [s20fe-play](https://github.com/andpushkin/s20fe-play), is one of them:

- the kernel already has `CONFIG_KVM=y`, so there is nothing to install or rebuild;
- it reports `CPU: All CPU(s) started at EL1` and `kvm [1]: HYP mode not available`.

A [Motorola with the same family of chip](https://github.com/MothershipOS/motorola_nio)
does run KVM, with U-Boot in place of the firmware in the `hyp` partition. Its notes say
that secure boot is not enforced on that phone, that one modified image left it
unable to start, and that it was recovered with a loader for Qualcomm's emergency mode.
Unlocking a Samsung bootloader turns off the check of the `BOOT` image. It is not
known to turn off the check of `hyp`, and without a loader that this phone
accepts there would be no way back. **So this is not to be tried on the S20 FE.**

For the project this means:

- `app` and `full` without KVM can be developed and measured on the phone;
- `hybrid`, `native` and `full` with KVM need another arm64 machine with EL2;
- the order of work below starts with what the phone can do.

## 10. Order of work

*How far this is: [STATUS.md](STATUS.md).*

Each step ends with a test that can fail. If it fails, the design is changed before
going on.

| | Step | Done when | If not |
|---|---|---|---|
| 1 | Decoder, reference interpreter, tier 0, a few system calls | static x86-64 programs run; both agree on random instruction sequences | |
| 2 | Tier 1, ordering, threads, signals | 7-Zip ≥ 50 % of native; x86 litmus tests pass | below 35 %: find out why before any device work |
| 3 | Generated thunks: libc, libm, SDL2, GL, Vulkan | glmark2 ≥ 95 % of native; three games run | too many exceptions per library: use box64's wrappers as the source of descriptions, if the licence allows |
| 4 | `full` on host C: APIC, ACPI, software TLB, virtio | Ubuntu boots to a login; faster than QEMU TCG | |
| 4b | Docker in that guest: a network, more disk | a container from a registry runs | |
| 5 | Direct views, then the helper module | ≥ 1.3× QEMU TCG for a kernel build | drop views; keep the software TLB |
| 6 | KVM: `native`, `hybrid`, then `sphyrna-stub` | `full` ≥ 2× QEMU TCG | |
| 7 | Islands | ≥ 1.2× on a TLS or file copy test | drop section 6.2 |
| 8 | Snapshots between x86 KVM and arm64 | a running Debian moves both ways | |
| 9 | A second guest architecture (section 7.1) | its Linux boots, with the devices unchanged | |

Steps 1 to 3 give a box64-like program that is useful alone.

**Tests.** Random instruction sequences are run by the interpreter, both tiers and real x86
hardware, and all states compared. The interpreter alone is not enough, since it shares the
authors' misunderstandings. Memory ordering uses the herd7 litmus tests. Every fault
path is tested by letting each memory access of a block fault in turn.

## 11. Risks

1. **Size.** x86 is large, and box64 and FEX have years of fixes for single programs.
   The way to limit it: steps 1 to 3 have to be useful alone.
2. **Tier 1 may not reach box64.** Step 2 tests this early, on purpose.
3. **Windows as a `full` guest** checks timing and code integrity in ways that Linux does not.
   No promise until step 6.
4. **Islands may not be worth it**: they help only if the time is really in such loops.
   To be measured with a profile of real guests before step 7.
5. **Host C may stay close to QEMU's speed.** Then `full` mode is mostly of use with KVM,
   and the documentation says so.

## 12. Open questions

- Is a kernel module (host B) acceptable to users, or is it only for one's own devices?
- One virtual CPU switching between two busy processes on host C: two views in two host
  processes, as User Mode Linux does it, or one view that is refilled?
- Should `app` mode use FEX's or box64's lists of settings per program?
- The licence. box64 is MIT, which allows reuse. QEMU is GPL-2.0, so no code from it unless
  this project is GPL too.
