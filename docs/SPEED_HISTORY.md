# The speed of every commit

CI measures each commit on `main` that changes the code, and keeps the results on a branch of its own,
[`benchmarks`](https://github.com/andpushkin/sphyrna/tree/benchmarks). Its page shows the last commits; the `.csv` files, one for each month, have every number.
Nothing is ever written to `main`.

**As graphs:** <https://andpushkin.github.io/sphyrna/speed.html>. The page (`site/speed.html`) reads those files whenever somebody opens it, those of the last twelve months, so nothing has to be published for it.
It multiplies the changes of all commits, each measured on one computer. The errors of the measurements are multiplied too. After 30 commits the graph of one test (`pages`, x86-64 machine on arm64) said
20 % slower than 0.4.1, and a direct comparison of both on a phone 14 % faster. So a slow drift is a reason to compare two versions directly, as [below](#by-hand), and no result.

In a pull request the same is a comment: what became slower, what faster, and a table of all tests. The check "Slower than before?" fails if something became slower,
and `main` requires it: such a pull request does not merge by itself. A new feature may be worth it, and then the owner merges it by hand, with `gh pr merge --admin --rebase`.
A pull request that cannot change the speed passes without a measurement.

## How it is measured

The computers that GitHub gives differ from one run to the next, by more than most commits do. So numbers of two runs cannot be compared, and this is not done. Instead **the
commit and the one before it are both built, and run by turns on the same computer**, five times each. The best time of each counts.

A test became slower if it takes 7 % more time **and** each of its five rounds was slower than all five of the commit before. One disturbance is not enough for that.
If something looks slower, its group is measured five times more, and then all ten rounds have to be slower. Both are built in the same folder, so that the same code gives the same program.
A group of tests became slower if their geometric mean takes 4 % more time. So a small loss in many places is seen too.

Small losses in many commits, each below the limit, are not reported. The graphs and the column "of native" give only a hint of them: the first add up errors, the second is from different computers.

| Group | Runs on | What |
|---|---|---|
| `program x86-64-v1`, `-v3`, `32-bit SSE`, `32-bit x87` | arm64 | eight loops (`tests/bench/bench.c`) as a single program |
| `machine x86-64` | arm64: translated; x86-64: KVM | sixteen kinds of work (`tests/bench/parts.c`) as the only program of a machine with Linux 7.0, and how long that takes to boot |
| `machine arm64` | translated on both, as GitHub's arm64 computers have no KVM | the same |
| `machine … with 4 processors` | arm64, and arm64 machines on x86-64 | what four programs do at the same time, and threads to each other: whole numbers and memory, one number that all of them change, pipes, new processes, first uses of pages, code that is new, pages that are taken away. And the boot |

"Native" is the same source, built for that computer and run without sphyrna.
A machine with KVM can have more than 100 %: its Linux has no protection against attacks on the processor (`mitigations=off`), so its system calls are faster than those of the computer.

With four processors there is one piece of work for all of them together, so native speed there is that of four processors too. The processors of x86-64
machines on x86-64 are those of the host's KVM, so they are not measured.

## The files

One line for each test: `date`, `commit`, `parent`, `host`, `processor`, `group`, `test`, `nanoseconds`, `before` (the commit before it, on the same computer),
`native`, and a `verdict`: `same`, `slower`, `faster`, `new`, or `fails` if only the commit before it could do it. For example, all that ever became slower:

```sh
git fetch origin benchmarks
git show origin/benchmarks:2027-01.csv | grep ',slower$'
```

## By hand

Two builds on your own computer, with the compilers from `tests/Dockerfile`:

    tests/docker.sh tests/bench/history.py measure --out result.csv OLD/sphyrna NEW/sphyrna
    tests/bench/history.py report result.csv

Older commits can be added: start the workflow "Speed" by hand, with commits such as `v0.4.1..main`.
