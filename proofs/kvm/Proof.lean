/- The proofs for proofs/kvm/Spec.lean. -/
module
prelude
public import Expected
import Numbers
import Ways

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers Words

theorem register' (at' : Nat) (ha : at' < 2 ^ 20) :
    Gives Captured.program 0 [u64 at'] (u64 (0x6030000000100000 + at' / 4)) := by
  refine gives (args := [.num .i64 false at']) Ways.register (by decide +kernel) rfl rfl rfl
    ⟨Nat.lt_trans ha (by decide), trivial⟩ ?_
  unfold Ways.register
  formulas
  refine same_word ?_
  rw [or_low 20 (by decide) (by omega)]
  omega

theorem control' (f : Nat) (hf : f < 2 ^ 32) :
    Gives Captured.program 1 [u32 f] (u32 (0x1f00 + 2 ^ 14 * (f / 2 ^ 22 % 2) + 2 ^ 13 * (f / 2 ^ 23 % 2))) := by
  refine gives (args := [.num .i32 false f]) Ways.control (by decide +kernel) rfl rfl rfl
    ⟨hf, trivial⟩ ?_
  unfold Ways.control
  formulas
  refine same_word ?_
  simp only [Nat.and_one_is_mod, Nat.mod_eq_of_lt hf]
  rcases Nat.mod_two_eq_zero_or_one (f / 2 ^ 22) with a | a <;> rcases Nat.mod_two_eq_zero_or_one (f / 2 ^ 23) with b | b <;>
    rw [a, b] <;> rfl

theorem index' (va level : Nat) (hv : va < 2 ^ 64) (h0 : 0 < level) (hl : level ≤ 4) :
    Gives Captured.program 2 [u64 va, u32 level] (usize (va / 2 ^ (12 + 9 * (level - 1)) % 512)) := by
  refine gives (args := [.num .i64 false va, .num .i32 false level]) Ways.index (by decide +kernel) rfl rfl rfl
    ⟨hv, Nat.lt_of_le_of_lt hl (by decide), trivial⟩ ?_
  unfold Ways.index
  formulas
  refine same_word ?_
  rw [show 511 = 2 ^ 9 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, Nat.mod_eq_of_lt hv,
    show (12 + 9 * ((level % 2 ^ 32 + (2 ^ 32 - 1)) % 2 ^ 32) % 2 ^ 32) % 2 ^ 32 % 64 = 12 + 9 * (level - 1) by omega]
  exact Nat.mod_eq_of_lt (Nat.lt_trans (Nat.mod_lt _ (by decide)) (by decide))

theorem slot' (at' : Nat) (ha : at' < 2 ^ 64) :
    Gives Captured.program 3 [u64 at'] (usize (at' / 4 % 2 ^ 19)) := by
  refine gives (args := [.num .i64 false at']) Ways.slot (by decide +kernel) rfl rfl rfl
    ⟨ha, trivial⟩ ?_
  unfold Ways.slot
  formulas
  refine same_word ?_
  rw [show 524287 = 2 ^ 19 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod]
  omega

theorem page_slot' (va : Nat) (hv : va < 2 ^ 64) :
    Gives Captured.program 4 [u64 va] (usize (va / 4096 % 16384)) := by
  refine gives (args := [.num .i64 false va]) Ways.page_slot (by decide +kernel) rfl rfl rfl
    ⟨hv, trivial⟩ ?_
  unfold Ways.page_slot
  formulas
  refine same_word ?_
  rw [show 16383 = 2 ^ 14 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod]
  omega

theorem each' (b : Nat) (hb : b < 2 ^ 8) :
    Gives Captured.program 5 [u8 b] (u128 (Spec.repeated 8 b 16)) := by
  refine gives (args := [.num .i8 false b]) Ways.each (by decide +kernel) rfl rfl rfl
    ⟨hb, trivial⟩ ?_
  unfold Ways.each
  formulas
  refine same_word ?_
  simp only [Spec.repeated]
  rw [Nat.mod_eq_of_lt hb, Nat.mod_eq_of_lt (show b < 2 ^ 128 by omega), Nat.mod_eq_of_lt (by omega)]
  omega

theorem halves' (b : Nat) (hb : b < 2 ^ 16) :
    Gives Captured.program 6 [u16 b] (u128 (Spec.repeated 16 b 8)) := by
  refine gives (args := [.num .i16 false b]) Ways.halves (by decide +kernel) rfl rfl rfl
    ⟨hb, trivial⟩ ?_
  unfold Ways.halves
  formulas
  refine same_word ?_
  simp only [Spec.repeated]
  rw [Nat.mod_eq_of_lt hb, Nat.mod_eq_of_lt (show b < 2 ^ 128 by omega), Nat.mod_eq_of_lt (by omega)]
  omega

theorem words' (b : Nat) (hb : b < 2 ^ 32) :
    Gives Captured.program 7 [u32 b] (u128 (Spec.repeated 32 b 4)) := by
  refine gives (args := [.num .i32 false b]) Ways.words (by decide +kernel) rfl rfl rfl
    ⟨hb, trivial⟩ ?_
  unfold Ways.words
  formulas
  refine same_word ?_
  simp only [Spec.repeated]
  rw [Nat.mod_eq_of_lt hb, Nat.mod_eq_of_lt (show b < 2 ^ 128 by omega), Nat.mod_eq_of_lt (by omega)]
  omega

theorem quads' (b : Nat) (hb : b < 2 ^ 64) :
    Gives Captured.program 8 [u64 b] (u128 (Spec.repeated 64 b 2)) := by
  refine gives (args := [.num .i64 false b]) Ways.quads (by decide +kernel) rfl rfl rfl
    ⟨hb, trivial⟩ ?_
  unfold Ways.quads
  formulas
  refine same_word ?_
  simp only [Spec.repeated]
  rw [Nat.or_comm, or_low 64 (by omega) (by omega)]
  omega

theorem is_branch' (i : Nat) (hi : i < 2 ^ 32) :
    Gives Captured.program 9 [u32 i] (bool (decide (i / 2 ^ 26 % 8 = 5))) := by
  refine gives (args := [.num .i32 false i]) Ways.is_branch (by decide +kernel) rfl rfl rfl
    ⟨hi, trivial⟩ ?_
  unfold Ways.is_branch
  formulas
  rw [Nat.mod_eq_of_lt hi, show 7 = 2 ^ 3 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod]
  rfl

theorem is_direct' (i : Nat) (hi : i < 2 ^ 32) :
    Gives Captured.program 10 [u32 i] (bool (Spec.direct i)) := by
  refine gives (args := [.num .i32 false i]) Ways.is_direct (by decide +kernel) rfl rfl rfl
    ⟨hi, trivial⟩ ?_
  unfold Ways.is_direct
  formulas
  rw [Nat.mod_eq_of_lt hi]
  unfold Spec.direct Words.bool
  have small : i / 2 ^ 24 < 256 := by omega
  simp only [Val.bool.injEq]
  generalize i / 2 ^ 24 = first at *
  revert first
  set_option synthInstance.maxHeartbeats 400000 in
  set_option synthInstance.maxSize 4096 in
  decide +kernel

theorem ends' (i : Nat) (hi : i < 2 ^ 32) :
    Gives Captured.program 11 [u32 i] (bool (Spec.last i)) := by
  refine gives (args := [.num .i32 false i]) Ways.ends (by decide +kernel) rfl rfl rfl
    ⟨hi, trivial⟩ ?_
  unfold Ways.ends
  formulas
  rw [Nat.mod_eq_of_lt hi]
  unfold Spec.last Words.bool
  have small : i / 2 ^ 24 < 256 := by omega
  simp only [Val.bool.injEq, show (i == 0) = decide (i = 0) from rfl]
  generalize i / 2 ^ 24 = first at *
  generalize decide (i = 0) = none
  revert none first
  set_option synthInstance.maxHeartbeats 400000 in
  set_option synthInstance.maxSize 4096 in
  decide +kernel

theorem reads_flags' (i : Nat) (hi : i < 2 ^ 32) :
    Gives Captured.program 12 [u32 i] (bool (Spec.flags i)) := by
  refine gives (args := [.num .i32 false i]) Ways.reads_flags (by decide +kernel) rfl rfl rfl
    ⟨hi, trivial⟩ ?_
  unfold Ways.reads_flags
  formulas
  rw [Nat.mod_eq_of_lt hi, show 31 = 2 ^ 5 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, show 7 = 2 ^ 3 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, show 3 = 2 ^ 2 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, Nat.and_one_is_mod]
  unfold Spec.flags Words.bool
  have small : i / 2 ^ 24 < 256 := by omega
  have b : i / 2 ^ 21 % 8 < 8 := by omega
  have c : i / 2 ^ 10 % 4 < 4 := by omega
  rw [show i / 2 ^ 21 % 2 = i / 2 ^ 21 % 8 % 2 by omega, show i / 2 ^ 10 % 2 = i / 2 ^ 10 % 4 % 2 by omega,
    show i / 2 ^ 21 % 2 ^ 3 = i / 2 ^ 21 % 8 from rfl, show i / 2 ^ 10 % 2 ^ 2 = i / 2 ^ 10 % 4 from rfl]
  simp only [Val.bool.injEq]
  generalize i / 2 ^ 24 = first at *
  generalize i / 2 ^ 21 % 8 = second at *
  generalize i / 2 ^ 10 % 4 = third at *
  -- In parts, because the kernel may use only so much memory for one.
  have parts : second = 0 ∨ second = 1 ∨ second = 2 ∨ second = 3 ∨ second = 4 ∨ second = 5 ∨ second = 6 ∨ second = 7 := by omega
  clear b
  revert first third
  set_option synthInstance.maxHeartbeats 400000 in
  set_option synthInstance.maxSize 4096 in
  rcases parts with h | h | h | h | h | h | h | h <;> subst h <;> decide +kernel

theorem is_high' (va : Nat) (hv : va < 2 ^ 64) :
    Gives Captured.program 13 [u64 va] (bool (Spec.high va)) := by
  refine gives (args := [.num .i64 false va]) Ways.is_high (by decide +kernel) rfl rfl rfl
    ⟨hv, trivial⟩ ?_
  unfold Ways.is_high
  formulas
  rw [Nat.mod_eq_of_lt hv, Nat.and_one_is_mod]
  refine same_bool ?_
  simp only [Spec.high, Bool.not_eq_true', decide_eq_true_eq, decide_eq_false_iff_not]
  omega

theorem bias' (h : Bool) : Gives Captured.program 14 [bool h] (u64 (Spec.bias h)) := by
  refine gives (args := [.bool h]) Ways.bias (by decide +kernel) rfl rfl rfl
    ⟨trivial, trivial⟩ ?_
  unfold Ways.bias
  formulas
  cases h
  · exact ⟨fun h => (nomatch h), fun _ => rfl⟩
  · exact ⟨fun _ => rfl, fun h => nomatch h⟩

theorem places' : Spec.places := by
  have end' (va : Nat) (a : Spec.address va) : Spec.high va = true ↔ 2 ^ 64 - 2 ^ 48 ≤ va := by
    unfold Spec.address at a
    simp only [Spec.high, decide_eq_true_eq]
    omega
  refine ⟨end', fun va a first => ?_, fun va a h => ?_, fun base b => ?_, fun base va vb a b same => ?_⟩
  · have e := end' va a
    unfold Spec.address at a
    unfold Spec.canonical Spec.moved Spec.bias
    cases h : Spec.high va <;> simp only [h, Bool.false_eq_true, false_iff, true_iff, ite_true, ite_false] at e ⊢ <;> omega
  · have e := (end' va a).mp h
    unfold Spec.address at a
    unfold Spec.canonical Spec.moved Spec.bias
    simp only [Bool.false_eq_true, ite_false]
    omega
  · -- The lowest addresses of both ends are too far from each other.
    unfold Spec.address Spec.canonical Spec.moved
    rcases Decidable.em (base < 2 ^ 47 ∨ 2 ^ 64 - 2 ^ 47 ≤ base) with c | c
    · exact ⟨2 ^ 64 - 2 ^ 48, by omega, by omega⟩
    · exact ⟨0, by omega, by omega⟩
  · unfold Spec.moved at same
    omega

public theorem verify : Expected.claim :=
  ⟨rfl, rfl, rfl, rfl, rfl, rfl, harmless Ways.every (by decide +kernel), register', control', index', slot', page_slot', each', halves', words', quads', is_branch', is_direct', ends', reads_flags', is_high', bias', places'⟩

end Proof
