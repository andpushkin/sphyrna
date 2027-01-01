//! How other threads get the attention of the processor, and a clock that does so at a set time.
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

#[derive(Default)]
pub struct Kick {
    /// What a translating engine looks at from time to time.
    flag: OnceLock<&'static AtomicU64>,
    state: Mutex<State>,
    wake: Condvar,
}
#[derive(Default)]
struct State { called: bool, asleep: bool }
impl Kick {
    pub fn attach(&self, flag: &'static AtomicU64) { let _ = self.flag.set(flag); }
    pub fn now(&self) {
        if let Some(f) = self.flag.get() { f.store(1, Release) }
        let asleep = { let mut s = self.state.lock().unwrap(); s.called = true; s.asleep };
        if asleep { self.wake.notify_one() }
    }
    /// Until somebody calls, or for so long.
    pub fn sleep(&self, most: Duration) {
        let mut g = self.state.lock().unwrap();
        g.asleep = true;
        *self.wake.wait_timeout_while(g, most, |s| !s.called).unwrap().0 = State::default();
    }
}

/// Kicks once when the guest's clock reaches a value.
/// `until` says how long it is until the clock gets there.
pub struct Alarm(Arc<(Mutex<Times>, Condvar)>);
struct Times {
    /// When to kick.
    at: u64,
    /// When the thread looks again by itself.
    looks: u64,
}
impl Alarm {
    pub fn new(kick: Arc<Kick>, until: fn(u64) -> Duration) -> Alarm {
        let a = Arc::new((Mutex::new(Times { at: u64::MAX, looks: u64::MAX }), Condvar::new()));
        let shared = a.clone();
        std::thread::Builder::new().name("alarm".into()).spawn(move || {
            let (times, changed) = &*shared;
            let mut g = times.lock().unwrap();
            // The last time that came, and when the next one may, if they come regularly.
            let (mut last, mut next) = (0, u64::MAX);
            loop {
                if g.at != u64::MAX && until(g.at).is_zero() {
                    next = g.at.saturating_add(g.at.saturating_sub(last));
                    last = g.at;
                    g.at = u64::MAX;
                    kick.now();
                }
                if next != u64::MAX && until(next).is_zero() { next = u64::MAX }
                g.looks = g.at.min(next);
                let left = if g.looks == u64::MAX { Duration::from_secs(3600) } else { until(g.looks).min(Duration::from_secs(3600)) };
                g = changed.wait_timeout(g, left).unwrap().0;
            }
        }).expect("cannot start a thread");
        Alarm(a)
    }
    /// The thread needs no wake-up here if it looks again before that time anyway.
    /// The clock of a kernel ticks thousands of times in a second, and the thread expects the next tick by itself.
    pub fn set(&self, at: u64) {
        let mut g = self.0.0.lock().unwrap();
        g.at = at;
        if at < g.looks { g.looks = at; self.0.1.notify_one() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_call_is_not_lost() {
        let k = Kick::default();
        static FLAG: AtomicU64 = AtomicU64::new(0);
        k.attach(&FLAG);
        k.now();
        assert_eq!(FLAG.load(Relaxed), 1);
        let t = Instant::now();
        k.sleep(Duration::from_secs(60));
        assert!(t.elapsed() < Duration::from_secs(30));
        // It counts once.
        let t = Instant::now();
        k.sleep(Duration::from_millis(20));
        assert!(t.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn alarms() {
        // The number is the time that is left in milliseconds, and it never gets less.
        let k = Arc::new(Kick::default());
        let a = Alarm::new(k.clone(), Duration::from_millis);
        a.set(3_600_000);
        a.set(0);
        let t = Instant::now();
        k.sleep(Duration::from_secs(60));
        assert!(t.elapsed() < Duration::from_secs(30));
    }
}
