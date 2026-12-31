/-
What `fits` in crates/sphyrna-mem/src/bounds.rs has to do: for all numbers of 64 bits it ends, does nothing undefined, and says
whether the bytes `start` to `start + len` are inside of a memory of `size` bytes. The sum is that of natural numbers,
so it cannot begin again at 0 as one of 64 bits does.
-/
module
prelude
public import Trusted.MirSemantics

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics

/-- A `u64`, whose bits above the 64th are zero. -/
def IsU64 (b : BitVec 128) : Prop := truncateBits .i64 b = b
def u64 (b : BitVec 128) : Val := .scalar ⟨.i64, false, b⟩

def specs : Specs :=
  { safety := fun _ _ => True
    property := fun program =>
      match program.bodies with
      | [_] =>
        ∀ start len size : BitVec 128, IsU64 start → IsU64 len → IsU64 size →
          Behavior (entryProgForBody program 0) { args := [u64 start, u64 len, u64 size] }
            (.returned ⟨.bool (decide (start.toNat + len.toNat ≤ size.toNat)), ⟨[]⟩⟩)
      | _ => False }

end Spec

end
