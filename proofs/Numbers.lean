/-
What all proofs about functions of numbers have in common.

Anneal runs a function once with names in place of its arguments, and gives one result for each way through it. Here such a
result becomes a formula of natural numbers (`raw`, `truth`), which `value` and `truth_eq` prove to be the same.
-/
module
prelude
public import Trusted.MirSemantics
public import Words
public import Anneal.MirWp
public import Anneal.MirSymExec
public import Anneal.AiPcc.MirPcc
public import Init.Data.Int.Order
public import Init.PropLemmas
public import Init.Omega
public import Init.RCases
public import Init.TacticsExtra
public import Init.Data.List.Basic
public import Init.Data.Nat.Dvd
public import Init.Data.Nat.Lemmas
public import Init.Data.Nat.Bitwise.Lemmas
public import Init.Data.List.Lemmas

@[expose] public section

namespace Numbers

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Anneal.MirTotal Anneal.AiPcc

/-- How many numbers a type has, and how many of a signed type are not negative. -/
abbrev all (w : IntWidth) : Nat := intWidthModulus w
abbrev half (w : IntWidth) : Nat := intWidthHalfModulus w

/-- `>>` of a number of type `w`, which copies the sign if there is one. -/
def shr (w : IntWidth) (signed : Bool) (x n : Nat) : Nat :=
  if signed = true ∧ half w ≤ x then all w - ((all w - x - 1) >>> n + 1) else x >>> n
/-- `as` from type `w` to type `to`. -/
def recast (w : IntWidth) (signed : Bool) (to : IntWidth) (x : Nat) : Nat :=
  if signed = true ∧ half w ≤ x then all to - ((all w - x - 1) % all to + 1) else x % all to

/-- The bits of the result as a natural number. Those of a negative number are as many above `half` as it is above the least. -/
noncomputable def raw (env : SymEnv) : SymScalar → Nat
  | .lit v => v.bits.toNat
  | .var i w _ => match env i with | .scalar v => v.bits.toNat % all w | _ => 0
  | .unOp .not a => raw env a ^^^ (all a.width - 1)
  | .unOp _ _ => 0
  | .binOp .add l r => (raw env l + raw env r) % all l.width
  | .binOp .sub l r => (raw env l + (all l.width - raw env r)) % all l.width
  | .binOp .mul l r => (raw env l * raw env r) % all l.width
  | .binOp .bitAnd l r => raw env l &&& raw env r
  | .binOp .bitOr l r => raw env l ||| raw env r
  | .binOp .bitXor l r => raw env l ^^^ raw env r
  | .binOp _ _ _ => 0
  | .shift .shl l r => (raw env l <<< (raw env r % l.width.bitWidth)) % all l.width
  | .shift .shr l r => shr l.width l.signed (raw env l) (raw env r % l.width.bitWidth)
  | .shift _ _ _ => 0
  | .cast w _ a => recast a.width a.signed w (raw env a)

/-- What `raw` knows. Shifts are by unsigned numbers or by constants that are not negative. -/
noncomputable def known : SymScalar → Bool
  | .lit _ | .var _ _ _ => true
  | .unOp .not a => known a
  | .unOp _ _ => false
  | .binOp _ l r => known l && known r
  | .shift _ l r => known l && known r && (!r.signed || match r with | .lit v => Nat.blt v.bits.toNat 128 | _ => false)
  | .cast _ _ a => known a

/-- A number that is ordered as the signed or unsigned one is. -/
noncomputable def order (env : SymEnv) (e : SymScalar) : Nat :=
  if e.signed = true then (raw env e + half e.width) % all e.width else raw env e

noncomputable def truth (env : SymEnv) : SymBool → Bool
  | .lit b => b
  | .var i => match env i with | .bool b => b | _ => false
  | .not a => !truth env a
  | .bin .eq l r => truth env l == truth env r
  | .bin .ne l r => truth env l != truth env r
  | .bin .bitAnd l r => truth env l && truth env r
  | .bin .bitOr l r => truth env l || truth env r
  | .bin .bitXor l r => truth env l ^^ truth env r
  | .bin _ _ _ => false
  | .cmp .eq l r => decide (raw env l = raw env r)
  | .cmp .ne l r => !decide (raw env l = raw env r)
  | .cmp .lt l r => decide (order env l < order env r)
  | .cmp .le l r => decide (order env l ≤ order env r)
  | .cmp .gt l r => decide (order env r < order env l)
  | .cmp .ge l r => decide (order env r ≤ order env l)
  | .cmp _ _ _ => false

noncomputable def known' : SymBool → Bool
  | .lit _ | .var _ => true
  | .not a => known' a
  | .bin op l r => known' l && known' r && match op with | .eq | .ne | .bitAnd | .bitOr | .bitXor => true | _ => false
  | .cmp _ l r => known l && known r

abbrev word (w : IntWidth) (s : Bool) (n : Nat) : ScalarVal := ⟨w, s, BitVec.ofNat 128 n⟩

theorem all_pos (w : IntWidth) : 0 < all w := intWidth_modulus_pos w
theorem fits {w : IntWidth} {n : Nat} (h : n < all w) : (BitVec.ofNat 128 n).toNat = n :=
  Nat.mod_eq_of_lt (Nat.lt_of_lt_of_le h (intWidthModulus_le_pow_128 w))
theorem all_pow (w : IntWidth) : all w = 2 ^ w.bitWidth := by cases w <;> rfl

theorem word_of (w : IntWidth) (s : Bool) (b : BitVec 128) :
    (⟨w, s, truncateBitsComp w b⟩ : ScalarVal) = word w s (b.toNat % all w) := by
  rw [truncateBitsComp_eq]
  refine congrArg (ScalarVal.mk w s) (bitVec_eq_of_toNat_eq ?_)
  rw [toNat_truncateBits, fits (Nat.mod_lt _ (all_pos w))]
  rfl

theorem shift_ok {w : IntWidth} {s : Bool} {n : Nat} (h : n < all w) (hs : s = false ∨ n < 128) :
    decodeScalar (word w s n) = Int.ofNat (BitVec.ofNat 128 n).toNat := by
  cases s with
  | false => exact decodeScalar_unsigned_of_lt (by rw [fits h]; exact h)
  | true =>
    refine decodeScalar_signed_of_lt_half ?_
    rw [fits h]
    have small : n < 128 := hs.resolve_left (by decide)
    exact Nat.lt_of_lt_of_le small (by cases w <;> decide)

theorem complement {w : IntWidth} (s : Bool) {n : Nat} (h : n < all w) :
    evalUnOp .not (.scalar (word w s n)) = .ok (.scalar (word w s (n ^^^ (all w - 1)))) := by
  have m := modPow2_bitWidthComp_eq_modulus w
  rw [evalUnOp_int_not (by rw [fits h, m]; exact h), fits h, m]
  rfl

theorem value (env : SymEnv) : ∀ e : SymScalar, e.wf = true → known e = true →
    e.eval env = word e.width e.signed (raw env e) ∧ raw env e < all e.width := by
  intro e
  induction e with
  | lit v =>
    intro wf _
    have t : truncateBitsComp v.width v.bits = v.bits := (bv128BeqComp_iff _ _).mp wf
    have n : v.bits.toNat % all v.width = v.bits.toNat := by
      rw [truncateBitsComp_eq] at t
      have := congrArg BitVec.toNat t
      rwa [toNat_truncateBits] at this
    refine ⟨?_, ?_⟩
    · change (⟨v.width, v.signed, truncateBitsComp v.width v.bits⟩ : ScalarVal) = _
      rw [word_of, n]; rfl
    · change v.bits.toNat < all v.width
      rw [← n]; exact Nat.mod_lt _ (all_pos _)
  | var i w s =>
    intro _ _
    unfold SymScalar.eval raw
    cases env i with
    | scalar v => exact ⟨word_of _ _ _, Nat.mod_lt _ (all_pos _)⟩
    | _ => exact ⟨rfl, all_pos _⟩
  | unOp op a ha =>
    cases op with
    | not =>
      intro wf k
      have ⟨ea, la⟩ := ha wf k
      refine ⟨?_, ?_⟩
      rotate_left
      · have l : all a.width - 1 < all a.width := Nat.sub_lt (all_pos _) (by decide)
        change raw env a ^^^ (all a.width - 1) < all a.width
        rw [all_pow] at la l ⊢
        exact Nat.xor_lt_two_pow la l
      unfold SymScalar.eval
      rw [ea]
      dsimp only
      rw [evalUnOpComp_eq, complement a.signed la]
      rfl
    | _ => intro _ k; cases k
  | binOp op l r hl hr =>
    intro wf k
    unfold SymScalar.wf at wf
    unfold known at k
    simp only [Bool.and_eq_true] at wf k
    have ⟨el, ll⟩ := hl wf.1.1.1.1 k.1
    have ⟨er, lr⟩ := hr wf.1.1.1.2 k.2
    have w : r.width = l.width := by
      have h := wf.1.1.2; revert h
      cases l.width <;> cases r.width <;> first | (intro _; rfl) | (intro h; cases h)
    have s : r.signed = l.signed := by
      have h := wf.1.2; revert h
      cases l.signed <;> cases r.signed <;> first | (intro _; rfl) | (intro h; cases h)
    rw [w] at lr
    rw [w, s] at er
    have bl : (BitVec.ofNat 128 (raw env l)).toNat < all l.width := by rw [fits ll]; exact ll
    have br : (BitVec.ofNat 128 (raw env r)).toNat < all l.width := by rw [fits lr]; exact lr
    have both : ∀ {n}, evalBinOp op (.scalar (word l.width l.signed (raw env l))) (.scalar (word l.width l.signed (raw env r))) =
        .ok (.scalar (word l.width l.signed n)) → (SymScalar.binOp op l r).eval env = word l.width l.signed n := by
      intro n h
      unfold SymScalar.eval
      rw [el, er]
      dsimp only
      rw [evalBinOpComp_eq, h]
    have cut : ∀ {n}, n < all l.width → truncateBits l.width (BitVec.ofNat 128 n) = BitVec.ofNat 128 n := fun h =>
      truncateBits_of_toNat_lt (by rw [fits h]; exact h)
    have p := all_pow l.width
    cases op with
    | add =>
      refine ⟨both ?_, Nat.mod_lt _ (all_pos _)⟩
      cases e : l.signed with
      | false => rw [evalBinOp_add_unsigned_eq _ bl br, fits ll, fits lr]; rfl
      | true => rw [evalBinOp_add_signed_eq _ bl br, fits ll, fits lr]; rfl
    | sub =>
      refine ⟨both ?_, Nat.mod_lt _ (all_pos _)⟩
      cases e : l.signed with
      | false => rw [evalBinOp_sub_unsigned_eq _ bl br, fits ll, fits lr]; rfl
      | true => rw [evalBinOp_sub_signed_eq _ bl br, fits ll, fits lr]; rfl
    | mul =>
      refine ⟨both ?_, Nat.mod_lt _ (all_pos _)⟩
      cases e : l.signed with
      | false => rw [evalBinOp_mul_unsigned_eq _ bl br, fits ll, fits lr]; rfl
      | true => rw [evalBinOp_mul_signed_eq _ bl br, fits ll, fits lr]; rfl
    | bitAnd =>
      have h : raw env l &&& raw env r < all l.width := Nat.lt_of_le_of_lt Nat.and_le_left ll
      refine ⟨both ?_, h⟩
      rw [evalBinOp_bitAnd_eq _ _ _ _ bl br, fits ll, fits lr]
      exact congrArg (fun b => Except.ok (Val.scalar ⟨_, _, b⟩)) (cut h)
    | bitOr =>
      have h : raw env l ||| raw env r < all l.width := by rw [p] at ll lr ⊢; exact Nat.or_lt_two_pow ll lr
      refine ⟨both ?_, h⟩
      rw [evalBinOp_bitOr_eq _ _ _ _ bl br, fits ll, fits lr]
      exact congrArg (fun b => Except.ok (Val.scalar ⟨_, _, b⟩)) (cut h)
    | bitXor =>
      have h : raw env l ^^^ raw env r < all l.width := by rw [p] at ll lr ⊢; exact Nat.xor_lt_two_pow ll lr
      refine ⟨both ?_, h⟩
      rw [evalBinOp_bitXor_eq _ _ _ _ bl br, fits ll, fits lr]
      exact congrArg (fun b => Except.ok (Val.scalar ⟨_, _, b⟩)) (cut h)
    | _ => cases wf.2
  | shift op l r hl hr =>
    intro wf k
    unfold SymScalar.wf at wf
    unfold known at k
    simp only [Bool.and_eq_true] at wf k
    have ⟨el, ll⟩ := hl wf.1.1 k.1.1
    have ⟨er, lr⟩ := hr wf.1.2 k.1.2
    have bl : (BitVec.ofNat 128 (raw env l)).toNat < all l.width := by rw [fits ll]; exact ll
    have d : decodeScalar (word r.width r.signed (raw env r)) = Int.ofNat (BitVec.ofNat 128 (raw env r)).toNat := by
      refine shift_ok lr ?_
      have h := k.2
      cases e : r.signed with
      | false => exact Or.inl rfl
      | true =>
        rw [e] at h
        cases r with
        | lit v => exact Or.inr (Nat.blt_eq.mp h)
        | _ => cases h
    have both : ∀ {n}, evalBinOp op (.scalar (word l.width l.signed (raw env l))) (.scalar (word r.width r.signed (raw env r))) =
        .ok (.scalar (word l.width l.signed n)) → (SymScalar.shift op l r).eval env = word l.width l.signed n := by
      intro n h
      unfold SymScalar.eval
      rw [el, er]
      dsimp only
      rw [evalBinOpComp_eq, h]
    cases op with
    | shl =>
      refine ⟨both ?_, Nat.mod_lt _ (all_pos _)⟩
      cases e : l.signed with
      | false => rw [evalBinOp_shl_unsigned_of_decode_eq _ _ _ bl d, fits ll, fits lr]; rfl
      | true => rw [evalBinOp_shl_signed_of_decode_eq _ _ _ bl d, fits ll, fits lr]; rfl
    | shr =>
      have h : raw env (.shift .shr l r) < all l.width := by
        change (if l.signed = true ∧ half l.width ≤ raw env l then _ else _) < _
        split
        · exact Nat.sub_lt (all_pos _) (Nat.succ_pos _)
        · exact Nat.lt_of_le_of_lt (Nat.shiftRight_le _ _) ll
      refine ⟨both ?_, h⟩
      change _ = Except.ok (Val.scalar (word _ _ (if l.signed = true ∧ half l.width ≤ raw env l then _ else _)))
      cases e : l.signed with
      | false =>
        rw [evalBinOp_shr_unsigned_of_decode_eq _ _ _ bl d, fits ll, fits lr, ite_eq_right (fun h => by cases h.1)]; rfl
      | true =>
        rw [evalBinOp_shr_signed_eq _ _ _ bl d, fits ll, fits lr]
        cases Nat.lt_or_ge (raw env l) (half l.width) with
        | inl h => rw [ite_eq_left h, ite_eq_right (fun c => Nat.not_le_of_gt h c.2)]; rfl
        | inr h => rw [ite_eq_right (Nat.not_lt_of_ge h), ite_eq_left ⟨rfl, h⟩]; rfl
    | _ => cases wf.2
  | cast w s a ha =>
    intro wf k
    have ⟨ea, la⟩ := ha wf k
    have ba : (BitVec.ofNat 128 (raw env a)).toNat < all a.width := by rw [fits la]; exact la
    have one : ∀ {n}, evalIntToIntCast (.scalar (word a.width a.signed (raw env a))) (.int w s) =
        .ok (.scalar (word w s n)) → (SymScalar.cast w s a).eval env = word w s n := by
      intro n h
      unfold SymScalar.eval
      rw [ea]
      dsimp only
      rw [evalIntToIntCastComp_eq, h]
    have h : raw env (.cast w s a) < all w := by
      change (if a.signed = true ∧ half a.width ≤ raw env a then _ else _) < _
      split
      · exact Nat.sub_lt (all_pos _) (Nat.succ_pos _)
      · exact Nat.mod_lt _ (all_pos _)
    refine ⟨one ?_, h⟩
    change _ = Except.ok (Val.scalar (word _ _ (if a.signed = true ∧ half a.width ≤ raw env a then _ else _)))
    cases e : a.signed with
    | false =>
      rw [evalIntToIntCast_unsigned, fits la, ite_eq_right (fun h => by cases h.1)]
      exact congrArg (fun n => Except.ok (Val.scalar (word w s (n % all w)))) (Nat.mod_eq_of_lt la)
    | true =>
      cases Nat.lt_or_ge (raw env a) (half a.width) with
      | inl l =>
        rw [evalIntToIntCast_signed_of_nonneg _ _ _ (by rw [fits la]; exact l), ite_eq_right (fun c => Nat.not_le_of_gt l c.2)]
        refine congrArg (fun b => Except.ok (Val.scalar ⟨w, s, b⟩)) (bitVec_eq_of_toNat_eq ?_)
        rw [toNat_truncateBits, fits la, fits (Nat.mod_lt _ (all_pos w))]
        rfl
      | inr g =>
        rw [evalIntToIntCast_signed_of_neg _ _ _ (by rw [fits la]; exact g) ba, fits la, ite_eq_left ⟨rfl, g⟩]; rfl

theorem same_types {l r : SymScalar} (w : intWidthBeqComp l.width r.width = true) (s : boolBeqComp l.signed r.signed = true) :
    r.width = l.width ∧ r.signed = l.signed := by
  refine ⟨?_, ?_⟩
  · revert w; cases l.width <;> cases r.width <;> first | (intro _; rfl) | (intro h; cases h)
  · revert s; cases l.signed <;> cases r.signed <;> first | (intro _; rfl) | (intro h; cases h)

theorem turned {m h x : Nat} (p : m = 2 * h) (l : x < m) : (x + h) % m = if x < h then x + h else x - h := by
  split
  · exact Nat.mod_eq_of_lt (by omega)
  · rw [show x + h = (x - h) + m by omega, Nat.add_mod_right]; exact Nat.mod_eq_of_lt (by omega)

theorem truth_eq (env : SymEnv) : ∀ e : SymBool, e.wf = true → known' e = true → e.eval env = truth env e := by
  intro e
  induction e with
  | lit _ => intros; rfl
  | var _ => intros; rfl
  | not a h => intro wf k; unfold SymBool.eval truth; rw [h wf k]
  | bin op l r hl hr =>
    intro wf k
    unfold SymBool.wf at wf
    unfold known' at k
    simp only [Bool.and_eq_true] at wf k
    unfold SymBool.eval
    rw [hl wf.1.1 k.1.1, hr wf.1.2 k.1.2, evalBinOpComp_eq]
    cases op with
    | eq => change _ = (truth env l == truth env r); cases truth env l <;> cases truth env r <;> rfl
    | ne => change _ = (truth env l != truth env r); cases truth env l <;> cases truth env r <;> rfl
    | bitAnd => change _ = (truth env l && truth env r); cases truth env l <;> cases truth env r <;> rfl
    | bitOr => change _ = (truth env l || truth env r); cases truth env l <;> cases truth env r <;> rfl
    | bitXor => change _ = (truth env l ^^ truth env r); cases truth env l <;> cases truth env r <;> rfl
    | _ => exact absurd k.2 (by decide)
  | cmp op l r =>
    intro wf k
    unfold SymBool.wf at wf
    unfold known' at k
    simp only [Bool.and_eq_true] at wf k
    have ⟨w, s⟩ := same_types wf.1.1.2 wf.1.2
    have ⟨el, ll⟩ := value env l wf.1.1.1.1 k.1
    have ⟨er, lr⟩ := value env r wf.1.1.1.2 k.2
    rw [w] at lr
    rw [w, s] at er
    have bl : (BitVec.ofNat 128 (raw env l)).toNat < all l.width := by rw [fits ll]; exact ll
    have br : (BitVec.ofNat 128 (raw env r)).toNat < all l.width := by rw [fits lr]; exact lr
    have lt : ∀ {a b : Nat}, a < all l.width → b < all l.width →
        (decodeScalar (word l.width l.signed a) < decodeScalar (word l.width l.signed b) ↔
          (if l.signed = true then (a + half l.width) % all l.width else a) <
          (if l.signed = true then (b + half l.width) % all l.width else b)) := by
      intro a b ha hb
      have ca : (BitVec.ofNat 128 a).toNat < all l.width := by rw [fits ha]; exact ha
      have cb : (BitVec.ofNat 128 b).toNat < all l.width := by rw [fits hb]; exact hb
      cases l.signed with
      | false =>
        rw [decodeScalar_unsigned_of_lt ca, decodeScalar_unsigned_of_lt cb, fits ha, fits hb]
        exact Int.ofNat_lt
      | true =>
        rw [decodeScalar_signed_lt_iff ca cb, fits ha, fits hb]
        exact Iff.rfl
    have eq : decodeScalar (word l.width l.signed (raw env l)) = decodeScalar (word l.width l.signed (raw env r)) ↔
        raw env l = raw env r := by
      refine ⟨fun h => ?_, fun h => by rw [h]⟩
      have a := lt ll lr
      have b := lt lr ll
      rw [h] at a b
      have a := mt a.mpr (Int.lt_irrefl _)
      have b := mt b.mpr (Int.lt_irrefl _)
      have e := Nat.le_antisymm (Nat.le_of_not_lt b) (Nat.le_of_not_lt a)
      have p : all l.width = 2 * half l.width := by cases l.width <;> rfl
      revert e
      cases l.signed with
      | false => exact fun e => e
      | true =>
        intro e
        rw [ite_eq_left rfl, ite_eq_left rfl] at e
        rw [turned p ll, turned p lr] at e
        split at e <;> split at e <;> omega
    have c := evalBinOp_cmp_eq l.width l.signed (BitVec.ofNat 128 (raw env l)) (BitVec.ofNat 128 (raw env r))
    unfold SymBool.eval
    rw [el, er, evalBinOpComp_eq]
    have o : order env r = if l.signed = true then (raw env r + half l.width) % all l.width else raw env r := by
      unfold order; rw [w, s]
    have e' := lt ll lr
    have r' := lt lr ll
    rw [← o] at e' r'
    change _ ↔ order env l < order env r at e'
    change _ ↔ order env r < order env l at r'
    have le : ∀ {a b : Int} {x y : Nat}, (b < a ↔ y < x) → (a ≤ b ↔ x ≤ y) := fun h =>
      ⟨fun i => Nat.le_of_not_lt (fun j => Int.not_lt.mpr i (h.mpr j)), fun i => Int.not_lt.mp (fun j => Nat.not_lt.mpr i (h.mp j))⟩
    cases op with
    | eq => rw [c.1]; exact Bool.eq_iff_iff.mpr (beq_iff_eq.trans (eq.trans decide_eq_true_iff.symm))
    | ne =>
      rw [c.2.1]
      exact congrArg not (Bool.eq_iff_iff.mpr (beq_iff_eq.trans (eq.trans decide_eq_true_iff.symm)))
    | lt => rw [c.2.2.1]; exact decide_eq_decide.mpr e'
    | le => rw [c.2.2.2.1]; exact decide_eq_decide.mpr (le r')
    | gt => rw [c.2.2.2.2.1]; exact decide_eq_decide.mpr r'
    | ge => rw [c.2.2.2.2.2]; exact decide_eq_decide.mpr (le e')
    | _ => exact absurd wf.2 (by decide)

/-- An argument, which has a name of its own while a function runs. -/
inductive Arg where
  | num (w : IntWidth) (s : Bool) (n : Nat)
  | bool (b : Bool)
def Arg.val : Arg → Val | .num w s n => .scalar (word w s n) | .bool b => .bool b
def Arg.type : Arg → MirTy | .num w s _ => .int w s | .bool _ => .bool
def Arg.ok : Arg → Prop | .num w _ n => n < all w | .bool _ => True
def name (i : Nat) : MirTy → SymVal | .int w s => .scalar (.var i w s) | _ => .bool (.var i)
def names : Nat → List MirTy → List SymVal
  | _, [] => []
  | i, t :: l => name i t :: names (i + 1) l
def allOk : List Arg → Prop
  | [] => True
  | a :: l => a.ok ∧ allOk l

/-- The values that the names stand for. -/
def values : List Arg → SymEnv
  | [], _ => .bool false
  | a :: _, 0 => a.val
  | _ :: l, i + 1 => values l i

theorem names_eval (env : SymEnv) : ∀ (l : List Arg) (i : Nat), allOk l → (∀ k, k < l.length → env (i + k) = values l k) →
    (names i (l.map Arg.type)).map (SymVal.eval env) = l.map Arg.val
  | [], _, _, _ => rfl
  | a :: l, i, ok, h => by
    have first : env i = a.val := h 0 (Nat.succ_pos _)
    have rest := names_eval env l (i + 1) ok.2 (fun k lt => by
      have := h (k + 1) (Nat.succ_lt_succ lt)
      rw [show i + 1 + k = i + (k + 1) by omega]; exact this)
    change (name i a.type).eval env :: (names (i + 1) (l.map Arg.type)).map (SymVal.eval env) = a.val :: l.map Arg.val
    rw [rest]
    refine congrArg (· :: _) ?_
    cases a with
    | bool b => change Val.bool (match env i with | .bool b => b | _ => false) = _; rw [first]; rfl
    | num w s n =>
      change Val.scalar (match env i with | .scalar v => ⟨w, s, truncateBitsComp w v.bits⟩ | _ => _) = _
      rw [first]
      change Val.scalar ⟨w, s, truncateBitsComp w (BitVec.ofNat 128 n)⟩ = _
      rw [word_of, fits ok.1, Nat.mod_eq_of_lt ok.1]; rfl

theorem args_match : ∀ l : List Arg, allOk l → checkArgsMatch (l.map Arg.val) (l.map Arg.type) = true
  | [], _ => rfl
  | a :: l, ok => by
    refine checkArgsMatch_cons_iff.mpr ⟨a.val, l.map Arg.val, rfl, ?_, args_match l ok.2⟩
    cases a with
    | bool b => exact checkVal_bool_iff.mpr ⟨b, rfl⟩
    | num w s n => exact checkVal_int_iff.mpr ⟨_, rfl, truncateBits_of_toNat_lt (by rw [fits ok.1]; exact ok.1)⟩

/-- What a way through a function returns, if it is taken. -/
noncomputable def says (env : SymEnv) (want : Val) (way : SymBool × SymVal) : Prop :=
  truth env way.1 = true → match way.2 with
    | .conc v => v = want
    | .scalar e => Val.scalar (word e.width e.signed (raw env e)) = want
    | .bool b => Val.bool (truth env b) = want
    | .pair _ _ => False

noncomputable def fine : SymBool × SymVal → Bool
  | (c, v) => c.wf && known' c && match v with
    | .conc _ => true
    | .scalar e => e.wf && known e
    | .bool b => b.wf && known' b
    | .pair _ _ => false

theorem says_eval {env : SymEnv} {want : Val} {way : SymBool × SymVal} (f : fine way = true) (s : says env want way)
    (t : way.1.eval env = true) : way.2.eval env = want := by
  have ⟨c, v⟩ := way
  unfold fine at f
  unfold says at s
  simp only [Bool.and_eq_true] at f
  rw [truth_eq env c f.1.1 f.1.2] at t
  have s := s t
  cases v with
  | conc _ => exact s
  | scalar e =>
    have f := f.2
    simp only [Bool.and_eq_true] at f
    exact (congrArg Val.scalar (value env e f.1 f.2).1).trans s
  | bool b =>
    have f := f.2
    simp only [Bool.and_eq_true] at f
    exact (congrArg Val.bool (truth_eq env b f.1 f.2)).trans s
  | pair _ _ => exact s.elim

/-- All ways through a function return `want`, when they are taken. -/
noncomputable def allSay (env : SymEnv) (want : Val) : List (SymBool × SymVal) → Prop
  | [] => True
  | way :: l => says env want way ∧ allSay env want l

theorem one_says {env : SymEnv} {want : Val} {way : SymBool × SymVal} :
    ∀ {l : List (SymBool × SymVal)}, allSay env want l → way ∈ l → says env want way
  | _ :: _, h, .head _ => h.1
  | _ :: _, h, .tail _ m => one_says h.2 m

/-! Whether two ways are the same. Only the kernel compares them, because all the rest of Lean takes too long. -/

def widths : List IntWidth := [.i8, .i16, .i32, .i64, .i128]
def ops : List BinOp :=
  [.add, .addUnchecked, .addWithOverflow, .sub, .subUnchecked, .subWithOverflow, .mul, .mulUnchecked, .mulWithOverflow, .div, .rem, .bitXor, .bitAnd,
    .bitOr, .shl, .shlUnchecked, .shr, .shrUnchecked, .eq, .lt, .le, .ne, .ge, .gt, .cmp]
def unOps : List UnOp := [.not, .neg]
theorem width_at (w : IntWidth) : widths.getD w.ctorIdx .isize = w := by cases w <;> rfl
theorem op_at (o : BinOp) : ops.getD o.ctorIdx .offset = o := by cases o <;> rfl
theorem unOp_at (o : UnOp) : unOps.getD o.ctorIdx .ptrMetadata = o := by cases o <;> rfl

def sameWidth (a b : IntWidth) : Bool := a.ctorIdx == b.ctorIdx
def sameOp (a b : BinOp) : Bool := a.ctorIdx == b.ctorIdx
def sameUnOp (a b : UnOp) : Bool := a.ctorIdx == b.ctorIdx
theorem sameWidth_eq {a b : IntWidth} (h : sameWidth a b = true) : a = b := by rw [← width_at a, eq_of_beq h, width_at]
theorem sameOp_eq {a b : BinOp} (h : sameOp a b = true) : a = b := by rw [← op_at a, eq_of_beq h, op_at]
theorem sameUnOp_eq {a b : UnOp} (h : sameUnOp a b = true) : a = b := by rw [← unOp_at a, eq_of_beq h, unOp_at]

def sameLit (a b : ScalarVal) : Bool := sameWidth a.width b.width && a.signed == b.signed && a.bits.toNat == b.bits.toNat
theorem sameLit_eq : ∀ {a b : ScalarVal}, sameLit a b = true → a = b
  | ⟨_, _, _⟩, ⟨_, _, _⟩, h => by
    unfold sameLit at h
    simp only [Bool.and_eq_true] at h
    rw [show _ = _ from sameWidth_eq h.1.1, show _ = _ from eq_of_beq h.1.2, show _ = _ from bitVec_eq_of_toNat_eq (eq_of_beq h.2)]

def sameNum : SymScalar → SymScalar → Bool
  | .lit a, .lit b => sameLit a b
  | .var i w s, .var j v t => i == j && sameWidth w v && s == t
  | .unOp o a, .unOp q b => sameUnOp o q && sameNum a b
  | .binOp o a b, .binOp q c d => sameOp o q && sameNum a c && sameNum b d
  | .shift o a b, .shift q c d => sameOp o q && sameNum a c && sameNum b d
  | .cast w s a, .cast v t b => sameWidth w v && s == t && sameNum a b
  | _, _ => false
theorem sameNum_eq {a b : SymScalar} (h : sameNum a b = true) : a = b := by
  induction a generalizing b with
  | lit a => cases b <;> first | cases h | exact congrArg _ (sameLit_eq h)
  | var i w s =>
    cases b <;> first | cases h | skip
    simp only [sameNum, Bool.and_eq_true] at h
    rw [eq_of_beq h.1.1, sameWidth_eq h.1.2, eq_of_beq h.2]
  | unOp o a one =>
    cases b <;> first | cases h | skip
    simp only [sameNum, Bool.and_eq_true] at h
    rw [sameUnOp_eq h.1, one h.2]
  | binOp o x y one two =>
    cases b <;> first | cases h | skip
    simp only [sameNum, Bool.and_eq_true] at h
    rw [sameOp_eq h.1.1, one h.1.2, two h.2]
  | shift o x y one two =>
    cases b <;> first | cases h | skip
    simp only [sameNum, Bool.and_eq_true] at h
    rw [sameOp_eq h.1.1, one h.1.2, two h.2]
  | cast w s a one =>
    cases b <;> first | cases h | skip
    simp only [sameNum, Bool.and_eq_true] at h
    rw [sameWidth_eq h.1.1, eq_of_beq h.1.2, one h.2]

def sameTruth : SymBool → SymBool → Bool
  | .lit a, .lit b => a == b
  | .var i, .var j => i == j
  | .not a, .not b => sameTruth a b
  | .bin o a b, .bin q c d => sameOp o q && sameTruth a c && sameTruth b d
  | .cmp o a b, .cmp q c d => sameOp o q && sameNum a c && sameNum b d
  | _, _ => false
theorem sameTruth_eq {a b : SymBool} (h : sameTruth a b = true) : a = b := by
  induction a generalizing b with
  | lit a => cases b <;> first | cases h | exact congrArg _ (eq_of_beq h)
  | var a => cases b <;> first | cases h | exact congrArg _ (eq_of_beq h)
  | not a one => cases b <;> first | cases h | exact congrArg _ (one h)
  | bin o x y one two =>
    cases b <;> first | cases h | skip
    simp only [sameTruth, Bool.and_eq_true] at h
    rw [sameOp_eq h.1.1, one h.1.2, two h.2]
  | cmp o x y =>
    cases b <;> first | cases h | skip
    simp only [sameTruth, Bool.and_eq_true] at h
    rw [sameOp_eq h.1.1, sameNum_eq h.1.2, sameNum_eq h.2]

def sameWay : SymBool × SymVal → SymBool × SymVal → Bool
  | (c, .scalar a), (d, .scalar b) => sameTruth c d && sameNum a b
  | (c, .bool a), (d, .bool b) => sameTruth c d && sameTruth a b
  | (c, .conc (.scalar a)), (d, .conc (.scalar b)) => sameTruth c d && sameLit a b
  | (c, .conc (.bool a)), (d, .conc (.bool b)) => sameTruth c d && a == b
  | _, _ => false
def sameWays : List (SymBool × SymVal) → List (SymBool × SymVal) → Bool
  | [], [] => true
  | a :: l, b :: m => sameWay a b && sameWays l m
  | _, _ => false

theorem sameWay_eq {a b : SymBool × SymVal} (h : sameWay a b = true) : a = b := by
  unfold sameWay at h
  split at h
  all_goals first
    | (simp only [Bool.and_eq_true] at h
       first
         | rw [sameTruth_eq h.1, sameNum_eq h.2]
         | rw [sameTruth_eq h.1, sameTruth_eq h.2]
         | rw [sameTruth_eq h.1, sameLit_eq h.2]
         | rw [sameTruth_eq h.1, eq_of_beq h.2])
    | cases h
theorem sameWays_eq : ∀ {l m : List (SymBool × SymVal)}, sameWays l m = true → l = m
  | [], [], _ => rfl
  | a :: l, b :: m, h => by
    have h := Bool.and_eq_true_iff.mp h
    rw [sameWay_eq h.1, sameWays_eq h.2]
  | [], _ :: _, h | _ :: _, [], h => by cases h

/-- Whether these are the ways through a function, and nothing in them is unknown here. -/
noncomputable def goes (body : Body) (ways : List (SymBool × SymVal)) : Bool :=
  ways.all fine && !bodyHasAnyCall body &&
    match symRunPaths body 200 (.lit true) (symEntry body (names 0 ((body.locals.drop 1).take body.argumentCount))) with
    | some found => sameWays found ways
    | none => false

/-- A function returns `want` when all ways through it say so. -/
theorem gives {p : Program} {id : DefId} {body : Body} {args : List Arg} {want : Val} (ways : List (SymBool × SymVal))
    (run : goes body ways = true) (found : Trusted.MirSemantics.getElem? p.bodies id = some body)
    (admitted : BodyStaticAdmitted p body = true) (types : (body.locals.drop 1).take body.argumentCount = args.map Arg.type)
    (ok : allOk args) (say : allSay (values args) want ways) :
    Behavior (entryProgForBody p id) { args := args.map Arg.val } (.returned ⟨want, ⟨[]⟩⟩) := by
  unfold goes at run
  simp only [Bool.and_eq_true, Bool.not_eq_true'] at run
  have ran : symRunPaths body 200 (.lit true) (symEntry body (names 0 (args.map Arg.type))) = some ways := by
    have h := run.2
    rw [types] at h
    split at h
    · rename_i e; rw [e, sameWays_eq h]
    · cases h
  have ⟨way, taken, holds, result⟩ := symRunPaths_sound rfl ran (values args) rfl
  rw [symEntry_toState, names_eval _ args 0 ok (fun k _ => by rw [Nat.zero_add]),
    says_eval (List.all_eq_true.mp run.1.1 way taken) (one_says say taken) holds] at result
  exact behavior_of_returns found admitted (by unfold ValidEntryArgs; rw [types]; exact args_match args ok) (executes_returns result) run.1.2

/-! Formulas are written as in Rust: `a32 0` is the first argument if it is a `u32`, and `c32 1` is the constant 1. -/
abbrev abool (i : Nat) : SymBool := .var i
abbrev a8 (i : Nat) : SymScalar := .var i .i8 false
abbrev a16 (i : Nat) : SymScalar := .var i .i16 false
abbrev a32 (i : Nat) : SymScalar := .var i .i32 false
abbrev a64 (i : Nat) : SymScalar := .var i .i64 false
abbrev a128 (i : Nat) : SymScalar := .var i .i128 false
abbrev asize (i : Nat) : SymScalar := .var i .isize false
abbrev as32 (i : Nat) : SymScalar := .var i .i32 true
abbrev as64 (i : Nat) : SymScalar := .var i .i64 true
abbrev c8 (n : Nat) : SymScalar := .lit (word .i8 false n)
abbrev c16 (n : Nat) : SymScalar := .lit (word .i16 false n)
abbrev c32 (n : Nat) : SymScalar := .lit (word .i32 false n)
abbrev c64 (n : Nat) : SymScalar := .lit (word .i64 false n)
abbrev c128 (n : Nat) : SymScalar := .lit (word .i128 false n)
abbrev csize (n : Nat) : SymScalar := .lit (word .isize false n)
abbrev cs32 (n : Nat) : SymScalar := .lit (word .i32 true n)
abbrev cs64 (n : Nat) : SymScalar := .lit (word .i64 true n)

instance : Add SymScalar := ⟨.binOp .add⟩
instance : Sub SymScalar := ⟨.binOp .sub⟩
instance : Mul SymScalar := ⟨.binOp .mul⟩
instance : AndOp SymScalar := ⟨.binOp .bitAnd⟩
instance : OrOp SymScalar := ⟨.binOp .bitOr⟩
instance : XorOp SymScalar := ⟨.binOp .bitXor⟩
instance : ShiftLeft SymScalar := ⟨.shift .shl⟩
instance : ShiftRight SymScalar := ⟨.shift .shr⟩
instance : Complement SymScalar := ⟨.unOp .not⟩
infix:50 " =. " => SymBool.cmp BinOp.eq
infix:50 " ≠. " => SymBool.cmp BinOp.ne
infix:50 " <. " => SymBool.cmp BinOp.lt
infix:50 " ≤. " => SymBool.cmp BinOp.le
infix:50 " >. " => SymBool.cmp BinOp.gt
infix:50 " ≥. " => SymBool.cmp BinOp.ge
infixl:35 " &&. " => SymBool.bin BinOp.bitAnd
infixl:30 " ||. " => SymBool.bin BinOp.bitOr
infix:40 " ==. " => SymBool.bin BinOp.eq
infix:40 " !=. " => SymBool.bin BinOp.ne
prefix:max "!." => SymBool.not

section
variable (env : SymEnv) (a b : SymScalar)
theorem raw_add : raw env (a + b) = (raw env a + raw env b) % all a.width := rfl
theorem raw_sub : raw env (a - b) = (raw env a + (all a.width - raw env b)) % all a.width := rfl
theorem raw_mul : raw env (a * b) = (raw env a * raw env b) % all a.width := rfl
theorem raw_and : raw env (a &&& b) = raw env a &&& raw env b := rfl
theorem raw_or : raw env (a ||| b) = raw env a ||| raw env b := rfl
theorem raw_xor : raw env (a ^^^ b) = raw env a ^^^ raw env b := rfl
theorem raw_not : raw env (~~~a) = raw env a ^^^ (all a.width - 1) := rfl
theorem raw_shl : raw env (a <<< b) = (raw env a <<< (raw env b % a.width.bitWidth)) % all a.width := rfl
theorem raw_shr : raw env (a >>> b) = shr a.width a.signed (raw env a) (raw env b % a.width.bitWidth) := rfl
theorem raw_cast (w : IntWidth) (s : Bool) : raw env (.cast w s a) = recast a.width a.signed w (raw env a) := rfl
theorem raw_const (w : IntWidth) (s : Bool) (n : Nat) (h : n < 2 ^ 128) : raw env (.lit (word w s n)) = n := Nat.mod_eq_of_lt h
theorem truth_lit (b : Bool) : truth env (.lit b) = b := rfl
theorem truth_not (a : SymBool) : truth env (.not a) = !truth env a := rfl
theorem truth_and (a b : SymBool) : truth env (a &&. b) = (truth env a && truth env b) := rfl
theorem truth_or (a b : SymBool) : truth env (a ||. b) = (truth env a || truth env b) := rfl
theorem truth_same (a b : SymBool) : truth env (a ==. b) = (truth env a == truth env b) := rfl
theorem truth_other (a b : SymBool) : truth env (a !=. b) = (truth env a != truth env b) := rfl
theorem truth_eq' : truth env (a =. b) = decide (raw env a = raw env b) := rfl
theorem truth_ne : truth env (a ≠. b) = !decide (raw env a = raw env b) := rfl
theorem truth_lt : truth env (a <. b) = decide (order env a < order env b) := rfl
theorem truth_le : truth env (a ≤. b) = decide (order env a ≤ order env b) := rfl
theorem truth_gt : truth env (a >. b) = decide (order env b < order env a) := rfl
theorem truth_ge : truth env (a ≥. b) = decide (order env b ≤ order env a) := rfl
theorem type_add : (a + b).width = a.width ∧ (a + b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_sub : (a - b).width = a.width ∧ (a - b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_mul : (a * b).width = a.width ∧ (a * b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_and : (a &&& b).width = a.width ∧ (a &&& b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_or : (a ||| b).width = a.width ∧ (a ||| b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_xor : (a ^^^ b).width = a.width ∧ (a ^^^ b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_not : (~~~a).width = a.width ∧ (~~~a).signed = a.signed := ⟨rfl, rfl⟩
theorem type_shl : (a <<< b).width = a.width ∧ (a <<< b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_shr : (a >>> b).width = a.width ∧ (a >>> b).signed = a.signed := ⟨rfl, rfl⟩
theorem type_cast (w : IntWidth) (s : Bool) : (SymScalar.cast w s a).width = w ∧ (SymScalar.cast w s a).signed = s := ⟨rfl, rfl⟩
theorem type_const (w : IntWidth) (s : Bool) (n : Nat) : (SymScalar.lit (word w s n)).width = w ∧ (SymScalar.lit (word w s n)).signed = s :=
  ⟨rfl, rfl⟩
theorem type_var (i : Nat) (w : IntWidth) (s : Bool) : (SymScalar.var i w s).width = w ∧ (SymScalar.var i w s).signed = s := ⟨rfl, rfl⟩
end

theorem raw_first (w : IntWidth) (s s' : Bool) (n : Nat) (l : List Arg) :
    raw (values (.num w s n :: l)) (.var 0 w s') = n % all w := by
  change n % 2 ^ 128 % all w = _
  exact Nat.mod_mod_of_dvd _ (Nat.dvd_of_mod_eq_zero (intWidthModulus_dvd_pow_128 w))
theorem raw_next (a : Arg) (l : List Arg) (i : Nat) (w : IntWidth) (s : Bool) :
    raw (values (a :: l)) (.var (i + 1) w s) = raw (values l) (.var i w s) := rfl
theorem truth_first (b : Bool) (l : List Arg) : truth (values (.bool b :: l)) (.var 0) = b := rfl
theorem truth_next (a : Arg) (l : List Arg) (i : Nat) : truth (values (a :: l)) (.var (i + 1)) = truth (values l) (.var i) := rfl

theorem all8 : all .i8 = 2 ^ 8 := rfl
theorem all16 : all .i16 = 2 ^ 16 := rfl
theorem all32 : all .i32 = 2 ^ 32 := rfl
theorem all64 : all .i64 = 2 ^ 64 := rfl
theorem all128 : all .i128 = 2 ^ 128 := rfl
theorem allsize : all .isize = 2 ^ 64 := rfl
theorem bits8 : IntWidth.bitWidth .i8 = 8 := rfl
theorem bits16 : IntWidth.bitWidth .i16 = 16 := rfl
theorem bits32 : IntWidth.bitWidth .i32 = 32 := rfl
theorem bits64 : IntWidth.bitWidth .i64 = 64 := rfl
theorem bits128 : IntWidth.bitWidth .i128 = 128 := rfl
theorem bitssize : IntWidth.bitWidth .isize = 64 := rfl

theorem half32 : half .i32 = 2 ^ 31 := rfl
theorem half64 : half .i64 = 2 ^ 63 := rfl

theorem shr_plain (w : IntWidth) (x n : Nat) : shr w false x n = x / 2 ^ n :=
  (ite_eq_right (fun h => by cases h.1)).trans (Nat.shiftRight_eq_div_pow _ _)
theorem recast_plain (w to : IntWidth) (x : Nat) : recast w false to x = x % all to := ite_eq_right (fun h => by cases h.1)

/-- The same number, so the same value. -/
theorem same_word {w : IntWidth} {s : Bool} {a b : Nat} (h : a = b) : Val.scalar (word w s a) = .scalar (word w s b) := by rw [h]
theorem same_bool {a b : Bool} (h : a = true ↔ b = true) : Val.bool a = .bool b := congrArg Val.bool (Bool.eq_iff_iff.mpr h)

/-- The formulas of a function as terms of natural numbers. -/
macro "formulas" : tactic => `(tactic|
  simp (decide := true) only [allSay, says, truth_first, truth_next, truth_lit, truth_not, truth_and, truth_or, truth_same, truth_other,
    truth_eq', truth_ne, truth_lt, truth_le, truth_gt, truth_ge, order, raw_const, raw_first, raw_next, raw_add, raw_sub, raw_mul,
    raw_and, raw_or, raw_xor, raw_not, raw_shl, raw_shr, raw_cast, type_add, type_sub, type_mul, type_and, type_or, type_xor, type_not,
    type_shl, type_shr, type_cast, type_const, type_var, all8, all16, all32, all64, all128, allsize, half32, half64, bits8, bits16, bits32, bits64, bits128,
    bitssize, shr_plain, recast_plain, and_true, true_and, forall_const, false_implies, Bool.false_eq_true, ite_false, ite_true, Nat.shiftLeft_eq, Nat.reduceMod])

/-! ### Arithmetic of bits -/

theorem ones {n w : Nat} (h : n < w) : (1 * 2 ^ n % 2 ^ w + (2 ^ w - 1)) % 2 ^ w = 2 ^ n - 1 := by
  have p := Nat.two_pow_pos n
  have l := Nat.pow_lt_pow_right (a := 2) (by decide) h
  rw [Nat.one_mul, Nat.mod_eq_of_lt l, show 2 ^ n + (2 ^ w - 1) = (2 ^ n - 1) + 2 ^ w by omega, Nat.add_mod_right]
  exact Nat.mod_eq_of_lt (by omega)

/-- A shift to the left and back again leaves the low `n` bits, and copies the sign. -/
theorem there_and_back (w : IntWidth) {n : Nat} (v : Nat) (h : 0 < n) (l : n ≤ w.bitWidth) :
    shr w true (v * 2 ^ (w.bitWidth - n) % all w) (w.bitWidth - n) =
      if v % 2 ^ n < 2 ^ (n - 1) then v % 2 ^ n else 2 ^ w.bitWidth - 2 ^ n + v % 2 ^ n := by
  have a := all_pow w
  have b : half w = 2 ^ (w.bitWidth - 1) := by cases w <;> rfl
  unfold shr
  rw [a, b]
  generalize w.bitWidth = m at *
  have p : 2 ^ m = 2 ^ n * 2 ^ (m - n) := by rw [← Nat.pow_add]; congr 1; omega
  have q : 2 ^ (m - 1) = 2 ^ (n - 1) * 2 ^ (m - n) := by rw [← Nat.pow_add]; congr 1; omega
  have k := Nat.two_pow_pos (m - n)
  have r : v * 2 ^ (m - n) % 2 ^ m = v % 2 ^ n * 2 ^ (m - n) := by rw [p]; exact Nat.mul_mod_mul_right _ _ _
  have s : v % 2 ^ n < 2 ^ n := Nat.mod_lt _ (Nat.two_pow_pos n)
  rw [r, q, Nat.shiftRight_eq_div_pow, Nat.shiftRight_eq_div_pow]
  generalize v % 2 ^ n = x at *
  split
  · rename_i c
    have c := Nat.le_of_mul_le_mul_right c.2 k
    rw [ite_eq_right (Nat.not_lt_of_ge c)]
    have e : (2 ^ m - x * 2 ^ (m - n) - 1) / 2 ^ (m - n) = 2 ^ n - x - 1 := by
      rw [p, ← Nat.sub_mul]
      have f : (2 ^ n - x) * 2 ^ (m - n) = (2 ^ n - x - 1) * 2 ^ (m - n) + 2 ^ (m - n) := by
        rw [← Nat.succ_mul]; congr 1; omega
      rw [f, Nat.add_sub_assoc k, Nat.mul_comm, Nat.mul_add_div k, Nat.div_eq_of_lt (Nat.sub_lt k (by decide))]
      rfl
    rw [e]
    have g : 2 ^ n ≤ 2 ^ m := Nat.pow_le_pow_right (by decide) l
    omega
  · rename_i c
    have c : ¬ 2 ^ (n - 1) ≤ x := fun h => c ⟨rfl, Nat.mul_le_mul_right _ h⟩
    rw [ite_eq_left (Nat.lt_of_not_le c), Nat.mul_div_cancel _ k]

/-- `&` with ones that begin at bit `k`. -/
theorem and_field (x n k : Nat) : x &&& (2 ^ n - 1) * 2 ^ k = x / 2 ^ k % 2 ^ n * 2 ^ k := by
  rw [← Nat.shiftLeft_eq, ← Nat.shiftLeft_eq, ← Nat.and_two_pow_sub_one_eq_mod, ← Nat.shiftRight_eq_div_pow]
  apply Nat.eq_of_testBit_eq
  intro i
  simp only [Nat.testBit_and, Nat.testBit_shiftLeft, Nat.testBit_shiftRight]
  rcases Nat.lt_or_ge i k with h | h
  · simp only [ge_iff_le, Nat.not_le_of_lt h, decide_false, Bool.false_and, Bool.and_false]
  · rw [show k + (i - k) = i by omega]; simp only [ge_iff_le, h, decide_true, Bool.true_and]

theorem signed_lt {w n x : Nat} (h : n ≤ w) : Words.signed w n x < 2 ^ w := by
  have a := Nat.pow_le_pow_right (n := 2) (by decide) h
  have b : x % 2 ^ n < 2 ^ n := Nat.mod_lt _ (Nat.two_pow_pos n)
  unfold Words.signed
  split <;> omega

/-- A shift to the left and back again leaves the low `n` bits. -/
theorem low_bits {w n : Nat} (v : Nat) (h : n ≤ w) : v * 2 ^ (w - n) % 2 ^ w / 2 ^ (w - n) = v % 2 ^ n := by
  rw [show 2 ^ w = 2 ^ n * 2 ^ (w - n) by rw [← Nat.pow_add]; congr 1; omega, Nat.mul_mod_mul_right,
    Nat.mul_div_cancel _ (Nat.two_pow_pos _)]

/-- `as` between a signed and an unsigned type of the same size changes nothing. -/
theorem recast_same {w to : IntWidth} (s : Bool) {x : Nat} (e : all w = all to) (h : x < all to) : recast w s to x = x := by
  unfold recast
  rw [e]
  split
  · rw [Nat.mod_eq_of_lt (by omega)]; omega
  · exact Nat.mod_eq_of_lt h

/-- `|` of numbers that have no bit in common is their sum. -/
theorem or_add (a : Nat) {b k : Nat} (h : b < 2 ^ k) : a * 2 ^ k ||| b = a * 2 ^ k + b := by
  rw [← Nat.shiftLeft_eq]; exact (Nat.shiftLeft_add_eq_or_of_lt h a).symm

/-- The same where the lower bits are clear, however that is written. -/
theorem or_low {a b : Nat} (k : Nat) (h : a % 2 ^ k = 0) (l : b < 2 ^ k) : a ||| b = a + b := by
  have e : a = a / 2 ^ k * 2 ^ k := by have := Nat.div_add_mod a (2 ^ k); rw [h, Nat.mul_comm] at this; exact this.symm
  rw [e]; exact or_add _ l

/-- `>>` of a signed number, without powers of the sign. -/
theorem shr_signed (w : IntWidth) {x : Nat} (n : Nat) (h : x < all w) :
    shr w true x n = if x < half w then x / 2 ^ n else all w - 1 - (all w - 1 - x) / 2 ^ n := by
  unfold shr
  rw [Nat.shiftRight_eq_div_pow, Nat.shiftRight_eq_div_pow, show all w - x - 1 = all w - 1 - x by omega]
  have := Nat.div_le_self (all w - 1 - x) (2 ^ n)
  simp only [true_and]
  split <;> split <;> omega

theorem shr_lt {w : IntWidth} {x : Nat} (n : Nat) (h : x < all w) : shr w true x n < all w := by
  rw [shr_signed w n h]
  have := Nat.div_le_self x (2 ^ n)
  generalize (all w - 1 - x) / 2 ^ n = q
  split <;> omega

/-- A rotation made of two shifts. -/
theorem rotate {w x n : Nat} (hx : x < 2 ^ w) (hn : n < w) :
    x / 2 ^ n ||| x * 2 ^ ((w - n) % w) % 2 ^ w = (x / 2 ^ n + x * 2 ^ (w - n)) % 2 ^ w := by
  cases Nat.eq_zero_or_pos n with
  | inl z =>
    subst z
    rw [Nat.sub_zero, Nat.mod_self, Nat.pow_zero, Nat.div_one, Nat.mul_one, Nat.mod_eq_of_lt hx, Nat.or_self, Nat.add_mul_mod_self_right,
      Nat.mod_eq_of_lt hx]
  | inr p =>
    have e : 2 ^ w = 2 ^ n * 2 ^ (w - n) := by rw [← Nat.pow_add]; congr 1; omega
    have low : x / 2 ^ n < 2 ^ (w - n) := (Nat.div_lt_iff_lt_mul (Nat.two_pow_pos n)).mpr (by rw [Nat.mul_comm, ← e]; exact hx)
    have high : x * 2 ^ (w - n) % 2 ^ w = x % 2 ^ n * 2 ^ (w - n) := by rw [e]; exact Nat.mul_mod_mul_right _ _ _
    rw [Nat.mod_eq_of_lt (show w - n < w by omega), Nat.or_comm, high, or_add _ low, Nat.add_mod, high,
      Nat.mod_eq_of_lt (Nat.lt_of_lt_of_le low (Nat.pow_le_pow_right (by decide) (Nat.sub_le _ _))), Nat.add_comm]
    refine (Nat.mod_eq_of_lt ?_).symm
    have a : x % 2 ^ n + 1 ≤ 2 ^ n := Nat.mod_lt _ (Nat.two_pow_pos n)
    have b := Nat.mul_le_mul_right (2 ^ (w - n)) a
    rw [Nat.succ_mul, ← e] at b
    omega

/-! ### Nothing undefined -/

theorem arg_of {v : Val} : ∀ {t : MirTy}, (match t with | .int _ _ | .bool => true | _ => false) = true → checkVal v t = true →
    ∃ a : Arg, a.type = t ∧ a.val = v ∧ a.ok
  | .int w s, _, h => by
    have ⟨b, e, l⟩ := checkVal_int_iff.mp h
    have l : b.toNat < all w := by
      rw [← l, toNat_truncateBits]; exact Nat.mod_lt _ (all_pos w)
    exact ⟨.num w s b.toNat, rfl, by
      rw [e]; exact congrArg (fun b => Val.scalar ⟨w, s, b⟩) (bitVec_eq_of_toNat_eq (fits l)), l⟩
  | .bool, _, h => by have ⟨b, e⟩ := checkVal_bool_iff.mp h; exact ⟨.bool b, rfl, e.symm, trivial⟩

theorem args_of : ∀ {types : List MirTy} {args : List Val}, types.all (fun t => match t with | .int _ _ | .bool => true | _ => false) = true →
    checkArgsMatch args types = true → ∃ l : List Arg, l.map Arg.type = types ∧ l.map Arg.val = args ∧ allOk l
  | [], _, _, h => ⟨[], rfl, (checkArgsMatch_nil_iff.mp h).symm, trivial⟩
  | t :: types, args, plain, h => by
    have plain := Bool.and_eq_true_iff.mp plain
    have ⟨v, rest, e, hv, hr⟩ := checkArgsMatch_cons_iff.mp h
    have ⟨a, at', av, ao⟩ := arg_of plain.1 hv
    have ⟨l, lt, lv, lo⟩ := args_of plain.2 hr
    exact ⟨a :: l, by rw [List.map_cons, at', lt], by rw [List.map_cons, av, lv, e], ao, lo⟩

/-- Whether these are the ways through all functions, one after the other. -/
noncomputable def allGo (p : Program) : List Body → List (List (SymBool × SymVal)) → Bool
  | [], [] => true
  | body :: bodies, ways :: rest => BodyStaticAdmitted p body && goes body ways &&
      ((body.locals.drop 1).take body.argumentCount).all (fun t => match t with | .int _ _ | .bool => true | _ => false) &&
      allGo p bodies rest
  | _, _ => false

theorem one_goes {p : Program} : ∀ {bodies : List Body} {every : List (List (SymBool × SymVal))} {i : Nat} {body : Body},
    allGo p bodies every = true → Trusted.MirSemantics.getElem? bodies i = some body → BodyStaticAdmitted p body = true ∧
      (∃ ways, goes body ways = true) ∧
      ((body.locals.drop 1).take body.argumentCount).all (fun t => match t with | .int _ _ | .bool => true | _ => false) = true
  | _ :: _, _ :: _, 0, _, h, f => by
    injection f with f; subst f
    unfold allGo at h
    simp only [Bool.and_eq_true] at h
    exact ⟨h.1.1.1, ⟨_, h.1.1.2⟩, h.1.2⟩
  | _ :: _, _ :: _, _ + 1, _, h, f => one_goes (Bool.and_eq_true_iff.mp h).2 f
  | [], _, _, _, _, f => by cases f
  | _ :: _, [], _, _, h, _ => by cases h

/-- No function does anything undefined, whatever its arguments are: every way through it ends with a result. -/
theorem harmless {p : Program} {pre : Body → List Val → Prop} (every : List (List (SymBool × SymVal)))
    (h : allGo p p.bodies every = true) :
    ∀ id body, Trusted.MirSemantics.getElem? p.bodies id = some body → BodyVerified p id body (pre body) := by
  intro id body found
  have ⟨admitted, ⟨ways, run⟩, plain⟩ := one_goes h found
  unfold goes at run
  simp only [Bool.and_eq_true, Bool.not_eq_true'] at run
  refine bodyVerified_of_safe found admitted (fun args valid _ => ?_) run.1.2
  have ⟨l, types, vals, ok⟩ := args_of plain valid
  have run := run.2
  split at run
  · rename_i ran
    have ⟨_, _, _, result⟩ := symRunPaths_sound rfl ran (values l) rfl
    rw [← types, symEntry_toState, names_eval _ l 0 ok (fun k _ => by rw [Nat.zero_add]), vals] at result
    exact executes_safe result
  · cases run

end Numbers
