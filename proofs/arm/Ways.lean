/- Written by proofs/ways.py. The results of each function, one for each way through it: when it is taken, and what it returns. -/
module
prelude
public import Numbers

@[expose] public section

namespace Ways

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers

/-- Function 0. -/
def bits : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar ((a32 0 >>> a32 1) &&& ((c32 1 <<< a32 2) - c32 1)))]

/-- Function 1. -/
def bit : List (SymBool × SymVal) :=
  [(SymBool.lit true, .bool (((a32 0 >>> a32 1) &&& c32 1) ≠. c32 0))]

/-- Function 2. -/
def signed : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (SymScalar.cast .i64 false (SymScalar.cast .i64 true (a64 0 <<< (c32 64 - a32 1)) >>> (c32 64 - a32 1))))]

/-- Function 3. -/
def flags : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar ((((((SymScalar.cast .i64 false (a32 0) >>> cs32 3) &&& c64 1) <<< cs32 15) ||| (((SymScalar.cast .i64 false (a32 0) >>> cs32 2) &&& c64 1) <<< cs32 14)) ||| (((SymScalar.cast .i64 false (a32 0) >>> cs32 1) &&& c64 1) <<< cs32 8)) ||| (SymScalar.cast .i64 false (a32 0) &&& c64 1)))]

/-- Function 4. -/
def nzcv : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (SymScalar.cast .i32 false ((((((a64 0 >>> cs32 15) &&& c64 1) <<< cs32 3) ||| (((a64 0 >>> cs32 14) &&& c64 1) <<< cs32 2)) ||| (((a64 0 >>> cs32 8) &&& c64 1) <<< cs32 1)) ||| (a64 0 &&& c64 1))))]

/-- Function 5. -/
def cond_holds : List (SymBool × SymVal) :=
  [(((((((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) ≠. c32 2)) &&. ((a32 0 >>> cs32 1) ≠. c32 3)) &&. ((a32 0 >>> cs32 1) ≠. c32 4)) &&. ((a32 0 >>> cs32 1) ≠. c32 5)) &&. ((a32 0 >>> cs32 1) =. c32 6)) &&. (((a32 1 &&& c32 8) ≠. c32 0) ==. ((a32 1 &&& c32 1) ≠. c32 0)), .bool (!.((a32 1 &&& c32 4) ≠. c32 0) !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   (((((((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) ≠. c32 2)) &&. ((a32 0 >>> cs32 1) ≠. c32 3)) &&. ((a32 0 >>> cs32 1) ≠. c32 4)) &&. ((a32 0 >>> cs32 1) ≠. c32 5)) &&. ((a32 0 >>> cs32 1) =. c32 6)) &&. !.(((a32 1 &&& c32 8) ≠. c32 0) ==. ((a32 1 &&& c32 1) ≠. c32 0)), .bool (SymBool.lit false !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   (((((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) ≠. c32 2)) &&. ((a32 0 >>> cs32 1) ≠. c32 3)) &&. ((a32 0 >>> cs32 1) =. c32 4)) &&. ((a32 1 &&& c32 2) ≠. c32 0), .bool (!.((a32 1 &&& c32 4) ≠. c32 0) !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   (((((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) ≠. c32 2)) &&. ((a32 0 >>> cs32 1) ≠. c32 3)) &&. ((a32 0 >>> cs32 1) ≠. c32 4)) &&. ((a32 0 >>> cs32 1) =. c32 5), .bool ((((a32 1 &&& c32 8) ≠. c32 0) ==. ((a32 1 &&& c32 1) ≠. c32 0)) !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   (((((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) ≠. c32 2)) &&. ((a32 0 >>> cs32 1) ≠. c32 3)) &&. ((a32 0 >>> cs32 1) =. c32 4)) &&. !.((a32 1 &&& c32 2) ≠. c32 0), .bool (SymBool.lit false !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   (((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) ≠. c32 2)) &&. ((a32 0 >>> cs32 1) =. c32 3), .bool (((a32 1 &&& c32 1) ≠. c32 0) !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   ((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) =. c32 2), .bool (((a32 1 &&& c32 8) ≠. c32 0) !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   (((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) =. c32 1), .bool (((a32 1 &&& c32 2) ≠. c32 0) !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   ((a32 0 >>> cs32 1) =. c32 0, .bool (((a32 1 &&& c32 4) ≠. c32 0) !=. ((a32 0 &&& c32 1) ≠. c32 0))),
   ((((((((a32 0 >>> cs32 1) ≠. c32 0) &&. ((a32 0 >>> cs32 1) ≠. c32 1)) &&. ((a32 0 >>> cs32 1) ≠. c32 2)) &&. ((a32 0 >>> cs32 1) ≠. c32 3)) &&. ((a32 0 >>> cs32 1) ≠. c32 4)) &&. ((a32 0 >>> cs32 1) ≠. c32 5)) &&. ((a32 0 >>> cs32 1) ≠. c32 6), .conc (.bool true))]

/-- Function 6. -/
def logic_flags : List (SymBool × SymVal) :=
  [(!.(abool 1) &&. ((a64 0 <<< cs32 32) =. c64 0), .scalar ((SymScalar.cast .i32 false ((a64 0 <<< cs32 32) >>> cs32 63) * c32 8) + c32 4)),
   (!.(abool 1) &&. !.((a64 0 <<< cs32 32) =. c64 0), .scalar ((SymScalar.cast .i32 false ((a64 0 <<< cs32 32) >>> cs32 63) * c32 8) + c32 0)),
   (abool 1 &&. (a64 0 =. c64 0), .scalar ((SymScalar.cast .i32 false (a64 0 >>> cs32 63) * c32 8) + c32 4)),
   (abool 1 &&. !.(a64 0 =. c64 0), .scalar ((SymScalar.cast .i32 false (a64 0 >>> cs32 63) * c32 8) + c32 0))]

/-- Function 7. -/
def shift : List (SymBool × SymVal) :=
  [(((!.(abool 3) &&. (a32 1 ≠. c32 0)) &&. (a32 1 ≠. c32 1)) &&. (a32 1 ≠. c32 2), .scalar (SymScalar.cast .i64 false ((SymScalar.cast .i32 false (a64 0) >>> a32 2) ||| (SymScalar.cast .i32 false (a64 0) <<< ((c32 32 - a32 2) &&& c32 31))))),
   (((abool 3 &&. (a32 1 ≠. c32 0)) &&. (a32 1 ≠. c32 1)) &&. (a32 1 ≠. c32 2), .scalar ((a64 0 >>> a32 2) ||| (a64 0 <<< ((c32 64 - a32 2) &&& c32 63)))),
   (((!.(abool 3) &&. (a32 1 ≠. c32 0)) &&. (a32 1 ≠. c32 1)) &&. (a32 1 =. c32 2), .scalar (SymScalar.cast .i64 false (SymScalar.cast .i32 false (SymScalar.cast .i32 true (SymScalar.cast .i32 false (a64 0)) >>> a32 2)))),
   ((!.(abool 3) &&. (a32 1 ≠. c32 0)) &&. (a32 1 =. c32 1), .scalar (SymScalar.cast .i64 false (SymScalar.cast .i32 false (a64 0) >>> a32 2))),
   (!.(abool 3) &&. (a32 1 =. c32 0), .scalar (SymScalar.cast .i64 false (SymScalar.cast .i32 false (a64 0) <<< a32 2))),
   (((abool 3 &&. (a32 1 ≠. c32 0)) &&. (a32 1 ≠. c32 1)) &&. (a32 1 =. c32 2), .scalar (SymScalar.cast .i64 false (SymScalar.cast .i64 true (a64 0) >>> a32 2))),
   ((abool 3 &&. (a32 1 ≠. c32 0)) &&. (a32 1 =. c32 1), .scalar (a64 0 >>> a32 2)),
   (abool 3 &&. (a32 1 =. c32 0), .scalar (a64 0 <<< a32 2))]

/-- Function 8. -/
def extend : List (SymBool × SymVal) :=
  [((a32 1 &&& c32 4) ≠. c32 0, .scalar (SymScalar.cast .i64 false (SymScalar.cast .i64 true (a64 0 <<< (c32 64 - (c32 8 <<< (a32 1 &&& c32 3)))) >>> (c32 64 - (c32 8 <<< (a32 1 &&& c32 3)))) <<< a32 2)),
   (!.((a32 1 &&& c32 4) ≠. c32 0), .scalar (((a64 0 <<< (c32 64 - (c32 8 <<< (a32 1 &&& c32 3)))) >>> (c32 64 - (c32 8 <<< (a32 1 &&& c32 3)))) <<< a32 2))]

/-- Function 9. -/
def el : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (SymScalar.cast .i64 false (a128 0 >>> ((c32 8 <<< a32 1) * a32 2)) &&& (c64 18446744073709551615 >>> (c32 64 - (c32 8 <<< a32 1)))))]

/-- Function 10. -/
def word : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (SymScalar.cast .i32 false (a128 0 >>> (c32 32 * a32 1))))]

/-- Function 11. -/
def key : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (((((a32 0 <<< cs32 14) ||| (a32 1 <<< cs32 11)) ||| (a32 2 <<< cs32 7)) ||| (a32 3 <<< cs32 3)) ||| a32 4))]

def every : List (List (SymBool × SymVal)) := [bits, bit, signed, flags, nzcv, cond_holds, logic_flags, shift, extend, el, word, key]

end Ways

end
