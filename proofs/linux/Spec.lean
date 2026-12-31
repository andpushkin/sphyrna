/-
What the functions in crates/sphyrna-linux/src/numbers.rs do, for all arguments that they are called with.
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
      (∀ v, v < 2 ^ 64 → Gives p 0 [u64 v] (u64 ((v + 4095) / 4096 * 4096 % 2 ^ 64))) ∧
      (∀ s, 0 < s → s ≤ 64 → Gives p 1 [i32 s] (u64 (2 ^ (s - 1)))) ∧
      (∀ low a b high, low < 2 ^ 14 → a < 4 → b < 4 → high < 2 ^ 46 →
        Gives p 2 [u64 (2 ^ 18 * high + 2 ^ 16 * b + 2 ^ 14 * a + low)] (u64 (2 ^ 18 * high + 2 ^ 16 * a + 2 ^ 14 * b + low))) }

end Spec

end
