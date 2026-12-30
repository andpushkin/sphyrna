//! Pointers to functions, and native code that calls the guest.
use crate::*;

/// Runs the guest from `Cpu::rip` on until it comes to the mark `RETURN`.
pub static NESTED: OnceLock<fn(&mut Cpu)> = OnceLock::new();

pub struct Callback { guest: u64, sig: &'static Sig }

// x17 points to the `Callback`. Everything else is as the native caller left it.
std::arch::global_asm!(
    ".hidden seam_callback_entry", ".globl seam_callback_entry", ".hidden seam_callback",
    "seam_callback_entry:",
    "stp x29, x30, [sp, #-144]!", "mov x29, sp",
    "stp x0, x1, [sp, #16]", "stp x2, x3, [sp, #32]", "stp x4, x5, [sp, #48]", "stp x6, x7, [sp, #64]",
    "stp d0, d1, [sp, #80]", "stp d2, d3, [sp, #96]", "stp d4, d5, [sp, #112]", "stp d6, d7, [sp, #128]",
    "mov x0, x17", "add x1, sp, #16", "add x2, sp, #144",
    "bl seam_callback",
    "ldr x0, [sp, #16]", "ldr d0, [sp, #80]",
    "ldp x29, x30, [sp], #144",
    "ret",
);
extern "C" { fn seam_callback_entry(); }
/// Where native code goes on that has jumped to a function of the guest, with x17 set.
pub fn callback_code() -> u64 { seam_callback_entry as *const () as u64 }

/// For a guest function that native code called without our knowing about the pointer.
pub fn universal_callback(guest: u64) -> u64 { callback(guest, universal()) as *const _ as u64 }

fn callback(guest: u64, sig: &'static Sig) -> &'static Callback {
    static ALL: Mutex<Option<HashMap<(u64, usize), &'static Callback>>> = Mutex::new(None);
    ALL.lock().unwrap().get_or_insert_with(HashMap::new).entry((guest, sig as *const _ as usize))
        .or_insert_with(|| Box::leak(Box::new(Callback { guest, sig })))
}

#[no_mangle]
unsafe extern "C" fn seam_callback(cb: &Callback, regs: *mut u64, stack: *const u64) {
    let c = ME.get();
    let (ints, floats) = (regs, regs.add(8));
    if c.is_null() {
        // A thread that a native library made. It has no thread-local data of the guest.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| eprintln!("seam: a native library called the program from a thread of its own; that is not supported yet"));
        *ints = 0;
        *floats = 0;
        return;
    }
    let c = &mut *c;
    let (gpr, rip, jit, outside, nzcv, pf, af, df) = (c.gpr, c.rip, c.jit, c.outside, c.nzcv, c.pf, c.af, c.df);
    // Arguments, from where arm64 has them to where x86-64 has them.
    let (mut ni, mut nf, mut ns, mut gi, mut gf) = (0, 0, 0, 0, 0);
    let mut on_stack = Vec::new();
    for a in &cb.sig.args {
        let float = matches!(a, Kind::Single | Kind::Double);
        let from = if float && nf < 8 { nf += 1; floats.add(nf - 1) } else if !float && ni < 8 { ni += 1; ints.add(ni - 1) }
            else { ns += 1; stack.add(ns - 1) as *mut u64 };
        let v = match a { Kind::Function(s) => to_guest(*from, s, ""), _ => *from };
        if float && gf < 8 { c.xmm[gf] = v as u128; gf += 1 } else if !float && gi < 6 { c.gpr[INT[gi]] = v; gi += 1 } else { on_stack.push(v) }
    }
    if cb.sig.any { for k in 0..8 { c.xmm[k] = *floats.add(k) as u128 } }
    c.gpr[0] = 8; // for functions with variable arguments
    let sp = ((gpr[4] - 256 - 8 * on_stack.len() as u64) & !15) as *mut u64;
    for (k, v) in on_stack.iter().enumerate() { sp.add(k).write(*v) }
    sp.sub(1).write(return_stub());
    c.gpr[4] = sp as u64 - 8;
    c.rip = cb.guest;
    c.outside = 0;
    c.df = 0;
    NESTED.get().expect("set at the start")(c);
    *ints = match cb.sig.result { Kind::Function(s) => to_host(c.gpr[0], s), _ => c.gpr[0] };
    *floats = c.xmm[0] as u64;
    (c.gpr, c.rip, c.jit, c.outside, c.nzcv, c.pf, c.af, c.df) = (gpr, rip, jit, outside, nzcv, pf, af, df);
}

/// Memory for small pieces of code: written at one address, used at another.
struct Pieces { rw: u64, run: u64, used: u64 }
/// For the guest, which never runs it on the host: below 2^47, and not where its own memory starts.
fn for_guest() -> Pieces {
    let p = unsafe { libc::mmap(0x7ffc_0000_0000u64 as _, SPACE as usize, 3, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
    assert!(p != libc::MAP_FAILED);
    Pieces { rw: p as u64, run: p as u64, used: 0 }
}
const SPACE: u64 = 1 << 20;
impl Pieces {
    fn for_host() -> Self {
        unsafe {
            let fd = libc::memfd_create(c"seam-stubs".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0 && libc::ftruncate(fd, SPACE as i64) == 0);
            let rw = libc::mmap(std::ptr::null_mut(), SPACE as usize, 3, libc::MAP_SHARED, fd, 0);
            let run = libc::mmap(std::ptr::null_mut(), SPACE as usize, 5, libc::MAP_SHARED, fd, 0);
            assert!(rw != libc::MAP_FAILED && run != libc::MAP_FAILED);
            libc::close(fd);
            Pieces { rw: rw as u64, run: run as u64, used: 0 }
        }
    }
    fn add(&mut self, b: &[u8]) -> u64 {
        assert!(self.used + b.len() as u64 <= SPACE, "too many pointers to functions");
        let at = self.used;
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), (self.rw + at) as *mut u8, b.len()) }
        self.used += (b.len() as u64 + 15) & !15;
        self.run + at
    }
}
#[derive(Default)]
struct Pointers {
    guest: Option<Pieces>,
    host: Option<Pieces>,
    guest_of: HashMap<u64, u64>,
    host_of: HashMap<(u64, usize), u64>,
    /// What our own pieces of native code stand for.
    made: HashMap<u64, u64>,
}
static POINTERS: Mutex<Option<Pointers>> = Mutex::new(None);
fn pointers<T>(f: impl FnOnce(&mut Pointers) -> T) -> T { f(POINTERS.lock().unwrap().get_or_insert_with(Default::default)) }
fn guest_piece(p: &mut Pointers, b: &[u8]) -> u64 { p.guest.get_or_insert_with(|| for_guest()).add(b) }

/// Fork with `f`. Parent and child must not add to the same shared memory afterwards.
pub fn around_fork(f: impl FnOnce() -> i32) -> i32 {
    pointers(|p| {
        let r = f();
        if r == 0 { p.host = None }
        r
    })
}

/// Call a function of the guest that takes nothing.
pub fn call_guest(c: &mut Cpu, f: u64) -> u64 {
    let (gpr, rip, jit, df) = (c.gpr, c.rip, c.jit, c.df);
    let sp = (c.gpr[4] - 256 & !15) - 8;
    unsafe { (sp as *mut u64).write(return_stub()) }
    c.gpr[4] = sp;
    c.rip = f;
    NESTED.get().expect("set at the start")(c);
    let r = c.gpr[0];
    (c.gpr, c.rip, c.jit, c.df) = (gpr, rip, jit, df);
    r
}

fn return_stub() -> u64 {
    static AT: OnceLock<u64> = OnceLock::new();
    *AT.get_or_init(|| pointers(|p| guest_piece(p, &stub(RETURN))))
}

/// A pointer for the guest to a native function.
pub fn to_guest(host: u64, sig: &'static Sig, name: &str) -> u64 {
    if host == 0 { return 0 }
    pointers(|p| {
        if let Some(g) = p.made.get(&host).or(p.guest_of.get(&host)) { return *g }
        let g = guest_piece(p, &stub(register(name, host, sig)));
        p.guest_of.insert(host, g);
        g
    })
}

/// A pointer for native code to a function of the guest.
pub fn to_host(guest: u64, sig: &'static Sig) -> u64 {
    // Small numbers and -1 have meanings of their own; addresses above are native already.
    if !(4096..1 << 47).contains(&guest) { return guest }
    if let Some(n) = marked(guest).and_then(native) { return n.host }
    let cb = callback(guest, sig);
    pointers(|p| {
        *p.host_of.entry((guest, sig as *const _ as usize)).or_insert_with(|| {
            let mut b = Vec::new();
            // ldr x17, 16 bytes on; ldr x16, 20 bytes on; br x16
            for i in [0x5800_0091u32, 0x5800_00b0, 0xd61f_0200, 0xd503_201f] { b.extend(i.to_le_bytes()) }
            b.extend((cb as *const _ as u64).to_le_bytes());
            b.extend(callback_code().to_le_bytes());
            let at = p.host.get_or_insert_with(Pieces::for_host).add(&b);
            unsafe {
                // Other cores may have fetched what was there before.
                std::arch::asm!("dsb ish", "ic ivau, {a}", "dsb ish", "isb", a = in(reg) at);
            }
            p.made.insert(at, guest);
            at
        })
    })
}
