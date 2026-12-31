//! Callbacks from threads that a native library made.
//!
//! Such a thread has no stack and no thread-local data of the guest. So each gets a partner:
//! a thread of the guest, made by the guest's own `pthread_create`, that runs its callbacks
//! while it waits, and ends when it ends.
use crate::callback::{call_guest, sphyrna_callback, Callback};
use crate::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar};

pub static PTHREAD_CREATE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
struct Request { cb: &'static Callback, regs: *mut u64, stack: *const u64 }
// SAFETY: the thread that asks waits, so its stack stays as it is.
unsafe impl Send for Request {}
enum State { Nothing, Do(Request), Done, End }
struct Link { state: Mutex<State>, changed: Condvar }

/// Partners without a thread yet, and how many are being made.
struct Free { ready: Vec<Arc<Link>>, coming: usize }
static FREE: Mutex<Free> = Mutex::new(Free { ready: Vec::new(), coming: 0 });
static CAME: Condvar = Condvar::new();

/// Have a partner ready for the next thread. This runs on a thread of the guest.
pub fn start(c: &mut Cpu) {
    let create = PTHREAD_CREATE.load(Relaxed);
    {
        let mut f = FREE.lock().unwrap();
        if create == 0 || f.coming + f.ready.len() > 0 { return }
        f.coming += 1;
    }
    static SERVE: OnceLock<Sig> = OnceLock::new();
    let sig = SERVE.get_or_init(|| Sig { result: Kind::Int, args: vec![Kind::Int], any: false });
    let f = to_guest(serve as *const () as u64, sig, "partner");
    let mut id = 0u64;
    if call_guest(c, create, &[&raw mut id as u64, 0, f, 0]) as i32 != 0 { FREE.lock().unwrap().coming -= 1 }
}

/// What a partner does. When this returns, the guest's thread ends in the usual way.
extern "C" fn serve(_: u64) -> u64 {
    // Signals of the process are for others, who come back to the guest's code sooner.
    unsafe {
        let mut m: libc::sigset_t = std::mem::zeroed();
        libc::sigfillset(&mut m);
        for s in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL] { libc::sigdelset(&mut m, s); }
        libc::pthread_sigmask(libc::SIG_BLOCK, &m, std::ptr::null_mut());
    }
    let link = Arc::new(Link { state: Mutex::new(State::Nothing), changed: Condvar::new() });
    {
        let mut f = FREE.lock().unwrap();
        f.coming -= 1;
        f.ready.push(link.clone());
        CAME.notify_one();
    }
    let mut first = true;
    loop {
        let r = match *link.changed.wait_while(link.state.lock().unwrap(), |s| !matches!(s, State::Do(_) | State::End)).unwrap() {
            State::Do(r) => r,
            _ => return 0,
        };
        unsafe {
            // This one is taken now.
            if std::mem::take(&mut first) { start(&mut *ME.get()) }
            sphyrna_callback(r.cb, r.regs, r.stack);
        }
        *link.state.lock().unwrap() = State::Done;
        link.changed.notify_all();
    }
}

struct Partner(Arc<Link>);
impl Drop for Partner {
    fn drop(&mut self) {
        *self.0.state.lock().unwrap() = State::End;
        self.0.changed.notify_all();
    }
}
thread_local! { static PARTNER: RefCell<Option<Partner>> = const { RefCell::new(None) } }

/// On the thread of the native library.
pub unsafe fn ask(cb: &'static Callback, regs: *mut u64, stack: *const u64) {
    let link = PARTNER.with_borrow_mut(|p| {
        if p.is_none() {
            let mut f = CAME.wait_while(FREE.lock().unwrap(), |f| f.ready.is_empty() && f.coming > 0).unwrap();
            *p = f.ready.pop().map(Partner);
        }
        p.as_ref().map(|p| p.0.clone())
    });
    let Some(l) = link else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| eprintln!("sphyrna: a native library called the program from a thread of its own, and there is no partner for it"));
        *regs = 0;
        *regs.add(8) = 0;
        return;
    };
    *l.state.lock().unwrap() = State::Do(Request { cb, regs, stack });
    l.changed.notify_all();
    *l.changed.wait_while(l.state.lock().unwrap(), |s| !matches!(s, State::Done)).unwrap() = State::Nothing;
}
