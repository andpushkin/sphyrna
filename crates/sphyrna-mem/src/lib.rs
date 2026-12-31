//! What every way to run a machine shares, translated here or by KVM elsewhere:
//! the guest's memory, how a processor reaches devices, and the clock.
mod ram;

pub use ram::{Plain, Ram};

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

/// What only x86 has. The last three are for engines without interrupt controllers of their own.
pub trait PcBus: Bus {
    fn port_in(&mut self, port: u16, size: usize) -> u32;
    fn port_out(&mut self, port: u16, size: usize, v: u32);
    /// Model specific registers outside of the processor's core. None: there is no such register.
    fn msr_read(&mut self, n: u32) -> Option<u64>;
    fn msr_write(&mut self, n: u32, v: u64) -> Option<()>;
    /// Accept the most important waiting interrupt: its vector.
    fn interrupt(&mut self) -> Option<u8>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End { Off, Reset }

/// The time stamp counter of an x86 guest: the host's counter, made faster by a fixed ratio.
pub mod clock {
    pub const RATIO: (u32, u32) = (625, 12);
    pub fn host_hz() -> u64 {
        let v: u64;
        // SAFETY: reads a register that Linux lets programs read.
        #[cfg(target_arch = "aarch64")]
        unsafe { std::arch::asm!("mrs {v}, cntfrq_el0", v = out(reg) v, options(nomem, nostack)) }
        #[cfg(not(target_arch = "aarch64"))]
        { v = 19_200_000 }
        v
    }
    pub fn host() -> u64 {
        let v: u64;
        // SAFETY: as above.
        #[cfg(target_arch = "aarch64")]
        unsafe { std::arch::asm!("isb", "mrs {v}, cntvct_el0", v = out(reg) v, options(nomem, nostack)) }
        #[cfg(not(target_arch = "aarch64"))]
        {
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            v = (START.get_or_init(std::time::Instant::now).elapsed().as_nanos() * 12 / 625) as u64
        }
        v
    }
    pub fn hz() -> u64 { host_hz() * RATIO.0 as u64 / RATIO.1 as u64 }
    pub fn now() -> u64 { host() * RATIO.0 as u64 / RATIO.1 as u64 }
    /// How long it is until `now` gives `at`.
    pub fn until(at: u64) -> std::time::Duration {
        std::time::Duration::from_nanos((at.saturating_sub(now()) as u128 * 1_000_000_000 / hz() as u128) as u64)
    }
}
