import Inputs

namespace Inputs.Examples
open Scope

-- Slots in this model are positional in the normalized signature.
-- The caller's T is a rigid variable in a separate scope.
def signature : Context
  | 1 | 2 | 3 | 4 => some .ty
  | _ => none

def caller : Context
  | 0 => some .ty
  | _ => none

def link : Access := .input 0
def first : Access := .input 1
def item : Access := .output 2 0

def testCall (shape key tag : Nat) (via reverse spare : Bool) : Call :=
  let carriers := match shape with
    | 0 => [1]
    | 1 => [2]
    | 2 => [1,2]
    | _ => [1,1]
  let heads := match key with
    | 0 => [3]
    | 1 => [4]
    | _ => [3,4]
  let table := (carriers.map fun k => Entry.mk (.var 0) link (.head k)) ++
    (heads.map fun v => Entry.mk (.head 1) first (.head v)) ++
    [⟨.head 2, first, .head 4⟩, ⟨.head 1, item, .head 1⟩, ⟨.head 2, item, .head 2⟩]
  let known := Fact.mk 0 (.var 0) :: (if tag = 0 then [] else [⟨2, .head (tag+2)⟩])
  let path : List Need := if via then [⟨3,item,1⟩,⟨0,link,3⟩] else [⟨0,link,1⟩]
  let wants := Need.mk 1 first 2 :: path
  ⟨signature, caller, (if via then 4 else 3) + (if spare then 1 else 0), table, known,
    if reverse then wants.reverse else wants⟩

def name : Term → String
  | .var 0 => "p0"
  | .head 1 => "Key"
  | .head 2 => "Alt"
  | .head 3 => "U64"
  | .head 4 => "Bool"
  | _ => "?"

def answer (c : Call) : String :=
  match solve c c.width with
  | none => "refuse"
  | some facts =>
    let args := (List.range c.width).map fun i =>
      match facts.find? (fun a => a.slot == i) with
      | none => "missing"
      | some a => name a.value
    "accept " ++ String.intercalate " " args

def expected : List String := Id.run do
  let mut rows := #[]
  for shape in [:4] do
    for key in [:3] do
      for tag in [:3] do
        for via in [false,true] do
          for reverse in [false,true] do
            for spare in [false,true] do
              let c := testCall shape key tag via reverse spare
              rows := rows.push s!"inputs-v1 {shape} {key} {tag} {via} {reverse} {spare} {answer c}"
  return rows.toList

def validate (lines : List String) : Bool := decide (lines = expected)

theorem validate_iff (lines : List String) : validate lines = true ↔ lines = expected :=
  decide_eq_true_iff

end Inputs.Examples

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected call evidence")
  let rows ← IO.FS.lines file
  if !Inputs.Examples.validate rows.toList then
    throw (IO.userError "invalid call inputs transcript")
  IO.println s!"inputs-v1 {rows.size} comparisons agree"
