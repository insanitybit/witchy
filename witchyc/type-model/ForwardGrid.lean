import Forward

namespace Forward.Grid
open Scope Premises Inherited

def types : Context
  | 0 | 1 => some .ty
  | _ => none

def slots : Context
  | 0 | 1 | 2 => some .ty
  | _ => none

def source : Frame := ⟨types, slots, .var 2, Example.env⟩

def bit (seed i : Nat) : Nat := (seed / 2^i) % 2

def argument (seed : Nat) : Nat → Term
  | 0 => .var (bit seed 4)
  | 1 => .var (bit seed 5)
  | i => .var i

theorem argument_kind (seed i : Nat) (a : Kind) (h : slots i = some a) :
    Has types slots (argument seed i) a := by
  cases i with
  | zero =>
    cases h
    have small : bit seed 4 < 2 := Nat.mod_lt _ (by decide)
    have pair : bit seed 4 = 0 ∨ bit seed 4 = 1 := by omega
    rcases pair with eq | eq <;> simp only [argument, eq] <;> exact .var rfl
  | succ i =>
    cases i with
    | zero =>
      cases h
      have small : bit seed 5 < 2 := Nat.mod_lt _ (by decide)
      have pair : bit seed 5 = 0 ∨ bit seed 5 = 1 := by omega
      rcases pair with eq | eq <;> simp only [argument, eq] <;> exact .var rfl
    | succ i => exact .var h

theorem valid (seed : Nat) : ContextOK source slots (argument seed) := by
  refine ⟨.var rfl, ?_, argument_kind seed⟩
  intro i a h
  match i with
  | 0 | 1 => cases h; decide
  | _+2 => contradiction

def bound (traitId slot item : Nat) : Bound :=
  ⟨⟨traitId, [.var slot]⟩, [⟨0, .head item⟩]⟩

def order (seed i : Nat) (xs : List Bound) : List Bound :=
  if bit seed i = 1 then xs.reverse else xs

def needs (seed : Nat) : List Bound :=
  order seed 6 [bound 1 0 (bit seed 0), bound (bit seed 7) 1 (bit seed 1)]

def available (seed : Nat) : List Bound :=
  order seed 8 [bound 1 0 (bit seed 2), bound 1 1 (bit seed 3)]

def decision (seed : Nat) : Bool :=
  discharge source slots (argument seed) (needs seed) (available seed) 1

theorem fulfill (seed : Nat) (h : decision seed = true) :
    Fulfills source slots (argument seed) (needs seed) (available seed) :=
  sound (valid seed) h

def row (seed : Nat) : String :=
  let verdict := if decision seed then s!"accept {bit seed 4} {bit seed 5} 2" else "refuse"
  s!"forward-v1 {seed} {verdict}"

def check (rows : List String) : Bool :=
  decide (rows = (List.range 512).map row)

theorem checked {rows : List String} (ok : check rows = true) (seed : Nat) (h : seed < 512) :
    rows[seed]? = some (row seed) := by
  have eq : rows = (List.range 512).map row := of_decide_eq_true ok
  rw [eq, List.getElem?_map, List.getElem?_range h]
  rfl

#guard decision 0
#guard !decision 1
#guard !decision 2
#guard decision 22
#guard decision 511

end Forward.Grid

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected a forwarding transcript")
  let rows ← IO.FS.lines file
  if !Forward.Grid.check rows.toList then
    throw (IO.userError "invalid forwarding transcript")
  IO.println s!"forward-v1 {rows.size} comparisons agree"
