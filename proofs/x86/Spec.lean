/-
What the functions in crates/sphyrna-x86/src/numbers.rs do, for all arguments that they are called with.
-/
module
prelude
public import Trusted.MirSemantics
public import Words

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics Words

/-- What a segment descriptor says about the size of the segment, in bytes or in pages. -/
def limit (d : Nat) : Nat := d % 2 ^ 16 + 2 ^ 16 * (d / 2 ^ 48 % 16)

def specs : Specs :=
  { safety := fun _ _ => True
    property := fun p =>
      (∀ size, size ≤ 8 → Gives p 0 [usize size] (u64 (2 ^ (8 * size) - 1))) ∧
      (∀ v size, v < 2 ^ 64 → 0 < size → size ≤ 8 → Gives p 1 [u64 v, usize size] (i64 (signed 64 (8 * size) v))) ∧
      (∀ v size k s, v < 2 ^ 128 → 0 < size → size ≤ 8 → size * k < 16 →
        let x := v / 2 ^ (8 * size * k)
        Gives p 2 [u128 v, u32 size, u32 k, bool s] (i64 (if s then signed 64 (8 * size) (x % 2 ^ 64) else x % 2 ^ (8 * size)))) ∧
      (∀ x, x < 2 ^ 8 → Gives p 3 [u8 x] (u8 (if x < 128 then 2 * x else 2 * x ^^^ 0x11b))) ∧
      (∀ a, a < 2 ^ 64 → Gives p 4 [u64 a] (usize (a / 4096 % 2 ^ 12))) ∧
      (∀ a, a < 2 ^ 64 → Gives p 5 [u64 a] (usize ((a ^^^ a / 4096) % 2 ^ 13))) ∧
      (∀ a, a < 2 ^ 64 → Gives p 6 [u64 a] (bool (decide (a < 2 ^ 47 ∨ 2 ^ 64 - 2 ^ 47 ≤ a)))) ∧
      (∀ d, d < 2 ^ 64 → Gives p 7 [u64 d] (u64 (d / 2 ^ 16 % 2 ^ 24 + 2 ^ 24 * (d / 2 ^ 56)))) ∧
      (∀ d, d < 2 ^ 64 → Gives p 8 [u64 d] (u32 (if d / 2 ^ 55 % 2 = 1 then 4096 * limit d + 4095 else limit d))) }

end Spec

end
