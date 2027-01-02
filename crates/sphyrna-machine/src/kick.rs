//! How other threads get the attention of the processor, and a clock that does so at a set time.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Kick {
    /// What a translating engine looks at from time to time.
    flag: OnceLock<&'static AtomicU64>,
    state: Mutex<State>,
    wake: Condvar,
    /// Where calls come in quick succession, from other processors: what all of them may still watch in vain, and since when this one works.
    watch: OnceLock<(Arc<Budget>, Mutex<Instant>)>,
    /// Devices are looked at again and again after each work, for so long.
    look: AtomicBool,
}
/// To wake a thread costs more than that, above all where the system is a guest itself.
pub const LOOK: Duration = Duration::from_micros(50);
/// Calls `look` until there was nothing for `LOOK`. It says whether there was something. Work may never end, so `listen` has its turn each millisecond: for what
/// does not come from a queue. It says whether to go on.
pub fn attend(mut look: impl FnMut() -> bool, mut listen: impl FnMut() -> bool) {
    let (mut last, mut heard) = (Instant::now(), Instant::now());
    loop {
        if look() { last = Instant::now() } else if last.elapsed() >= LOOK { return }
        if heard.elapsed() >= LISTEN {
            if !listen() { return }
            heard = Instant::now()
        }
        for _ in 0..20 { std::hint::spin_loop() }
    }
}
#[test]
fn work_without_end() {
    let (begin, mut heard) = (Instant::now(), 0);
    attend(|| { assert!(begin.elapsed() < Duration::from_secs(1), "nobody listens"); true }, || { heard += 1; heard < 3 });
    assert_eq!(heard, 3);
    // And without work it ends by itself.
    attend(|| false, || true);
}
const LISTEN: Duration = Duration::from_millis(1);
#[derive(Default)]
struct State { called: bool, asleep: bool }
/// To wake a thread takes the host 50 µs and more, and a core that sleeps often becomes slow, above all on phones. So a wait begins with a look at the
/// flag for this long, as KVM does it. Programs that wait for each other on several processors are up to nine times as fast with it, and need less
/// of the processors in all.
const WATCH: Duration = Duration::from_millis(1);
/// For how long all processors of a machine may still watch in vain, in nanoseconds: three times as long as they have worked, as
/// one may work while three wait for it. An idle machine stays idle that way.
#[derive(Default)]
pub struct Budget(AtomicU64);
impl Budget {
    fn add(&self, t: Duration) { if self.0.load(Relaxed) < 50_000_000 { self.0.fetch_add(t.as_nanos().min(50_000_000) as u64, Relaxed); } }
    /// Whether there is enough for one more.
    fn take(&self) -> bool {
        let (one, mut left) = (WATCH.as_nanos() as u64, self.0.load(Relaxed));
        while left >= one { match self.0.compare_exchange(left, left - one, Relaxed, Relaxed) { Ok(_) => return true, Err(now) => left = now } }
        false
    }
}
impl Kick {
    pub fn watch(&self) { self.look.store(true, Relaxed) }
    pub fn watches(&self) -> bool { self.look.load(Relaxed) }
    pub fn attach(&self, flag: &'static AtomicU64) { let _ = self.flag.set(flag); }
    pub fn now(&self) {
        if let Some(f) = self.flag.get() { f.store(1, Release) }
        let asleep = { let mut s = self.state.lock().unwrap(); s.called = true; s.asleep };
        if asleep { self.wake.notify_one() }
    }
    /// To be called before the first sleep. Only where a core is free for each thread that does this.
    pub fn expect_others(&self, all: Arc<Budget>) { let _ = self.watch.set((all, Mutex::new(Instant::now()))); }
    /// Until somebody calls, or for so long.
    pub fn sleep(&self, most: Duration) {
        let (Some((all, since)), Some(f)) = (self.watch.get(), self.flag.get()) else { return self.wait(most) };
        let begin = Instant::now();
        let mut since = since.lock().unwrap();
        all.add(3 * (begin - *since));
        let mut gone = Duration::ZERO;
        if all.take() {
            while f.load(Relaxed) == 0 && gone < WATCH.min(most) { for _ in 0..20 { std::hint::spin_loop() } gone = begin.elapsed() }
            // Not in vain.
            if f.load(Relaxed) != 0 { all.add(WATCH) }
        }
        self.wait(if f.load(Relaxed) != 0 { Duration::ZERO } else { most.saturating_sub(gone) });
        *since = Instant::now()
    }
    fn wait(&self, most: Duration) {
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

    /// One that watches gets each call too, and sleeps when none comes.
    #[test]
    fn two_that_wait_for_each_other() {
        static FLAGS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
        let (k, all) = ([Kick::default(), Kick::default()], Arc::new(Budget::default()));
        for (k, f) in k.iter().zip(&FLAGS) { k.attach(f); k.expect_others(all.clone()) }
        let t = Instant::now();
        // One begins. If both did, two calls could come as one.
        let play = |me: usize| for _ in 0..2000 {
            if me == 0 { k[1].now() }
            while FLAGS[me].swap(0, Acquire) == 0 { k[me].sleep(Duration::from_secs(60)) }
            if me == 1 { k[0].now() }
        };
        std::thread::scope(|s| { s.spawn(|| play(0)); s.spawn(|| play(1)); });
        assert!(t.elapsed() < Duration::from_secs(30));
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
