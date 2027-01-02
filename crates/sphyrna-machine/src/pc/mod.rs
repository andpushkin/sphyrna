//! A PC without the old parts: 64-bit processors, APICs, ACPI, a serial port and virtio devices.
mod acpi;
mod apic;
pub mod boot;
#[cfg(target_arch = "x86_64")]
pub mod cpuid;
mod keyboard;
mod screen;
mod seats;
pub(crate) use screen::colours;
pub use apic::Message;
pub use seats::{Processor, Seats};

use crate::kick::Kick;
use crate::{serial, terminal, uefi, virtio};
use sphyrna_mem::{End, Ram};
use std::sync::{Arc, Mutex};

const LOCAL: u64 = 0xfee0_0000;
const BOARD: u64 = 0xfec0_0000;
const COM1: u16 = 0x3f8;
/// PCI: where to say what is wanted, and where that is then.
const PCI_ADDRESS: u16 = 0xcf8;
const PCI_DATA: u16 = 0xcfc;
/// virtio devices: one page and one interrupt each.
const WINDOWS: u64 = 0xd000_0000;
const PINS: usize = 5;

/// Who brings interrupts to the processors.
enum Carrier {
    Own(Arc<Seats>),
    /// Somebody else, who gets the pin of the I/O APIC.
    Other(Box<dyn FnMut(u32) + Send>),
    /// Somebody else, who has no I/O APIC and gets what ours sends.
    Messages(Box<dyn FnMut(Message) + Send>),
}

/// Memory and devices. What belongs to a processor is in `seats`.
pub struct Machine {
    pub ram: Arc<Ram>,
    pub kick: Arc<Kick>,
    board: apic::Board,
    serial: serial::Serial,
    clock: u8,
    over: Option<End>,
    windows: Vec<virtio::Window>,
    disks: Vec<uefi::Disk>,
    firmware: Option<Box<uefi::Firmware>>,
    /// Only with the firmware, which tells the guest of them.
    screen: Option<(screen::Screen, keyboard::Keyboard)>,
    /// What was asked for last of the PCI bus.
    pci: u32,
    processors: usize,
    carrier: Carrier,
    /// The processor that uses the devices now.
    user: usize,
}

impl Machine {
    pub fn new(memory: u64, processors: usize) -> std::io::Result<Machine> {
        let seats = Arc::new(seats::seats(processors));
        let m = Machine::with(memory, processors, seats.kick(0), Carrier::Own(seats))?;
        m.ram.crew.set(processors);
        Ok(m)
    }
    /// A machine whose APICs are somebody else's work.
    pub fn native(memory: u64, processors: usize, raise: Box<dyn FnMut(u32) + Send>) -> std::io::Result<Machine> { Machine::with(memory, processors, Arc::default(), Carrier::Other(raise)) }
    /// A machine whose local APICs are somebody else's work, but not the I/O APIC.
    pub fn with_board(memory: u64, processors: usize, send: Box<dyn FnMut(Message) + Send>) -> std::io::Result<Machine> {
        Machine::with(memory, processors, Arc::default(), Carrier::Messages(send))
    }
    fn with(memory: u64, processors: usize, kick: Arc<Kick>, carrier: Carrier) -> std::io::Result<Machine> {
        if memory > crate::MOST_MEMORY { return Err(std::io::Error::other("no more than 63 GiB of memory")) }
        Ok(Machine { ram: crate::memory(memory)?, board: apic::Board::new(), serial: serial::Serial::new(kick.clone()),
            kick, clock: 0, over: None, windows: vec![], disks: vec![], firmware: None, screen: None, pci: 0, processors, carrier, user: 0 })
    }
    /// The machine as each of its processors sees it. When all devices are there and the memory is filled.
    pub fn processors(self) -> Vec<Processor> {
        let Carrier::Own(seats) = &self.carrier else { panic!("these processors are not ours") };
        let (seats, n) = (seats.clone(), self.processors);
        let board = Arc::new(Mutex::new(self));
        (0..n).map(|k| Processor::new(k, seats.clone(), board.clone())).collect()
    }
    /// Describe the machine to the guest. After all devices are there.
    pub fn describe(&self) {
        let w: Vec<_> = (0..self.windows.len()).map(|k| acpi::Window { at: WINDOWS as u32 + 0x1000 * k as u32, size: 0x1000, pin: (PINS + k) as u32 }).collect();
        acpi::write(&self.ram, boot::ACPI, self.processors as u8, &w, self.screen.is_some())
    }
    pub fn add(&mut self, d: Box<dyn virtio::Device>) {
        assert!(PINS + self.windows.len() < apic::PINS, "too many devices");
        self.disks.extend(d.disk());
        self.windows.push(virtio::Window::new(d))
    }
    /// Start what the disks have a boot loader for. Linux gets these words in addition to its command line. `serial`: it shall use
    /// the serial port, even if it does not say so itself.
    pub fn image(&mut self, more: &str, serial: bool) -> std::io::Result<boot::Start> {
        let lines = if terminal::lines().is_some_and(|n| n < 25) { 24 } else { 25 };
        let front = self.serial.front();
        self.screen = Some((screen::Screen::new(self.ram.clone(), front.clone(), lines)?, keyboard::Keyboard::new()));
        self.describe();
        let (f, b) = uefi::Firmware::new(self.ram.clone(), std::mem::take(&mut self.disks), uefi::Platform::Pc { acpi: boot::ACPI }, more, (!serial).then_some((front, lines)))?;
        self.firmware = Some(Box::new(f));
        Ok(boot::Start { bits: 64, rip: b.rip, rsi: 0, cr3: b.cr3, gdt: b.gdt, gdt_limit: 0x1f })
    }

    fn raise(&mut self, pin: usize) {
        match &mut self.carrier {
            Carrier::Other(f) => f(pin as u32),
            _ => { let m = self.board.raise(pin); self.send(m) }
        }
    }
    fn send(&mut self, m: Option<Message>) {
        let Some(m) = m else { return };
        match &mut self.carrier { Carrier::Own(seats) => seats.send(m, self.user, false), Carrier::Messages(f) => f(m), Carrier::Other(_) => {} }
    }

    /// Whether there is text that nobody has seen yet.
    pub fn has_output(&self) -> bool { self.serial.has_output() }
    /// The machine is to start again, says somebody else.
    pub fn stop(&mut self, how: End) { self.over = Some(how) }
    /// The guest has asked for power off or a reset.
    pub fn over(&self) -> Option<End> { self.over }

    pub fn read(&mut self, at: u64, size: usize) -> u64 {
        match at & !0xfff {
            BOARD => self.board.read(at & 0xfff) as u64,
            w => match self.windows.get_mut(((w.wrapping_sub(WINDOWS)) >> 12) as usize) { Some(w) => w.read(at & 0xfff, size), None => u64::MAX },
        }
    }
    pub fn write(&mut self, at: u64, v: u64) {
        match at & !0xfff {
            BOARD => { let m = self.board.write(at & 0xfff, v as u32); self.send(m) }
            w => {
                let k = (w.wrapping_sub(WINDOWS) >> 12) as usize;
                if at & 0xfff == 0x50 && self.kick.watches() { self.kick.now() }
                if self.windows.get_mut(k).is_some_and(|w| w.write(at & 0xfff, v as u32, &self.ram)) { self.raise(PINS + k) }
            }
        }
    }
    /// From now on somebody waits for `kick`, then calls `look` until there was nothing for `LOOK`, and then `poll`. After all devices are there.
    pub fn watch(&mut self) { self.kick.watch(); for w in &mut self.windows { w.watched = true } }
    /// Do what waits for the devices, without asking the guest to tell of more. Whether there was something.
    pub fn look(&mut self) -> bool {
        let mut any = false;
        for k in 0..self.windows.len() {
            let (found, tell) = self.windows[k].look(&self.ram);
            any |= found;
            if tell { self.raise(PINS + k) }
        }
        any
    }
    /// Pages with what the guest reads from its virtio devices, and where they belong. They are always up to date, so that it can read them itself.
    pub fn pages(&mut self) -> std::io::Result<Vec<(u64, *mut u8)>> {
        self.windows.iter_mut().enumerate().map(|(k, w)| Ok((WINDOWS + 0x1000 * k as u64, w.show()?))).collect()
    }
    /// Take in what happened on other threads.
    pub fn poll(&mut self) {
        if self.serial.poll() { self.raise(4) }
        if let Some((_, k)) = &mut self.screen {
            let typed: Vec<u8> = std::mem::take(&mut *self.serial.front().typed.lock().unwrap()).into();
            if !typed.is_empty() && k.typed(&typed) { self.raise(1) }
        }
        for k in 0..self.windows.len() { if self.windows[k].work(&self.ram) { self.raise(PINS + k) } }
    }

    pub fn port_in(&mut self, port: u16) -> u32 {
        if let Some((s, k)) = &mut self.screen {
            match port {
                keyboard::DATA | keyboard::COMMAND => { let (b, more) = k.read(port); if more { self.raise(1) } return b as u32 }
                screen::FIRST..=screen::LAST => return s.read(port) as u32,
                PCI_ADDRESS => return self.pci,
                PCI_DATA..=0xcff => return bridge(self.pci) >> (8 * (port - PCI_DATA)),
                _ => {}
            }
        }
        match port {
            COM1..=0x3ff => self.serial.read(port - COM1) as u32,
            0x71 => calendar(self.clock, crate::seconds()) as u32,
            0x601 => 0,
            _ => u32::MAX,
        }
    }
    pub fn port_out(&mut self, port: u16, size: usize, v: u32) {
        if let Some((s, k)) = &mut self.screen {
            match port {
                keyboard::DATA | keyboard::COMMAND => { if k.write(port, v as u8) { self.raise(1) } return }
                screen::FIRST..=screen::LAST => return s.write(port, size, v),
                PCI_ADDRESS if size == 4 => return self.pci = v,
                _ => {}
            }
        }
        match port {
            COM1..=0x3ff => if self.serial.write(port - COM1, v as u8) { self.raise(4) },
            0x70 => self.clock = v as u8 & 0x7f,
            acpi::SLEEP if v == (acpi::OFF as u32) << 2 | 1 << 5 => self.over = Some(End::Off),
            uefi::PORT => if let Some(f) = &mut self.firmware { if let Some(how) = f.ask(&mut self.serial) { self.over = Some(how) } },
            acpi::RESET => self.over = Some(End::Reset),
            _ => {}
        }
    }
}

/// The PCI bus has nothing but the bridge that leads to it. Without one, Linux does not finish its list of what is where in memory,
/// and does not find memory that was set aside.
fn bridge(asked: u32) -> u32 {
    match asked & !3 {
        0x8000_0000 => 0x0008_1b36,
        // Its kind: a host bridge.
        0x8000_0008 => 0x0600_0000,
        0x8000_0001..0x8000_0100 => 0,
        _ => u32::MAX,
    }
}

/// The battery-backed clock, in UTC, as binary-coded decimals. `t`: seconds since 1970.
pub(crate) fn calendar(n: u8, t: u64) -> u8 {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// An interrupt of a device goes to the processors as the guest has told the I/O APIC, and waits while that is not so.
    #[test]
    fn a_board_without_processors() {
        let sent = Arc::new(Mutex::new(vec![]));
        let to = sent.clone();
        let mut m = Machine::with_board(2 << 20, 1, Box::new(move |m| to.lock().unwrap().push(m))).unwrap();
        m.raise(4);
        assert_eq!(*sent.lock().unwrap(), []);
        m.write(0xfec0_0000, 0x10 + 2 * 4);
        m.write(0xfec0_0010, 0x41);
        assert_eq!(std::mem::take(&mut *sent.lock().unwrap()), [Message(0x41)]);
        m.raise(4);
        assert_eq!(*sent.lock().unwrap(), [Message(0x41)]);
    }

    #[test]
    fn one_bridge() {
        assert_eq!([0x8000_0000, 0x8000_0008, 0x8000_0010, 0x8000_0100, 0x8000_0800, 0x8001_0000, 0].map(bridge), [0x0008_1b36, 0x0600_0000, 0, u32::MAX, u32::MAX, u32::MAX, u32::MAX]);
    }

    /// Second, minute, hour, day of the week from Sunday, day, month, year and century.
    fn date(t: u64) -> [u8; 8] { [0, 2, 4, 6, 7, 8, 9, 0x32].map(|n| calendar(n, t)) }

    #[test]
    fn dates() {
        assert_eq!(date(0), [0, 0, 0, 5, 1, 1, 0x70, 0x19]);
        assert_eq!(date(951_782_400), [0, 0, 0, 3, 0x29, 2, 0, 0x20]);
        assert_eq!(date(1_709_210_096), [0x56, 0x34, 0x12, 5, 0x29, 2, 0x24, 0x20]);
        assert_eq!(date(4_102_444_799), [0x59, 0x59, 0x23, 5, 0x31, 0x12, 0x99, 0x20]);
        // 2100 is no leap year.
        assert_eq!(date(4_107_542_400), [0, 0, 0, 2, 1, 3, 0, 0x21]);
    }

    /// Every day of 400 years, counted one by one.
    #[test]
    fn days_follow_each_other() {
        let (mut year, mut month, mut day) = (1970u32, 1u32, 1u32);
        for d in 0..146_097u64 {
            let bcd = |v: u32| (v / 10 << 4 | v % 10) as u8;
            assert_eq!(date(d * 86400)[3..], [((d + 4) % 7 + 1) as u8, bcd(day), bcd(month), bcd(year % 100), bcd(year / 100)], "{year}-{month}-{day}");
            let leap = year % 4 == 0 && year % 100 != 0 || year % 400 == 0;
            let last = match month { 2 => 28 + leap as u32, 4 | 6 | 9 | 11 => 30, _ => 31 };
            day += 1;
            if day > last { (day, month) = (1, month + 1) }
            if month > 12 { (month, year) = (1, year + 1) }
        }
        assert_eq!((year, month, day), (2370, 1, 1));
    }
}
