import Transparent

namespace Transparent.Cases
open Scope

def constructors : Context
  | 0 | 1 => some (.arrow .life (.arrow .ty .ty))
  | 2 | 3 => some .ty
  | 4 => some .life
  | _ => none

def slots : Context
  | 0 | 1 => some .life
  | _ => none

def borrow (unique boolean : Bool) (life : Term) : Part :=
  .direct (.app (.app (.head (if unique then 1 else 0)) life)
    (.head (if boolean then 3 else 2)))

def declarations (unique chain mutates boolean : Bool) : Env
  | 0 => some ⟨[.life], [], borrow unique false (.var 0)⟩
  | 1 => some ⟨[.life], [], if chain then .named 0 [.var 0] else borrow unique false (.var 0)⟩
  | 2 => some ⟨[.life], [], borrow (unique != mutates) boolean (.var 0)⟩
  | _ => none

def printLife (names : String × String) : Term → String
  | .var 0 => "'" ++ names.1
  | .var 1 => "'" ++ names.2
  | .head 4 => "'static"
  | _ => "?"

def printPart (names : String × String) : Part → String
  | .direct (.app (.app (.head k) l) (.head t)) =>
      "&" ++ printLife names l ++ (if k == 1 then " mut " else " ") ++
        (if t == 3 then "Bool" else "U64")
  | .named k [l] => (if k == 1 then "Part<" else "Output<") ++ printLife names l ++ ">"
  | _ => "?"

def row (unique reverse chain : Bool) (names : String × String)
    (want give change : Nat) : String := Id.run do
  let mutates := change == 1
  let boolean := change == 2
  let defs := declarations unique chain mutates boolean
  let param := fun (alias : Bool) (i : Nat) =>
    if alias then Part.named 1 [.var i] else borrow unique false (.var i)
  let l := if change == 3 then Term.head 4 else .var give
  let result := if reverse then Part.named 2 [l] else borrow (unique != mutates) boolean l
  let left := [param (!reverse) 0, param (!reverse) 1, param (!reverse) want]
  let right := [param reverse 0, param reverse 1, result]
  let text := String.intercalate "|" ((left.zip right).map fun (p, q) =>
    printPart names p ++ "=" ++ printPart names q)
  let verdict := if compareParts constructors defs 3 slots [] left right then "accept" else "refuse"
  return s!"signature-v1 {unique} {reverse} {chain} {names.1}{names.2} {want} {give} {change} {text} {verdict}"

def expected : List String := Id.run do
  let mut out := #[]
  for unique in [false, true] do
    for reverse in [false, true] do
      for chain in [false, true] do
        for names in [("x","y"), ("y","x"), ("r","s")] do
          for want in [:2] do
            for give in [:2] do
              for change in [:4] do
                out := out.push (row unique reverse chain names want give change)
  return out.toList

def checkRows (lines : List String) : Bool := decide (lines = expected)

theorem check_iff (lines : List String) : checkRows lines = true ↔ lines = expected :=
  decide_eq_true_iff

end Transparent.Cases

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected method signature evidence")
  let rows ← IO.FS.lines file
  if !Transparent.Cases.checkRows rows.toList then
    throw (IO.userError "invalid signature transcript")
  IO.println s!"signature-v1 {rows.size} comparisons agree"
