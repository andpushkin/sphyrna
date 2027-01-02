//! x86-64 machines on x86-64: the processors run the guest's code themselves. The kernel of the host does the APICs and their timers;
//! all other devices are ours.
use crate::ioctl;
use crate::x86::vm::{Regs, Segment, Sregs, Table, CREATE_VCPU, CREATE_VM, GET_CPUID, GET_SREGS, RUN, RUN_SIZE, SET_CPUID, SET_MEMORY, SET_MSRS, SET_REGS, SET_SREGS};
use sphyrna_machine::pc::{boot::Start, cpuid::{describe, Leaf}, Machine};
use sphyrna_mem::End;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

// More of KVM's interface.
const SET_TSS: u64 = 0xae47;
const SET_IDENTITY: u64 = 0x4008_ae48;
const CREATE_APICS: u64 = 0xae60;
const RAISE: u64 = 0x4008_ae61;
/// Three pages and one that older processors of Intel need for real mode. Nothing of the machine is there.
const TSS: u64 = 0xfffb_d000;
const IDENTITY: u64 = 0xfffb_c000;

/// A machine that is not started yet.
pub struct Vm { vm: OwnedFd, kvm: File, processors: Vec<Processor> }

impl Vm {
    pub fn new(processors: usize) -> Result<Vm> {
        let kvm = File::options().read(true).write(true).open("/dev/kvm").map_err(|e| Error::new(e.kind(), format!("/dev/kvm: {e}")))?;
        // SAFETY: a new file that is ours.
        let vm = unsafe { OwnedFd::from_raw_fd(ioctl(kvm.as_raw_fd(), CREATE_VM, 0)?) };
        ioctl(vm.as_raw_fd(), SET_IDENTITY, &IDENTITY as *const u64 as u64)?;
        ioctl(vm.as_raw_fd(), SET_TSS, TSS)?;
        ioctl(vm.as_raw_fd(), CREATE_APICS, 0)?;
        let all = (0..processors).map(|n| Processor::new(&kvm, &vm, n as u32, processors as u32)).collect::<Result<_>>()?;
        Ok(Vm { vm, kvm, processors: all })
    }
    /// How the machine tells about an interrupt of a device.
    pub fn raise(&self) -> Result<Box<dyn FnMut(u32) + Send>> {
        let vm = self.vm.try_clone()?;
        Ok(Box::new(move |pin| {
            // By an edge.
            for level in [1u32, 0] {
                let l = [pin, level];
                if let Err(e) = ioctl(vm.as_raw_fd(), RAISE, l.as_ptr() as u64) { eprintln!("sphyrna: interrupt {pin}: {e}") }
            }
        }))
    }
    /// Run until the guest switches off.
    pub fn run(self, m: Machine, start: Start) -> Result<End> {
        let ram = m.ram.clone();
        for (n, (at, len)) in ram.pieces().into_iter().enumerate() {
            let slot = [n as u64, at, len, ram.host(at, len).unwrap() as u64];
            ioctl(self.vm.as_raw_fd(), SET_MEMORY, slot.as_ptr() as u64)?;
        }
        // The others wait until the guest wakes them.
        self.processors[0].start(&start)?;

        let kick = m.kick.clone();
        let all = Arc::new((Mutex::new(m), OnceLock::new()));
        for (n, mut p) in self.processors.into_iter().enumerate() {
            let (all, kick) = (all.clone(), kick.clone());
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
                std::mem::forget((self.vm, self.kvm));
                return Ok(end)
            }
        }
    }
}

struct Processor { file: OwnedFd, shared: *mut u8 }
// SAFETY: the memory that is shared with the kernel stays, and only the owner uses it.
unsafe impl Send for Processor {}

impl Processor {
    fn new(kvm: &File, vm: &OwnedFd, n: u32, all: u32) -> Result<Processor> {
        let fd = ioctl(vm.as_raw_fd(), CREATE_VCPU, n as u64)?;
        // SAFETY: a new file that is ours.
        let file = unsafe { OwnedFd::from_raw_fd(fd) };
        let size = ioctl(kvm.as_raw_fd(), RUN_SIZE, 0)? as usize;
        // SAFETY: as KVM's documentation wants it.
        let p = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0) };
        if p == libc::MAP_FAILED { return Err(Error::last_os_error()) }

        const MOST: usize = 256;
        let mut b = vec![0u32; 2 + 10 * MOST];
        b[0] = MOST as u32;
        ioctl(kvm.as_raw_fd(), GET_CPUID, b.as_mut_ptr() as u64)?;
        let mut leaves: Vec<Leaf> = b[2..].chunks_exact(10).take(b[0] as usize).map(|l| l.try_into().unwrap()).collect();
        describe(&mut leaves, n, all);
        let b: Vec<u32> = [leaves.len() as u32, 0].into_iter().chain(leaves.into_iter().flatten()).collect();
        ioctl(fd, SET_CPUID, b.as_ptr() as u64)?;
        // Memory is cached unless page tables say otherwise. Without this Linux believes that nothing is.
        // And `rep movs` is fast, which KVM denies unless it is told: Linux then uses only half of what cpuid says about it, and `memmove` of 5.15
        // writes over the kernel on Intel's processors with FSRM. The other two bits are KVM's own: no traces of branches and no PEBS.
        let m = [2u64, 0x2ff, 1 << 11 | 6, 0x1a0, 1 << 12 | 1 << 11 | 1];
        if ioctl(fd, SET_MSRS, m.as_ptr() as u64)? != 2 { return Err(Error::other("the kind of memory and the processor's features cannot be set")) }
        Ok(Processor { file, shared: p as *mut u8 })
    }
    /// Begin as the boot protocol wants it.
    fn start(&self, s: &Start) -> Result<()> {
        let fd = self.file.as_raw_fd();
        let mut r = Sregs::default();
        ioctl(fd, GET_SREGS, &mut r as *mut _ as u64)?;
        let data = Segment { limit: u32::MAX, selector: 0x18, kind: 3, present: 1, db: 1, s: 1, g: 1, ..Segment::default() };
        r.cs = Segment { selector: 0x10, kind: 11, db: 0, l: 1, ..data };
        (r.ds, r.es, r.ss, r.fs, r.gs) = (data, data, data, data, data);
        r.gdt = Table { base: s.gdt, limit: s.gdt_limit as u16, ..Table::default() };
        // Protection and paging, 64-bit page tables, long mode.
        (r.cr0, r.cr3, r.cr4, r.efer) = (0x8000_0033, s.cr3, 1 << 5, 1 << 8 | 1 << 10);
        if s.bits == 32 {
            (r.cs.db, r.cs.l) = (1, 0);
            (r.cr0, r.cr4, r.efer) = (0x33, 0, 0);
        }
        ioctl(fd, SET_SREGS, &r as *const _ as u64)?;
        let r = Regs { rip: s.rip, rsi: s.rsi, rflags: 2, ..Regs::default() };
        ioctl(fd, SET_REGS, &r as *const _ as u64).map(|_| ())
    }
    fn run(&mut self, m: &Mutex<Machine>) -> Result<End> {
        // SAFETY: fields of `struct kvm_run` and the page after it, all inside of what was mapped, while the processor stands still.
        let field = |at: usize| unsafe { self.shared.add(at) };
        loop {
            match ioctl(self.file.as_raw_fd(), RUN, 0) {
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => continue,
                r => r?,
            };
            // SAFETY: as above.
            let why = unsafe { (field(8) as *const u32).read_volatile() };
            match why {
                // Ports: direction, size, port, how often, and where the data is.
                2 => unsafe {
                    let (out, size, port) = (field(32).read_volatile() == 1, field(33).read_volatile() as usize, (field(34) as *const u16).read_volatile());
                    let (count, at) = ((field(36) as *const u32).read_volatile() as usize, (field(40) as *const u64).read_volatile() as usize);
                    let mut m = m.lock().unwrap();
                    for k in 0..count {
                        let data = field(at + k * size);
                        if out {
                            let mut v = [0; 4];
                            for (j, b) in v.iter_mut().enumerate().take(size) { *b = data.add(j).read_volatile() }
                            m.port_out(port, size, u32::from_le_bytes(v))
                        } else { for (j, b) in m.port_in(port).to_le_bytes().into_iter().enumerate().take(size) { data.add(j).write_volatile(b) } }
                    }
                    if let Some(end) = m.over() { return Ok(end) }
                    // Text without the end of a line is written soon, but not letter by letter.
                    if m.has_output() { m.kick.now() }
                },
                // An access to a device: address, 8 bytes of data, length and direction.
                6 => unsafe {
                    let (at, size) = ((field(32) as *const u64).read_volatile(), (field(48) as *const u32).read_volatile() as usize);
                    let data = field(40) as *mut u64;
                    let mut m = m.lock().unwrap();
                    if field(52).read_volatile() == 0 { data.write_volatile(m.read(at, size)) }
                    else {
                        let v = data.read_volatile();
                        m.write(at, if size < 8 { v & ((1 << (8 * size)) - 1) } else { v })
                    }
                },
                // An exception while handling one while handling one: a real computer starts again.
                8 => return Ok(End::Reset),
                k => return Err(Error::other(format!("KVM stopped with reason {k}, {:#x}", unsafe { (field(32) as *const u64).read_volatile() }))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A guest of a few instructions asks for its number in two ways, reads the calendar, a device and what is switched on, and switches off.
    #[test]
    fn a_small_guest() {
        if let Err(e) = File::options().read(true).write(true).open("/dev/kvm") { eprintln!("not tested: /dev/kvm: {e}"); return }
        const CODE: [u8; 72] = [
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
            0xb9, 0xa0, 1, 0, 0,          // mov ecx, 0x1a0
            0x0f, 0x32,                   // rdmsr
            0x89, 0x47, 20,               // mov [rdi + 20], eax
            0x66, 0xba, 0, 6,             // mov dx, 0x600
            0xb8, 0x34, 0, 0, 0,          // mov eax, 0x34
            0x66, 0xef,                   // out dx, ax
            0xf4, 0xeb, 0xfd,             // hlt, again and again
        ];
        let vm = Vm::new(2).unwrap();
        let mut m = Machine::native(16 << 20, 2, vm.raise().unwrap()).unwrap();
        m.add(Box::new(sphyrna_machine::virtio::Entropy::new().unwrap()));
        let ram = m.ram.clone();
        ram.write_bytes(0x10_0000, &CODE);
        // Page tables for the first 4 GiB as they are.
        ram.write(0x1000, 0x2003u64);
        for g in 0..4 { ram.write(0x2000 + 8 * g, 0x3003 + (g << 12)) }
        for k in 0..2048 { ram.write(0x3000 + 8 * k, k << 21 | 0x83) }
        // Segments: 64-bit code and data.
        for (k, v) in [0u64, 0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff].into_iter().enumerate() { ram.write(0x8000 + 8 * k as u64, v) }
        let end = vm.run(m, Start { bits: 64, rip: 0x10_0000, rsi: 0, cr3: 0x1000, gdt: 0x8000, gdt_limit: 31 }).unwrap();
        assert_eq!(end, End::Off);
        let said = |k: u64| ram.read::<u32>(0x2_0000 + 4 * k);
        assert_eq!((said(0) >> 16, said(1) >> 31), (2, 1));
        assert_eq!((said(2), said(3), said(4)), (0, 0x20, u32::from_le_bytes(*b"virt")));
        assert_eq!(said(5) & 1, 1, "Linux believes that rep movs is slow");
    }
}
