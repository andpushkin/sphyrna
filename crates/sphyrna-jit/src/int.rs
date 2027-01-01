//! Addresses, loads and stores, and templates for integer instructions.
//! Scratch registers: x0 and x5 hold an address, x1-x4 values.
use crate::block::*;
use sphyrna_a64::{cc, fits12, fits_mem, Sh, R, ZR};
use sphyrna_x86::iced_x86::{ConditionCode, Instruction, Mnemonic, OpKind, Register};
use sphyrna_x86::{mask, C as BIT_C};
use Sh::Lsl;

#[derive(Clone, Copy)]
pub enum Addr { Off(R, i64), Index(R, R, bool) }

fn high(r: Register) -> bool { matches!(r, Register::AH | Register::CH | Register::DH | Register::BH) }
fn host(r: Register) -> R { gpr(if high(r) { r as usize - Register::AH as usize } else { r.full_register().number() }) }
fn log2(size: usize) -> u32 { size.trailing_zeros() }

impl Tr {
    pub fn add_const(&mut self, d: R, n: R, v: i64) {
        if self.narrow { return self.add_const_narrow(d, n, v as i32) }
        if v == 0 { if d != n { self.a.mov(true, d, n) } }
        else if fits12(v as u64) { self.a.add_i(true, d, n, v as u64) }
        else if fits12(v.wrapping_neg() as u64) { self.a.sub_i(true, d, n, v.wrapping_neg() as u64) }
        else { self.a.imm(5, v as u64); self.a.add(true, d, n, 5, Lsl, 0) }
    }

    fn add_const_narrow(&mut self, d: R, n: R, v: i32) {
        if v == 0 { if d != n { self.a.mov(false, d, n) } }
        else if fits12(v.unsigned_abs() as u64) { if v > 0 { self.a.add_i(false, d, n, v as u64) } else { self.a.sub_i(false, d, n, v.unsigned_abs() as u64) } }
        else { self.a.imm(5, v as u32 as u64); self.a.add(false, d, n, 5, Lsl, 0) }
    }

    /// The address without its segment, into `d`.
    fn address_into(&mut self, d: R, i: &Instruction) {
        let disp = i.memory_displacement64() as i64;
        let (b, x) = (i.memory_base(), i.memory_index());
        if b.is_ip() { return self.guest(d, disp as u64) }
        if b == Register::None && x == Register::None { return self.a.imm(d, disp as u64) }
        let s = log2(i.memory_index_scale() as usize);
        let wide = !self.narrow;
        let n = if b == Register::None { self.a.lsl_i(wide, d, host(x), s); d }
            else if x == Register::None { host(b) }
            else { self.a.add(wide, d, host(b), host(x), Lsl, s); d };
        self.add_const(d, n, disp)
    }
    fn segment(i: &Instruction) -> Option<i64> {
        match i.memory_segment() { Register::FS => Some(160), Register::GS => Some(168), _ => None }
    }

    /// In a machine: find `bytes` bytes for the instruction. May take x0, x5, x18 and x30.
    pub fn found(&mut self, bytes: u32, i: &Instruction, write: bool) -> Addr {
        let plain = i.memory_displacement64() == 0 && (i.memory_base().is_gpr64() || self.narrow && i.memory_base().is_gpr32()) && i.memory_index() == Register::None;
        let seg = Self::segment(i);
        let r = if plain && seg.is_none() { host(i.memory_base()) } else { self.address_into(0, i); 0 };
        if let Some(seg) = seg {
            self.a.mem_i(true, 3, 5, CPU, seg);
            self.a.add(!self.narrow, 0, 0, 5, Lsl, 0);
        }
        self.check(r, bytes, write);
        // What is ordered takes only an address in one register.
        if self.ordered { self.a.add(true, 30, 30, r, Lsl, 0); return Addr::Off(30, 0) }
        Addr::Index(30, r, false)
    }

    /// An address that a load or store of `1 << size` bytes can use. May take x0 and x5.
    pub fn addr(&mut self, size: u32, i: &Instruction, write: bool) -> Addr {
        if self.machine { return self.found(1 << size, i, write) }
        let disp = i.memory_displacement64() as i64;
        let (b, x) = (i.memory_base(), i.memory_index());
        if let Some(seg) = Self::segment(i) {
            self.address_into(0, i);
            self.a.mem_i(true, 3, 5, CPU, seg);
            if self.narrow { self.a.add(false, 0, 0, 5, Lsl, 0); return Addr::Off(0, 0) }
            return Addr::Index(5, 0, false);
        }
        // In 32-bit code addresses begin again at 0 after 4 GiB. With such a small distance only one that is no address anyway can do that.
        if self.narrow && b.is_gpr32() && fits_mem(size, disp) {
            if x == Register::None { return Addr::Off(host(b), disp) }
            self.a.add(false, 0, host(b), host(x), Lsl, log2(i.memory_index_scale() as usize));
            return Addr::Off(0, disp);
        }
        if b.is_gpr64() && x == Register::None && fits_mem(size, disp) { return Addr::Off(host(b), disp) }
        if b.is_gpr64() && x.is_gpr64() {
            let s = log2(i.memory_index_scale() as usize);
            if disp == 0 && (s == 0 || s == size) { return Addr::Index(host(b), host(x), s != 0) }
            if disp != 0 && fits_mem(size, disp) {
                self.a.add(true, 0, host(b), host(x), Lsl, s);
                return Addr::Off(0, disp);
            }
        }
        self.address_into(0, i);
        Addr::Off(0, 0)
    }
    /// The address of `bytes` bytes in one register.
    pub fn full(&mut self, bytes: u32, i: &Instruction, write: bool) -> R {
        let place = if self.machine { self.found(bytes, i, write) } else { self.addr(3, i, write) };
        match place {
            Addr::Off(b, 0) => b,
            Addr::Off(b, d) => { self.add_const(0, b, d); 0 }
            Addr::Index(b, x, s) => { self.a.add(true, 0, b, x, Lsl, if s { 3 } else { 0 }); 0 }
        }
    }

    pub fn load_at(&mut self, size: u32, t: R, at: Addr) {
        match at {
            // The space after it is for a fence, if the address turns out not to be aligned.
            Addr::Off(b, 0) if self.ordered => { self.a.ldapr(size, t, b); self.a.nop() }
            Addr::Off(b, d) => { self.a.mem_i(true, size, t, b, d); }
            Addr::Index(b, x, s) => self.a.mem_r(true, size, t, b, x, s),
        }
    }
    pub fn store_at(&mut self, size: u32, t: R, at: Addr) {
        match at {
            Addr::Off(b, 0) if self.ordered => { self.a.nop(); self.a.stlr(size, t, b) }
            Addr::Off(b, d) => { self.a.mem_i(false, size, t, b, d); }
            Addr::Index(b, x, s) => self.a.mem_r(false, size, t, b, x, s),
        }
    }
    /// Where the operand in memory is, if it will be written, or will be read and written.
    pub fn place(&mut self, size: u32, i: &Instruction) -> Addr { self.place_for(size, i, true) }
    fn place_for(&mut self, size: u32, i: &Instruction, write: bool) -> Addr {
        if self.ordered { Addr::Off(self.full(1 << size, i, write), 0) } else { self.addr(size, i, write) }
    }
    pub fn load(&mut self, size: u32, t: R, i: &Instruction) { let p = self.place_for(size, i, false); self.load_at(size, t, p) }
    pub fn store(&mut self, size: u32, t: R, i: &Instruction) { let p = self.place(size, i); self.store_at(size, t, p) }

    /// A register that holds the operand. Bits above its size can be anything.
    pub fn reg(&mut self, r: Register, scratch: R) -> R {
        if high(r) { self.a.ubfx(true, scratch, host(r), 8, 8); scratch } else { host(r) }
    }
    fn extend(&mut self, d: R, s: R, size: usize, signed: bool) {
        match (size, signed) {
            (8, _) => self.a.mov(true, d, s),
            (4, false) => self.a.mov(false, d, s),
            (_, false) => self.a.ubfx(false, d, s, 0, size as u32 * 8),
            (_, true) => self.a.sbfx(true, d, s, 0, size as u32 * 8),
        }
    }
    fn set_reg(&mut self, r: Register, s: R) {
        let d = host(r);
        match r.size() {
            8 => self.a.mov(true, d, s),
            4 => self.a.mov(false, d, s),
            n => self.a.bfi(true, d, s, if high(r) { 8 } else { 0 }, n as u32 * 8),
        }
    }
    /// SF and ZF, with CF and OF clear, from a value of `size` bytes. Takes x4.
    fn test_result(&mut self, s: R, size: usize) {
        if size >= 4 { self.a.ands(size == 8, ZR, s, s, Lsl, 0) }
        else if !self.need(FS) { self.a.logic_i(false, 3, ZR, s, mask(size)); }
        else { self.a.lsl_i(false, 4, s, 32 - size as u32 * 8); self.a.ands(false, ZR, 4, 4, Lsl, 0) }
        self.set(Flags::Add);
    }
    fn parity(&mut self, s: R) { if self.need(FP) { self.a.mov(false, PF, s) } }
    fn no_adjust(&mut self) { if self.need(FA) { self.a.imm(AF, 0) } }

    fn op_size(i: &Instruction, n: u32) -> usize {
        match i.op_kind(n) { OpKind::Register => i.op_register(n).size(), OpKind::Memory => i.memory_size().size(), _ => 8 }
    }
    fn is_mem(i: &Instruction, n: u32) -> bool { i.op_count() > n && i.op_kind(n) == OpKind::Memory }

    pub fn integer(&mut self, i: &Instruction) -> bool {
        use Mnemonic::*;
        #[allow(unused_imports)]
        use Sh::{Asr, Lsl, Lsr};
        let m = i.mnemonic();
        let size = if i.op_count() > 0 { Self::op_size(i, 0) } else { 0 };
        let (wide, sz) = (size == 8, if size.is_power_of_two() { log2(size) } else { 0 });
        match m {
            Nop | Endbr64 | Endbr32 | Pause | Rdsspd | Rdsspq | Prefetchnta | Prefetcht0 | Prefetcht1 | Prefetcht2 | Prefetchw | Prefetch => {}
            // With one processor nobody sees the order: devices do their part on its thread.
            Lfence | Mfence | Sfence if self.alone() => {}
            Lfence | Sfence if !self.ordered => {}
            Lfence | Mfence | Sfence => self.a.dmb_ish(),
            Mov | Movnti => {
                if i.op_count() == 2 && (0..2).any(|n| i.op_kind(n) == OpKind::Register && !i.op_register(n).is_gpr()) { return false }
                if Self::is_mem(i, 0) {
                    let v = if i.op1_kind() == OpKind::Register { self.reg(i.op1_register(), 1) }
                        else if i.immediate(1) & mask(size) == 0 { ZR }
                        else { self.a.imm(1, i.immediate(1) & mask(size)); 1 };
                    self.store(sz, v, i)
                } else if Self::is_mem(i, 1) {
                    if size >= 4 { self.load(sz, host(i.op0_register()), i) } else { self.load(sz, 1, i); self.set_reg(i.op0_register(), 1) }
                } else if i.op1_kind() == OpKind::Register {
                    let s = self.reg(i.op1_register(), 1);
                    self.set_reg(i.op0_register(), s)
                } else if size >= 4 { self.a.imm(host(i.op0_register()), i.immediate(1) & mask(size)) }
                else { self.a.imm(1, i.immediate(1) & mask(size)); self.set_reg(i.op0_register(), 1) }
            }
            Movzx => {
                let from = Self::op_size(i, 1);
                let d = if size >= 4 { host(i.op0_register()) } else { 1 };
                if Self::is_mem(i, 1) { self.load(log2(from), d, i) }
                else { let s = self.reg(i.op1_register(), 1); self.extend(d, s, from, false) }
                if size < 4 { self.set_reg(i.op0_register(), 1) }
            }
            Movsx | Movsxd => {
                let from = Self::op_size(i, 1);
                let d = if size >= 4 { host(i.op0_register()) } else { 1 };
                if Self::is_mem(i, 1) {
                    if from == size { self.load(log2(from), d, i) }
                    else if self.ordered { self.load(log2(from), 1, i); self.a.sbfx(wide, d, 1, 0, from as u32 * 8) }
                    else {
                        match self.addr(log2(from), i, false) {
                            Addr::Off(b, o) => { self.a.lds_i(wide, log2(from), d, b, o); }
                            Addr::Index(b, x, s) => self.a.lds_r(wide, log2(from), d, b, x, s),
                        }
                    }
                } else if from == size { self.a.mov(wide, d, host(i.op1_register())) }
                else { let s = self.reg(i.op1_register(), 1); self.a.sbfx(wide, d, s, 0, from as u32 * 8) }
                if size < 4 { self.set_reg(i.op0_register(), 1) }
            }
            Lea => {
                if size == 8 { self.address_into(host(i.op0_register()), i) }
                else { self.address_into(1, i); self.set_reg(i.op0_register(), 1) }
            }
            Push => {
                let (n, log) = self.word();
                if i.stack_pointer_increment() != -(n as i32) { return false }
                let v = match i.op0_kind() {
                    OpKind::Register if i.op0_register().is_gpr() => host(i.op0_register()),
                    OpKind::Register => return false,
                    OpKind::Memory => { self.load(log, 1, i); 1 }
                    _ => { self.a.imm(1, i.immediate(0)); 1 }
                };
                // Storing the register that changes has no defined result on arm64.
                let v = if v == gpr(4) { self.a.mov(true, 1, v); 1 } else { v };
                if self.machine {
                    self.a.sub_i(!self.narrow, 3, gpr(4), n as u64);
                    self.check(3, n, true);
                    self.a.mem_r(false, log, v, 30, 3, false);
                    self.a.mov(true, gpr(4), 3)
                } else { self.a.str_pre(log, v, gpr(4), -(n as i32)) }
            }
            Pop => {
                let (n, log) = self.word();
                if i.stack_pointer_increment() != n as i32 || i.op0_kind() != OpKind::Register || !i.op0_register().is_gpr() { return false }
                let d = host(i.op0_register());
                if self.machine {
                    self.check(gpr(4), n, false);
                    self.a.mem_r(true, log, d, 30, gpr(4), false);
                    if d != gpr(4) { self.a.add_i(!self.narrow, gpr(4), gpr(4), n as u64) }
                } else if d == gpr(4) { self.a.mem_i(true, log, d, d, 0); } else { self.a.ldr_post(log, d, gpr(4), n as i32) }
            }
            Leave => {
                let (n, log) = self.word();
                if i.code() == sphyrna_x86::iced_x86::Code::Leavew { return false }
                if self.machine { self.check(gpr(5), n, false); self.a.mem_r(true, log, 1, 30, gpr(5), false) } else { self.a.mem_i(true, log, 1, gpr(5), 0); }
                self.a.add_i(!self.narrow, gpr(4), gpr(5), n as u64);
                self.a.mov(true, gpr(5), 1)
            }
            Cbw => { self.a.sbfx(false, 1, gpr(0), 0, 8); self.set_reg(Register::AX, 1) }
            Cwde => self.a.sbfx(false, gpr(0), gpr(0), 0, 16),
            Cdqe => self.a.sbfx(true, gpr(0), gpr(0), 0, 32),
            Cwd => { self.a.sbfx(false, 1, gpr(0), 15, 1); self.set_reg(Register::DX, 1) }
            Cdq => self.a.asr_i(false, gpr(2), gpr(0), 31),
            Cqo => self.a.asr_i(true, gpr(2), gpr(0), 63),
            Bswap if size >= 4 => { let d = host(i.op0_register()); self.a.rev(wide, d, d) }

            Add | Sub | Cmp | And | Or | Xor | Test | Adc | Sbb | Inc | Dec | Neg => return self.alu(i, m, size),
            Not => {
                if i.has_lock_prefix() && !self.alone() { return false }
                if Self::is_mem(i, 0) {
                    let p = self.place(sz, i);
                    self.load_at(sz, 1, p);
                    self.a.orn(true, 1, ZR, 1);
                    self.store_at(sz, 1, p)
                } else {
                    let s = self.reg(i.op0_register(), 1);
                    if size >= 4 { self.a.orn(wide, s, ZR, s) } else { self.a.orn(true, 1, ZR, s); self.set_reg(i.op0_register(), 1) }
                }
            }
            Shl | Sal | Shr | Sar | Rol | Ror => return self.shift(i, m, size),
            Shld | Shrd if size >= 4 && i.op_kind(2) != OpKind::Register && !self.need(FLAGS) => {
                let bits = size as u32 * 8;
                let n = i.immediate(2) as u32 & (bits - 1);
                let (p, a) = if Self::is_mem(i, 0) { let p = self.place(sz, i); self.load_at(sz, 1, p); (Some(p), 1) } else { (None, host(i.op0_register())) };
                let b = host(i.op1_register());
                let d = if p.is_some() { 3 } else { a };
                if n == 0 { self.a.mov(wide, d, a) }
                else if m == Shld { self.a.extr(wide, d, a, b, bits - n) } else { self.a.extr(wide, d, b, a, n) }
                if let Some(p) = p { self.store_at(sz, 3, p) }
            }

            Imul if i.op_count() >= 2 => {
                if size < 4 { return false }
                let (x, y) = if i.op_count() == 2 { (0, 1) } else { (1, 2) };
                let p = if Self::is_mem(i, x) { self.load(sz, 1, i); 1 } else { host(i.op_register(x)) };
                let q = match i.op_kind(y) {
                    OpKind::Memory => { self.load(sz, 2, i); 2 }
                    OpKind::Register => host(i.op_register(y)),
                    _ => { self.a.imm(2, i.immediate(y)); 2 }
                };
                let d = host(i.op0_register());
                if !self.need(FLAGS) { self.a.madd(wide, d, p, q, ZR); return true }
                if wide { self.a.smulh(3, p, q); self.a.madd(true, d, p, q, ZR); self.a.subs(true, ZR, 3, d, Asr, 63) }
                else { self.a.smull(3, p, q); self.a.mov(false, d, 3); self.a.cmp_sxtw(3, 3) }
                self.overflow(d, size);
            }
            Mul | Imul => {
                if size < 4 { return false }
                let q = if Self::is_mem(i, 0) { self.load(sz, 2, i); 2 } else { host(i.op0_register()) };
                let (ax, dx) = (gpr(0), gpr(2));
                if wide {
                    if m == Mul { self.a.umulh(3, ax, q) } else { self.a.smulh(3, ax, q) }
                    self.a.madd(true, ax, ax, q, ZR);
                    self.a.mov(true, dx, 3);
                } else {
                    if m == Mul { self.a.umull(3, ax, q) } else { self.a.smull(3, ax, q) }
                    self.a.mov(false, ax, 3);
                    self.a.lsr_i(true, dx, 3, 32);
                }
                if self.need(FLAGS) {
                    if m == Mul { self.a.ands(wide, ZR, dx, dx, Lsl, 0) } else { self.a.subs(wide, ZR, dx, ax, Asr, size as u32 * 8 - 1) }
                    self.overflow(ax, size);
                }
            }
            Div | Idiv => {
                if size < 4 { return false }
                self.save_flags(self.live_in);
                let (ax, dx) = (gpr(0), gpr(2));
                let q = if Self::is_mem(i, 0) { self.load(sz, 2, i); 2 } else { host(i.op0_register()) };
                let f = self.a.cbz(wide, q);
                self.bail(f, i.ip());
                if wide {
                    // Only if the upper half says nothing new. The rest is rare, and for the interpreter.
                    if m == Div { let f = self.a.cbnz(true, dx); self.bail(f, i.ip()) } else {
                        self.a.eor(true, 3, dx, ax, Asr, 63);
                        let f = self.a.cbnz(true, 3);
                        self.bail(f, i.ip());
                        // -2^63 / -1 is the one case left that does not fit.
                        self.a.add_i(true, 3, q, 1);
                        let f = self.a.cbz(true, 3);
                        self.bail(f, i.ip());
                    }
                    if m == Div { self.a.udiv(true, 3, ax, q) } else { self.a.sdiv(true, 3, ax, q) }
                    self.a.msub(true, dx, 3, q, ax);
                    self.a.mov(true, ax, 3);
                } else {
                    self.a.mov(false, 1, ax);
                    self.a.orr(true, 1, 1, dx, Lsl, 32);
                    if m == Div {
                        self.a.mov(false, 4, q);
                        self.a.udiv(true, 3, 1, 4);
                        self.a.lsr_i(true, 0, 3, 32);
                    } else {
                        self.a.sbfx(true, 4, q, 0, 32);
                        self.a.sdiv(true, 3, 1, 4);
                        self.a.sbfx(true, 0, 3, 0, 32);
                        self.a.eor(true, 0, 0, 3, Lsl, 0);
                    }
                    let f = self.a.cbnz(true, 0);
                    self.bail(f, i.ip());
                    self.a.msub(true, 1, 3, 4, 1);
                    self.a.mov(false, dx, 1);
                    self.a.mov(false, ax, 3);
                }
                self.set(Flags::Saved);
            }

            Popcnt => {
                if size < 4 { return false }
                let s = if Self::is_mem(i, 1) { self.load(sz, 1, i); 1 } else { host(i.op1_register()) };
                let d = host(i.op0_register());
                // To SIMD, where 32 bits clear the rest.
                self.a.fgen(wide, wide, 7, 0, s);
                self.a.v2(0, 0, 0, 5, 0, 0);
                self.a.addv_b(0, 0);
                self.a.fgen(false, false, 6, d, 0);
                if self.need(NZCV_FLAGS) { self.a.ands(false, ZR, d, d, Lsl, 0) }
                self.set(Flags::Add);
                if self.need(FP) { self.a.imm(PF, 1) }
                self.no_adjust();
            }
            Crc32 => {
                let from = Self::op_size(i, 1);
                let s = if Self::is_mem(i, 1) { self.load(log2(from), 1, i); 1 } else { self.reg(i.op1_register(), 1) };
                let d = host(i.op0_register());
                self.a.crc32c(log2(from), d, d, s)
            }
            Movbe => {
                if size < 4 { return false }
                if Self::is_mem(i, 1) { let d = host(i.op0_register()); self.load(sz, d, i); self.a.rev(wide, d, d) }
                else { self.a.rev(wide, 1, host(i.op1_register())); self.store(sz, 1, i) }
            }
            Andn => {
                let s = if Self::is_mem(i, 2) { self.load(sz, 1, i); 1 } else { host(i.op2_register()) };
                let (d, n) = (host(i.op0_register()), host(i.op1_register()));
                if self.need(FLAGS) { self.a.bics(wide, d, s, n); self.set(Flags::Add); self.parity(d); self.no_adjust() } else { self.a.bic(wide, d, s, n) }
            }
            Blsi | Blsr | Blsmsk => {
                let s = if Self::is_mem(i, 1) { self.load(sz, 1, i); 1 } else { host(i.op1_register()) };
                let d = host(i.op0_register());
                if m == Blsi { self.a.sub(wide, 2, ZR, s, Lsl, 0) } else { self.a.sub_i(wide, 2, s, 1) }
                if !self.need(FLAGS) {
                    if m == Blsmsk { self.a.eor(wide, d, s, 2, Lsl, 0) } else { self.a.and(wide, d, s, 2, Lsl, 0) }
                    return true;
                }
                // CF tells whether the source was zero.
                let carry = self.need(FC);
                if carry { self.a.subs_i(wide, ZR, s, 0); self.a.cset(3, if m == Blsi { cc::NE } else { cc::EQ }) }
                if m == Blsmsk { self.a.eor(wide, d, s, 2, Lsl, 0) } else { self.a.and(wide, d, s, 2, Lsl, 0) }
                self.a.ands(wide, ZR, d, d, Lsl, 0);
                self.set(Flags::Add);
                if carry { self.a.mrs_nzcv(NZCV); self.a.bfi(true, NZCV, 3, 29, 1); self.set(Flags::Saved) }
                self.parity(d);
                self.no_adjust();
            }
            Bzhi => {
                let s = if Self::is_mem(i, 1) { self.load(sz, 1, i); 1 } else { host(i.op1_register()) };
                let d = host(i.op0_register());
                self.clobber();
                self.a.ubfx(false, 2, host(i.op2_register()), 0, 8);
                self.a.imm(3, u64::MAX);
                self.a.shift_v(wide, Lsl, 3, 3, 2);
                self.a.bic(wide, 3, s, 3);
                self.a.subs_i(false, ZR, 2, size as u64 * 8);
                self.a.csel(wide, 0, d, s, 3, cc::CS);
                if self.need(NZCV_FLAGS) {
                    self.a.cset(3, cc::CS);
                    self.a.ands(wide, ZR, d, d, Lsl, 0);
                    self.a.mrs_nzcv(NZCV);
                    self.a.bfi(true, NZCV, 3, 29, 1);
                }
                self.set(Flags::Saved);
                self.parity(d);
                self.no_adjust();
            }
            Rorx | Shlx | Shrx | Sarx => {
                let s = if Self::is_mem(i, 1) { self.load(sz, 1, i); 1 } else { host(i.op1_register()) };
                let d = host(i.op0_register());
                match m {
                    Rorx => self.a.extr(wide, d, s, s, i.immediate(2) as u32 & (size as u32 * 8 - 1)),
                    _ => self.a.shift_v(wide, match m { Shlx => Lsl, Shrx => Lsr, _ => Asr }, d, s, host(i.op2_register())),
                }
            }
            Mulx => {
                let s = if Self::is_mem(i, 2) { self.load(sz, 1, i); 1 } else { host(i.op2_register()) };
                let (hi, lo, dx) = (host(i.op0_register()), host(i.op1_register()), gpr(2));
                if wide {
                    self.a.umulh(3, dx, s);
                    self.a.madd(true, lo, dx, s, ZR);
                    self.a.mov(true, hi, 3);
                } else {
                    self.a.umull(3, dx, s);
                    self.a.mov(false, lo, 3);
                    self.a.lsr_i(true, hi, 3, 32);
                }
            }
            Tzcnt | Lzcnt if sphyrna_x86::level() > 2 => {
                if size < 4 { return false }
                let s = if Self::is_mem(i, 1) { self.load(sz, 1, i); 1 } else { host(i.op1_register()) };
                let d = host(i.op0_register());
                let (c, z) = (self.need(FC), self.need(FZ));
                // CF: nothing was set.
                if c { self.a.subs_i(wide, ZR, s, 1) }
                if c && z { self.a.cset(3, cc::CC) }
                if m == Tzcnt { self.a.rbit(wide, d, s); self.a.clz(wide, d, d) } else { self.a.clz(wide, d, s) }
                self.set(Flags::Sub);
                if z {
                    self.a.ands(wide, ZR, d, d, Lsl, 0);
                    self.set(Flags::Add);
                    if c { self.a.mrs_nzcv(NZCV); self.a.bfi(true, NZCV, 3, 29, 1); self.set(Flags::Saved) }
                }
            }
            Bsf | Tzcnt | Bsr | Lzcnt => {
                if size < 4 { return false }
                let s = if Self::is_mem(i, 1) { self.load(sz, 1, i); 1 } else { host(i.op1_register()) };
                let d = host(i.op0_register());
                self.a.ands(wide, ZR, s, s, Lsl, 0);
                if matches!(m, Bsf | Tzcnt) { self.a.rbit(wide, 3, s); self.a.clz(wide, 3, 3) }
                else { self.a.clz(wide, 3, s); self.a.logic_i(wide, 2, 3, 3, size as u64 * 8 - 1); }
                // The destination stays if there is no bit.
                self.a.csel(wide, 0, d, 3, d, cc::NE);
                self.set(Flags::Add);
            }
            Bt | Bts | Btr | Btc => {
                if size < 4 || i.has_lock_prefix() && !self.alone() || Self::is_mem(i, 0) && i.op1_kind() == OpKind::Register { return false }
                let bits = size as u32 * 8;
                let p = Self::is_mem(i, 0).then(|| self.place(sz, i));
                let s = if let Some(p) = p { self.load_at(sz, 1, p); 1 } else { host(i.op0_register()) };
                if self.need(FZ | FS | FO) { self.save_flags(FLAGS) }
                let fixed = (i.op1_kind() != OpKind::Register).then(|| i.immediate(1) as u32 & (bits - 1));
                match fixed { Some(n) => self.a.lsr_i(wide, 3, s, n), None => self.a.shift_v(wide, Lsr, 3, s, host(i.op1_register())) }
                if m != Bt {
                    match fixed {
                        Some(n) => self.a.imm(2, 1 << n),
                        None => { self.a.imm(4, 1); self.a.shift_v(wide, Lsl, 2, 4, host(i.op1_register())) }
                    }
                    let d = if p.is_some() { 1 } else { s };
                    match m { Bts => self.a.orr(wide, d, s, 2, Lsl, 0), Btc => self.a.eor(wide, d, s, 2, Lsl, 0), _ => { self.a.orn(true, 2, ZR, 2); self.a.and(wide, d, s, 2, Lsl, 0) } }
                    if let Some(p) = p { self.store_at(sz, 1, p) }
                }
                if self.need(NZCV_FLAGS) {
                    if self.need(FZ | FS | FO) { self.a.bfi(true, NZCV, 3, 29, 1) } else { self.a.ubfiz(true, NZCV, 3, 29, 1) }
                    self.set(Flags::Saved);
                }
            }

            Xchg => {
                let b = i.op1_register();
                if Self::is_mem(i, 0) {
                    if size < 4 && high(b) { return false }
                    if self.alone() {
                        let p = self.place(sz, i);
                        self.load_at(sz, 1, p);
                        self.store_at(sz, host(b), p);
                        self.set_reg(b, 1);
                        return true;
                    }
                    let a = self.full(size as u32, i, true);
                    self.atomic_next(i.ip(), sz, a); self.a.atomic(8, sz, host(b), 1, a);
                    self.set_reg(b, 1)
                } else {
                    let a = i.op0_register();
                    let (x, y) = (self.reg(a, 1), self.reg(b, 2));
                    self.a.mov(true, 3, x);
                    self.a.mov(true, 2, y);
                    self.set_reg(a, 2);
                    self.set_reg(b, 3)
                }
            }
            Xadd => {
                if !Self::is_mem(i, 0) || size < 4 || !i.has_lock_prefix() { return false }
                let b = host(i.op1_register());
                if self.alone() {
                    let p = self.place(sz, i);
                    self.load_at(sz, 1, p);
                    self.a.add(wide, 3, 1, b, Lsl, 0);
                    self.store_at(sz, 3, p)
                } else {
                    let a = self.full(size as u32, i, true);
                    self.atomic_next(i.ip(), sz, a); self.a.atomic(0, sz, b, 1, a)
                }
                if self.need(FA) { self.a.eor(true, AF, 1, b, Lsl, 0) }
                if self.need(FLAGS) { self.a.adds(wide, 3, 1, b, Lsl, 0); self.set(Flags::Add); self.parity(3) }
                if self.need(FA) { self.a.eor(true, AF, AF, 3, Lsl, 0) }
                self.a.mov(wide, b, 1)
            }
            Cmpxchg => {
                if !Self::is_mem(i, 0) || size < 4 { return false }
                let b = host(i.op1_register());
                if self.alone() {
                    let p = self.place(sz, i);
                    self.load_at(sz, 1, p);
                    self.a.subs(wide, 3, gpr(0), 1, Lsl, 0);
                    self.a.csel(wide, 0, 2, b, 1, cc::EQ);
                    self.store_at(sz, 2, p)
                } else {
                    let a = self.full(size as u32, i, true);
                    self.a.mov(wide, 1, gpr(0));
                    self.atomic_next(i.ip(), sz, a); self.a.casal(sz, 1, b, a);
                    self.a.subs(wide, 3, gpr(0), 1, Lsl, 0)
                }
                if self.need(FA) { self.a.eor(true, AF, gpr(0), 1, Lsl, 0) }
                if self.need(FA) { self.a.eor(true, AF, AF, 3, Lsl, 0) }
                self.parity(3);
                // The upper half of RAX stays if the values were equal.
                self.a.csel(true, 0, gpr(0), gpr(0), 1, cc::EQ);
                self.set(Flags::Sub);
            }
            Clc | Stc | Cmc => {
                self.save_flags(FLAGS);
                match m {
                    Clc => { self.a.logic_i(true, 0, NZCV, NZCV, !BIT_C); }
                    Stc => { self.a.logic_i(true, 1, NZCV, NZCV, BIT_C); }
                    _ => { self.a.logic_i(true, 2, NZCV, NZCV, BIT_C); }
                }
                self.set(Flags::Saved);
            }
            _ if i.condition_code() != ConditionCode::None && !(i.op0_kind() == OpKind::Register && i.op0_register().is_st()) => {
                if i.op_count() == 1 {
                    // SETcc
                    let c = self.cond(i.condition_code());
                    self.a.cset(1, c);
                    if Self::is_mem(i, 0) { self.store(0, 1, i) } else { self.set_reg(i.op0_register(), 1) }
                } else {
                    let s = if Self::is_mem(i, 1) { self.load(sz, 1, i); 1 } else { host(i.op1_register()) };
                    let c = self.cond(i.condition_code());
                    let d = host(i.op0_register());
                    if size >= 4 { self.a.csel(wide, 0, d, s, d, c) } else { self.a.csel(true, 0, 1, s, d, c); self.set_reg(i.op0_register(), 1) }
                }
            }
            _ => return false,
        }
        true
    }

    /// CF = OF = the host's NE. The other flags are undefined; set as the interpreter does.
    fn overflow(&mut self, r: R, size: usize) {
        if self.need(NZCV_FLAGS) {
            self.a.cset(NZCV, cc::NE);
            self.a.orr(true, NZCV, NZCV, NZCV, Lsl, 1);
            self.a.lsl_i(true, NZCV, NZCV, 28);
            if self.need(FS | FZ) {
                self.a.ands(size == 8, ZR, r, r, Lsl, 0);
                self.a.mrs_nzcv(4);
                self.a.orr(true, NZCV, NZCV, 4, Lsl, 0);
            }
        }
        self.set(Flags::Saved);
        self.parity(r);
        self.no_adjust();
    }

    fn alu(&mut self, i: &Instruction, m: Mnemonic, size: usize) -> bool {
        use Mnemonic::*;
        #[allow(unused_imports)]
        use Sh::{Asr, Lsl, Lsr};
        let (wide, sz) = (size == 8, log2(size));
        let writes = !matches!(m, Cmp | Test);
        let keeps_c = matches!(m, Inc | Dec);
        let want = self.live_out & if keeps_c { FLAGS & !FC } else { FLAGS };
        let to_mem = Self::is_mem(i, 0);
        let same = i.op_count() == 2 && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op0_register() == i.op1_register();

        // Zeroing a register.
        if same && size >= 4 && matches!(m, Xor | Sub) {
            self.a.movz(host(i.op0_register()), 0, 0);
            if want != 0 {
                if want & NZCV_FLAGS != 0 { self.a.imm(NZCV, sphyrna_x86::Z) }
                if want & FP != 0 { self.a.imm(PF, 0) }
                self.no_adjust();
            }
            self.set(Flags::Saved);
            return true;
        }
        if matches!(m, Adc | Sbb) && size < 4 { return false }
        // With one processor every instruction is atomic, as interrupts come between them.
        if i.has_lock_prefix() && !self.alone() { return self.locked(i, m, size, want) }
        if keeps_c && self.need(FC) { self.save_flags(FC) }

        // The immediate, as large as the operation.
        let imm = if keeps_c { Some(1) } else if m == Neg { None } else {
            match i.op1_kind() { OpKind::Register | OpKind::Memory => None, _ => Some(i.immediate(1) & mask(size)) }
        };
        let place = to_mem.then(|| self.place_for(sz, i, writes));
        let a = if let Some(p) = place { self.load_at(sz, 1, p); 1 } else { self.reg(i.op0_register(), 1) };
        // Is the operand known to have nothing above its size?
        let mut b = ZR;
        if imm.is_none() && m != Neg {
            b = if Self::is_mem(i, 1) { self.load(sz, 2, i); 2 } else { self.reg(i.op1_register(), 2) };
        }
        let (a, b) = if m == Neg { (ZR, a) } else { (a, b) };
        let is_sub = matches!(m, Sub | Cmp | Dec | Neg | Sbb);
        let is_logic = matches!(m, And | Or | Xor | Test);

        // The carry must be in the host's flags, the right way up.
        if matches!(m, Adc | Sbb) {
            let ready = matches!((self.flags, m), (Flags::Add, Adc) | (Flags::Sub, Sbb));
            if !ready {
                self.save_flags(FLAGS);
                if m == Sbb { self.a.logic_i(true, 2, 4, NZCV, BIT_C); self.a.msr_nzcv(4) } else { self.a.msr_nzcv(NZCV) }
            }
        }
        if want & FA != 0 && !is_logic {
            if let Some(v) = imm { self.a.imm(AF, v); self.a.eor(true, AF, AF, a, Lsl, 0) } else { self.a.eor(true, AF, a, b, Lsl, 0) }
        }
        let reg_dst = writes && !to_mem && size >= 4;
        let d = if reg_dst { host(i.op0_register()) } else { 3 };
        let flags = want & NZCV_FLAGS != 0;
        let result = writes || want & (FP | FA) != 0;
        if !flags && !result && !matches!(m, Adc | Sbb) { return true }

        if size >= 4 {
            let z = if result { d } else { ZR };
            match m {
                Adc | Sbb => {
                    let b = if let Some(v) = imm { self.a.imm(2, v); 2 } else { b };
                    if m == Adc { self.a.adc(wide, flags, d, a, b) } else { self.a.sbc(wide, flags, d, a, b) }
                }
                _ if is_logic => {
                    let op = match m { Or => 1, Xor => 2, _ if flags => 3, _ => 0 };
                    let done = imm.is_some_and(|v| self.a.logic_i(wide, op, if op == 3 { z } else { d }, a, v));
                    if !done {
                        let b = if let Some(v) = imm { self.a.imm(2, v); 2 } else { b };
                        match op { 0 => self.a.and(wide, d, a, b, Lsl, 0), 1 => self.a.orr(wide, d, a, b, Lsl, 0),
                            2 => self.a.eor(wide, d, a, b, Lsl, 0), _ => self.a.ands(wide, z, a, b, Lsl, 0) }
                    }
                    if flags && op != 3 { self.a.ands(wide, ZR, d, d, Lsl, 0) }
                }
                _ => match imm {
                    Some(v) => {
                        // Adding -n carries exactly when subtracting n does not borrow, so CF stays right.
                        let neg = v.wrapping_neg() & mask(size);
                        let (v, sub, ok) = if fits12(v) { (v, is_sub, true) } else { (neg, !is_sub, fits12(neg)) };
                        if ok {
                            match (sub, flags) { (true, true) => self.a.subs_i(wide, z, a, v), (true, false) => self.a.sub_i(wide, d, a, v),
                                (false, true) => self.a.adds_i(wide, z, a, v), (false, false) => self.a.add_i(wide, d, a, v) }
                        } else {
                            self.a.imm(2, imm.unwrap());
                            self.add_or_sub(wide, is_sub, flags, if flags { z } else { d }, a, 2, 0)
                        }
                    }
                    None => self.add_or_sub(wide, is_sub, flags, if flags { z } else { d }, a, b, 0),
                },
            }
        } else {
            let sh = 32 - size as u32 * 8;
            if !flags {
                let b = if let Some(v) = imm { self.a.imm(2, v); 2 } else { b };
                match m { And | Test => self.a.and(false, 3, a, b, Lsl, 0), Or => self.a.orr(false, 3, a, b, Lsl, 0), Xor => self.a.eor(false, 3, a, b, Lsl, 0),
                    _ => self.add_or_sub(false, is_sub, false, 3, a, b, 0) }
            } else if is_logic {
                // Without SF one instruction can do it.
                let one = matches!(m, And | Test) && want & FS == 0 && match imm { Some(v) => v != 0, None => same };
                if !(one && self.a.logic_i(false, 3, 3, a, imm.unwrap_or(mask(size)))) {
                    let b = if let Some(v) = imm { self.a.imm(2, v); 2 } else { b };
                    match m { Or => self.a.orr(false, 3, a, b, Lsl, 0), Xor => self.a.eor(false, 3, a, b, Lsl, 0), _ => self.a.and(false, 3, a, b, Lsl, 0) }
                    self.a.lsl_i(false, 4, 3, sh);
                    self.a.ands(false, ZR, 4, 4, Lsl, 0);
                }
            } else if m == Cmp && want & (FS | FO) == 0 {
                // An unsigned comparison of the values extended with zeros.
                let a = if to_mem { a } else { self.a.ubfx(false, 1, a, 0, size as u32 * 8); 1 };
                match imm {
                    Some(v) if fits12(v) => self.a.subs_i(false, 3, a, v),
                    Some(v) => { self.a.imm(2, v); self.a.subs(false, 3, a, 2, Lsl, 0) }
                    None => {
                        let b = if Self::is_mem(i, 1) { b } else { self.a.ubfx(false, 2, b, 0, size as u32 * 8); 2 };
                        self.a.subs(false, 3, a, b, Lsl, 0)
                    }
                }
            } else {
                // At the top of a word, carry and overflow come out right.
                let a = if a == ZR { ZR } else { self.a.lsl_i(false, 3, a, sh); 3 };
                match imm {
                    Some(v) => { self.a.imm(2, v << sh & 0xffff_ffff); self.add_or_sub(false, is_sub, true, 3, a, 2, 0) }
                    None => self.add_or_sub(false, is_sub, true, 3, a, b, sh),
                }
                if result { self.a.lsr_i(false, 3, 3, sh) }
            }
        }
        if want & FA != 0 { if is_logic { self.a.imm(AF, 0) } else { self.a.eor(true, AF, AF, d, Lsl, 0) } }
        if want & FP != 0 { self.a.mov(false, PF, d) }
        if flags || !self.need(NZCV_FLAGS) { self.set(if is_sub { Flags::Sub } else { Flags::Add }) }
        if keeps_c && self.need(FC) && flags {
            // The old carry is in NZCV, the rest in the host's flags.
            self.a.ubfx(true, NZCV, NZCV, 29, 1);
            self.a.mrs_nzcv(4);
            self.a.bfi(true, 4, NZCV, 29, 1);
            self.a.mov(true, NZCV, 4);
            self.set(Flags::Saved);
        } else if keeps_c && self.need(FC) { self.set(Flags::Saved) }
        if writes {
            if let Some(p) = place { self.store_at(sz, d, p) } else if size < 4 { self.set_reg(i.op0_register(), 3) }
        }
        true
    }

    fn add_or_sub(&mut self, wide: bool, sub: bool, flags: bool, d: R, a: R, b: R, k: u32) {
        match (sub, flags) { (true, true) => self.a.subs(wide, d, a, b, Lsl, k), (true, false) => self.a.sub(wide, d, a, b, Lsl, k),
            (false, true) => self.a.adds(wide, d, a, b, Lsl, k), (false, false) => self.a.add(wide, d, a, b, Lsl, k) }
    }

    fn locked(&mut self, i: &Instruction, m: Mnemonic, size: usize, want: u32) -> bool {
        use Mnemonic::*;
        #[allow(unused_imports)]
        use Sh::{Asr, Lsl, Lsr};
        let (wide, sz) = (size == 8, log2(size));
        if size < 4 || matches!(m, Neg | Adc | Sbb) { return false }
        let keeps_c = matches!(m, Inc | Dec);
        if keeps_c && self.need(FC) { return false }
        let b = if keeps_c { self.a.imm(2, 1); 2 } else if i.op1_kind() == OpKind::Register { host(i.op1_register()) } else { self.a.imm(2, i.immediate(1)); 2 };
        let a = self.full(size as u32, i, true);
        let op = match m {
            Add | Inc => { self.atomic_next(i.ip(), sz, a); self.a.atomic(0, sz, b, 1, a); 0 }
            Sub | Dec => { self.a.sub(true, 4, ZR, b, Lsl, 0); self.atomic_next(i.ip(), sz, a); self.a.atomic(0, sz, 4, 1, a); 1 }
            And => { self.a.orn(true, 4, ZR, b); self.atomic_next(i.ip(), sz, a); self.a.atomic(1, sz, 4, 1, a); 2 }
            Or => { self.atomic_next(i.ip(), sz, a); self.a.atomic(3, sz, b, 1, a); 3 }
            Xor => { self.atomic_next(i.ip(), sz, a); self.a.atomic(2, sz, b, 1, a); 4 }
            _ => return false,
        };
        if want == 0 { return true }
        if want & FA != 0 { self.a.eor(true, AF, 1, b, Lsl, 0) }
        match op {
            0 | 1 => { self.add_or_sub(wide, op == 1, true, 3, 1, b, 0); self.set(if op == 1 { Flags::Sub } else { Flags::Add }) }
            _ => {
                match op { 2 => self.a.and(wide, 3, 1, b, Lsl, 0), 3 => self.a.orr(wide, 3, 1, b, Lsl, 0), _ => self.a.eor(wide, 3, 1, b, Lsl, 0) }
                self.test_result(3, size)
            }
        }
        if want & FA != 0 { if op < 2 { self.a.eor(true, AF, AF, 3, Lsl, 0) } else { self.a.imm(AF, 0) } }
        self.parity(3);
        true
    }

    fn shift(&mut self, i: &Instruction, m: Mnemonic, size: usize) -> bool {
        use Mnemonic::*;
        #[allow(unused_imports)]
        use Sh::{Asr, Lsl, Lsr};
        if i.has_lock_prefix() { return false }
        let (wide, sz, bits) = (size == 8, log2(size), size as u32 * 8);
        let count = (i.op1_kind() != OpKind::Register).then(|| i.immediate(1) as u32 & if wide { 63 } else { 31 });
        let want = self.live_out;
        let rotate = matches!(m, Rol | Ror);
        let touched = if rotate { FC | FO } else { FLAGS };
        if count == Some(0) {
            if size == 4 && !Self::is_mem(i, 0) { let d = host(i.op0_register()); self.a.mov(false, d, d) }
            return true;
        }
        if count.is_some_and(|n| n >= bits) && want & touched != 0 { return false }
        if want & touched != 0 && (rotate && (count.is_none() || size < 4) || size < 4 && count.is_none()) { return false }

        let place = Self::is_mem(i, 0).then(|| self.place(sz, i));
        let s = if let Some(p) = place { self.load_at(sz, 1, p); 1 } else { self.reg(i.op0_register(), 1) };
        // A small value is first made as wide as a word, in the way the shift needs.
        let s = if size >= 4 || m == Shl || m == Sal { s } else {
            if rotate {
                self.a.ubfx(false, 1, s, 0, bits);
                if size == 1 { self.a.orr(false, 1, 1, 1, Lsl, 8) }
                self.a.orr(false, 1, 1, 1, Lsl, 16);
            } else { self.extend(1, s, size, m == Sar) }
            1
        };
        let d = if place.is_none() && size >= 4 { host(i.op0_register()) } else { 3 };
        let sh = match m { Shr => Lsr, Sar => Asr, Rol | Ror => Sh::Ror, _ => Lsl };

        if want & touched == 0 {
            match count {
                Some(n) => match sh {
                    // Small values can be shifted further than they are wide.
                    Lsl => self.a.lsl_i(wide, d, s, n),
                    Lsr => self.a.lsr_i(wide, d, s, n),
                    Asr => self.a.asr_i(wide, d, s, n),
                    Sh::Ror => { let n = if m == Rol { (bits - n % bits) % bits } else { n % bits }; self.a.extr(wide, d, s, s, n) }
                },
                None if m == Rol => { self.a.sub(false, 4, ZR, gpr(1), Lsl, 0); self.a.shift_v(wide, Sh::Ror, d, s, 4) }
                None => self.a.shift_v(wide, sh, d, s, gpr(1)),
            }
            if let Some(p) = place { self.store_at(sz, d, p) } else if size < 4 { self.set_reg(i.op0_register(), 3) }
            return true;
        }

        if let (Some(n), true) = (count, rotate) {
            self.save_flags(self.live_in | self.live_out);
            self.a.extr(wide, d, s, s, if m == Rol { (bits - n) % bits } else { n });
            let top = bits - 1;
            if m == Rol { self.a.mov(wide, 2, d) } else { self.a.lsr_i(wide, 2, d, top) }
            self.a.bfi(true, NZCV, 2, 29, 1);
            if want & FO != 0 {
                if m == Rol { self.a.eor(wide, 4, d, d, Lsr, top) } else { self.a.eor(wide, 4, d, d, Lsl, 1); self.a.lsr_i(wide, 4, 4, top) }
                self.a.bfi(true, NZCV, 4, 28, 1);
            }
            self.set(Flags::Saved);
            if let Some(p) = place { self.store_at(sz, d, p) }
            return true;
        }

        // Only SF and ZF, by a known count: from the result.
        if let (Some(n), true) = (count, want & (FC | FO) == 0) {
            match sh { Lsl => self.a.lsl_i(wide, d, s, n), Lsr => self.a.lsr_i(wide, d, s, n), _ => self.a.asr_i(wide, d, s, n) }
            // Even if only PF is wanted, the flags are not those of an earlier comparison any more.
            if want & (FS | FZ) != 0 { self.test_result(d, size) } else { self.set(Flags::Saved) }
            self.parity(d);
            self.no_adjust();
            if let Some(p) = place { self.store_at(sz, d, p) } else if size < 4 { self.set_reg(i.op0_register(), 3) }
            return true;
        }

        // All flags. x2: the count, then the carry. x4: the old value.
        self.save_flags(self.live_in | self.live_out);
        self.set(Flags::Saved);
        self.a.mov(true, 4, s);
        let skip = if let Some(n) = count {
            match sh { Lsl => self.a.ubfx(wide, 2, 4, bits - n, 1), _ => self.a.ubfx(true, 2, 4, n - 1, 1) }
            match sh { Lsl => self.a.lsl_i(wide, d, 4, n), Lsr => self.a.lsr_i(wide, d, 4, n), _ => self.a.asr_i(wide, d, 4, n) }
            None
        } else {
            self.a.logic_i(false, 0, 2, gpr(1), bits as u64 - 1);
            if d == 3 { self.a.mov(wide, 3, 4) } else if !wide { self.a.mov(false, d, d) }
            let f = self.a.cbz(false, 2);
            self.a.shift_v(wide, sh, d, 4, 2);
            if sh == Lsl { self.a.sub(false, 2, ZR, 2, Lsl, 0) } else { self.a.sub_i(false, 2, 2, 1) }
            self.a.shift_v(wide, if sh == Lsl { Lsr } else { sh }, 2, 4, 2);
            Some(f)
        };
        // SF and ZF, then the carry, then OF.
        if size >= 4 { self.a.ands(wide, ZR, d, d, Lsl, 0) } else { self.a.lsl_i(false, NZCV, d, 32 - bits); self.a.ands(false, ZR, NZCV, NZCV, Lsl, 0) }
        self.a.mrs_nzcv(NZCV);
        self.a.bfi(true, NZCV, 2, 29, 1);
        if want & FO != 0 && sh != Asr {
            // Left: the top bit against the carry. Right: the old top bit.
            if sh == Lsl { self.a.eor(true, 4, 2, d, Lsr, bits - 1) } else { self.a.lsr_i(true, 4, 4, bits - 1) }
            self.a.bfi(true, NZCV, 4, 28, 1);
        }
        self.parity(d);
        self.no_adjust();
        if let Some(f) = skip { self.a.fix(f) }
        if let Some(p) = place { self.store_at(sz, d, p) } else if size < 4 { self.set_reg(i.op0_register(), 3) }
        true
    }
}
