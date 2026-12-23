import EquationScope

namespace EquationScopeGrid
open EquationScope Scope

-- Source identities differ from their positions. Swap both the header
-- order and the two local spellings in half of the examples.
def exampleFor (seed : Nat) : Equation :=
  let declared := seed % 3
  let bound := (seed / 3) % 3
  let locals := (if seed < 225 then [4, 5] else [5, 4]).take bound
  let header := if seed < 225 then [2, 3] else [3, 2]
  let pick (i : Nat) : Region := match i % 5 with
    | 0 => some (locals[0]?.getD 6)
    | 1 => some (locals[1]?.getD 6)
    | 2 => some 2
    | 3 => some 3
    | _ => none
  ⟨declared,locals,header,[pick (seed / 9),pick (seed / 45)]⟩

def describe : Term → String
  | .head 0 => "static"
  | .var i => toString i
  | _ => "invalid"

def answer (seed : Nat) : String :=
  let e := exampleFor seed
  match elaborate e with
  | some terms => s!"bound {e.locals.length} {String.intercalate " " (terms.map describe)}"
  | none => if e.locals.length = e.arity then "free" else "arity"

#guard answer 0 = "free"
#guard answer 1 = "arity"
#guard answer 4 = "bound 1 0 0"
#guard answer 17 = "bound 2 1 0"
#guard answer 108 = "bound 0 0 0"
#guard answer 333 = "bound 0 1 1"
#guard answer 449 = "bound 2 static static"
#guard elaborate ⟨1,[4],[4],[some 4]⟩ = none
#guard elaborate ⟨2,[4,4],[],[some 4]⟩ = none
#guard elaborate ⟨1,[4],[],[some 5]⟩ = none
#guard elaborate ⟨2,[4,5],[2],[some 5,some 2,some 4,none]⟩ =
       some [.var 1,.var 2,.var 0,.head 0]

def expected := (List.range 450).map fun i => s!"equation-scope-v1 {i} {answer i}"
def validate (rows : List String) := decide (rows = expected)

theorem validate_iff (rows : List String) : validate rows = true ↔ rows = expected :=
  decide_eq_true_iff

end EquationScopeGrid

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected lifetime binder evidence")
  let rows ← IO.FS.lines file
  unless EquationScopeGrid.validate rows.toList do
    throw (IO.userError "invalid lifetime binder transcript")
  IO.println s!"equation-scope-v1 {rows.size} comparisons agree"
