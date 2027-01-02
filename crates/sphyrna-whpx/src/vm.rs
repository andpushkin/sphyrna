//! A machine of the Windows Hypervisor Platform. The hypervisor runs the processors and does their local APICs with the timers, and starts one
//! when another says so. The I/O APIC and all devices are ours.
use crate::api::{self, check, Api};
use crate::mmio::{control, put, take_apart, What};
use sphyrna_machine::pc::{boot::Start, cpuid::{describe, Leaf}, Machine, Message};
use sphyrna_machine::LOOK;
use sphyrna_mem::{End, Ram};
use std::arch::x86_64::__cpuid_count;
use std::collections::HashSet;
use std::ffi::c_void;
use std::io::{Error, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::core::HRESULT;
use windows_sys::Win32::System::Hypervisor::*;

/// A machine that is not started yet.
pub struct Vm { partition: Arc<Partition>, processors: usize, #[cfg(test)] test: Test }

struct Partition { api: &'static Api, p: WHV_PARTITION_HANDLE, stats: Option<Stats> }
impl Partition {
    /// Do it, and count it if that is wanted.
    fn count<R>(&self, what: Count, f: impl FnOnce() -> R) -> R {
        let Some(s) = &self.stats else { return f() };
        let (begin, r) = (Instant::now(), f());
        let (n, time) = &s.0[what as usize];
        n.fetch_add(1, Relaxed);
        time.fetch_add(begin.elapsed().as_nanos() as u64, Relaxed);
        r
    }
    fn property<T: ?Sized>(&self, what: &str, code: WHV_PARTITION_PROPERTY_CODE, v: &T) -> Result<()> {
        // SAFETY: the value is read only, and its size is right.
        check(what, unsafe { (self.api.property)(self.p, code, v as *const T as _, size_of_val(v) as u32) })
    }
}

/// How often a machine left the processor and why, and how long that took, for `SPHYRNA_STATS`. The first five are calls of the hypervisor, some
/// of them on behalf of the others.
#[derive(Clone, Copy)]
enum Count { Run, Registers, Interrupt, Map, Populate, PortIn, PortOut, Read, Call, Write, Cpuid }
const COUNTS: [&str; 11] = ["run", "registers", "interrupt", "map", "populate", "port in", "port out", "device read", "device call", "device write", "cpuid"];
#[derive(Default)]
struct Stats([(AtomicU64, AtomicU64); COUNTS.len()]);
impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let all: Vec<_> = COUNTS.iter().zip(&self.0).map(|(name, (n, time))| (name, n.load(Relaxed), time.load(Relaxed))).filter(|a| a.1 != 0)
            .map(|(name, n, time)| format!("{name} {n} of {:.1} us", time as f64 / n as f64 / 1e3)).collect();
        f.write_str(&all.join(", "))
    }
}

impl Vm {
    pub fn new(processors: usize) -> Result<Vm> {
        let api = api::get()?;
        let mut p = 0;
        // SAFETY: a place for the answer. What follows are plain calls for what this one made.
        check("a new machine", unsafe { (api.create)(&mut p) })?;
        let v = Partition { api, p, stats: (cfg!(test) || std::env::var_os("SPHYRNA_STATS").is_some()).then(Stats::default) };
        v.property("the number of processors", WHvPartitionPropertyCodeProcessorCount, &(processors as u32))?;
        v.property("the APICs", WHvPartitionPropertyCodeLocalApicEmulationMode, &WHvX64LocalApicEmulationModeXApic)?;

        // Linux knows guests of Hyper-V. It asks such a hypervisor how fast the clocks are, which nothing else here could tell, and reads the time
        // without leaving the machine.
        // SAFETY: zeros are valid, and there is room for the answer.
        let mut b: WHV_SYNTHETIC_PROCESSOR_FEATURES_BANKS = unsafe { std::mem::zeroed() };
        check("features for guests of Hyper-V", unsafe { (api.capability)(WHvCapabilityCodeSyntheticProcessorFeaturesBanks, &raw mut b as _, size_of_val(&b) as u32, &mut 0) })?;
        // By their numbers in WHV_SYNTHETIC_PROCESSOR_FEATURES: a hypervisor, of this kind; its counter, interrupts and timers of its own, registers
        // for the APIC, hypercalls, numbers of processors, the page for the counter, frequencies; timers that interrupt by themselves, and calls to flush the
        // TLB of other processors and to interrupt several at once. With the last ones programs start 7 % faster on four processors.
        const WANTED: u64 = {
            let (all, mut v, mut k) = ([0, 1, 3, 4, 5, 6, 7, 8, 9, 11, 15, 18, 22, 24, 25, 26], 0, 0);
            while k < all.len() { v |= 1 << all[k]; k += 1 }
            v
        };
        // SAFETY: both forms are the same numbers.
        b.Anonymous.AsUINT64 = [unsafe { b.Anonymous.AsUINT64[0] } & WANTED];
        b.BanksCount = 1;
        v.property("features for guests of Hyper-V", WHvPartitionPropertyCodeSyntheticProcessorFeaturesBanks, &b)?;

        // The hypervisor takes no answers for a single processor as long as there is none. So those come from us, and these are the same for all.
        let same: Vec<_> = answers(0, processors as u32).into_iter().filter(|a| !OWN.contains(&a.Function)).collect();
        v.property("what the processors say about themselves", WHvPartitionPropertyCodeCpuidResultList2, &same[..])?;
        v.property("questions about a processor", WHvPartitionPropertyCodeExtendedVmExits, &1u64)?;
        v.property("which questions", WHvPartitionPropertyCodeCpuidExitList, &OWN)?;
        // SAFETY: as above.
        check("the machine", unsafe { (api.set_up)(p) })?;
        for n in 0..processors { check("a processor", unsafe { (api.create_processor)(p, n as u32, 0) })? }
        Ok(Vm { partition: Arc::new(v), processors, #[cfg(test)] test: Test::default() })
    }
    /// How the machine tells about an interrupt of a device.
    pub fn send(&self) -> Result<Box<dyn FnMut(Message) + Send>> {
        let v = self.partition.clone();
        let mut told = false;
        Ok(Box::new(move |m| {
            let c = control(m);
            let i = WHV_INTERRUPT_CONTROL { _bitfield: c.kind as u64 | (c.logical as u64) << 8, Destination: c.to, Vector: c.vector };
            // SAFETY: the partition stays until the machine has stopped.
            if let Err(e) = check("interrupt", v.count(Count::Interrupt, || unsafe { (v.api.interrupt)(v.p, &i, size_of_val(&i) as u32) })) {
                if !std::mem::replace(&mut told, true) { eprintln!("sphyrna: {e} ({c:x?})") }
            }
        }))
    }
    /// Run until the guest switches off.
    pub fn run(self, mut m: Machine, start: Start) -> Result<End> {
        let (v, ram) = (self.partition, m.ram.clone());
        m.watch();
        let kick = m.kick.clone();
        let all = Arc::new(Shared { machine: Mutex::new(m), ram: ram.clone(), broken: OnceLock::new(), over: AtomicBool::new(false), given: Mutex::default() });
        let own = |n| answers(n, self.processors as u32).into_iter().filter(|a| OWN.contains(&a.Function)).collect();
        let processor = |n| Processor { v: v.clone(), n: n as u32, all: all.clone(), answers: own(n as u32), decoder: None, #[cfg(test)] test: self.test.clone() };
        processor(0).start(&start)?;
        // The others wait until the guest wakes them.
        for n in 1..self.processors { processor(n).set(&[(WHvRegisterInternalActivityState, number(1))])? }

        let mut threads = vec![];
        for n in 0..self.processors {
            let (mut p, all, kick) = (processor(n), all.clone(), kick.clone());
            threads.push(std::thread::Builder::new().name(format!("processor {n}")).spawn(move || {
                match p.run() {
                    Ok(Some(end)) => all.machine.lock().unwrap().stop(end),
                    Ok(None) => {}
                    Err(e) => { let _ = all.broken.set(Error::new(e.kind(), format!("processor {n}: {e}"))); }
                }
                kick.now()
            })?)
        }
        // What other threads have done for the devices is seen here.
        let end = loop {
            kick.sleep(Duration::from_secs(10));
            // Where there was work, there is more soon. The guest needs to tell nothing of it as long as somebody looks.
            let mut last = Instant::now();
            while last.elapsed() < LOOK && !all.over.load(SeqCst) {
                if all.machine.lock().unwrap().look() { last = Instant::now() }
                for _ in 0..20 { std::hint::spin_loop() }
            }
            let mut m = all.machine.lock().unwrap();
            m.poll();
            if let Some(e) = all.broken.get() { break Err(Error::new(e.kind(), e.to_string())) }
            if let Some(end) = m.over() { break Ok(end) }
        };
        // A processor that does not run now will see this as soon as it is to run.
        all.over.store(true, SeqCst);
        for n in 0..self.processors { unsafe { (v.api.cancel)(v.p, n as u32, 0) }; }
        if let (Some(s), false) = (&v.stats, cfg!(test)) { eprintln!("sphyrna: {s}") }
        let begin = Instant::now();
        while !threads.iter().all(|t| t.is_finished()) && begin.elapsed() < Duration::from_secs(2) { std::thread::sleep(Duration::from_millis(1)) }
        if threads.iter().all(|t| t.is_finished()) {
            // SAFETY: nobody uses it any more: interrupts come from `poll` and the processors only.
            unsafe {
                for n in 0..self.processors { (v.api.delete_processor)(v.p, n as u32); }
                (v.api.delete)(v.p);
            }
        } else {
            eprintln!("sphyrna: a processor of the machine does not stop");
            std::mem::forget(ram)
        }
        end
    }
}

/// Functions of `cpuid` whose answer is another one for each processor. Programs ask for them once at their start, if at all.
const OWN: [u32; 3] = [1, 0xb, 0x8000_001e];
/// What `cpuid` says on processor `n` of `all`, where that is not what the hypervisor says by itself.
fn answers(n: u32, all: u32) -> Vec<WHV_X64_CPUID_RESULT2> {
    #[allow(unused_unsafe)]
    // SAFETY: every 64-bit processor has this.
    let ask = |f: u32, index: u32| -> Leaf { let r = unsafe { __cpuid_count(f, index) }; [f, index, 0, r.eax, r.ebx, r.ecx, r.edx, 0, 0, 0] };
    let (most, most_extended) = (ask(0, 0)[3], ask(0x8000_0000, 0)[3]);
    let caches = |f| (0..8).map(move |k| ask(f, k)).take_while(|l| l[3] & 31 != 0);
    let mut l = vec![ask(1, 0), ask(0x8000_0008, 0)];
    if most >= 4 { l.extend(caches(4)) }
    // Only AMD's have these.
    if most_extended >= 0x8000_001e && ask(0x8000_0001, 0)[5] >> 22 & 1 != 0 { l.extend(caches(0x8000_001d)); l.push(ask(0x8000_001e, 0)) }
    describe(&mut l, n, all);
    // Newer than 0xb, and says the same. It is empty now, so that 0xb counts.
    if most >= 0x1f { l.push([0x1f, 0, 0, 0, 0, 0, 0, 0, 0, 0]) }
    l.into_iter().map(|l| {
        // Which bits are ours.
        let (mask, by_index) = match l[0] {
            // Not the timer that is set to a time: these APICs have none.
            1 => ([0, 0xffff_0000, 1 << 31, 1 << 28], false),
            0x8000_0008 => ([0, 0, 0xf0ff, 0], false),
            0x8000_001e => ([!0, !0, !0, 0], false),
            0x1f => ([!0; 4], false),
            _ => ([!0; 4], true),
        };
        let output = |v: [u32; 4]| WHV_CPUID_OUTPUT { Eax: v[0], Ebx: v[1], Ecx: v[2], Edx: v[3] };
        WHV_X64_CPUID_RESULT2 {
            Function: l[0], Index: l[1], VpIndex: 0, Flags: if by_index { WHvX64CpuidResult2FlagSubleafSpecific } else { 0 },
            Output: output([3, 4, 5, 6].map(|k| l[k])), Mask: output(mask),
        }
    }).collect()
}

/// What all threads of a machine use.
struct Shared { machine: Mutex<Machine>, ram: Arc<Ram>, broken: OnceLock<Error>, over: AtomicBool,
    /// Where the pieces of memory begin that the guest has already.
    given: Mutex<HashSet<u64>>,
}
/// The guest gets its memory in pieces of this size, each when it is used for the first time. All at once would take it away from Windows, used or not; and if
/// it only could be used, every page would stop the guest for a moment when it is: then Linux needs 0.48 instead of 0.30 s to boot, and nested 1.6 instead of 0.6 s.
const PIECE: u64 = 2 << 20;

/// The guest gets this part of its memory.
fn give(v: &Partition, ram: &Ram, at: u64, len: u64) -> Result<()> {
    let host = ram.host(at, len).ok_or_else(|| Error::other("no such memory"))?;
    // SAFETY: the memory stays until the partition is gone: see the end of `run`. The rest is only read.
    unsafe {
        check("the memory", v.count(Count::Map, || (v.api.map)(v.p, host as _, at, len, WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute)))?;
        let (r, a) = (WHV_MEMORY_RANGE_ENTRY { GuestAddress: at, SizeInBytes: len }, WHV_ADVISE_GPA_RANGE_POPULATE { AccessType: WHvMemoryAccessWrite, ..Default::default() });
        // Only advice: without it every page comes when it is used.
        let _ = v.count(Count::Populate, || (v.api.advise)(v.p, &r, 1, WHvAdviseGpaRangeCodePopulate, &a as *const _ as _, size_of_val(&a) as u32));
    }
    Ok(())
}

struct Processor {
    v: Arc<Partition>,
    n: u32,
    all: Arc<Shared>,
    answers: Vec<WHV_X64_CPUID_RESULT2>,
    /// Microsoft's decoder, if it was needed.
    decoder: Option<*mut c_void>,
    #[cfg(test)]
    test: Test,
}
// SAFETY: the decoder may be used from any thread, and only the owner does.
unsafe impl Send for Processor {}

/// Whether this address is where a virtio device is told that there is something in a queue.
fn call(at: u64) -> bool { at & 0xfff == 0x50 && at >> 28 == 0xd }

/// Values have to be at addresses that can be divided by 16.
#[repr(C, align(16))]
struct Aligned<T>(T);
fn number(v: u64) -> WHV_REGISTER_VALUE { WHV_REGISTER_VALUE { Reg64: v } }
const RIP: WHV_REGISTER_NAME = WHvX64RegisterRip;

impl Processor {
    fn set<const N: usize>(&self, all: &[(WHV_REGISTER_NAME, WHV_REGISTER_VALUE); N]) -> Result<()> {
        let (names, v) = (all.map(|r| r.0), Aligned(all.map(|r| r.1)));
        // SAFETY: as many names as values.
        check("registers", self.v.count(Count::Registers, || unsafe { (self.v.api.set_registers)(self.v.p, self.n, names.as_ptr(), N as u32, v.0.as_ptr()) }))
    }
    /// One of the registers for numbers.
    fn get(&self, n: u8) -> Result<u64> {
        let mut v = Aligned(number(0));
        // SAFETY: one name and one value, which is a number.
        unsafe { check("registers", self.v.count(Count::Registers, || (self.v.api.registers)(self.v.p, self.n, &(n as WHV_REGISTER_NAME), 1, &mut v.0)))?; Ok(v.0.Reg64) }
    }
    /// Begin as the boot protocol wants it.
    fn start(&self, s: &Start) -> Result<()> {
        // All begin at 0 and have no end.
        let segment = |selector, kind| WHV_REGISTER_VALUE { Segment: WHV_X64_SEGMENT_REGISTER { Base: 0, Limit: u32::MAX, Selector: selector, Anonymous: WHV_X64_SEGMENT_REGISTER_0 { Attributes: kind } } };
        let long = s.bits != 32;
        let (code, data) = (segment(0x10, if long { 0xa09b } else { 0xc09b }), segment(0x18, 0xc093));
        // Protection and paging, 64-bit page tables, long mode.
        let (cr0, cr4, efer) = if long { (0x8000_0033, 1 << 5, 1 << 8 | 1 << 10) } else { (0x33, 0, 0) };
        self.set(&[
            (WHvX64RegisterCs, code), (WHvX64RegisterDs, data), (WHvX64RegisterEs, data), (WHvX64RegisterSs, data), (WHvX64RegisterFs, data), (WHvX64RegisterGs, data),
            (WHvX64RegisterGdtr, WHV_REGISTER_VALUE { Table: WHV_X64_TABLE_REGISTER { Pad: [0; 3], Limit: s.gdt_limit as u16, Base: s.gdt } }),
            (WHvX64RegisterEfer, number(efer)), (WHvX64RegisterCr4, number(cr4)), (WHvX64RegisterCr3, number(s.cr3)), (WHvX64RegisterCr0, number(cr0)),
            (WHvX64RegisterRip, number(s.rip)), (WHvX64RegisterRsi, number(s.rsi)), (WHvX64RegisterRflags, number(2)),
        ])?;
        // Memory is cached unless page tables say otherwise. Without this Linux believes that nothing is. If this hypervisor does not want it, it knows better.
        let _ = self.set(&[(WHvX64RegisterMsrMtrrDefType, number(1 << 11 | 6))]);
        Ok(())
    }
    /// Until the machine is over, or this processor ends it.
    fn run(&mut self) -> Result<Option<End>> {
        // SAFETY: zeros are valid.
        let mut e: Aligned<WHV_RUN_VP_EXIT_CONTEXT> = unsafe { std::mem::zeroed() };
        let (e, v) = (&mut e.0, self.v.clone());
        loop {
            // SAFETY: room for the answer, and its size.
            check("run", v.count(Count::Run, || unsafe { (v.api.run)(v.p, self.n, e as *mut _ as _, size_of::<WHV_RUN_VP_EXIT_CONTEXT>() as u32) }))?;
            #[allow(non_upper_case_globals)]
            match e.ExitReason {
                WHvRunVpExitReasonX64IoPortAccess => {
                    // SAFETY: the reason says which of them it is.
                    let a = unsafe { &e.Anonymous.IoPortAccess };
                    // SAFETY: both forms are the same number.
                    let out = unsafe { a.AccessInfo.AsUINT32 } & 1 != 0;
                    v.count(if out { Count::PortOut } else { Count::PortIn }, || self.port(&e.VpContext, a))?;
                    let m = self.all.machine.lock().unwrap();
                    if let Some(end) = m.over() { return Ok(Some(end)) }
                    // Text without the end of a line is written soon, but not letter by letter.
                    if m.has_output() { m.kick.now() }
                }
                // SAFETY: as above.
                WHvRunVpExitReasonMemoryAccess => {
                    // SAFETY: the reason says so.
                    if self.more_memory(unsafe { e.Anonymous.MemoryAccess.Gpa })? { continue }
                    // SAFETY: the reason says so, and both forms are the same number.
                    let (a, how) = unsafe { (&e.Anonymous.MemoryAccess, e.Anonymous.MemoryAccess.AccessInfo.AsUINT32) };
                    v.count(if how & 3 != 1 { Count::Read } else if call(a.Gpa) { Count::Call } else { Count::Write }, || self.memory(&e.VpContext, a))?
                }
                // SAFETY: as above.
                WHvRunVpExitReasonX64Cpuid => v.count(Count::Cpuid, || self.cpuid(&e.VpContext, unsafe { &e.Anonymous.CpuidAccess }))?,
                WHvRunVpExitReasonCanceled => if self.all.over.load(SeqCst) { return Ok(None) },
                // An exception while handling one while handling one: a real computer starts again.
                WHvRunVpExitReasonUnrecoverableException => return Ok(Some(End::Reset)),
                reason => return Err(Error::other(format!("the hypervisor stopped with reason {reason:#x} at {:#x}", e.VpContext.Rip))),
            }
        }
    }
    /// If there is memory at this address, the guest has it after this, with what is around it: pages that come one by one cost much more.
    fn more_memory(&self, at: u64) -> Result<bool> {
        let ram = &self.all.ram;
        let Some((first, len)) = ram.pieces().into_iter().find(|p| (p.0..p.0 + p.1).contains(&at)) else { return Ok(false) };
        let (begin, end) = ((at & !(PIECE - 1)).max(first), ((at | (PIECE - 1)) + 1).min(first + len));
        // Another processor may have been here a moment ago.
        let mut given = self.all.given.lock().unwrap();
        if given.insert(begin) { give(&self.v, ram, begin, end - begin)? }
        Ok(true)
    }
    fn cpuid(&self, c: &WHV_VP_EXIT_CONTEXT, a: &WHV_X64_CPUID_ACCESS_CONTEXT) -> Result<()> {
        let (f, index) = (a.Rax as u32, a.Rcx as u32);
        let mut r = [a.DefaultResultRax, a.DefaultResultRbx, a.DefaultResultRcx, a.DefaultResultRdx].map(|v| v as u32);
        if let Some(o) = self.answers.iter().find(|o| o.Function == f && (o.Flags & WHvX64CpuidResult2FlagSubleafSpecific == 0 || o.Index == index)) {
            let (v, mask) = (&o.Output, &o.Mask);
            for (r, (v, mask)) in r.iter_mut().zip([(v.Eax, mask.Eax), (v.Ebx, mask.Ebx), (v.Ecx, mask.Ecx), (v.Edx, mask.Edx)]) { *r = *r & !mask | v & mask }
        }
        let [eax, ebx, ecx, edx] = r.map(|v| number(v as u64));
        // The instruction has always two bytes.
        self.set(&[(RIP, number(c.Rip + 2)), (WHvX64RegisterRax, eax), (WHvX64RegisterRbx, ebx), (WHvX64RegisterRcx, ecx), (WHvX64RegisterRdx, edx)])
    }
    fn port(&mut self, c: &WHV_VP_EXIT_CONTEXT, a: &WHV_X64_IO_PORT_ACCESS_CONTEXT) -> Result<()> {
        // Whether it writes, how many bytes, and whether it is a string, which may be repeated.
        // SAFETY: both forms are the same number.
        let how = unsafe { a.AccessInfo.AsUINT32 };
        let (size, string) = ((how >> 1 & 7) as usize, how >> 4 & 3 != 0);
        let length = (c._bitfield & 15) as u64;
        if string || length == 0 || self.only_microsoft() { return self.decode(c, |d, e, me, s| unsafe { (d.port)(e, me, c, a, s) }) }
        let next = (RIP, number(c.Rip + length));
        let part = u32::MAX >> (32 - 8 * size);
        if how & 1 != 0 {
            self.all.machine.lock().unwrap().port_out(a.PortNumber, size, a.Rax as u32 & part);
            self.set(&[next])
        } else {
            let v = self.all.machine.lock().unwrap().port_in(a.PortNumber) & part;
            self.set(&[next, (WHvX64RegisterRax, number(put(a.Rax, crate::mmio::Register { number: 0, high: false }, size as u8, v as u64)))])
        }
    }
    /// An instruction that uses memory which is a device, or nothing.
    fn memory(&mut self, c: &WHV_VP_EXIT_CONTEXT, a: &WHV_MEMORY_ACCESS_CONTEXT) -> Result<()> {
        // SAFETY: both forms are the same number.
        let kind = unsafe { c.Cs.Anonymous.Attributes };
        let bits = if kind >> 13 & 1 != 0 { 64 } else if kind >> 14 & 1 != 0 { 32 } else { 16 };
        let b = &a.InstructionBytes[..(a.InstructionByteCount as usize).min(16)];
        let i = match take_apart(b, bits) { Some(i) if !self.only_microsoft() => i, _ => return self.decode(c, |d, e, me, s| unsafe { (d.memory)(e, me, c, a, s) }) };
        let next = (RIP, number(c.Rip + i.length as u64));
        let part = u64::MAX >> (64 - 8 * i.size as u32);
        let v = match i.what {
            What::Read { to, width, signed } => {
                let v = self.read(a.Gpa, i.size as usize) & part;
                let unused = 64 - 8 * i.size as u32;
                let v = if signed { ((v << unused) as i64 >> unused) as u64 } else { v };
                let old = if width < 4 { self.get(to.number)? } else { 0 };
                return self.set(&[next, (to.number as WHV_REGISTER_NAME, number(put(old, to, width, v)))])
            }
            // A call for a virtio device. It says which queue, and the device looks at all of them: no need to ask for the register.
            What::Write(_) if call(a.Gpa) => 0,
            What::Write(r) => self.get(r.number)? >> if r.high { 8 } else { 0 } & part,
            What::WriteNumber(v) => v,
        };
        self.write(a.Gpa, i.size as usize, v);
        self.set(&[next])
    }
    fn read(&self, at: u64, size: usize) -> u64 {
        let v = self.all.machine.lock().unwrap().read(at, size);
        #[cfg(test)]
        self.test.log.lock().unwrap().push((at, size, None));
        v
    }
    fn write(&self, at: u64, _size: usize, v: u64) {
        self.all.machine.lock().unwrap().write(at, v);
        #[cfg(test)]
        self.test.log.lock().unwrap().push((at, _size, Some(v)));
    }

    /// Let Microsoft's decoder do the instruction.
    fn decode(&mut self, c: &WHV_VP_EXIT_CONTEXT, what: impl FnOnce(&api::Decoder, *const c_void, *const c_void, *mut WHV_EMULATOR_STATUS) -> HRESULT) -> Result<()> {
        let d = api::decoder()?;
        let e = match self.decoder {
            Some(e) => e,
            None => {
                let calls = WHV_EMULATOR_CALLBACKS { Size: size_of::<WHV_EMULATOR_CALLBACKS>() as u32, Reserved: 0, WHvEmulatorIoPortCallback: Some(port), WHvEmulatorMemoryCallback: Some(memory),
                    WHvEmulatorGetVirtualProcessorRegisters: Some(registers), WHvEmulatorSetVirtualProcessorRegisters: Some(set_registers), WHvEmulatorTranslateGvaPage: Some(translate) };
                let mut e = std::ptr::null_mut();
                // SAFETY: functions that are always there, and a place for the answer.
                check("the decoder", unsafe { (d.create)(&calls, &mut e) })?;
                *self.decoder.insert(e)
            }
        };
        // SAFETY: zeros are valid; and both forms are the same number.
        let (r, s) = unsafe { let mut s: WHV_EMULATOR_STATUS = std::mem::zeroed(); (what(d, e, self as *const Processor as _, &mut s), s.AsUINT32) };
        check("the decoder", r)?;
        if s & 1 == 0 { return Err(Error::other(format!("an instruction for a device at {:#x} that nobody here understands ({s:#x})", c.Rip))) }
        Ok(())
    }
    #[cfg(not(test))]
    fn only_microsoft(&self) -> bool { false }
    #[cfg(test)]
    fn only_microsoft(&self) -> bool { self.test.only_microsoft }
}

// What Microsoft's decoder asks us. SAFETY, for all: the context is the processor whose thread called the decoder, and the rest is as its documentation says.
unsafe extern "system" fn port(me: *const c_void, a: *mut WHV_EMULATOR_IO_ACCESS_INFO) -> HRESULT {
    let (me, a) = (&*(me as *const Processor), &mut *a);
    let part = u32::MAX >> (32 - 8 * (a.AccessSize as u32).clamp(1, 4));
    let mut m = me.all.machine.lock().unwrap();
    if a.Direction == 0 { a.Data = m.port_in(a.Port) & part } else { m.port_out(a.Port, a.AccessSize as usize, a.Data & part) }
    0
}
unsafe extern "system" fn memory(me: *const c_void, a: *mut WHV_EMULATOR_MEMORY_ACCESS_INFO) -> HRESULT {
    let (me, a) = (&*(me as *const Processor), &mut *a);
    let (at, size) = (a.GpaAddress, (a.AccessSize as usize).clamp(1, 8));
    let data = a.Data.as_mut_ptr();
    match (me.all.ram.host(at, size as u64), a.Direction) {
        (Some(p), 0) => std::ptr::copy_nonoverlapping(p, data, size),
        (Some(p), _) => std::ptr::copy_nonoverlapping(data, p, size),
        (None, 0) => a.Data[..size].copy_from_slice(&me.read(at, size).to_le_bytes()[..size]),
        (None, _) => me.write(at, size, u64::from_le_bytes(a.Data) & u64::MAX >> (64 - 8 * size)),
    }
    0
}
unsafe extern "system" fn registers(me: *const c_void, names: *const WHV_REGISTER_NAME, n: u32, to: *mut WHV_REGISTER_VALUE) -> HRESULT {
    let me = &*(me as *const Processor);
    (me.v.api.registers)(me.v.p, me.n, names, n, to)
}
unsafe extern "system" fn set_registers(me: *const c_void, names: *const WHV_REGISTER_NAME, n: u32, from: *const WHV_REGISTER_VALUE) -> HRESULT {
    let me = &*(me as *const Processor);
    (me.v.api.set_registers)(me.v.p, me.n, names, n, from)
}
unsafe extern "system" fn translate(me: *const c_void, at: u64, how: WHV_TRANSLATE_GVA_FLAGS, result: *mut WHV_TRANSLATE_GVA_RESULT_CODE, to: *mut u64) -> HRESULT {
    let me = &*(me as *const Processor);
    let mut r = WHV_TRANSLATE_GVA_RESULT { ResultCode: 0, Reserved: 0 };
    let h = (me.v.api.translate)(me.v.p, me.n, at, how, &mut r, to);
    *result = r.ResultCode;
    h
}

#[cfg(test)]
#[derive(Clone, Default)]
struct Test { only_microsoft: bool, log: Arc<Mutex<Log>> }
/// Accesses to devices: address, size, and the value if it was written.
#[cfg(test)]
type Log = Vec<(u64, usize, Option<u64>)>;

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows lets a program have one machine at a time: the next one gets no memory ("partition already exists").
    static ONE: Mutex<()> = Mutex::new(());

    /// A machine with two processors and a virtio device, or None where there is no hypervisor. The program does not outlive 20 seconds.
    fn machine(code: &[u8]) -> Option<(Vm, Machine, Start)> {
        std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(20)); eprintln!("the machine does not end"); std::process::exit(101) });
        let vm = match Vm::new(2) { Ok(v) => v, Err(e) => {
            // There is a hypervisor in CI, so there it is an error.
            assert!(std::env::var_os("CI").is_none(), "{e}");
            eprintln!("not tested: {e}");
            return None
        } };
        let mut m = Machine::with_board(16 << 20, 2, vm.send().unwrap()).unwrap();
        m.add(Box::new(sphyrna_machine::virtio::Entropy::new().unwrap()));
        let ram = &m.ram;
        ram.write_bytes(0x10_0000, code);
        // Page tables for the first 4 GiB as they are.
        ram.write(0x1000, 0x2003u64);
        for g in 0..4 { ram.write(0x2000 + 8 * g, 0x3003 + (g << 12)) }
        for k in 0..2048 { ram.write(0x3000 + 8 * k, k << 21 | 0x83) }
        // Segments: 64-bit code and data.
        for (k, v) in [0u64, 0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff].into_iter().enumerate() { ram.write(0x8000 + 8 * k as u64, v) }
        Some((vm, m, Start { bits: 64, rip: 0x10_0000, rsi: 0, cr3: 0x1000, gdt: 0x8000, gdt_limit: 31 }))
    }
    /// Switches off.
    const OFF: [u8; 14] = [
        0x66, 0xba, 0, 6,             // mov dx, 0x600
        0xb8, 0x34, 0, 0, 0,          // mov eax, 0x34
        0x66, 0xef,                   // out dx, ax
        0xf4, 0xeb, 0xfd,             // hlt, again and again
    ];

    #[test]
    fn counts() {
        let s = Stats::default();
        for (what, n, ns) in [(Count::Run, 2, 3000), (Count::Cpuid, 1, 250)] { s.0[what as usize].0.store(n, Relaxed); s.0[what as usize].1.store(ns, Relaxed) }
        assert_eq!(s.to_string(), "run 2 of 1.5 us, cpuid 1 of 0.2 us");
    }

    /// A guest of a few instructions asks for its number in two ways, reads the calendar and a device, and switches off.
    #[test]
    fn a_small_guest() {
        let code = [&[
            0xb8, 1, 0, 0, 0,             // mov eax, 1
            0x0f, 0xa2,                   // cpuid
            0xbf, 0, 0, 2, 0,             // mov edi, 0x20000
            0x89, 0x1f,                   // mov [rdi], ebx
            0x89, 0x4f, 4,                // mov [rdi + 4], ecx
            0xb8, 0x20, 0, 0xe0, 0xfe,    // mov eax, 0xfee00020
            0x8b, 0,                      // mov eax, [rax]
            0x89, 0x47, 8,                // mov [rdi + 8], eax
            0xb0, 0x32,                   // mov al, 0x32
            0xe6, 0x70,                   // out 0x70, al
            0x31, 0xc0,                   // xor eax, eax
            0xe4, 0x71,                   // in al, 0x71
            0x89, 0x47, 12,               // mov [rdi + 12], eax
            0xb8, 0, 0, 0, 0xd0,          // mov eax, 0xd0000000
            0x8b, 0,                      // mov eax, [rax]
            0x89, 0x47, 16,               // mov [rdi + 16], eax
            0xb8, 11, 0, 0, 0,            // mov eax, 11
            0xb9, 1, 0, 0, 0,             // mov ecx, 1
            0x0f, 0xa2,                   // cpuid
            0x89, 0x5f, 20,               // mov [rdi + 20], ebx
            0x89, 0x57, 24,               // mov [rdi + 24], edx
            0xbf, 0, 0xf0, 0xff, 0,       // mov edi, 0xfff000
            0x89, 0x1f,                   // mov [rdi], ebx
            0x89, 0x5f, 4,                // mov [rdi + 4], ebx
        ][..], &OFF].concat();
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let Some((vm, m, start)) = machine(&code) else { return };
        let (ram, v) = (m.ram.clone(), vm.partition.clone());
        assert_eq!(vm.run(m, start).unwrap(), End::Off);
        let count = |what: Count| v.stats.as_ref().unwrap().0[what as usize].0.load(Relaxed);
        assert_eq!([Count::PortIn, Count::PortOut, Count::Read, Count::Call, Count::Write, Count::Cpuid].map(count), [1, 2, 1, 0, 0, 2]);
        // Of its 16 MiB it got the first 2 and the last 2, each once.
        assert_eq!([Count::Map, Count::Populate].map(count), [2, 2]);
        assert_eq!(ram.read::<u64>(0xff_f000), 2 << 32 | 2);
        let said = |k: u64| ram.read::<u32>(0x2_0000 + 4 * k);
        assert_eq!((said(0) >> 16, said(1) >> 31), (2, 1));
        assert_eq!((said(2), said(3), said(4)), (0, 0x20, u32::from_le_bytes(*b"virt")));
        // Two processors, and this is the first.
        assert_eq!((said(5), said(6)), (2, 0));
    }

    /// The same instructions by our decoder and by Microsoft's: the device and the registers see no difference.
    #[test]
    fn as_microsoft_does() {
        let code = [&[
            0xbf, 0, 0, 0, 0xd0,                // mov edi, 0xd0000000
            0x41, 0x89, 0xfe,                   // mov r14d, edi
            0xbb, 0, 0, 2, 0,                   // mov ebx, 0x20000
            0xb8, 0xef, 0xcd, 0xab, 0x89,       // mov eax, 0x89abcdef
            0x48, 0xc7, 0xc6, 0x85, 0xff, 0xff, 0xff, // mov rsi, -123
            0x89, 0x07,                         // mov [rdi], eax
            0x88, 0x27,                         // mov [rdi], ah
            0x40, 0x88, 0x37,                   // mov [rdi], sil
            0x66, 0x89, 0x47, 4,                // mov [rdi + 4], ax
            0xc7, 0x47, 0x58, 1, 0, 0, 0,       // mov dword [rdi + 0x58], 1
            0xc7, 0x07, 0xff, 0xff, 0xff, 0xff, // mov dword [rdi], -1
            0x45, 0x8b, 0x4e, 0x08,             // mov r9d, [r14 + 8]
            0x4c, 0x89, 0x0b,                   // mov [rbx], r9
            0x0f, 0xb6, 0x0f,                   // movzx ecx, byte [rdi]
            0x48, 0x89, 0x4b, 8,                // mov [rbx + 8], rcx
            0x48, 0x0f, 0xbe, 0x4f, 0x0c,       // movsx rcx, byte [rdi + 12]
            0x48, 0x89, 0x4b, 16,               // mov [rbx + 16], rcx
            0x48, 0x63, 0x0f,                   // movsxd rcx, [rdi]
            0x48, 0x89, 0x4b, 24,               // mov [rbx + 24], rcx
            0x48, 0x89, 0xf1,                   // mov rcx, rsi
            0x8a, 0x2f,                         // mov ch, [rdi]
            0x66, 0x8b, 0x17,                   // mov dx, [rdi]
            0x48, 0x89, 0x4b, 32,               // mov [rbx + 32], rcx
            // Ours leaves this one to Microsoft's.
            0xbe, 0, 0, 0, 0xd0,                // mov esi, 0xd0000000
            0x48, 0x8d, 0x7b, 40,               // lea rdi, [rbx + 40]
            0xb9, 2, 0, 0, 0,                   // mov ecx, 2
            0xfc, 0xf3, 0xa5,                   // cld; rep movsd
            0x48, 0x89, 0x4b, 56,               // mov [rbx + 56], rcx
        ][..], &OFF].concat();
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let seen = [false, true].map(|only_microsoft| {
            let (mut vm, m, start) = machine(&code)?;
            vm.test.only_microsoft = only_microsoft;
            let (log, ram) = (vm.test.log.clone(), m.ram.clone());
            assert_eq!(vm.run(m, start).unwrap(), End::Off);
            let log = std::mem::take(&mut *log.lock().unwrap());
            Some((log, (0..8).map(|k| ram.read::<u64>(0x2_0000 + 8 * k)).collect::<Vec<_>>()))
        });
        let [Some(ours), Some(theirs)] = seen else { return };
        assert_eq!(ours, theirs);
        let virt = u32::from_le_bytes(*b"virt") as u64;
        assert_eq!((ours.1[1], ours.1[3], ours.1[5] as u32 as u64), (virt & 255, virt, virt));
        assert_eq!(ours.0[..3], [(0xd000_0000, 4, Some(0x89ab_cdef)), (0xd000_0000, 1, Some(0xcd)), (0xd000_0000, 1, Some(0x85))]);
    }
}
