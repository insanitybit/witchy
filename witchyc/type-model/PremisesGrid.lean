import Premises

namespace Premises.Examples
open Scope

def types : Context
  | 1 | 2 => some .ty
  | _ => none

def caller : Context
  | 0 => some .ty
  | _ => none

def bound (id : Nat) (args : List Term) (v : Nat) : Bound :=
  ⟨⟨id, args⟩, if v = 0 then [] else [⟨0, .head v⟩]⟩

-- First<A> and Second<B> each require Read applied to their own
-- argument. Both<P,Q> may specialize these to one head or to two.
def frame (left right : Nat) : Frame :=
  ⟨types, caller, .var 0, fun
    | 0 => some ⟨[.ty], [0], []⟩
    | 1 => some ⟨[.ty], [], [bound 0 [.var 1] left]⟩
    | 2 => some ⟨[.ty], [], [bound 0 [.var 1] right]⟩
    | 3 => some ⟨[.ty,.ty], [], [bound 1 [.var 1] 0, bound 2 [.var 2] 0]⟩
    | _ => none⟩

def scalar : Term → String
  | .head 1 => "U64"
  | .head 2 => "Bool"
  | _ => "?"

def showHead (h : Head) : String :=
  let name := match h.id with
    | 0 => "Read"
    | 1 => "First"
    | 2 => "Second"
    | 3 => "Both"
    | _ => "?"
  name ++ "<" ++ String.intercalate ", " (h.inputs.map scalar) ++ ">"

def showEquation (e : Equation) : String :=
  showHead e.owner ++ (if e.entry.name == 0 then ".Item=" else ".?=") ++ scalar e.entry.value

def ordered (words : List String) : String :=
  "[" ++ String.intercalate "|" words.eraseDups.mergeSort ++ "]"

def answer (f : Frame) (roots : List Bound) : String := Id.run do
  for i in [:4] do
    let some d := f.declarations i | return "missing-declaration"
    if !checkParents f d then return "ill-scoped-parent"
  let some bs := saturate f roots 2 | return "incomplete"
  if !bs.all (checkBound f) then return "ill-formed"
  let some es := solve f roots 2 | do
    if (labels f 2 (requests bs)).isNone then return "ambiguous"
    return "conflict"
  let heads := ordered (bs.map (fun b => showHead b.head))
  -- The probe uses every Read.Item. A head without an equation
  -- must keep its own distinct rigid parameter.
  let unbound := bs.filter fun b =>
    b.head.id == 0 && !es.any (fun e => e.owner == b.head && e.entry.name == 0)
  let slots := unbound.map fun b => showHead b.head ++ ".Item=open"
  return "accept " ++ heads ++ " " ++ ordered (slots ++ es.map showEquation)

def row (distinct reverse : Bool) (left right direct via : Nat) : String :=
  let key := if distinct then 2 else 1
  let input := [bound 3 [.head 1, .head key] via, bound 0 [.head 1] direct]
  let roots := if reverse then input.reverse else input
  s!"premises-v1 {distinct} {reverse} {left} {right} {direct} {via} " ++
    answer (frame left right) roots

def expected : List String := Id.run do
  let mut rows := #[]
  for distinct in [false,true] do
    for reverse in [false,true] do
      for left in [:3] do
        for right in [:3] do
          for direct in [:3] do
            for via in [:3] do
              rows := rows.push (row distinct reverse left right direct via)
  return rows.toList

def check (lines : List String) : Bool := decide (lines = expected)

theorem rejects_outer_argument :
    checkParents (frame 0 0) ⟨[.ty], [], [bound 0 [.var 2] 0]⟩ = false := by decide

theorem rejects_unknown_output_type :
    checkParents (frame 0 0) ⟨[.ty], [], [bound 0 [.var 1] 3]⟩ = false := by decide

theorem check_iff (lines : List String) : check lines = true ↔ lines = expected :=
  decide_eq_true_iff

end Premises.Examples

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected supertrait evidence")
  let rows ← IO.FS.lines file
  if !Premises.Examples.check rows.toList then
    throw (IO.userError "invalid supertrait transcript")
  IO.println s!"premises-v1 {rows.size} comparisons agree"
