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
            // It may have been a request to switch off.
            c.sys.asked = true;
            c.pc += 4
        }
        Trap::Wait => {
            c.pc += 4;
            c.poll();
            if c.waiting == 0 && c.sys.bus.over().is_none() { c.sys.bus.sleep(); c.poll() }
        }
        t => c.raise(t),
    }
}

/// Until the guest switches off. `pending` is what other threads set.
pub fn run(c: &mut Cpu, pending: &AtomicU64) -> End {
    loop {
        if c.sys.asked || pending.load(Relaxed) != 0 {
            pending.store(0, SeqCst);
            c.poll();
            if let Some(e) = c.sys.bus.over() { return e }
        }
        c.interrupt();
        if let Err(t) = step(c) { finish(c, t) }
        if !c.sys.notes.is_empty() { c.sys.notes.clear() }
    }
}
