//! The machine around the processor: memory map, interrupt controllers, devices, and the way a
//! kernel gets started. Nothing here knows how the processor's instructions are run.
mod acpi;
mod apic;
pub mod boot;
mod kick;
mod serial;
pub mod terminal;
pub mod virtio;

pub use kick::Kick;

use kick::Alarm;
use seam_mem::{Bus, End, Ram};
use std::sync::Arc;
use std::time::Duration;

const LOCAL: u64 = 0xfee0_0000;
const BOARD: u64 = 0xfec0_0000;
const COM1: u16 = 0x3f8;
/// virtio devices: one page and one interrupt each.
const WINDOWS: u64 = 0xd000_0000;
const PINS: usize = 5;

pub struct Machine {
    pub ram: Arc<Ram>,
    pub kick: Arc<Kick>,
    alarm: Alarm,
    local: apic::Local,
    board: apic::Board,
    serial: serial::Serial,
    clock: u8,
    over: Option<End>,
    windows: Vec<virtio::Window>,
}

impl Machine {
    pub fn new(memory: u64) -> std::io::Result<Machine> {
        // Devices begin at 3 GiB, and nothing is above them yet.
        if memory > 3 << 30 { return Err(std::io::Error::other("no more than 3 GiB of memory yet")) }
        let ram = Arc::new(Ram::new(memory)?);
        let kick = Arc::new(Kick::default());
        Ok(Machine { ram, alarm: Alarm::new(kick.clone()), local: apic::Local::new(), board: apic::Board::new(), serial: serial::Serial::new(kick.clone()),
            kick, clock: 0, over: None, windows: vec![] })
    }
    /// Describe the machine to the guest. After all devices are there.
    pub fn describe(&self) {
        let w: Vec<_> = (0..self.windows.len()).map(|k| acpi::Window { at: WINDOWS as u32 + 0x1000 * k as u32, size: 0x1000, pin: (PINS + k) as u32 }).collect();
        acpi::write(&self.ram, boot::ACPI, 1, &w)
    }
    pub fn add(&mut self, d: Box<dyn virtio::Device>) {
        assert!(PINS + self.windows.len() < apic::PINS, "too many devices");
        self.windows.push(virtio::Window::new(d))
    }

    fn raise(&mut self, pin: usize) { self.board.raise(pin, &mut self.local) }
}

impl Bus for Machine {
    fn read(&mut self, at: u64, size: usize) -> u64 {
        match at & !0xfff {
            LOCAL => self.local.read(at & 0xfff) as u64,
            BOARD => self.board.read(at & 0xfff) as u64,
            w => match self.windows.get_mut(((w.wrapping_sub(WINDOWS)) >> 12) as usize) { Some(w) => w.read(at & 0xfff, size), None => u64::MAX },
        }
    }
    fn write(&mut self, at: u64, _size: usize, v: u64) {
        match at & !0xfff {
            LOCAL => {
                let due = self.local.due;
                self.local.write(at & 0xfff, v as u32);
                if self.local.due != due { self.alarm.set(self.local.due) }
            }
            BOARD => self.board.write(at & 0xfff, v as u32, &mut self.local),
            w => {
                let k = (w.wrapping_sub(WINDOWS) >> 12) as usize;
                if self.windows.get_mut(k).is_some_and(|w| w.write(at & 0xfff, v as u32, &self.ram)) { self.raise(PINS + k) }
            }
        }
    }
    fn port_in(&mut self, port: u16, _size: usize) -> u32 {
        match port {
            COM1..=0x3ff => self.serial.read(port - COM1) as u32,
            0x71 => calendar(self.clock) as u32,
            0x601 => 0,
            _ => u32::MAX,
        }
    }
    fn port_out(&mut self, port: u16, _size: usize, v: u32) {
        match port {
            COM1..=0x3ff => if self.serial.write(port - COM1, v as u8) { self.raise(4) },
            0x70 => self.clock = v as u8 & 0x7f,
            acpi::SLEEP if v == (acpi::OFF as u32) << 2 | 1 << 5 => self.over = Some(End::Off),
            acpi::RESET => self.over = Some(End::Reset),
            _ => {}
        }
    }
    fn over(&self) -> Option<End> { self.over }

    fn msr_read(&mut self, n: u32) -> Option<u64> { match n { 0x1b => Some(LOCAL | 0x900), 0x6e0 => Some(0), _ => None } }
    fn msr_write(&mut self, n: u32, v: u64) -> Option<()> {
        match n {
            0x1b => {}
            0x6e0 => { self.local.set_deadline(v); self.alarm.set(self.local.due) }
            _ => return None,
        }
        Some(())
    }
    fn poll(&mut self) -> bool {
        let due = self.local.due;
        self.local.tick();
        if self.local.due != due { self.alarm.set(self.local.due) }
        if self.serial.poll() { self.raise(4) }
        for k in 0..self.windows.len() { if self.windows[k].work(&self.ram) { self.raise(PINS + k) } }
        self.local.waits()
    }
    fn interrupt(&mut self) -> Option<u8> { self.local.accept() }
    fn sleep(&mut self) {
        let left = if self.local.due == u64::MAX { Duration::from_secs(10) } else { seam_mem::clock::until(self.local.due) };
        if !left.is_zero() { self.kick.sleep(left) }
    }
}

/// The battery-backed clock, in UTC, as binary-coded decimals.
fn calendar(n: u8) -> u8 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // Days since 0000-03-01, so that leap days come last in a year.
    let d = t / 86400 + 719_468;
    let (era, of_era) = (d / 146_097, d % 146_097);
    let y = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * y + y / 4 - y / 100);
    let m = (5 * of_year + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = y + era * 400 + (month <= 2) as u64;
    let v = match n {
        0 => t % 60, 2 => t / 60 % 60, 4 => t / 3600 % 24, 6 => (t / 86400 + 4) % 7 + 1, 7 => of_year - (153 * m + 2) / 5 + 1,
        8 => month, 9 => year % 100, 0x32 => year / 100,
        10 => return 0x26, 11 => return 2, 13 => return 0x80, _ => return 0,
    } as u8;
    v / 10 << 4 | v % 10
}
