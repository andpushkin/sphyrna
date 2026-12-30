# Status

31 December 2026. All numbers are from one phone, a Galaxy S20 FE (Snapdragon 865,
Linux 7.3, no KVM), with Ubuntu 26.04 programs for x86-64 and arm64.

## The steps of the plan

| | Step | Goal | Result |
|---|---|---|---|
| 1 | Decoder, interpreter, tier 0 | static programs run; both agree on random sequences | reached |
| 2 | Tier 1, ordering, threads, signals | 7-Zip ≥ 50 % of native; litmus tests pass | goal reached **without tier 1**, which does not exist |
| 3 | Thunks | glmark2 ≥ 95 % of native; three games run | reached; "run" means below |

**Games.** Neverball, Chromium B.S.U. (both OpenGL) and Chocolate Doom with Freedoom start and draw
correctly. Doom also plays its demo to the end. Nobody has *played* them: there was no screen, sound
or input, only a headless desktop and screenshots. `vkcube` draws with Vulkan.

## Speed

| | native | seam | |
|---|---|---|---|
| 7-Zip `b 1 -mmt1 -md20`, cpu 7 (MIPS) | 7088 | 4833 | 68 % |
| 7-Zip `b 1 -mmt1 -md18`, cpus 4–6 | 6126 | 4120 | 67 % |
| the same with `--ordered` | 5768 | 3500 | 61 % |
| the same with QEMU 10.2 (user mode) | 6126 | 609 | 10 % |
| 7-Zip `b 1 -mmt4 -md18`, cpus 4–7 | 21455 | 12134 | 57 % |
| glmark2-es2, 9 scenes, mean of 2 runs | 3278 | 3259 | 99 % |
| … its slowest scene here, `buffer` | 818 | 680 | 83 % |
| Chocolate Doom `-timedemo demo1` (fps) | 1887 | 1523 | 81 % |
| `sin`, `exp` and `pow` in a loop (s) | 0.090 | 0.110 | 0.362 without native libm |
| 40,000 small OpenGL ES draws per frame set (draws/s) | 495,800 | 481,800 | 97 % |

glmark2 mostly measures the GPU and its native driver. It shows that calls into native libraries
cost little, not that translated code is that fast; 7-Zip and Doom show that.

## Tests

- **Random instruction sequences**, `seam-fuzz`: translated and interpreted code agree, with and
  without `--ordered`. The interpreter was compared with QEMU for each of 249 kinds of
  instruction: 243 agree. For the other 6 the difference is in cases where QEMU seems wrong (which of two NaNs
  `addps`, `divps`, `mulps` and `subps` give; CF after 16-bit `rcl` and `rcr`). That is from reading Intel's manual:
  **no real x86 processor was at hand**, which the design asks for.
- **Memory ordering**, `tests/x86/litmus.c`: ten tests, 27 to 47 million rounds each, and no
  outcome that x86 forbids. The same source built for arm64 shows 8 of the 10 forbidden outcomes on this
  phone, so the test can find them. It never shows LB and IRIW, so for these two the test says little.
- **Signals, faults, self-modifying code**, `tests/x86/signals.c`: 20 checks, in all modes.
- **Native libraries**: `tests/x86/native.c`, `gles.c` (the picture is the same to the bit) and `sdl.c`.
- **Programs**: bash, coreutils, perl, Python, sqlite3, openssl, 7-Zip, and GCC 15, which built these tests.

The files in `tests/x86` need an x86-64 compiler, and are not run by `cargo test`.

## How native calls work

`tools/thunks.py` lets the C++ compiler itself say what every function in a header takes. There are
about 6,500 functions in `crates/seam-thunk/tables`. When the program opens such a library, it gets one made in memory,
whose functions are only marks; the translator puts the native call there. On x86-64 a function may
change most registers, so little has to be saved.

- **Pointers to functions** become small pieces of native code, and the other way round.
- **Pointers inside structures** need no description. The guest's memory is never executable on the host, so a
  native library that calls such a pointer faults at exactly that address, and `seam` goes on there.
- **Threads of a native library** (SDL2's timers and sound) get a partner: a real thread of the
  guest that runs the callback, so its thread-local data is right.
- **libc and libm** stay the guest's own. Only `memcpy`, `strlen` and the like, and functions such as `sin`,
  are replaced. If the result is zero, tiny, infinite or no number, the guest's own code runs, which sets its `errno`.

## Deliberately not like x86

- **Ordering starts with the second thread** or the first shared writable mapping. Before that nobody can see a difference.
- **`push`, `pop`, `call` and `ret` are never ordered.** A program that hands data to another
  thread only through these could break. None is known.
- **Native libraries order their own memory accesses as arm64 does.**
- **NaN**: sign and payload of a new NaN are arm64's in translated code.

## Known gaps

- Only x86-64-v1 is offered (SSE2). There is no SSE3, SSE4 or AVX; programs that need them will not run. No 32-bit programs.
- No tier 1: loops are not optimised across blocks.
- The rounding modes and flush-to-zero of `MXCSR` are ignored.
- The cache for translated code is 128 MiB and never emptied; when full, the program ends.
- Code that overwrites instructions a few bytes ahead in the same block runs the old ones once. Code that is
  written through a second mapping of the same memory is not noticed.
- After a signal in the middle of a block the flags the handler sees can be old.
- `long double` in calls to native libraries, `clone3`, `ptrace`, `seccomp` and some rarer system calls.
- `longjmp` or `pthread_exit` out of a callback from a native library.
- Libraries that use Xlib or XCB from the inside (GTK, Qt) are untested, and `libxcb` is not native.
