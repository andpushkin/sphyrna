//! How other threads get the attention of the processor, and a clock that does so at a set time.
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

#[derive(Default)]
pub struct Kick {
    /// What a translating engine looks at from time to time.
    flag: OnceLock<&'static AtomicU64>,
    called: Mutex<bool>,
    wake: Condvar,
}
impl Kick {
    pub fn attach(&self, flag: &'static AtomicU64) { let _ = self.flag.set(flag); }
    pub fn now(&self) {
        if let Some(f) = self.flag.get() { f.store(1, Release) }
        *self.called.lock().unwrap() = true;
        self.wake.notify_one();
    }
    /// Until somebody calls, or for so long.
    pub fn sleep(&self, most: Duration) {
        let g = self.called.lock().unwrap();
        *self.wake.wait_timeout_while(g, most, |c| !*c).unwrap().0 = false;
    }
}

/// Kicks once when the guest's clock reaches a value.
/// `until` says how long it is until the clock gets there.
pub struct Alarm(Arc<(Mutex<u64>, Condvar)>);
impl Alarm {
    pub fn new(kick: Arc<Kick>, until: fn(u64) -> Duration) -> Alarm {
        let a = Arc::new((Mutex::new(u64::MAX), Condvar::new()));
        let shared = a.clone();
        std::thread::Builder::new().name("alarm".into()).spawn(move || {
            let (at, changed) = &*shared;
            let mut g = at.lock().unwrap();
            loop {
                let left = if *g == u64::MAX { Duration::from_secs(3600) } else { until(*g) };
                if left.is_zero() { *g = u64::MAX; kick.now(); continue }
                g = changed.wait_timeout(g, left).unwrap().0;
            }
        }).expect("cannot start a thread");
        Alarm(a)
    }
    /// A later time than before needs no wake-up here: the thread looks again when the old one is reached.
    pub fn set(&self, at: u64) {
        let mut g = self.0.0.lock().unwrap();
        let sooner = at < *g;
        *g = at;
        if sooner { self.0.1.notify_one() }
    }
}
