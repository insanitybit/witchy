import MixedDefaults

/- One closed table for the observations in compiler/defaults_tests/mixed.rs.
   Inputs refer to declaration slots. Written arguments live in the caller.
   Only a fully determined view has a dispatch tag. The table has one owner. -/
namespace MixedCases
open Scope Scope.Term Defaults Defaults.Cases MixedDefaults

def showArgs (terms : List Term) : String :=
  String.intercalate "," (terms.map showTerm)

def input (shape kind t c n : Nat) : String := Id.run do
  let receiver := shape == 3
  let i := if receiver then 1 else 0
  let k : Kind := if kind == 0 then .size else .flag
  let (a,b,wrong) := if kind == 0 then (head 5,head 6,head 8) else (head 7,head 8,head 5)
  let some y := [var i,head 0,head 1,var (i+3)][t]? | return "outside"
  let some h := [var (i+2),a,b,var (i+3),wrong][c]? | return "outside"
  let left : List Input := [⟨.ty, if receiver then var 0 else head 0⟩,⟨.ty,y⟩]
  let right : List Input := [⟨k,a⟩,⟨k,h⟩]
  let some ys := [[],[head 1],[head 1,head 0],[head 1,head 0,b],
             [head 1,head 0,b,a],[head 1,a]][n]? | return "outside"
  let ks : List Kind := if receiver then [.ty] else []
  let xs := if receiver then [head 3] else []
  let some zs := splitFill signature caller ks xs left right ys | return "refuse"
  return "accept " ++ showArgs (zs.drop i)

def view (mode key n permission : Nat) : String := Id.run do
  let some defaultType := [head 0,head 1,var 0][mode]? | return "outside"
  let ds : List Input := [⟨.ty,defaultType⟩,⟨.size,head 5⟩]
  let full := [[head 0,head 1,head 3][key % 3]'(by simp; omega),if key < 3 then head 5 else head 6]
  let some xs := [[],[head 0],[head 1],[head 3],
             [head 0,head 6],[head 1,head 6],[head 3,head 6]][n]? | return "outside"
  unless full.take xs.length == xs &&
      abbreviate xs (ds.drop xs.length) (full.drop xs.length) do
    return "refuse"
  return s!"accept {showArgs full} {permission == 1} 0 One"

def observations : String := Id.run do
  let mut rows := #[]
  for shape in [:4] do
    for k in [:2] do
      for t in [:4] do
        for c in [:5] do
          for n in [:6] do
            let result := input shape k t c n
            rows := rows.push s!"mixed-v1 input {shape} {k} {t} {c} {n} {result}"
  for mode in [:3] do
    for key in [:6] do
      for n in [:7] do
        for permission in [:2] do
          let result := view mode key n permission
          rows := rows.push s!"mixed-v1 view {mode} {key} {n} {permission} {result}"
  return String.intercalate "\n" rows.toList ++ "\n"

def keyTerms := [head 3,head 1,head 1,head 6,head 6]

def mutations : List (List Term) :=
  [[], keyTerms.take 4, keyTerms ++ [head 6], keyTerms.reverse,
   keyTerms.set 0 (head 4), keyTerms.set 1 (head 0), keyTerms.set 2 (head 0),
   keyTerms.set 3 (head 5), keyTerms.set 4 (head 5), keyTerms.set 4 (head 8)]

def controls : Bool :=
  let left : List Input := [⟨.ty,var 0⟩,⟨.ty,var 1⟩]
  let right : List Input := [⟨.size,head 6⟩,⟨.size,var 3⟩]
  let check := MixedDefaults.verify signature caller [.ty] [head 3] left right
  check [head 1] keyTerms && check (keyTerms.drop 1) keyTerms &&
  mutations.all (fun m => !(check [head 1] m)) &&
  !(check [head 1,head 6] keyTerms) &&
  !(abbreviate [] (left ++ right) (keyTerms.drop 1)) &&
  abbreviate [head 1] (left.tail ++ right) (keyTerms.drop 2) &&
  !(abbreviate [head 0] (left.tail ++ right) (keyTerms.drop 2)) &&
  !(abbreviate [head 1] (left.tail ++ right) [head 1,head 6,head 5])

end MixedCases
open MixedCases

def main (args : List String) : IO Unit := do
  unless controls do throw (IO.userError "mixed default controls")
  let file :: changes := args | throw (IO.userError "expected an observation file")
  let expected := observations
  unless (← IO.FS.readFile file) == expected do throw (IO.userError "mixed-v1 mismatch")
  if !changes.isEmpty then
    let "--reject" :: bad := changes | throw (IO.userError "expected --reject")
    unless bad.length == 14 do throw (IO.userError "expected fourteen changed observations")
    for altered in bad do
      if (← IO.FS.readFile altered) == expected then throw (IO.userError s!"unchanged {altered}")
  IO.println s!"mixed-v1 1212 comparisons agree, {mutations.length} invalid records rejected"
  if !changes.isEmpty then IO.println "mixed-v1 14 changed transcripts refused"
