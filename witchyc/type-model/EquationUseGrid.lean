import EquationUse

namespace EquationUseGrid
open EquationUse EquationScope NestedOrigin Lending

def step := Life.step 0
def window (_ t : Nat) : Prop := t < 2

-- Each body borrows one field of self. At start 0 the borrow
-- exists through the read at 1. At 2 the owner can change again.
def change : Change := ⟨7, some 0⟩

def mayWrite (t : Nat) : Bool := decide (2 ≤ t)

theorem mayWrite_iff (t : Nat) :
    mayWrite t = true ↔ permitted window step 7 t [change] := by
  simp [mayWrite, permitted, window, change, live, step]

def observe (c : Call) (write : Option Nat) : String :=
  if !matchesEquation c then "arity"
  else if !accept c.bounds c.declared c.promise then "signature"
  else if !check c then "lifetime"
  else if write.any (fun t => !mayWrite t) then "write" else "ok"

theorem accepted {c : Call} {write : Option Nat} (ok : observe c write = "ok") :
    check c = true ∧ ∀ t, write = some t → permitted window step 7 t [change] := by
  unfold observe at ok
  split at ok <;> try contradiction
  split at ok <;> try contradiction
  split at ok <;> try contradiction
  split at ok <;> try contradiction
  rename_i checked allowed
  refine ⟨by simpa using checked, ?_⟩
  intro t equal
  apply (mayWrite_iff t).mp
  simpa [equal] using allowed

def row (n : Nat) : String :=
  let caller := 128 ≤ n
  let k := (n - 128) % 24
  let mode := if caller then k / 4 else 5
  let bits := if caller then (n - 128) / 24 else n / 8
  let signature := if caller then 0 else n % 4
  let fixed := decide (n < 128 ∧ n % 8 ≥ 4)
  let formal := if bits % 8 ≥ 4 then 4 else if bits % 2 = 0 then 2 else 3
  let e : Equation := ⟨1,[formal],[],[if fixed then none else some formal]⟩
  let origin := if fixed then Life.permanent else step
  let declared := match signature with
    | 0 => origin
    | 2 => Life.permanent
    | _ => step
  let args := match mode with
    | 0 => []
    | 1 => [step,step]
    | _ => [step]
  let request := if mode = 2 then Life.permanent else step
  let c : Call := ⟨e,args,fun _ => step,[],⟨step,[]⟩,⟨declared,[]⟩,⟨origin,[]⟩,⟨request,[]⟩⟩
  let write := match mode with
    | 3 => some 0
    | 4 => some 2
    | _ => none
  let answer := observe c write
  let key := s!"equation-use-v1 {n} {answer}"
  if answer != "ok" then key else
    let inputs := bits / 8
    let element := if bits % 4 ≥ 2 then "Bool" else "U64"
    let returned := if signature = 3 then "receiver" else "step"
    s!"{key} {inputs} {element} {returned}"

#guard row 0 = "equation-use-v1 0 ok 0 U64 step"
#guard row 2 = "equation-use-v1 2 lifetime"
#guard row 3 = "equation-use-v1 3 ok 0 U64 receiver"
#guard row 5 = "equation-use-v1 5 signature"
#guard row 128 = "equation-use-v1 128 arity"
#guard row 140 = "equation-use-v1 140 write"
#guard row 319 = "equation-use-v1 319 ok 0 Bool step"

def validate (rows : List String) := decide (rows = (List.range 320).map row)

theorem validate_iff (rows : List String) :
    validate rows = true ↔ rows = (List.range 320).map row :=
  decide_eq_true_iff

end EquationUseGrid

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected method use evidence")
  let rows ← IO.FS.lines file
  unless EquationUseGrid.validate rows.toList do
    throw (IO.userError "invalid method use transcript")
  IO.println s!"equation-use-v1 {rows.size} comparisons agree"
