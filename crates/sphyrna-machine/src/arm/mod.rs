//! A machine for arm64: GICv3, the processor's timers, PSCI, a serial port, a clock and virtio devices, described by a device tree.
pub mod boot;
mod gic;
mod tree;

use crate::kick::{Alarm, Kick};
use crate::{serial, uefi, virtio};
use sphyrna_mem::{clock, ArmBus, Bus, End, Ram};
use std::sync::Arc;
use std::time::Duration;

/// Where the memory that the kernel is told of begins. What is below has the device tree, and is left out because the translator
/// for x86-64 has no fast way to it.
pub const FIRST: u64 = 0x20_0000;
/// virtio devices: one page and one interrupt each.
const WINDOWS: u64 = 0xd000_0000;
pub const BOARD: u64 = 0xe000_0000;
pub const LOCAL: u64 = 0xe010_0000;
const SERIAL: u64 = 0xe100_0000;
const CLOCK: u64 = 0xe101_0000;
/// A write to this asks the firmware.
const DOOR: u64 = 0xe102_0000;
const SERIAL_PIN: usize = 1;
const PINS: usize = 2;
const MOST: usize = gic::LINES - gic::DEVICES - PINS;
/// Interrupts of the virtual and the physical timer.
const TIMERS: [usize; 2] = [27, 30];

/// The versions of the interrupt controller GIC.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Interrupts { V2, V3 }

pub use crate::numbers::number;

/// What brings interrupts to the processors.
enum Controller {
    /// The one here, for a processor that is emulated.
    Own(gic::Gic),
    /// One elsewhere, such as in the kernel, which is told about an interrupt of a device.
    Other(Box<dyn FnMut(u32) + Send>),
}

#[derive(Clone, Copy, Default)]
struct Timer { control: u64, at: u64 }
impl Timer { fn due(&self) -> u64 { if self.control & 3 == 1 { self.at } else { u64::MAX } } }

pub struct Machine {
    pub ram: Arc<Ram>,
    pub kick: Arc<Kick>,
    processors: usize,
    controller: Controller,
    kind: Interrupts,
    alarm: Alarm,
    timers: [Timer; 2],
    due: u64,
    serial: serial::Serial,
    over: Option<End>,
    windows: Vec<virtio::Window>,
    disks: Vec<uefi::Disk>,
    firmware: Option<Box<uefi::Firmware>>,
}

impl Machine {
    pub fn new(memory: u64) -> std::io::Result<Machine> { Machine::with(memory, 1, Controller::Own(gic::Gic::new()), Interrupts::V3) }
    /// A machine whose interrupt controller, timers and calls to the firmware are somebody else's work.
    /// `raise` gets the number of a device's interrupt, from 0.
    pub fn native(memory: u64, processors: usize, kind: Interrupts, raise: Box<dyn FnMut(u32) + Send>) -> std::io::Result<Machine> { Machine::with(memory, processors, Controller::Other(raise), kind) }

    fn with(memory: u64, processors: usize, controller: Controller, kind: Interrupts) -> std::io::Result<Machine> {
        if memory > crate::MOST_MEMORY { return Err(std::io::Error::other("no more than 63 GiB of memory")) }
        let kick = Arc::new(Kick::default());
        Ok(Machine { ram: Arc::new(Ram::new(memory)?), alarm: Alarm::new(kick.clone(), clock::until_host), processors, controller, kind, timers: Default::default(), due: u64::MAX,
            serial: serial::Serial::new(kick.clone()), kick, over: None, windows: vec![], disks: vec![], firmware: None })
    }
    pub fn add(&mut self, d: Box<dyn virtio::Device>) {
        assert!(self.windows.len() < MOST, "too many devices");
        self.disks.extend(d.disk());
        self.windows.push(virtio::Window::new(d))
    }
    /// Start what the disks have a boot loader for. Linux gets these words in addition to its command line.
    pub fn image(&mut self, more: &str) -> std::io::Result<boot::Start> {
        self.ram.write_bytes(boot::TREE, &self.describe("", None));
        let platform = uefi::Platform::Arm { tree: boot::TREE, door: DOOR, first: FIRST };
        let (f, b) = uefi::Firmware::new(self.ram.clone(), std::mem::take(&mut self.disks), platform, more, None)?;
        self.firmware = Some(Box::new(f));
        Ok(boot::Start { pc: b.rip, x0: 0 })
    }

    /// The device tree. After all devices are there.
    pub fn describe(&self, command: &str, initrd: Option<(u64, u64)>) -> Vec<u8> {
        let mut seed = [0u8; 64];
        // Without random numbers the first program that needs some waits, perhaps for ever.
        let _ = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut seed));
        let mut t = tree::Tree::default();
        let pair = |v: u64| [(v >> 32) as u32, v as u32];
        let place = |at: u64, len: u64| [pair(at), pair(len)].concat();
        // Kinds of interrupts: 0 for devices, 1 for private ones; 1 for an edge, 4 for a level.
        t.node("", |t| {
            t.cells("#address-cells", &[2]);
            t.cells("#size-cells", &[2]);
            t.cells("interrupt-parent", &[1]);
            t.text("compatible", &["linux,dummy-virt"]);
            t.text("model", &["sphyrna"]);
            t.node("chosen", |t| {
                t.text("bootargs", &[command]);
                t.text("stdout-path", &["/serial@e1000000"]);
                // No `kaslr-seed`: kernels with random addresses keep their page tables from programs, which makes every system call slower.
                t.bytes("rng-seed", &seed);
                if let Some((from, to)) = initrd { t.cells("linux,initrd-start", &pair(from)); t.cells("linux,initrd-end", &pair(to)) }
            });
            t.node(&format!("memory@{FIRST:x}"), |t| { t.text("device_type", &["memory"]); t.cells("reg", &self.ram.pieces().into_iter().flat_map(|(at, len)| { let from = at.max(FIRST); place(from, at + len - from) }).collect::<Vec<_>>()) });
            t.node("cpus", |t| {
                t.cells("#address-cells", &[1]);
                t.cells("#size-cells", &[0]);
                for k in (0..self.processors).map(number) { t.node(&format!("cpu@{k:x}"), |t| {
                    t.text("device_type", &["cpu"]);
                    t.text("compatible", &["arm,armv8"]);
                    t.text("enable-method", &["psci"]);
                    t.cells("reg", &[k])
                }) }
            });
            t.node("psci", |t| { t.text("compatible", &["arm,psci-1.0", "arm,psci-0.2"]); t.text("method", &["hvc"]) });
            t.node("timer", |t| {
                t.text("compatible", &["arm,armv8-timer"]);
                // Version 2 wants to know the processors too.
                let who = if self.kind == Interrupts::V2 { ((1 << self.processors) - 1) << 8 } else { 0 };
                t.cells("interrupts", &[13, 14, 11, 10].map(|n| [1, n, who | 4]).concat());
                t.bytes("always-on", &[])
            });
            t.node("interrupt-controller@e0000000", |t| {
                t.text("compatible", &[if self.kind == Interrupts::V3 { "arm,gic-v3" } else { "arm,cortex-a15-gic" }]);
                t.cells("#interrupt-cells", &[3]);
                t.cells("#address-cells", &[0]);
                t.bytes("interrupt-controller", &[]);
                t.cells("reg", &match self.kind { Interrupts::V3 => [place(BOARD, 0x1_0000), place(LOCAL, 0x2_0000 * self.processors as u64)], Interrupts::V2 => [place(BOARD, 0x1000), place(LOCAL, 0x2000)] }.concat());
                t.cells("phandle", &[1])
            });
            t.node("apb-clock", |t| {
                t.text("compatible", &["fixed-clock"]);
                t.cells("#clock-cells", &[0]);
                t.cells("clock-frequency", &[24_000_000]);
                t.cells("phandle", &[2])
            });
            t.node("serial@e1000000", |t| {
                t.text("compatible", &["ns16550a"]);
                t.cells("reg", &place(SERIAL, 0x100));
                t.cells("clock-frequency", &[1_843_200]);
                t.cells("interrupts", &[0, SERIAL_PIN as u32, 1])
            });
            t.node("rtc@e1010000", |t| {
                t.text("compatible", &["arm,pl031", "arm,primecell"]);
                t.cells("reg", &place(CLOCK, 0x1000));
                t.cells("interrupts", &[0, 0, 4]);
                t.cells("clocks", &[2]);
                t.text("clock-names", &["apb_pclk"])
            });
            for k in 0..self.windows.len() {
                let at = WINDOWS + 0x1000 * k as u64;
                t.node(&format!("virtio_mmio@{at:x}"), |t| {
                    t.text("compatible", &["virtio,mmio"]);
                    t.cells("reg", &place(at, 0x1000));
                    t.cells("interrupts", &[0, (PINS + k) as u32, 1]);
                    t.bytes("dma-coherent", &[])
                })
            }
        });
        t.finish()
    }

    fn raise(&mut self, pin: usize) { match &mut self.controller { Controller::Own(g) => g.raise(gic::DEVICES + pin), Controller::Other(f) => f(pin as u32) } }
    /// Set the alarm for the timer that is due next.
    fn plan(&mut self) {
        let due = self.timers[0].due().min(self.timers[1].due());
        if due != self.due { self.due = due; self.alarm.set(due) }
    }
    fn tick(&mut self) {
        let Controller::Own(g) = &mut self.controller else { return };
        if self.due == u64::MAX && g.lines == 0 { return }
        let now = clock::host();
        g.lines = 0;
        for (t, n) in self.timers.iter().zip(TIMERS) { if t.due() <= now { g.lines |= 1 << n } }
    }

    /// Whether there is text that nobody has seen yet.
    pub fn has_output(&self) -> bool { self.serial.has_output() }
    /// The machine was switched off, or shall start again, by somebody else's firmware.
    pub fn stop(&mut self, how: End) { self.over = Some(how) }
}

impl Bus for Machine {
    fn read(&mut self, at: u64, size: usize) -> u64 {
        match at {
            SERIAL..0xe100_0008 => return self.serial.read((at - SERIAL) as u16) as u64,
            CLOCK..0xe101_1000 => return clock_register(at - CLOCK),
            _ => {}
        }
        if let Controller::Own(g) = &self.controller {
            match at {
                // The kernel reads some registers of 64 bits.
                BOARD..0xe001_0000 => return g.board_read(at - BOARD, size),
                LOCAL..0xe012_0000 => return g.local_read(at - LOCAL, size),
                _ => {}
            }
        }
        match self.windows.get_mut((at.wrapping_sub(WINDOWS) >> 12) as usize) { Some(w) => w.read(at & 0xfff, size), None => 0 }
    }
    fn write(&mut self, at: u64, size: usize, v: u64) {
        match at {
            SERIAL..0xe100_0008 => { if self.serial.write((at - SERIAL) as u16, v as u8) { self.raise(SERIAL_PIN) } return }
            CLOCK..0xe101_1000 => return,
            DOOR => { if let Some(f) = &mut self.firmware { if let Some(how) = f.ask(&mut self.serial) { self.over = Some(how) } } return }
            _ => {}
        }
        if let Controller::Own(g) = &mut self.controller {
            match at {
                BOARD..0xe001_0000 => return g.board_write(at - BOARD, size, v),
                LOCAL..0xe012_0000 => return g.local_write(at - LOCAL, size, v),
                _ => {}
            }
        }
        let k = (at.wrapping_sub(WINDOWS) >> 12) as usize;
        if self.windows.get_mut(k).is_some_and(|w| w.write(at & 0xfff, v as u32, &self.ram)) { self.raise(PINS + k) }
    }
    fn over(&self) -> Option<End> { self.over }
    fn poll(&mut self) -> bool {
        self.tick();
        if self.serial.poll() { self.raise(SERIAL_PIN) }
        for k in 0..self.windows.len() { if self.windows[k].work(&self.ram) { self.raise(PINS + k) } }
        match &self.controller { Controller::Own(g) => g.waits(), _ => false }
    }
    fn sleep(&mut self) {
        let left = if self.due == u64::MAX { Duration::from_secs(10) } else { clock::until_host(self.due) };
        if !left.is_zero() { self.kick.sleep(left) }
    }
}

impl ArmBus for Machine {
    fn reg_read(&mut self, name: (u32, u32, u32, u32)) -> Option<u64> {
        let Controller::Own(g) = &mut self.controller else { return None };
        match name {
            (0, 4, 6, 0) => g.reg_read((0, 0)),
            (0, 12, m, n) => g.reg_read((m, n)),
            (3, 14, 0, 0) => Some(clock::host_hz()),
            (3, 14, 0, 1 | 2) => Some(clock::host()),
            (3, 14, m @ (2 | 3), n) => {
                let t = self.timers[3 - m as usize];
                match n {
                    0 => Some(t.at.wrapping_sub(clock::host()) as u32 as u64),
                    1 => Some(t.control | (t.control & 1 != 0 && t.at <= clock::host()) as u64 * 4),
                    2 => Some(t.at),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    fn reg_write(&mut self, name: (u32, u32, u32, u32), v: u64) -> Option<()> {
        let Controller::Own(g) = &mut self.controller else { return None };
        match name {
            (0, 4, 6, 0) => g.reg_write((0, 0), v),
            (0, 12, m, n) => g.reg_write((m, n), v),
            (3, 14, m @ (2 | 3), n) => {
                let t = &mut self.timers[3 - m as usize];
                match n {
                    0 => t.at = clock::host().wrapping_add(v as i32 as u64),
                    1 => t.control = v & 3,
                    2 => t.at = v,
                    _ => return None,
                }
                self.plan();
                self.tick();
                Some(())
            }
            _ => None,
        }
    }
    /// For one processor.
    fn call(&mut self, x: &mut [u64; 4]) {
        const UNKNOWN: u64 = -1i64 as u64;
        let known = |n: u32| matches!(n, 0x8400_0000 | 0x8400_0002 | 0x8400_0006 | 0x8400_0008..=0x8400_000a | 0x8400_0001 | 0xc400_0001 | 0xc400_0003 | 0xc400_0004 | 0x8000_0000);
        x[0] = match x[0] as u32 {
            0x8400_0000 => 0x1_0000,
            0x8000_0000 => 0x1_0001,
            0x8400_0001 | 0xc400_0001 => 0,
            // There is no other processor to start: a wrong parameter.
            0xc400_0003 => -2i64 as u64,
            0xc400_0004 => if x[1] == 0 { 0 } else { -2i64 as u64 },
            0x8400_0006 => 2,
            0x8400_0008 => { self.over = Some(End::Off); 0 }
            0x8400_0009 => { self.over = Some(End::Reset); 0 }
            0x8400_000a => if known(x[1] as u32) { 0 } else { UNKNOWN },
            _ => UNKNOWN,
        }
    }
}

/// The clock PL031: seconds since 1970, and the numbers that say what it is.
fn clock_register(at: u64) -> u64 {
    match at {
        0 => crate::seconds() as u32 as u64,
        0x0c => 1,
        0xfe0..=0xfff => [0x31, 0x10, 0x04, 0, 0x0d, 0xf0, 0x05, 0xb1][(at as usize - 0xfe0) / 4],
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A machine that does not read from the terminal.
    fn machine() -> Machine {
        let kick = Arc::new(Kick::default());
        Machine { ram: Arc::new(Ram::new(4 << 20).unwrap()), alarm: Alarm::new(kick.clone(), clock::until_host), processors: 1, controller: Controller::Own(gic::Gic::new()), kind: Interrupts::V3,
            timers: Default::default(), due: u64::MAX, serial: serial::Serial::quiet(), kick, over: None, windows: vec![], disks: vec![], firmware: None }
    }

    #[test]
    fn timers() {
        let mut m = machine();
        let (control, at, left) = ((3, 14, 3, 1), (3, 14, 3, 2), (3, 14, 3, 0));
        m.reg_write(at, 0).unwrap();
        assert_eq!(m.reg_read(control), Some(0));
        // On, and due long ago: bit 2 says so, and the line is up. Bit 1 keeps the line down.
        m.reg_write(control, 1).unwrap();
        assert_eq!(m.reg_read(control), Some(5));
        let lines = |m: &Machine| match &m.controller { Controller::Own(g) => g.lines, _ => unreachable!() };
        assert_eq!(lines(&m), 1 << 27);
        m.reg_write(control, 3).unwrap();
        assert_eq!(lines(&m), 0);
        // An hour from now, by the register that counts down.
        let hour = 3600 * clock::host_hz();
        let v = hour.min(i32::MAX as u64);
        m.reg_write(left, v).unwrap();
        m.reg_write(control, 1).unwrap();
        assert_eq!((m.reg_read(control), lines(&m)), (Some(1), 0));
        let r = m.reg_read(left).unwrap();
        assert!(r <= v && r > v / 2);
        // The physical timer has a line of its own.
        m.reg_write((3, 14, 2, 1), 1).unwrap();
        assert_eq!(lines(&m), 1 << 30);
        assert_eq!(m.reg_read((3, 14, 5, 0)), None);
    }

    #[test]
    fn firmware() {
        let mut m = machine();
        let mut call = |f: u64, a: u64| { let mut x = [f, a, 0, 0]; m.call(&mut x); (x[0] as i32, m.over()) };
        assert_eq!(call(0x8400_0000, 0), (0x1_0000, None));
        assert_eq!(call(0x8400_000a, 0x8400_0008), (0, None));
        assert_eq!(call(0x8400_000a, 0x8400_00ff), (-1, None));
        assert_eq!(call(0xc400_0003, 1), (-2, None));
        assert_eq!(call(0x1234, 0), (-1, None));
        assert_eq!(call(0x8400_0009, 0), (0, Some(End::Reset)));
        assert_eq!(call(0x8400_0008, 0), (0, Some(End::Off)));
    }

    #[test]
    fn devices_at_their_places() {
        let mut m = machine();
        m.add(Box::new(virtio::Entropy::new().unwrap()));
        m.write(SERIAL + 7, 1, 0x5a);
        assert_eq!((m.read(SERIAL + 7, 1), m.read(SERIAL + 5, 1)), (0x5a, 0x60));
        assert_eq!([0, 4, 8].map(|k| m.read(WINDOWS + k, 4)), [0x7472_6976, 2, 4]);
        assert_eq!(m.read(WINDOWS + 0x1000, 4), 0);
        // The numbers by which Linux finds a PL031.
        assert_eq!((0..8).map(|k| m.read(CLOCK + 0xfe0 + 4 * k, 4)).collect::<Vec<_>>(), [0x31, 0x10, 0x04, 0, 0x0d, 0xf0, 0x05, 0xb1]);
        let clock = m.read(CLOCK, 4);
        assert!(crate::seconds() - clock < 10);
    }

    #[test]
    fn description() {
        let mut m = machine();
        m.add(Box::new(virtio::Entropy::new().unwrap()));
        m.processors = 2;
        let t = tree::read(&m.describe("console=ttyS0", Some((0x30_0000, 0x1_0000_0000))));
        assert_eq!(t["/chosen/bootargs"], b"console=ttyS0\0");
        assert_eq!(t["/chosen/linux,initrd-end"], [0, 0, 0, 1, 0, 0, 0, 0]);
        assert_eq!(t["/memory@200000/reg"], [0, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0, 0, 0, 0x20, 0, 0]);
        assert_eq!((&t["/cpus/cpu@0/reg"][..], &t["/cpus/cpu@1/reg"][..]), (&[0, 0, 0, 0][..], &[0, 0, 0, 1][..]));
        assert_eq!(t["/virtio_mmio@d0000000/interrupts"], [0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1]);
        assert!(!t.contains_key("/virtio_mmio@d0001000/interrupts"));
        assert_eq!(t["/interrupt-controller@e0000000/compatible"], b"arm,gic-v3\0");
        assert!(t["/chosen/rng-seed"].iter().any(|b| *b != 0));
    }
}
