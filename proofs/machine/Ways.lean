/- Written by proofs/ways.py. The results of each function, one for each way through it: when it is taken, and what it returns. -/
module
prelude
public import Numbers

@[expose] public section

namespace Ways

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers

/-- Function 0. -/
def number : List (SymBool × SymVal) :=
  [(SymBool.lit true, .scalar (((SymScalar.cast .i32 false (asize 0) >>> cs32 4) <<< cs32 8) ||| (SymScalar.cast .i32 false (asize 0) &&& c32 15)))]

def every : List (List (SymBool × SymVal)) := [number]

end Ways

end
