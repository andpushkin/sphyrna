/- The proofs for proofs/linux/Spec.lean. -/
module
prelude
public import Expected
import Numbers
import Ways

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers Words

theorem up' (v : Nat) (hv : v < 2 ^ 64) :
    Gives Captured.program 0 [u64 v] (u64 ((v + 4095) / 4096 * 4096 % 2 ^ 64)) := by
  refine gives (args := [.num .i64 false v]) Ways.up (by decide +kernel) rfl rfl rfl
    ⟨hv, trivial⟩ ?_
  unfold Ways.up
  formulas
  simp only [show 4095 = 2 ^ 12 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, Bool.not_eq_true', Bool.not_not, decide_eq_true_eq, decide_eq_false_iff_not]
  exact ⟨fun h => same_word (by omega), fun h => same_word (by omega)⟩

theorem bit' (s : Nat) (h0 : 0 < s) (hs : s ≤ 64) :
    Gives Captured.program 1 [i32 s] (u64 (2 ^ (s - 1))) := by
  refine gives (args := [.num .i32 true s]) Ways.bit (by decide +kernel) rfl rfl rfl
    ⟨Nat.lt_of_le_of_lt hs (by decide), trivial⟩ ?_
  unfold Ways.bit
  formulas
  have e : (s % 2 ^ 32 + (2 ^ 32 - 1)) % 2 ^ 32 = s - 1 := by omega
  rw [e, recast_same true rfl (show s - 1 < 2 ^ 32 by omega), show (s - 1) % 64 = s - 1 by omega, Nat.one_mul,
    Nat.mod_eq_of_lt (Nat.pow_lt_pow_right (by decide) (by omega))]
  rfl

theorem open_flags' (low a b high : Nat) (hl : low < 2 ^ 14) (ha : a < 4) (hb : b < 4) (hh : high < 2 ^ 46) :
    Gives Captured.program 2 [u64 (2 ^ 18 * high + 2 ^ 16 * b + 2 ^ 14 * a + low)] (u64 (2 ^ 18 * high + 2 ^ 16 * a + 2 ^ 14 * b + low)) := by
  refine gives (args := [.num .i64 false (2 ^ 18 * high + 2 ^ 16 * b + 2 ^ 14 * a + low)]) Ways.open_flags (by decide +kernel) rfl rfl rfl
    ⟨by change _ < 2 ^ 64; omega, trivial⟩ ?_
  unfold Ways.open_flags
  formulas
  refine same_word ?_
  have order (h l a b : Nat) : h ||| l ||| a ||| b = h ||| a ||| b ||| l := by
    rw [Nat.or_assoc h l a, Nat.or_comm l a, ← Nat.or_assoc, Nat.or_assoc _ l b, Nat.or_comm l b, ← Nat.or_assoc]
  generalize e : 2 ^ 18 * high + 2 ^ 16 * b + 2 ^ 14 * a + low = f
  rw [show f % 2 ^ 64 = f by omega, show 18446744073709305855 = (2 ^ 46 - 1) * 2 ^ 18 ||| (2 ^ 14 - 1) * 2 ^ 0 from rfl,
    show 49152 = (2 ^ 2 - 1) * 2 ^ 14 from rfl, Nat.and_or_distrib_left, and_field, and_field, and_field, and_field, order,
    show f / 2 ^ 18 % 2 ^ 46 = high by omega, show f / 2 ^ 0 % 2 ^ 14 * 2 ^ 0 = low by omega, show f / 2 ^ 14 % 2 ^ 2 = a by omega,
    show f / 2 ^ 2 / 2 ^ 14 % 2 ^ 2 = b by omega, or_add _ (by omega), or_low 16 (by omega) (show b * 2 ^ 14 < 2 ^ 16 by omega), or_low 14 (by omega) hl]
  omega

public theorem verify : Expected.claim :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, harmless Ways.every (by decide +kernel), up', bit', open_flags'⟩

end Proof
