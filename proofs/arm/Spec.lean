/-
What the functions in crates/sphyrna-arm/src/numbers.rs do, for all arguments that the manual of the processor allows.
-/
module
prelude
public import Trusted.MirSemantics
public import Words

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics Words

/-- The conditions of `b.cond`: EQ, CS, MI, VS, HI, GE, GT and AL. The other half of them is the opposite, but for the last. -/
def holds (c : Nat) (n z cc v : Bool) : Bool :=
  let first := match c / 2 with
    | 0 => z
    | 1 => cc
    | 2 => n
    | 3 => v
    | 4 => cc && !z
    | 5 => n == v
    | 6 => !z && n == v
    | _ => true
  if c % 2 = 1 ∧ c ≠ 15 then !first else first

/-- `lsl`, `lsr`, `asr` and `ror` of a number of `w` bits. -/
def shifted (w x kind n : Nat) : Nat :=
  match kind with
  | 0 => x * 2 ^ n % 2 ^ w
  | 1 => x / 2 ^ n
  | 2 => if x < 2 ^ (w - 1) then x / 2 ^ n else 2 ^ w - 1 - (2 ^ w - 1 - x) / 2 ^ n
  | _ => (x / 2 ^ n + x * 2 ^ (w - n)) % 2 ^ w

def width (wide : Bool) : Nat := if wide then 64 else 32

/-- What `uxtb`, `uxth`, `uxtw`, `uxtx`, `sxtb`, `sxth`, `sxtw` and `sxtx` make of a number. -/
def extended (v kind : Nat) : Nat :=
  let n := 8 * 2 ^ (kind % 4)
  if kind < 4 then v % 2 ^ n else signed 64 n v

def specs : Specs :=
  { safety := fun _ _ => True
    property := fun p =>
      (∀ i at' n, i < 2 ^ 32 → at' < 32 → n < 32 → Gives p 0 [u32 i, u32 at', u32 n] (u32 (i / 2 ^ at' % 2 ^ n))) ∧
      (∀ i at', i < 2 ^ 32 → at' < 32 → Gives p 1 [u32 i, u32 at'] (bool (decide (i / 2 ^ at' % 2 = 1)))) ∧
      (∀ v n, v < 2 ^ 64 → 0 < n → n ≤ 64 → Gives p 2 [u64 v, u32 n] (u64 (signed 64 n v))) ∧
      (∀ n z c v, n < 2 → z < 2 → c < 2 → v < 2 →
        Gives p 3 [u32 (8 * n + 4 * z + 2 * c + v)] (u64 (2 ^ 15 * n + 2 ^ 14 * z + 2 ^ 8 * c + v))) ∧
      (∀ f, f < 2 ^ 64 →
        Gives p 4 [u64 f] (u32 (8 * (f / 2 ^ 15 % 2) + 4 * (f / 2 ^ 14 % 2) + 2 * (f / 2 ^ 8 % 2) + f % 2))) ∧
      (∀ c n z cc v, c < 16 → n < 2 → z < 2 → cc < 2 → v < 2 →
        Gives p 5 [u32 c, u32 (8 * n + 4 * z + 2 * cc + v)]
          (bool (holds c (decide (n = 1)) (decide (z = 1)) (decide (cc = 1)) (decide (v = 1))))) ∧
      (∀ v wide, v < 2 ^ 64 →
        let x := v % 2 ^ width wide
        Gives p 6 [u64 v, bool wide] (u32 (8 * (x / 2 ^ (width wide - 1)) + if x = 0 then 4 else 0))) ∧
      (∀ v kind n wide, v < 2 ^ 64 → kind < 4 → n < width wide →
        Gives p 7 [u64 v, u32 kind, u32 n, bool wide] (u64 (shifted (width wide) (v % 2 ^ width wide) kind n))) ∧
      (∀ v kind by', v < 2 ^ 64 → kind < 8 → by' < 5 →
        Gives p 8 [u64 v, u32 kind, u32 by'] (u64 (extended v kind * 2 ^ by' % 2 ^ 64))) ∧
      (∀ v s k, v < 2 ^ 128 → s < 4 → k < 16 / 2 ^ s →
        Gives p 9 [u128 v, u32 s, u32 k] (u64 (v / 2 ^ (8 * 2 ^ s * k) % 2 ^ (8 * 2 ^ s)))) ∧
      (∀ v k, v < 2 ^ 128 → k < 4 → Gives p 10 [u128 v, u32 k] (u32 (v / 2 ^ (32 * k) % 2 ^ 32))) ∧
      (∀ op0 op1 crn crm op2, op0 < 4 → op1 < 8 → crn < 16 → crm < 16 → op2 < 8 →
        Gives p 11 [u32 op0, u32 op1, u32 crn, u32 crm, u32 op2]
          (u32 (2 ^ 14 * op0 + 2 ^ 11 * op1 + 2 ^ 7 * crn + 2 ^ 3 * crm + op2))) }

end Spec

end
