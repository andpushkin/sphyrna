//! Runs the processor by interpreting, and does what an instruction asks of the machine.
use crate::{step, Cpu, Trap};
use sphyrna_mem::End;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// An instruction stopped with a trap: let the guest's kernel, the firmware or time go on.
pub fn finish(c: &mut Cpu, t: Trap) {
    match t {
        Trap::Hvc(_) | Trap::Smc(_) => {
            let mut x = [c.x[0], c.x[1], c.x[2], c.x[3]];
            c.sys.bus.call(&mut x);
            c.x[..4].copy_from_slice(&x);
            // It may have been a request to switch off, the machine or this processor.
            c.sys.asked = true;
            c.sys.off = c.sys.bus.is_off();
            c.pc += 4
        }
        Trap::Wait => {
            c.pc += 4;
            c.poll();
            if c.waiting == 0 && c.sys.bus.over().is_none() { c.outside(|s| s.bus.sleep()); c.poll() }
        }
        t => c.raise(t),
    }
}

/// Something was asked for, by others or by this processor. `pending` is what others set. Says if the machine has come to its end.
/// A processor that is off stays in here until somebody starts it.
pub fn attend(c: &mut Cpu, pending: &AtomicU64) -> Option<End> {
    loop {
        pending.store(0, SeqCst);
        c.serve();
        c.poll();
        if let Some(e) = c.sys.bus.over() { return Some(e) }
        if !c.sys.off { return None }
        match c.sys.bus.start() { Some((pc, x0)) => c.begin(pc, x0), None => c.outside(|s| s.bus.sleep()) }
    }
}

/// Until the guest switches off. `pending` is what other threads set.
pub fn run(c: &mut Cpu, pending: &AtomicU64) -> End {
    loop {
        if c.sys.asked || pending.load(Relaxed) != 0 { if let Some(e) = attend(c, pending) { return e } }
        c.interrupt();
        if let Err(t) = step(c) { finish(c, t) }
        if !c.sys.notes.is_empty() { c.sys.notes.clear() }
    }
}
