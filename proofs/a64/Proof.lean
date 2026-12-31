/- The proofs for proofs/a64/Spec.lean. -/
module
prelude
public import Expected
import Numbers
import Ways

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers Words

theorem fits12' (v : Nat) (hv : v < 2 ^ 64) :
    Gives Captured.program 0 [u64 v] (bool (decide (v < 2 ^ 12 ∨ v % 2 ^ 12 = 0 ∧ v < 2 ^ 24))) := by
  refine gives (args := [.num .i64 false v]) Ways.fits12 (by decide +kernel) rfl rfl rfl
    ⟨hv, trivial⟩ ?_
  unfold Ways.fits12
  formulas
  rw [Nat.mod_eq_of_lt hv, show 4095 = 2 ^ 12 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod]
  refine ⟨fun h => same_bool ?_, fun h => same_bool ?_, fun h => same_bool ?_⟩ <;>
    simp only [Bool.and_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not] at h <;>
    simp only [decide_eq_true_eq, Bool.false_eq_true, true_iff, false_iff] <;> omega

theorem fits_mem' (size off : Nat) (hs : size < 5) (hv : off < 2 ^ 64) :
    Gives Captured.program 1 [u32 size, i64 off] (bool (decide
      (off < 256 ∨ 2 ^ 64 - 256 ≤ off ∨ off < 2 ^ 63 ∧ off % 2 ^ size = 0 ∧ off / 2 ^ size < 4096))) := by
  refine gives (args := [.num .i32 false size, .num .i64 true off]) Ways.fits_mem (by decide +kernel) rfl rfl rfl
    ⟨Nat.lt_trans hs (by decide), hv, trivial⟩ ?_
  unfold Ways.fits_mem
  formulas
  have right (h : off < 2 ^ 63) : shr .i64 true off size = off / 2 ^ size := by
    rw [shr_signed .i64 size hv]; exact ite_eq_left h
  rw [Nat.mod_eq_of_lt hv, show size % 2 ^ 32 % 64 = size by omega, ones (show size < 64 by omega), Nat.and_two_pow_sub_one_eq_mod]
  have hs : size = 0 ∨ size = 1 ∨ size = 2 ∨ size = 3 ∨ size = 4 := by omega
  refine ⟨fun h => same_bool ?_, fun h => same_bool ?_, fun h => same_bool ?_, fun h => same_bool ?_, fun h => same_bool ?_,
    fun h => same_bool ?_, fun h => same_bool ?_⟩ <;>
    simp only [Bool.and_eq_true, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not] at h <;>
    simp only [decide_eq_true_eq, Bool.false_eq_true, true_iff, false_iff]
  · have low : off < 2 ^ 63 := by omega
    rw [right low]
    rcases hs with rfl | rfl | rfl | rfl | rfl <;> omega
  · have low : off < 2 ^ 63 := by omega
    rw [right low]
    rcases hs with rfl | rfl | rfl | rfl | rfl <;> omega
  all_goals rcases hs with rfl | rfl | rfl | rfl | rfl <;> omega

public theorem verify : Expected.claim :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, harmless Ways.every (by decide +kernel), fits12', fits_mem'⟩

end Proof
