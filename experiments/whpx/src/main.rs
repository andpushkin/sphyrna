//! What the Windows Hypervisor Platform can do, asked before sphyrna for Windows was built on it.
//!
//!     probe long | start [plain] | interrupt [busy] | clock [hv] | cpuid [list|exit] | exits | memory [touched]
//!
//! One question for each run. Every step is printed before it is done, so that a hang shows its place, and after 10 s the program ends by itself.
//! If it cannot be ended, do not start it again before Windows was restarted.
#[cfg(not(windows))]
fn main() { eprintln!("this is for Windows") }
#[cfg(windows)]
fn main() { windows::main() }

#[cfg(windows)]
mod windows {
    use std::arch::global_asm;
    use std::ffi::c_void;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Hypervisor::*;
    use windows_sys::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};

    const RAM: usize = 64 << 20;
    /// Where memory begins that nobody has used.
    const FRESH: usize = 4 << 20;
    const CODE: u64 = 0x1_0000;
    /// Where the second processor begins: page 9, in real mode.
    const SECOND: usize = 0x9000;
    const DATA: usize = 0x2_0000;
    const STACK: u64 = 0x8_0000;
    const IDT: usize = 0x7000;
    const GDT: usize = 0x8000;
    const VECTOR: u32 = 0x40;
    const ROUNDS: u64 = 20_000;

    // Programs of the guest. They are copied, so they use no addresses of their own. Ports: 0x99 is the end, 0x98 an interrupt that has come, 0x97 a stop on the way.
    global_asm!(r#"
.pushsection .rdata, "dr"
.globl g_long, g_start, g_second, g_halt, g_busy, g_handler, g_clock, g_cpuid, g_loop, g_ports, g_memory, g_end
g_long:
    mov al, 1
    out 0x99, al
g_start:
    mov edi, 0xfee00000
    mov dword ptr [rdi + 0xf0], 0x1ff
    mov dword ptr [rdi + 0x310], 0x01000000
    mov dword ptr [rdi + 0x300], 0x4500
    mov ecx, 1000000
2:  pause
    dec ecx
    jnz 2b
    mov dword ptr [rdi + 0x310], 0x01000000
    mov dword ptr [rdi + 0x300], 0x4609
    mov ecx, 50000000
3:  cmp byte ptr [0x20000], 0
    jne 4f
    pause
    dec ecx
    jnz 3b
4:  mov al, [0x20000]
    out 0x99, al
g_second:
.code16
    mov ax, 0x2000
    mov ds, ax
    lock inc byte ptr [0]
5:  hlt
    jmp 5b
.code64
g_halt:
    mov edi, 0xfee00000
    mov dword ptr [rdi + 0xf0], 0x1ff
    out 0x97, al
    sti
6:  hlt
    jmp 6b
g_busy:
    mov edi, 0xfee00000
    mov dword ptr [rdi + 0xf0], 0x1ff
    out 0x97, al
    sti
7:  pause
    jmp 7b
g_handler:
    mov dword ptr [rdi + 0xb0], 0
    out 0x98, al
    iretq
g_clock:
    mov esi, 0x20000
    mov edi, 0x40000000
8:  mov eax, edi
    xor ecx, ecx
    cpuid
    mov [rsi], eax
    mov [rsi + 4], ebx
    mov [rsi + 8], ecx
    mov [rsi + 12], edx
    add esi, 16
    inc edi
    cmp edi, 0x40000007
    jne 8b
    rdtsc
    mov [0x20100], eax
    mov [0x20104], edx
    out 0x97, al
    rdtsc
    mov [0x20108], eax
    mov [0x2010c], edx
    test dword ptr [0x20030], 1 << 11
    jz 9f
    mov ecx, 0x40000022
    rdmsr
    mov [0x20110], eax
    mov [0x20114], edx
    mov ecx, 0x40000023
    rdmsr
    mov [0x20118], eax
    mov [0x2011c], edx
9:  out 0x99, al
// Pairs of a leaf and an index at 0x21000, up to one that is all ones. Answers from 0x20000 on.
g_cpuid:
    mov esi, 0x21000
    mov edi, 0x20000
2:  mov eax, [rsi]
    cmp eax, -1
    je 3f
    mov ecx, [rsi + 4]
    cpuid
    mov [rdi], eax
    mov [rdi + 4], ebx
    mov [rdi + 8], ecx
    mov [rdi + 12], edx
    add esi, 8
    add edi, 16
    jmp 2b
3:  out 0x99, al
g_loop:
    mov esi, 20000
4:  mov eax, [0x21000]
    mov ecx, [0x21004]
    cpuid
    dec esi
    jnz 4b
    out 0x99, al
g_ports:
    mov esi, 20000
5:  out 0x97, al
    dec esi
    jnz 5b
    out 0x99, al
// One write to every page, two times.
g_memory:
    mov edi, 0x400000
6:  mov [rdi], eax
    add edi, 4096
    cmp edi, 0x4000000
    jne 6b
    out 0x97, al
    mov edi, 0x400000
7:  mov [rdi], eax
    add edi, 4096
    cmp edi, 0x4000000
    jne 7b
    out 0x99, al
g_end:
    hlt
.popsection
"#);
    extern "C" { static g_long: u8; static g_start: u8; static g_second: u8; static g_halt: u8; static g_busy: u8; static g_handler: u8; static g_clock: u8; static g_cpuid: u8; static g_loop: u8; static g_ports: u8; static g_memory: u8; static g_end: u8; }

    fn step(s: &str) { println!("  {s}"); let _ = std::io::stdout().flush(); }
    fn check(what: &str, r: i32) { if r < 0 { println!("FAILED  {what}: {:#010x}", r as u32); std::process::exit(1) } }
    fn size<T>(_: &T) -> u32 { size_of::<T>() as u32 }

    struct Machine { p: WHV_PARTITION_HANDLE, ram: *mut u8, processors: u32 }
    // SAFETY: the memory stays, and WHPX can be called from any thread.
    unsafe impl Sync for Machine {}

    struct Exit { why: i32, rip: u64, length: u64, port: u16, c: WHV_RUN_VP_EXIT_CONTEXT }

    impl Machine {
        /// `set`: more properties, before the partition is set up.
        fn new(processors: u32, set: impl FnOnce(WHV_PARTITION_HANDLE)) -> Machine {
            unsafe {
                let mut p = 0;
                step("create the partition");
                check("create", WHvCreatePartition(&mut p));
                step("set its properties");
                check("processors", WHvSetPartitionProperty(p, WHvPartitionPropertyCodeProcessorCount, &processors as *const _ as _, 4));
                let apic = WHvX64LocalApicEmulationModeXApic;
                check("APIC", WHvSetPartitionProperty(p, WHvPartitionPropertyCodeLocalApicEmulationMode, &apic as *const _ as _, 4));
                set(p);
                step("set it up");
                check("set up", WHvSetupPartition(p));
                let ram = VirtualAlloc(std::ptr::null(), RAM, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as *mut u8;
                assert!(!ram.is_null(), "no memory");
                step("give it memory");
                check("map", WHvMapGpaRange(p, ram as _, 0, RAM as u64, WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute));
                let m = Machine { p, ram, processors };
                // The first 4 GiB as they are, and segments as `boot::Start` has them.
                m.put(0x1000, 0x2003);
                for g in 0..4 { m.put(0x2000 + 8 * g, 0x3003 + ((g as u64) << 12)) }
                for k in 0..2048 { m.put(0x3000 + 8 * k, (k as u64) << 21 | 0x83) }
                for (k, v) in [0u64, 0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff].into_iter().enumerate() { m.put(GDT + 8 * k, v) }
                for n in 0..processors { step(&format!("create processor {n}")); check("create processor", WHvCreateVirtualProcessor(p, n, 0)) }
                m
            }
        }
        fn put(&self, at: usize, v: u64) { unsafe { (self.ram.add(at) as *mut u64).write_volatile(v) } }
        fn word(&self, at: usize) -> u32 { unsafe { (self.ram.add(at) as *const u32).read_volatile() } }
        fn long(&self, at: usize) -> u64 { self.word(at) as u64 | (self.word(at + 4) as u64) << 32 }
        fn copy(&self, at: usize, from: *const u8, to: *const u8) { unsafe { std::ptr::copy_nonoverlapping(from, self.ram.add(at), to.offset_from(from) as usize) } }
        fn set(&self, n: u32, all: &[(WHV_REGISTER_NAME, WHV_REGISTER_VALUE)]) {
            let (names, v): (Vec<_>, Vec<_>) = all.iter().copied().unzip();
            check("registers", unsafe { WHvSetVirtualProcessorRegisters(self.p, n, names.as_ptr(), names.len() as u32, v.as_ptr()) })
        }
        /// As `Processor::start` in sphyrna-kvm: 64-bit mode, with paging.
        fn start(&self, n: u32, code: *const u8, end: *const u8) {
            self.copy(CODE as usize, code, end);
            step(&format!("processor {n} begins in 64-bit mode"));
            let data = segment(0x18, 0xc093);
            self.set(n, &[
                (WHvX64RegisterCs, segment(0x10, 0xa09b)), (WHvX64RegisterDs, data), (WHvX64RegisterEs, data), (WHvX64RegisterSs, data), (WHvX64RegisterFs, data), (WHvX64RegisterGs, data),
                (WHvX64RegisterGdtr, table(GDT as u64, 31)), (WHvX64RegisterIdtr, table(IDT as u64, 0xfff)),
                (WHvX64RegisterEfer, number(1 << 8 | 1 << 10)), (WHvX64RegisterCr4, number(1 << 5)), (WHvX64RegisterCr3, number(0x1000)), (WHvX64RegisterCr0, number(0x8000_0033)),
                (WHvX64RegisterRip, number(CODE)), (WHvX64RegisterRsp, number(STACK)), (WHvX64RegisterRflags, number(2)),
            ])
        }
        fn run(&self, n: u32) -> Exit {
            unsafe {
                let mut c: WHV_RUN_VP_EXIT_CONTEXT = std::mem::zeroed();
                check("run", WHvRunVirtualProcessor(self.p, n, &mut c as *mut _ as _, size(&c)));
                Exit { why: c.ExitReason, rip: c.VpContext.Rip, length: (c.VpContext._bitfield & 15) as u64, port: if c.ExitReason == WHvRunVpExitReasonX64IoPortAccess { c.Anonymous.IoPortAccess.PortNumber } else { 0 }, c }
            }
        }
        /// After a port, whose instructions here have two bytes.
        fn next(&self, n: u32, e: &Exit) { self.set(n, &[(WHvX64RegisterRip, number(e.rip + 2))]) }
        /// Until the last port. Others are only passed.
        fn finish(&self, n: u32) -> Exit {
            loop {
                let e = self.run(n);
                if e.why == WHvRunVpExitReasonX64IoPortAccess && e.port != 0x99 { self.next(n, &e); continue }
                return e
            }
        }
        fn end(self) {
            for n in 0..self.processors { step(&format!("delete processor {n}")); check("delete processor", unsafe { WHvDeleteVirtualProcessor(self.p, n) }) }
            step("delete the partition");
            check("delete", unsafe { WHvDeletePartition(self.p) });
            step("all is gone")
        }
    }
    fn number(v: u64) -> WHV_REGISTER_VALUE { let mut r: WHV_REGISTER_VALUE = unsafe { std::mem::zeroed() }; r.Reg64 = v; r }
    /// Both begin at 0 and have no end.
    fn segment(selector: u16, attributes: u16) -> WHV_REGISTER_VALUE { WHV_REGISTER_VALUE { Segment: WHV_X64_SEGMENT_REGISTER { Base: 0, Limit: u32::MAX, Selector: selector, Anonymous: WHV_X64_SEGMENT_REGISTER_0 { Attributes: attributes } } } }
    fn table(base: u64, limit: u16) -> WHV_REGISTER_VALUE { WHV_REGISTER_VALUE { Table: WHV_X64_TABLE_REGISTER { Pad: [0; 3], Limit: limit, Base: base } } }
    fn say(e: &Exit) { println!("exit {:#x} at {:#x}, port {:#x}, length {}", e.why, e.rip, e.port, e.length) }
    fn capability(code: WHV_CAPABILITY_CODE) -> Option<u64> {
        let (mut v, mut n) = ([0u64; 8], 0);
        let r = unsafe { WHvGetCapability(code, v.as_mut_ptr() as *mut c_void, 64, &mut n) };
        (r >= 0).then_some(v[0])
    }

    pub fn main() {
        std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(10)); println!("TIME IS UP in the step above"); let _ = std::io::stdout().flush(); std::process::exit(3) });
        let args: Vec<String> = std::env::args().skip(1).collect();
        let more = args.get(1).map_or("", |s| s);
        println!("hypervisor: {:?}", capability(WHvCapabilityCodeHypervisorPresent).map(|v| v as u32));
        match args.first().map_or("", |s| s) {
            "long" => long(),
            "start" => start(more == "plain"),
            "interrupt" => interrupt(more == "busy"),
            "clock" => clock(more == "hv"),
            "cpuid" => cpuid(more),
            "exits" => exits(),
            "memory" => memory(more == "touched"),
            _ => println!("probe long | start [plain] | interrupt [busy] | clock [hv] | cpuid [list|exit] | exits | memory [touched]"),
        }
    }

    fn long() {
        let m = Machine::new(1, |_| {});
        m.start(0, &raw const g_long, &raw const g_start);
        step("run");
        let e = m.run(0);
        say(&e);
        println!("{}", if e.port == 0x99 { "ok" } else { "WRONG" });
        m.end()
    }

    fn start(plain: bool) {
        let m = Machine::new(2, |_| {});
        m.copy(SECOND, &raw const g_second, &raw const g_halt);
        if !plain {
            step("processor 1 waits to be started");
            m.set(1, &[(WHvRegisterInternalActivityState, number(1))])
        }
        m.start(0, &raw const g_start, &raw const g_second);
        std::thread::scope(|s| {
            let second = s.spawn(|| { step("run processor 1"); m.run(1) });
            step("run processor 0");
            let e = m.run(0);
            say(&e);
            println!("{}", if e.port == 0x99 && m.word(DATA) as u8 == 1 { "ok" } else { "WRONG" });
            step("cancel processor 1");
            check("cancel", unsafe { WHvCancelRunVirtualProcessor(m.p, 1, 0) });
            print!("processor 1: ");
            say(&second.join().unwrap())
        });
        m.end()
    }

    fn interrupt(busy: bool) {
        let m = Machine::new(1, |_| {});
        m.copy(0x1_8000, &raw const g_handler, &raw const g_clock);
        // A gate for interrupts in 64-bit code, selector 0x10.
        m.put(IDT + 16 * VECTOR as usize, 0x8000 | 0x10 << 16 | 0x8e00 << 32 | 1 << 48);
        m.put(IDT + 16 * VECTOR as usize + 8, 0);
        if busy { m.start(0, &raw const g_busy, &raw const g_handler) } else { m.start(0, &raw const g_halt, &raw const g_busy) }
        let (ready, over, came) = (AtomicBool::new(false), AtomicBool::new(false), AtomicU64::new(0));
        std::thread::scope(|s| {
            s.spawn(|| {
                step("run");
                loop {
                    let e = m.run(0);
                    if e.why == WHvRunVpExitReasonCanceled && over.load(SeqCst) { return }
                    if e.why != WHvRunVpExitReasonX64IoPortAccess { say(&e); println!("WRONG"); std::process::exit(1) }
                    m.next(0, &e);
                    if e.port == 0x97 { ready.store(true, SeqCst) } else { came.fetch_add(1, SeqCst); }
                }
            });
            while !ready.load(SeqCst) { std::thread::yield_now() }
            std::thread::sleep(Duration::from_millis(20));
            step("interrupts");
            let (begin, mut calls) = (Instant::now(), Duration::ZERO);
            for k in 1..=ROUNDS {
                let c = WHV_INTERRUPT_CONTROL { _bitfield: 0, Destination: 0, Vector: VECTOR };
                let t = Instant::now();
                check("interrupt", unsafe { WHvRequestInterrupt(m.p, &c, size(&c)) });
                calls += t.elapsed();
                while came.load(SeqCst) < k { std::hint::spin_loop() }
            }
            let t = begin.elapsed();
            println!("ok: {} came, {} ns for each until we know of it, {} ns of that for the call", came.load(SeqCst), t.as_nanos() as u64 / ROUNDS, calls.as_nanos() as u64 / ROUNDS);
            over.store(true, SeqCst);
            step("cancel");
            check("cancel", unsafe { WHvCancelRunVirtualProcessor(m.p, 0, 0) })
        });
        m.end()
    }

    fn clock(hv: bool) {
        println!("the computer: counter {:?} Hz, APIC {:?} Hz", capability(WHvCapabilityCodeProcessorClockFrequency), capability(WHvCapabilityCodeInterruptClockFrequency));
        let m = Machine::new(1, |p| if hv {
            let mut b: WHV_SYNTHETIC_PROCESSOR_FEATURES_BANKS = unsafe { std::mem::zeroed() };
            let mut n = 0;
            check("what there is for guests of Hyper-V", unsafe { WHvGetCapability(WHvCapabilityCodeSyntheticProcessorFeaturesBanks, &mut b as *mut _ as _, size(&b), &mut n) });
            let all = unsafe { b.Anonymous.AsUINT64[0] };
            // A hypervisor, of this kind; its counter, hypercalls, numbers of processors, the page for the counter, and frequencies.
            let wanted = all & (1 | 1 << 1 | 1 << 3 | 1 << 7 | 1 << 8 | 1 << 9 | 1 << 11);
            println!("  {} banks: {all:#x}, of which {wanted:#x} are switched on", b.BanksCount);
            b.BanksCount = 1;
            b.Anonymous.AsUINT64 = [wanted];
            check("features for guests of Hyper-V", unsafe { WHvSetPartitionProperty(p, WHvPartitionPropertyCodeSyntheticProcessorFeaturesBanks, &b as *const _ as _, size(&b)) })
        });
        m.start(0, &raw const g_clock, &raw const g_cpuid);
        step("run");
        let e = m.run(0);
        let t = Instant::now();
        if e.port != 0x97 { say(&e); println!("WRONG"); return m.end() }
        std::thread::sleep(Duration::from_millis(500));
        m.next(0, &e);
        let t = t.elapsed();
        let e = m.run(0);
        say(&e);
        for k in 0..7 { println!("cpuid {:#x}: {:08x} {:08x} {:08x} {:08x}", 0x4000_0000 + k, m.word(DATA + 16 * k), m.word(DATA + 16 * k + 4), m.word(DATA + 16 * k + 8), m.word(DATA + 16 * k + 12)) }
        println!("measured: {:.0} Hz; the guest is told: counter {} Hz, APIC {} Hz", (m.long(DATA + 0x108) - m.long(DATA + 0x100)) as f64 / t.as_secs_f64(), m.long(DATA + 0x110), m.long(DATA + 0x118));
        m.end()
    }

    /// What it costs to leave the machine, and what the calls cost that an engine makes then.
    fn exits() {
        let m = Machine::new(1, |_| {});
        m.start(0, &raw const g_ports, &raw const g_memory);
        let (mut run, mut set, mut n) = (Duration::ZERO, Duration::ZERO, 0);
        loop {
            let t = Instant::now();
            let e = m.run(0);
            run += t.elapsed();
            if e.why != WHvRunVpExitReasonX64IoPortAccess { say(&e); println!("WRONG"); break }
            if e.port == 0x99 { break }
            let t = Instant::now();
            m.next(0, &e);
            set += t.elapsed();
            n += 1
        }
        let (t, mut v) = (Instant::now(), number(0));
        for _ in 0..n { check("registers", unsafe { WHvGetVirtualProcessorRegisters(m.p, 0, &WHvX64RegisterRax, 1, &mut v) }) }
        let each = |t: Duration| t.as_nanos() as u64 / n.max(1);
        println!("ok: {n} exits, run {} ns, one register written {} ns, one read {} ns", each(run), each(set), each(t.elapsed()));
        m.end()
    }

    /// What the first use of a page costs the guest.
    fn memory(touched: bool) {
        let m = Machine::new(1, |_| {});
        let pages = (RAM - FRESH) / 4096;
        let each = |t: Duration| t.as_nanos() as u64 / pages as u64;
        if touched {
            let t = Instant::now();
            for k in 0..pages { m.put(FRESH + 4096 * k, 1) }
            println!("this program uses them first: {} ns for a page", each(t.elapsed()))
        }
        m.start(0, &raw const g_memory, &raw const g_end);
        for what in ["first", "second"] {
            let t = Instant::now();
            let e = m.run(0);
            println!("{what} use by the guest: {} ns for a page", each(t.elapsed()));
            if e.why != WHvRunVpExitReasonX64IoPortAccess { say(&e); println!("WRONG"); break }
            m.next(0, &e)
        }
        m.end()
    }

    fn cpuid(how: &str) {
        const LEAVES: [(u32, u32); 11] = [(1, 0), (4, 0), (4, 3), (0xb, 0), (0xb, 1), (0x15, 0), (0x8000_0008, 0), (0x8000_001d, 0), (0x8000_001d, 3), (0x8000_001e, 0), (0x4000_0000, 0)];
        let m = Machine::new(2, |p| match how {
            "list" => {
                // For one processor and one index: all bits of ebx of 0xb, and the highest eight of ebx of 1.
                let list: Vec<WHV_X64_CPUID_RESULT2> = [(0xb, 1, 0, 0x1234, !0), (0xb, 1, 1, 0x5678, !0), (1, 0, 1, 0x4200_0000, 0xff00_0000)].into_iter().map(|(leaf, index, processor, v, mask)| {
                    let mut r: WHV_X64_CPUID_RESULT2 = unsafe { std::mem::zeroed() };
                    (r.Function, r.Index, r.VpIndex) = (leaf, index, processor);
                    r.Flags = WHvX64CpuidResult2FlagSubleafSpecific | WHvX64CpuidResult2FlagVpSpecific;
                    (r.Output.Ebx, r.Mask.Ebx) = (v, mask);
                    r
                }).collect();
                check("list", unsafe { WHvSetPartitionProperty(p, WHvPartitionPropertyCodeCpuidResultList2, list.as_ptr() as _, size_of_val(&list[..]) as u32) })
            }
            "exit" => {
                let (on, list) = (1u64, [1u32]);
                check("exits", unsafe { WHvSetPartitionProperty(p, WHvPartitionPropertyCodeExtendedVmExits, &on as *const _ as _, 8) });
                check("exit list", unsafe { WHvSetPartitionProperty(p, WHvPartitionPropertyCodeCpuidExitList, list.as_ptr() as _, 4) })
            }
            _ => {}
        });
        for (k, l) in LEAVES.iter().chain(&[(u32::MAX, 0)]).enumerate() { m.put(DATA + 0x1000 + 8 * k, l.0 as u64 | (l.1 as u64) << 32) }
        if how != "exit" {
            // The second one cannot be asked this way: it waits for a signal, whatever its registers say.
            for n in 0..1 {
                m.start(n, &raw const g_cpuid, &raw const g_loop);
                say(&m.finish(n));
                for (k, l) in LEAVES.iter().enumerate() { println!("processor {n}, cpuid {:#x}.{}: {:08x} {:08x} {:08x} {:08x}", l.0, l.1, m.word(DATA + 16 * k), m.word(DATA + 16 * k + 4), m.word(DATA + 16 * k + 8), m.word(DATA + 16 * k + 12)) }
            }
        }
        m.start(0, &raw const g_loop, &raw const g_ports);
        let (t, mut exits) = (Instant::now(), 0u64);
        let e = loop {
            let e = m.run(0);
            if e.why != WHvRunVpExitReasonX64Cpuid { break e }
            exits += 1;
            let a = unsafe { e.c.Anonymous.CpuidAccess };
            m.set(0, &[(WHvX64RegisterRip, number(e.rip + 2)), (WHvX64RegisterRax, number(a.DefaultResultRax)), (WHvX64RegisterRbx, number(a.DefaultResultRbx)), (WHvX64RegisterRcx, number(a.DefaultResultRcx)), (WHvX64RegisterRdx, number(a.DefaultResultRdx))])
        };
        say(&e);
        println!("cpuid 1: {} ns each, {exits} exits", t.elapsed().as_nanos() as u64 / ROUNDS);
        m.end()
    }
}
