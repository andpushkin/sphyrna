//! Compares engines on random instructions.
//!
//! It writes one static x86-64 program with many cases. Each case loads a state,
//! runs a few random instructions and stores the state. The program then writes
//! all states to its output, so any engine that runs programs can be compared:
//!
//!     sphyrna-fuzz --cases 3000 --len 1 --seed 1 "qemu-x86_64" "sphyrna --interp" "sphyrna"
//!
//! `--level` is that of x86-64-v1 to v3, `--new` leaves out what v1 has.
//!
//! `--narrow` makes a 32-bit program. `tests/machine/narrow.py` runs one in a machine:
//!
//!     sphyrna-fuzz --narrow --cases 20000 "qemu-i386" "tests/machine/narrow.py --interp" "tests/machine/narrow.py"
//!
//! `--tiny` is the same, but what is tested is in segments of 16-bit code, which the program makes with `modify_ldt`.
//!
//! `--mmx` takes instructions with MMX registers, and those only.
//!
//! `--scalar` is about what is above single numbers in XMM registers: many of those instructions with few registers, and
//! jumps over some of them. Takes `--any-nan`.
//!
//! The first engine is the reference. Flags that x86 leaves undefined are ignored.
use iced_x86::*;
use std::collections::BTreeMap;
use std::process::{Command, exit};

/// General registers, flags, XMM registers, a buffer for memory operands, upper halves of the YMM registers.
const CASE: usize = 128 + 16 + 256 + 16 + 256 + 256 + 64;
const BUF: i64 = 416;
const HIGH: i64 = BUF + 256;
/// The MMX registers, if they are tested.
const MM: i64 = HIGH + 256;
const CODE_AT: u64 = 0x1000_0000;
const DATA_AT: u64 = 0x2000_0000;
/// The 16-bit code, in segments of this size.
const TINY_AT: u64 = 0x1800_0000;
const TINY_SIZE: usize = 0x1_0000;

/// Whether the program is one of 32 bits.
static NARROW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
fn narrow() -> bool { *NARROW.get().unwrap() }
static MMX: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
fn mmx() -> bool { *MMX.get().unwrap() }
fn is_mmx(c: Code) -> bool {
    let o = c.op_code();
    c.mnemonic() == Mnemonic::Emms || (0..o.op_count()).any(|k| matches!(o.op_kind(k), OpCodeOperandKind::mm_reg | OpCodeOperandKind::mm_rm | OpCodeOperandKind::mm_or_mem))
}
/// Whether what is tested is 16-bit code.
static TINY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
fn tiny() -> bool { *TINY.get().unwrap() }
/// The register that holds the address of the buffer.
fn buffer() -> Register { if narrow() { Register::EBP } else { Register::R15 } }

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
    fn below(&mut self, n: usize) -> usize { (self.next() % n as u64) as usize }
    fn pick<T: Copy>(&mut self, v: &[T]) -> T { v[self.below(v.len())] }
    fn int(&mut self) -> u64 {
        match self.below(6) {
            0 => self.pick(&[0, 1, 2, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff,
                0x7fff_ffff_ffff_ffff, 0x8000_0000_0000_0000, u64::MAX]),
            1 => self.next() & 0xff,
            2 => self.next() as i32 as u64,
            _ => self.next(),
        }
    }
    fn vector(&mut self) -> u128 {
        const F: [f64; 14] = [0.0, -0.0, 1.0, -1.5, 3.25, 1e10, -1e20, 2147483647.0, 2147483648.0, -2147483648.5, 0.5, 2.5,
            f64::INFINITY, f64::NEG_INFINITY];
        let d = |r: &mut Rng| match r.below(8) {
            0 => 0x7ff8_0000_0000_0001,
            1 => (r.next() as i32 as f64 / 64.0).to_bits(),
            _ => r.pick(&F).to_bits(),
        };
        match self.below(3) {
            0 => d(self) as u128 | (d(self) as u128) << 64,
            1 => (0..4).fold(0, |v, k| {
                let f = if self.below(10) == 0 { 0x7fc0_0001 } else { (self.pick(&F) as f32).to_bits() };
                v | (f as u128) << (32 * k)
            }),
            _ => self.int() as u128 | (self.int() as u128) << 64,
        }
    }
}

/// Instructions that the generator knows how to use.
fn codes(level: u32, new: bool) -> Vec<Code> {
    use Mnemonic::*;
    Code::values().filter(|c| {
        let o = c.op_code();
        if !o.is_instruction() || !(if narrow() { o.mode32() } else { o.mode64() }) || !matches!(c.encoding(), EncodingKind::Legacy | EncodingKind::VEX) || o.must_be_cpl0() { return false }
        if c.op_code().is_fpu_like() || mmx() != is_mmx(*c) { return false }
        let needs = c.cpuid_features().iter().map(|f| match f {
            CpuidFeature::INTEL8086 | CpuidFeature::INTEL186 | CpuidFeature::INTEL386 | CpuidFeature::INTEL486 | CpuidFeature::X64
            | CpuidFeature::CMOV | CpuidFeature::SSE | CpuidFeature::SSE2 | CpuidFeature::CX8 | CpuidFeature::MMX => 1,
            CpuidFeature::SSE3 | CpuidFeature::SSSE3 | CpuidFeature::SSE4_1 | CpuidFeature::SSE4_2 | CpuidFeature::POPCNT
            | CpuidFeature::AES | CpuidFeature::PCLMULQDQ => 2,
            CpuidFeature::AVX | CpuidFeature::AVX2 | CpuidFeature::BMI1 | CpuidFeature::BMI2 | CpuidFeature::FMA | CpuidFeature::F16C
            | CpuidFeature::LZCNT | CpuidFeature::MOVBE => 3,
            _ => 9,
        }).max().unwrap_or(1);
        let old = needs <= level && (!new || needs > 1);
        let skip = matches!(c.mnemonic(), Sti | Cli | Leave | Enter | Pushf | Popf | Popfq | Pushfq | Rdtsc | Cpuid | Hlt | Syscall | Ret | Retf | Iretq | Iret | Iretd
            | Int | Int1 | Int3 | Into | Ud0 | Ud1 | Ud2 | Wait | Xlatb | Sysenter | Sysexit | Std | Maskmovdqu | Rcpps | Rcpss | Rsqrtps
            | Rsqrtss | Fxsave | Fxsave64 | Fxrstor | Fxrstor64 | Ldmxcsr | Stmxcsr | Clflush | Mov | Reservednop
            | Vldmxcsr | Vstmxcsr | Vmaskmovdqu | Vrcpps | Vrcpss
            // QEMU 10.2 takes their lengths from 32 bits instead of 64.
            | Pcmpestri64 | Pcmpestrm64 | Vpcmpestri64 | Vpcmpestrm64
            | Vrsqrtps | Vrsqrtss
            | Loop | Loope | Loopne | Jrcxz | Jecxz | Call | Jmp | Insb | Outsb | Smsw | Lar | Lsl | Verr | Verw | Sldt | Str | Sgdt | Sidt
            | In | Out | Cmpxchg8b | Bound
            // Only in 32-bit code. Popad would load the address of the buffer; the others are not supported.
            | Popa | Popad | Popfd | Pushfd | Les | Lds | Arpl | Salc);
        let mov = c.mnemonic() == Mov && !(0..c.op_code().op_count()).any(|k| matches!(c.op_code().op_kind(k),
            OpCodeOperandKind::seg_reg | OpCodeOperandKind::cr_reg | OpCodeOperandKind::dr_reg)
            || !narrow() && c.op_code().op_kind(k) == OpCodeOperandKind::mem_offs);
        // QEMU 10.2 takes the size for these from the prefix alone, which means the other one in 16-bit code.
        if tiny() && matches!(c.mnemonic(), Movbe | Crc32) { return false }
        // What these do is undefined, or they are second encodings that some engines refuse.
        let odd = matches!(c, Code::Bswap_r16) || matches!(c.mnemonic(), Shld | Shrd) && o.operand_size() == 16
            || format!("{c:?}").contains("_F6r1") || format!("{c:?}").contains("_F7r1") || matches!(c.mnemonic(), Lfs | Lgs | Lss);
        old && !odd && (!skip || mov)
    }).collect()
}

fn vectors() -> usize { if narrow() { 8 } else { 16 } }

fn gpr(r: &mut Rng, base: Register) -> Register {
    // R13 is an index, R14 and R15 hold addresses, RSP is the stack.
    // In 32-bit code ESI is the index, set before every use, and EBP holds the address.
    if narrow() {
        return if base == Register::AL { base + r.below(8) as u32 } else { base + r.pick(&[0u32, 1, 2, 3, 6, 7]) };
    }
    let n = r.pick(&[0u32, 1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12]);
    if base == Register::AL {
        if n < 4 && r.below(6) == 0 { return Register::AH + n }
        return if n < 4 { Register::AL + n } else { Register::SPL + (n - 4) };
    }
    base + n
}

/// What ESI holds when it is an index.
const INDEX: i64 = -0x1234_5670;

fn memory(r: &mut Rng, size: usize, push: bool) -> MemoryOperand {
    let slot = r.below(if push { 64 } else if size > 16 { 160 } else { 192 }) as i64;
    let mut disp = slot & if size > 16 { !31 } else { !15 };
    if size < 16 && r.below(4) != 0 { disp = slot & !(size.max(1) as i64 - 1) } else if size < 16 { disp = slot }
    if narrow() {
        // The sum of these goes around at 32 bits, or does not.
        let scale = r.pick(&[1, 2, 4, 8]);
        return match r.below(3) {
            0 => MemoryOperand::with_base_index_scale_displ_size(Register::EBP, Register::ESI, scale, (disp - INDEX * scale as i64) as u32 as i64, 4),
            _ => MemoryOperand::with_base_displ(Register::EBP, disp),
        }
    }
    if r.below(3) == 0 {
        MemoryOperand::with_base_index_scale_displ_size(Register::R15, Register::R13, 1, disp, 8)
    } else { MemoryOperand::with_base_displ(Register::R15, disp) }
}

/// One random instruction, or nothing if this kind has an operand we cannot make.
fn random(r: &mut Rng, code: Code) -> Option<Instruction> {
    use std::option::Option::None;
    use OpCodeOperandKind::*;
    let o = code.op_code();
    let mut i = Instruction::new();
    i.set_code(code);
    let mut has_mem = false;
    for k in 0..o.op_count() {
        let kind = o.op_kind(k);
        // Two spellings: a register or memory.
        let (reg, may_mem) = match kind {
            r8_reg | r8_opcode => (Some(Register::AL), false),
            r16_reg | r16_opcode | r16_rm | r16_reg_mem => (Some(Register::AX), false),
            r32_reg | r32_opcode | r32_rm | r32_reg_mem => (Some(Register::EAX), false),
            r64_reg | r64_opcode | r64_rm | r64_reg_mem => (Some(Register::RAX), false),
            r32_vvvv => (Some(Register::EAX), false),
            r64_vvvv => (Some(Register::RAX), false),
            ymm_reg | ymm_rm | ymm_vvvv | ymm_is4 => (Some(Register::YMM0), false),
            ymm_or_mem => (Some(Register::YMM0), true),
            mem_vsib32x | mem_vsib64x | mem_vsib32y | mem_vsib64y => (None, true),
            r8_or_mem => (Some(Register::AL), true),
            r16_or_mem => (Some(Register::AX), true),
            r32_or_mem => (Some(Register::EAX), true),
            r64_or_mem => (Some(Register::RAX), true),
            mm_reg | mm_rm => (Some(Register::MM0), false),
            mm_or_mem => (Some(Register::MM0), true),
            xmm_reg | xmm_rm | xmm_vvvv | xmm_is4 => (Some(Register::XMM0), false),
            xmm_or_mem => (Some(Register::XMM0), true),
            OpCodeOperandKind::mem | mem_offs => (None, true),
            seg_rSI => { i.set_op_kind(k, if narrow() { OpKind::MemorySegESI } else { OpKind::MemorySegRSI }); continue }
            es_rDI => { i.set_op_kind(k, if narrow() { OpKind::MemoryESEDI } else { OpKind::MemoryESRDI }); continue }
            _ => (None, false),
        };
        if let (true, true) = (may_mem, reg.is_none() || r.below(3) == 0) {
            if has_mem { return None }
            has_mem = true;
            i.set_op_kind(k, OpKind::Memory);
            let size = i.memory_size().size();
            if size > 32 || size == 0 && code.mnemonic() != Mnemonic::Lea { return None }
            // `bt [mem], reg` can point anywhere.
            if matches!(code.mnemonic(), Mnemonic::Bt | Mnemonic::Bts | Mnemonic::Btr | Mnemonic::Btc) && !matches!(o.op_kind(1), imm8) { return None }
            let mut m = memory(r, size, false);
            if kind == mem_offs { m = MemoryOperand::with_displ(r.below(192 - size) as u64, 4) }
            i.set_memory_base(m.base);
            i.set_memory_index(m.index);
            i.set_memory_index_scale(m.scale);
            i.set_memory_displacement64(m.displacement as u64);
            i.set_memory_displ_size(if narrow() { 4 } else { 8 });
            if matches!(kind, mem_vsib32x | mem_vsib64x | mem_vsib32y | mem_vsib64y) {
                i.set_memory_base(buffer());
                if narrow() { i.set_memory_displacement64(r.below(8) as u64 * 16) }
                i.set_memory_index((if matches!(kind, mem_vsib32x | mem_vsib64x) { Register::XMM0 } else { Register::YMM0 }) + r.below(vectors()) as u32);
                i.set_memory_index_scale(r.pick(&[1, 2]));
            }
        } else if let Some(b) = reg {
            i.set_op_kind(k, OpKind::Register);
            i.set_op_register(k, if b == Register::MM0 { b + r.below(8) as u32 } else if matches!(b, Register::XMM0 | Register::YMM0) { b + r.below(vectors()) as u32 } else { gpr(r, b) });
        } else {
            let v = r.int();
            match kind {
                al => i.set_op_register(k, Register::AL),
                cl => i.set_op_register(k, Register::CL),
                ax => i.set_op_register(k, Register::AX),
                eax => i.set_op_register(k, Register::EAX),
                rax => i.set_op_register(k, Register::RAX),
                imm8 => { i.set_op_kind(k, OpKind::Immediate8); i.set_immediate8(v as u8) }
                imm8_const_1 => { i.set_op_kind(k, OpKind::Immediate8); i.set_immediate8(1) }
                imm8sex16 => { i.set_op_kind(k, OpKind::Immediate8to16); i.set_immediate8to16(v as i8 as i16) }
                imm8sex32 => { i.set_op_kind(k, OpKind::Immediate8to32); i.set_immediate8to32(v as i8 as i32) }
                imm8sex64 => { i.set_op_kind(k, OpKind::Immediate8to64); i.set_immediate8to64(v as i8 as i64) }
                imm16 => { i.set_op_kind(k, OpKind::Immediate16); i.set_immediate16(v as u16) }
                imm32 => { i.set_op_kind(k, OpKind::Immediate32); i.set_immediate32(v as u32) }
                imm32sex64 => { i.set_op_kind(k, OpKind::Immediate32to64); i.set_immediate32to64(v as i32 as i64) }
                imm64 => { i.set_op_kind(k, OpKind::Immediate64); i.set_immediate64(v) }
                _ => return None,
            }
            if matches!(kind, al | cl | ax | eax | rax) { i.set_op_kind(k, OpKind::Register) }
        }
    }
    Some(i)
}

/// The same, but for the sign and payload of NaNs.
fn nans(a: u64, b: u64) -> bool {
    let n = |v: u32| f32::from_bits(v).is_nan();
    let half = |s: u32| { let (a, b) = ((a >> s) as u32, (b >> s) as u32); a == b || n(a) && n(b) };
    f64::from_bits(a).is_nan() && f64::from_bits(b).is_nan() || half(0) && half(32)
}

/// Some values onto the x87 stack, `len` operations, and everything back to memory. With `doubles` only what gives the
/// same with numbers of 64 bits, if the control word asks for that precision.
fn x87_case(r: &mut Rng, len: usize, doubles: bool) -> Case {
    use Code::*;
    let at = |k: i64| MemoryOperand::with_base_displ(buffer(), k);
    let st = |n: usize| Register::ST0 + n as u32;
    let mut code = vec![Instruction::with(Fninit)];
    // Another way of rounding, or less precision, for which QEMU rounds what it loads as well.
    let cw = if doubles { 0x27f } else if r.below(3) == 0 { 0x7f | r.pick(&[0u32, 2, 3]) << 8 | (r.below(4) as u32) << 10 } else { 0x37f };
    let turn = [Instruction::with2(Mov_rm16_imm16, at(128), cw).unwrap(), Instruction::with1(Fldcw_m2byte, at(128)).unwrap()];
    let short = cw & 0x300 != 0x300 && !doubles;
    if cw != 0x37f && !short { code.extend(turn) }
    let load = |r: &mut Rng, code: &mut Vec<Instruction>| {
        let c = r.pick(&[Fld_m64fp, Fld_m64fp, Fld_m32fp, Fild_m16int, Fild_m32int, Fild_m64int, Fldpi, Fldln2, Fldz, Fld1, Fld_m80fp]);
        // Nothing that could become too large or too small for 64 bits.
        let c = if doubles && !matches!(c, Fild_m16int | Fldz | Fld1) { Fild_m32int } else { c };
        code.push(if c.op_code().op_count() == 0 { Instruction::with(c) } else { Instruction::with1(c, at(r.below(12) as i64 * 8)).unwrap() });
    };
    // How many registers are in use.
    let mut n = 2 + r.below(3);
    for _ in 0..n { load(r, &mut code) }
    if short { code.extend(turn) }
    for _ in 0..1 + r.below(2 * len) {
        let k = r.below(n);
        let two = |c, a, b| Instruction::with2(c, a, b).unwrap();
        let mut compared = false;
        match r.below(if short { 7 } else { 10 }) {
            0 | 1 => code.push(two(r.pick(&[Fadd_st0_sti, Fsub_st0_sti, Fsubr_st0_sti, Fmul_st0_sti, Fdiv_st0_sti, Fdivr_st0_sti]), st(0), st(k))),
            2 => code.push(two(r.pick(&[Fadd_sti_st0, Fsub_sti_st0, Fsubr_sti_st0, Fmul_sti_st0, Fdiv_sti_st0, Fdivr_sti_st0]), st(k), st(0))),
            3 if n > 2 => {
                code.push(two(r.pick(&[Faddp_sti_st0, Fsubp_sti_st0, Fsubrp_sti_st0, Fmulp_sti_st0, Fdivp_sti_st0, Fdivrp_sti_st0]), st(1 + r.below(n - 1)), st(0)));
                n -= 1
            }
            4 => {
                let c = r.pick(&[Fchs, Fabs, Fsqrt, Fxch_st0_sti, Fxch_st0_sti, Fxam, Ftst, Fst_sti, Fcmovb_st0_sti, Fcmove_st0_sti, Fcmovnbe_st0_sti, Fcmovnu_st0_sti]);
                compared = matches!(c, Fxam | Ftst);
                code.push(match c.op_code().op_count() { 0 => Instruction::with(c), 1 => Instruction::with1(c, st(k)).unwrap(), _ => two(c, st(0), st(k)) })
            }
            5 => {
                let c = r.pick(&[Fcom_st0_sti, Fucom_st0_sti, Fcomi_st0_sti, Fucomi_st0_sti, Fcompp, Fcomp_st0_sti, Fucomip_st0_sti]);
                let pops = match c { Fcompp => 2, Fcomp_st0_sti | Fucomip_st0_sti => 1, _ => 0 };
                if n < 2 + pops { continue }
                n -= pops;
                compared = !matches!(c, Fcomi_st0_sti | Fucomi_st0_sti | Fucomip_st0_sti);
                code.push(if c == Fcompp { Instruction::with(c) } else { two(c, st(0), st(k)) })
            }
            6 if n < 6 => { code.push(Instruction::with1(Fld_sti, st(k)).unwrap()); n += 1 }
            7 if n < 6 => { load(r, &mut code); n += 1 }
            8 => {
                let c = r.pick(&[Fadd_m64fp, Fsub_m64fp, Fsubr_m64fp, Fmul_m64fp, Fdiv_m64fp, Fdivr_m64fp, Fadd_m32fp, Fmul_m32fp, Fdivr_m32fp, Fiadd_m32int, Fisub_m16int, Fidivr_m32int, Fcom_m64fp, Ficom_m32int]);
                let c = if doubles && matches!(c.op_code().memory_size(), MemorySize::Float32 | MemorySize::Float64) { r.pick(&[Fiadd_m32int, Fisubr_m32int, Fimul_m16int, Fidiv_m16int, Ficom_m16int]) } else { c };
                compared = matches!(c, Fcom_m64fp | Ficom_m32int | Ficom_m16int);
                code.push(Instruction::with1(c, at(r.below(12) as i64 * 8)).unwrap())
            }
            9 => code.push(match r.below(3) {
                // Not `fprem`: how far it gets in one step is up to the processor.
                0 => Instruction::with(if doubles { Frndint } else { r.pick(&[Frndint, Fscale]) }),
                1 => Instruction::with2(r.pick(&[Add_r32_rm32, Mov_r32_rm32]), Register::ECX, at(8 * r.below(12) as i64)).unwrap(),
                _ => Instruction::with1(r.pick(&[Fst_m64fp, Fst_m32fp, Fist_m32int, Fist_m16int]), at(240)).unwrap(),
            }),
            _ => {}
        }
        if compared {
            // The bits for conditions only; the rest of the status word reports exceptions.
            code.push(Instruction::with1(Fnstsw_AX, Register::AX).unwrap());
            code.push(Instruction::with2(And_AX_imm16, Register::AX, 0x7d00u32).unwrap());
            code.push(Instruction::with2(Add_r32_rm32, Register::EDX, Register::EAX).unwrap());
        }
    }
    code.push(Instruction::with1(Fnstsw_AX, Register::AX).unwrap());
    code.push(Instruction::with2(And_AX_imm16, Register::AX, 0x3800u32).unwrap());
    let big = r.below(2) == 0 && !doubles;
    code.push(Instruction::with1(if big { Fstp_m80fp } else { r.pick(&[Fstp_m64fp, Fstp_m32fp, Fistp_m64int, Fistp_m32int, Fistp_m16int, Fisttp_m32int, Fisttp_m64int]) }, at(128)).unwrap());
    for k in 1..n { code.push(Instruction::with1(if doubles { Fstp_m64fp } else { Fstp_m80fp }, at(128 + 16 * k as i64)).unwrap()) }
    Case { code, undefined: RflagsBits::OF | RflagsBits::SF | RflagsBits::AF }
}

const SCALAR: &str = "addss subss mulss divss minss maxss sqrtss roundss cmpss cvtsd2ss cvtsi2ss addsd subsd mulsd divsd minsd maxsd sqrtsd \
    roundsd cmpsd cvtss2sd cvtsi2sd movss movsd movd movq movaps movapd movups movdqa movdqu movddup unpcklps shufps movhps movlhps movlps ucomisd comiss";
fn scalar_case(r: &mut Rng, all: &BTreeMap<Mnemonic, Vec<Code>>, len: usize) -> Case {
    let kinds: Vec<_> = all.iter().filter(|(m, _)| {
        let n = format!("{m:?}").to_lowercase();
        SCALAR.split_whitespace().any(|s| n == s || n.strip_prefix('v') == Some(s))
    }).map(|x| (format!("{:?}", x.0).to_lowercase(), x.1)).collect();
    // All numbers of a case have the same size, and none is stored, as the sign of a NaN would become part of another one.
    let other = r.pick(&["ss", "sd"]);
    let mut code = vec![];
    while code.len() < len {
        // The jump gets its target later, this is how many instructions are left out.
        if r.below(5) == 0 && len - code.len() > 4 {
            let jump = r.pick(&if narrow() { [Code::Jne_rel8_32, Code::Jb_rel8_32, Code::Js_rel8_32] } else { [Code::Jne_rel8_64, Code::Jb_rel8_64, Code::Js_rel8_64] });
            code.push(Instruction::with_branch(jump, r.below(4) as u64).unwrap());
        }
        if r.below(6) == 0 {
            let x = Register::XMM0 + r.below(4) as u32;
            code.push(Instruction::with2(r.pick(&[Code::Xorps_xmm_xmmm128, Code::Pxor_xmm_xmmm128]), x, x).unwrap());
            continue
        }
        let (name, v) = &kinds[r.below(kinds.len())];
        let c = r.pick(v);
        let Some(mut i) = random(r, c) else { continue };
        if name.ends_with(other) && !name.contains("mov") || i.op0_kind() != OpKind::Register || !i.op0_register().is_xmm() { continue }
        if name.contains("cvts") && !name.contains("si2") && i.op_kind(i.op_count() - 1) != OpKind::Memory { continue }
        for k in 0..i.op_count() {
            if i.op_kind(k) != OpKind::Register { continue }
            let x = i.op_register(k);
            if x.is_ymm() || x.is_mm() { break }
            if x.is_xmm() { i.set_op_register(k, Register::XMM0 + r.below(4) as u32) }
        }
        if (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Register && (i.op_register(k).is_ymm() || i.op_register(k).is_mm())) { continue }
        if i.memory_index() != Register::None || i.is_string_instruction() { continue }
        code.push(i)
    }
    Case { code, undefined: 0 }
}

fn bits() -> u32 { if narrow() { 32 } else { 64 } }
/// Of what is tested.
fn inner_bits() -> u32 { if tiny() { 16 } else { bits() } }

struct Case { code: Vec<Instruction>, undefined: u32 }

fn case(r: &mut Rng, all: &BTreeMap<Mnemonic, Vec<Code>>, only: &Option<String>, len: usize) -> Case {
    let names: Vec<_> = all.keys().copied().filter(|m| only.as_ref().map_or(true, |o| o.split(',').any(|o| format!("{m:?}").to_lowercase() == o))).collect();
    if names.is_empty() { eprintln!("no such instruction"); exit(2) }
    let mut c = Case { code: vec![], undefined: 0 };
    let mut tries = 0;
    let mut left = len;
    while left > 0 {
        tries += 1;
        if tries > 10_000 { eprintln!("cannot make that instruction"); exit(2) }
        let m = r.pick(&names);
        let code = r.pick(&all[&m]);
        let mut enc = Encoder::new(inner_bits());
        let mut push = |c: &mut Case, i: Instruction| -> bool {
            if i.rflags_read() & c.undefined != 0 { return false }
            let n = match enc.encode(&i, if tiny() { 0 } else { CODE_AT }) { Ok(n) => n, Err(e) => { if tries > 9_990 { eprintln!("{i}: {e}") } return false } };
            let b = enc.take_buffer();
            // What the bytes mean is what counts.
            let d = Decoder::with_ip(inner_bits(), &b, if tiny() { 0 } else { CODE_AT }, 0).decode();
            if d.is_invalid() || d.len() != n || d.mnemonic() != i.mnemonic() { return false }
            // A shift by zero leaves undefined flags as they are, and so does a repetition that does not begin.
            c.undefined = c.undefined & !(if matches!(i.mnemonic(), Mnemonic::Shl | Mnemonic::Sal | Mnemonic::Shr | Mnemonic::Sar | Mnemonic::Shld | Mnemonic::Shrd
                | Mnemonic::Rol | Mnemonic::Ror | Mnemonic::Rcl | Mnemonic::Rcr) || i.has_rep_prefix() || i.has_repne_prefix()
                { 0 } else { i.rflags_written() | i.rflags_cleared() | i.rflags_set() }) | i.rflags_undefined();
            // What a shift of all bits and more puts there.
            if matches!(i.mnemonic(), Mnemonic::Shl | Mnemonic::Sal | Mnemonic::Shr) && i.code().op_code().operand_size() < 32 { c.undefined |= RflagsBits::CF }
            c.code.push(i);
            true
        };
        let Some(mut i) = random(r, code) else { continue };
        // Jumps skip nothing: they go to the next instruction, taken or not.
        if i.is_jcc_short_or_near() { continue }
        if matches!(m, Mnemonic::Div | Mnemonic::Idiv) {
            let size = code.op_code().operand_size().max(8);
            if i.op0_kind() == OpKind::Memory { continue }
            let d = i.op0_register();
            if d.full_register() == Register::RAX || d.full_register() == Register::RDX { continue }
            let s = d.size();
            let a = match s { 1 => Register::AL, 2 => Register::AX, 4 => Register::EAX, _ => Register::RAX };
            let or = match s { 1 => Code::Or_rm8_imm8, 2 => Code::Or_rm16_imm8, 4 => Code::Or_rm32_imm8, _ => Code::Or_rm64_imm8 };
            let shr = match s { 1 => Code::Shr_rm8_imm8, 2 => Code::Shr_rm16_imm8, 4 => Code::Shr_rm32_imm8, _ => Code::Shr_rm64_imm8 };
            let _ = size;
            push(&mut c, Instruction::with2(Code::Xor_rm32_r32, Register::EDX, Register::EDX).unwrap());
            if s == 1 { push(&mut c, Instruction::with2(Code::Movzx_r32_rm8, Register::EAX, Register::AL).unwrap()); }
            push(&mut c, Instruction::with2(or, d, 1).unwrap());
            push(&mut c, Instruction::with2(shr, a, 1).unwrap());
        }
        if i.memory_index().is_vector_register() {
            // Small offsets in all lanes. The three registers must differ.
            let (d, k, x) = (i.op0_register(), i.op2_register(), i.memory_index());
            if d.number() == k.number() || d.number() == x.number() || k.number() == x.number() { continue }
            let long = matches!(code.op_code().op_kind(1), OpCodeOperandKind::mem_vsib64x | OpCodeOperandKind::mem_vsib64y);
            let shift = match (long, x.is_ymm()) { (true, true) => Code::VEX_Vpsrlq_ymm_ymm_imm8, (true, false) => Code::VEX_Vpsrlq_xmm_xmm_imm8,
                (false, true) => Code::VEX_Vpsrld_ymm_ymm_imm8, _ => Code::VEX_Vpsrld_xmm_xmm_imm8 };
            push(&mut c, Instruction::with3(shift, x, x, if long { 58 } else { 26 }).unwrap());
        }
        if i.is_string_instruction() {
            let (lea, si, di) = if narrow() { (Code::Lea_r32_m, Register::ESI, Register::EDI) } else { (Code::Lea_r64_m, Register::RSI, Register::RDI) };
            let lea = |d, off| Instruction::with2(lea, d, MemoryOperand::with_base_displ(buffer(), off)).unwrap();
            push(&mut c, lea(si, r.below(64) as i64));
            push(&mut c, lea(di, 64 + r.below(64) as i64));
            push(&mut c, Instruction::with2(Code::Mov_r32_imm32, Register::ECX, r.below(8) as u32).unwrap());
            match r.below(3) {
                0 => {}
                1 => i.set_has_rep_prefix(true),
                _ if matches!(m, Mnemonic::Cmpsb | Mnemonic::Cmpsw | Mnemonic::Cmpsd | Mnemonic::Cmpsq | Mnemonic::Scasb | Mnemonic::Scasw | Mnemonic::Scasd | Mnemonic::Scasq) => i.set_has_repne_prefix(true),
                _ => {}
            }
            // With a count of zero nothing changes, and undefined flags stay so.
        }
        if i.memory_index() == Register::ESI { push(&mut c, Instruction::with2(Code::Mov_r32_imm32, Register::ESI, INDEX as i32).unwrap()); }
        // `aam` divides by this. QEMU 10.2 takes it for a signed number.
        if m == Mnemonic::Aam { i.set_immediate8(1 + i.immediate8() % 127) }
        // All the way around: nothing moves, but QEMU 10.2 makes it zero in the middle of other instructions.
        if matches!(m, Mnemonic::Rcl | Mnemonic::Rcr) && len > 1 && i.op1_kind() == OpKind::Immediate8 {
            let bits = code.op_code().operand_size().max(8);
            if bits < 32 && (i.immediate8() as u32 & 31) % (bits + 1) == 0 { continue }
        }
        // `lock` only with memory and where it is allowed.
        if i.op_count() > 0 && i.op0_kind() == OpKind::Memory && code.op_code().can_use_lock_prefix() && r.below(3) == 0 { i.set_has_lock_prefix(true) }
        if push(&mut c, i) { left -= 1 }
    }
    c
}

fn build(cases: &[Case], r: &mut Rng, high: bool) -> (Vec<u8>, Vec<u8>) {
    let mut list = Vec::new();
    let mut data = Vec::new();
    // What is in segments of its own, each with a far jump to it that gets its address later.
    let mut inside = Vec::new();
    let far = |selector: u16, at: u32| Instruction::with_far_branch(Code::Jmp_ptr1632, selector, at).unwrap();
    // 32-bit code has no register left for the address of the state.
    let (regs, load, store, lea, pop, push) = if narrow() { (Register::EAX, Code::Mov_r32_rm32, Code::Mov_rm32_r32, Code::Lea_r32_m, Code::Popfd, Code::Pushfd) }
        else { (Register::RAX, Code::Mov_r64_rm64, Code::Mov_rm64_r64, Code::Lea_r64_m, Code::Popfq, Code::Pushfq) };
    let (sp, word, count) = if narrow() { (Register::ESP, 4, 8) } else { (Register::RSP, 8, 16) };
    for (n, c) in cases.iter().enumerate() {
        let base = DATA_AT + (n * CASE) as u64;
        let at = |d: i64| if narrow() { MemoryOperand::with_displ(base + d as u64, 4) } else { MemoryOperand::with_base_displ(Register::R14, d) };
        for g in 0..16 {
            let v = match g {
                4 => base + BUF as u64 + 128,
                5 if narrow() => base + BUF as u64,
                _ if narrow() => if g < 8 { r.int() as u32 as u64 } else { 0 },
                13 => r.below(3) as u64 * 32, 14 => base, 15 => base + BUF as u64, _ => r.int(),
            };
            data.extend(v.to_le_bytes());
        }
        data.extend((r.next() & 0x8d5 | 0x202).to_le_bytes());
        data.extend([0; 8]);
        for _ in 0..16 { data.extend(r.vector().to_le_bytes()) }
        data.extend([0; 16]);
        for _ in 0..32 { data.extend(r.vector().to_le_bytes()) }
        for _ in 0..4 { data.extend(r.vector().to_le_bytes()) }

        if !narrow() { list.push(Instruction::with2(Code::Mov_r32_imm32, Register::R14D, base as u32).unwrap()) }
        list.push(Instruction::with2(lea, sp, at(128)).unwrap());
        list.push(Instruction::with(pop));
        for x in 0..vectors() as u32 { list.push(Instruction::with2(Code::Movups_xmm_xmmm128, Register::XMM0 + x, at(144 + 16 * x as i64)).unwrap()) }
        if high { for x in 0..vectors() as u32 {
            let y = Register::YMM0 + x;
            list.push(Instruction::with4(Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, y, y, at(HIGH + 16 * x as i64), 1).unwrap())
        } }
        if mmx() { for x in 0..8 { list.push(Instruction::with2(Code::Movq_mm_mmm64, Register::MM0 + x, at(MM + 8 * x as i64)).unwrap()) } }
        for g in 0..count { if g != 14 { list.push(Instruction::with2(load, regs + g, at(8 * g as i64)).unwrap()) } }
        let inner = c.code.iter().map(|i| {
            let mut i = *i;
            // An address without registers is that of the buffer.
            if (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory && i.op_code().op_kind(k) == OpCodeOperandKind::mem_offs) {
                i.set_memory_displacement64(i.memory_displacement64() + base + BUF as u64)
            }
            i
        });
        if tiny() { inside.push(inner.collect::<Vec<_>>()); list.push(far(0, 0)) } else { list.extend(inner) }
        for g in 0..count { list.push(Instruction::with2(store, at(8 * g as i64), regs + g).unwrap()) }
        list.push(Instruction::with2(lea, sp, at(128 + word)).unwrap());
        list.push(Instruction::with(push));
        if mmx() { for x in 0..8 { list.push(Instruction::with2(Code::Movq_mmm64_mm, at(MM + 8 * x as i64), Register::MM0 + x).unwrap()) } }
        for x in 0..vectors() as u32 { list.push(Instruction::with2(Code::Movups_xmmm128_xmm, at(144 + 16 * x as i64), Register::XMM0 + x).unwrap()) }
        if high { for x in 0..vectors() as u32 { list.push(Instruction::with3(Code::VEX_Vextractf128_xmmm128_ymm_imm8, at(HIGH + 16 * x as i64), Register::YMM0 + x, 1).unwrap()) } }
    }
    // write(1, data, len) until all is written, then exit(0).
    let mov = |r, v: u32| Instruction::with2(Code::Mov_r32_imm32, r, v).unwrap();
    if narrow() {
        let call = Instruction::with1(Code::Int_imm8, 0x80).unwrap();
        list.extend([mov(Register::ECX, DATA_AT as u32), mov(Register::EDX, data.len() as u32), mov(Register::EBX, 1), mov(Register::EAX, 4),
            call, mov(Register::EBX, 0), mov(Register::EAX, 252), call]);
    } else {
        list.extend([mov(Register::ESI, DATA_AT as u32), mov(Register::EDX, data.len() as u32), mov(Register::EDI, 1), mov(Register::EAX, 1),
            Instruction::with(Code::Syscall), mov(Register::EDI, 0), mov(Register::EAX, 231), Instruction::with(Code::Syscall)]);
    }
    let mut code = Vec::new();
    let put = |code: &mut Vec<u8>, bits, i: &Instruction, ip| {
        let mut enc = Encoder::new(bits);
        let n = enc.encode(i, ip).unwrap_or_else(|e| panic!("{i}: {e}")) as u64;
        code.extend(enc.take_buffer());
        ip + n
    };
    let mut ip = CODE_AT;
    let mut blob = Vec::new();
    if tiny() {
        // The descriptors: one for each part of the code, more than there will be. modify_ldt(0x11, descriptor, 16) for every one.
        let count = inside.iter().map(|c| c.len() * 15 + 8).sum::<usize>() / (TINY_SIZE - 1024) + 1;
        let at = DATA_AT + data.len() as u64;
        for k in 0..count {
            // Code that can be read, and 16 bits.
            for v in [k as u32, TINY_AT as u32 + (k * TINY_SIZE) as u32, 0xffff, 2 << 1 | 1 << 6] { data.extend(v.to_le_bytes()) }
            for i in [mov(Register::EBX, 0x11), mov(Register::ECX, at as u32 + 16 * k as u32), mov(Register::EDX, 16), mov(Register::EAX, 123),
                Instruction::with1(Code::Int_imm8, 0x80).unwrap()] { ip = put(&mut code, 32, &i, ip) }
        }
    }
    let mut inside = inside.into_iter();
    for (k, i) in list.iter().enumerate() {
        if i.is_jcc_short() {
            let (mut i, mut to) = (*i, ip + 2);
            for over in &list[k + 1..][..i.near_branch64() as usize] { to += if over.is_jcc_short() { 2 } else { Encoder::new(bits()).encode(over, to).unwrap() as u64 } }
            if narrow() { i.set_near_branch32(to as u32) } else { i.set_near_branch64(to) }
            ip = put(&mut code, bits(), &i, ip);
            continue
        }
        if i.code() != Code::Jmp_ptr1632 { ip = put(&mut code, bits(), i, ip); continue }
        let body = inside.next().unwrap();
        if blob.len() % TINY_SIZE + body.len() * 15 + 8 > TINY_SIZE { blob.resize(blob.len().next_multiple_of(TINY_SIZE), 0) }
        let (part, mut at) = (blob.len() / TINY_SIZE, (blob.len() % TINY_SIZE) as u64);
        ip = put(&mut code, 32, &far(part as u16 * 8 + 7, at as u32), ip);
        for i in body.iter().chain([&far(0x23, ip as u32)]) { at = put(&mut blob, 16, i, at) }
    }

    let mut elf = vec![0u8; 0x1000];
    let mut put = |at: usize, b: &[u8]| elf[at..at + b.len()].copy_from_slice(b);
    let data_off = 0x1000 + code.len().next_multiple_of(0x1000);
    let blob_off = data_off + data.len().next_multiple_of(0x1000);
    let parts = [(5u32, 0x1000, CODE_AT, code.len()), (6, data_off, DATA_AT, data.len()), (5, blob_off, TINY_AT, blob.len())];
    let parts = &parts[..if tiny() { 3 } else { 2 }];
    if narrow() {
        put(0, b"\x7fELF\x01\x01\x01");
        for (at, v) in [(16, 2u16), (18, 3), (40, 52), (42, 32), (44, parts.len() as u16)] { put(at, &v.to_le_bytes()) }
        for (at, v) in [(20, 1u32), (24, CODE_AT as u32), (28, 52)] { put(at, &v.to_le_bytes()) }
        for (k, (flags, off, va, len)) in parts.iter().copied().enumerate() {
            for (j, v) in [1, off as u32, va as u32, va as u32, len as u32, len as u32, flags, 0x1000].into_iter().enumerate() { put(52 + 32 * k + 4 * j, &v.to_le_bytes()) }
        }
    } else {
        put(0, b"\x7fELF\x02\x01\x01");
        for (at, v) in [(16, 2u16), (18, 62), (52, 64), (54, 56), (56, parts.len() as u16)] { put(at, &v.to_le_bytes()) }
        put(20, &1u32.to_le_bytes());
        put(24, &CODE_AT.to_le_bytes());
        put(32, &64u64.to_le_bytes());
        for (k, (flags, off, va, len)) in parts.iter().copied().enumerate() {
            let p = 64 + 56 * k;
            put(p, &1u32.to_le_bytes());
            put(p + 4, &flags.to_le_bytes());
            for (j, v) in [off as u64, va, va, len as u64, len as u64, 0x1000].into_iter().enumerate() { put(p + 8 + 8 * j, &v.to_le_bytes()) }
        }
    }
    elf.extend(&code);
    elf.resize(data_off, 0);
    elf.extend(&data);
    if tiny() { elf.resize(blob_off, 0); elf.extend(&blob); data.truncate(cases.len() * CASE) }
    (elf, data)
}

fn main() {
    let (mut doubles, mut scalar) = (false, false);
    let (mut list, mut any_nan, mut x87, mut small, mut smaller) = (false, false, false, false, false);
    let (mut level, mut new, mut only_mmx) = (3, false, false);
    let (mut seed, mut count, mut len, mut only, mut engines, mut keep) = (1, 2000, 1, None, vec![], None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut v = || args.next().unwrap_or_else(|| { eprintln!("{a} needs a value"); exit(2) });
        match a.as_str() {
            "--any-nan" => any_nan = true,
            "--level" => level = v().parse().unwrap(),
            "--new" => new = true,
            "--x87" => x87 = true,
            "--doubles" => (x87, doubles) = (true, true),
            "--mmx" => only_mmx = true,
            "--scalar" => scalar = true,
            "--list" => list = true,
            "--narrow" => small = true,
            "--tiny" => (small, smaller) = (true, true),
            "--seed" => seed = v().parse().unwrap(),
            "--cases" => count = v().parse().unwrap(),
            "--len" => len = v().parse().unwrap(),
            "--only" => only = Some(v()),
            "--keep" => keep = Some(v()),
            _ => engines.push(a),
        }
    }
    NARROW.set(small).unwrap();
    TINY.set(smaller).unwrap();
    MMX.set(only_mmx).unwrap();
    let mut all: BTreeMap<Mnemonic, Vec<Code>> = BTreeMap::new();
    for c in codes(level, new) { all.entry(c.mnemonic()).or_default().push(c) }
    // Drop what `random` cannot build.
    let mut r = Rng(0);
    all.retain(|_, v| { v.retain(|c| !c.op_code().is_jcc_like() && (0..50).any(|_| random(&mut r, *c).is_some())); !v.is_empty() });
    // One NaN of the other sign would show up in everything that follows.
    if any_nan && len > 1 && !scalar {
        all.retain(|m, _| {
            let n = format!("{m:?}").to_lowercase();
            let n = n.strip_prefix('v').unwrap_or(&n);
            !(["ss", "sd", "ps", "pd"].iter().any(|e| n.ends_with(e)) && ["add", "sub", "mul", "div", "sqrt", "cvt", "hadd", "hsub", "dpp", "round", "fm", "fnm"].iter().any(|b| n.starts_with(b)))
        });
    }
    if list { for m in all.keys() { println!("{}", format!("{m:?}").to_lowercase()) } return }
    let mut r = Rng(seed);
    let cases: Vec<_> = (0..count).map(|_| if x87 { x87_case(&mut r, len, doubles) } else if scalar { scalar_case(&mut r, &all, len) } else { case(&mut r, &all, &only, len) }).collect();
    let (elf, input) = build(&cases, &mut r, level > 2);
    let path = keep.clone().map(Into::into).unwrap_or(std::env::temp_dir().join(format!("sphyrna-fuzz-{}", std::process::id())));
    std::fs::write(&path, elf).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    println!("{} kinds of instructions, {count} cases of {len}, seed {seed}", all.len());

    let outputs: Vec<_> = engines.iter().map(|e| {
        let mut w = e.split_whitespace();
        let o = Command::new(w.next().unwrap()).args(w).arg(&path).output().unwrap_or_else(|x| { eprintln!("{e}: {x}"); exit(2) });
        if !o.status.success() || o.stdout.len() != input.len() {
            println!("{e}: {} and {} of {} bytes\n{}", o.status, o.stdout.len(), input.len(), String::from_utf8_lossy(&o.stderr));
            exit(1)
        }
        o.stdout
    }).collect();
    if keep.is_none() { let _ = std::fs::remove_file(&path); }

    let mut wrong = 0;
    for (k, o) in outputs.iter().enumerate().skip(1) {
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        for (n, c) in cases.iter().enumerate() {
            let at = n * CASE..(n + 1) * CASE;
            let (a, b, inp) = (&outputs[0][at.clone()], &o[at.clone()], &input[at]);
            let mask = !c.undefined_bits() as u64;
            let word = |s: &[u8], w: usize| u64::from_le_bytes(s[w * 8..w * 8 + 8].try_into().unwrap());
            let diff: Vec<usize> = (0..CASE / 8).filter(|w| {
                let m = if *w == 16 { mask & 0xcd5 } else { u64::MAX };
                word(a, *w) & m != word(b, *w) & m && !(any_nan && *w >= 18 && nans(word(a, *w), word(b, *w)))
            }).collect();
            if diff.is_empty() { continue }
            wrong += 1;
            let key = c.code.iter().map(|i| format!("{:?}", i.mnemonic())).last().unwrap();
            let seen = kinds.entry(key).or_default();
            *seen += 1;
            if *seen > 1 || kinds.len() > 12 { continue }
            println!("\n{}: case {n}", engines[k]);
            for i in &c.code { println!("    {i}") }
            for w in diff.iter().take(4) {
                let name = match w { 0..=15 => format!("{:?}", Register::RAX + *w as u32), 16 => "flags".into(), 18..=49 => format!("xmm{}.{}", (w - 18) / 2, w % 2), 84.. => format!("ymm{}.{}", (w - 84) / 2, 2 + w % 2), _ => format!("buf+{}", *w as i64 * 8 - BUF) };
                println!("    {name}: before {:016x}, expected {:016x}, got {:016x}", word(inp, *w), word(a, *w), word(b, *w));
            }
        }
        if !kinds.is_empty() { println!("\n{}: {:?}", engines[k], kinds) }
    }
    println!("{}", if wrong == 0 { "all the same".to_string() } else { format!("{wrong} differences") });
    exit((wrong != 0) as i32)
}

impl Case {
    fn undefined_bits(&self) -> u32 {
        [(RflagsBits::CF, 1), (RflagsBits::PF, 4), (RflagsBits::AF, 0x10), (RflagsBits::ZF, 0x40), (RflagsBits::SF, 0x80), (RflagsBits::OF, 0x800)]
            .iter().filter(|(f, _)| self.undefined & f != 0).fold(0, |r, (_, b)| r | b)
    }
}
trait Jcc { fn is_jcc_like(&self) -> bool; fn is_fpu_like(&self) -> bool; }
impl Jcc for OpCodeInfo {
    fn is_fpu_like(&self) -> bool { self.code().cpuid_features().iter().any(|f| format!("{f:?}").starts_with("FPU")) }
    fn is_jcc_like(&self) -> bool { (0..self.op_count()).any(|k| matches!(self.op_kind(k), OpCodeOperandKind::br64_1 | OpCodeOperandKind::br64_4 | OpCodeOperandKind::br16_1 | OpCodeOperandKind::br16_2 | OpCodeOperandKind::br32_1 | OpCodeOperandKind::br32_4 | OpCodeOperandKind::xbegin_2 | OpCodeOperandKind::xbegin_4)) }
}
