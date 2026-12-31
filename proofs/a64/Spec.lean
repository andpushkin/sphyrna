/-
What the functions in crates/sphyrna-a64/src/numbers.rs do, for all arguments that they are called with.
-/
module
prelude
public import Trusted.MirSemantics
public import Words

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics Words

def specs : Specs :=
  { safety := fun _ _ => True
    property := fun p =>
      (∀ v, v < 2 ^ 64 → Gives p 0 [u64 v] (bool (decide (v < 2 ^ 12 ∨ v % 2 ^ 12 = 0 ∧ v < 2 ^ 24)))) ∧
      (∀ size off, size < 5 → off < 2 ^ 64 → Gives p 1 [u32 size, i64 off] (bool (decide
        (off < 256 ∨ 2 ^ 64 - 256 ≤ off ∨ off < 2 ^ 63 ∧ off % 2 ^ size = 0 ∧ off / 2 ^ size < 4096)))) }

end Spec

end
