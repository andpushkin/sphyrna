# Several processors

How a machine that is translated or interpreted gets more than one processor. With KVM it has them already: there the host's kernel does all of this.

**State:** x86-64 and arm64 machines have it, on both kinds of computers. (On x86-64 without KVM both are interpreted.)

## One program for each core, or one thread?

One thread. A machine with four processors is one process with four threads that run the guest's code, and the host's kernel puts each on a core of
its own. A process for each core would run on the same cores, and be worse at everything that the processors share:

| | threads of one process | a process for each core |
|---|---|---|
| the guest's memory | is there | has to be shared memory, mapped in each |
| translated code | one store, so a kernel is translated once | a store in each, or one in shared memory with the same addresses everywhere |
| disks, network, serial port | one object behind a lock | messages between processes for each access |
| an interrupt for another processor | set a flag, wake a thread | the same by shared memory and a signal |
| one of them crashes | the machine ends | the others wait for it for ever |

QEMU does it with threads too, and so does KVM. Programs without a machine (`sphyrna PROGRAM`) have run their threads that way from the beginning.

`--cpus N` says how many; without it there are as many as the computer has. More than the computer has cores is allowed and slow: a guest that waits for a lock does not know that its owner sleeps.

## What each processor has, and what they share

| of each processor | shared |
|---|---|
| registers, control registers, its clock's offset | the guest's memory |
| the table of pages in front of memory (TLB), address spaces | translated code for x86-64 |
| the table of jumps, the stack of returns | devices, the board's interrupt controller |
| decoded instructions of the interpreter, translated code for arm64 | |
| on x86-64, for arm64: a KVM machine with page tables | |
| its interrupt controller and timer (local APIC) | |

In Rust, `Cpu` with its `Sys` belongs to one thread, and nobody else can reach it. What others want of a processor they leave in a small shared part, `Seat`: a word
of flags, interrupts, and whether it is running guest code. So the compiler checks most of the separation, and no `unsafe` is added for it.

## Memory order

x86 promises more than arm64: all see the stores of a processor in the order in which it made them. Translated code for several threads has done that since
the beginning for programs (`ordered`): `ldapr` for a load and `stlr` for a store, two of them for 128 bits, and a fence where the address is not aligned.
A machine with more than one processor uses the same, after the lookup of the address. With one processor nothing changes, as nobody can see the order.

[MEASUREMENTS.md](MEASUREMENTS.md#memory-accesses) says what it costs: nothing for 8 bytes on the large cores, 2.4 times as much for 16 bytes.

An arm64 guest on arm64 needs none of this: its own instructions say what it wants, and they are copied. Where the interpreter does one of them, it puts a fence
before and after everything that could ask for an order.

## Atomic instructions

With a `lock` prefix they are the host's atomic instructions, when the page can be written directly. Three cases are left, which one processor did not need:

- **A page with translated code** is not in the TLB for writing. There an atomic instruction now works on the guest's memory by its physical address, in `Ram`, and not as
  a load and a store.
- **Marks in page tables.** A processor sets *accessed* and *dirty* only if the entry is still the one that it read. Otherwise another one may have
  removed the page, and the mark would bring half of an entry back. So that is a compare-and-swap, and after a failure the walk begins again.
- **An address that is not aligned.** arm64 cannot do that in one step. Two processors that lock the same such address could disturb each other. Linux avoids it, and
  newer processors can refuse it. It stays a known gap.

## Interrupts between processors

Each processor's interrupt controller is behind a lock of its own, not behind that of the devices: a kernel uses it thousands of times in a second. To send an interrupt to
another one is to take that lock, note the number, set the flag in the other's seat, and wake its thread if it sleeps in `hlt`. Translated code looks at the flag in
each loop, as for the timer today.

The board's controller sends the interrupts of devices to the processors that the guest wants, by number or by group.

**Start.** Only the first processor runs at the beginning. The others sleep until the guest sends INIT and then STARTUP with the page where they shall
begin, in 16-bit code. That has worked since machines can run 16-bit code.

**Devices** keep their single lock. The thread that is told that there is work does it, as today. A processor that is idle is preferred.

## The TLB of another processor

A guest that takes a page away from a program tells the other processors by an interrupt, and each forgets it itself: x86 has no other way. So nothing is needed here:
the other one runs `invlpg`, and that clears its own table. arm64 is different: `tlbi …is` is for all processors at once, and waits at the next `dsb`. There sphyrna has to do the
work: a processor notes what it has told all, and at its next `dsb` it puts that into the seats of the others and waits until they have done it, or are *outside*, which
the next section explains. So a kernel that forgets 100 pages and then says `dsb` interrupts the others once. Changed code goes the same way, as a guest for arm64
has to say `ic ivau` for it, which is for all processors too.

## Changed code

This is the hard part. A page of memory from which code was translated is *watched*: no TLB has it for writing, so each write takes the slow way and is noticed. With
several processors:

1. **A page becomes watched.** Another processor may have it in its TLB for writing. It has to forget that before the page's code is read, or its next write is missed.
   `Ram` has a number for each page with a bit for each processor that has ever taken it for writing since it was last asked. Mostly that is only the processor that translates, or none.
   The others get a request in their seats, and this one waits until they have done it. Only then the code is read. The other way round, a write
   between the two would be missed, and the old code would stay for ever. (That was a mistake in the first version. `tests/processors.c` found it.)
2. **Somebody writes to a watched page.** The blocks from it are dropped by the one that writes, before its next instruction: under the lock of the store, the first instruction of each
   becomes a jump to the dispatcher. So every link and every table that leads to it is harmless at once, in all processors, and nobody has to wait.
   A processor inside of such a block finishes it, as a real one may finish what it has fetched.
3. **Decoded instructions** of the interpreter are in each processor. `Ram` counts the changes of each watched page, and an instruction that was decoded at another count is decoded again.

**Waiting without standing still.** In step 1 a processor waits for others, while they may wait for it, or for the lock that it holds. The rule is the one of garbage collectors: a
seat says whether its processor is *inside*, where it uses its TLB, or *outside*. Whoever sleeps or waits for a lock is outside, and nobody waits for it. Before it goes inside again it
does what it was asked for. One that is inside looks at its flag in every loop, so a request takes a few microseconds at most.

**The store is full.** Then everything is thrown away. All others have to be outside, and come back to empty tables.

**A page that is missing.** A processor that leaves a block because of a page fault looks up in the store what the guest's registers were at that place. It must not go outside for that, as
the block could be thrown away meanwhile. So the list of blocks has a small lock of its own, and nobody waits for anything else while holding it.

## The store of translated code

One for all, behind a lock, which is only taken when the tables of a processor do not know where to go on. Code is written once and run by all:

- A block contains no address of a processor: that is in a register. So the same code works for each.
- Links between blocks are single instructions of 4 bytes, written in one step. Both the old and the new one are right, so another processor may see either.
- The kernel's code is known by its virtual address. All processors have the same kernel there.

The lock is held for a few microseconds, but it is wanted often: 900,000 times somebody had to wait for it while Docker's machine started with four processors. A thread that sleeps
for so short a time loses more by waking up, so it tries again for a moment first. That start took 28 to 52 s before, and takes 16 s now; with one processor it is 18 s.

A store for each processor was the other choice. It needs no lock, but a kernel with four processors would be translated four times, and a boot is mostly code that runs for the first time.

**For arm64 on arm64 it is that other choice.** There most instructions are copied, so translating is cheap, and code needs no watched pages, because the guest says when it has
changed some. With a store of its own a processor waits for nobody, and no code is changed while another one may run it. A kernel with four processors does not boot slower than one with a
single one.

## Time

All processors read the same clock of the host, so their counters agree without any work. Each has its own timer.

## What can go wrong

- **Few cores are equal.** On a phone some cores are three times as slow as others, and the host moves threads between them. A guest's scheduler does not know.
- **A lock's owner is not running**, as the host gave its core to somebody else. Then the others wait in vain, as `pause` does not give their core away. It matters only
  with more processors than the computer has, or when the computer is busy with other work.
- **Waking a thread is slow.** A program that starts others one after another moves from processor to processor, and each time a thread of the host has to wake up. On a phone that was
  ten times as slow as with one processor, mostly because the cores became slow between two calls. So a processor that has nothing to do watches for one millisecond before its thread sleeps, as
  KVM does it too. All of them together may watch in vain for three times as long as the machine has worked, which keeps an idle machine idle: four processors need 2 % of one core.
  400 processes of a shell, one after another, with four processors: 4.9 s before, 0.47 s now, and 0.29 s with one processor.
- **Ordering costs**, so a program with one thread can be slower in a machine with two processors than in one with one. What it costs has to be measured.

## Tests

- `tests/litmus.c` with its ten orders of memory accesses, inside of a machine. For arm64 with the accesses that have an order there.
- `tests/machine/run.py` with four processors: eight threads with programs and pipes, the network, the disk.
- `tests/processors.c`: all kinds of atomic instructions in the same place, in a page with code too; code that one thread changes and others run; pages
  that one thread takes away while others write to them.
- Random instructions, with and without ordering.
- Speed: the same jobs with one and with all processors, against QEMU with as many.

## Steps

| | | |
|---|---|---|
| 1 | Atomic changes of memory by physical address, and marks in page tables that do not bring an entry back | done |
| 2 | Interrupt controllers: one for each processor, interrupts between them, start of the others | done |
| 3 | x86-64 machines, interpreted: several threads, seats, who has a page for writing, counts of changes | done |
| 4 | x86-64 machines, translated: one store, ordering after the lookup of an address | done |
| 5 | arm64 machines on arm64, translated: PSCI, GICv3 for several, `tlbi …is` and `ic ivau` at the next `dsb` | done |
| 6 | Speed, and what `sphyrna docker` uses by default | done: all processors that are at least half as fast as the best; [numbers](STATUS.md) |
| 7 | arm64 machines on x86-64, translated inside of KVM: a KVM machine for each processor | done; [numbers](STATUS.md#several-processors) |

## Arm64 machines on x86-64

There sphyrna itself is in ring 0 of a KVM machine, and the translated code in ring 3 ([how](STATUS.md#how-arm64-machines-work-on-x86-64)). Each processor of the guest has
**a KVM machine of its own**, with one virtual processor, on a thread of its own. All of them have the same memory of the guest. So page tables, translated code, the tables of jumps
and everything else that the engine had for one processor stay as they were, and nobody changes what somebody else is using.

One KVM machine with several virtual processors was the other choice. They would share page tables, and a change would have to be told to each of them as well, with interrupts
inside of the machine. Translated code would need the locks of the store for x86-64.

What the processors tell each other goes the same way as on arm64: `tlbi …is` and `ic ivau` are noted, and the next `dsb` waits until the others have done it.

**Order.** x86-64 promises more than arm64 asks for, with one exception: an ordinary store can be seen after a later load. So only these differ from a machine with one processor:

| arm64 | x86-64 |
|---|---|
| `stlr` | `xchg`, since a later `ldar` must not come before it |
| `ldadd`, `swp`; `ldset` and the like without a result | `lock xadd`, `xchg`, `lock or` and the like |
| other atomic instructions | `lock cmpxchg`, until nobody came between |
| `stxr`, `cas`, `casp` | `lock cmpxchg`, `lock cmpxchg16b` |
| `dsb` | `mfence`, and a look at whether the others have to be told something |

`cmpxchg16b` wants rbx and rdx, which hold registers of the guest. An exception in the middle would find wrong values there. So an access before it, which changes nothing, makes sure
that the page is there and can be written. Only the thread itself changes its page tables, so none can come after that.

**What it costs.** A program that moves to another processor is translated again there. Short programs feel that, long ones do not.
