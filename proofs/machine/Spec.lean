/-
What the functions in crates/sphyrna-machine/src/numbers.rs do, for all arguments that they are called with.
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
      (∀ n, n < 2 ^ 28 → Gives p 0 [usize n] (u32 (256 * (n / 16) + n % 16))) }

end Spec

end
