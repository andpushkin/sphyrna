//! Measures the costs the design depends on, on an arm64 Linux host:
//! 1. x86 memory ordering: plain, LDAPR/STLR, and DMB fences.
//! 2. address translation: direct access against a software TLB lookup.
//! 3. filling the page table from user space: SIGSEGV + mmap, and munmap.
use std::arch::asm;
use std::time::Instant;

const N: u64 = 10_000_000;
const PAGE: usize = 4096;

fn pin(cpu: usize) {
    unsafe {
        let mut s: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(cpu, &mut s);
        if libc::sched_setaffinity(0, std::mem::size_of_val(&s), &s) != 0 {
            eprintln!("could not pin to cpu {cpu}");
        }
    }
}

/// Best of 7 runs, ns per iteration.
fn best(iters: u64, mut f: impl FnMut()) -> f64 {
    (0..7).map(|_| { let t = Instant::now(); f(); t.elapsed().as_nanos() as f64 / iters as f64 })
        .fold(f64::MAX, f64::min)
}

/// One iteration: 2 loads, 1 store, 4 ALU operations; walks a 16 KiB buffer (L1).
macro_rules! kernel {
    ($name:ident, $ld1:literal, $ld2:literal, $st:literal) => {
        #[inline(never)]
        fn $name(buf: *mut u8, n: u64) {
            unsafe {
                asm!(
                    "2:",
                    "add {p}, {b}, {o}",
                    "add {q}, {p}, #64",
                    $ld1, $ld2,
                    "add {x}, {x}, {y}",
                    "eor {x}, {x}, {n}",
                    $st,
                    "add {o}, {o}, #8",
                    "and {o}, {o}, #0x3fff",
                    "subs {n}, {n}, #1",
                    "b.ne 2b",
                    b = in(reg) buf, n = inout(reg) n => _, o = inout(reg) 0u64 => _,
                    p = out(reg) _, q = out(reg) _, x = out(reg) _, y = out(reg) _,
                );
            }
        }
    };
}
kernel!(plain, "ldr {x}, [{p}]", "ldr {y}, [{q}]", "str {x}, [{p}]");
kernel!(rcpc, ".arch_extension rcpc\nldapr {x}, [{p}]", "ldapr {y}, [{q}]", "stlr {x}, [{p}]");
kernel!(fences, "ldr {x}, [{p}]\ndmb ishld", "ldr {y}, [{q}]\ndmb ishld", "dmb ish\nstr {x}, [{p}]");

/// The same shape with 16-byte SSE-like accesses.
macro_rules! vkernel {
    ($name:ident, $ld1:literal, $ld2:literal, $st:literal) => {
        #[inline(never)]
        fn $name(buf: *mut u8, n: u64) {
            unsafe {
                asm!(
                    ".arch_extension rcpc",
                    "2:",
                    "add {p}, {b}, {o}",
                    "add {q}, {p}, #64",
                    $ld1, $ld2,
                    "add v0.2d, v0.2d, v1.2d",
                    "eor v0.16b, v0.16b, v1.16b",
                    $st,
                    "add {o}, {o}, #16",
                    "and {o}, {o}, #0x3fff",
                    "subs {n}, {n}, #1",
                    "b.ne 2b",
                    b = in(reg) buf, n = inout(reg) n => _, o = inout(reg) 0u64 => _,
                    p = out(reg) _, q = out(reg) _, out("x9") _, out("x10") _, out("x11") _,
                    out("v0") _, out("v1") _,
                );
            }
        }
    };
}
vkernel!(vplain, "ldr q0, [{p}]", "ldr q1, [{q}]", "str q0, [{p}]");
vkernel!(vpairs,
    "add x11, {p}, #8\nldapr x9, [{p}]\nldapr x10, [x11]\nfmov d0, x9\nmov v0.d[1], x10",
    "add x11, {q}, #8\nldapr x9, [{q}]\nldapr x10, [x11]\nfmov d1, x9\nmov v1.d[1], x10",
    "add x11, {p}, #8\nfmov x9, d0\nmov x10, v0.d[1]\nstlr x9, [{p}]\nstlr x10, [x11]");
vkernel!(vfences, "ldr q0, [{p}]\ndmb ishld", "ldr q1, [{q}]\ndmb ishld", "dmb ish\nstr q0, [{p}]");

/// The same work, each access through a QEMU-style TLB lookup:
/// index, load the tag and the addend, compare, branch, access.
#[inline(never)]
fn softmmu(tlb: *const [u64; 4], base: u64, n: u64) {
    macro_rules! look { ($a:literal) => { concat!(
        "ubfx {i}, ", $a, ", #12, #8\n", "add {i}, {t}, {i}, lsl #5\n",
        "ldp {g}, {d}, [{i}]\n", "and {m}, ", $a, ", #0xfffffffffffff007\n",
        "cmp {g}, {m}\n", "b.ne 9f\n") } }
    unsafe {
        asm!(
            "2:",
            "add {p}, {b}, {o}",
            "add {q}, {p}, #64",
            look!("{p}"), "ldr {x}, [{p}, {d}]",
            look!("{q}"), "ldr {y}, [{q}, {d}]",
            "add {x}, {x}, {y}",
            "eor {x}, {x}, {n}",
            look!("{p}"), "str {x}, [{p}, {d}]",
            "add {o}, {o}, #8",
            "and {o}, {o}, #0x3fff",
            "subs {n}, {n}, #1",
            "b.ne 2b",
            "b 3f",
            "9: brk #1",
            "3:",
            t = in(reg) tlb, b = in(reg) base, n = inout(reg) n => _, o = inout(reg) 0u64 => _,
            p = out(reg) _, q = out(reg) _, x = out(reg) _, y = out(reg) _,
            i = out(reg) _, g = out(reg) _, d = out(reg) _, m = out(reg) _,
        );
    }
}

static mut FD: i32 = 0;
static mut VIEW: usize = 0;
extern "C" fn on_segv(_: i32, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    unsafe {
        let a = (*info).si_addr() as usize & !(PAGE - 1);
        let r = libc::mmap(a as _, PAGE, libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_FIXED, FD, (a - VIEW) as i64);
        if r == libc::MAP_FAILED { libc::_exit(3) }
    }
}

/// A signal and nothing else: the handler steps over the faulting load.
extern "C" fn on_segv_skip(_: i32, _: *mut libc::siginfo_t, c: *mut libc::c_void) {
    unsafe { (*(c as *mut libc::ucontext_t)).uc_mcontext.pc += 4 }
}

fn signal_only() -> f64 {
    const K: u64 = 20_000;
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_segv_skip as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO;
        libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut());
        let bad = libc::mmap(std::ptr::null_mut(), PAGE, 0, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
        best(K, || for _ in 0..K { asm!("ldr {x}, [{b}]", b = in(reg) bad, x = out(reg) _) })
    }
}

/// Mapping without a fault, `run` neighbouring pages per call; ns per page.
fn mmap_ahead(run: usize) -> f64 {
    const PAGES: usize = 8192;
    unsafe {
        let len = PAGES * PAGE;
        let fd = libc::memfd_create(c"ram2".as_ptr(), 0);
        assert_eq!(libc::ftruncate(fd, len as i64), 0);
        let ram = libc::mmap(std::ptr::null_mut(), len, 3, libc::MAP_SHARED, fd, 0) as *mut u8;
        std::ptr::write_bytes(ram, 1, len);
        let view = libc::mmap(std::ptr::null_mut(), len, 0, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) as usize;
        let mut b = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for i in (0..PAGES).step_by(2 * run) {
                let r = libc::mmap((view + i * PAGE) as _, run * PAGE, 3,
                    libc::MAP_SHARED | libc::MAP_FIXED | libc::MAP_POPULATE, fd, (i * PAGE) as i64);
                assert_ne!(r, libc::MAP_FAILED);
            }
            b = b.min(t.elapsed().as_nanos() as f64 / (PAGES / 2) as f64);
            libc::mmap(view as _, len, 0, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED, -1, 0);
        }
        b
    }
}

fn faults() -> (f64, f64) {
    const PAGES: usize = 8192;
    unsafe {
        let len = PAGES * PAGE;
        FD = libc::memfd_create(c"ram".as_ptr(), 0);
        assert_eq!(libc::ftruncate(FD, len as i64), 0);
        // Fill the RAM first, so that only the mapping is measured.
        let ram = libc::mmap(std::ptr::null_mut(), len, 3, libc::MAP_SHARED, FD, 0) as *mut u8;
        std::ptr::write_bytes(ram, 1, len);
        VIEW = libc::mmap(std::ptr::null_mut(), len, 0, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) as usize;
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_segv as *const () as usize;
        sa.sa_flags = libc::SA_SIGINFO;
        libc::sigaction(libc::SIGSEGV, &sa, std::ptr::null_mut());
        let (mut fill, mut flush) = (f64::MAX, f64::MAX);
        for _ in 0..7 {
            let t = Instant::now();
            // Every second page, so that the kernel cannot merge neighbours.
            for i in (0..PAGES).step_by(2) { std::ptr::read_volatile((VIEW + i * PAGE) as *const u8); }
            fill = fill.min(t.elapsed().as_nanos() as f64 / (PAGES / 2) as f64);
            let t = Instant::now();
            libc::mmap(VIEW as _, len, 0, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED, -1, 0);
            flush = flush.min(t.elapsed().as_nanos() as f64 / (PAGES / 2) as f64);
        }
        (fill, flush)
    }
}

fn main() {
    let cpu = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(7);
    pin(cpu);
    let layout = std::alloc::Layout::from_size_align(1 << 16, 1 << 16).unwrap();
    let buf = unsafe { std::alloc::alloc_zeroed(layout) };
    println!("cpu {cpu}, ns per iteration of 2 loads + 1 store, L1 hits");
    let p = best(N, || plain(buf, N));
    println!("  plain              {p:.2}  1.00x");
    let r = best(N, || rcpc(buf, N));
    println!("  LDAPR/STLR         {r:.2}  {:.2}x", r / p);
    let f = best(N, || fences(buf, N));
    println!("  DMB fences         {f:.2}  {:.2}x", f / p);
    let mut tlb = vec![[0u64; 4]; 256];
    let base = 0x40_0000u64;
    for i in 0..5u64 {
        let va = base + i * PAGE as u64;
        tlb[(va >> 12 & 255) as usize] = [va, (buf as u64).wrapping_sub(base), 0, 0];
    }
    let s = best(N, || softmmu(tlb.as_ptr(), base, N));
    println!("  software TLB       {s:.2}  {:.2}x", s / p);
    let vp = best(N, || vplain(buf, N));
    println!("  16-byte plain      {vp:.2}  1.00x");
    let v = best(N, || vpairs(buf, N));
    println!("  16-byte as LDAPR/STLR pairs  {v:.2}  {:.2}x", v / vp);
    let v = best(N, || vfences(buf, N));
    println!("  16-byte DMB fences {v:.2}  {:.2}x", v / vp);
    println!("  SIGSEGV round trip alone     {:.0} ns", signal_only());
    println!("  mmap ahead of use, 1 page    {:.0} ns per page", mmap_ahead(1));
    println!("  mmap ahead of use, 16 pages  {:.0} ns per page", mmap_ahead(16));
    let (fill, flush) = faults();
    println!("  page fill by SIGSEGV + mmap  {fill:.0} ns per page");
    println!("  dropping the whole view      {flush:.0} ns per mapped page");
}
