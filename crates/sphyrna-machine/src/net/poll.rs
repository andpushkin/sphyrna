//! Waits for the host's sockets on a thread, and calls the processor when there is something to do.
use crate::kick::Kick;
use sphyrna_host::net::{Event, Waiter};
use std::io::Result;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Poll {
    /// Who wants to hear of a socket says it here.
    pub waiter: Arc<Waiter>,
    kick: Arc<Kick>,
    events: Mutex<Vec<Event>>,
    any: AtomicBool,
    /// Something is under way that needs a look by the clock.
    pub timers: AtomicBool,
    tick: AtomicBool,
}
const TICK: Duration = Duration::from_millis(100);
impl Poll {
    pub fn new(kick: Arc<Kick>) -> Result<Arc<Poll>> {
        let p = Arc::new(Poll { waiter: Waiter::new()?, kick, events: Mutex::default(), any: AtomicBool::new(false), timers: AtomicBool::new(false), tick: AtomicBool::new(false) });
        let q = p.clone();
        std::thread::Builder::new().name("network".into()).spawn(move || {
            let mut v = Vec::with_capacity(64);
            loop {
                let r = q.waiter.wait(if q.timers.load(Relaxed) { TICK } else { Duration::from_secs(1) }, &mut v);
                if q.timers.load(Relaxed) && v.is_empty() { q.tick.store(true, Relaxed) } else if r.is_err() || v.is_empty() { continue }
                q.events.lock().unwrap().append(&mut v);
                q.call()
            }
        })?;
        Ok(p)
    }
    /// Let the processor look.
    pub fn call(&self) { self.any.store(true, Release); self.kick.now() }
    /// What happened since the last call, and whether to look at the clock.
    pub fn take(&self) -> Option<(Vec<Event>, bool)> {
        if !self.any.swap(false, Acquire) { return None }
        Some((std::mem::take(&mut *self.events.lock().unwrap()), self.tick.swap(false, Relaxed)))
    }
}
