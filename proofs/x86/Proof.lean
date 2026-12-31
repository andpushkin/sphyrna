/- The proofs for proofs/x86/Spec.lean. -/
module
prelude
public import Expected
import Numbers
import Ways

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers Words

theorem mask' (size : Nat) (hs : size ≤ 8) :
    Gives Captured.program 0 [usize size] (u64 (2 ^ (8 * size) - 1)) := by
  refine gives (args := [.num .isize false size]) Ways.mask (by decide +kernel) rfl rfl rfl
    ⟨Nat.lt_of_le_of_lt hs (by decide), trivial⟩ ?_
  unfold Ways.mask
  formulas
  refine ⟨fun h => ?_, fun h => ?_⟩ <;> simp only [Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not] at h
  · rw [show size % 2 ^ 64 * 8 % 2 ^ 64 % 64 = 8 * size by omega, ones (show 8 * size < 64 by omega)]
    rfl
  · rw [show size = 8 by omega]
    rfl

theorem sext' (v size : Nat) (hv : v < 2 ^ 64) (h0 : 0 < size) (hs : size ≤ 8) :
    Gives Captured.program 1 [u64 v, usize size] (i64 (Words.signed 64 (8 * size) v)) := by
  refine gives (args := [.num .i64 false v, .num .isize false size]) Ways.sext (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_of_le_of_lt hs (by decide), trivial⟩ ?_
  unfold Ways.sext
  formulas
  refine same_word ?_
  rw [show (64 + (2 ^ 64 - size % 2 ^ 64 * 8 % 2 ^ 64)) % 2 ^ 64 % 64 = 64 - 8 * size by omega, Nat.mod_eq_of_lt hv, Nat.mod_mod]
  exact there_and_back .i64 v (by omega) (show 8 * size ≤ 64 by omega)

theorem element' (v size k : Nat) (s : Bool) (hv : v < 2 ^ 128) (h0 : 0 < size) (hs : size ≤ 8) (hk : size * k < 16) :
    Gives Captured.program 2 [u128 v, u32 size, u32 k, bool s] (i64 (if s then Words.signed 64 (8 * size) (v / 2 ^ (8 * size * k) % 2 ^ 64) else v / 2 ^ (8 * size * k) % 2 ^ (8 * size))) := by
  refine gives (args := [.num .i128 false v, .num .i32 false size, .num .i32 false k, .bool s]) Ways.element (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_of_le_of_lt hs (by decide), Nat.lt_of_le_of_lt (Nat.le_mul_of_pos_left k h0) (Nat.lt_trans hk (by decide)), trivial, trivial⟩ ?_
  unfold Ways.element
  formulas
  have small : k < 16 := Nat.lt_of_le_of_lt (Nat.le_mul_of_pos_left k h0) hk
  have e : 8 * size * k = 8 * (size * k) := Nat.mul_assoc _ _ _
  rw [Nat.mod_eq_of_lt hv, show size % 2 ^ 32 = size by omega, show k % 2 ^ 32 = k by omega, show 8 * size % 2 ^ 32 = 8 * size by omega,
    show 8 * size * k % 2 ^ 32 % 128 = 8 * size * k by omega, show (64 + (2 ^ 32 - 8 * size)) % 2 ^ 32 % 64 = 64 - 8 * size by omega]
  cases s
  · refine ⟨fun h => (by cases h), fun _ => same_word ?_⟩
    rw [low_bits _ (show 8 * size ≤ 64 by omega), 
      show ∀ x, x % 2 ^ 64 % 2 ^ (8 * size) = x % 2 ^ (8 * size) from fun x => Nat.mod_mod_of_dvd x (Nat.pow_dvd_pow 2 (by omega))]
    exact Nat.mod_eq_of_lt (Nat.lt_of_lt_of_le (Nat.mod_lt _ (Nat.two_pow_pos _)) (Nat.pow_le_pow_right (by decide) (by omega)))
  · refine ⟨fun _ => same_word ?_, fun h => (by cases h)⟩
    rw [Nat.mod_mod]
    exact there_and_back .i64 _ (by omega) (show 8 * size ≤ 64 by omega)

theorem times2' (x : Nat) (hx : x < 2 ^ 8) :
    Gives Captured.program 3 [u8 x] (u8 (if x < 128 then 2 * x else 2 * x ^^^ 0x11b)) := by
  refine gives (args := [.num .i8 false x]) Ways.times2 (by decide +kernel) rfl rfl rfl
    ⟨hx, trivial⟩ ?_
  unfold Ways.times2
  formulas
  refine same_word ?_
  revert x
  decide +kernel

theorem tlb_slot' (a : Nat) (ha : a < 2 ^ 64) :
    Gives Captured.program 4 [u64 a] (usize (a / 4096 % 2 ^ 12)) := by
  refine gives (args := [.num .i64 false a]) Ways.tlb_slot (by decide +kernel) rfl rfl rfl
    ⟨ha, trivial⟩ ?_
  unfold Ways.tlb_slot
  formulas
  refine same_word ?_
  rw [show 4095 = 2 ^ 12 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod]
  omega

theorem lut_slot' (a : Nat) (ha : a < 2 ^ 64) :
    Gives Captured.program 5 [u64 a] (usize ((a ^^^ a / 4096) % 2 ^ 13)) := by
  refine gives (args := [.num .i64 false a]) Ways.lut_slot (by decide +kernel) rfl rfl rfl
    ⟨ha, trivial⟩ ?_
  unfold Ways.lut_slot
  formulas
  refine same_word ?_
  rw [show 8191 = 2 ^ 13 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, Nat.mod_eq_of_lt ha]
  exact Nat.mod_mod_of_dvd _ (by decide)

theorem canonical' (a : Nat) (ha : a < 2 ^ 64) :
    Gives Captured.program 6 [u64 a] (bool (decide (a < 2 ^ 47 ∨ 2 ^ 64 - 2 ^ 47 ≤ a))) := by
  refine gives (args := [.num .i64 false a]) Ways.canonical (by decide +kernel) rfl rfl rfl
    ⟨ha, trivial⟩ ?_
  unfold Ways.canonical
  formulas
  have back : shr .i64 true (a * 2 ^ 16 % 2 ^ 64) 16 = if a % 2 ^ 48 < 2 ^ 47 then a % 2 ^ 48 else 2 ^ 64 - 2 ^ 48 + a % 2 ^ 48 :=
    there_and_back .i64 (n := 48) a (by decide) (by decide)
  refine same_bool ?_
  rw [Nat.mod_eq_of_lt ha, Nat.mod_mod, back, Nat.mod_eq_of_lt ha]
  simp only [decide_eq_true_eq]
  split <;> omega

theorem base_of' (d : Nat) (hd : d < 2 ^ 64) :
    Gives Captured.program 7 [u64 d] (u64 (d / 2 ^ 16 % 2 ^ 24 + 2 ^ 24 * (d / 2 ^ 56))) := by
  refine gives (args := [.num .i64 false d]) Ways.base_of (by decide +kernel) rfl rfl rfl
    ⟨hd, trivial⟩ ?_
  unfold Ways.base_of
  formulas
  refine same_word ?_
  rw [show 16777215 = 2 ^ 24 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, Nat.or_comm, or_low 24 (by omega) (by omega)]
  omega

theorem limit_of' (d : Nat) (hd : d < 2 ^ 64) :
    Gives Captured.program 8 [u64 d] (u32 (if d / 2 ^ 55 % 2 = 1 then 4096 * Spec.limit d + 4095 else Spec.limit d)) := by
  refine gives (args := [.num .i64 false d]) Ways.limit_of (by decide +kernel) rfl rfl rfl
    ⟨hd, trivial⟩ ?_
  unfold Ways.limit_of
  formulas
  have e : (d &&& 65535 ||| d / 2 ^ 32 &&& 983040) = Spec.limit d := by
    unfold Spec.limit
    rw [show 65535 = 2 ^ 16 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, show 983040 = (2 ^ 4 - 1) * 2 ^ 16 from rfl, and_field, Nat.or_comm, or_add _ (by omega)]
    omega
  have small : Spec.limit d < 2 ^ 20 := by unfold Spec.limit; omega
  rw [Nat.mod_eq_of_lt hd, e, Nat.and_one_is_mod, Nat.mod_eq_of_lt (show Spec.limit d < 2 ^ 32 by omega)]
  refine ⟨fun h => same_word ?_, fun h => same_word ?_⟩ <;>
    simp only [Bool.not_eq_true', Bool.not_eq_false', decide_eq_true_eq, decide_eq_false_iff_not] at h
  · rw [or_low 12 (by omega) (by decide), ite_eq_left (by omega)]
    omega
  · rw [ite_eq_right (by omega)]

public theorem verify : Expected.claim :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, harmless Ways.every (by decide +kernel), mask', sext', element', times2', tlb_slot', lut_slot', canonical', base_of', limit_of'⟩

end Proof
