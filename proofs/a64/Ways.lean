/- Written by proofs/ways.py. The results of each function, one for each way through it: when it is taken, and what it returns. -/
module
prelude
public import Numbers

@[expose] public section

namespace Ways

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Anneal.MirSymExec Numbers

/-- Function 0. -/
def fits12 : List (SymBool × SymVal) :=
  [(!.(a64 0 <. c64 4096) &&. ((a64 0 &&& c64 4095) =. c64 0), .bool (a64 0 <. c64 16777216)),
   (!.(a64 0 <. c64 4096) &&. !.((a64 0 &&& c64 4095) =. c64 0), .conc (.bool false)),
   (a64 0 <. c64 4096, .conc (.bool true))]

/-- Function 1. -/
def fits_mem : List (SymBool × SymVal) :=
  [((((as64 1 ≥. cs64 18446744073709551360) &&. !.(as64 1 <. cs64 256)) &&. (as64 1 ≥. cs64 0)) &&. ((as64 1 &&& ((cs64 1 <<< a32 0) - cs64 1)) =. cs64 0), .bool ((as64 1 >>> a32 0) <. cs64 4096)),
   ((!.(as64 1 ≥. cs64 18446744073709551360) &&. (as64 1 ≥. cs64 0)) &&. ((as64 1 &&& ((cs64 1 <<< a32 0) - cs64 1)) =. cs64 0), .bool ((as64 1 >>> a32 0) <. cs64 4096)),
   ((((as64 1 ≥. cs64 18446744073709551360) &&. !.(as64 1 <. cs64 256)) &&. (as64 1 ≥. cs64 0)) &&. !.((as64 1 &&& ((cs64 1 <<< a32 0) - cs64 1)) =. cs64 0), .conc (.bool false)),
   ((!.(as64 1 ≥. cs64 18446744073709551360) &&. (as64 1 ≥. cs64 0)) &&. !.((as64 1 &&& ((cs64 1 <<< a32 0) - cs64 1)) =. cs64 0), .conc (.bool false)),
   (((as64 1 ≥. cs64 18446744073709551360) &&. !.(as64 1 <. cs64 256)) &&. !.(as64 1 ≥. cs64 0), .conc (.bool false)),
   (!.(as64 1 ≥. cs64 18446744073709551360) &&. !.(as64 1 ≥. cs64 0), .conc (.bool false)),
   ((as64 1 ≥. cs64 18446744073709551360) &&. (as64 1 <. cs64 256), .conc (.bool true))]

def every : List (List (SymBool × SymVal)) := [fits12, fits_mem]

end Ways

end
