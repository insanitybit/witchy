import HeaderInputs

namespace InputCases
open Equations HeaderSelection HeaderInputs

def shown : Value → String
  | .head 0 => "U64"
  | .head 1 => "Bool"
  | .app (.head 2) t => s!"Boxed<{shown t}>"
  | .app (.app (.head 3) a) b => s!"Duo<{shown a},{shown b}>"
  | _ => "invalid"

def duo (a b : Term) : Term := .app (.app (.head 3) a) b
def provider (shape binders : Nat) : Header :=
  let t := Term.slot binders
  let z := Term.slot (1 - binders)
  let second := match shape with
    | 0 => t
    | 1 => Term.app (.head 2) t
    | 2 => duo z t
    | 3 => z
    | 4 => Term.app (.head 2) z
    | _ => duo t t
  ⟨0,.app (.head 4) z,[t,second],.head 0,0⟩

-- The caller's X and Y keep distinct slots even when their types
-- are equal. The provider of Give has its own private slot.
def query (z : Nat) : Header :=
  ⟨0,.app (.head 4) (.head z),[.slot 1,.slot 0],.head 0,0⟩

def anchor (seed : Nat) : Equations :=
  if seed = 0 then [] else
  if seed ≤ 2 then [(.slot (right 1),.head (seed-1))] else
    let source : Header := ⟨1,.app (.head 5) (.slot 2),[.slot 2],.slot 2,1⟩
    let site : Header := ⟨1,.app (.head 5) (.head (seed-3)),[.slot 1],.head 0,0⟩
    bind source site

def hint (n : Nat) : Equations :=
  if n = 0 then [] else
    let t := match n with
      | 1 => Term.head 0
      | 2 => Term.head 1
      | 3 => Term.app (.head 2) (.head 0)
      | _ => duo (.head 1) (.head 0)
    [(.slot (right 0),t)]

def run (shape z seed arg order binders : Nat) : Option String := do
  let h := provider shape binders
  let goal := query z
  let link := bind h goal
  let other := anchor seed
  let qs := (if order = 0 then link ++ other else other ++ link) ++ hint arg
  let t := renumber right (.app (.slot 1) (.slot 0))
  -- Exhaustion, an invalid plan and a source refusal have distinct
  -- meanings. Check closure even for the negative examples.
  guard (closed qs 4)
  match answer qs 4 t with
  | none => return "refuse"
  | some (.app x y) =>
    let key : Key := ⟨0,.app (.head 4) (.head z),[x,y]⟩
    let ρ ← instantiate 96 h key
    guard (h.apply ρ == key)
    return s!"accept {shown x} {shown y} Link.weight {shown (ρ 0)} {shown (ρ 1)}"
  | _ => none

def expected : Option (List String) := do
  let mut rows := #[]
  for s in [:6] do
    for z in [:2] do
      for a in [:5] do
        for b in [:5] do
          for i in [:2] do
            for j in [:2] do
              let result ← run s z a b i j
              rows := rows.push s!"header-inputs-v1 {s} {z} {a} {b} {i} {j} {result}"
  return rows.toList

def agrees (reference : Option (List String)) (rows : List String) : Bool :=
  decide (reference = some rows)

theorem agrees_iff (reference : Option (List String)) (rows : List String) :
    agrees reference rows = true ↔ reference = some rows := decide_eq_true_iff

#guard run 2 1 3 0 0 0 = some "accept U64 Duo<Bool,U64> Link.weight U64 Bool"
#guard run 2 1 3 0 1 1 = some "accept U64 Duo<Bool,U64> Link.weight Bool U64"
#guard run 2 1 4 4 0 1 = some "refuse"
#guard run 1 1 0 3 0 1 = some "refuse"
#guard run 0 0 0 2 0 0 = some "accept Bool Bool Link.weight Bool U64"

end InputCases

def main (args : List String) : IO Unit := do
  let (file,bad) ← match args with
    | [path] => pure (path, [])
    | path :: "--reject" :: first :: more => pure (path, first :: more)
    | _ => throw (IO.userError "expected header input evidence")
  let rows ← IO.FS.lines file
  let expected := InputCases.expected
  unless InputCases.agrees expected rows.toList do
    throw (IO.userError "invalid header input transcript")
  for path in bad do
    let altered ← IO.FS.lines path
    if InputCases.agrees expected altered.toList then
      throw (IO.userError s!"accepted altered header input transcript at {path}")
  IO.println s!"header-inputs-v1 {rows.size} comparisons agree, {bad.length} mutations refused"
