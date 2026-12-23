import Ranked

/- The caller has two possible traits. The callee uses either an
   explicit qualification or one unambiguous bound. Vary the source
   order and step names without changing the selected slots. -/
namespace RankedGrid
open Ranked Scope

def signature : Context
  | 0 | 1 => some (.arrow .ty (.arrow .life (parameters [.ty, .size, .flag])))
  | 2 | 3 => some .ty
  | 4 | 5 => some .size
  | 6 | 7 => some .flag
  | 8 | 9 => some (.arrow .ty .premise)
  | _ => none

def context : Context
  | 0 => some .ty
  | _ => none

def key (bits : Nat) : Key :=
  ⟨.app (.head (bits % 2)) (.var 0),
   [.head (2 + bits / 2 % 2), .head (4 + bits / 4 % 2), .head (6 + bits / 8 % 2)],
   .head (8 + bits / 16 % 2)⟩

def symbol : Term → String
  | .head n => ["First", "Second", "U64", "Bool", "1", "3", "F", "T",
      "Score", "Weight"][n]?.getD "?"
  | _ => "?"

def label (k : Slot) : String :=
  match k.1 with
  | .app head (.var 0) => String.intercalate " " (symbol head :: k.2.map symbol)
  | _ => "?"

def read (k : Key) : String := label (slot k) ++ " " ++ symbol k.predicate

def row (seed : Nat) : String :=
  let need := key (seed % 32)
  let offer := key (seed / 32 % 32)
  let kinds := [.ty, .size, .flag]
  let ok := check signature context kinds offer &&
    accepts signature context kinds [⟨offer, .every⟩] need
  let result := if ok then "accept" else "refuse"
  let outputs := String.intercalate "," (((slots need offer).map label).mergeSort)
  s!"ranked-v1 {seed} {read need} {read offer} [{outputs}] {result}\n"

def transcript : String :=
  (List.range 4096).foldl (fun lines seed => lines ++ row seed) ""

def controls : Bool :=
  let p := key 0
  let kinds := [.ty, .size, .flag]
  let ok := check signature context kinds
  let short := {p with fixed := p.fixed.take 2}
  let wrong := {p with fixed := [.head 2, .head 6, .head 4]}
  let escaped := {p with fixed := [.var 1, .head 4, .head 6]}
  ok p && !ok short && !ok wrong && !ok escaped &&
    !accepts signature context kinds [⟨p, .staticOnly⟩] p &&
    !supports [] p && supports [⟨key 31, .every⟩, ⟨p, .every⟩] p &&
    decide (infer signature context (lower p) = some .premise)

end RankedGrid
open RankedGrid

def main (args : List String) : IO Unit := do
  unless controls do throw (IO.userError "ranked-v1 controls")
  let file :: changes := args | throw (IO.userError "expected a transcript")
  let expected := transcript
  unless (← IO.FS.readFile file) == expected do throw (IO.userError "ranked-v1 mismatch")
  IO.println "ranked-v1 4096 comparisons agree"
  if !changes.isEmpty then
    let "--reject" :: bad := changes | throw (IO.userError "expected --reject")
    unless bad.length == 12 do throw (IO.userError "expected 12 mutations")
    for path in bad do
      if (← IO.FS.readFile path) == expected then throw (IO.userError s!"unchanged ranked-v1 row in {path}")
    IO.println "ranked-v1 12 changed transcripts refused"
