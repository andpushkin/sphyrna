/- Written by proofs/ways.py. The results of each function, one for each way through it: when it is taken, and what it returns. -/
module
prelude
public import Numbers

@[expose] public section

namespace Ways

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers

/-- Function 0. -/
def up : List (SymBool × SymVal) :=
  [((a64 0 &&& c64 4095) ≠. c64 0, .scalar (((a64 0 >>> cs32 12) + c64 1) <<< cs32 12)),
   (!.((a64 0 &&& c64 4095) ≠. c64 0), .scalar (((a64 0 >>> cs32 12) + c64 0) <<< cs32 12))]

/-- Function 1. -/
def bit : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (c64 1 <<< SymScalar.cast .i32 false (as32 0 - cs32 1)))]

/-- Function 2. -/
def open_flags : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (((a64 0 &&& c64 18446744073709305855) ||| ((a64 0 &&& c64 49152) <<< cs32 2)) ||| ((a64 0 >>> cs32 2) &&& c64 49152)))]

def every : List (List (SymBool × SymVal)) := [up, bit, open_flags]

end Ways

end
