# seam

A design for a virtualizer in Rust with the flexibility of QEMU/KVM and, where
the workload allows it, the speed of box86/box64. The first target is x86-64
guests on arm64 Linux hosts.

**Status: design only.** There is no virtualizer here yet, only the design and a
small benchmark that its main decisions rest on. `seam` is a working name.

The idea in one sentence: box86 is fast because it changes from one instruction
set to the other at a *cheap place* (a library call), and QEMU is flexible
because it does so at a *general place* (the hardware), so let each machine
choose the place, with one translator and one set of devices behind all of them.

- [docs/DESIGN.md](docs/DESIGN.md): the design
- [docs/MEASUREMENTS.md](docs/MEASUREMENTS.md): what was measured, and what follows from it
- [experiments/costs](experiments/costs): the benchmark

```sh
cd experiments/costs
cargo run --release -- 7    # the number of the CPU to measure; arm64 Linux with LRCPC
```
