//! What every way to run a machine shares, translated here or by KVM elsewhere:
//! the guest's memory, how a processor reaches devices, and the clock.
mod bounds;
mod crew;
mod ram;
mod swap;

pub use crew::{Crew, ALL};
pub use ram::{Plain, Ram};
pub use swap::swap_pair;

/// What a processor of any architecture asks of the machine around it.
///
/// An engine calls this for each access that is not RAM. KVM reports such accesses as exits, so its
/// engine can call the same functions.
pub trait Bus: Send {
    fn read(&mut self, at: u64, size: usize) -> u64;
    fn write(&mut self, at: u64, size: usize, v: u64);
    /// The guest has asked for power off or a reset.
    fn over(&self) -> Option<End>;
    /// Take in what happened on other threads and what is due by the clock. Says whether an interrupt waits.
    fn poll(&mut self) -> bool;
    /// Sleep until `poll` has something to do.
    fn sleep(&mut self);
}

/// What a processor wants of another one besides interrupts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// An interrupt that cannot be kept out.
    Nmi,
    /// Forget everything, and wait for the next.
    Init,
    /// Begin in this page, with code for 16 bits.
    Start(u8),
}

/// What only x86 has. The last ones are for engines without interrupt controllers of their own.
pub trait PcBus: Bus {
    fn port_in(&mut self, port: u16, size: usize) -> u32;
    fn port_out(&mut self, port: u16, size: usize, v: u32);
    /// Model specific registers outside of the processor's core. None: there is no such register.
    fn msr_read(&mut self, n: u32) -> Option<u64>;
    fn msr_write(&mut self, n: u32, v: u64) -> Option<()>;
    /// Accept the most important waiting interrupt: its vector.
    fn interrupt(&mut self) -> Option<u8>;
    /// What another processor wants, in the order in which it has to be done.
    fn call(&mut self) -> Option<Call> { None }
    /// Which processor this is, and of how many.
    fn number(&self) -> (usize, usize) { (0, 1) }
}

/// What only arm64 has. System registers go by their names in instructions: op1, CRn, CRm and op2.
pub trait ArmBus: Bus {
    /// Registers of the interrupt controller and the timers. None: there is no such register.
    fn reg_read(&mut self, name: (u32, u32, u32, u32)) -> Option<u64>;
    fn reg_write(&mut self, name: (u32, u32, u32, u32), v: u64) -> Option<()>;
    /// A call to the firmware (PSCI), with its arguments and results.
    fn call(&mut self, x: &mut [u64; 4]);
    /// Whether this processor is switched off, and waits until another one starts it.
    fn is_off(&self) -> bool { false }
    /// Where to begin and with what in x0, if another one has started it.
    fn start(&mut self) -> Option<(u64, u64)> { None }
    /// Which processor this is, and of how many.
    fn number(&self) -> (usize, usize) { (0, 1) }
    /// The same as its register has it.
    fn affinity(&self) -> u32 { 0 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End { Off, Reset }

/// The host's counter, which is also that of an arm64 guest, and the time stamp counter of an x86 guest:
/// the same, made faster by a fixed ratio.
pub mod clock {
    pub const RATIO: (u32, u32) = (625, 12);
    /// The time stamp counter of an x86-64 host is divided by 2 to the power of this, so that its frequency is one that kernels expect.
    pub const SHIFT: u32 = 5;

    #[cfg(target_arch = "aarch64")]
    pub fn host_hz() -> u64 {
        let v: u64;
        // SAFETY: reads a register that Linux lets programs read.
        unsafe { std::arch::asm!("mrs {v}, cntfrq_el0", v = out(reg) v, options(nomem, nostack)) }
        v
    }
    #[cfg(target_arch = "aarch64")]
    pub fn host() -> u64 {
        let v: u64;
        // SAFETY: as above.
        unsafe { std::arch::asm!("isb", "mrs {v}, cntvct_el0", v = out(reg) v, options(nomem, nostack)) }
        v
    }
    #[cfg(target_arch = "x86_64")]
    pub fn host_hz() -> u64 {
        use std::time::{Duration, Instant};
        static HZ: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *HZ.get_or_init(|| {
            use std::arch::x86_64::{__cpuid, _rdtsc};
            // The processor may know: the frequency of its crystal and the ratio to it.
            // SAFETY: every x86-64 processor has this instruction. (Newer compilers know that.)
            #[allow(unused_unsafe)]
            let ask = |n| unsafe { __cpuid(n) };
            if ask(0).eax >= 0x15 {
                let r = ask(0x15);
                if r.eax != 0 && r.ebx != 0 && r.ecx != 0 { return (r.ecx as u64 * r.ebx as u64 / r.eax as u64) >> SHIFT }
            }
            // SAFETY: every x86-64 processor has this counter.
            let tsc = || unsafe { _rdtsc() };
            let (t, c) = (Instant::now(), tsc());
            std::thread::sleep(Duration::from_millis(50));
            let (c, t) = (tsc() - c, t.elapsed());
            (c as u128 * 1_000_000_000 / t.as_nanos()) as u64 >> SHIFT
        })
    }
    #[cfg(target_arch = "x86_64")]
    pub fn host() -> u64 {
        // SAFETY: as above. The fence keeps it behind what the program did before.
        unsafe { std::arch::x86_64::_mm_lfence(); std::arch::x86_64::_rdtsc() >> SHIFT }
    }
    /// How long it is until `host` gives `at`.
    pub fn until_host(at: u64) -> std::time::Duration {
        std::time::Duration::from_nanos((at.saturating_sub(host()) as u128 * 1_000_000_000 / host_hz() as u128) as u64)
    }
    pub fn hz() -> u64 { host_hz() * RATIO.0 as u64 / RATIO.1 as u64 }
    pub fn now() -> u64 { host() * RATIO.0 as u64 / RATIO.1 as u64 }
    /// How long it is until `now` gives `at`.
    pub fn until(at: u64) -> std::time::Duration {
        std::time::Duration::from_nanos((at.saturating_sub(now()) as u128 * 1_000_000_000 / hz() as u128) as u64)
    }
}
