//! A KVM machine whose memory is that of this program.
//!
//! Its processor runs in two ways. In ring 0 it runs functions of this program, at their ordinary addresses: it has
//! page tables that give each address the same meaning as outside. That makes page tables and privileged instructions
//! available to ordinary Rust code. System calls of such code are done by the thread outside, and memory
//! that it uses for the first time is added when it is touched.
//! In ring 3 it runs translated code of the guest, with page tables that have the guest's memory and only a small
//! window of ours. `enter` goes there, and comes back with the reason when that code stops.
//!
//! Each processor of a guest has such a machine for itself, with one processor and one thread. The guest's memory is the same in all of them.
use crate::ioctl;
use crate::numbers::{CALL_SLOTS, PAGE_SLOTS};
use sphyrna_arm::Cpu;
use sphyrna_mem::Ram;
use std::arch::global_asm;
use std::cell::UnsafeCell;
use std::io::{Error, Result};
use std::mem::{offset_of, ManuallyDrop};

/// Where the window is in all page tables. For a kernel of the guest this is in the hole after its map of the memory, and for
/// a program in a part of the address space that Linux gives out only when asked for it.
pub const WINDOW: u64 = 0xffff_d500_0000_0000;
/// The guest's memory as the guest's kernel may see it, for its accesses to the memory of programs.
pub const DIRECT: u64 = WINDOW + (64 << 30);
/// Offsets in the window, and in our memory for it.
pub const STATE: usize = 0x4000;
pub const USERS: usize = 0x10_0000;
/// The tables of pages with code, see `lookup` and `far` in `translate`: the page with the tag of its address space, what stands for it in the
/// table of jumps, and its number, which is never 0.
pub const PAGES: usize = 0x20_0000;
pub const PAGE_PLACES: usize = PAGES + 8 * PAGE_SLOTS;
pub const PAGE_NUMBERS: usize = PAGE_PLACES + 8 * PAGE_SLOTS;
const PAGES_END: usize = PAGE_NUMBERS + 4 * PAGE_SLOTS;
/// The table of code by its address, for returns and calls through registers: the address with the tag of its address space, and the code.
pub const CALLS: usize = 0x40_0000;
pub const JUMPS: usize = 0x60_0000;
pub const JUMPS_SIZE: usize = 8 << 20;
pub const CODE: usize = JUMPS + JUMPS_SIZE;
pub const CODE_SIZE: usize = 242 << 20;
const POOL: usize = CODE + CODE_SIZE;
const POOL_SIZE: usize = 128 << 20;
const SIZE: usize = POOL + POOL_SIZE;
// The pages of the state, and what else there is of it, are where `add_window` thinks.
const _: () = assert!(offset_of!(Cpu, pending) == 0x1000 && offset_of!(Cpu, sp_el0) == 0x2000 && offset_of!(Cpu, sys) == 0x3000 && STATE + size_of::<Cpu>() <= USERS && PAGES_END <= CALLS && CALLS + 16 * CALL_SLOTS <= JUMPS && PAGES_END % 0x1000 == 0);

/// Physical addresses in the machine: the guest's memory, the window with its page tables, and pieces of 1 GiB of this program.
const RAM_AT: u64 = 64 << 30;
const ARENA_AT: u64 = 128 << 30;
const PIECES_AT: u64 = 256 << 30;

/// Bits of page table entries.
pub const P: u64 = 1;
pub const W: u64 = 2;
pub const U: u64 = 4;
pub const USED: u64 = 0x60;
pub const LARGE: u64 = 0x80;
pub const NX: u64 = 1 << 63;
pub const ADDRESS: u64 = 0xf_ffff_ffff_f000;

/// Fields of `Cpu::jit`: rax, rcx, r11, the flags and the place of an exception, its address and error code.
pub const RAX: usize = 0;
pub const RCX: usize = 1;
pub const R11: usize = 2;
pub const RFLAGS: usize = 3;
pub const RIP: usize = 4;
pub const CR2: usize = 5;
pub const ERROR: usize = 6;
/// The vector registers that belong to nobody, at an exception.
const FREE_V: usize = 8;
/// The registers of the guest that live in registers of the host, and which.
pub const PINNED: [(u8, u8); 12] = [(0, 3), (1, 6), (2, 7), (3, 2), (4, 8), (5, 9), (8, 10), (29, 5), (19, 12), (20, 13), (21, 14), (31, 15)];
pub const PINNED_V: [(u8, u8); 13] = [(0, 3), (1, 4), (2, 5), (3, 6), (4, 7), (5, 8), (6, 9), (7, 10), (16, 11), (28, 12), (29, 13), (30, 14), (31, 15)];

// The code that changes between the rings. It is copied into the window: its first page is this, the second its data.
global_asm!(r#"
.pushsection .text.sphyrna_gate, "ax"
.balign 4096
.globl sphyrna_gate, gate_enter, gate_syscall, gate_vectors, gate_data, gate_cr3, gate_inside, gate_mxcsr, gate_default, gate_mail, gate_gdt, gate_tss, gate_idt, gate_stack
.hidden sphyrna_gate, gate_enter, gate_syscall, gate_vectors, gate_data, gate_cr3, gate_inside, gate_mxcsr, gate_default, gate_mail, gate_gdt, gate_tss, gate_idt, gate_stack
sphyrna_gate:

.macro each_x op
    \op rbx, 0
    \op rsi, 1
    \op rdi, 2
    \op rdx, 3
    \op r8, 4
    \op r9, 5
    \op r10, 8
    \op rbp, 29
    \op r12, 19
    \op r13, 20
    \op r14, 21
    \op r15, 31
.endm
.macro each_v op
    \op xmm3, 0
    \op xmm4, 1
    \op xmm5, 2
    \op xmm6, 3
    \op xmm7, 4
    \op xmm8, 5
    \op xmm9, 6
    \op xmm10, 7
    \op xmm11, 16
    \op xmm12, 28
    \op xmm13, 29
    \op xmm14, 30
    \op xmm15, 31
.endm
.macro load_x r, n
    mov \r, [rip + sphyrna_gate + {state} + {x} + 8 * \n]
.endm
.macro store_x r, n
    mov [rip + sphyrna_gate + {state} + {x} + 8 * \n], \r
.endm
.macro load_v r, n
    vmovdqa \r, [rip + sphyrna_gate + {state} + {v} + 16 * \n]
.endm
.macro store_v r, n
    vmovdqa [rip + sphyrna_gate + {state} + {v} + 16 * \n], \r
.endm

// enter(code, page tables, gs, all): start translated code. `all`: with all registers and flags as at an exception.
.balign 64
gate_enter:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    mov [rip + gate_rsp], rsp
    mov qword ptr [rip + gate_inside], 1
    wrgsbase rdx
    mov cr3, rsi
    vldmxcsr [rip + gate_mxcsr]
    each_v load_v
    test ecx, ecx
    jnz 1f
    mov rcx, rdi
    each_x load_x
    lea rsp, [rip + sphyrna_gate + {state}]
    mov r11d, 2
    sysretq
1:  lea rsp, [rip + gate_stack]
    push 0x23
    lea rax, [rip + sphyrna_gate + {state}]
    push rax
    push [rip + sphyrna_gate + {state} + {jit} + 8 * {rflags}]
    push 0x2b
    push rdi
    each_x load_x
    vmovdqu xmm0, [rip + sphyrna_gate + {state} + {jit} + 8 * {free_v}]
    vmovdqu xmm1, [rip + sphyrna_gate + {state} + {jit} + 8 * {free_v} + 16]
    vmovdqu xmm2, [rip + sphyrna_gate + {state} + {jit} + 8 * {free_v} + 32]
    mov rax, [rip + sphyrna_gate + {state} + {jit} + 8 * {rax}]
    mov rcx, [rip + sphyrna_gate + {state} + {jit} + 8 * {rcx}]
    mov r11, [rip + sphyrna_gate + {state} + {jit} + 8 * {r11}]
    iretq

// A system call: from translated code the way back, from our own code a real one.
// Which of them it is stands where translated code cannot write. No register says it for sure.
.balign 64
gate_syscall:
    cmp qword ptr [rip + gate_inside], 0
    je 1f
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {rip_}], rcx
    each_x store_x
gate_back:
    mov qword ptr [rip + gate_inside], 0
    each_v store_v
    vstmxcsr [rip + gate_mxcsr]
    mov rcx, [rip + gate_cr3]
    mov cr3, rcx
    mov rsp, [rip + gate_rsp]
    vldmxcsr [rip + gate_default]
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
1:  mov [rip + gate_rcx], rcx
    mov [rip + gate_r11], r11
    mov [rip + gate_mail + 8], rax
    mov [rip + gate_mail + 16], rdi
    mov [rip + gate_mail + 24], rsi
    mov [rip + gate_mail + 32], rdx
    mov [rip + gate_mail + 40], r10
    mov [rip + gate_mail + 48], r8
    mov [rip + gate_mail + 56], r9
    mov qword ptr [rip + gate_mail], 1
    out 0x10, al
    mov rax, [rip + gate_mail + 8]
    mov [rip + gate_mail + 16], rsp
    lea rsp, [rip + gate_stack - 512]
    mov r11, [rip + gate_r11]
    push r11
    popfq
    mov rsp, [rip + gate_mail + 16]
    mov rcx, [rip + gate_rcx]
    jmp rcx

// Exceptions, each with its number and an error code.
.macro vector n
.balign 16
    .if (\n == 8) || (\n >= 10 && \n <= 14) || (\n == 17) || (\n == 21)
    .else
    push 0
    .endif
    push \n
    jmp gate_exception
.endm
.balign 16
gate_vectors:
.irp n, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31
    vector \n
.endr
gate_exception:
    test byte ptr [rsp + 24], 3
    jz 1f
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {rax}], rax
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {rcx}], rcx
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {r11}], r11
    each_x store_x
    vmovdqu [rip + sphyrna_gate + {state} + {jit} + 8 * {free_v}], xmm0
    vmovdqu [rip + sphyrna_gate + {state} + {jit} + 8 * {free_v} + 16], xmm1
    vmovdqu [rip + sphyrna_gate + {state} + {jit} + 8 * {free_v} + 32], xmm2
    pop rax
    or eax, 0x80
    pop rcx
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {error}], rcx
    pop rcx
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {rip_}], rcx
    pop rcx
    pop rcx
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {rflags}], rcx
    mov rcx, cr2
    mov [rip + sphyrna_gate + {state} + {jit} + 8 * {cr2}], rcx
    jmp gate_back
1:  push rax
    push rcx
    mov rax, [rsp + 16]
    mov [rip + gate_mail + 8], rax
    mov rax, [rsp + 24]
    mov [rip + gate_mail + 16], rax
    mov rax, [rsp + 32]
    mov [rip + gate_mail + 24], rax
    mov rax, cr2
    mov [rip + gate_mail + 32], rax
    mov rax, [rsp + 56]
    mov [rip + gate_mail + 40], rax
    mov qword ptr [rip + gate_mail], 2
    out 0x10, al
    pop rcx
    pop rax
    add rsp, 16
    iretq

.balign 4096
gate_data:
gate_rsp: .quad 0
gate_cr3: .quad 0
gate_inside: .quad 0
gate_rcx: .quad 0
gate_r11: .quad 0
gate_mxcsr: .long 0
gate_default: .long 0
.balign 64
gate_mail: .skip 64
gate_gdt: .skip 128
gate_tss: .skip 112
gate_idt: .skip 512
.balign 4096
.skip 4096
gate_stack:
.popsection
"#, state = const STATE, x = const offset_of!(Cpu, x), v = const offset_of!(Cpu, v), jit = const offset_of!(Cpu, jit),
    rax = const RAX, rcx = const RCX, r11 = const R11, rflags = const RFLAGS, rip_ = const RIP, cr2 = const CR2, error = const ERROR, free_v = const FREE_V);

extern "C" {
    static sphyrna_gate: u8;
    static gate_enter: u8;
    static gate_syscall: u8;
    static gate_vectors: u8;
    static gate_data: u8;
    static gate_cr3: u8;
    static gate_mxcsr: u8;
    static gate_default: u8;
    static gate_mail: u8;
    static gate_gdt: u8;
    static gate_tss: u8;
    static gate_idt: u8;
    static gate_stack: u8;
}
fn within(s: &'static u8) -> usize { s as *const u8 as usize - (&raw const sphyrna_gate) as usize }
macro_rules! gate { ($n:ident) => { { #[allow(unused_unsafe)] let s = unsafe { &$n }; within(s) } } }

const DEFAULT_MXCSR: u32 = 0x1f80;

// KVM's interface, as far as it is used here.
pub(crate) const CREATE_VM: u64 = 0xae01;
pub(crate) const RUN_SIZE: u64 = 0xae04;
pub(crate) const CREATE_VCPU: u64 = 0xae41;
pub(crate) const SET_MEMORY: u64 = 0x4020_ae46;
pub(crate) const RUN: u64 = 0xae80;
const GET_REGS: u64 = 0x8090_ae81;
pub(crate) const SET_REGS: u64 = 0x4090_ae82;
pub(crate) const GET_SREGS: u64 = 0x8138_ae83;
pub(crate) const SET_SREGS: u64 = 0x4138_ae84;
pub(crate) const SET_MSRS: u64 = 0x4008_ae89;
pub(crate) const GET_CPUID: u64 = 0xc008_ae05;
pub(crate) const SET_CPUID: u64 = 0x4008_ae90;
const SET_XCRS: u64 = 0x4188_aea7;
const SET_ATTRIBUTE: u64 = 0x4018_aee1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Segment { pub base: u64, pub limit: u32, pub selector: u16, pub kind: u8, pub present: u8, pub dpl: u8, pub db: u8, pub s: u8, pub l: u8, pub g: u8, pub avl: u8, pub unusable: u8, pub pad: u8 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Table { pub base: u64, pub limit: u16, pub pad: [u16; 3] }
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct Sregs { pub cs: Segment, pub ds: Segment, pub es: Segment, pub fs: Segment, pub gs: Segment, pub ss: Segment, pub tr: Segment, ldt: Segment, pub gdt: Table, pub idt: Table,
    pub cr0: u64, cr2: u64, pub cr3: u64, pub cr4: u64, cr8: u64, pub efer: u64, apic: u64, bitmap: [u64; 4] }
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Regs { pub rax: u64, pub rbx: u64, pub rcx: u64, pub rdx: u64, pub rsi: u64, pub rdi: u64, pub rsp: u64, pub rbp: u64, pub r8: [u64; 8], pub rip: u64, pub rflags: u64 }

/// What the host and the code inside share. There is one machine for a thread, and no other thread has anything to do with it.
struct Shared {
    vm: i32,
    /// Our memory for the window, and the page tables after it.
    arena: *mut u8,
    ram: (*mut u8, u64),
    /// Pieces of 1 GiB of this program that the machine has, by their number in the address space.
    /// There is room for all from the start: see `add_piece`.
    pieces: Vec<u64>,
    /// Page tables that are free.
    free: Vec<u64>,
    /// The page tables for our own code.
    root: u64,
    /// What leads to the window in page tables for programs of the guest.
    window: u64,
    enter: Option<unsafe extern "sysv64" fn(u64, u64, u64, u32) -> u64>,
    /// Whether the processor knows address spaces by a number (PCID). Without that it forgets all of them at each change, so nobody has to tell it to.
    numbers: bool,
}
thread_local! {
    // Code inside finds the data of its thread as outside. That this is never dropped keeps it simple: there is nothing to register with the thread.
    static SHARED: ManuallyDrop<UnsafeCell<Shared>> = const { ManuallyDrop::new(UnsafeCell::new(Shared { vm: -1, arena: std::ptr::null_mut(), ram: (std::ptr::null_mut(), 0), pieces: vec![], free: vec![], root: 0, window: 0, enter: None, numbers: false })) };
}
fn shared() -> &'static mut Shared {
    // SAFETY: it stays as long as the thread, and no reference is kept across a call that makes another.
    unsafe { &mut *SHARED.with(|s| s.get()) }
}

fn field(at: usize) -> *mut u64 {
    // SAFETY: inside of the arena.
    unsafe { shared().arena.add(at) as *mut u64 }
}
/// Memory of the window at an offset.
pub fn window(at: usize) -> *mut u8 { field(at) as *mut u8 }

/// A page table, by its address in the machine.
pub fn table(at: u64) -> &'static mut [u64; 512] {
    let s = shared();
    let off = (at & ADDRESS).wrapping_sub(ARENA_AT);
    assert!(off < SIZE as u64);
    // SAFETY: page tables are only touched by the one thread, and inside of the arena.
    unsafe { &mut *(s.arena.add(off as usize) as *mut [u64; 512]) }
}
/// An empty page table. None: there are no more.
pub fn new_table() -> Option<u64> { let t = shared().free.pop()?; table(t).fill(0); Some(t) }
pub fn free_table(at: u64) { shared().free.push(at & ADDRESS) }
/// The address in the machine of the guest's memory at `pa`.
pub fn ram_at(pa: u64) -> u64 { RAM_AT + pa }

/// Put an entry into page tables. `level`: 1 for a page of 4 KiB, 2 for 2 MiB, 3 for 1 GiB.
pub fn map(root: u64, va: u64, entry: u64, level: u32) -> Option<()> {
    let mut t = root;
    for l in (level + 1..=4).rev() {
        let e = &mut table(t)[(va >> (12 + 9 * (l - 1)) & 511) as usize];
        if *e & P == 0 { *e = new_table()? | P | W | U | USED }
        t = *e & ADDRESS;
    }
    table(t)[(va >> (12 + 9 * (level - 1)) & 511) as usize] = entry;
    Some(())
}

/// The last piece that programs may have: its last page is not for them.
const LAST: u64 = (1 << 17) - 1;

/// Let the machine have the 1 GiB of this program around an address.
/// The code inside may be anywhere when it needs one, also in the allocator with its lock taken. So nothing here may allocate.
fn add_piece(at: u64) -> Result<()> {
    let s = shared();
    let n = at >> 30;
    if s.pieces.contains(&n) { return Ok(()) }
    let k = s.pieces.len() as u64;
    if s.pieces.len() == s.pieces.capacity() { return Err(Error::other("this program uses too many parts of its address space")) }
    memory(s.vm, 2 + k as u32, PIECES_AT + (k << 30), n << 30, if n == LAST { (1 << 30) - 4096 } else { 1 << 30 })?;
    s.pieces.push(n);
    for j in 0..512 { map(s.root, n << 30 | j << 21, (PIECES_AT + (k << 30)) | j << 21 | P | W | USED | LARGE, 2).ok_or_else(|| Error::other("no page tables left"))? }
    Ok(())
}
fn memory(vm: i32, slot: u32, to: u64, from: u64, len: u64) -> Result<()> {
    let m = [slot as u64, to, len, from];
    ioctl(vm, SET_MEMORY, m.as_ptr() as u64).map(|_| ())
}

/// The part of the highest page table that belongs to the window.
pub const WINDOW_SLOT: usize = (WINDOW >> 39 & 511) as usize;
/// Page tables with nothing but the window, for programs of the guest. They share what leads there.
pub fn new_root() -> Option<u64> { let r = new_table()?; table(r)[WINDOW_SLOT] = shared().window; Some(r) }

/// Put what all page tables of the guest have into one.
///
/// The guest's code can reach the window: no address is left that a program of it cannot use. So nothing there that translated code only reads
/// can be written from ring 3, and what only the guest's `kernel` may change is not there for its programs.
pub fn add_window(root: u64, kernel: bool) -> Option<()> {
    let w = |at: usize, flags: u64| map(root, WINDOW + at as u64, (ARENA_AT + at as u64) | flags | P | USED, 1);
    w(0, 0)?;
    w(0x1000, W | NX)?;
    w(0x2000, W | NX)?;
    w(STATE, W | U | NX)?;
    w(STATE + offset_of!(Cpu, pending), U | NX)?;
    if kernel { w(STATE + offset_of!(Cpu, sp_el0), W | U | NX)? }
    for at in (PAGES..PAGES_END).step_by(0x1000) { w(at, U | NX)? }
    for k in 0..4 { w(USERS + 0x1000 * k, U | NX)? }
    let large = |at: usize, flags: u64| map(root, WINDOW + at as u64, (ARENA_AT + at as u64) | flags | U | P | USED | LARGE, 2);
    large(CALLS, NX)?;
    for k in 0..JUMPS_SIZE >> 21 { large(JUMPS + (k << 21), NX)? }
    for k in 0..CODE_SIZE >> 21 { large(CODE + (k << 21), 0)? }
    Some(())
}
/// Give the guest's kernel the memory of programs, for `ldtr` and `sttr`.
pub fn add_direct(root: u64) -> Option<()> {
    for k in 0..shared().ram.1 >> 21 { map(root, DIRECT + (k << 21), ram_at(k << 21) | W | U | NX | P | USED | LARGE, 2)? }
    Some(())
}

pub struct Vm { vcpu: i32, run: *mut u8 }

impl Vm {
    /// Make the machine, with this memory of a guest. A thread can have only one.
    pub fn new(ram: &Ram) -> Result<Vm> {
        // SAFETY: a plain call. The kernel says so if programs may change the base of `gs`.
        let bases = unsafe { libc::getauxval(26) } & 2 != 0;
        for (f, have) in [("avx2", is_x86_feature_detected!("avx2")), ("bmi2", is_x86_feature_detected!("bmi2")), ("lzcnt", is_x86_feature_detected!("lzcnt")),
            ("fma", is_x86_feature_detected!("fma")), ("f16c", is_x86_feature_detected!("f16c")), ("aes", is_x86_feature_detected!("aes")), ("pclmulqdq", is_x86_feature_detected!("pclmulqdq")), ("fsgsbase", bases)] {
            if !have { return Err(Error::other(format!("this processor lacks {f}"))) }
        }
        // SAFETY: plain calls, with a valid string.
        let kvm = unsafe { libc::open(c"/dev/kvm".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if kvm < 0 { let e = Error::last_os_error(); return Err(Error::new(e.kind(), format!("/dev/kvm: {e}"))) }
        let vm = ioctl(kvm, CREATE_VM, 0)?;
        let s = shared();
        assert!(s.vm < 0, "one machine for a thread");
        assert!(gate!(gate_data) == 0x1000, "the gate is too large");
        s.vm = vm;
        const HUGE: usize = 2 << 20;
        // SAFETY: a new mapping, used only through `shared`.
        s.arena = unsafe {
            let p = libc::mmap(std::ptr::null_mut(), SIZE + HUGE, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0);
            if p == libc::MAP_FAILED { return Err(Error::last_os_error()) }
            let base = (p as usize).next_multiple_of(HUGE) as *mut u8;
            libc::madvise(base.add(CALLS) as _, CODE + CODE_SIZE - CALLS, libc::MADV_HUGEPAGE);
            std::ptr::copy_nonoverlapping(&raw const sphyrna_gate, base, 0x1000);
            base
        };
        // With the gap for the devices, which is ours too, and which nobody tells the guest of.
        if ram.size() > ARENA_AT - RAM_AT { return Err(Error::other("too much memory")) }
        s.ram = (ram.host(0, ram.low()).unwrap(), ram.size());
        memory(vm, 0, RAM_AT, s.ram.0 as u64, s.ram.1)?;
        memory(vm, 1, ARENA_AT, s.arena as u64, SIZE as u64)?;
        s.free = (0..POOL_SIZE as u64 >> 12).rev().map(|k| ARENA_AT + POOL as u64 + (k << 12)).collect();
        s.pieces = Vec::with_capacity(1000);
        s.root = new_table().unwrap();
        add_window(s.root, false).unwrap();
        s.window = table(s.root)[WINDOW_SLOT];
        // Our own code reaches all of this at the usual addresses. Only what is running needs to be there already.
        // The list of free page tables must never be one of those that are missing: whoever adds a piece takes from it.
        for at in [s.arena as u64, s.free.as_ptr() as u64, s as *const _ as u64] { add_piece(at)? }

        let mut cpuid = vec![0u32; 2 + 10 * 256];
        cpuid[0] = 256;
        ioctl(kvm, GET_CPUID, cpuid.as_mut_ptr() as u64)?;
        // Hyper-V, and so WSL, hides PCID on some processors. `SPHYRNA_PCID=0` is for tests of that on others.
        let has = |leaf: u32, at: usize, bit: u32| cpuid[2..].chunks_exact(10).take(cpuid[0] as usize).any(|l| l[0] == leaf && l[1] == 0 && l[at] >> bit & 1 != 0);
        s.numbers = has(1, 5, 17) && has(7, 4, 10) && std::env::var_os("SPHYRNA_PCID").is_none_or(|v| v != "0");

        let entry = |at: usize| WINDOW + at as u64;
        // SAFETY: all in the pages of the arena that belong to the gate.
        unsafe {
            field(gate!(gate_cr3)).write(cr3(s.root, 0));
            (field(gate!(gate_mxcsr)) as *mut u32).write(DEFAULT_MXCSR);
            (field(gate!(gate_default)) as *mut u32).write(DEFAULT_MXCSR);
            let tss = entry(gate!(gate_tss));
            let gdt = [0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff, 0, 0x00cf_f300_0000_ffff, 0x00af_fb00_0000_ffff,
                103 | (tss & 0xff_ffff) << 16 | 0x89 << 40 | (tss >> 24 & 0xff) << 56, tss >> 32];
            for (k, d) in gdt.into_iter().enumerate() { field(gate!(gate_gdt) + 8 * k).write(d) }
            // Exceptions have a stack of their own: the first of the "interrupt stacks".
            (window(gate!(gate_tss) + 36) as *mut u64).write_unaligned(entry(gate!(gate_stack)));
            for k in 0..32 {
                let to = entry(gate!(gate_vectors) + 16 * k);
                field(gate!(gate_idt) + 16 * k).write(to & 0xffff | 8 << 16 | 1 << 32 | 0x8e << 40 | (to >> 16 & 0xffff) << 48);
                field(gate!(gate_idt) + 16 * k + 8).write(to >> 32);
            }
            s.enter = Some(std::mem::transmute::<u64, unsafe extern "sysv64" fn(u64, u64, u64, u32) -> u64>(entry(gate!(gate_enter))));
        }

        let vcpu = ioctl(vm, CREATE_VCPU, 0)?;
        let size = ioctl(kvm, RUN_SIZE, 0)? as usize;
        // SAFETY: as KVM's documentation wants it.
        let run = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, vcpu, 0) };
        if run == libc::MAP_FAILED { return Err(Error::last_os_error()) }
        ioctl(vcpu, SET_CPUID, cpuid.as_ptr() as u64)?;
        // SAFETY: a processor with AVX has this.
        let xcr0 = unsafe { let (a, d): (u32, u32); std::arch::asm!("xgetbv", in("ecx") 0, out("eax") a, out("edx") d); a as u64 | (d as u64) << 32 } & 0xe7;
        let mut xcrs = [0u64; 49];
        (xcrs[0], xcrs[1], xcrs[2]) = (1, 0, xcr0);
        ioctl(vcpu, SET_XCRS, xcrs.as_ptr() as u64)?;
        // The same time stamp counter inside and outside.
        let zero = 0u64;
        let a = [0u64, 0, &zero as *const u64 as u64];
        ioctl(vcpu, SET_ATTRIBUTE, a.as_ptr() as u64).map_err(|e| Error::new(e.kind(), format!("the time stamp counter cannot be set: {e}")))?;
        let mut m = vec![3u64];
        for (k, v) in [(0xc000_0081u64, 0x18u64 << 48 | 8 << 32), (0xc000_0082, entry(gate!(gate_syscall))), (0xc000_0084, 0x4_7700)] { m.extend([k, v]) }
        if ioctl(vcpu, SET_MSRS, m.as_ptr() as u64)? != 3 { return Err(Error::other("the machine's registers cannot be set")) }

        let mut r = Sregs::default();
        ioctl(vcpu, GET_SREGS, &mut r as *mut _ as u64)?;
        let data = Segment { limit: u32::MAX, selector: 0x10, kind: 3, present: 1, db: 1, s: 1, g: 1, ..Segment::default() };
        r.cs = Segment { selector: 8, kind: 11, db: 0, l: 1, ..data };
        (r.ds, r.es, r.gs, r.ss) = (data, data, data, data);
        // Code of ours finds its thread's data as always.
        let fs: u64;
        // SAFETY: allowed, as was checked above.
        unsafe { std::arch::asm!("rdfsbase {}", out(reg) fs) }
        r.fs = Segment { base: fs, ..data };
        r.tr = Segment { base: entry(gate!(gate_tss)), limit: 103, selector: 0x30, kind: 11, present: 1, ..Segment::default() };
        r.gdt = Table { base: entry(gate!(gate_gdt)), limit: 63, ..Table::default() };
        r.idt = Table { base: entry(gate!(gate_idt)), limit: 511, ..Table::default() };
        r.cr0 = 0x8001_0033;
        // Extensions: large addresses, global pages, SSE, FSGSBASE, numbers of address spaces (PCID) and XSAVE.
        r.cr4 = 1 << 5 | 1 << 7 | 1 << 9 | 1 << 10 | 1 << 16 | (s.numbers as u64) << 17 | 1 << 18;
        // Where there is it: ring 0 does not run what ring 3 may reach.
        // SAFETY: every processor with AVX2 has this leaf.
        #[allow(unused_unsafe)]
        if unsafe { std::arch::x86_64::__cpuid_count(7, 0) }.ebx & 1 << 7 != 0 { r.cr4 |= 1 << 20 }
        r.cr3 = s.root;
        r.efer = 1 | 1 << 8 | 1 << 10 | 1 << 11;
        ioctl(vcpu, SET_SREGS, &r as *const _ as u64).map_err(|e| Error::new(e.kind(), format!("this processor lacks something that is needed: {e}")))?;
        add_piece(fs)?;
        Ok(Vm { vcpu, run: run as *mut u8 })
    }

    /// Run a function inside, until it ends.
    pub fn inside<F: FnOnce()>(&mut self, f: F) -> Result<()> {
        extern "sysv64" fn start<F: FnOnce()>(f: *mut Option<F>) -> ! {
            // SAFETY: `inside` waits until this is over.
            if let Some(f) = unsafe { (*f).take() } { f() }
            mail(3, [0; 7]);
            unreachable!()
        }
        let mut f = Some(f);
        let mut stack = vec![0u64; 1 << 20];
        let top = &mut stack[(1 << 20) - 64] as *mut u64 as u64 & !15;
        for at in [top, &mut f as *mut _ as u64, start::<F> as *const () as u64] { add_piece(at)? }
        let r = Regs { rip: start::<F> as *const () as u64, rsp: top - 8, rdi: &mut f as *mut _ as u64, rflags: 2, ..Regs::default() };
        ioctl(self.vcpu, SET_REGS, &r as *const _ as u64)?;
        loop {
            if let Err(e) = ioctl(self.vcpu, RUN, 0) {
                if e.kind() == std::io::ErrorKind::Interrupted { continue }
                return Err(self.broken(&format!("KVM_RUN: {e}")))
            }
            // SAFETY: the fields of `struct kvm_run`.
            let why = unsafe { (self.run.add(8) as *const u32).read_volatile() };
            if why != 2 { return Err(self.broken(&format!("KVM stopped with reason {why}"))) }
            let m = field(gate!(gate_mail));
            // SAFETY: the mailbox has 8 numbers, and the other side waits.
            let v = unsafe { (m as *const [u64; 8]).read_volatile() };
            match v[0] {
                // A system call of code inside.
                1 => {
                    let r: u64;
                    // SAFETY: what the code would have done itself, in the same address space and thread.
                    unsafe { std::arch::asm!("syscall", inlateout("rax") v[1] => r, in("rdi") v[2], in("rsi") v[3], in("rdx") v[4], in("r10") v[5], in("r8") v[6], in("r9") v[7], out("rcx") _, out("r11") _) }
                    // SAFETY: as above.
                    unsafe { m.add(1).write_volatile(r) }
                }
                // A page that is not there yet. Address, and no other kind of exception.
                2 if v[1] == 14 && v[4] >> 47 == 0 && !shared().pieces.contains(&(v[4] >> 30)) => add_piece(v[4])?,
                2 => return Err(self.broken(&format!("exception {} (error {:x}) at {:#x}, address {:#x}", v[1], v[2], v[3], v[4]))),
                3 => return Ok(()),
                k => return Err(self.broken(&format!("an unknown message {k}"))),
            }
        }
    }
    fn broken(&self, why: &str) -> Error {
        let mut r = Regs::default();
        let _ = ioctl(self.vcpu, GET_REGS, &mut r as *mut _ as u64);
        Error::other(format!("{why}; registers {r:x?}, gate at {:#x}", &raw const sphyrna_gate as usize))
    }
}
/// CR3 for page tables and the number of their address space. Bit 63: keep what is known of it.
pub fn cr3(root: u64, pcid: u64) -> u64 { if shared().numbers { root | pcid | 1 << 63 } else { root } }

fn mail(kind: u64, v: [u64; 7]) {
    let m = field(gate!(gate_mail));
    // SAFETY: the mailbox is ours until `out`, which gives it to the host.
    unsafe {
        for (k, v) in v.into_iter().enumerate() { m.add(1 + k).write_volatile(v) }
        m.write_volatile(kind);
        std::arch::asm!("out 0x10, al", in("al") 0u8)
    }
}
/// From inside: run translated code until it stops. SAFETY: `code` must be such code, and `root` tables with the window.
pub unsafe fn enter(code: u64, root: u64, gs: u64, all: bool) -> u32 { (shared().enter.unwrap_unchecked())(code, root, gs, all as u32) as u32 }

/// MXCSR of translated code.
pub fn mxcsr() -> &'static mut u32 {
    // SAFETY: a number in the arena that only this thread uses.
    unsafe { &mut *(field(gate!(gate_mxcsr)) as *mut u32) }
}
/// From inside: forget what is known of one page of an address space, or of all of it.
pub fn forget_page(pcid: u64, va: u64) { invpcid(0, pcid, va) }
pub fn forget_space(pcid: u64) { invpcid(1, pcid, 0) }
fn invpcid(kind: u64, pcid: u64, va: u64) {
    // The way here from the guest's page tables was a change of CR3, and so is the way back.
    if !shared().numbers { return }
    let d = [pcid, va];
    // SAFETY: only forgets.
    unsafe { std::arch::asm!("invpcid {}, [{}]", in(reg) kind, in(reg) &d) }
}
