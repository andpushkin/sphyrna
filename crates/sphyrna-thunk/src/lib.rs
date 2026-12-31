//! Calls between the guest and native libraries, in both directions.
//!
//! The guest sees a library of its own kind, whose functions are only a mark: an
//! invalid instruction with a number. The translator puts a native call there.
//! What each function takes comes from tables made from the C headers, see `tools/thunks.py`.
// It runs programs for x86-64 on arm64 only.
#![cfg(target_arch = "aarch64")]
mod callback;
mod elf;
mod helper;
mod overlay;

pub use callback::{around_fork, call_guest, callback_code, to_guest, to_host, universal_callback, NESTED};
pub use elf::library;
pub use overlay::{in_file, Patch};

use sphyrna_x86::Cpu;
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::sync::{Mutex, OnceLock};

/// What an argument or a result is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind { Void, Int, Single, Double,
    /// A result in two integer registers.
    Pair,
    List, Function(&'static Sig) }

#[derive(Debug, PartialEq)]
pub struct Sig {
    pub result: Kind,
    pub args: Vec<Kind>,
    /// There can be more arguments, numbers or pointers. All registers are passed that can hold
    /// one, and `MORE` words of the stack. That is right for up to eight floating point numbers.
    pub any: bool,
}
/// See `Sig::any`.
pub const MORE: usize = 16;
impl Sig {
    fn parse(s: &[u8], at: &mut usize) -> Option<Sig> {
        let kind = |at: &mut usize| {
            let k = match s.get(*at)? { b'v' => Kind::Void, b'i' => Kind::Int, b'f' => Kind::Single, b'd' => Kind::Double, b'p' => Kind::Pair, b'l' => Kind::List,
                b'(' => {
                    *at += 1;
                    Kind::Function(Box::leak(Box::new(Sig::parse(s, at)?)))
                }
                _ => return None };
            *at += 1;
            Some(k)
        };
        let result = kind(at)?;
        if s.get(*at) != Some(&b':') { return None }
        *at += 1;
        let mut args = vec![];
        let mut any = false;
        while *at < s.len() && s[*at] != b')' { if s[*at] == b'*' { any = true; *at += 1 } else { args.push(kind(at)?) } }
        Some(Sig { result, args, any })
    }
    pub fn plain(&self) -> bool { !self.args.iter().chain([&self.result]).any(|k| matches!(k, Kind::Function(_) | Kind::List)) }
}
pub fn universal() -> &'static Sig {
    static S: OnceLock<Sig> = OnceLock::new();
    S.get_or_init(|| Sig { result: Kind::Int, args: vec![Kind::Int; 8], any: true })
}

/// Names in the guest, which are names on the host too; more names on the host; the table; and the
/// short name for the command line.
struct Library { short: &'static str, files: &'static [&'static str], more: &'static [&'static str], table: &'static str }
static LIBRARIES: &[Library] = &[
    Library { short: "gles", files: &["libGLESv2.so.2", "libGLESv2.so"], more: &[], table: include_str!("../tables/gles.txt") },
    Library { short: "egl", files: &["libEGL.so.1", "libEGL.so"], more: &[], table: include_str!("../tables/egl.txt") },
    Library { short: "gl", files: &["libGL.so.1", "libGL.so"], more: &[], table: include_str!("../tables/gl.txt") },
    Library { short: "gl", files: &["libOpenGL.so.0"], more: &["libGL.so.1"], table: include_str!("../tables/gl.txt") },
    Library { short: "vulkan", files: &["libvulkan.so.1", "libvulkan.so"], more: &[], table: include_str!("../tables/vulkan.txt") },
    Library { short: "x11", files: &["libX11.so.6", "libX11.so"], more: &[], table: include_str!("../tables/x11.txt") },
    Library { short: "sdl2", files: &["libSDL2-2.0.so.0", "libSDL2-2.0.so"], more: &[], table: include_str!("../tables/sdl2.txt") },
];

static USE: OnceLock<Option<Vec<String>>> = OnceLock::new();
/// Which libraries may be native, by short name. Without this call, all.
pub fn only(names: Vec<String>) { let _ = USE.set(Some(names)); }
fn wanted(short: &str) -> bool { USE.get_or_init(|| None).as_ref().is_none_or(|l| l.iter().any(|x| x == short)) }

/// A native function that the guest can call.
pub struct Native {
    pub name: String,
    pub host: u64,
    pub sig: &'static Sig,
    /// Which argument has the name of the function that the result points to.
    named: Option<usize>,
    /// It makes threads that call the guest.
    threads: bool,
    /// Its first argument is the name of a file, as the guest sees it.
    opens: bool,
}
static NATIVE: Mutex<Vec<&'static Native>> = Mutex::new(Vec::new());
pub fn native(n: u32) -> Option<&'static Native> { NATIVE.lock().unwrap().get(n as usize).copied() }

pub(crate) fn register(name: &str, host: u64, sig: &'static Sig) -> u32 {
    let named = match name {
        "eglGetProcAddress" | "glXGetProcAddress" | "glXGetProcAddressARB" | "SDL_GL_GetProcAddress" => Some(0),
        "vkGetInstanceProcAddr" | "vkGetDeviceProcAddr" | "SDL_LoadFunction" => Some(1),
        _ => None,
    };
    let opens = ["SDL_RWFromFile", "SDL_LoadFile"].contains(&name);
    let threads = ["SDL_Init", "SDL_InitSubSystem", "SDL_AudioInit", "SDL_AddTimer", "SDL_OpenAudio", "SDL_OpenAudioDevice", "SDL_CreateThread",
        "SDL_CreateThreadWithStackSize"].contains(&name);
    let mut l = NATIVE.lock().unwrap();
    l.push(Box::leak(Box::new(Native { name: name.into(), host, sig, named, threads, opens })));
    l.len() as u32 - 1
}

/// A native function that nothing is known about but its address.
pub fn by_address(host: u64) -> &'static Native { native(register("", host, universal())).unwrap() }

/// The start of what the guest sees as a native function.
pub const MARK: [u8; 2] = [0x0f, 0x3f];
/// Where a callback into the guest returns to.
pub const RETURN: u32 = u32::MAX;
pub(crate) fn stub(n: u32) -> [u8; 16] {
    let mut b = [0xcc; 16];
    b[..2].copy_from_slice(&MARK);
    b[2..6].copy_from_slice(&n.to_le_bytes());
    b
}
/// The number of the native function at `pc`, which must be readable.
pub fn marked(pc: u64) -> Option<u32> {
    if pc & 15 != 0 { return None }
    let b = unsafe { (pc as *const [u8; 6]).read() };
    (b[..2] == MARK).then(|| u32::from_le_bytes([b[2], b[3], b[4], b[5]]))
}

/// Signatures of all functions in the tables, for functions that are found by name at run time.
fn signature(name: &str) -> Option<&'static Sig> {
    static ALL: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    static PARSED: Mutex<Option<HashMap<String, &'static Sig>>> = Mutex::new(None);
    let text = ALL.get_or_init(|| LIBRARIES.iter().flat_map(|l| lines(l.table)).collect()).get(name)?;
    let mut p = PARSED.lock().unwrap();
    let p = p.get_or_insert_with(HashMap::new);
    if let Some(s) = p.get(*text) { return Some(s) }
    let s = Box::leak(Box::new(Sig::parse(text.as_bytes(), &mut 0)?));
    p.insert(text.to_string(), s);
    Some(s)
}
fn lines(table: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    table.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once(' '))
}

pub(crate) fn open(files: &[&str]) -> Option<*mut libc::c_void> {
    files.iter().map(|f| unsafe { libc::dlopen(CString::new(*f).unwrap().as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) }).find(|h| !h.is_null())
}
pub(crate) fn symbol(h: *mut libc::c_void, name: &str) -> u64 { unsafe { libc::dlsym(h, CString::new(name).unwrap().as_ptr()) as u64 } }

thread_local! {
    /// The state of the guest's thread that runs here.
    pub static ME: Cell<*mut Cpu> = const { Cell::new(std::ptr::null_mut()) };
}

/// The place of an integer argument of a function that was just called.
unsafe fn int_arg(c: &mut Cpu, sig: &Sig, n: usize) -> *mut u64 {
    let (mut ints, mut floats, mut stack) = (0, 0, 0);
    for (k, a) in sig.args.iter().enumerate() {
        let float = matches!(a, Kind::Single | Kind::Double);
        let left = if float { floats += 1; floats <= 8 } else { ints += 1; ints <= 6 };
        if k == n { return if left { &mut c.gpr[INT[ints - 1]] } else { (c.gpr[4] as *mut u64).add(1 + stack) } }
        if !left { stack += 1 }
    }
    unreachable!()
}
/// The registers for integer arguments on x86-64.
pub const INT: [usize; 6] = [7, 6, 2, 1, 8, 9];

/// From a file name of the guest to one of the host.
pub static HOST_PATH: OnceLock<fn(&std::path::Path) -> std::path::PathBuf> = OnceLock::new();
fn host_name(p: u64, f: fn(&std::path::Path) -> std::path::PathBuf) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    thread_local! { static NAME: Cell<Option<CString>> = const { Cell::new(None) } }
    let s = unsafe { CStr::from_ptr(p as *const _) }.to_bytes();
    if s.first() != Some(&b'/') { return p }
    let q = CString::new(f(std::ffi::OsStr::from_bytes(s).as_ref()).as_os_str().as_bytes()).unwrap();
    let at = q.as_ptr() as u64;
    NAME.set(Some(q));
    at
}

/// Before a call: turn pointers to the guest's functions into pointers that native code can call.
/// The guest does not expect the registers and stack slots of its arguments to stay.
pub extern "C" fn prepare(c: &mut Cpu, n: &Native) {
    if n.threads { helper::start(c) }
    if let (true, Some(f)) = (n.opens && c.gpr[7] != 0, HOST_PATH.get()) { c.gpr[7] = host_name(c.gpr[7], *f) }
    for (k, a) in n.sig.args.iter().enumerate() {
        match a {
            Kind::Function(s) => unsafe { let p = int_arg(c, n.sig, k); *p = to_host(*p, s) },
            Kind::List => unsafe {
                // Both kinds of va_list say where saved registers are and how many are used, and where
                // the stack goes on. The new one goes below the guest's stack, which nobody uses now.
                let to = (c.gpr[4] - 64) as *mut [u64; 4];
                let p = int_arg(c, n.sig, k);
                let [used, stack, saved] = (*p as *const [u64; 3]).read();
                let (ints, floats) = ((used as u32).wrapping_sub(48), ((used >> 32) as u32).wrapping_sub(176));
                to.write([stack, saved + 48, saved + 176, ints as u64 | (floats as u64) << 32]);
                *p = to as u64;
            },
            _ => {}
        }
    }
}
/// After it: the same for the result.
pub extern "C" fn finish(c: &mut Cpu, n: &Native) {
    if c.gpr[0] == 0 { return }
    if n.name == "SDL_Vulkan_GetVkGetInstanceProcAddr" { c.gpr[0] = to_guest(c.gpr[0], signature("vkGetInstanceProcAddr").unwrap(), "vkGetInstanceProcAddr") }
    else if let Some(k) = n.named {
        let name = unsafe { CStr::from_ptr(*int_arg(c, n.sig, k) as *const _) }.to_string_lossy();
        c.gpr[0] = match signature(&name) {
            Some(s) => to_guest(c.gpr[0], s, &name),
            None => { if trace() { eprintln!("sphyrna: no description of {name}, so the program does not get it") } 0 }
        }
    } else if let Kind::Function(s) = n.sig.result { c.gpr[0] = to_guest(c.gpr[0], s, "") }
}
impl Native { pub fn plain(&self) -> bool { !self.threads && !self.opens && self.named.is_none() && self.sig.plain() && self.name != "SDL_Vulkan_GetVkGetInstanceProcAddr" } }
pub(crate) fn trace() -> bool { std::env::var_os("SPHYRNA_TRACE").is_some() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signatures() {
        let parse = |s: &str| { let mut at = 0; Sig::parse(s.as_bytes(), &mut at).filter(|_| at == s.len()) };
        assert_eq!(parse("v:ifd"), Some(Sig { result: Kind::Void, args: vec![Kind::Int, Kind::Single, Kind::Double], any: false }));
        let s = parse("i:(v:i)l*").unwrap();
        assert!(s.any && !s.plain() && matches!(s.args[..], [Kind::Function(Sig { result: Kind::Void, any: false, .. }), Kind::List]));
        for bad in ["", "i", "x:i", "i:x", "i:(v", ":i"] { assert_eq!(parse(bad), None, "{bad}") }
    }
    /// Six numbers and eight floating point numbers go in registers, the others on the stack in their order.
    #[test]
    fn places_of_arguments() {
        let mut stack = [0u64; 8];
        let mut c = Cpu::default();
        c.gpr[4] = stack.as_mut_ptr() as u64;
        let s = Sig { result: Kind::Void, args: [vec![Kind::Double; 9], vec![Kind::Int; 8]].concat(), any: false };
        for n in 9..17 { unsafe { *int_arg(&mut c, &s, n) = n as u64 } }
        assert_eq!(INT.map(|r| c.gpr[r]), [9, 10, 11, 12, 13, 14]);
        // Behind the return address and the ninth double.
        assert_eq!(stack[..5], [0, 0, 15, 16, 0]);
    }
    #[test]
    fn marks() {
        #[repr(align(16))]
        struct Code([u8; 32]);
        let mut code = Code([0; 32]);
        code.0[..16].copy_from_slice(&stub(0x1234_5678));
        let at = code.0.as_ptr() as u64;
        assert_eq!((marked(at), marked(at + 16), marked(at + 1)), (Some(0x1234_5678), None, None));
    }
    #[test]
    fn all_tables_parse() {
        for l in LIBRARIES { for (name, s) in lines(l.table) {
            let mut at = 0;
            assert!(Sig::parse(s.as_bytes(), &mut at).is_some() && at == s.len(), "{}: {name} {s}", l.short)
        } }
    }
}
