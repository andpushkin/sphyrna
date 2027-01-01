//! Runs the processor of a whole machine one instruction after the other.
use super::{step, Fault};
use crate::iced_x86::{Decoder, DecoderError, DecoderOptions, Instruction};
use crate::Cpu;
use sphyrna_mem::End;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// Decoded instructions by physical address, with the version of their page, and the page that code comes from at present.
pub struct Decoded {
    all: Vec<(u64, u64, Instruction)>,
    /// Virtual page with its address space, and where it is.
    here: (u64, u64),
}
const KEPT: usize = 1 << 16;
impl Default for Decoded { fn default() -> Self { Decoded { all: vec![(0, 0, Instruction::default()); KEPT], here: (0, 0) } } }

impl Decoded {
    /// The physical address of `rip`.
    pub fn place(&mut self, c: &mut Cpu) -> Result<u64, Fault> {
        if !c.flat && c.rip > c.seg[1].limit as u64 { return Err(Fault::general(0)) }
        let rip = c.code_at();
        let s = c.machine();
        let tag = rip & !4095 | s.space();
        if tag != self.here.0 { self.here = (tag, s.fetch(rip)? & !4095) }
        Ok(self.here.1 | rip & 4095)
    }
    pub fn moved(&mut self) { self.here = (0, 0) }

    pub fn at(&mut self, c: &mut Cpu, place: u64) -> Result<Instruction, Fault> {
        let (at, version, i) = &self.all[place as usize % KEPT];
        let now = c.machine().ram.version(place >> 12);
        if *at == place && *version == now && i.ip() == c.rip && crate::decoder_bits(i) == c.bits as u32 { return Ok(*i) }
        // The version from before this. If somebody changes the page from now on, what is found here counts only once.
        c.machine().protect(place >> 12);
        let i = decode(c, place)?;
        // One that goes on in the next page depends on what is mapped there.
        if place >> 12 == (place + i.len() as u64 - 1) >> 12 { self.all[place as usize % KEPT] = (place, now, i) }
        Ok(i)
    }
}

/// The instruction at `c.rip`, which is at `place` in physical memory.
pub fn decode(c: &mut Cpu, place: u64) -> Result<Instruction, Fault> {
    let (rip, bits, at) = (c.rip, c.bits as u32, c.code_at());
    let s = c.machine();
    let mut b = s.ram.bytes(place);
    let here = (4096 - (place & 4095) as usize).min(15);
    let one = |b: &[u8]| { let mut d = Decoder::with_ip(bits, b, rip, DecoderOptions::NONE); let i = d.decode(); (i, d.last_error()) };
    let (i, e) = one(&b[..here]);
    if here == 15 || e != DecoderError::NoMoreBytes { return Ok(i) }
    let next = s.fetch(at + here as u64)?;
    b[here..15].copy_from_slice(&s.ram.bytes(next)[..15 - here]);
    Ok(one(&b[..15]).0)
}

/// What the kick of other threads sets.
pub fn flag(c: &'static mut Cpu) -> (&'static mut Cpu, &'static AtomicU64) {
    // SAFETY: the processor lives as long as the program, and this field is only used as a flag.
    let f = unsafe { AtomicU64::from_ptr(&raw mut c.pending) };
    (c, f)
}

/// The processor has given up, as a real one does after a fault in the handling of a fault in the handling of a fault.
pub fn shut_down(c: &mut Cpu) -> End {
    let s = c.machine();
    eprintln!("sphyrna: the guest's processor has shut down after a fault that it could not handle");
    eprintln!("sphyrna: cr2 {:#x} cr3 {:#x} level {}", s.cr2, s.cr3, s.cpl);
    eprintln!("sphyrna: rip {:#x}, registers {:x?}", c.rip, c.gpr);
    End::Reset
}

/// What to do next.
pub enum Next { Run, Again, Over(End) }

/// What happens between two instructions: devices, other processors, interrupts, and sleep.
#[inline]
pub fn between(c: &mut Cpu, pending: &AtomicU64) -> Next {
    if (pending.load(Relaxed) != 0 && pending.swap(0, Acquire) != 0) | c.machine().touched.take() {
        c.machine().serve();
        let b = c.machine().bus.get_mut();
        if let Some(e) = b.over() { b.poll(); return Next::Over(e) }
        c.waiting = b.poll() as u64;
        let mut called = false;
        while let Some(call) = c.machine().bus.get_mut().call() { c.answer(call); called = true }
        if called { c.machine().touched.set(true); return Next::Again }
    }
    if c.machine().parked { return sleep(c) }
    let shadow = std::mem::take(&mut c.machine().shadow);
    if c.machine().nmi && !c.machine().in_nmi && !shadow {
        (c.machine().nmi, c.machine().in_nmi) = (false, true);
        return if c.raise(Fault { vector: 2, error: None, address: 0 }) { Next::Again } else { Next::Over(shut_down(c)) }
    }
    if c.waiting != 0 && c.iflag != 0 {
        c.machine().touched.set(true);
        pending.store(1, Relaxed);
        if !shadow {
            if let Some(vector) = c.machine().bus.get_mut().interrupt() {
                if !c.raise(Fault { vector, error: None, address: 0 }) { return Next::Over(shut_down(c)) }
            }
            return Next::Again
        }
    }
    if c.machine().halted { return sleep(c) }
    Next::Run
}
fn sleep(c: &mut Cpu) -> Next {
    c.machine().outside(|s| s.bus.get_mut().sleep());
    c.machine().touched.set(true);
    Next::Again
}

/// Before the first instruction, on the thread that is the processor from then on.
pub fn begin(c: &mut Cpu, pending: &'static AtomicU64) {
    let s = c.machine();
    let many = s.ram.crew.many();
    s.ram.crew.attach(s.number, pending);
    s.outside(|_| ());
    c.ordered = many as u64;
}

/// After the last instruction. Nobody has to wait for this processor any more.
pub fn over(c: &mut Cpu, e: End) -> End { let s = c.machine(); s.ram.crew.leave(s.number); e }

/// Run until the guest asks for power off or a reset, without translation.
pub fn interpret(c: &mut Cpu, pending: &'static AtomicU64) -> End {
    begin(c, pending);
    let mut d = Decoded::default();
    loop {
        match between(c, pending) { Next::Run => {} Next::Again => continue, Next::Over(e) => return over(c, e) }
        // Instructions that were decoded before know that by themselves.
        c.machine().ram.changes(|_| ());
        if std::mem::take(&mut c.machine().forget) { d.moved() }
        if let Err(f) = d.place(c).and_then(|p| d.at(c, p)).and_then(|i| step(c, &i)) { if !c.raise(f) { let e = shut_down(c); return over(c, e) } }
    }
}
