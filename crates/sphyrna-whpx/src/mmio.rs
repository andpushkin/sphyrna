//! What KVM does by itself and WHPX leaves to us: to see what an instruction wanted from a device, and who gets an interrupt. Nothing here is Windows'.
use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register as Name};
use sphyrna_machine::pc::Message;

/// A register for numbers, as instructions call it: 0 is rax, 1 rcx, 2 rdx, 3 rbx, 4 rsp and so on. `high`: bits 8 to 15 of it, as in ah.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Register { pub number: u8, pub high: bool }
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum What {
    /// `width`: how many bytes of the register are written.
    Read { to: Register, width: u8, signed: bool },
    Write(Register),
    WriteNumber(u64),
}
/// How long the instruction is, and how many bytes it moves.
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Access { pub length: u8, pub size: u8, pub what: What }

/// What this instruction does with memory, if it is one of those that drivers use: some form of `mov`.
pub fn take_apart(b: &[u8], bits: u32) -> Option<Access> {
    let i = Decoder::new(bits, b, DecoderOptions::NONE).decode();
    if i.is_invalid() || i.op_count() != 2 { return None }
    let register = |n: Name| n.is_gpr().then(|| Register { number: n.full_register().number() as u8, high: matches!(n, Name::AH | Name::CH | Name::DH | Name::BH) });
    let size = i.memory_size().size() as u8;
    let what = match (i.mnemonic(), i.op0_kind(), i.op1_kind()) {
        (Mnemonic::Mov, OpKind::Memory, OpKind::Register) => What::Write(register(i.op1_register())?),
        (Mnemonic::Mov, OpKind::Memory, _) => What::WriteNumber(i.immediate(1) & u64::MAX >> (64 - 8 * size as u32)),
        (m @ (Mnemonic::Mov | Mnemonic::Movzx | Mnemonic::Movsx | Mnemonic::Movsxd), OpKind::Register, OpKind::Memory) =>
            What::Read { to: register(i.op0_register())?, width: i.op0_register().size() as u8, signed: matches!(m, Mnemonic::Movsx | Mnemonic::Movsxd) },
        _ => return None,
    };
    Some(Access { length: i.len() as u8, size, what })
}
/// What is in a register that held `old` after `width` bytes were written to it. 4 bytes clear the upper half, fewer leave the rest as it was.
pub fn put(old: u64, to: Register, width: u8, v: u64) -> u64 {
    match width {
        8 => v,
        4 => v as u32 as u64,
        2 => old & !0xffff | v & 0xffff,
        _ if to.high => old & !0xff00 | (v & 0xff) << 8,
        _ => old & !0xff | v & 0xff,
    }
}

/// An interrupt as WHPX wants it: how it is delivered, and to whom. It is always an edge.
#[derive(Debug, PartialEq)]
pub struct Control { pub kind: u32, pub logical: bool, pub to: u32, pub vector: u32 }
pub fn control(m: Message) -> Control { Control { kind: m.0 as u32 >> 8 & 7, logical: m.0 >> 11 & 1 != 0, to: (m.0 >> 56) as u32, vector: m.0 as u32 & 0xff } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_of_mov() {
        let r = |number| Register { number, high: false };
        for (b, bits, a) in [
            (&[0x89, 0x07][..], 64, Access { length: 2, size: 4, what: What::Write(r(0)) }),                                       // mov [rdi], eax
            (&[0x45, 0x8b, 0x4e, 0x60], 64, Access { length: 4, size: 4, what: What::Read { to: r(9), width: 4, signed: false } }), // mov r9d, [r14 + 0x60]
            (&[0x88, 0x27], 64, Access { length: 2, size: 1, what: What::Write(Register { number: 0, high: true }) }),             // mov [rdi], ah
            (&[0x40, 0x88, 0x37], 64, Access { length: 3, size: 1, what: What::Write(r(6)) }),                                     // mov [rdi], sil
            (&[0xc7, 0x47, 0x50, 1, 0, 0, 0], 64, Access { length: 7, size: 4, what: What::WriteNumber(1) }),                      // mov dword [rdi + 0x50], 1
            (&[0xc7, 0x07, 0xff, 0xff, 0xff, 0xff], 64, Access { length: 6, size: 4, what: What::WriteNumber(0xffff_ffff) }),      // mov dword [rdi], -1
            (&[0x0f, 0xb6, 0x07], 64, Access { length: 3, size: 1, what: What::Read { to: r(0), width: 4, signed: false } }),      // movzx eax, byte [rdi]
            (&[0x48, 0x0f, 0xbe, 0x07], 64, Access { length: 4, size: 1, what: What::Read { to: r(0), width: 8, signed: true } }), // movsx rax, byte [rdi]
            (&[0x48, 0x63, 0x07], 64, Access { length: 3, size: 4, what: What::Read { to: r(0), width: 8, signed: true } }),       // movsxd rax, [rdi]
            (&[0x66, 0xa3, 0, 0x90], 16, Access { length: 4, size: 4, what: What::Write(r(0)) }),                                  // mov [0x9000], eax
        ] { assert_eq!(take_apart(b, bits), Some(a), "{b:x?}") }
        // rep movsb, add, mov ds, mov between registers, cut off, nothing.
        for b in [&[0xf3, 0xa4][..], &[0x01, 0x07], &[0x8e, 0x1f], &[0x89, 0xc8], &[0x89], &[]] { assert_eq!(take_apart(b, 64), None, "{b:x?}") }
    }
    #[test]
    fn registers() {
        let r = |high| Register { number: 0, high };
        assert_eq!([put(!0, r(false), 4, 5), put(!0, r(false), 2, 5), put(!0, r(false), 1, 5), put(!0, r(true), 1, 5), put(!0, r(false), 8, 5)], [5, !0xffff | 5, !0xff | 5, !0xff00 | 0x500, 5]);
    }
    #[test]
    fn interrupts() {
        assert_eq!(control(Message(0x0300_0000_0000_0041)), Control { kind: 0, logical: false, to: 3, vector: 0x41 });
        assert_eq!(control(Message(0xff00_0000_0000_0931)), Control { kind: 1, logical: true, to: 0xff, vector: 0x31 });
    }
}
