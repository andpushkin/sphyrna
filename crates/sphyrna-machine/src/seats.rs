//! The places of the processors: what others can reach of them. Each has its interrupt controller behind a lock of its own, so that interrupts
//! between processors do not wait for devices.
use crate::kick::{Alarm, Budget, Kick};
use sphyrna_mem::End;
use std::sync::atomic::{AtomicU8, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// A processor's own interrupt controller and timers.
pub trait Own {
    /// When the next timer is due, by the guest's clock. `u64::MAX`: never.
    fn due(&self) -> u64;
}
struct Seat<L> { local: Mutex<L>, kick: Arc<Kick>, alarm: Alarm }

/// All of them.
pub struct Seats<L> {
    all: Vec<Seat<L>>,
    /// How long it is until the guest's clock gets somewhere.
    until: fn(u64) -> Duration,
    /// How the machine has ended: 1 by power off, 2 by a reset.
    over: AtomicU8,
}
impl<L: Own> Seats<L> {
    pub fn new(processors: usize, until: fn(u64) -> Duration, own: impl Fn(usize) -> L) -> Seats<L> {
        let seat = |k| { let kick = Arc::new(Kick::default()); Seat { local: Mutex::new(own(k)), alarm: Alarm::new(kick.clone(), until), kick } };
        let all: Vec<_> = (0..processors).map(seat).collect();
        if processors > 1 && std::thread::available_parallelism().is_ok_and(|n| n.get() >= processors) {
            let budget = Arc::new(Budget::default());
            for s in &all { s.kick.expect_others(budget.clone()) }
        }
        Seats { all, until, over: AtomicU8::new(0) }
    }
    pub fn count(&self) -> usize { self.all.len() }
    /// That of the first processor looks after the devices.
    pub fn kick(&self, k: usize) -> Arc<Kick> { self.all[k].kick.clone() }
    pub fn call(&self, k: usize) { self.all[k].kick.now() }
    pub fn local(&self, k: usize) -> MutexGuard<'_, L> { self.all[k].local.lock().unwrap() }
    /// Do something with a processor's own controller, and set its alarm if that has changed the time.
    pub fn with<T>(&self, k: usize, f: impl FnOnce(&mut L) -> T) -> T {
        let mut l = self.local(k);
        let due = l.due();
        let r = f(&mut l);
        if l.due() != due { self.all[k].alarm.set(l.due()) }
        r
    }
    /// Until somebody calls, or its timer is due.
    pub fn sleep(&self, k: usize) {
        let due = self.local(k).due();
        let left = if due == u64::MAX { Duration::from_secs(10) } else { (self.until)(due) };
        if !left.is_zero() { self.all[k].kick.sleep(left) }
    }
    /// Stop all processors, if they have not been stopped before.
    pub fn end(&self, how: End) {
        let _ = self.over.compare_exchange(0, match how { End::Off => 1, End::Reset => 2 }, SeqCst, SeqCst);
        for s in &self.all { s.kick.now() }
    }
    pub fn over(&self) -> Option<End> { match self.over.load(SeqCst) { 0 => None, 1 => Some(End::Off), _ => Some(End::Reset) } }
}
