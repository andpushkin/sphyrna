/-
The words in which the specifications say what a function does. Numbers are natural numbers here, so that a sum does not wrap
unless a specification says so.
-/
module
prelude
public import Trusted.MirSemantics

@[expose] public section

namespace Words

open Trusted.MirAst Trusted.MirSemantics

def u8 (n : Nat) : Val := .scalar ⟨.i8, false, BitVec.ofNat 128 n⟩
def u16 (n : Nat) : Val := .scalar ⟨.i16, false, BitVec.ofNat 128 n⟩
def u32 (n : Nat) : Val := .scalar ⟨.i32, false, BitVec.ofNat 128 n⟩
def u64 (n : Nat) : Val := .scalar ⟨.i64, false, BitVec.ofNat 128 n⟩
def u128 (n : Nat) : Val := .scalar ⟨.i128, false, BitVec.ofNat 128 n⟩
/-- A signed number is given by its bits, so that -1 is the greatest number. -/
def i32 (n : Nat) : Val := .scalar ⟨.i32, true, BitVec.ofNat 128 n⟩
def i64 (n : Nat) : Val := .scalar ⟨.i64, true, BitVec.ofNat 128 n⟩
def usize (n : Nat) : Val := .scalar ⟨.isize, false, BitVec.ofNat 128 n⟩

def bool (b : Bool) : Val := .bool b

/-- The low `n` bits of `x` as a signed number, which `w` bits hold: a negative one is as much below `2 ^ w` as below 0. -/
def signed (w n x : Nat) : Nat := if x % 2 ^ n < 2 ^ (n - 1) then x % 2 ^ n else 2 ^ w - 2 ^ n + x % 2 ^ n

/-- Function `number` of the request, which with these arguments ends and does nothing undefined, returns `result`. -/
def Gives (program : Program) (number : Nat) (args : List Val) (result : Val) : Prop :=
  Behavior (entryProgForBody program number) { args := args } (.returned ⟨result, ⟨[]⟩⟩)

end Words

end
