/- The proofs for proofs/arm/Spec.lean. -/
module
prelude
public import Expected
import Numbers
import Ways

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers Words

theorem bits (i at' n : Nat) (hi : i < 2 ^ 32) (ha : at' < 32) (hn : n < 32) :
    Gives Captured.program 0 [u32 i, u32 at', u32 n] (u32 (i / 2 ^ at' % 2 ^ n)) := by
  refine gives (args := [.num .i32 false i, .num .i32 false at', .num .i32 false n]) Ways.bits (by decide +kernel) rfl rfl rfl
    ⟨hi, Nat.lt_trans ha (by decide), Nat.lt_trans hn (by decide), trivial⟩ ?_
  unfold Ways.bits
  formulas
  refine same_word ?_
  rw [Nat.mod_eq_of_lt hi, show at' % 2 ^ 32 % 32 = at' by omega, show n % 2 ^ 32 % 32 = n by omega, ones hn]
  exact Nat.and_two_pow_sub_one_eq_mod _ _

theorem bit (i at' : Nat) (hi : i < 2 ^ 32) (ha : at' < 32) :
    Gives Captured.program 1 [u32 i, u32 at'] (bool (decide (i / 2 ^ at' % 2 = 1))) := by
  refine gives (args := [.num .i32 false i, .num .i32 false at']) Ways.bit (by decide +kernel) rfl rfl rfl
    ⟨hi, Nat.lt_trans ha (by decide), trivial⟩ ?_
  unfold Ways.bit
  formulas
  refine same_bool ?_
  rw [Nat.mod_eq_of_lt hi, show at' % 2 ^ 32 % 32 = at' by omega, show 1 = 2 ^ 1 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod]
  simp only [Bool.not_eq_true', decide_eq_false_iff_not, decide_eq_true_eq]
  omega

theorem signed (v n : Nat) (hv : v < 2 ^ 64) (h0 : 0 < n) (hn : n ≤ 64) :
    Gives Captured.program 2 [u64 v, u32 n] (u64 (Words.signed 64 n v)) := by
  refine gives (args := [.num .i64 false v, .num .i32 false n]) Ways.signed (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_of_le_of_lt hn (by decide), trivial⟩ ?_
  unfold Ways.signed
  formulas
  have e : (64 + (2 ^ 32 - n % 2 ^ 32)) % 2 ^ 32 % 64 = 64 - n := by omega
  rw [e, Nat.mod_eq_of_lt hv, Nat.mod_mod]
  have back := there_and_back .i64 v h0 hn
  change shr .i64 true (v * 2 ^ (64 - n) % 2 ^ 64) (64 - n) = Words.signed 64 n v at back
  rw [back]
  exact same_word (recast_same true rfl (signed_lt hn))

theorem flags (n z c v : Nat) (hn : n < 2) (hz : z < 2) (hc : c < 2) (hv : v < 2) :
    Gives Captured.program 3 [u32 (8 * n + 4 * z + 2 * c + v)] (u64 (2 ^ 15 * n + 2 ^ 14 * z + 2 ^ 8 * c + v)) := by
  refine gives (args := [.num .i32 false (8 * n + 4 * z + 2 * c + v)]) Ways.flags (by decide +kernel) rfl rfl rfl
    ⟨by change _ < 2 ^ 32; omega, trivial⟩ ?_
  unfold Ways.flags
  formulas
  refine same_word ?_
  simp only [Nat.and_one_is_mod]
  have hn : n = 0 ∨ n = 1 := by omega
  have hz : z = 0 ∨ z = 1 := by omega
  have hc : c = 0 ∨ c = 1 := by omega
  have hv : v = 0 ∨ v = 1 := by omega
  rcases hn with rfl | rfl <;> rcases hz with rfl | rfl <;> rcases hc with rfl | rfl <;> rcases hv with rfl | rfl <;> rfl

theorem nzcv (f : Nat) (hf : f < 2 ^ 64) :
    Gives Captured.program 4 [u64 f] (u32 (8 * (f / 2 ^ 15 % 2) + 4 * (f / 2 ^ 14 % 2) + 2 * (f / 2 ^ 8 % 2) + f % 2)) := by
  refine gives (args := [.num .i64 false f]) Ways.nzcv (by decide +kernel) rfl rfl rfl ⟨hf, trivial⟩ ?_
  unfold Ways.nzcv
  formulas
  refine same_word ?_
  simp only [Nat.and_one_is_mod, Nat.mod_eq_of_lt hf]
  rcases Nat.mod_two_eq_zero_or_one (f / 2 ^ 15) with a | a <;> rcases Nat.mod_two_eq_zero_or_one (f / 2 ^ 14) with b | b <;>
    rcases Nat.mod_two_eq_zero_or_one (f / 2 ^ 8) with c | c <;> rcases Nat.mod_two_eq_zero_or_one f with d | d <;>
    rw [a, b, c, d] <;> rfl

theorem cond_holds : ∀ c, c < 16 → ∀ n, n < 2 → ∀ z, z < 2 → ∀ cc, cc < 2 → ∀ v, v < 2 →
    Gives Captured.program 5 [u32 c, u32 (8 * n + 4 * z + 2 * cc + v)]
      (bool (Spec.holds c (decide (n = 1)) (decide (z = 1)) (decide (cc = 1)) (decide (v = 1)))) := by
  intro c hc n hn z hz cc hcc v hv
  refine gives (args := [.num .i32 false c, .num .i32 false (8 * n + 4 * z + 2 * cc + v)]) Ways.cond_holds (by decide +kernel) rfl rfl rfl
    ⟨Nat.lt_trans hc (by decide), by change _ < 2 ^ 32; omega, trivial⟩ ?_
  unfold Ways.cond_holds Words.bool
  formulas
  simp only [Val.bool.injEq]
  revert c n z cc v
  set_option synthInstance.maxHeartbeats 400000 in
  set_option synthInstance.maxSize 4096 in
  decide +kernel

theorem logic_flags (v : Nat) (wide : Bool) (hv : v < 2 ^ 64) :
    Gives Captured.program 6 [u64 v, bool wide]
      (u32 (8 * (v % 2 ^ Spec.width wide / 2 ^ (Spec.width wide - 1)) + if v % 2 ^ Spec.width wide = 0 then 4 else 0)) := by
  refine gives (args := [.num .i64 false v, .bool wide]) Ways.logic_flags (by decide +kernel) rfl rfl rfl ⟨hv, trivial, trivial⟩ ?_
  unfold Ways.logic_flags
  formulas
  cases wide
  · simp only [Spec.width, Bool.not_false, Bool.true_and, Bool.false_and, Bool.false_eq_true, false_implies, and_true, ite_false,
      decide_eq_true_eq, Bool.not_eq_true', decide_eq_false_iff_not]
    refine ⟨fun h => same_word ?_, fun h => same_word ?_⟩ <;> split <;> omega
  · simp only [Spec.width, Bool.not_true, Bool.true_and, Bool.false_and, Bool.false_eq_true, false_implies, true_and, ite_true,
      decide_eq_true_eq, Bool.not_eq_true', decide_eq_false_iff_not]
    refine ⟨fun h => same_word ?_, fun h => same_word ?_⟩ <;> split <;> omega

theorem shift (v kind n : Nat) (wide : Bool) (hv : v < 2 ^ 64) (hk : kind < 4) (hn : n < Spec.width wide) :
    Gives Captured.program 7 [u64 v, u32 kind, u32 n, bool wide]
      (u64 (Spec.shifted (Spec.width wide) (v % 2 ^ Spec.width wide) kind n)) := by
  refine gives (args := [.num .i64 false v, .num .i32 false kind, .num .i32 false n, .bool wide]) Ways.shift (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_trans hk (by decide), Nat.lt_of_lt_of_le hn (by cases wide <;> decide), trivial, trivial⟩ ?_
  unfold Ways.shift
  have hk : kind = 0 ∨ kind = 1 ∨ kind = 2 ∨ kind = 3 := by omega
  cases wide <;> rcases hk with rfl | rfl | rfl | rfl <;> formulas
  all_goals
    refine same_word ?_
    simp only [Spec.shifted, Spec.width, Bool.false_eq_true, ite_false, ite_true] at hn ⊢
  · rw [Nat.mod_mod_of_dvd v (by decide), show n % 2 ^ 32 % 32 = n by omega]; omega
  · rw [Nat.mod_mod_of_dvd v (by decide), show n % 2 ^ 32 % 32 = n by omega]
    exact Nat.mod_eq_of_lt (Nat.lt_of_le_of_lt (Nat.div_le_self _ _) (by omega))
  · have small : v % 2 ^ 32 < all .i32 := Nat.mod_lt _ (by decide)
    rw [Nat.mod_mod_of_dvd v (by decide), Nat.mod_mod, show n % 2 ^ 32 % 32 = n by omega, recast_same true rfl (shr_lt n small),
      Nat.mod_eq_of_lt (Nat.lt_trans (shr_lt n small) (by decide))]
    exact shr_signed .i32 n small
  · rw [Nat.mod_mod_of_dvd v (by decide), show n % 2 ^ 32 % 32 = n by omega,
      show (32 + (2 ^ 32 - n % 2 ^ 32)) % 2 ^ 32 &&& 31 = (32 - n) % 32 from
        (Nat.and_two_pow_sub_one_eq_mod _ 5).trans (by omega), Nat.mod_mod, rotate (Nat.mod_lt _ (by decide)) hn]
    exact Nat.mod_eq_of_lt (Nat.lt_trans (Nat.mod_lt _ (by decide)) (by decide))
  · rw [Nat.mod_eq_of_lt hv, show n % 2 ^ 32 % 64 = n by omega]
  · rw [Nat.mod_eq_of_lt hv, show n % 2 ^ 32 % 64 = n by omega]
  · have small : v % 2 ^ 64 < all .i64 := Nat.mod_lt _ (by decide)
    rw [Nat.mod_mod, show n % 2 ^ 32 % 64 = n by omega, recast_same true rfl (shr_lt n small)]
    exact shr_signed .i64 n small
  · rw [show n % 2 ^ 32 % 64 = n by omega,
      show (64 + (2 ^ 32 - n % 2 ^ 32)) % 2 ^ 32 &&& 63 = (64 - n) % 64 from
        (Nat.and_two_pow_sub_one_eq_mod _ 6).trans (by omega), Nat.mod_mod, rotate (Nat.mod_lt _ (by decide)) hn]

/-- A shift to the left and back again leaves the low `n` bits. -/
theorem cut {n : Nat} (v m : Nat) (h : n ≤ 64) :
    v % 2 ^ 64 * 2 ^ (64 - n) % 2 ^ 64 / 2 ^ (64 - n) * 2 ^ m % 2 ^ 64 = v % 2 ^ n * 2 ^ m % 2 ^ 64 := by
  have p : 2 ^ 64 = 2 ^ n * 2 ^ (64 - n) := by rw [← Nat.pow_add]; congr 1; omega
  have e : v % 2 ^ 64 * 2 ^ (64 - n) % 2 ^ 64 = v % 2 ^ n * 2 ^ (64 - n) := by
    rw [Nat.mod_mul_mod, p, Nat.mul_mod_mul_right]
  rw [e, Nat.mul_div_cancel _ (Nat.two_pow_pos _)]
theorem copied {n : Nat} (v m : Nat) (h : 0 < n) (l : n ≤ 64) :
    recast .i64 true .i64 (shr .i64 true (v % 2 ^ 64 * 2 ^ (64 - n) % 2 ^ 64 % 2 ^ 64) (64 - n)) * 2 ^ m % 2 ^ 64 =
      Words.signed 64 n v * 2 ^ m % 2 ^ 64 := by
  have back : shr .i64 true (v * 2 ^ (64 - n) % 2 ^ 64) (64 - n) = Words.signed 64 n v := there_and_back .i64 v h l
  rw [Nat.mod_mod, Nat.mod_mul_mod, back, recast_same true rfl (signed_lt l)]

theorem extend (v kind by' : Nat) (hv : v < 2 ^ 64) (hk : kind < 8) (hb : by' < 5) :
    Gives Captured.program 8 [u64 v, u32 kind, u32 by'] (u64 (Spec.extended v kind * 2 ^ by' % 2 ^ 64)) := by
  refine gives (args := [.num .i64 false v, .num .i32 false kind, .num .i32 false by']) Ways.extend (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_trans hk (by decide), Nat.lt_trans hb (by decide), trivial⟩ ?_
  unfold Ways.extend
  have hk : kind = 0 ∨ kind = 1 ∨ kind = 2 ∨ kind = 3 ∨ kind = 4 ∨ kind = 5 ∨ kind = 6 ∨ kind = 7 := by omega
  rcases hk with rfl | rfl | rfl | rfl | rfl | rfl | rfl | rfl <;> formulas <;> refine same_word ?_ <;>
    rw [show by' % 2 ^ 32 % 64 = by' by omega]
  · exact cut (n := 8) v by' (by decide)
  · exact cut (n := 16) v by' (by decide)
  · exact cut (n := 32) v by' (by decide)
  · exact cut (n := 64) v by' (by decide)
  · exact copied (n := 8) v by' (by decide) (by decide)
  · exact copied (n := 16) v by' (by decide) (by decide)
  · exact copied (n := 32) v by' (by decide) (by decide)
  · exact copied (n := 64) v by' (by decide) (by decide)

theorem el (v s k : Nat) (hv : v < 2 ^ 128) (hs : s < 4) (hk : k < 16 / 2 ^ s) :
    Gives Captured.program 9 [u128 v, u32 s, u32 k] (u64 (v / 2 ^ (8 * 2 ^ s * k) % 2 ^ (8 * 2 ^ s))) := by
  have small : k < 16 := Nat.lt_of_lt_of_le hk (Nat.div_le_self _ _)
  refine gives (args := [.num .i128 false v, .num .i32 false s, .num .i32 false k]) Ways.el (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_trans hs (by decide), Nat.lt_trans small (by decide), trivial⟩ ?_
  unfold Ways.el
  formulas
  refine same_word ?_
  have hs : s = 0 ∨ s = 1 ∨ s = 2 ∨ s = 3 := by omega
  rw [Nat.mod_eq_of_lt hv]
  rcases hs with rfl | rfl | rfl | rfl
  · rw [show 8 * 2 ^ (0 % 2 ^ 32 % 32) % 2 ^ 32 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 8 * 2 ^ 0 * k from
      (show 8 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 8 * k by omega)]
    exact (Nat.and_two_pow_sub_one_eq_mod _ 8).trans (Nat.mod_mod_of_dvd _ (by decide))
  · rw [show 8 * 2 ^ (1 % 2 ^ 32 % 32) % 2 ^ 32 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 8 * 2 ^ 1 * k from
      (show 16 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 16 * k by omega)]
    exact (Nat.and_two_pow_sub_one_eq_mod _ 16).trans (Nat.mod_mod_of_dvd _ (by decide))
  · rw [show 8 * 2 ^ (2 % 2 ^ 32 % 32) % 2 ^ 32 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 8 * 2 ^ 2 * k from
      (show 32 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 32 * k by omega)]
    exact (Nat.and_two_pow_sub_one_eq_mod _ 32).trans (Nat.mod_mod_of_dvd _ (by decide))
  · rw [show 8 * 2 ^ (3 % 2 ^ 32 % 32) % 2 ^ 32 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 8 * 2 ^ 3 * k from
      (show 64 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 64 * k by omega)]
    exact (Nat.and_two_pow_sub_one_eq_mod _ 64).trans (Nat.mod_mod_of_dvd _ (by decide))

theorem word' (v k : Nat) (hv : v < 2 ^ 128) (hk : k < 4) :
    Gives Captured.program 10 [u128 v, u32 k] (u32 (v / 2 ^ (32 * k) % 2 ^ 32)) := by
  refine gives (args := [.num .i128 false v, .num .i32 false k]) Ways.word (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_trans hk (by decide), trivial⟩ ?_
  unfold Ways.word
  formulas
  refine same_word ?_
  rw [Nat.mod_eq_of_lt hv, show 32 * (k % 2 ^ 32) % 2 ^ 32 % 128 = 32 * k by omega]

theorem key (op0 op1 crn crm op2 : Nat) (h0 : op0 < 4) (h1 : op1 < 8) (hn : crn < 16) (hm : crm < 16) (h2 : op2 < 8) :
    Gives Captured.program 11 [u32 op0, u32 op1, u32 crn, u32 crm, u32 op2]
      (u32 (2 ^ 14 * op0 + 2 ^ 11 * op1 + 2 ^ 7 * crn + 2 ^ 3 * crm + op2)) := by
  refine gives (args := [.num .i32 false op0, .num .i32 false op1, .num .i32 false crn, .num .i32 false crm, .num .i32 false op2])
    Ways.key (by decide +kernel) rfl rfl rfl ⟨?_, ?_, ?_, ?_, ?_, trivial⟩ ?_
  iterate 5 (change _ < 2 ^ 32; omega)
  unfold Ways.key
  formulas
  refine same_word ?_
  rw [show op0 % 2 ^ 32 * 2 ^ 14 % 2 ^ 32 = op0 * 2 ^ 14 by omega, show op1 % 2 ^ 32 * 2 ^ 11 % 2 ^ 32 = op1 * 2 ^ 11 by omega,
    show crn % 2 ^ 32 * 2 ^ 7 % 2 ^ 32 = crn * 2 ^ 7 by omega, show crm % 2 ^ 32 * 2 ^ 3 % 2 ^ 32 = crm * 2 ^ 3 by omega,
    Nat.mod_eq_of_lt (show op2 < 2 ^ 32 by omega), or_add _ (show op1 * 2 ^ 11 < 2 ^ 14 by omega),
    or_low 11 (by omega) (show crn * 2 ^ 7 < 2 ^ 11 by omega), or_low 7 (by omega) (show crm * 2 ^ 3 < 2 ^ 7 by omega),
    or_low 3 (by omega) h2]
  omega

public theorem verify : Expected.claim :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, harmless Ways.every (by decide +kernel), bits, bit, signed, flags, nzcv,
    fun c n z cc v hc hn hz hcc hv => cond_holds c hc n hn z hz cc hcc v hv, logic_flags, shift, extend, el, word', key⟩

end Proof
