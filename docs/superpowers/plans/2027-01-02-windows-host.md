# sphyrna on Windows Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `sphyrna.exe boot` runs x86-64 Linux machines on x86-64 Windows, fast, without WSL.

**Architecture:** A new crate `sphyrna-host` has everything that Linux and Windows do in different ways. A new crate `sphyrna-whpx` runs the processors with the Windows
Hypervisor Platform (WHPX), with the same three functions as `sphyrna_kvm::pc::Vm`. Devices, firmware and NAT in `sphyrna-machine` are shared and call the system only through `sphyrna-host`.

**Tech Stack:** Rust 2021, `windows-sys` 0.101, `polling` 3 (Windows only), `iced-x86` 1 (already there), Python 3 for whole-machine tests.

**Spec:** [2027-01-02-windows-host-design.md](../specs/2027-01-02-windows-host-design.md)

## Global Constraints

- Linux keeps its behaviour and speed. After each task `cargo test --release --workspace` passes on Linux, and `cargo build --release && tests/modules.sh` too.
- `sphyrna.exe` needs no administrator. It is one file without other files. Target: `x86_64-pc-windows-gnu`.
- `libc` and `rustix` are dependencies under `[target.'cfg(unix)'.dependencies]`, `windows-sys` and `polling` under `cfg(windows)`.
- No Rust references into the guest's memory. Every guest address is checked in `crates/sphyrna-mem/src/ram.rs`.
- What is not there yet ends with code 127 and a message such as `sphyrna: --share does not work on Windows yet`. Nothing is ignored silently.
- No doorbells of WHPX.
- **Every program that uses WHPX has a time limit inside of it, 30 s or less for tests.** If one hangs: stop, find the reason, and run no other until then. Such processes cannot be ended and only a restart of Windows removes them.
- A run of a test or a measurement takes about a minute or less, except whole-machine tests and benchmarks that need longer to be reliable.
- Style: as the code around it: dense lines up to about 170 characters, comments in plain short sentences, `// SAFETY:` at each `unsafe`.
- Work on a branch `windows`. Commit messages are one plain sentence like those in `git log`, without any line that names Claude.

## Review Focus

1. `--memory` is more than Windows can commit: an error at the start that says how much was asked for and names `--memory`, no crash later. → Task 5
2. The DLL is there but the hypervisor does not run (virtualization off in the firmware, or inside of another machine): an error that says so, not "switched off". → Task 9
3. Paths with spaces, letters beyond ASCII and drive letters: `C:\Meine Bücher\ubuntu 1.raw,temporary` works. → Task 11
4. The window of the console is closed while a machine writes: no process stays, and what the guest had flushed is on the disk. → Task 11
5. The computer sleeps and wakes up with a machine running: the machine goes on, and nothing hangs. → Task 12

## Files

| File | For |
|---|---|
| `experiments/whpx/` | the probe of Task 1, outside of the workspace like `experiments/costs` |
| `crates/sphyrna-host/src/lib.rs` | `Slice`, and the modules below |
| `…/memory.rs`, `random.rs`, `terminal.rs`, `names.rs` | one function or a few each, both systems in one file |
| `…/disk.rs`, `overlay.rs` | `Image`: a disk in a file; changes that are forgotten |
| `…/net/mod.rs`, `net/linux.rs`, `net/windows.rs` | `Waiter`, `Watched`, `Stream` |
| `crates/sphyrna-machine/src/pc/cpuid.rs` | `describe`, moved from `sphyrna-kvm/src/pc.rs` |
| `crates/sphyrna-whpx/src/mmio.rs` | takes apart the instruction that touched a device; no Windows in it |
| `crates/sphyrna-whpx/src/{api,vm}.rs` | the functions of WHPX; partition, processors and exits |
| `tests/machine/windows.py` | paths, ports and processes of Windows, for the tests that run from WSL |

---

### Task 1: Can it be done?

A gate. If a question has no answer, stop after this task and change the design together with Andrei.

**Files:**
- Create: `experiments/whpx/Cargo.toml`, `experiments/whpx/src/main.rs`
- Modify: the section *What was measured* of the spec

**Interfaces:**
- Produces: five answers in the spec, which Tasks 8 and 9 use: *start state*, *other processors*, *interrupts*, *clock*, *cpuid*.

- [ ] **Step 1: Ask Andrei to prepare the computer.** Restart Windows, as three processes `doorbell.exe` are stuck from before. Then in WSL: `sudo apt install gcc-mingw-w64-x86-64`. Afterwards `rustup target add x86_64-pc-windows-gnu`, and
  `powershell.exe -NoProfile -Command "Get-Process doorbell"` has to find nothing.
- [ ] **Step 2: Write the probe.** `probe QUESTION` asks one question and ends. A thread ends the process after 10 s. Order for each: create, set properties, set up, map, create processors, run; then `WHvCancelRunVirtualProcessor`, join, delete. Each step prints and flushes
  a line *before* it is done, so that a hang shows its place. Build: `cargo build --release --target x86_64-pc-windows-gnu`.

| `QUESTION` | What the guest does | A good answer |
|---|---|---|
| `long` | begins in 64-bit mode with the registers of `Processor::start` in `crates/sphyrna-kvm/src/pc.rs`, and writes to port 0x99 | exit with port 0x99 |
| `start` | processor 0 sends INIT and SIPI by the APIC at 0xfee00000 to processor 1, which adds to a number in memory | the number is 1. Note what state processor 1 needs before it runs |
| `interrupt` | takes 20,000 interrupts of `WHvRequestInterrupt` from another thread, one after the other, each confirmed by a port; also out of `hlt` | all arrive; ns for each |
| `clock` | reads `cpuid` 0x40000000 to 0x40000006 and the MSRs 0x40000022 and 0x40000023, once as it is and once with the features for guests of Hyper-V switched on (`SyntheticProcessorFeaturesBanks`) | the frequency is that of the host's counter, ±0.1 % |
| `cpuid` | reads leaves 1, 4, 0xb, 0x8000001d, 0x8000001e on both processors, as they are and after `CpuidResultList` and `CpuidExitList` | which leaves have to be changed, and how each can be; ns for an exit |

- [ ] **Step 3: Run `long`** with `timeout 20 …/probe.exe long`. It was 64-bit mode or doorbells that hung before, and this run has no doorbells. Go on only if it ends by itself.
- [ ] **Step 4: Run the other four**, one at a time, each only after the one before has ended and `Get-Process probe` finds nothing.
- [ ] **Step 5: Write the answers into the spec** in place of *Not known*, with numbers. For the clock, say which of the two ways is taken. If Linux needs the second (KVM's clock), say which leaves and MSRs that are.
- [ ] **Step 6: Commit** `git add experiments/whpx docs/superpowers && git commit -m "What the Windows Hypervisor Platform can do, measured"`

---

### Task 2: `sphyrna-host` with memory, random numbers and the terminal

Linux only. Code is moved, nothing else changes.

**Files:**
- Create: `crates/sphyrna-host/Cargo.toml`, `src/lib.rs`, `src/memory.rs`, `src/random.rs`, `src/terminal.rs`
- Modify: `Cargo.toml` (workspace dependency), `crates/sphyrna-mem/src/ram.rs`, `crates/sphyrna-machine/src/{terminal,serial}.rs`, `pc/screen.rs`, `virtio/entropy.rs`, `uefi/mod.rs` (service 113), `crates/sphyrna/src/boot.rs`

**Interfaces, produced** in `sphyrna_host`:

```rust
/// A piece of memory of this program, which others may change at any time.
#[derive(Clone, Copy)] #[repr(C)] pub struct Slice { pub at: *mut u8, pub len: usize }      // the layout of `iovec`
/// Zeros that stay as long as the program. Only `parts` may be used. `huge`: begins at a multiple of 2 MiB, with large pages if there are any.
pub fn memory::reserve(size: usize, parts: &[std::ops::Range<usize>], huge: bool) -> std::io::Result<*mut u8>;
pub fn random::fill(b: &mut [u8]) -> std::io::Result<()>;
pub fn terminal::raw() -> bool;            // as `raw` in sphyrna-machine now
pub fn terminal::restore();                // only the settings
pub fn terminal::lines() -> Option<usize>;
pub fn terminal::read(b: &mut [u8]) -> std::io::Result<usize>;     // standard input; 0 is the end
pub fn terminal::write(b: &[u8]) -> std::io::Result<()>;           // standard output: all of it, at once
```

- [ ] **Step 1: Write the tests** in `memory.rs` and `random.rs`:

```rust
#[test] fn zeros_where_they_are_wanted() {
    let p = reserve(6 << 20, &[0..2 << 20, 4 << 20..6 << 20], true).unwrap();
    assert_eq!(p as usize % (2 << 20), 0);
    for at in [0, (2 << 20) - 1, 4 << 20, (6 << 20) - 1] { unsafe { assert_eq!(p.add(at).read(), 0); p.add(at).write(7); assert_eq!(p.add(at).read(), 7) } }
}
#[test] fn numbers() { let mut b = [0; 64]; fill(&mut b).unwrap(); assert!(b.iter().any(|b| *b != 0)) }
```

- [ ] **Step 2: Run** `cargo test -p sphyrna-host`. Expected: does not compile, `reserve` is missing.
- [ ] **Step 3: Move the code.** `Ram::new` calls `reserve` twice: for memory with the ranges of `pieces()` and `huge`, and for the notes. `Entropy` becomes a unit struct that fills at most 4096 bytes of a request and keeps `Entropy::new() -> Result<Entropy>`.
  `sphyrna_machine::terminal::{raw, restore, lines}` stay as names; `restore` still goes below the screen. `Serial`, `Painter` and `restore` write with `terminal::write`, and the thread `terminal` reads with `terminal::read`.
- [ ] **Step 4: Run** `cargo test --release --workspace`. Expected: all pass, as many as before plus 2.
- [ ] **Step 5: Commit** `"What Linux and Windows do in different ways gets a crate: memory, random numbers, the terminal"`

---

### Task 3: Disks go through `Image`

**Files:**
- Create: `crates/sphyrna-host/src/disk.rs`, `src/overlay.rs`
- Modify: `crates/sphyrna-mem/src/ram.rs` (`transfer`), `crates/sphyrna-machine/src/virtio/block.rs`, `net/bridge.rs`, `uefi/{mod,volume}.rs`, `crates/sphyrna/src/boot.rs` (`is_cd`, `uefi::guest`)

**Interfaces**
- Consumes: `Slice`
- Produces:

```rust
#[derive(Clone, Copy, PartialEq, Eq)] pub enum Access { Write, Read, Temporary }      // moved; sphyrna_machine::virtio::Access stays as a name
pub struct Image(..);
impl Image {
    pub fn open(path: &Path, access: Access) -> io::Result<Image>;
    pub fn from_file(f: File) -> Image;
    pub fn len(&self) -> io::Result<u64>;
    /// How many bytes were moved, which can be fewer. SAFETY: the pieces are memory that stays.
    pub unsafe fn transfer(&self, offset: u64, pieces: &[Slice], into_file: bool) -> io::Result<usize>;
    pub fn read_exact_at(&self, b: &mut [u8], at: u64) -> io::Result<()>;
    pub fn write_all_at(&self, b: &[u8], at: u64) -> io::Result<()>;
    pub fn zero(&self, at: u64, len: u64) -> io::Result<()>;          // leaves a hole where the system can
    pub fn flush(&self) -> io::Result<()>;
}
pub(crate) struct Overlay;      // overlay.rs
impl Overlay { pub fn new(base: File, changes: File) -> io::Result<Overlay>; }      // with the same functions as Image
// sphyrna-mem:
pub fn Ram::transfer(&self, f: &Image, offset: u64, to: &[(u64, u32)], into_file: bool) -> io::Result<usize>;
#[cfg(unix)] pub fn Ram::stream(&self, f: &impl AsRawFd, to: &[(u64, u32)], into_file: bool) -> io::Result<usize>;    // for `Bridge`
// sphyrna-machine:
pub struct uefi::Disk { pub file: Arc<Image>, pub sectors: u64, pub read_only: bool }
```

`Overlay` keeps one bit for each sector of 512 bytes in a `Mutex<Vec<u64>>`. A read is split where the bit changes, and stops early rather than mixing two files in one call. A write or `zero` that is not whole sectors is `ErrorKind::InvalidInput`.
The bits are set after the data is written. On Linux `Temporary` stays the copy with `O_TMPFILE` and `FICLONE`; only Windows uses `Overlay`, but it is built and tested on both.

- [ ] **Step 1: Write the tests** in `overlay.rs`. `base()` is a file of 8 sectors, sector `k` full of `k + 1`.

```rust
#[test] fn changes_hide_the_original() {
    let o = overlay(base());
    o.write_all_at(&[9; 1024], 2 * 512).unwrap();
    let mut b = [0; 8 * 512];
    o.read_exact_at(&mut b, 0).unwrap();
    assert_eq!((0..8).map(|k| b[k * 512]).collect::<Vec<_>>(), [1, 2, 9, 9, 5, 6, 7, 8]);
    // Any place and length can be read, as the firmware does.
    let mut b = [0; 4]; o.read_exact_at(&mut b, 4 * 512 - 2).unwrap(); assert_eq!(b, [9, 9, 5, 5]);
}
#[test] fn zeros_hide_it_too() { /* write 9 to sector 1, zero sectors 1 and 2 */ assert_eq!(firsts(&o), [1, 0, 0, 4, 5, 6, 7, 8]) }
#[test] fn the_original_stays() { /* after both of the above */ assert_eq!(std::fs::read(&path).unwrap(), before) }
#[test] fn only_whole_sectors() { assert_eq!(o.write_all_at(&[1; 100], 0).unwrap_err().kind(), ErrorKind::InvalidInput); assert_eq!(o.write_all_at(&[1; 512], 7).unwrap_err().kind(), ErrorKind::InvalidInput) }
#[test] fn beyond_the_end() { let mut b = [0; 1024]; assert!(o.read_exact_at(&mut b, 7 * 512).is_err()) }
```

- [ ] **Step 2: Run** `cargo test -p sphyrna-host overlay`. Expected: does not compile.
- [ ] **Step 3: Implement `Overlay` and `Image`,** and move `temporary`, `preadv`, `pwritev`, `fallocate` and `sync_data` into `disk.rs`.
- [ ] **Step 4: Change the users** listed under Files. The tests in `uefi/mod.rs` make their disk with `Image::from_file`.
- [ ] **Step 5: Run** `cargo test --release --workspace`. Expected: all pass, also `reads_and_writes` and `what_may_not_change` without changes in what they assert.
- [ ] **Step 6: Commit** `"Disks go through one type, and there is one that keeps changes beside the original"`

---

### Task 4: Sockets go through `Waiter` and `Stream`

**Files:**
- Create: `crates/sphyrna-host/src/names.rs`, `src/net/mod.rs`, `src/net/linux.rs`
- Modify: `crates/sphyrna-mem/src/ram.rs` (`send`, `peek`), `crates/sphyrna-machine/src/net/{mod,poll,tcp,bridge}.rs`

**Interfaces, produced:**

```rust
#[derive(Clone, Copy, Default)] pub struct Event { pub id: u64, pub input: bool, pub output: bool }
pub struct Waiter;
impl Waiter {
    pub fn new() -> io::Result<Arc<Waiter>>;
    /// Reports changes of this socket, which must not block, until it is dropped.
    pub fn watch<S: Source>(self: &Arc<Self>, s: S, id: u64) -> io::Result<Watched<S>>;      // Source: AsFd on Linux, AsSocket on Windows
    /// Adds what happened to `to`; nothing after `most`.
    pub fn wait(&self, most: Duration, to: &mut Vec<Event>) -> io::Result<()>;
    #[cfg(unix)] pub fn listen(&self, s: impl AsFd, id: u64) -> io::Result<()>;              // for `Bridge`
}
pub struct Watched<S>;       // Deref<Target = S>
impl<S> Watched<S> { /// Everything was taken, or the socket is full: report the next change. Nothing to do on Linux.
    pub fn again(&self, input: bool, output: bool); }
pub struct Stream;
impl Stream {
    pub fn connect(to: SocketAddrV4, w: &Arc<Waiter>, id: u64) -> io::Result<Stream>;        // the end of it is an output event
    pub fn from_tcp(s: TcpStream, w: &Arc<Waiter>, id: u64) -> io::Result<Stream>;           // sets TCP_NODELAY
    #[cfg(unix)] pub fn from_unix(s: UnixStream, w: &Arc<Waiter>, id: u64) -> io::Result<Stream>;
    pub fn connected(&self) -> io::Result<()>;                                               // after the output event
    pub unsafe fn send(&self, from: &[Slice]) -> io::Result<usize>;                          // never waits
    pub unsafe fn peek(&mut self, to: &[Slice]) -> io::Result<usize>;                        // goes on after the last peek; 0 is the end
    pub fn seek(&mut self, at: u32);                                                         // from where in the data that was not discarded
    pub fn discard(&mut self, n: usize);
    pub fn shutdown(&self);                                                                  // for writing
}
pub fn udp() -> io::Result<UdpSocket>;                 // any port, does not block
pub fn names::server() -> Option<Ipv4Addr>;
// sphyrna-mem: Ram::send(&self, &Stream, ..) and Ram::peek(&self, &mut Stream, ..), otherwise as now
```

`Poll` in `sphyrna-machine` keeps its thread, kick and ticks, and has an `Arc<Waiter>` inside. `Flow` loses its field `tcp`, as `Stream` knows. Public functions of `Nat`, `Door` and `Doors` stay as they are.

- [ ] **Step 1: Write the test** in `net/mod.rs` of `sphyrna-host`, for both systems. `event(&w)` waits at most 5 s for one.

```rust
#[test] fn data_stays_until_it_is_discarded() {
    let (mut s, mut other) = pair();                       // `Stream::from_tcp` and a std `TcpStream`, through 127.0.0.1
    other.write_all(b"abcdef").unwrap(); wait_for_input();
    assert_eq!((peek(&mut s, 4), peek(&mut s, 4)), (b"abcd".to_vec(), b"ef".to_vec()));
    assert_eq!(try_peek(&mut s, 4).unwrap_err().kind(), ErrorKind::WouldBlock);
    s.seek(0); assert_eq!(peek(&mut s, 2), b"ab");
    s.discard(3); s.seek(0); assert_eq!(peek(&mut s, 9), b"def");
    drop(other); wait_for_input(); assert_eq!(peek(&mut s, 9), b"");
    s.seek(0); assert_eq!(peek(&mut s, 9), b"def");        // the end does not take away what was not discarded
}
#[test] fn each_change_is_reported() { /* ten times: write 1 byte, event has input, take it until WouldBlock; no event in 50 ms after that */ }
#[test] fn a_full_socket_tells_when_there_is_room() { /* send until WouldBlock, let the other end read all, then an event has output */ }
#[test] fn nobody_listens() { /* connect to a port that was just closed */ assert!(s.connected().is_err()) }
```

- [ ] **Step 2: Run** `cargo test -p sphyrna-host net`. Expected: does not compile.
- [ ] **Step 3: Implement** `linux.rs` with `epoll`, `SO_PEEK_OFF` and `MSG_TRUNC` as in `poll.rs` now, and move `Nat`, `Flow` and `Bridge` to it. `heard` and `accept` call `again(true, false)` when nothing is left.
- [ ] **Step 4: Run** `cargo test --release --workspace`. Expected: all pass; the tests in `sphyrna-machine/src/net` assert what they did before. (Three of those, and `data_stays_until_it_is_discarded`, need `SO_PEEK_OFF` for TCP, so Linux 6.9. This WSL has 6.6, where they can fail; a container has the same kernel. Compare with `main` here, and let CI run them.)
- [ ] **Step 5: Commit** `"Sockets go through one type, which keeps what the guest has not confirmed"`
- [ ] **Step 6: See that nothing became slower.** Ask Andrei whether the branch may be pushed and a pull request opened: CI then compares all tests with `main`. Expected: all tests pass, and so does the check "Slower than before?".

---

### Task 5: The workspace builds for Windows, with memory and disks

**Files:**
- Modify: `crates/sphyrna-host/src/{memory,random,disk}.rs`, all `Cargo.toml` of `sphyrna-{host,mem,machine}` and `sphyrna`, `crates/sphyrna/src/{lib,main,boot}.rs`, `src/engine/mod.rs`, `src/bin/*.rs`, `crates/sphyrna-machine/src/{virtio,net}/mod.rs`, `virtio/net.rs`

**Interfaces**
- Produces: `cargo build --target x86_64-pc-windows-gnu -p sphyrna --bin sphyrna` works. `sphyrna::later(what: &str) -> !` ends with `{what} does not work on Windows yet`. The network and the terminal have bodies `Err(ErrorKind::Unsupported.into())` until Tasks 6 and 7.

- [ ] **Step 1: Write the tests.** In `memory.rs` a request that cannot be met: `assert!(reserve(1 << 46, &[0..1 << 46], false).is_err())` for `cfg(windows)`. In `boot.rs`:

```rust
#[test] fn what_windows_cannot_do() {
    for (a, what) in [("--share", "--share"), ("--bridge", "--bridge"), ("--interp", "--interp"), ("--publish", "--publish"), ("--forward=/run/x=22", "--forward with a path")] { assert_eq!(missing(a), Some(what)) }
    for a in ["--net", "--disk", "--forward=8080=80", "--forward=0.0.0.0:8080=80"] { assert_eq!(missing(a), None) }
}
```

  `fn missing(option: &str) -> Option<&'static str>` is built on both systems and called on Windows only. `option` is the name, with `=VALUE` after `--forward`.
- [ ] **Step 2: Run** `cargo test -p sphyrna --lib`. Expected: does not compile, `missing` is not there.
- [ ] **Step 3: Implement the Windows half.**
  - `memory::reserve`: `VirtualAlloc` with `MEM_RESERVE` for all (2 MiB more if `huge`), then `MEM_COMMIT` for each part.
  - `random::fill`: `BCryptGenRandom` with the system's preferred generator.
  - `Image`: `ReadFile` and `WriteFile` with an `OVERLAPPED` that has the offset. Neighbouring pieces are joined. More than 8 pieces that are left go through a buffer of 1 MiB, which each thread keeps; 8 is a guess that Task 13 measures. At the end of the file a read gives 0 and no error.
  - `zero`: `FSCTL_SET_SPARSE` once for each file, then `FSCTL_SET_ZERO_DATA`.
  - `Temporary`: `Overlay`, whose second file is made with `FILE_FLAG_DELETE_ON_CLOSE` and `FILE_ATTRIBUTE_TEMPORARY`, next to the image or else in `std::env::temp_dir()`, and is made sparse.
- [ ] **Step 4: Leave out what Windows does not get:** `virtio::share`, `net::bridge`, `docker`, `bridge`, `launch`, the engines `x86_64` and `aarch64`, and `sphyrna-{arm,x86,kvm,bridge}` as dependencies of `sphyrna` are `cfg(unix)`. The programs in `src/bin` get a `main` for Windows that fails, as `sphyrna-program-x86_64.rs` does for x86-64.
  `main.rs` on Windows knows `boot` and `--version`; `docker`, `machine` and `bridge` call `later("sphyrna docker")` and so on; anything else prints how to use `boot`. A kernel or image for arm64 gives `arm64 machines do not work on Windows yet`.
- [ ] **Step 5: Say it when memory is short.** An error of `Ram::new` in `boot.rs` becomes `{N} MiB of memory for the machine are not there: {e}. --memory asks for less`, on both systems.
- [ ] **Step 6: Run the tests on Windows from WSL,** which starts Windows programs by itself: `cargo test --release --target x86_64-pc-windows-gnu -p sphyrna-host -p sphyrna-mem -p sphyrna-machine --lib -- --skip net`. Expected: all pass, with the disk tests of `block.rs` and `overlay.rs` and those of `uefi`.
- [ ] **Step 7: Run** `cargo test --release --workspace` on Linux. Expected: all pass.
- [ ] **Step 8: Commit** `"The parts of a machine build on Windows, with memory and disks"`

---

### Task 6: The terminal on Windows

**Files:**
- Modify: `crates/sphyrna-host/src/terminal.rs`

**Interfaces**
- Consumes and produces: the functions of `terminal` from Task 2. New: `fn whole(b: &[u8]) -> usize`, how many bytes from the front are no unfinished UTF-8 character. Built on both systems.

- [ ] **Step 1: Write the test:**

```rust
#[test] fn characters_are_not_cut() {
    for (b, n) in [(&b"ab"[..], 2), ("aü".as_bytes(), 3), (&"aü".as_bytes()[..2], 1), (&"─".as_bytes()[..2], 0), (b"\xff\xfe", 2), (b"", 0)] { assert_eq!(whole(b), n, "{b:?}") }
}
```

- [ ] **Step 2: Run** `cargo test -p sphyrna-host whole`. Expected: does not compile. Implement `whole`. Run again: passes.
- [ ] **Step 3: Implement for Windows.**
  - `raw`: if standard input is a console, switch off `ENABLE_LINE_INPUT`, `ENABLE_ECHO_INPUT` and `ENABLE_PROCESSED_INPUT` and switch on `ENABLE_VIRTUAL_TERMINAL_INPUT`. If standard output is one, switch on `ENABLE_VIRTUAL_TERMINAL_PROCESSING` and `DISABLE_NEWLINE_AUTO_RETURN`, and `SetConsoleOutputCP(65001)`. Keep what was before.
  - `read`: `ReadConsoleW` for a console, where half a surrogate pair waits for the next call; `ReadFile` otherwise. A broken pipe is the end.
  - `write`: `WriteFile`. To a console only what `whole` allows; the rest waits for the next call. To a pipe or file every byte as it is.
  - `restore`: puts back both modes and the code page. `SetConsoleCtrlHandler` calls it when the window is closed.
  - `lines`: the height of the window from `GetConsoleScreenBufferInfo`, not that of the buffer.
- [ ] **Step 4: Test a pipe on Windows:** an ignored test `bytes_go_through` writes all 256 bytes with `write`; run it as a child of another test that compares its output. Expected: the same 256 bytes, no `\r` added.
- [ ] **Step 5: Run** the command of Task 5, Step 6. Expected: all pass.
- [ ] **Step 6: Commit** `"The terminal on Windows"`

---

### Task 7: The network on Windows

**Files:**
- Create: `crates/sphyrna-host/src/net/windows.rs`
- Modify: `crates/sphyrna-host/src/names.rs`, `net/mod.rs`

**Interfaces**
- Consumes: the interface of Task 4, without changes. Its tests are the tests of this task.

- [ ] **Step 1: Run** the tests of Task 4 on Windows: `cargo test --target x86_64-pc-windows-gnu -p sphyrna-host net`. Expected: FAIL with `Unsupported`.
- [ ] **Step 2: Implement `Waiter`** with `polling::Poller`, one report at a time (oneshot). It keeps for each id the socket and which directions are wanted. A report ends all wishes of its socket, so the direction that was not reported is asked for again at once; the reported one only by `again`.
  An error or the end of a connection counts as input and output. Dropping a `Watched` takes the socket out *before* it is closed.
- [ ] **Step 3: Implement `Stream`.** It has a buffer with what was received and not discarded, and the place of the next `peek`. `peek` gives from the buffer first, and only if that is empty receives up to the size of the request into it. `send` and `peek` call `again` on `WouldBlock`.
  The end and errors come after the data in the buffer.
- [ ] **Step 4: Implement `udp` and `names::server`.** `udp` switches off `SIO_UDP_CONNRESET`. `server` is the first IPv4 name server of an adapter that is up and has a gateway, by `GetAdaptersAddresses`; the one with the lowest metric.
- [ ] **Step 5: Write a test** for both systems in `net/mod.rs`:

```rust
#[test] fn a_closed_port_is_no_end_for_udp() {
    let s = udp().unwrap();
    let gone = { let t = UdpSocket::bind("127.0.0.1:0").unwrap(); t.local_addr().unwrap() };
    s.send_to(b"x", gone).unwrap(); std::thread::sleep(Duration::from_millis(100));
    let mut b = [0; 9]; assert_eq!(s.recv_from(&mut b).unwrap_err().kind(), ErrorKind::WouldBlock);
}
```

  On Linux the error of an unconnected socket is not reported either, so it passes there from the start.
- [ ] **Step 6: Run on Windows** the command of Task 5, Step 6, now without `-- --skip net`. Expected: all pass, with the tests of `Nat` in `sphyrna-machine`, apart from those for Unix sockets, which become `cfg(unix)`.
- [ ] **Step 7: Commit** `"The network on Windows"`

---

### Task 8: What the engine needs, without Windows

**Files:**
- Create: `crates/sphyrna-machine/src/pc/cpuid.rs`, `crates/sphyrna-whpx/Cargo.toml`, `src/lib.rs`, `src/mmio.rs`
- Modify: `crates/sphyrna-machine/src/pc/mod.rs`, `crates/sphyrna-kvm/src/pc.rs`

**Interfaces, produced:**

```rust
// sphyrna_machine::pc
pub type cpuid::Leaf = [u32; 10];  pub fn cpuid::describe(leaves: &mut Vec<Leaf>, n: u32, all: u32);      // moved with its test
pub use apic::Message;
/// A machine whose local APICs are somebody else's work, but not the I/O APIC.
pub fn Machine::with_board(memory: u64, processors: usize, send: Box<dyn FnMut(Message) + Send>) -> io::Result<Machine>;
// sphyrna_whpx::mmio
#[derive(Debug, PartialEq, Clone, Copy)] pub struct Register { pub number: u8, pub high: bool }           // as in instructions: 0 is rax, 1 rcx, 2 rdx, 3 rbx, 4 rsp ...; `high`: ah to bh
#[derive(Debug, PartialEq, Clone, Copy)] pub enum What { Read { to: Register, width: u8, signed: bool }, Write(Register), WriteNumber(u64) }
#[derive(Debug, PartialEq, Clone, Copy)] pub struct Access { pub length: u8, pub size: u8, pub what: What }
pub fn take_apart(b: &[u8], bits: u32) -> Option<Access>;                       // None: not one of these forms
pub fn put(old: u64, to: Register, width: u8, v: u64) -> u64;                   // 4 bytes clear the upper half, 1 and 2 keep the rest
#[derive(Debug, PartialEq)] pub struct Control { pub kind: u32, pub logical: bool, pub to: u32, pub vector: u32 }
pub fn control(m: Message) -> Control;                                          // always an edge
```

`size` is that of the access to the device, `width` that of the register.

- [ ] **Step 1: Write the tests** in `mmio.rs`:

```rust
#[test] fn forms_of_mov() {
    let r = |number| Register { number, high: false };
    for (b, bits, a) in [
        (&[0x89, 0x07][..], 64, Access { length: 2, size: 4, what: What::Write(r(0)) }),                                                     // mov [rdi], eax
        (&[0x45, 0x8b, 0x4e, 0x60], 64, Access { length: 4, size: 4, what: What::Read { to: r(9), width: 4, signed: false } }),              // mov r9d, [r14 + 0x60]
        (&[0x88, 0x27], 64, Access { length: 2, size: 1, what: What::Write(Register { number: 0, high: true }) }),                           // mov [rdi], ah
        (&[0xc7, 0x47, 0x50, 1, 0, 0, 0], 64, Access { length: 7, size: 4, what: What::WriteNumber(1) }),                                    // mov dword [rdi + 0x50], 1
        (&[0x0f, 0xb6, 0x07], 64, Access { length: 3, size: 1, what: What::Read { to: r(0), width: 4, signed: false } }),                    // movzx eax, byte [rdi]
        (&[0x48, 0x0f, 0xbe, 0x07], 64, Access { length: 4, size: 1, what: What::Read { to: r(0), width: 8, signed: true } }),               // movsx rax, byte [rdi]
        (&[0x66, 0xa3, 0, 0x90], 16, Access { length: 4, size: 4, what: What::Write(r(0)) }),                                                // mov [0x9000], eax
    ] { assert_eq!(take_apart(b, bits), Some(a), "{b:x?}") }
    for b in [&[0xf3, 0xa4][..], &[0x01, 0x07], &[0x89], &[]] { assert_eq!(take_apart(b, 64), None, "{b:x?}") }                              // rep movsb, add, cut off, nothing
}
#[test] fn registers() {
    let r = |high| Register { number: 0, high };
    assert_eq!([put(!0, r(false), 4, 5), put(!0, r(false), 2, 5), put(!0, r(false), 1, 5), put(!0, r(true), 1, 5), put(!0, r(false), 8, 5)], [5, !0xffff | 5, !0xff | 5, !0xff00 | 0x500, 5]);
}
#[test] fn interrupts() {
    assert_eq!(control(Message(0x0300_0000_0000_0041)), Control { kind: 0, logical: false, to: 3, vector: 0x41 });
    assert_eq!(control(Message(0xff00_0000_0000_0931)), Control { kind: 1, logical: true, to: 0xff, vector: 0x31 });
}
```

  And in `pc/mod.rs`: `a_board_without_processors`: a machine by `with_board` whose `send` fills a list. Write `0x10 + 2 * 4` and then `0x41` to the I/O APIC at 0xfec00000 and 0xfec00010, raise pin 4, and the list is `[Message(0x41)]`; while the pin is masked it stays empty.
- [ ] **Step 2: Run** `cargo test -p sphyrna-whpx -p sphyrna-machine`. Expected: does not compile.
- [ ] **Step 3: Implement.** `take_apart` uses the decoder of `iced-x86`. `Carrier` gets a third kind, `Messages`, and `Machine::send` and `raise` serve it.
- [ ] **Step 4: Run** the same, and `cargo test -p sphyrna-kvm`. Expected: all pass.
- [ ] **Step 5: Commit** `"What an engine without KVM's help needs: instructions taken apart, and interrupts as messages"`

---

### Task 9: The engine

**Files:**
- Create: `crates/sphyrna-whpx/src/api.rs`, `src/vm.rs`
- Modify: `crates/sphyrna/Cargo.toml`, `crates/sphyrna/src/engine/native.rs`

**Interfaces**
- Consumes: Task 8, and the answers of Task 1
- Produces, for Windows on x86-64:

```rust
pub struct sphyrna_whpx::Vm;
impl Vm {
    pub fn new(processors: usize) -> io::Result<Vm>;
    pub fn send(&self) -> io::Result<Box<dyn FnMut(Message) + Send>>;
    pub fn run(self, m: Machine, start: Start) -> io::Result<End>;
}
pub(crate) fn api::get() -> io::Result<&'static Api>;        // pointers to the functions, loaded once from System32
```

- [ ] **Step 1: Write the test** `a_small_guest` in `vm.rs`: the code, page tables and assertions of the one in `crates/sphyrna-kvm/src/pc.rs`, without the last (MSR 0x1a0) and its instructions. A thread ends the process after 20 s. Without WHPX it prints `not tested:` and the reason.
- [ ] **Step 2: Write the test** `messages` in `api.rs`, for `fn trouble(dll: bool, present: bool) -> Option<String>`:

```rust
assert_eq!(trouble(true, true), None);
assert!(trouble(false, false).unwrap().starts_with("Windows Hypervisor Platform is switched off. Switch it on as an administrator, and restart Windows:\n    dism /online /enable-feature /featurename:HypervisorPlatform /all"));
assert_eq!(trouble(true, false).unwrap(), "the hypervisor of Windows does not run. Virtualization may be switched off in the computer's firmware, or this is a machine in a machine that does not allow it");
```

- [ ] **Step 3: Run** `cargo test --target x86_64-pc-windows-gnu -p sphyrna-whpx`. Expected: does not compile.
- [ ] **Step 4: Implement `api.rs`:** `LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_SYSTEM32` for `WinHvPlatform.dll`, and for `WinHvEmulation.dll` on its first use. Types come from `windows-sys` (`Win32_System_Hypervisor`), and none of its functions are called, as they would be linked.
- [ ] **Step 5: Implement `vm.rs`,** in the shape of `pc.rs` of `sphyrna-kvm`: a thread for each processor, and a main loop that sleeps in `Kick` and calls `poll`.
  - Properties, the start of processors, `cpuid` and the clock: as Task 1 found.
  - Start: the registers of `Processor::start` in `pc.rs`, and the MSRs 0x2ff and 0x1a0 if WHPX allows them.
  - Port: size, direction and `rax` are in the exit. Memory: `take_apart` with the bytes in the exit. A write at offset 0x50 of a virtio window (0xd000_0000 and up, one page each) does not read the register, and passes 0.
  - Strings, `None` from `take_apart` and exits without bytes: `WinHvEmulation.dll`, with the same functions of `Machine`.
  - Cancelled: look whether the machine is over, else go on. Unrecoverable exception: `End::Reset`. Any other reason: an error `the hypervisor stopped with reason {reason:#x} at {rip:#x}`.
  - The end: cancel all processors, join for at most 2 s, then delete the partition; if they do not come back, `eprintln!` that and leave the partition.
- [ ] **Step 6: Run** `cargo test --target x86_64-pc-windows-gnu -p sphyrna-whpx`. Expected: 5 pass. `powershell.exe -NoProfile -Command "Get-Process sphyrna*"` finds nothing afterwards.
- [ ] **Step 7: Compare with Microsoft's decoder.** A test `as_microsoft_does`: a guest runs each form from `forms_of_mov` against a device that logs address, size and value, once with `take_apart` and once with a switch that always takes `WinHvEmulation.dll`. Both logs and the registers afterwards are equal.
- [ ] **Step 8: Use it** in `engine/native.rs`: on Windows `Vm` comes from `sphyrna_whpx` and the machine from `Machine::with_board`. Errors begin with `hypervisor:` instead of `KVM:` and do not name `--interp`.
- [ ] **Step 9: Commit** `"Windows' hypervisor runs the processors"`

---

### Task 10: A Linux kernel says something

**Files:**
- Create: `tests/machine/windows.py`
- Modify: whatever the kernel finds

**Interfaces**
- Produces, in `windows.py`: `WINDOWS: bool` (`SPHYRNA` ends with `.exe`), `path(p: str) -> str` (by `wslpath -w`; the same path on Linux), `work() -> str` (a directory on a disk of Windows, `WORK` or `/mnt/c/Users/Public/sphyrna-tests`), and `left_over() -> list[int]` (processes `sphyrna.exe`).

- [ ] **Step 1: Write a small boot test** `tests/machine/windows.py boot`: it boots the kernel of `ubuntu_kernel("amd64")` and `console=ttyS0 rdinit=/test`. The initrd is that of Alpine's CD (`from_cd` in `image.py`, which moves to `download.py`), and behind it a second archive (cpio, `newc`, made in Python) with one executable file `/test`:
  `#!/bin/busybox sh`, then `/bin/busybox mount -t proc proc /proc`, and `nproc`, `dmesg | grep -i tsc` and `poweroff -f`, each by `/bin/busybox`. Linux unpacks both. Limit: 60 s.
  Checks: `nproc` is `CPUS`; exit code 0; no line with `unstable` or `calibration failed`; `left_over()` is empty.
- [ ] **Step 2: Run** `CPUS=1 SPHYRNA=$PWD/target/x86_64-pc-windows-gnu/release/sphyrna.exe tests/machine/windows.py boot` and repair the engine until it passes.
- [ ] **Step 3: The same with** `CPUS=4` and then `CPUS=32`. Expected: passes, `nproc` is 4 and 32.
- [ ] **Step 4: The clock:** `windows.py clock` lets the guest print `date +%s.%N` twice, 30 s of the host's clock apart. Expected: a difference below 30 ms.
- [ ] **Step 5: Commit** `"Linux boots on Windows, with several processors"`

---

### Task 11: Disks, firmware and terminal in whole machines

**Files:**
- Modify: `tests/machine/image.py`, `tests/machine/windows.py`, `crates/sphyrna/src/boot.rs` (tests), and whatever is found

**Interfaces**
- Consumes: `windows.path`, `windows.work`

- [ ] **Step 1: Write the test** of paths in `boot.rs`:

```rust
assert!(matches!(path_of(r"C:\Meine Bücher\ubuntu 1.raw,temporary"), (r"C:\Meine Bücher\ubuntu 1.raw", Some(Access::Temporary))));
assert!(matches!(path_of(r"C:\a,b.raw"), (r"C:\a,b.raw", None)));
```

- [ ] **Step 2: Let `image.py` start `sphyrna.exe`:** images in `windows.work()`, paths through `windows.path`, and `own_address()` unchanged. It uses a terminal of WSL, which gives Windows programs a console.
- [ ] **Step 3: Run** `SPHYRNA=…/sphyrna.exe tests/machine/image.py alpine`. Expected: `ok` for the boot loader, the login and a shell. The network comes in Task 12, so this task may end at "the network".
- [ ] **Step 4: Run it with the image** in a directory named `Meine Bücher 1`, and with `OPTIONS="--cpus 4"`. Expected: the same.
- [ ] **Step 5: A disk that keeps its data:** `windows.py flush`: the guest writes 64 MiB to a raw disk, calls `sync` and says so; then the test closes the program with `taskkill.exe /PID N` without `/F`, and after 5 s with it. The file has the data, and `left_over()` is empty.
- [ ] **Step 6: Ask Andrei to look** at Alpine in Windows Terminal and in the old console: the screen, arrow keys, `ü`, Ctrl-C reaches the guest, Ctrl-A s, Ctrl-A x, a usable shell afterwards, and a window that is closed while the machine runs.
- [ ] **Step 7: Commit** `"Images boot on Windows with their own boot loader"`

---

### Task 12: The network in whole machines

**Files:**
- Modify: `tests/machine/run.py`, `tests/machine/windows.py`, and whatever is found

**Interfaces**
- Produces, in `windows.py`: `through(port: int, data: bytes) -> bytes`, a connection to 127.0.0.1 of *Windows* that sends, shuts down and reads the answer, with a script for `powershell.exe`. From WSL that address is another one.

- [ ] **Step 1: Let `run.py` start `sphyrna.exe`:** disks in `windows.work()`, paths through `windows.path`, and `--forward PORT=77` with a free port instead of the socket `./door`, visited with `windows.through`.
- [ ] **Step 2: Run** `SPHYRNA=…/sphyrna.exe tests/machine/run.py x86-64`. Expected: all checks pass, as many as on Linux.
- [ ] **Step 3: With four processors,** and `tests/processors.c` and `tests/litmus.c` as `PROGRAMS`, as in the job `machine` in `ci.yml`. Expected: all pass.
- [ ] **Step 4: Run** `image.py alpine` to its end, and `image.py x86-64` (Ubuntu's small CD). Expected: `ok      the end` for the first, the menu of versions for the second.
- [ ] **Step 5: Sleep.** Ask Andrei to let the computer sleep for a minute while `wget` in a guest loads a large file. Expected: the machine answers afterwards, a new download works, Ctrl-A x ends it. What its clock says then goes into STATUS.md.
- [ ] **Step 6: Commit** `"The network of machines on Windows, tested as on Linux"`

---

### Task 13: Fast enough?

**Files:**
- Modify: `tests/bench/machines_host_x86-64.py`, `crates/sphyrna-machine/src/{virtio,pc}/mod.rs`, `crates/sphyrna-whpx/src/vm.rs`, `docs/STATUS.md`

**Interfaces**
- Produces: `Machine::watch(&mut self)`: from now on a request does not ask to be told about the next one. `Machine::look(&mut self) -> bool`: does what waits without asking either, and says whether there was anything. `poll` asks again, as now.

- [ ] **Step 1: Add an engine `wsl`** to the benchmark: the same jobs in WSL itself, without `boot`, in `systemd-run --scope -p MemoryMax=4G` and pinned to as many processors as the machine has. Files of both are on the same disk of the computer: those of WSL in its own file system, the image for `sphyrna.exe` on `C:`.
  The 1 GB for `network` comes from Windows for both: a `TcpListener` in `powershell.exe` that sends zeros in pieces of 1 MiB. If the firewall keeps WSL out, ask Andrei before any rule is made.
- [ ] **Step 2: Measure first,** five rounds, eight processors, nothing else running. Write the table into STATUS.md, with the goals of the spec: loop, 7-Zip and kernel at most 5 % slower than WSL2; 2000 programs at most 10 %; disk and network not slower; boot at most 5 s. An idle machine: below 1 % of one processor over 30 s.
- [ ] **Step 3: Write the test** for `look` in `virtio/mod.rs`: with `EVENT_INDEX`, after `look` the index at the end of the used ring is the old one, and after `work` it is that of the next request. A request that comes between the last `look` and `work` is done by `work`.
- [ ] **Step 4: Implement the watching:** the engine calls `watch`. A processor that brings a request does the work and wakes the main thread, which calls `look` for 50 µs after the last work and then `poll`. Its budget is that of `Budget` in `kick.rs`: three times as long as there was work.
- [ ] **Step 5: Measure again,** and keep it only if `disk`, `network` or `programs` gain more than the runs differ from each other, and idle stays below 1 %. Otherwise take it out, and say so in STATUS.md.
- [ ] **Step 6: Only for a goal that is missed,** one change at a time, each measured alone, in this order:
  1. the number of pieces from which a buffer is used in `Image` (2, 8, 32, 128)
  2. the page of a virtio window mapped for reading only, with its registers kept up to date at each write, so that only writes stop the guest
  3. large pages for the guest's memory, if the user has the right for them
- [ ] **Step 7: Goals that are still missed** go to Andrei with the numbers, before the release.
- [ ] **Step 8: Commit** `"Machines on Windows, compared with WSL2"`

---

### Task 14: CI, the package and the documents

**Files:**
- Modify: `.github/workflows/ci.yml`, `README.md`, `docs/{STATUS,MODULES,NETWORK}.md`
- Create: `packaging/windows/{build.sh,sphyrna.iss,test.sh,Dockerfile}`

**Interfaces**
- Produces: `dist/sphyrna-$VERSION-windows-x86_64.zip` with `sphyrna.exe`, `LICENSE` and `README.md`, and `dist/sphyrna-$VERSION-windows-x86_64-setup.exe`.

- [ ] **Step 1: A job `windows`** on `windows-latest`: `cargo test --release --locked --target x86_64-pc-windows-gnu -p sphyrna-host -p sphyrna-mem -p sphyrna-machine -p sphyrna-whpx --lib`, then `-p sphyrna --lib`, with `RUSTFLAGS: -D warnings`. Then it builds the zip and keeps it as the artifact `windows-amd64`.
- [ ] **Step 2: Find out about WHPX there.** The output says `not tested:` or that `a_small_guest` ran. If it runs, add a job that boots the kernel of Task 10 with the artifact. If not, STATUS.md says that whole machines on Windows are tested by hand before a release, with the commands of Tasks 10 to 12.
- [ ] **Step 3: Write `packaging/windows/build.sh`:** builds on Linux with mingw in the container of `dev/`, strips, zips, and checks with `x86_64-w64-mingw32-objdump -p` that the program needs only DLLs of Windows and that `WinHvPlatform.dll` is not among them. Expected: `kernel32.dll`, `ws2_32.dll` and the like, no `libgcc` or `libwinpthread`.
- [ ] **Step 4: The installer,** with Inno Setup 7, in `sphyrna.iss`: `ArchitecturesAllowed=x64os`, `ArchitecturesInstallIn64BitMode=x64os` (an arm64 computer translates an x86-64 program, which then has no hypervisor), `PrivilegesRequired=lowest`,
  `PrivilegesRequiredOverridesAllowed=dialog commandline`, `DefaultDirName={autopf}\sphyrna`, `ChangesEnvironment=yes`, an `AppId` that never changes. Version and folder come by `/D`.
  A task `path` (on) adds the folder to the `PATH` of the user, or of the computer if installed for all, unless it is there, and keeps the kind of the registry value; the uninstaller removes only that entry.
  A task `platform`, shown only if `{sys}\WinHvPlatform.dll` is missing, runs `dism.exe /Online /Enable-Feature /FeatureName:HypervisorPlatform /All /NoRestart` as administrator and then asks for a restart.
- [ ] **Step 5: Test the installer** with `test.sh`, in Wine in the container and in CI on `windows-latest`, first red without `sphyrna.iss`: install with `/VERYSILENT /CURRENTUSER /DIR=` a folder with a space; `sphyrna --version` works from a new `PATH`;
  install again: the `PATH` has one entry; uninstall: folder and entry are gone, and the `PATH` is the same as before, byte for byte. On Andrei's Windows only after asking, as it changes their `PATH`.
- [ ] **Step 5a: The release** gets both files: `needs` has `windows`, its artifact is downloaded too, and the number of files becomes 18.
- [ ] **Step 5b: The documents.** README: the table of hosts, *Install* with the installer and the zip, the `dism` line, and that Windows may warn about a program without a signature. STATUS.md: what was tested, the numbers, known gaps (what comes later, one name server read at the start, no Unix sockets, no graphics). MODULES.md: `sphyrna-host` and `sphyrna-whpx`. NETWORK.md: that `--bridge` is for Linux.
- [ ] **Step 6: Run everything once more:** the tests on Linux, those on Windows, `windows.py boot`, `image.py alpine` and `run.py x86-64` with the program from the zip. Expected: all pass.
- [ ] **Step 7: Commit** `"A package for Windows, and what it can do"`

---

## After this plan: arm64 Windows

Andrei wants every kind of package for arm64 and x86-64. `.deb` and `.rpm` are. For Windows this plan makes x86-64; arm64 needs a program of its own first, and gets a design and a plan of its own.
See *arm64 Windows* in the spec.
