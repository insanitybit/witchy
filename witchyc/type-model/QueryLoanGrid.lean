import QueryLoan

namespace QueryCases
open QueryLoan QueryLoan.Example

def donor : Nat → Path
  | 0 => .item
  | 1 => .held
  | 2 => .entry
  | _ => .key

def field : Path → String
  | .item => "q.value"
  | .held => "self.value"
  | .entry => "&self.number"
  | .key => "&q.number"

def assignment (shared : Nat) (p : Path) : Nat :=
  if shared = 1 ∧ p = .item then addresses .held else addresses p

def signature (name : String) (loans : List Nat) : String :=
  name ++ "(" ++ String.intercalate "," (loans.map toString) ++ ")"

def showClaim (claim : Claim) : Option String := do
  let method := signature "Entry.read#0"
  let calls ← match claim.origins with
    | [x] => some (method x)
    | [y,x] => some (signature "query" y ++ " " ++ method x)
    | [z,y,x] => some (signature "relay" z ++ " " ++ signature "query" y ++ " " ++ method x)
    | _ => none
  return s!"accept {calls} {field claim.donor} -> {claim.result}"

def run (t b n shared a later : Nat) : Option String := do
  let tied := t == 1
  let p := donor b
  let args := assignment shared
  let es := if later = 0 then before a else after a
  match check tied p n args es with
  | .badBody => return "refuse lifetime"
  | .busy => return "refuse loan"
  | .returns dest loans =>
    let report := Claim.mk p dest (route tied args n)
    guard (report.origins.head? == some loans)
    guard (validate tied p n args es report)
    showClaim report

def grid : Option (List String) := do
  let mut rows := #[]
  for t in [:2] do
    for b in [:4] do
      for n in [:3] do
        for shared in [:2] do
          for a in [:5] do
            for later in [:2] do
              let verdict ← run t b n shared a later
              rows := rows.push s!"query-loan-v1 {t} {b} {n} {shared} {a} {later} {verdict}"
  return rows.toList

def agrees (expected : Option (List String)) (rows : List String) : Bool :=
  decide (expected = some rows)

theorem agrees_iff (expected : Option (List String)) (rows : List String) :
    agrees expected rows = true ↔ expected = some rows := decide_eq_true_iff

#guard run 0 0 0 1 0 1 = some "refuse lifetime"
#guard run 1 3 1 0 0 1 = some "refuse lifetime"
#guard run 0 2 0 0 0 0 = some "accept Entry.read#0(2,1) &self.number -> 2"
#guard run 0 2 1 0 0 0 = some "refuse loan"
#guard run 1 0 2 1 0 0 =
  some "accept relay(2,1,1) query(2,1,1) Entry.read#0(2,1,1) q.value -> 1"
#guard run 1 0 2 0 3 0 =
  some "accept relay(2,1,0) query(2,1,0) Entry.read#0(2,1,0) q.value -> 0"

end QueryCases

def main (args : List String) : IO Unit := do
  let (file,bad) ← match args with
    | [path] => pure (path, [])
    | path :: "--reject" :: first :: more => pure (path, first :: more)
    | _ => throw (IO.userError "expected query loan evidence")
  let rows ← IO.FS.lines file
  let expected := QueryCases.grid
  unless QueryCases.agrees expected rows.toList do
    throw (IO.userError "invalid query loan transcript")
  for path in bad do
    let altered ← IO.FS.lines path
    if QueryCases.agrees expected altered.toList then
      throw (IO.userError s!"accepted altered query loan transcript at {path}")
  IO.println s!"query-loan-v1 {rows.size} comparisons agree, rejected {bad.length} mutations"
