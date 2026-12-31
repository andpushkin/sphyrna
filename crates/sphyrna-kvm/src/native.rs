//! arm64 machines on arm64: the processors run the guest's code themselves. The kernel of the host does interrupts, timers and the
//! calls to the firmware; devices are ours.
use crate::ioctl;
use sphyrna_machine::arm::{boot::Start, number, Interrupts, Machine, BOARD, LOCAL};
use sphyrna_mem::{Bus, End};
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

// KVM's interface, as far as it is used here.
const CREATE_VM: u64 = 0xae01;
const HAS: u64 = 0xae03;
const RUN_SIZE: u64 = 0xae04;
const CREATE_VCPU: u64 = 0xae41;
const SET_MEMORY: u64 = 0x4020_ae46;
const RAISE: u64 = 0x4008_ae61;
const RUN: u64 = 0xae80;
const SET_REGISTER: u64 = 0x4010_aeac;
const INIT: u64 = 0x4020_aeae;
const PREFERRED: u64 = 0x8020_aeaf;
const CREATE_DEVICE: u64 = 0xc00c_aee0;
const SET_ATTRIBUTE: u64 = 0x4018_aee1;
/// Extension: the size of the guest's physical addresses can be chosen.
const ADDRESS_BITS: u64 = 165;

/// Bits of `INIT`: do not run before the guest asks for it, and PSCI.
const OFF: u32 = 1;
const FIRMWARE: u32 = 1 << 2;
/// Names of registers: of 64 bits, by their place in `struct kvm_regs` in words of 32 bits.
const fn register(at: u64) -> u64 { 0x6030_0000_0010_0000 | at / 4 }

/// The kernel's interrupt controller. Its version: 3 where the processor can do it, or else 2.
fn controller(vm: i32) -> Result<(OwnedFd, Interrupts)> {
    let make = |kind: u32| {
        let mut d = [kind, 0, 0];
        // SAFETY: the kernel made this file for us.
        ioctl(vm, CREATE_DEVICE, d.as_mut_ptr() as u64).map(|_| unsafe { OwnedFd::from_raw_fd(d[1] as i32) })
    };
    if let Ok(g) = make(7) { return Ok((g, Interrupts::V3)) }
    make(5).map(|g| (g, Interrupts::V2)).map_err(|e| Error::new(e.kind(), format!("no interrupt controller: {e}")))
}
fn set(device: i32, group: u32, what: u64, v: u64) -> Result<()> {
    let a = [(group as u64) << 32, what, &v as *const u64 as u64];
    ioctl(device, SET_ATTRIBUTE, a.as_ptr() as u64).map(|_| ())
}

/// A machine that is not started yet.
pub struct Vm { vm: OwnedFd, kvm: File, interrupts: OwnedFd, processors: Vec<Processor>, pub kind: Interrupts }

impl Vm {
    pub fn new(processors: usize) -> Result<Vm> {
        let kvm = File::options().read(true).write(true).open("/dev/kvm").map_err(|e| Error::new(e.kind(), format!("/dev/kvm: {e}")))?;
        // Everything is below 4 GiB. Some processors cannot do the 40 bits that are usual.
        let bits = if ioctl(kvm.as_raw_fd(), HAS, ADDRESS_BITS).unwrap_or(0) > 0 { 32 } else { 0 };
        // SAFETY: a new file that is ours.
        let vm = unsafe { OwnedFd::from_raw_fd(ioctl(kvm.as_raw_fd(), CREATE_VM, bits)?) };
        let (interrupts, kind) = controller(vm.as_raw_fd())?;
        if matches!(kind, Interrupts::V2) && processors > 8 { return Err(Error::other("this computer's interrupt controller allows 8 processors only")) }
        let processors = (0..processors).map(|n| Processor::new(&kvm, &vm, n)).collect::<Result<_>>()?;
        Ok(Vm { vm, kvm, interrupts, processors, kind })
    }
    /// How the machine tells about an interrupt of a device.
    pub fn raise(&self) -> Result<Box<dyn FnMut(u32) + Send>> {
        let vm = self.vm.try_clone()?;
        Ok(Box::new(move |n| {
            // Interrupts of devices are signalled by an edge, and shared by all processors.
            for level in [1u32, 0] {
                let l = [1 << 24 | (32 + n), level];
                if let Err(e) = ioctl(vm.as_raw_fd(), RAISE, l.as_ptr() as u64) { eprintln!("sphyrna: interrupt {n}: {e}") }
            }
        }))
    }
    /// Run until the guest switches off.
    pub fn run(self, m: Machine, start: Start) -> Result<End> {
        let g = self.interrupts.as_raw_fd();
        set(g, 0, match self.kind { Interrupts::V3 => 2, Interrupts::V2 => 0 }, BOARD)?;
        set(g, 0, match self.kind { Interrupts::V3 => 3, Interrupts::V2 => 1 }, LOCAL)?;
        set(g, 4, 0, 0)?;
        let ram = m.ram.clone();
        let slot = [0, 0, ram.size(), ram.host(0, ram.size()).unwrap() as u64];
        ioctl(self.vm.as_raw_fd(), SET_MEMORY, slot.as_ptr() as u64)?;
        for (n, p) in self.processors.iter().enumerate() {
            p.init(self.vm.as_raw_fd(), n > 0)?;
            if n == 0 { p.set(register(0), start.x0)?; p.set(register(256), start.pc)? }
        }

        let kick = m.kick.clone();
        let all = Arc::new((Mutex::new(m), OnceLock::new()));
        for (n, mut p) in self.processors.into_iter().enumerate() {
            let all = all.clone();
            let kick = kick.clone();
            // They are never waited for: they may be asleep in the guest when it is over.
            std::thread::Builder::new().name(format!("processor {n}")).spawn(move || {
                match p.run(&all.0) {
                    Ok(end) => all.0.lock().unwrap().stop(end),
                    Err(e) => { let _ = all.1.set(Error::new(e.kind(), format!("processor {n}: {e}"))); }
                }
                kick.now()
            })?;
        }
        // What other threads have done for the devices is seen here.
        loop {
            kick.sleep(Duration::from_secs(10));
            let mut m = all.0.lock().unwrap();
            m.poll();
            if let Some(e) = all.1.get() { return Err(Error::new(e.kind(), e.to_string())) }
            if let Some(end) = m.over() {
                // The files stay open: processors that still run need them.
                std::mem::forget((self.vm, self.kvm, self.interrupts));
                return Ok(end)
            }
        }
    }
}

struct Processor { file: OwnedFd, shared: *mut u8 }
// SAFETY: the memory that is shared with the kernel stays, and only the owner uses it.
unsafe impl Send for Processor {}

impl Processor {
    fn new(kvm: &File, vm: &OwnedFd, n: usize) -> Result<Processor> {
        let fd = ioctl(vm.as_raw_fd(), CREATE_VCPU, n as u64)?;
        // SAFETY: a new file that is ours.
        let file = unsafe { OwnedFd::from_raw_fd(fd) };
        let size = ioctl(kvm.as_raw_fd(), RUN_SIZE, 0)? as usize;
        // SAFETY: as KVM's documentation wants it.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0) };
        if p == libc::MAP_FAILED { return Err(Error::last_os_error()) }
        Ok(Processor { file, shared: p as *mut u8 })
    }
    fn init(&self, vm: i32, off: bool) -> Result<()> {
        let mut i = [0u32; 8];
        ioctl(vm, PREFERRED, i.as_mut_ptr() as u64)?;
        i[1] |= FIRMWARE | if off { OFF } else { 0 };
        ioctl(self.file.as_raw_fd(), INIT, i.as_ptr() as u64).map(|_| ())
    }
    fn set(&self, name: u64, v: u64) -> Result<()> {
        let r = [name, &v as *const u64 as u64];
        ioctl(self.file.as_raw_fd(), SET_REGISTER, r.as_ptr() as u64).map(|_| ())
    }
    fn run(&mut self, m: &Mutex<Machine>) -> Result<End> {
        // SAFETY: fields of `struct kvm_run`, all inside of what was mapped, while the processor stands still.
        let field = |at: usize| unsafe { self.shared.add(at) };
        loop {
            match ioctl(self.file.as_raw_fd(), RUN, 0) {
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => continue,
                Err(e) if e.raw_os_error() == Some(libc::ENOSYS) => return Err(Error::other("the guest used a device with an instruction that KVM cannot explain")),
                r => r?,
            };
            // SAFETY: as above.
            let why = unsafe { (field(8) as *const u32).read_volatile() };
            match why {
                // An access to a device: address, 8 bytes of data, length and direction.
                6 => unsafe {
                    let (at, size) = ((field(32) as *const u64).read_volatile(), (field(48) as *const u32).read_volatile() as usize);
                    let data = field(40) as *mut u64;
                    let mut m = m.lock().unwrap();
                    if field(52).read_volatile() == 0 { data.write_volatile(m.read(at, size)) }
                    else {
                        let v = data.read_volatile();
                        m.write(at, size, if size < 8 { v & ((1 << (8 * size)) - 1) } else { v });
                        // Text without the end of a line is written soon, but not letter by letter.
                        if m.has_output() { m.kick.now() }
                    }
                },
                // The guest's call to the firmware: off, or start again.
                24 => return match unsafe { (field(32) as *const u32).read_volatile() } {
                    1 => Ok(End::Off),
                    2 => Ok(End::Reset),
                    k => Err(Error::other(format!("the guest stopped with event {k}"))),
                },
                k => return Err(Error::other(format!("KVM stopped with reason {k}"))),
            }
        }
    }
}

/// Whether the names of processors here are those that KVM gives them: 16 in a group.
const _: () = assert!(number(0) == 0 && number(15) == 15 && number(17) == 0x101);
