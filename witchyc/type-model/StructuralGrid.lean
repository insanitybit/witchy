import ColumnIndex

/- The plan and actual input are generated independently of Rust. The
   reference reconstructs the selected body and full substitution. A
   reported collision needs a positive witness, even on unused keys. -/
namespace StructuralGrid
open Equations HeaderSelection StructuralCases

def duo (a b : Term) : Term := .app (.app (.head 2) a) b
def pairValue (a b : Value) : Value := .app (.app (.head 2) a) b

def swapped : Pattern := ⟨[duo (.slot 1) (.slot 0),.head 0],2,1⟩
def straight : Pattern := ⟨[duo (.slot 0) (.slot 1),.head 1],2,2⟩
def crossing : Pattern := ⟨[duo (.head 0) (.head 1),.slot 0],1,4⟩
def repeated : Pattern := ⟨[duo (.slot 0) (.slot 0),.head 0],1,5⟩

def concrete : List Value × Nat := ([pairValue (.head 0) (.head 1),.head 0],3)

def plan (seed : Nat) : Plan :=
  let (ex,st) : List (List Value × Nat) × List Pattern := match seed / 128 with
    | 0 => ([concrete],[swapped,straight])
    | 1 => ([],[swapped,straight])
    | 2 => ([concrete],[straight])
    | 3 => ([concrete],[swapped])
    | 4 => ([concrete],[])
    | 5 => ([concrete],[swapped,crossing])
    | 6 => ([concrete,concrete],[swapped])
    | _ => ([concrete],[repeated])
  if seed / 2 % 2 = 0 then ⟨2,0,ex,st⟩ else ⟨2,0,ex.reverse,st.reverse⟩

def inputs (seed : Nat) : List Value :=
  let scalar (n : Nat) : Value := .head (seed / n % 2)
  let a := if seed / 32 % 2 = 0 then scalar 4 else pairValue (scalar 4) (.head 1)
  let x := if seed / 64 % 2 = 0 then pairValue a (scalar 8) else a
  [x,scalar 16]

def render : Value → Option String
  | .head 0 => some "U64"
  | .head 1 => some "Bool"
  | .app (.app (.head 2) a) b => do
      let left ← render a
      let right ← render b
      some s!"Duo<{left},{right}>"
  | _ => none

def unpack : Value → Option (List String)
  | .head 0 => some []
  | .app v rest => do
      let name ← render v
      let tail ← unpack rest
      some (name :: tail)
  | _ => none

def conflict : List Header → Bool
  | [a,b] => match solve 96 (joint a b) with
    | .accept _ => true
    | _ => false
  | _ => false

theorem conflict_sound {hs : List Header} (ok : conflict hs = true) :
    ∃ a b, hs = [a,b] ∧ Overlap a b := by
  unfold conflict at ok
  split at ok
  · next a b =>
    split at ok
    · next plan h => exact ⟨a,b,rfl,collision h⟩
    all_goals contradiction
  · contradiction

def report (seed : Nat) : Option String := do
  let p := plan seed
  let xs := inputs seed
  match ColumnIndex.indexed 96 (seed % 2) p xs with
  | some result =>
    let names ← unpack result.output
    let route := if seed % 2 = 0 then "direct" else "relay"
    some s!"{route} {result.bodyId} [{String.intercalate " " names}]"
  | none =>
    if conflict p.exacts then some "duplicate"
    else if conflict p.shapes then some "overlap"
    else if p.patterns.any (fun q => decide (¬(slots (spine q.args)).Nodup)) then some "repeated"
    else none

def expected : Option (List String) :=
  (List.range 1024).mapM fun i => do
    let reply ← report i
    some s!"structural-v1 {i} {reply}"

def validate (reference : Option (List String)) (rows : List String) :=
  decide (reference = some rows)

theorem validate_iff (reference : Option (List String)) (rows : List String) :
    validate reference rows = true ↔ reference = some rows := decide_eq_true_iff

#guard report 4 == some "direct 1 [U64 Bool]"
#guard report 9 == some "relay 3 []"
#guard report 24 == some "direct 2 [U64 Bool]"
#guard report 32 == some "direct 1 [U64 Duo<U64,Bool>]"
#guard report 64 == some "direct 0 [U64 U64]"
#guard report 648 == some "overlap"
#guard report 770 == some "duplicate"
#guard report 896 == some "repeated"

end StructuralGrid

def main (args : List String) : IO Unit := do
  let (file,bad) ← match args with
    | [file] => pure (file,[])
    | file :: "--reject" :: first :: more => pure (file,first :: more)
    | _ => throw (IO.userError "expected structural case evidence")
  let rows ← IO.FS.lines file
  let reference := StructuralGrid.expected
  unless StructuralGrid.validate reference rows.toList do
    throw (IO.userError "invalid structural case transcript")
  for path in bad do
    let altered ← IO.FS.lines path
    if StructuralGrid.validate reference altered.toList then
      throw (IO.userError s!"accepted changed structural case evidence at {path}")
  IO.println s!"structural-v1 {rows.size} comparisons agree, {bad.length} mutations refused"
