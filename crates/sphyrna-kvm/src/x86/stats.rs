//! Where the time of an arm64 machine goes, for whoever wants to make it faster. Only with the feature `stats`, since counting costs time too.
use super::Map;
use sphyrna_arm::Cpu;
use std::cell::UnsafeCell;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub const ON: bool = cfg!(feature = "stats");

/// Fields of `Cpu::jit` that translated code counts in, one for programs and one for the kernel: blocks that ran, and jumps to an address in a register.
pub const BLOCKS: usize = 24;
pub const LOOKUPS: usize = 26;
/// The same for instructions in these blocks, though a block may be left before its end. The second is two further.
pub const INSTRUCTIONS: usize = 19;
/// Of these, for programs only: jumps to another page, the same with a condition, returns, and those that go anywhere.
pub const FAR: usize = 28;
pub const FAR_IF: usize = 29;
pub const RETURNS: usize = 30;
pub const OTHERS: usize = 31;

/// Exceptions, by whether they filled a page table.
const FILL: usize = 8;
const FAULT: usize = 9;
const REASONS: [&str; 10] = ["lookup", "interpret", "link", "poll", "stale", "missing", "", "", "page tables", "other exceptions"];

#[derive(Default)]
struct Stats {
    start: u64,
    /// Cycles in translated code, for programs and for the kernel.
    inside: [u64; 2],
    /// Exits and the cycles until translated code runs again, by the reason.
    outside: [[(u64, u64); 10]; 2],
    last: (u64, usize, usize),
    /// Interpreted instructions without their registers: how many, and cycles.
    kinds: Map<u32, (u64, u64)>,
    kind: u32,
    interpreted: u64,
    /// Blocks made, instructions in them, bytes, and cycles.
    made: [u64; 4],
    flushes: u64,
    filled: bool,
    /// How many of the signals were answered.
    asked: u64,
}
thread_local! {
    /// Each processor counts for itself.
    static STATS: ManuallyDrop<UnsafeCell<Option<Stats>>> = const { ManuallyDrop::new(UnsafeCell::new(None)) };
}
// SAFETY: it stays as long as the thread, and no reference is kept.
fn stats() -> &'static mut Stats { unsafe { (*STATS.with(|s| s.get())).get_or_insert_with(|| Stats { start: now(), asked: ASKED.load(Relaxed), ..Stats::default() }) } }

// SAFETY: every processor has it.
#[allow(unused_unsafe)]
pub fn now() -> u64 { if ON { unsafe { std::arch::x86_64::_rdtsc() } } else { 0 } }

/// Translated code is about to run.
pub fn before(el: u8) -> u64 {
    if !ON { return 0 }
    if ASKED.load(Relaxed) != stats().asked { show() }
    let (s, t) = (stats(), now());
    let (from, last, why) = s.last;
    if from != 0 {
        let why = if s.filled { FILL } else { why };
        let o = &mut s.outside[last][why];
        *o = (o.0 + 1, o.1 + t - from);
        if s.kind != 0 { let k = s.kinds.entry(s.kind).or_default(); *k = (k.0 + 1, k.1 + t - from) }
    }
    (s.filled, s.kind) = (false, 0);
    let _ = el;
    now()
}
/// It stopped.
pub fn after(t: u64, why: u32, el: u8) {
    if !ON { return }
    let (s, n) = (stats(), now());
    s.inside[el as usize] += n - t;
    s.last = (n, el as usize, if why & 0x80 != 0 { FAULT } else { (why & 7) as usize })
}
pub fn filled() { if ON { stats().filled = true } }
pub fn flushed() { if ON { stats().flushes += 1 } }
pub fn interpreted(c: &Cpu, i: u32) {
    if !ON { return }
    let s = stats();
    s.interpreted += 1;
    let i = if i == 0 { c.sys.walk(c.pc).map_or(0, |l| c.sys.ram.read::<u32>(l.page | c.pc & 4095)) } else { i };
    s.kind = if i >> 24 == 0xd5 { i & !31 } else if i >> 26 & 7 == 5 { i & 0xffe0_0000 } else { i & 0xffe0_fc00 }
}
pub fn translated(t: u64, instructions: usize, bytes: usize) {
    if !ON { return }
    for (m, n) in stats().made.iter_mut().zip([1, instructions as u64, bytes as u64, now() - t]) { *m += n }
}

/// Show it all and begin again when signal USR1 comes.
pub fn at_signal() {
    extern "C" fn asked(_: i32) { ASKED.fetch_add(1, Relaxed); }
    // SAFETY: the function does what one may do then.
    if ON { unsafe { libc::signal(libc::SIGUSR1, asked as *const () as usize); } }
}
static ASKED: AtomicU64 = AtomicU64::new(0);

pub fn show() {
    if !ON { return }
    let s = std::mem::take(stats());
    // The next use begins again, with the time and the signals of now.
    unsafe { *STATS.with(|s| s.get()) = None }
    // SAFETY: the state of the processor that this thread runs.
    let c = unsafe { &mut *(super::vm::window(super::STATE) as *mut Cpu) };
    let all = (now() - s.start) as f64;
    let part = |n: u64| 100.0 * n as f64 / all;
    eprintln!("sphyrna: processor {}: {:.0} million cycles", c.sys.number.0, all / 1e6);
    let [a, b, d, e] = [FAR, FAR_IF, RETURNS, OTHERS].map(|n| std::mem::take(&mut c.jit[n]) as f64 / 1e6);
    eprintln!("lookups of programs, in millions: to other pages {a:.1}, with a condition {b:.1}, returns {d:.1}, others {e:.1}");
    for (el, name) in ["programs", "kernel"].iter().enumerate() {
        let (b, l) = (std::mem::take(&mut c.jit[BLOCKS + el]), std::mem::take(&mut c.jit[LOOKUPS + el]));
        let n = std::mem::take(&mut c.jit[INSTRUCTIONS + 2 * el]);
        eprintln!("{name:9} translated code {:5.1}%; {:.1} million blocks of {:.1} instructions and {:.1} cycles, {:.1} million jumps to registers", part(s.inside[el]), b as f64 / 1e6, n as f64 / b.max(1) as f64, s.inside[el] as f64 / b.max(1) as f64, l as f64 / 1e6);
        for (k, (n, t)) in s.outside[el].iter().enumerate() { if *n != 0 { eprintln!("    {:18}{:5.1}%{n:12} times, {:7} cycles each", REASONS[k], part(*t), t / n) } }
    }
    let [n, i, b, t] = s.made;
    eprintln!("made {n} blocks of {:.1} instructions, {:.1} bytes for each instruction: {:.1}%, {} cycles each; everything forgotten {} times", i as f64 / n.max(1) as f64, b as f64 / i.max(1) as f64, part(t), t / n.max(1), s.flushes);
    eprintln!("interpreted {} instructions:", s.interpreted);
    let mut k: Vec<_> = s.kinds.iter().collect();
    k.sort_by_key(|k| std::cmp::Reverse(k.1.1));
    for (i, (n, t)) in k.into_iter().take(16) { eprintln!("    {i:08x}{:5.1}%{n:12} times, {:7} cycles each", part(*t), t / n) }
}
