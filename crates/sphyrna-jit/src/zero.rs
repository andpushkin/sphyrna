//! Which XMM registers have only zeros above their lowest number.
//!
//! An instruction such as `addsd` keeps what is above its result, and the host's `fadd` puts zeros there. So the result
//! has to be merged into the register, which takes as long as the addition. Mostly there are zeros anyway, as
//! loading one number puts them there, and then nothing has to be merged.
//!
//! This is known inside a block, and a block can be translated once more for those who come to it with such registers.
//! It is only ever used for shorter code: the registers themselves are always as the guest expects them.
use crate::block::Source;
use crate::cache::Special;
use sphyrna_x86::iced_x86::{FlowControl, Instruction, Mnemonic, OpKind};
use sphyrna_x86::{base, is_vex};

/// For each register a bit if all above 64 bits is zero, and in the upper half one if all above 32 is.
pub type Zeros = u32;
pub fn above(size: u32, n: u8) -> Zeros { if size == 2 { 1 << (16 + n) } else { 1 << n } }
fn of(n: u8) -> Zeros { 0x10001 << n }

enum Kind {
    /// None of these registers changes.
    Nothing,
    /// The lowest number is new, the rest comes from `a`. Sizes are powers of 2.
    Scalar { size: u32, d: u8, a: u8 },
    /// Zeros above it, as in a load.
    Alone { size: u32, d: u8 },
    Copy { d: u8, s: u8 },
    /// All bits together with those of `a`.
    Both { d: u8, a: u8 },
    Clear { d: u8 },
    Other { d: u8 },
}

fn kind(i: &Instruction) -> Kind {
    use Kind::*;
    use Mnemonic::*;
    let reg = |n: u32| (i.op_count() > n && i.op_kind(n) == OpKind::Register && i.op_register(n).is_xmm()).then(|| i.op_register(n).number() as u8);
    let m = base(i.mnemonic());
    if matches!(m, Pcmpestrm | Pcmpistrm | Pcmpestrm64) { return Other { d: 0 } }
    if matches!(m, Comiss | Comisd | Ucomiss | Ucomisd | Ptest | Pcmpestri | Pcmpistri) { return Nothing }
    if i.op_count() == 0 || i.op0_kind() != OpKind::Register || !i.op0_register().is_vector_register() { return Nothing }
    let d = i.op0_register().number() as u8;
    let Some(d) = reg(0).filter(|_| d < 16) else { return Other { d: d & 15 } };
    let vex = is_vex(i);
    let a = if vex && i.op_count() > 2 { reg(1) } else { Some(d) };
    let scalar = |size| match a { Some(a) => Scalar { size, d, a }, None => Other { d } };
    let same = || if vex { i.op_count() == 3 && reg(1).is_some() && reg(1) == reg(2) } else { reg(1) == Some(d) };
    match m {
        Movss | Movsd | Movd | Movq if i.op_count() == 2 && i.op1_kind() == OpKind::Memory => Alone { size: i.memory_size().size().trailing_zeros(), d },
        Movd | Movq if i.op_count() == 2 => Alone { size: if i.op1_register().is_gpr32() { 2 } else { 3 }, d },
        Movss => scalar(2),
        Movsd => scalar(3),
        Movaps | Movapd | Movups | Movupd | Movdqa | Movdqu => match reg(1) { Some(s) => Copy { d, s }, None => Other { d } },
        Addss | Subss | Mulss | Divss | Minss | Maxss | Sqrtss | Roundss | Cmpss | Cvtsd2ss | Cvtsi2ss => scalar(2),
        Addsd | Subsd | Mulsd | Divsd | Minsd | Maxsd | Sqrtsd | Roundsd | Cmpsd | Cvtss2sd | Cvtsi2sd => scalar(3),
        Xorps | Xorpd | Pxor if same() => Clear { d },
        Andps | Andpd | Pand => match a { Some(a) => Both { d, a }, None => Other { d } },
        _ => Other { d },
    }
}

/// What is known after the instruction.
pub fn after(i: &Instruction, z: Zeros) -> Zeros {
    let copy = |d: u8, s: u8| z & !of(d) | (z >> s & 0x10001) << d;
    match kind(i) {
        Kind::Nothing => z,
        Kind::Scalar { size: 2, d, a } | Kind::Both { d, a } | Kind::Copy { d, s: a } => copy(d, a),
        Kind::Scalar { d, a, .. } => copy(d, a) & !above(2, d),
        Kind::Alone { size, d } => z & !of(d) | above(3, d) | if size == 2 { above(2, d) } else { 0 },
        Kind::Clear { d } => z | of(d),
        Kind::Other { d } => z & !of(d),
    }
}

/// What of `known` makes code from `to` on shorter.
pub fn useful(k: &mut dyn Source, to: u64, known: Zeros) -> Zeros {
    if known == 0 { return 0 }
    look(k, to, to, std::array::from_fn(|n| Some(n as u8)), 1) & known
}
/// `from`: whose upper part each register has.
fn look(k: &mut dyn Source, start: u64, mut pc: u64, mut from: [Option<u8>; 16], depth: u32) -> Zeros {
    let mut z = 0;
    for _ in 0..64 {
        if !matches!(k.special(pc), Special::No) { break }
        let Some(i) = k.peek(pc) else { break };
        match kind(&i) {
            Kind::Nothing => {}
            Kind::Scalar { size, d, a } => {
                if let Some(r) = from[a as usize] { z |= above(3, r) | above(size, r) }
                from[d as usize] = from[a as usize];
            }
            Kind::Copy { d, s: a } | Kind::Both { d, a } => from[d as usize] = from[a as usize],
            Kind::Alone { d, .. } | Kind::Clear { d } | Kind::Other { d } => from[d as usize] = None,
        }
        if from.iter().all(|f| f.is_none()) { break }
        if i.is_jmp_short_or_near() { pc = i.near_branch_target() }
        else if i.is_jcc_short_or_near() {
            let to = i.near_branch_target();
            if to != start && depth > 0 { z |= look(k, start, to, from, depth - 1) }
            pc = i.next_ip();
        } else if i.flow_control() != FlowControl::Next { break }
        else { pc = i.next_ip() }
        if pc == start { break }
    }
    z
}
