//! From guest code to a block: what belongs to it, which flags are read later,
//! and its ways out.
use crate::cache::Special;
use crate::zero::{self, Zeros};
use crate::x87::{self, Head, Late, Move, Stack};
use crate::LOOKUP_BITS;
use sphyrna_x86::sys::{Tables, LUT_BITS, TLB_BITS};
use sphyrna_a64::{cc, Asm, Fix, Sh, R, SP, ZR};
use sphyrna_thunk::{Kind, Native, Patch};
use sphyrna_x86::Cpu;
use sphyrna_x86::iced_x86::{Instruction, Mnemonic, OpKind, Register, RflagsBits};
use sphyrna_x86::{C as BIT_C, Z as BIT_Z};

pub const N_GPR: usize = 16;
// x0-x5 are free for templates. x18 is left alone, x29 is the host's frame.
pub const NZCV: R = 23;
pub const PF: R = 24;
pub const AF: R = 25;
pub const LUT: R = 26;
/// Expected returns: pairs of guest and host address.
pub const RAS: R = 27;
pub const CPU: R = 28;
/// In a machine: the page of the code that runs, with the address space in its lowest bits.
pub const HERE: R = 27;
/// In a machine, what `RAS` is for a process.
pub const RETURNS: R = 29;
pub fn gpr(k: usize) -> R { if k < 12 { 6 + k as R } else { 7 + k as R } }
pub fn xmm(r: Register) -> R { 16 + r.number() as R }

pub const FC: u32 = RflagsBits::CF;
pub const FP: u32 = RflagsBits::PF;
pub const FA: u32 = RflagsBits::AF;
pub const FZ: u32 = RflagsBits::ZF;
pub const FS: u32 = RflagsBits::SF;
pub const FO: u32 = RflagsBits::OF;
pub const NZCV_FLAGS: u32 = FC | FZ | FS | FO;
pub const FLAGS: u32 = NZCV_FLAGS | FP | FA;

const MAX: usize = 100;

/// Where code to be translated comes from, and what the translation may rely on.
pub trait Source {
    /// The instruction there, if it belongs to the block. A change to it must end the block's life.
    fn take(&mut self, pc: u64, first: bool) -> Option<Instruction>;
    /// The instruction there, if a change to it would end the block's life as well.
    fn peek(&mut self, pc: u64) -> Option<Instruction>;
    fn special(&mut self, _pc: u64) -> Special { Special::No }
    fn patch(&self, _pc: u64) -> Option<Patch> { None }
    fn stubs(&self) -> crate::cache::Stubs;
    /// For a whole machine: is the block valid at any virtual address with the same place in its page?
    fn machine(&self) -> Option<bool> { None }
    /// `Fpu::stack` now, and probably whenever the block runs.
    fn stack(&self) -> u32;
}


pub struct Block {
    pub pc: u64,
    pub len: usize,
    /// Where code is that leaves the block at once, to be translated again.
    pub again: usize,
    /// The places where the block begins: the first one, and maybe one for a loop.
    pub begins: Vec<usize>,
    pub pages: Vec<u64>,
    /// Jumps out of the block: position, position of a condition before it, guest address, and what is useful to know there.
    pub exits: Vec<(usize, Option<usize>, u64, Zeros)>,
    /// Which guest instruction the host code from a position on belongs to.
    pub places: Vec<(u32, u64)>,
    /// Atomic instructions, and where to go on if their address is not aligned.
    pub atomics: Vec<(u32, u32)>,
    /// From which position on which upper halves are only in registers.
    pub dirt: Vec<(u32, Dirt)>,
    /// From which position on which changes of the x87 stack are not stored yet.
    pub lates: Vec<(u32, Option<Late>)>,
    /// Kept as long as the code, which points to them.
    #[allow(clippy::vec_box, dead_code)]
    pub decoded: Vec<Box<Instruction>>,
    pub interpreted: Vec<&'static str>,
    pub sites: Vec<Site>,
}

/// A place where the TLB may not know the address. If the page is not there, this is how the guest's state
/// at the instruction is put together.
pub struct Site { pub at: u32, pub pc: u64, pub flags: Option<Flags>, pub dirt: Dirt, pub late: Option<Late> }
pub struct Miss { check: Fix, back: usize, address: R, what: u16, pc: u64, flags: Option<Flags>, dirt: Dirt, late: Option<Late> }

/// Where the guest's SF, ZF, CF and OF are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flags {
    /// In the NZCV register of `Cpu`, with C = CF.
    Saved,
    /// In the host's flags, C = CF.
    Add,
    /// In the host's flags, C = !CF, as arm64 subtractions leave it.
    Sub,
    /// In the host's flags after a floating point comparison.
    Float,
}

/// Which upper halves of YMM registers are not in `Cpu::high`: guest register, and host register or 0 for zero.
pub type Dirt = Vec<(u8, R)>;

/// What is known about the upper halves of YMM registers.
#[derive(Clone, Default)]
pub struct High {
    /// Guest register, host register (v8 to v15), and if it must still be stored. The last used is at the end.
    pub held: Vec<(usize, R, bool)>,
    /// Known to be zero.
    pub zero: u16,
    /// Of these, those that must still be stored.
    pub late: u16,
}
impl High {
    pub fn dirt(&self) -> Dirt {
        let mut d: Dirt = self.held.iter().filter(|x| x.2).map(|x| (x.0 as u8, x.1)).collect();
        d.extend((0..16).filter(|k| self.late >> k & 1 != 0).map(|k| (k, 0)));
        d.sort();
        d
    }
}
/// Store upper halves. Takes v0.
fn wash(a: &mut Asm, dirt: &Dirt, live: u16) {
    let d: Vec<_> = dirt.iter().filter(|x| live >> x.0 & 1 != 0).collect();
    if d.iter().any(|x| x.1 == 0) { a.vzero(0) }
    let mut n = 0;
    while n < d.len() {
        let (k, r) = *d[n];
        let at = 544 + 16 * k as i64;
        if d.get(n + 1).is_some_and(|x| x.0 == k + 1) { a.vpair(false, 2, r, d[n + 1].1, CPU, at as i32); n += 2 }
        else { a.vmem_i(false, 4, r, CPU, at); n += 1 }
    }
}

/// Upper halves that an instruction reads, and those that it writes in any case.
fn high_use(i: &Instruction) -> (u16, u16) {
    use Mnemonic::*;
    if !sphyrna_x86::is_vex(i) { return (if format!("{:?}", i.mnemonic()).starts_with('X') { 0xffff } else { 0 }, 0) }
    if matches!(i.mnemonic(), Vzeroupper | Vzeroall) { return (0, 0xffff) }
    let (mut read, mut write) = (0, 0);
    for n in 0..i.op_count() {
        if i.op_kind(n) != OpKind::Register || !i.op_register(n).is_vector_register() { continue }
        let bit = 1 << (i.op_register(n).number() & 15);
        let only_read = matches!(i.mnemonic(), Vptest | Vtestps | Vtestpd | Vucomiss | Vucomisd | Vcomiss | Vcomisd | Vpcmpestri | Vpcmpistri | Vpcmpestrm | Vpcmpistrm
            | Vpcmpestri64 | Vpcmpestrm64) || i.memory_index().is_vector_register();
        let fused = i.op_count() == 3 && format!("{:?}", i.mnemonic()).starts_with("Vf");
        if n > 0 || only_read || fused { read |= bit }
        if n == 0 && !only_read { write |= bit }
    }
    if i.memory_index().is_vector_register() { read |= 1 << (i.memory_index().number() & 15) }
    (read, write)
}
/// Upper halves that code from `start` on may read before it writes them. If in doubt, all.
fn high_live(k: &mut dyn Source, start: u64, depth: u32) -> u16 {
    let (mut open, mut live, mut pc) = (0xffffu16, 0u16, start);
    for _ in 0..64 {
        if !matches!(k.special(pc), Special::No) { break }
        let Some(i) = k.peek(pc) else { break };
        let (read, write) = high_use(&i);
        live |= read & open;
        open &= !write;
        if open == 0 { return live }
        if i.is_jmp_short_or_near() { pc = i.near_branch_target(); if pc == start { return live } }
        else if i.is_jcc_short_or_near() {
            let to = i.near_branch_target();
            // The way back to `start` adds nothing new.
            if to != start {
                if depth == 0 { break }
                live |= high_live(k, to, depth - 1) & open;
            }
            pc = i.next_ip();
        } else if i.flow_control() != sphyrna_x86::iced_x86::FlowControl::Next { break }
        else { pc = i.next_ip() }
    }
    live | open
}

pub struct Ins { pub i: Instruction, pub live_in: u32, pub live_out: u32, at_target: u32 }

pub struct Tr {
    pub a: Asm,
    pub base: usize,
    pub ordered: bool,
    pub live_in: u32,
    pub live_out: u32,
    pub flags: Flags,
    /// The flags are also in NZCV.
    pub saved: bool,
    pub high: High,
    pub dirt: Vec<(u32, Dirt)>,
    /// What is known about the x87 stack, and for the next instruction what must be so if x87 begins there.
    pub stack: Option<Stack>,
    pub plan: (u8, u8),
    /// There is no x87 and no MMX in the whole block, as in nearly all.
    plain: bool,
    pub pos: u8,
    /// What `Fpu::stack` was, as long as x87 has not begun in the block.
    pub found: u32,
    pub now_first: Option<()>,
    /// Places of `Fpu::r`, registers of the host with the number, and if it is only there. And whether x87 may be inexact.
    pub cached: Vec<(u8, R, bool)>,
    pub inexact: bool,
    pub head: Option<Head>,
    /// Conditions that lead to `head`.
    loops: Vec<(Fix, Vec<Move>, Dirt)>,
    /// The beginning of the block.
    start: u64,
    pub lates: Vec<(u32, Option<Late>)>,
    exits: Vec<(Fix, Option<Fix>, u64, Dirt, Zeros)>,
    pub zero: Zeros,
    bails: Vec<(Fix, u64, u64, Dirt)>,
    atomics: Vec<(u32, u64, Dirt)>,
    pub stubs: crate::cache::Stubs,
    decoded: Vec<Box<Instruction>>,
    interpreted: Vec<&'static str>,
    /// For a whole machine, not a process.
    pub machine: bool,
    /// 32-bit code. Then the upper halves of all registers are zero.
    pub narrow: bool,
    /// Addresses in the code are relative to `HERE`, so that it can be shared.
    relative: bool,
    /// Where the page of the block was when it was translated.
    page: u64,
    /// The instruction that is being translated.
    now: u64,
    pub misses: Vec<Miss>,
}

/// Flags that an instruction certainly overwrites.
fn killed(i: &Instruction) -> u32 {
    use Mnemonic::*;
    match i.mnemonic() {
        // With a count of zero nothing changes.
        Shl | Sal | Shr | Sar | Rol | Ror | Rcl | Rcr | Shld | Shrd => {
            let n = i.op_count() - 1;
            if i.op_kind(n) == OpKind::Register || i.immediate(n) & 31 == 0 { return 0 }
        }
        _ if i.is_string_instruction() && (i.has_rep_prefix() || i.has_repne_prefix()) => return 0,
        _ => {}
    }
    i.rflags_modified() & FLAGS
}
/// Flags read. A step in the interpreter reads none more than the instruction does.
fn read(i: &Instruction) -> u32 {
    if i.mnemonic() == Mnemonic::Syscall { FLAGS } else { i.rflags_read() & FLAGS }
}

/// Flags that code from `pc` on may read before it writes them. If in doubt, all.
fn live_at(k: &mut dyn Source, mut pc: u64, depth: u32) -> u32 {
    let (mut open, mut live) = (FLAGS, 0);
    for _ in 0..16 {
        let Some(i) = k.peek(pc) else { return live | open };
        live |= read(&i) & open;
        open &= !killed(&i);
        if open == 0 { return live }
        if i.is_jmp_short_or_near() || i.is_call_near() { pc = i.near_branch_target() }
        else if i.is_jcc_short_or_near() {
            if depth == 0 { return live | open }
            live |= live_at(k, i.near_branch_target(), depth - 1) & open;
            pc = i.next_ip();
        } else if i.flow_control() != sphyrna_x86::iced_x86::FlowControl::Next { return live | open }
        else { pc = i.next_ip() }
    }
    live | open
}

/// Instructions after which the processor may work in another way, or look at memory differently.
fn turns(i: &Instruction) -> bool {
    use Mnemonic::*;
    matches!(i.mnemonic(), Hlt | Wrmsr | Invlpg | Invpcid | Lgdt | Lidt | Lldt | Ltr | Lmsw | Xsetbv | Int1 | Int3 | Int)
        || i.mnemonic() == Mov && i.op0_kind() == OpKind::Register && (i.op0_register().is_cr() || i.op0_register().is_dr())
}

enum End { Jump(u64), Other }

fn collect(k: &mut dyn Source, start: u64) -> (Vec<Ins>, End) {
    use sphyrna_x86::iced_x86::FlowControl;
    let mut v: Vec<Ins> = Vec::new();
    let mut pc = start;
    let mut follows = 0;
    let machine = k.machine().is_some();
    let end = loop {
        if v.len() == MAX { break End::Jump(pc) }
        if !v.is_empty() && !matches!(k.special(pc), Special::No) { break End::Jump(pc) }
        // Only the first instruction must be there: the guest is about to run it.
        let Some(i) = k.take(pc, v.is_empty()) else { break End::Jump(pc) };
        if i.is_jmp_short_or_near() {
            let to = i.near_branch_target();
            v.push(Ins { i, live_in: 0, live_out: 0, at_target: 0 });
            // Go on behind a jump, but not around a loop.
            if follows < 3 && !v.iter().any(|x| x.i.ip() == to) { follows += 1; pc = to; continue }
            break End::Jump(to)
        }
        let at_target = if i.is_jcc_short_or_near() { live_at(k, i.near_branch_target(), 2) } else { 0 };
        let more = matches!(i.flow_control(), FlowControl::Next | FlowControl::ConditionalBranch)
            && !matches!(i.mnemonic(), Mnemonic::Jrcxz | Mnemonic::Jecxz | Mnemonic::Loop | Mnemonic::Loope | Mnemonic::Loopne) && !(machine && turns(&i));
        v.push(Ins { i, live_in: 0, live_out: 0, at_target });
        if !more { break End::Other }
        pc = i.next_ip();
    };
    let mut live = match end {
        End::Jump(to) => live_at(k, to, 2),
        End::Other => {
            let i = v.last().unwrap().i;
            if i.is_call_near() { live_at(k, i.near_branch_target(), 2) } else { FLAGS }
        }
    };
    for x in v.iter_mut().rev() {
        x.live_out = live;
        live = live & !killed(&x.i) | read(&x.i) | x.at_target;
        x.live_in = live;
    }
    (v, end)
}

/// Go to guest address x0 through the thread's table. `miss` is where to go if it is not there, or if a signal waits.
pub fn lookup(a: &mut Asm, call: bool, miss: usize, base: usize) {
    a.mem_i(true, 2, 1, CPU, crate::PENDING);
    let wait = a.cbnz(false, 1);
    a.ubfiz(true, 1, 0, 4, LOOKUP_BITS);
    a.add(true, 1, LUT, 1, Sh::Lsl, 0);
    a.pair(true, 2, 2, 3, 1, 0);
    a.eor(true, 2, 2, 0, Sh::Lsl, 0);
    let bad = a.cbnz(true, 2);
    if call { a.blr(3) } else { a.br(3) }
    let after = call.then(|| a.b());
    a.fix(bad);
    a.fix(wait);
    a.imm(1, 0);
    a.imm(2, 0);
    let here = base + a.here();
    a.w(0x1400_0000 | (miss as i64 - here as i64) as u32 & 0x03ff_ffff);
    if let Some(f) = after { a.fix(f) }
}

/// The same in a machine, where the address space counts as well, and interrupts may wait.
pub fn lookup_in(a: &mut Asm, call: bool, miss: usize, base: usize, relative: bool) {
    a.mem_i(true, 2, 1, CPU, crate::PENDING);
    let wait = a.cbnz(false, 1);
    a.eor(true, 1, 0, 0, Sh::Lsr, 12);
    a.ubfiz(true, 1, 1, 4, LUT_BITS);
    a.add_i(true, 2, LUT, std::mem::offset_of!(Tables, lut) as u64);
    a.add(true, 1, 2, 1, Sh::Lsl, 0);
    a.pair(true, 2, 2, 3, 1, 0);
    a.eor(true, 1, 0, HERE, Sh::Lsl, 52);
    a.sub(true, 2, 2, 1, Sh::Lsl, 0);
    let bad = a.cbnz(true, 2);
    if relative { turn(a) }
    if call { a.blr(3) } else { a.br(3) }
    let after = call.then(|| a.b());
    a.fix(bad);
    a.fix(wait);
    a.imm(1, 0);
    a.imm(2, 0);
    let here = base + a.here();
    a.w(0x1400_0000 | (miss as i64 - here as i64) as u32 & 0x03ff_ffff);
    if let Some(f) = after { a.fix(f) }
}
/// Go on in the page of x0. Takes x1.
fn turn(a: &mut Asm) {
    a.lsr_i(true, 1, 0, 12);
    a.bfi(true, HERE, 1, 12, 52);
}

/// The guest instruction that the code at `at` belongs to.
fn pc_of(places: &[(u32, u64)], at: usize) -> u64 { places[places.partition_point(|(o, _)| *o as usize <= at) - 1].1 }

/// `zero`: what is known whenever this translation is used.
pub fn translate(k: &mut dyn Source, base: usize, pc: u64, ordered: bool, zero: Zeros) -> (Vec<u32>, Block) {
    // What is special here: a native function, and is it one that gives an ordinary number or nothing?
    let native = match k.special(pc) {
        Special::No => None,
        Special::Native => Some(match k.patch(pc) {
            Some(Patch::Always(n)) => (sphyrna_thunk::native(n), false),
            Some(Patch::Number(n)) => (sphyrna_thunk::native(n), true),
            _ if pc >= 1 << 47 => (Some(sphyrna_thunk::by_address(pc)), false),
            _ => (sphyrna_thunk::marked(pc).and_then(sphyrna_thunk::native), false),
        }),
        // For the dispatcher.
        _ => Some((None, false)),
    };
    let alone = native.is_some_and(|n| !n.1);
    let (list, end) = if alone { (vec![], End::Other) } else { collect(k, pc) };
    let mut t = Tr { a: Asm::default(), base, ordered, live_in: 0, live_out: 0, flags: Flags::Saved, saved: true, high: High::default(), dirt: vec![],
        stack: None, plan: (0, 0), plain: !list.iter().any(|x| x87::concerns(&x.i)), pos: k.stack() as u8, found: k.stack(), now_first: Some(()), cached: vec![], inexact: x87::INEXACT.load(std::sync::atomic::Ordering::Relaxed), head: None, loops: vec![], start: pc, lates: vec![],
        exits: vec![], zero: if alone { 0 } else { zero }, bails: vec![], atomics: vec![], stubs: k.stubs(), decoded: vec![], interpreted: vec![],
        machine: k.machine().is_some(), narrow: list.first().is_some_and(|x| sphyrna_x86::narrow(&x.i)), relative: k.machine() == Some(true), page: pc & !4095, now: pc, misses: vec![] };
    let mut places = Vec::with_capacity(list.len());
    let mut pages: Vec<u64> = Vec::new();
    match native {
        Some((Some(n), number)) => { places.push((0, pc)); pages.push(pc >> 12); if number { t.number(n) } else { t.native(n, pc) } }
        Some(_) => { places.push((0, pc)); pages.push(pc >> 12); t.leave(pc, 1) }
        None => {}
    }
    let plan = if t.plain { vec![] } else { x87::plan(list.iter().map(|x| &x.i), |i| !t.short(i) && !(t.inexact && x87::only_exact(i))) };
    if t.inexact && !t.plain && (matches!(end, End::Jump(to) if to == pc) || list.iter().any(|x| x.i.is_jcc_short_or_near() && x.i.near_branch_target() == pc)) {
        // A loop. The first use of x87 in it is looked at now.
        if let Some(n) = list.iter().position(|x| x87::is_x87(&x.i)).filter(|n| plan[*n].0.count_ones() < 6 && plan[*n] != (0, 0)) {
            places.push((0, pc));
            t.live_in = list[0].live_in;
            t.plan = plan[n];
            t.stack_head(pc);
        }
    }
    for (n, x) in list.iter().enumerate() {
        if !t.plain { t.plan = plan[n] }
        places.push((t.a.here() as u32, x.i.ip()));
        for p in [x.i.ip() >> 12, (x.i.next_ip() - 1) >> 12] { if !pages.contains(&p) { pages.push(p) } }
        t.live_in = x.live_in;
        t.live_out = x.live_out;
        t.now = x.i.ip();
        t.one(&x.i, x.at_target);
        // A jump that the block goes on behind can be a loop's only way back, if all other jumps in it go forwards.
        let to = x.i.near_branch_target();
        if x.i.is_jmp_short_or_near() && to <= x.i.ip() && n + 1 < list.len() { t.save_flags(x.live_out); t.poll(to) }
    }
    if let End::Jump(to) = end {
        t.live_in = list.last().unwrap().live_out;
        t.save_flags(t.live_in);
        t.stack_store();
        if !t.high.dirt().is_empty() { let live = high_live(k, to, 2); t.high_wash(live) }
        if to <= list.last().unwrap().i.ip() { t.poll(to) }
        match t.stack_back().filter(|_| to == pc) { Some(m) => t.stack_again(&m), None => t.go(to) }
    }
    // Rarely used code comes after the block.
    t.high = High::default();
    let mut exits = Vec::new();
    for (site, cond, to, dirt, zero) in std::mem::take(&mut t.exits) {
        // A condition leads to a jump, which leads to the dispatcher until it is linked.
        let back = cond.is_some() && to <= pc_of(&places, site.0);
        let dirty = !dirt.is_empty() && cond.is_some();
        // A way back goes through the poll each time, and another may have something to store,
        // so its condition is never linked directly.
        let (site, cond) = if let Some(c) = cond {
            t.a.fix(c);
            if dirty { let live = high_live(k, to, 2); wash(&mut t.a, &dirt, live) }
            if back { t.poll(to) }
            if t.leaves_page(to) { t.guest(0, to); t.look(false); continue }
            if back || dirty { (t.a.b(), None) } else { (t.a.b(), Some(c)) }
        } else { (site, None) };
        t.a.fix(site);
        let f = t.a.adr(1);
        t.a.fix_to(f, site.0);
        if let Some(c) = cond { let f = t.a.adr(2); t.a.fix_to(f, c.0) } else { t.a.imm(2, 0) }
        t.guest(0, to);
        t.b_abs(t.stubs.exit);
        exits.push((site.0, cond.map(|c| c.0), to, if k.machine() == Some(false) { 0 } else { zero::useful(k, to, zero) }));
    }
    for (f, moves, dirt) in std::mem::take(&mut t.loops) {
        t.a.fix(f);
        if !dirt.is_empty() { let live = high_live(k, pc, 2); wash(&mut t.a, &dirt, live) }
        t.poll(pc);
        t.stack_again(&moves)
    }
    for (f, at, why, dirt) in std::mem::take(&mut t.bails) {
        t.a.fix(f);
        wash(&mut t.a, &dirt, 0xffff);
        t.leave(at, why);
    }
    let mut atomics = Vec::new();
    for (site, at, dirt) in std::mem::take(&mut t.atomics) {
        atomics.push((site, t.a.here() as u32));
        wash(&mut t.a, &dirt, 0xffff);
        t.leave(at, 1);
    }
    let mut sites = Vec::new();
    for m in std::mem::take(&mut t.misses) {
        t.a.fix(m.check);
        t.a.mov(true, 5, m.address);
        t.a.movz(18, m.what, 0);
        let d = t.stubs.miss as i64 - (t.base + t.a.here()) as i64;
        t.a.w(0x9400_0000 | d as u32 & 0x03ff_ffff);
        sites.push(Site { at: t.a.here() as u32, pc: m.pc, flags: m.flags, dirt: m.dirt, late: m.late });
        t.a.b_to(m.back);
    }
    // If this block is dropped, its start goes here, and from then on straight to what replaced it.
    let again = t.a.here();
    if t.machine {
        let f = t.a.adr(1);
        t.a.fix_to(f, 0);
        t.a.imm(2, 0);
        t.guest(0, pc);
        t.b_abs(t.stubs.exit)
    } else { t.leave(pc, 0) }
    (t.a.code, Block { pc, len: 0, again, begins: t.head.iter().map(|h| h.at).chain([0]).collect(), pages, exits, places, atomics, dirt: t.dirt, lates: t.lates, decoded: t.decoded, interpreted: t.interpreted, sites })
}

impl Tr {
    pub fn b_abs(&mut self, to: usize) {
        let d = to as i64 - (self.base + self.a.here()) as i64;
        self.a.w(0x1400_0000 | d as u32 & 0x03ff_ffff)
    }
    /// A guest address in the code or next to it, into `d`.
    pub fn guest(&mut self, d: R, to: u64) {
        if !self.relative { return self.a.imm(d, to) }
        self.a.logic_i(true, 0, d, HERE, !4095);
        let v = to.wrapping_sub(self.page) as i64;
        let (n, sub) = (v.unsigned_abs(), v < 0);
        if n < 1 << 24 {
            for part in [n & 0xfff, n & 0xfff000] {
                if part != 0 { if sub { self.a.sub_i(true, d, d, part) } else { self.a.add_i(true, d, d, part) } }
            }
        } else { self.a.imm(5, v as u64); self.a.add(true, d, d, 5, Sh::Lsl, 0) }
    }
    /// What is at that address can be other code each time.
    fn leaves_page(&self, to: u64) -> bool { self.relative && to & !4095 != self.page }
    /// Go to guest address x0.
    fn look(&mut self, call: bool) {
        if self.machine { lookup_in(&mut self.a, call, self.stubs.exit, self.base, self.relative) } else { lookup(&mut self.a, call, self.stubs.exit, self.base) }
    }
    /// Find `bytes` bytes at the guest address in `r`: afterwards they are at x30 + `r`. Takes x5 and x18.
    /// Leaves the instruction if it cannot be, so nothing may have changed yet.
    pub fn check(&mut self, r: R, bytes: u32, write: bool) {
        self.a.ubfx(true, 5, r, 12, TLB_BITS);
        self.a.add(true, 5, LUT, 5, Sh::Lsl, 5);
        self.a.pair(true, 2, 18, 30, 5, if write { 16 } else { 0 });
        if bytes > 1 { self.a.add_i(true, 5, r, bytes as u64 - 1) } else { self.a.mov(true, 5, r) }
        self.a.bfi(true, 5, HERE, 0, 12);
        self.a.sub(true, 5, 5, 18, Sh::Lsl, 0);
        let check = self.a.cbnz(true, 5);
        let flags = (!self.saved).then_some(self.flags);
        let dirt = self.high.dirt();
        self.misses.push(Miss { check, back: self.a.here(), address: r, what: bytes as u16 | (write as u16) << 8, pc: self.now, flags, dirt, late: self.stack_late() });
    }
    fn leave(&mut self, at: u64, why: u64) {
        self.guest(0, at);
        self.a.imm(1, why);
        self.a.imm(2, 0);
        self.b_abs(self.stubs.exit);
    }
    /// Every loop goes back somewhere: look there whether a signal waits.
    fn poll(&mut self, to: u64) {
        self.a.mem_i(true, 2, 1, CPU, crate::PENDING);
        let f = self.a.cbnz(false, 1);
        let d = self.high.dirt();
        self.bails.push((f, to, 0, d));
    }
    fn go(&mut self, to: u64) {
        if self.leaves_page(to) { self.guest(0, to); return self.look(false) }
        let f = self.a.b(); self.exits.push((f, None, to, vec![], self.zero))
    }

    // Flags.
    pub fn need(&self, f: u32) -> bool { self.live_out & f != 0 }
    /// Put the flags in NZCV if any in `live` are wanted. The host's flags stay.
    pub fn save_flags(&mut self, live: u32) {
        if live & NZCV_FLAGS == 0 || self.saved { return }
        match self.flags {
            Flags::Saved => {}
            Flags::Add => self.a.mrs_nzcv(NZCV),
            Flags::Sub => { self.a.mrs_nzcv(NZCV); self.a.logic_i(true, 2, NZCV, NZCV, BIT_C); }
            Flags::Float => {
                // CF: less or unordered. ZF: equal or unordered.
                self.a.cset(NZCV, cc::LT);
                self.a.cset(4, cc::EQ);
                self.a.csel(true, 1, 4, 4, ZR, cc::VC);
                self.a.orr(true, NZCV, NZCV, 4, Sh::Lsl, 1);
                self.a.lsl_i(true, NZCV, NZCV, 29);
            }
        }
        self.saved = true;
    }
    /// Before code that overwrites the host's flags but not the guest's.
    pub fn clobber(&mut self) { self.save_flags(self.live_in); self.set(Flags::Saved) }
    pub fn set(&mut self, f: Flags) { self.flags = f; self.saved = f == Flags::Saved }

    /// The host's condition for a guest condition.
    pub fn cond(&mut self, c: sphyrna_x86::iced_x86::ConditionCode) -> u8 {
        use sphyrna_x86::iced_x86::ConditionCode as G;
        if matches!(c, G::p | G::np) {
            if self.flags == Flags::Float { return if c == G::p { cc::VS } else { cc::VC } }
            self.clobber();
            self.a.eor(false, 4, PF, PF, Sh::Lsr, 4);
            self.a.eor(false, 4, 4, 4, Sh::Lsr, 2);
            self.a.eor(false, 4, 4, 4, Sh::Lsr, 1);
            self.a.logic_i(false, 3, ZR, 4, 1);
            return if c == G::p { cc::EQ } else { cc::NE };
        }
        let same = match c { G::o => cc::VS, G::no => cc::VC, G::e => cc::EQ, G::ne => cc::NE, G::s => cc::MI, G::ns => cc::PL,
            G::l => cc::LT, G::ge => cc::GE, G::le => cc::LE, G::g => cc::GT, _ => cc::AL };
        match (self.flags, c) {
            (Flags::Float, G::a) => return cc::GT,
            (Flags::Float, G::ae) => return cc::GE,
            (Flags::Float, G::b) => return cc::LT,
            (Flags::Float, G::be) => return cc::LE,
            (Flags::Sub, G::b) => return cc::CC,
            (Flags::Sub, G::ae) => return cc::CS,
            (Flags::Sub, G::be) => return cc::LS,
            (Flags::Sub, G::a) => return cc::HI,
            (Flags::Add, G::b) => return cc::CS,
            (Flags::Add, G::ae) => return cc::CC,
            (Flags::Add | Flags::Sub, _) if same != cc::AL => return same,
            _ => {}
        }
        // From here on through NZCV, which the condition itself reads.
        self.save_flags(FLAGS);
        self.set(Flags::Saved);
        let bits = match c { G::o | G::no => sphyrna_x86::V, G::b | G::ae => BIT_C, G::e | G::ne => BIT_Z, G::s | G::ns => sphyrna_x86::N,
            G::be | G::a => BIT_C | BIT_Z, _ => 0 };
        if bits != 0 {
            self.a.logic_i(false, 3, ZR, NZCV, bits);
            return if matches!(c, G::no | G::ae | G::ne | G::ns | G::a) { cc::EQ } else { cc::NE };
        }
        self.a.msr_nzcv(NZCV);
        self.flags = Flags::Add;
        self.saved = true;
        same
    }

    // Ways out.
    /// Leave if the condition holds, to interpret this instruction. Flags must be saved.
    pub fn bail(&mut self, f: Fix, pc: u64) { let d = self.high.dirt(); self.bails.push((f, pc, 1, d)) }

    /// Nobody else sees the order of accesses, and nothing comes between a load and a store: a machine with one processor.
    pub fn alone(&self) -> bool { self.machine && !self.ordered }
    /// Before an atomic instruction at the address in `a`, which must come before any change of the guest's state.
    pub fn atomic_next(&mut self, pc: u64, size: u32, a: R) {
        if self.machine {
            // In a program the host's signal tells this, and its handler waits for a lock. Here nobody may do that in the middle of a block.
            self.clobber();
            self.a.logic_i(true, 3, ZR, a, (1 << size) - 1);
            let odd = self.a.b_cond(cc::NE);
            return self.bail(odd, pc);
        }
        self.save_flags(self.live_in);
        let d = self.high.dirt();
        self.atomics.push((self.a.here() as u32, pc, d));
    }

    /// What a call puts on the stack: how many bytes, and the same as a power of 2.
    pub fn word(&self) -> (u32, u32) { if self.narrow { (4, 2) } else { (8, 3) } }

    fn ret(&mut self, more: u64) {
        let (n, log) = self.word();
        if self.machine {
            self.check(gpr(4), n, false);
            self.a.mem_r(true, log, 0, 30, gpr(4), false);
            self.a.add_i(!self.narrow, gpr(4), gpr(4), n as u64);
        } else { self.a.ldr_post(log, 0, gpr(4), n as i32) }
        if more != 0 {
            self.a.imm(1, more);
            self.a.add(!self.narrow, gpr(4), gpr(4), 1, Sh::Lsl, 0);
        }
        if self.machine {
            self.a.eor(true, 1, 0, HERE, Sh::Lsl, 52);
            self.a.pair(true, 1, 2, 30, RETURNS, 16);
            self.a.sub(true, 2, 2, 1, Sh::Lsl, 0);
            let bad = self.a.cbnz(true, 2);
            if self.relative { turn(&mut self.a) }
            self.a.ret(30);
            self.a.fix(bad);
            self.a.imm(3, self.relative as u64);
            return self.b_abs(self.stubs.ret_miss);
        }
        self.a.pair(true, 1, 2, 30, RAS, 16);
        self.a.eor(true, 2, 2, 0, Sh::Lsl, 0);
        let bad = self.a.cbnz(true, 2);
        self.a.ret(30);
        self.a.fix(bad);
        self.b_abs(self.stubs.ret_miss);
    }

    fn integers(&mut self, load: bool) { for k in (0..N_GPR).step_by(2) { self.a.pair(load, 2, gpr(k), gpr(k + 1), CPU, 8 * k as i32) } }
    fn floats(&mut self, load: bool, n: usize) { for k in (0..n).step_by(2) { self.a.vpair(load, 2, 16 + k as R, 17 + k as R, CPU, 256 + 16 * k as i32) } }
    /// What a function must keep on x86-64 but not on arm64: RBX, RSP and RBP.
    fn kept(&mut self) {
        self.a.mem_i(true, 3, gpr(3), CPU, 24);
        self.a.pair(true, 2, gpr(4), gpr(5), CPU, 32);
    }

    /// The guest is at the start of a function that is native: call it, and return.
    /// By the rules of x86-64, a function may change most registers. So few need care.
    fn native(&mut self, n: &'static Native, pc: u64) {
        let is_float = |k: &Kind| matches!(k, Kind::Single | Kind::Double);
        let floats = if n.sig.any { 8 } else { n.sig.args.iter().filter(|k| is_float(k)).count().min(8) };
        self.integers(false);
        self.floats(false, floats);
        self.a.mem_i(false, 3, RAS, CPU, 192 + 8 * crate::SHADOW as i64);
        self.a.mov_sp(0, SP);
        self.a.mem_i(false, 3, 0, CPU, 192 + 8 * crate::STACK as i64);
        self.a.imm(0, pc);
        self.a.mem_i(false, 3, 0, CPU, crate::OUTSIDE);
        let help = |t: &mut Self, f: extern "C" fn(&mut Cpu, &Native)| {
            t.a.mov(true, 0, CPU);
            t.a.imm(1, n as *const _ as u64);
            t.a.imm(2, f as *const () as u64);
            t.a.blr(2);
        };
        if !n.plain() {
            help(self, sphyrna_thunk::prepare);
            self.integers(true);
            self.floats(true, floats);
        }
        // From its place on x86-64 to its place on arm64. RAX and RCX are where x6 and x7 are, so those two come last.
        let (mut gi, mut gf, mut gs, mut ni, mut nf, mut ns) = (0, 0, 0, 0, 0, 0);
        let mut late = Vec::new();
        let ints = if n.sig.any { vec![Kind::Int; 8 + sphyrna_thunk::MORE] } else { n.sig.args.clone() };
        for k in &ints {
            if is_float(k) {
                let from = if gf < 8 { gf += 1; None } else { gs += 1; Some(8 * gs) };
                nf += 1;
                match from { None => self.a.vmov(nf as R - 1, 15 + gf as R), Some(o) => { late.push((o, 8 * ns)); ns += 1 } }
            } else {
                let from = if gi < 6 { gi += 1; None } else { gs += 1; Some(8 * gs) };
                ni += 1;
                match from {
                    None => self.a.mov(true, ni as R - 1, gpr(sphyrna_thunk::INT[gi - 1])),
                    Some(o) if ni <= 8 => late.push((o, -(ni as i64))),
                    Some(o) => { late.push((o, 8 * ns)); ns += 1 }
                }
            }
        }
        if n.sig.any { for k in 0..8 { self.a.vmov(k, 16 + k) } }
        let room = (8 * ns as u64 + 15) & !15;
        if room != 0 { self.a.sub_i(true, SP, SP, room) }
        self.a.mov(true, 16, gpr(4));
        for (from, to) in late {
            if to < 0 { self.a.mem_i(true, 3, (-to - 1) as R, 16, from); }
            else { self.a.mem_i(true, 3, 17, 16, from); self.a.mem_i(false, 3, 17, SP, to); }
        }
        self.a.imm(16, n.host);
        self.a.blr(16);
        if room != 0 { self.a.add_i(true, SP, SP, room) }
        // What the native code read came before what the guest reads next.
        if self.ordered { self.a.w(0xd503_39bf) }
        if n.sig.any || is_float(&n.sig.result) { self.a.vmov(16, 0) }
        if n.sig.result == Kind::Pair { self.a.mov(true, gpr(2), 1) }
        self.a.mov(true, gpr(0), 0);
        if !n.plain() {
            self.a.mem_i(false, 3, 0, CPU, 0);
            help(self, sphyrna_thunk::finish);
            self.a.mem_i(true, 3, gpr(0), CPU, 0);
        }
        self.a.mem_i(false, 3, ZR, CPU, crate::OUTSIDE);
        self.kept();
        self.ret(0);
    }

    /// A function from numbers to a number. If the result is zero, tiny, infinite or no number,
    /// go on with the guest's own code, which follows.
    fn number(&mut self, n: &'static Native) {
        self.integers(false);
        self.floats(false, 2);
        for k in 0..n.sig.args.len() { self.a.vmov(k as R, 16 + k as R) }
        self.a.imm(16, n.host);
        self.a.blr(16);
        let single = n.sig.result == Kind::Single;
        // fmov w0, s0 or fmov x0, d0
        self.a.w(if single { 0x1e26_0000 } else { 0x9e66_0000 });
        if single { self.a.ubfx(true, 0, 0, 23, 8) } else { self.a.ubfx(true, 0, 0, 52, 11) }
        self.a.sub_i(true, 0, 0, 1);
        self.a.subs_i(true, ZR, 0, if single { 254 } else { 2046 });
        let odd = self.a.b_cond(cc::CS);
        self.a.vmov(16, 0);
        self.kept();
        self.ret(0);
        self.a.fix(odd);
        self.integers(true);
        self.floats(true, 2);
    }

    /// Remember from here on what a fault has to save.
    pub fn high_note(&mut self) {
        let d = self.high.dirt();
        if self.dirt.last().map_or(!d.is_empty(), |x| x.1 != d) { self.dirt.push((self.a.here() as u32, d)) }
    }
    /// Store upper halves that are only in registers, if they are in `live`. The others are lost.
    fn high_wash(&mut self, live: u16) {
        let d = self.high.dirt();
        if d.is_empty() { return }
        wash(&mut self.a, &d, live);
        for x in &mut self.high.held { x.2 = false }
        self.high.late = 0;
        self.high_note();
    }

    pub fn interpret(&mut self, i: &Instruction) {
        self.interpreted.push(mnemonic_name(i));
        self.zero = 0;
        self.high_wash(0xffff);
        self.save_flags(self.live_in);
        self.stack_store();
        let b = Box::new(*i);
        self.a.imm(0, &*b as *const _ as u64);
        self.decoded.push(b);
        let d = self.stubs.step as i64 - (self.base + self.a.here()) as i64;
        self.a.w(0x9400_0000 | d as u32 & 0x03ff_ffff);
        self.set(Flags::Saved);
        self.high.held.clear();
        if sphyrna_x86::is_vex(i) || matches!(i.mnemonic(), Mnemonic::Xrstor | Mnemonic::Xrstor64) { self.high.zero = 0 }
    }

    /// Does it have an address of half the usual length?
    fn short(&self, i: &Instruction) -> bool {
        if self.narrow { i.memory_base().is_gpr16() || i.memory_index().is_gpr16() } else { i.memory_base().is_gpr32() || i.memory_index().is_gpr32() }
    }
    fn one(&mut self, i: &Instruction, at_target: u32) {
        use Mnemonic::*;
        if !self.plain {
            if !self.short(i) { if self.x87(i) { return } } else if x87::is_x87(i) { self.stack_end() }
            self.stack_before(i);
        }
        if i.is_jcc_short_or_near() {
            let c = self.cond(i.condition_code());
            self.save_flags(at_target);
            let f = self.a.b_cond(c);
            let d = self.high.dirt();
            if let Some(m) = self.stack_back().filter(|_| i.near_branch_target() == self.start) { self.loops.push((f, m, d)); return }
            self.exits.push((f, Some(f), i.near_branch_target(), d, self.zero));
            return;
        }
        match i.mnemonic() {
            Jmp if i.is_jmp_short_or_near() => {}
            // Jumps that cut the address to 16 bits.
            Jmp | Call | Ret if self.narrow && half(i) => {
                self.high_wash(0xffff);
                self.save_flags(FLAGS);
                self.leave(i.ip(), 1)
            }
            Jmp | Call | Ret => {
                self.high_wash(0xffff);
                self.save_flags(self.live_in | self.live_out);
                match i.mnemonic() {
                    Jmp if i.is_jmp_near_indirect() => {
                        self.target(i);
                        self.look(false)
                    }
                    Call if i.is_call_near() || i.is_call_near_indirect() => {
                        let direct = i.is_call_near();
                        // A loop can go back by a call as well, if it takes the return address off the stack. Nothing has changed yet.
                        if direct && i.near_branch_target() <= i.ip() { self.poll(i.ip()) }
                        if !direct { self.target(i) }
                        self.guest(1, i.next_ip());
                        let (n, log) = self.word();
                        let after = if self.machine {
                            self.a.sub_i(!self.narrow, 3, gpr(4), n as u64);
                            self.check(3, n, true);
                            self.a.mem_r(false, log, 1, 30, 3, false);
                            self.a.mov(true, gpr(4), 3);
                            self.a.eor(true, 1, 1, HERE, Sh::Lsl, 52);
                            let after = self.a.adr(2);
                            self.a.pair(false, 3, 1, 2, RETURNS, -16);
                            after
                        } else {
                            self.a.str_pre(log, 1, gpr(4), -(n as i32));
                            let after = self.a.adr(2);
                            self.a.pair(false, 3, 1, 2, RAS, -16);
                            after
                        };
                        if direct && self.leaves_page(i.near_branch_target()) { self.guest(0, i.near_branch_target()); self.look(true) }
                        else if direct {
                            self.a.w(0x9400_0000);
                            let f = Fix(self.a.here() - 1);
                            self.exits.push((f, None, i.near_branch_target(), vec![], self.zero));
                        } else { self.look(true) }
                        self.a.fix(after);
                        self.zero = 0;
                        // The return has set `HERE` to the page of its target, which is in x0.
                        if self.leaves_page(i.next_ip()) { self.look(false) } else { self.go(i.next_ip()) }
                    }
                    Ret if i.op_count() == 0 || i.op0_kind() == OpKind::Immediate16 => {
                        self.ret(if i.op_count() == 1 { i.immediate(0) } else { 0 })
                    }
                    _ => self.leave(i.ip(), 1),
                }
            }
            Syscall | Int3 | Ud2 | INVALID | Hlt | Jrcxz | Jecxz | Loop | Loope | Loopne => {
                self.high_wash(0xffff);
                self.save_flags(FLAGS);
                self.leave(i.ip(), 1)
            }
            _ if self.machine && turns(i) => {
                self.high_wash(0xffff);
                self.save_flags(FLAGS);
                self.leave(i.ip(), 1)
            }
            _ => {
                if i.flow_control() != sphyrna_x86::iced_x86::FlowControl::Next { self.high_wash(0xffff); self.save_flags(FLAGS); return self.leave(i.ip(), 1) }
                if self.short(i) { return self.interpret(i) }
                let here = self.a.here();
                if self.integer(i) { return }
                assert_eq!(here, self.a.here(), "half a translation of {i}");
                if self.vector(i) { self.zero = zero::after(i, self.zero) } else { self.interpret(i) }
            }
        }
    }

    /// The target of an indirect jump or call, into x0.
    fn target(&mut self, i: &Instruction) {
        if i.op0_kind() == OpKind::Register { self.a.mov(true, 0, gpr(i.op0_register().full_register().number())) } else { let n = self.word().1; self.load(n, 0, i) }
    }
}

/// Does a near jump, call or return of 32-bit code have an operand of 16 bits?
fn half(i: &Instruction) -> bool {
    use sphyrna_x86::iced_x86::Code::*;
    matches!(i.code(), Jmp_rel8_16 | Jmp_rel16 | Jmp_rm16 | Call_rel16 | Call_rm16 | Retnw | Retnw_imm16)
}

fn mnemonic_name(i: &Instruction) -> &'static str {
    // One leaked string per kind is all there will ever be.
    use std::collections::HashMap;
    use std::sync::Mutex;
    static NAMES: Mutex<Option<HashMap<Mnemonic, &'static str>>> = Mutex::new(None);
    NAMES.lock().unwrap().get_or_insert_with(HashMap::new).entry(i.mnemonic())
        .or_insert_with(|| Box::leak(format!("{:?}", i.mnemonic()).into_boxed_str()))
}
