//! From guest code to a block: what belongs to it, which flags are read later,
//! and its ways out.
use crate::cache::{decode, Cache, Special};
use crate::LOOKUP_BITS;
use seam_a64::{cc, Asm, Fix, Sh, R, SP, ZR};
use seam_thunk::{Kind, Native, Patch};
use seam_x86::Cpu;
use seam_x86::iced_x86::{Instruction, Mnemonic, OpKind, Register, RflagsBits};
use seam_x86::{C as BIT_C, Z as BIT_Z};

pub const N_GPR: usize = 16;
// x0-x5 are free for templates. x18 is left alone, x29 is the host's frame.
pub const NZCV: R = 23;
pub const PF: R = 24;
pub const AF: R = 25;
pub const LUT: R = 26;
/// Expected returns: pairs of guest and host address.
pub const RAS: R = 27;
pub const CPU: R = 28;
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

pub struct Block {
    pub pc: u64,
    pub len: usize,
    /// Where code is that leaves the block at once, to be translated again.
    pub again: usize,
    pub pages: Vec<u64>,
    /// Jumps out of the block: position, position of a condition before it, guest address.
    pub exits: Vec<(usize, Option<usize>, u64)>,
    /// Which guest instruction the host code from a position on belongs to.
    pub places: Vec<(u32, u64)>,
    /// Atomic instructions, and where to go on if their address is not aligned.
    pub atomics: Vec<(u32, u32)>,
    /// Kept as long as the code, which points to them.
    #[allow(clippy::vec_box, dead_code)]
    pub decoded: Vec<Box<Instruction>>,
    pub interpreted: Vec<&'static str>,
}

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
    exits: Vec<(Fix, Option<Fix>, u64)>,
    bails: Vec<(Fix, u64, u64)>,
    atomics: Vec<(u32, u64)>,
    step: usize,
    exit: usize,
    ret_miss: usize,
    decoded: Vec<Box<Instruction>>,
    interpreted: Vec<&'static str>,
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
fn live_at(k: &mut Cache, mut pc: u64, depth: u32) -> u32 {
    let (mut open, mut live) = (FLAGS, 0);
    for _ in 0..16 {
        // What is there now can be replaced without this block being thrown away.
        if !k.can_read(pc) || !k.can_read(pc + 14) || k.is_writable(pc) { return live | open }
        let i = decode(pc);
        if i.is_invalid() { return live | open }
        live |= read(&i) & open;
        open &= !killed(&i);
        if open == 0 { return live }
        if i.is_jmp_short_or_near() || i.is_call_near() { pc = i.near_branch_target() }
        else if i.is_jcc_short_or_near() {
            if depth == 0 { return live | open }
            live |= live_at(k, i.near_branch_target(), depth - 1) & open;
            pc = i.next_ip();
        } else if i.flow_control() != seam_x86::iced_x86::FlowControl::Next { return live | open }
        else { pc = i.next_ip() }
    }
    live | open
}

enum End { Jump(u64), Other }

fn collect(k: &mut Cache, start: u64) -> (Vec<Ins>, End) {
    use seam_x86::iced_x86::FlowControl;
    let mut v: Vec<Ins> = Vec::new();
    let mut pc = start;
    let mut follows = 0;
    let end = loop {
        if v.len() == MAX { break End::Jump(pc) }
        if !v.is_empty() && !matches!(k.special(pc), Special::No) { break End::Jump(pc) }
        // Only the first instruction must be there: the guest is about to run it.
        if !v.is_empty() && !k.can_read(pc) { break End::Jump(pc) }
        k.guard(pc);
        let i = decode(pc);
        if i.is_jmp_short_or_near() {
            let to = i.near_branch_target();
            v.push(Ins { i, live_in: 0, live_out: 0, at_target: 0 });
            // Go on behind a jump, but not around a loop.
            if follows < 3 && !v.iter().any(|x| x.i.ip() == to) { follows += 1; pc = to; continue }
            break End::Jump(to)
        }
        let at_target = if i.is_jcc_short_or_near() { live_at(k, i.near_branch_target(), 2) } else { 0 };
        let more = matches!(i.flow_control(), FlowControl::Next | FlowControl::ConditionalBranch)
            && !matches!(i.mnemonic(), Mnemonic::Jrcxz | Mnemonic::Jecxz | Mnemonic::Loop | Mnemonic::Loope | Mnemonic::Loopne);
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

/// Go to guest address x0 through the thread's table. `miss` is where to go if it is not there.
pub fn lookup(a: &mut Asm, call: bool, miss: usize, base: usize) {
    a.ubfiz(true, 1, 0, 4, LOOKUP_BITS);
    a.add(true, 1, LUT, 1, Sh::Lsl, 0);
    a.pair(true, 2, 2, 3, 1, 0);
    a.eor(true, 2, 2, 0, Sh::Lsl, 0);
    let bad = a.cbnz(true, 2);
    if call { a.blr(3) } else { a.br(3) }
    let after = call.then(|| a.b());
    a.fix(bad);
    a.imm(1, 0);
    a.imm(2, 0);
    let here = base + a.here();
    a.w(0x1400_0000 | (miss as i64 - here as i64) as u32 & 0x03ff_ffff);
    if let Some(f) = after { a.fix(f) }
}

/// The guest instruction that the code at `at` belongs to.
fn pc_of(places: &[(u32, u64)], at: usize) -> u64 { places[places.partition_point(|(o, _)| *o as usize <= at) - 1].1 }

pub fn translate(k: &mut Cache, base: usize, pc: u64, ordered: bool) -> (Vec<u32>, Block) {
    // What is special here: a native function, and is it one that gives an ordinary number or nothing?
    let native = match k.special(pc) {
        Special::No => None,
        Special::Native => Some(match k.patches.get(&pc) {
            Some(Patch::Always(n)) => (seam_thunk::native(*n), false),
            Some(Patch::Number(n)) => (seam_thunk::native(*n), true),
            _ if pc >= 1 << 47 => (Some(seam_thunk::by_address(pc)), false),
            _ => (seam_thunk::marked(pc).and_then(seam_thunk::native), false),
        }),
        // For the dispatcher.
        _ => Some((None, false)),
    };
    let alone = native.is_some_and(|n| !n.1);
    let (list, end) = if alone { (vec![], End::Other) } else { collect(k, pc) };
    let mut t = Tr { a: Asm::default(), base, ordered, live_in: 0, live_out: 0, flags: Flags::Saved, saved: true,
        exits: vec![], bails: vec![], atomics: vec![], step: k.step, exit: k.exit, ret_miss: k.ret_miss, decoded: vec![], interpreted: vec![] };
    let mut places = Vec::with_capacity(list.len());
    let mut pages: Vec<u64> = Vec::new();
    match native {
        Some((Some(n), number)) => { places.push((0, pc)); pages.push(pc >> 12); if number { t.number(n) } else { t.native(n, pc) } }
        Some(_) => { places.push((0, pc)); pages.push(pc >> 12); t.leave(pc, 1) }
        None => {}
    }
    for x in &list {
        places.push((t.a.here() as u32, x.i.ip()));
        for p in [x.i.ip() >> 12, (x.i.next_ip() - 1) >> 12] { if !pages.contains(&p) { pages.push(p) } }
        t.live_in = x.live_in;
        t.live_out = x.live_out;
        t.one(&x.i, x.at_target);
    }
    if let End::Jump(to) = end {
        t.live_in = list.last().unwrap().live_out;
        t.save_flags(t.live_in);
        if to <= list.last().unwrap().i.ip() { t.poll(to) }
        t.go(to)
    }
    // Rarely used code comes after the block.
    let mut exits = Vec::new();
    for (site, cond, to) in std::mem::take(&mut t.exits) {
        // A condition leads to a jump, which leads to the dispatcher until it is linked.
        let back = cond.is_some() && to <= pc_of(&places, site.0);
        // A way back goes through the poll each time, so its condition is never linked directly.
        let (site, cond) = if let Some(c) = cond {
            t.a.fix(c);
            if back { t.poll(to); (t.a.b(), None) } else { (t.a.b(), Some(c)) }
        } else { (site, None) };
        t.a.fix(site);
        let f = t.a.adr(1);
        t.a.fix_to(f, site.0);
        if let Some(c) = cond { let f = t.a.adr(2); t.a.fix_to(f, c.0) } else { t.a.imm(2, 0) }
        t.a.imm(0, to);
        t.b_abs(t.exit);
        exits.push((site.0, cond.map(|c| c.0), to));
    }
    for (f, at, why) in std::mem::take(&mut t.bails) {
        t.a.fix(f);
        t.leave(at, why);
    }
    let mut atomics = Vec::new();
    for (site, at) in std::mem::take(&mut t.atomics) {
        atomics.push((site, t.a.here() as u32));
        t.leave(at, 1);
    }
    let again = t.a.here();
    t.leave(pc, 0);
    (t.a.code, Block { pc, len: 0, again, pages, exits, places, atomics, decoded: t.decoded, interpreted: t.interpreted })
}

impl Tr {
    pub fn b_abs(&mut self, to: usize) {
        let d = to as i64 - (self.base + self.a.here()) as i64;
        self.a.w(0x1400_0000 | d as u32 & 0x03ff_ffff)
    }
    fn leave(&mut self, at: u64, why: u64) {
        self.a.imm(0, at);
        self.a.imm(1, why);
        self.a.imm(2, 0);
        self.b_abs(self.exit);
    }
    /// Every loop goes back somewhere: look there whether a signal waits.
    fn poll(&mut self, to: u64) {
        self.a.mem_i(true, 2, 1, CPU, crate::PENDING);
        let f = self.a.cbnz(false, 1);
        self.bails.push((f, to, 0));
    }
    fn go(&mut self, to: u64) { let f = self.a.b(); self.exits.push((f, None, to)) }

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
    pub fn cond(&mut self, c: seam_x86::iced_x86::ConditionCode) -> u8 {
        use seam_x86::iced_x86::ConditionCode as G;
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
        let bits = match c { G::o | G::no => seam_x86::V, G::b | G::ae => BIT_C, G::e | G::ne => BIT_Z, G::s | G::ns => seam_x86::N,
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
    pub fn bail(&mut self, f: Fix, pc: u64) { self.bails.push((f, pc, 1)) }

    /// Before an atomic instruction, which must come before any change of the guest's state.
    pub fn atomic_next(&mut self, pc: u64) {
        self.save_flags(self.live_in);
        self.atomics.push((self.a.here() as u32, pc));
    }

    fn ret(&mut self, more: u64) {
        self.a.ldr_post(0, gpr(4), 8);
        if more != 0 {
            self.a.imm(1, more);
            self.a.add(true, gpr(4), gpr(4), 1, Sh::Lsl, 0);
        }
        self.a.pair(true, 1, 2, 30, RAS, 16);
        self.a.eor(true, 2, 2, 0, Sh::Lsl, 0);
        let bad = self.a.cbnz(true, 2);
        self.a.ret(30);
        self.a.fix(bad);
        self.b_abs(self.ret_miss);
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
            help(self, seam_thunk::prepare);
            self.integers(true);
            self.floats(true, floats);
        }
        // From its place on x86-64 to its place on arm64. RAX and RCX are where x6 and x7 are, so those two come last.
        let (mut gi, mut gf, mut gs, mut ni, mut nf, mut ns) = (0, 0, 0, 0, 0, 0);
        let mut late = Vec::new();
        let ints = if n.sig.any { vec![Kind::Int; 8 + seam_thunk::MORE] } else { n.sig.args.clone() };
        for k in &ints {
            if is_float(k) {
                let from = if gf < 8 { gf += 1; None } else { gs += 1; Some(8 * gs) };
                nf += 1;
                match from { None => self.a.vmov(nf as R - 1, 15 + gf as R), Some(o) => { late.push((o, 8 * ns)); ns += 1 } }
            } else {
                let from = if gi < 6 { gi += 1; None } else { gs += 1; Some(8 * gs) };
                ni += 1;
                match from {
                    None => self.a.mov(true, ni as R - 1, gpr(seam_thunk::INT[gi - 1])),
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
            help(self, seam_thunk::finish);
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

    pub fn interpret(&mut self, i: &Instruction) {
        self.interpreted.push(mnemonic_name(i));
        self.save_flags(self.live_in);
        let b = Box::new(*i);
        self.a.imm(0, &*b as *const _ as u64);
        self.decoded.push(b);
        let d = self.step as i64 - (self.base + self.a.here()) as i64;
        self.a.w(0x9400_0000 | d as u32 & 0x03ff_ffff);
        self.set(Flags::Saved);
    }

    fn one(&mut self, i: &Instruction, at_target: u32) {
        use Mnemonic::*;
        if i.is_jcc_short_or_near() {
            let c = self.cond(i.condition_code());
            self.save_flags(at_target);
            let f = self.a.b_cond(c);
            self.exits.push((f, Some(f), i.near_branch_target()));
            return;
        }
        match i.mnemonic() {
            Jmp if i.is_jmp_short_or_near() => {}
            Jmp | Call | Ret => {
                self.save_flags(self.live_in | self.live_out);
                match i.mnemonic() {
                    Jmp if i.is_jmp_near_indirect() => {
                        self.target(i);
                        lookup(&mut self.a, false, self.exit, self.base)
                    }
                    Call if i.is_call_near() || i.is_call_near_indirect() => {
                        let direct = i.is_call_near();
                        if !direct { self.target(i) }
                        self.a.imm(1, i.next_ip());
                        self.a.str_pre(1, gpr(4), -8);
                        let after = self.a.adr(2);
                        self.a.pair(false, 3, 1, 2, RAS, -16);
                        if direct {
                            self.a.w(0x9400_0000);
                            let f = Fix(self.a.here() - 1);
                            self.exits.push((f, None, i.near_branch_target()));
                        } else { lookup(&mut self.a, true, self.exit, self.base) }
                        self.a.fix(after);
                        self.go(i.next_ip())
                    }
                    Ret if i.op_count() == 0 || i.op0_kind() == OpKind::Immediate16 => {
                        self.ret(if i.op_count() == 1 { i.immediate(0) } else { 0 })
                    }
                    _ => self.leave(i.ip(), 1),
                }
            }
            Syscall | Int3 | Ud2 | INVALID | Hlt | Jrcxz | Jecxz | Loop | Loope | Loopne => {
                self.save_flags(FLAGS);
                self.leave(i.ip(), 1)
            }
            _ => {
                if i.flow_control() != seam_x86::iced_x86::FlowControl::Next { self.save_flags(FLAGS); return self.leave(i.ip(), 1) }
                let short = i.memory_base().is_gpr32() || i.memory_index().is_gpr32();
                if short || !(self.integer(i) || self.vector(i)) { self.interpret(i) }
            }
        }
    }

    /// The target of an indirect jump or call, into x0.
    fn target(&mut self, i: &Instruction) {
        if i.op0_kind() == OpKind::Register { self.a.mov(true, 0, gpr(i.op0_register().number())) } else { self.load(3, 0, i) }
    }
}

fn mnemonic_name(i: &Instruction) -> &'static str {
    // One leaked string per kind is all there will ever be.
    use std::collections::HashMap;
    use std::sync::Mutex;
    static NAMES: Mutex<Option<HashMap<Mnemonic, &'static str>>> = Mutex::new(None);
    NAMES.lock().unwrap().get_or_insert_with(HashMap::new).entry(i.mnemonic())
        .or_insert_with(|| Box::leak(format!("{:?}", i.mnemonic()).into_boxed_str()))
}
