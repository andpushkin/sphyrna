//! Runs the processor of a whole machine: interrupts, exceptions, and the code in between.
use seam_mem::End;
use seam_x86::iced_x86::{Decoder, DecoderOptions, Instruction};
use seam_x86::sys::{self, Fault};
use seam_x86::Cpu;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// Decoded instructions by physical address, and the page that code comes from at present.
pub struct Decoded {
    all: Vec<(u64, Instruction)>,
    /// Virtual page with its address space, and where it is.
    here: (u64, u64),
}
const KEPT: usize = 1 << 16;
impl Default for Decoded { fn default() -> Self { Decoded { all: vec![(0, Instruction::default()); KEPT], here: (0, 0) } } }

impl Decoded {
    /// The physical address of `rip`.
    pub fn place(&mut self, c: &mut Cpu) -> Result<u64, Fault> {
        let rip = c.rip;
        let s = c.machine();
        let tag = rip & !4095 | s.space();
        if tag != self.here.0 { self.here = (tag, s.fetch(rip)? & !4095) }
        Ok(self.here.1 | rip & 4095)
    }
    pub fn moved(&mut self) { self.here = (0, 0) }
    pub fn drop_page(&mut self, page: u64) { for a in page << 12..(page + 1) << 12 { self.all[a as usize % KEPT].0 = 0 } }

    pub fn at(&mut self, c: &mut Cpu, place: u64) -> Result<Instruction, Fault> {
        let (at, i) = &self.all[place as usize % KEPT];
        if *at == place && i.ip() == c.rip { return Ok(*i) }
        let i = decode(c, place)?;
        // One that goes on in the next page depends on what is mapped there.
        if place >> 12 == (place + i.len() as u64 - 1) >> 12 {
            c.machine().protect(place >> 12);
            self.all[place as usize % KEPT] = (place, i);
        }
        Ok(i)
    }
}

/// The instruction at `c.rip`, which is at `place` in physical memory.
pub fn decode(c: &mut Cpu, place: u64) -> Result<Instruction, Fault> {
    let rip = c.rip;
    let s = c.machine();
    let mut b = [0u8; 15];
    let here = (4096 - (place & 4095) as usize).min(15);
    for (k, b) in b[..here].iter_mut().enumerate() { *b = s.ram.read(place + k as u64) }
    let one = |b: &[u8]| { let mut d = Decoder::with_ip(64, b, rip, DecoderOptions::NONE); let i = d.decode(); (i, d.last_error()) };
    let (i, e) = one(&b[..here]);
    if here == 15 || e != seam_x86::iced_x86::DecoderError::NoMoreBytes { return Ok(i) }
    let next = s.fetch(rip + here as u64)?;
    for (k, b) in b[here..].iter_mut().enumerate() { *b = s.ram.read(next + k as u64) }
    Ok(one(&b).0)
}

/// What the kick of other threads sets.
pub fn flag(c: &'static mut Cpu) -> (&'static mut Cpu, &'static AtomicU64) {
    // SAFETY: the processor lives as long as the program, and this field is only used as a flag.
    let f = unsafe { AtomicU64::from_ptr(&raw mut c.pending) };
    (c, f)
}

/// Run until the guest asks for power off or a reset.
pub fn run(c: &mut Cpu, pending: &AtomicU64) -> End {
    let mut d = Decoded::default();
    let trace = std::env::var_os("SEAM_TRACE").is_some();
    let (mut n, start) = (0u64, std::time::Instant::now());
    loop {
        if (pending.swap(0, Acquire) != 0) | c.machine().touched.take() {
            let b = c.machine().bus.get_mut();
            if let Some(e) = b.over() { b.poll(); return e }
            c.waiting = b.poll() as u64;
        }
        let shadow = std::mem::take(&mut c.machine().shadow);
        if c.waiting != 0 && c.iflag != 0 && !shadow {
            if let Some(vector) = c.machine().bus.get_mut().interrupt() {
                if !c.raise(Fault { vector, error: None, address: 0 }) { return shut_down(c) }
            }
            c.machine().touched.set(true);
        }
        if c.machine().halted { c.machine().bus.get_mut().sleep(); c.machine().touched.set(true); continue }
        for p in c.machine().ram.take_changed() { d.drop_page(p); c.machine().ram.watch(p, false) }
        if std::mem::take(&mut c.machine().forget) { d.moved() }

        n += 1;
        if trace && n & 0xff_ffff == 0 { eprintln!("seam: {n} instructions in {:?}, at {:#x}", start.elapsed(), c.rip) }
        let r = d.place(c).and_then(|p| d.at(c, p)).and_then(|i| sys::step(c, &i));
        if let Err(f) = r {
            if trace { let level = c.machine().cpl; eprintln!("seam: {f:x?} at {:#x}, level {level}", c.rip) }
            if !c.raise(f) { return shut_down(c) }
        }
    }
}

fn shut_down(c: &mut Cpu) -> End {
    let s = c.machine();
    eprintln!("seam: the guest's processor has shut down after a fault that it could not handle");
    eprintln!("seam: cr2 {:#x} cr3 {:#x} level {}", s.cr2, s.cr3, s.cpl);
    eprintln!("seam: rip {:#x}, registers {:x?}", c.rip, c.gpr);
    End::Reset
}
