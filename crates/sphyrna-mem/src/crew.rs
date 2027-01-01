//! How the processors of one machine, each on a thread of its own, ask each other to forget something.
//!
//! A processor is *inside* while it may use what it remembers of memory, its TLB above all. Who asks sets the flag of the other and waits until
//! that one has done it or is outside. Before it goes inside again it does what it was asked for. Who waits for another or for a lock is outside itself,
//! so nobody waits for somebody who waits.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
struct Seat {
    inside: AtomicBool,
    /// What the processor looks at in every loop.
    flag: OnceLock<&'static AtomicU64>,
    /// Pages to forget, and how many requests there were and are done.
    pages: Mutex<Vec<u64>>,
    asked: AtomicU64,
    done: AtomicU64,
}

/// All processors of a machine. With only one, nothing here is used.
#[derive(Default)]
pub struct Crew {
    seats: OnceLock<Box<[Seat]>>,
    /// Nobody may go inside now.
    stop: AtomicBool,
    times: AtomicU64,
}

impl Crew {
    /// At most 64. Before the first of them runs.
    pub fn set(&self, n: usize) { if n > 1 { assert!(n <= 64 && self.seats.set((0..n).map(|_| Seat::default()).collect()).is_ok(), "the processors were there already") } }
    /// Whether there is more than one.
    pub fn many(&self) -> bool { self.seats.get().is_some() }
    pub fn attach(&self, me: usize, flag: &'static AtomicU64) { if let Some(s) = self.seats.get() { let _ = s[me].flag.set(flag); } }

    pub fn leave(&self, me: usize) { if let Some(s) = self.seats.get() { s[me].inside.store(false, SeqCst) } }
    /// Inside again. `forget` gets each page that somebody asked for.
    pub fn enter(&self, me: usize, forget: impl FnMut(u64)) {
        let Some(s) = self.seats.get() else { return };
        // First this, then the look at the requests: who asks does it the other way round.
        s[me].inside.store(true, SeqCst);
        self.serve(me, forget)
    }
    /// Do what others have asked for.
    pub fn serve(&self, me: usize, mut forget: impl FnMut(u64)) {
        let Some(s) = self.seats.get().map(|s| &s[me]) else { return };
        while self.stop.load(SeqCst) {
            s.inside.store(false, SeqCst);
            while self.stop.load(SeqCst) { std::thread::yield_now() }
            s.inside.store(true, SeqCst);
        }
        while s.asked.load(SeqCst) != s.done.load(Relaxed) {
            let pages = std::mem::take(&mut *s.pages.lock().unwrap());
            let n = pages.len() as u64;
            for p in pages { forget(p) }
            s.done.fetch_add(n, SeqCst);
        }
    }
    /// All of `who`, one bit for each, have forgotten this page or will before they use it, when this is over. The one who asks must be outside.
    pub fn ask(&self, who: u64, page: u64) {
        let Some(s) = self.seats.get() else { return };
        let others = || s.iter().enumerate().filter(|(k, _)| who >> k & 1 != 0).map(|x| x.1);
        let until: Vec<u64> = others().map(|o| {
            let n = { let mut p = o.pages.lock().unwrap(); p.push(page); o.asked.fetch_add(1, SeqCst) + 1 };
            if let Some(f) = o.flag.get() { f.store(1, Release) }
            n
        }).collect();
        for (o, n) in others().zip(until) {
            let mut tries = 0u32;
            while o.inside.load(SeqCst) && (o.done.load(SeqCst).wrapping_sub(n) as i64) < 0 {
                tries += 1;
                if tries < 200 { std::hint::spin_loop() } else { std::thread::yield_now() }
            }
        }
    }
}

impl Crew {
    /// Do this while all others are outside. Two must not want that at once.
    pub fn alone<T>(&self, me: usize, f: impl FnOnce() -> T) -> T {
        let Some(s) = self.seats.get() else { return f() };
        self.stop.store(true, SeqCst);
        for (k, o) in s.iter().enumerate() {
            if k == me { continue }
            if let Some(f) = o.flag.get() { f.store(1, Release) }
            while o.inside.load(SeqCst) { std::thread::yield_now() }
        }
        let r = f();
        self.times.fetch_add(1, SeqCst);
        self.stop.store(false, SeqCst);
        r
    }
    /// How often somebody was alone. Who comes inside and finds another number than before has missed something.
    pub fn times(&self) -> u64 { self.times.load(SeqCst) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two processors use a page as long as they have not been asked to forget it. Who has asked can rely on it that nobody does.
    #[test]
    fn nobody_uses_what_is_forgotten() {
        let c = Crew::default();
        c.set(3);
        let (used, over) = ([const { AtomicU64::new(0) }; 2], AtomicBool::new(false));
        static FLAGS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
        // Whether the page may be taken, and who has taken it.
        let (free, taken) = (AtomicBool::new(true), AtomicU64::new(0));
        std::thread::scope(|s| {
            for k in 0..2 {
                let (c, used, over, free, taken) = (&c, &used, &over, &free, &taken);
                c.attach(k, &FLAGS[k]);
                s.spawn(move || {
                    let mut mine = false;
                    c.enter(k, |_| ());
                    let mut n = 0u64;
                    while !over.load(Relaxed) {
                        n += 1;
                        if FLAGS[k].swap(0, Acquire) != 0 { c.serve(k, |_| mine = false) }
                        if n % 1000 == 0 { c.leave(k); std::thread::yield_now(); c.enter(k, |_| mine = false) }
                        if !mine { taken.fetch_or(1 << k, SeqCst); mine = free.load(SeqCst) }
                        if mine { used[k].fetch_add(1, Relaxed); }
                    }
                    c.leave(k)
                });
            }
            for n in 0..3000 {
                free.store(false, SeqCst);
                c.ask(taken.swap(0, SeqCst), 7);
                let before = [0, 1].map(|k: usize| used[k].load(Relaxed));
                for _ in 0..50 { std::hint::spin_loop() }
                assert_eq!(before, [0, 1].map(|k: usize| used[k].load(Relaxed)));
                free.store(true, SeqCst);
                if n % 100 == 0 {
                    c.alone(2, || {
                        let before = [0, 1].map(|k: usize| used[k].load(Relaxed));
                        for _ in 0..500 { std::hint::spin_loop() }
                        assert_eq!(before, [0, 1].map(|k: usize| used[k].load(Relaxed)));
                    });
                }
            }
            assert_eq!(c.times(), 30);
            over.store(true, Relaxed)
        });
        assert!(used.iter().all(|u| u.load(Relaxed) > 0));
    }
}
