/- The proofs for proofs/machine/Spec.lean. -/
module
prelude
public import Expected
import Numbers
import Ways

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers Words

theorem number' (n : Nat) (hn : n < 2 ^ 28) :
    Gives Captured.program 0 [usize n] (u32 (256 * (n / 16) + n % 16)) := by
  refine gives (args := [.num .isize false n]) Ways.number (by decide +kernel) rfl rfl rfl
    ⟨Nat.lt_trans hn (by decide), trivial⟩ ?_
  unfold Ways.number
  formulas
  refine same_word ?_
  rw [show 15 = 2 ^ 4 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, or_low 8 (by omega) (by omega)]
  omega

public theorem verify : Expected.claim :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, harmless Ways.every (by decide +kernel), number'⟩

end Proof
