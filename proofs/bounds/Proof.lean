/-
How the claim about `fits` is proven: the function is run once with a name in place of every argument, which gives one
result for each way through it, and both results are then compared with the sum of natural numbers.
-/
module
prelude
public import Expected
import Anneal.MirWp
import Anneal.MirSymExec
import Init.PropLemmas
import Init.Data.Int.Order
import Init.Data.Nat.Lemmas

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Anneal.MirTotal

def start : SymScalar := .var 0 .i64 false
def len : SymScalar := .var 1 .i64 false
def size : SymScalar := .var 2 .i64 false
def args : List SymVal := [.scalar start, .scalar len, .scalar size]

/-- The first comparison of the function, and the second. -/
def inside : SymBool := .cmp .le len size
def answer : SymBool := .cmp .le start (.binOp .sub size len)

/-- The two ways through the function: when each is taken, and what it returns. -/
def ways : List (SymBool × SymVal) := [(inside, .bool answer), (.not inside, .conc (.bool false))]

/-- The locals of the function: its result, its arguments, and the seven that the compiler added. -/
def slots (result : SymSlot) (added : List SymSlot) : List SymSlot :=
  result :: .immediate (some (.scalar start)) :: .immediate (some (.scalar len)) ::
    .immediate (some (.scalar size)) :: .immediate none :: added
def empty : SymSlot := .immediate none
def holds (s : SymScalar) : SymSlot := .immediate (some (.scalar s))

/-- The run goes on from a state to another one. In parts, because one as a whole is too much for Lean. -/
def Leads (steps : Nat) (one other : SymWorkState) : Prop :=
  ∀ more, symRunPathsAux Captured.body_0 (more + steps) one = symRunPathsAux Captured.body_0 more other

def after7 : SymWorkState :=
  ([], [(.not inside, ⟨2, 0, slots empty [empty, empty, .dead, .dead, .dead, .dead]⟩),
        (inside, ⟨1, 0, slots empty [empty, empty, .dead, .dead, .dead, .dead]⟩)])
def after13 : SymWorkState :=
  ([(.not inside, .conc (.bool false))],
   [(inside, ⟨1, 6, slots empty [.dead, .dead, holds start, empty, empty, .dead]⟩)])
def after17 : SymWorkState :=
  ([(.not inside, .conc (.bool false))],
   [(inside, ⟨1, 10, slots empty [.dead, .dead, holds start, holds (.binOp .sub size len), empty, empty]⟩)])
def after20 : SymWorkState :=
  ([(.not inside, .conc (.bool false))],
   [(inside, ⟨1, 13, slots (.immediate (some (.bool answer))) [.dead, .dead, empty, empty, .dead, .dead]⟩)])

theorem to7 : Leads 7 ([], [(.lit true, symEntry Captured.body_0 args)]) after7 := fun _ => rfl
theorem to13 : Leads 6 after7 after13 := fun _ => rfl
theorem to17 : Leads 4 after13 after17 := fun _ => rfl
theorem to20 : Leads 3 after17 after20 := fun _ => rfl
theorem to25 : Leads 5 after20 (ways, []) := fun _ => rfl

theorem run : symRunPaths Captured.body_0 25 (.lit true) (symEntry Captured.body_0 args) = some ways :=
  (to7 18).trans ((to13 12).trans ((to17 8).trans ((to20 5).trans (to25 0))))

/-- The numbers that the names stand for. -/
def env (a b c : BitVec 128) : SymEnv
  | 0 => Spec.u64 a
  | 1 => Spec.u64 b
  | _ => Spec.u64 c

theorem below {b : BitVec 128} (h : Spec.IsU64 b) : b.toNat < intWidthModulus .i64 := by
  have e := congrArg BitVec.toNat h
  rw [toNat_truncateBits] at e
  exact e ▸ Nat.mod_lt _ (intWidth_modulus_pos .i64)

theorem named {b : BitVec 128} (h : Spec.IsU64 b) :
    (⟨.i64, false, truncateBitsComp .i64 b⟩ : ScalarVal) = ⟨.i64, false, b⟩ := by
  rw [truncateBitsComp_eq, h]

/-- `<=` of two `u64` is that of their numbers. -/
theorem le_eq {a b : BitVec 128} (ha : a.toNat < intWidthModulus .i64) (hb : b.toNat < intWidthModulus .i64) :
    evalBinOpComp .le (Spec.u64 a) (Spec.u64 b) = .ok (.bool (decide (a.toNat ≤ b.toNat))) := by
  rw [evalBinOpComp_eq]
  unfold Spec.u64
  rw [(evalBinOp_cmp_eq .i64 false a b).2.2.2.1, decodeScalar_unsigned_of_lt ha, decodeScalar_unsigned_of_lt hb]
  exact congrArg (fun x => Except.ok (Val.bool x)) (decide_eq_decide.mpr Int.ofNat_le)

/-- The subtraction does not wrap when `b` is not more than `c`. -/
theorem sub_eq {b c : BitVec 128} (hb : b.toNat < intWidthModulus .i64) (hc : c.toNat < intWidthModulus .i64)
    (h : b.toNat ≤ c.toNat) :
    evalBinOpComp .sub (Spec.u64 c) (Spec.u64 b) = .ok (Spec.u64 (BitVec.ofNat 128 (c.toNat - b.toNat))) := by
  rw [evalBinOpComp_eq]
  unfold Spec.u64
  rw [evalBinOp_sub_unsigned_eq .i64 hc hb]
  have e : c.toNat + (intWidthModulus .i64 - b.toNat) = (c.toNat - b.toNat) + intWidthModulus .i64 := by
    rw [← Nat.add_sub_assoc (Nat.le_of_lt hb), Nat.sub_add_comm h]
  have m : Nat.mod (c.toNat + (intWidthModulus .i64 - b.toNat)) (intWidthModulus .i64) = c.toNat - b.toNat := by
    rw [e]
    exact (Nat.add_mod_right _ _).trans (Nat.mod_eq_of_lt (Nat.lt_of_le_of_lt (Nat.sub_le _ _) hc))
  rw [m]

theorem env_eq {a b c : BitVec 128} (ha : Spec.IsU64 a) (hb : Spec.IsU64 b) (hc : Spec.IsU64 c) :
    args.map (SymVal.eval (env a b c)) = [Spec.u64 a, Spec.u64 b, Spec.u64 c] := by
  change [Val.scalar ⟨.i64, false, truncateBitsComp .i64 a⟩, Val.scalar ⟨.i64, false, truncateBitsComp .i64 b⟩,
    Val.scalar ⟨.i64, false, truncateBitsComp .i64 c⟩] = _
  rw [named ha, named hb, named hc]
  rfl

theorem inside_eq {a b c : BitVec 128} (hb : Spec.IsU64 b) (hc : Spec.IsU64 c) :
    inside.eval (env a b c) = decide (b.toNat ≤ c.toNat) := by
  change (match evalBinOpComp .le (.scalar ⟨.i64, false, truncateBitsComp .i64 b⟩)
      (.scalar ⟨.i64, false, truncateBitsComp .i64 c⟩) with | .ok (.bool x) => x | _ => false) = _
  rw [named hb, named hc]
  change (match evalBinOpComp .le (Spec.u64 b) (Spec.u64 c) with | .ok (.bool x) => x | _ => false) = _
  rw [le_eq (below hb) (below hc)]

theorem answer_eq {a b c : BitVec 128} (ha : Spec.IsU64 a) (hb : Spec.IsU64 b) (hc : Spec.IsU64 c)
    (h : b.toNat ≤ c.toNat) :
    answer.eval (env a b c) = decide (a.toNat + b.toNat ≤ c.toNat) := by
  change (match evalBinOpComp .le (.scalar ⟨.i64, false, truncateBitsComp .i64 a⟩)
      (.scalar (match evalBinOpComp .sub (.scalar ⟨.i64, false, truncateBitsComp .i64 c⟩)
          (.scalar ⟨.i64, false, truncateBitsComp .i64 b⟩) with
        | .ok (.scalar x) => x
        | _ => ⟨.i64, false, BitVec.ofNat 128 0⟩)) with | .ok (.bool x) => x | _ => false) = _
  rw [named ha, named hb, named hc]
  have s := sub_eq (below hb) (below hc) h
  unfold Spec.u64 at s
  rw [s]
  have small : c.toNat - b.toNat < intWidthModulus .i64 := Nat.lt_of_le_of_lt (Nat.sub_le _ _) (below hc)
  have number : (BitVec.ofNat 128 (c.toNat - b.toNat)).toNat = c.toNat - b.toNat :=
    Nat.mod_eq_of_lt (Nat.lt_of_le_of_lt (Nat.sub_le _ _) c.isLt)
  change (match evalBinOpComp .le (Spec.u64 a) (Spec.u64 (BitVec.ofNat 128 (c.toNat - b.toNat))) with
    | .ok (.bool x) => x | _ => false) = _
  rw [le_eq (below ha) (number.symm ▸ small), number]
  exact decide_eq_decide.mpr (Nat.le_sub_iff_add_le h)

theorem executes {a b c : BitVec 128} (ha : Spec.IsU64 a) (hb : Spec.IsU64 b) (hc : Spec.IsU64 c) :
    Executes Captured.body_0
      (mkState 0 0 (initLocalsLoop Captured.body_0 [Spec.u64 a, Spec.u64 b, Spec.u64 c] 0 Captured.body_0.locals))
      (.bool (decide (a.toNat + b.toNat ≤ c.toNat))) := by
  have ⟨way, found, taken, result⟩ := symRunPaths_sound rfl run (env a b c) rfl
  rw [symEntry_toState, env_eq ha hb hc] at result
  cases found with
  | head =>
    have h : b.toNat ≤ c.toNat := of_decide_eq_true ((inside_eq hb hc).symm.trans taken)
    exact answer_eq ha hb hc h ▸ result
  | tail _ found =>
    cases found with
    | head =>
      have no : decide (b.toNat ≤ c.toNat) = false := by
        rw [← inside_eq (a := a) hb hc]
        change (!(inside.eval (env a b c))) = true at taken
        cases e : inside.eval (env a b c) with
        | false => rfl
        | true => rw [e] at taken; cases taken
      have h : ¬ a.toNat + b.toNat ≤ c.toNat := fun sum =>
        of_decide_eq_false no (Nat.le_trans (Nat.le_add_left _ _) sum)
      rw [decide_eq_false h]
      exact result
    | tail _ found => cases found

/-- Arguments that the function can be called with are three `u64`. -/
theorem three {values : List Val} (h : ValidEntryArgs Captured.body_0 values) :
    ∃ a b c, Spec.IsU64 a ∧ Spec.IsU64 b ∧ Spec.IsU64 c ∧ values = [Spec.u64 a, Spec.u64 b, Spec.u64 c] := by
  unfold ValidEntryArgs at h
  change checkArgsMatch values [.int .i64 false, .int .i64 false, .int .i64 false] = true at h
  rw [checkArgsMatch_cons_iff] at h
  let ⟨_, _, e₁, h₁, h⟩ := h
  rw [checkArgsMatch_cons_iff] at h
  let ⟨_, _, e₂, h₂, h⟩ := h
  rw [checkArgsMatch_cons_iff] at h
  let ⟨_, _, e₃, h₃, last⟩ := h
  rw [checkArgsMatch_nil_iff] at last
  rw [checkVal_int_iff] at h₁ h₂ h₃
  let ⟨a, ea, ha⟩ := h₁
  let ⟨b, eb, hb⟩ := h₂
  let ⟨c, ec, hc⟩ := h₃
  subst e₁ e₂ e₃ last ea eb ec
  exact ⟨a, b, c, ha, hb, hc, rfl⟩

theorem valid {a b c : BitVec 128} (ha : Spec.IsU64 a) (hb : Spec.IsU64 b) (hc : Spec.IsU64 c) :
    ValidEntryArgs Captured.body_0 [Spec.u64 a, Spec.u64 b, Spec.u64 c] := by
  unfold ValidEntryArgs
  change checkArgsMatch [Spec.u64 a, Spec.u64 b, Spec.u64 c]
    [.int .i64 false, .int .i64 false, .int .i64 false] = true
  rw [checkArgsMatch_cons_iff]
  refine ⟨_, _, rfl, checkVal_int_iff.mpr ⟨a, rfl, ha⟩, ?_⟩
  rw [checkArgsMatch_cons_iff]
  refine ⟨_, _, rfl, checkVal_int_iff.mpr ⟨b, rfl, hb⟩, ?_⟩
  rw [checkArgsMatch_cons_iff]
  exact ⟨_, _, rfl, checkVal_int_iff.mpr ⟨c, rfl, hc⟩, rfl⟩

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      injection found with same
      subst same
      refine bodyVerified_of_safe rfl rfl (fun values h _ => ?_)
      have ⟨_, _, _, ha, hb, hc, e⟩ := three h
      subst e
      exact executes_safe (executes ha hb hc)
    | succ _ => cases found
  · intro a b c ha hb hc
    exact behavior_of_returns rfl rfl (valid ha hb hc) (executes_returns (executes ha hb hc))

end Proof
