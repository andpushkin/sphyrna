/-
What the functions in crates/sphyrna-kvm/src/numbers.rs do, for all arguments that they are called with.
-/
module
prelude
public import Trusted.MirSemantics
public import Words

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics Words

/-- `count` elements of `n` bits, which are all `x`. -/
def repeated (n x : Nat) : Nat → Nat
  | 0 => 0
  | count + 1 => repeated n x count + x * 2 ^ (n * count)

/-- `b`, `tbz` and `cbz` of 32 and of 64 bits, and `b.cond`, by the first byte. -/
def direct (i : Nat) : Bool := [0x14, 0x15, 0x16, 0x17, 0x34, 0x35, 0x36, 0x37, 0xb4, 0xb5, 0xb6, 0xb7, 0x54].contains (i / 2 ^ 24)

/-- `b`, `bl`, `svc` and its like, and `br` and its like; and 0, which is no instruction. -/
def last (i : Nat) : Bool := [0x14, 0x15, 0x16, 0x17, 0x94, 0x95, 0x96, 0x97, 0xd4, 0xd6, 0xd7].contains (i / 2 ^ 24) || i == 0

/-- `b.cond`, `svc` and its like, and what is for the system; `adc`, `ccmp`, `csel` and their like; `fccmp` and `fcsel`. -/
def flags (i : Nat) : Bool :=
  [0x54, 0xd4, 0xd5].contains (i / 2 ^ 24) || i / 2 ^ 24 % 32 == 26 && [0, 2, 4].contains (i / 2 ^ 21 % 8) ||
    i / 2 ^ 24 == 0x1e && i / 2 ^ 21 % 2 == 1 && i / 2 ^ 10 % 2 == 1

def specs : Specs :=
  { safety := fun _ _ => True
    property := fun p =>
      (∀ at', at' < 2 ^ 20 → Gives p 0 [u64 at'] (u64 (0x6030000000100000 + at' / 4))) ∧
      (∀ f, f < 2 ^ 32 → Gives p 1 [u32 f] (u32 (0x1f00 + 2 ^ 14 * (f / 2 ^ 22 % 2) + 2 ^ 13 * (f / 2 ^ 23 % 2)))) ∧
      (∀ va level, va < 2 ^ 64 → 0 < level → level ≤ 4 → Gives p 2 [u64 va, u32 level] (usize (va / 2 ^ (12 + 9 * (level - 1)) % 512))) ∧
      (∀ at', at' < 2 ^ 64 → Gives p 3 [u64 at'] (usize (at' / 4 % 2 ^ 19))) ∧
      (∀ va, va < 2 ^ 64 → Gives p 4 [u64 va] (usize (va / 4096 % 16384))) ∧
      (∀ b, b < 2 ^ 8 → Gives p 5 [u8 b] (u128 (repeated 8 b 16))) ∧
      (∀ b, b < 2 ^ 16 → Gives p 6 [u16 b] (u128 (repeated 16 b 8))) ∧
      (∀ b, b < 2 ^ 32 → Gives p 7 [u32 b] (u128 (repeated 32 b 4))) ∧
      (∀ b, b < 2 ^ 64 → Gives p 8 [u64 b] (u128 (repeated 64 b 2))) ∧
      (∀ i, i < 2 ^ 32 → Gives p 9 [u32 i] (bool (decide (i / 2 ^ 26 % 8 = 5)))) ∧
      (∀ i, i < 2 ^ 32 → Gives p 10 [u32 i] (bool (direct i))) ∧
      (∀ i, i < 2 ^ 32 → Gives p 11 [u32 i] (bool (last i))) ∧
      (∀ i, i < 2 ^ 32 → Gives p 12 [u32 i] (bool (flags i))) }

end Spec

end
