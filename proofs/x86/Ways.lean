/- Written by proofs/ways.py. The results of each function, one for each way through it: when it is taken, and what it returns. -/
module
prelude
public import Numbers

@[expose] public section

namespace Ways

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers

/-- Function 0. -/
def mask : List (SymBool × SymVal) :=
  [(!.(asize 0 ≥. csize 8), .scalar ((c64 1 <<< (asize 0 * csize 8)) - c64 1)),
   (asize 0 ≥. csize 8, .conc (.scalar (word .i64 false 18446744073709551615)))]

/-- Function 1. -/
def sext : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (SymScalar.cast .i64 true (a64 0 <<< (csize 64 - (asize 1 * csize 8))) >>> (csize 64 - (asize 1 * csize 8))))]

/-- Function 2. -/
def element : List (SymBool × SymVal) :=
  [(abool 3, .scalar (SymScalar.cast .i64 true (SymScalar.cast .i64 false (a128 0 >>> ((c32 8 * a32 1) * a32 2)) <<< (c32 64 - (c32 8 * a32 1))) >>> (c32 64 - (c32 8 * a32 1)))),
   (!.(abool 3), .scalar (SymScalar.cast .i64 true ((SymScalar.cast .i64 false (a128 0 >>> ((c32 8 * a32 1) * a32 2)) <<< (c32 64 - (c32 8 * a32 1))) >>> (c32 64 - (c32 8 * a32 1)))))]

/-- Function 3. -/
def times2 : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar ((a8 0 <<< cs32 1) ^^^ ((a8 0 >>> cs32 7) * c8 27)))]

/-- Function 4. -/
def tlb_slot : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (SymScalar.cast .isize false (a64 0 >>> cs32 12) &&& csize 4095))]

/-- Function 5. -/
def lut_slot : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (SymScalar.cast .isize false (a64 0 ^^^ (a64 0 >>> cs32 12)) &&& csize 8191))]

/-- Function 6. -/
def canonical : List (SymBool × SymVal) :=
  [(SymBool.lit true, .bool ((SymScalar.cast .i64 true (a64 0 <<< cs32 16) >>> cs32 16) =. SymScalar.cast .i64 true (a64 0)))]

/-- Function 7. -/
def base_of : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (((a64 0 >>> cs32 16) &&& c64 16777215) ||| ((a64 0 >>> cs32 56) <<< cs32 24)))]

/-- Function 8. -/
def limit_of : List (SymBool × SymVal) :=
  [(((a64 0 >>> cs32 55) &&& c64 1) ≠. c64 0, .scalar ((SymScalar.cast .i32 false ((a64 0 &&& c64 65535) ||| ((a64 0 >>> cs32 32) &&& c64 983040)) <<< cs32 12) ||| c32 4095)),
   (!.(((a64 0 >>> cs32 55) &&& c64 1) ≠. c64 0), .scalar (SymScalar.cast .i32 false ((a64 0 &&& c64 65535) ||| ((a64 0 >>> cs32 32) &&& c64 983040))))]

def every : List (List (SymBool × SymVal)) := [mask, sext, element, times2, tlb_slot, lut_slot, canonical, base_of, limit_of]

end Ways

end
