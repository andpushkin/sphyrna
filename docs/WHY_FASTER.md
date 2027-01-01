# Why sphyrna is faster than QEMU

With KVM it is not: then the processor runs the guest itself, for both. This is about machines without KVM, where both translate the guest's
code while it runs. QEMU translates from many architectures to many others, by way of a code of its own that fits all of them. sphyrna knows only
two guests and two hosts, and translates straight from one to the other.

Whole jobs are in [STATUS.md](STATUS.md#a-whole-machine): with one processor, programs that compute are about 3 to 7 times as fast as in QEMU, and starting
many small ones about 10 times.

## Single kinds of work

A small program times one kind of work after the other, as the only program of a machine. Nanoseconds for one piece of work, less is better:

| | arm64: no emulator | sphyrna | QEMU | | x86-64: sphyrna | QEMU | |
|---|---|---|---|---|---|---|---|
| arithmetic in registers | 1.40 | 1.11 | 4.61 | 4.2× | 2.82 | 4.03 | 1.4× |
| branches | 2.15 | 2.17 | 7.76 | 3.6× | 2.19 | 4.32 | 2.0× |
| load and store, always the same pages | 0.64 | 2.16 | 7.11 | 3.3× | 2.81 | 12.4 | 4.4× |
| one access on each of 1024 pages | 2.17 | 7.07 | 405 | 57× | 3.56 | 286 | 80× |
| call and return | 1.06 | 3.19 | 20.0 | 6.3× | 4.58 | 34.0 | 7.4× |
| calls through pointers | 2.11 | 4.29 | 36.7 | 8.6× | 10.8 | 52.7 | 4.9× |
| floating point, one number | 6.69 | 6.83 | 17.9 | 2.6× | 11.4 | 24.1 | 2.1× |
| floating point, vectors | 2.46 | 2.51 | 17.0 | 6.8× | 1.85 | 20.2 | 11× |
| whole numbers, vectors | 4.34 | 4.51 | 10.1 | 2.2× | 3.76 | 11.6 | 3.1× |
| atomic instructions | 4.93 | 13.4 | 24.8 | 1.9× | 1.88 | 8.36 | 4.4× |
| copy 64 KiB | 2,913 | 10,438 | 14,836 | 1.4× | 2,864 | 939,729 | 328× |
| system call | | 403 | 16,804 | 42× | 644 | 1,432 | 2.2× |
| two processes wake each other | | 11,703 | 428,566 | 37× | 19,336 | 229,695 | 12× |
| start and end a process | | 436,486 | 3,926,769 | 9.0× | 1,251,446 | 5,936,098 | 4.7× |
| page fault | | 3,749 | 31,681 | 8.5× | 7,592 | 54,433 | 7.2× |
| code that runs for the first time | 79 | 2,512 | 7,932 | 3.2× | 6,010 | 14,685 | 2.4× |

Four rows have no number without an emulator: the phone's own kernel is another one, so they would not compare the same work. Why arithmetic is faster
in sphyrna than without an emulator was not looked into.

- **Measured with:** Galaxy S20 FE (Snapdragon 865), its fastest core, Linux 7.3.10, sphyrna after 0.4.1, QEMU 10.2.1 (TCG, `cortex-a76` and `Haswell`, one
  processor), the kernels of Ubuntu 26.04 with `mitigations=off`, GCC 15.2.0. The best of four
- **Again:** `tests/bench/parts.py`; its head has the commands

## The reasons

For an arm64 machine on the phone, QEMU was stopped 600 times during a kind of work to see where it was, and the code that both made was compared.
The percentages are from there; for x86-64 only the times above were measured.

- **The guest's registers stay in registers of the processor.** QEMU loads them from memory in each block of code and stores them again. Flags are
  the processor's own in sphyrna where possible; QEMU works out each of the four and keeps it in memory, about 16 instructions for a compare. One round of a loop
  with a load and a store has 9 arm64 instructions: sphyrna runs 25 for it, QEMU about 58. Most arm64 instructions on arm64 are simply copied.
- **Calls, returns and jumps through pointers do not leave translated code.** They look in a table, with about 14 instructions. QEMU calls a C function
  that looks for the next block, and spent about 80 % of its time in C there.
- **Floating point is instructions, not calls.** QEMU calls a C function for each operation: 81 % of its time.
- **Pages are remembered better.** An access first looks in a table in both programs. sphyrna's tables hold up to 4096 pages of a kind and keep those of other
  processes: for arm64 a larger table behind a small one, for x86-64 one table whose entries say which process they belong to. QEMU's table starts small,
  and it was emptied in part about 8 times for each time that two processes woke each other. With 1024 pages it spent 94 % of its time in C, reading the guest's page tables.
- **The way into the guest's kernel and back is short.** Each system call, page fault and interrupt needs it. In QEMU 45 % of a system call was in C.
- **`rep movsb` of x86-64 is one copy.** QEMU does it byte by byte, and Linux and the C library use it for large copies.

An arm64 machine on an x86-64 computer with KVM has one more reason: the processor itself translates the guest's addresses, with page tables that sphyrna
makes for it ([how](STATUS.md#how-arm64-machines-work-on-x86-64)), and QEMU looks each one up in software. These kinds of work were not timed there.

## What this does not say

- **QEMU can do more.** It has more architectures, many more devices, and several processors when it translates. sphyrna has one there.
- **The processor that QEMU plays matters.** As its `max` for arm64 (without pointer authentication), a system call takes 5,556 ns instead of 16,804, and 64 KiB are
  copied in 2,623 ns, which is **four times as fast as sphyrna**: that processor has instructions for copying. Most other rows stay as they are. Alpine's
  CD took the same time with a `neoverse-v1` as with a `cortex-a76`.
- **The 1024 pages are a bad case for QEMU**, whose table grows only when it is emptied. Once it had grown, in a run with a `cortex-a57`, an access took 42 ns. sphyrna gets
  slower too with more than 4096 pages; that was not timed.
- **sphyrna is far from the processor's own speed in some things.** New code takes 32 times as long as without an emulator. A load and a store take 3.4 times as long, and
  copying 64 KiB 3.6 times: half of that is for accesses over the end of a page, which are interpreted.
- The rows are small loops, each of a single kind. A real program is a mix, so its gain is between them.
