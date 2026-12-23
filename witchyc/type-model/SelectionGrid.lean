import HeaderSelection
namespace SelectionCases
open Equations HeaderSelection

def wrap (t : Term) := Term.app (.head 2) t

def header (i : Nat) : Header :=
  let x := Term.slot 0
  let y := Term.slot 1
  let args :=
    match i with
    | 0 => [x,y]
    | 1 => [y,x]
    | 2 => [x,x]
    | 3 => [wrap x,x]
    | 4 => [wrap y,x]
    | 5 => [x,wrap y]
    | 6 => [wrap (wrap x),wrap x]
    | 7 => [y,wrap x]
    | 8 => [.head 0,.head 1]
    | 9 => [.head 1,x]
    | 10 => [wrap (.head 0),.head 1]
    | _ => [.head 1,wrap (wrap y)]
  let out := match i % 4 with
    | 0 => x
    | 1 => y
    | 2 => wrap x
    | _ => wrap y
  ⟨0, .app (.app (.head 3) x) y, args, out, i⟩

def point : Nat → Value × Value
  | 0 => (.head 0,.head 1)
  | 1 => (.head 1,.head 0)
  | 2 => (.app (.head 2) (.head 1),.head 1)
  | _ => (.head 0,.head 0)

def label : Value → String
  | .head 0 => "U64"
  | .head 1 => "Bool"
  | .app (.head 2) v => "Tag<" ++ label v ++ ">"
  | _ => "invalid"

def answer (i j k q : Nat) : Option String :=
  let (x,y) := point k
  let key := (header q).apply (fun slot => if slot = 0 then x else y)
  match select 96 [header i,header j] key with
  | some r => some s!"body {r.bodyId} {label x} {label y} {label r.output}"
  | none =>
    if [header i,header j].all (excludes 96 key) then some "missing" else none

def independentHead (i : Nat) : Header :=
  let x := Term.slot 0
  let duo := Term.app (.app (.head 3) x) (.slot 1)
  let receiver := if i < 4 then x else duo
  let args :=
    match i with
    | 0 | 6 => [x,wrap x]
    | 1 => [wrap x,x]
    | 2 | 7 => [.head 0,x]
    | 3 => [x,.head 1]
    | 4 => [duo,wrap duo]
    | _ => [wrap duo,duo]
  ⟨1,receiver,args,.head i,i⟩

-- The blanket X has its own slot. The other header uses the same
-- number for the first component of the receiver.
#guard !apart 96 (independentHead 0) (independentHead 4)
#guard apart 96 (independentHead 0) (independentHead 6)
#guard !covered { header 0 with output := .slot 2 }
#guard !apart 0 (header 0) (header 3)
#guard select 0 [header 0, header 3] ((header 0).apply (fun _ => .head 1)) = none

def expected : Option (List String) := do
  let mut rows := #[]
  for i in [0:12] do
    for j in [0:12] do
      let start := s!"selection-v1 {i} {j}"
      match solve 96 (joint (header i) (header j)) with
      | .exhausted => failure
      | .accept _ => rows := rows.push (start ++ " overlap")
      | .conflict =>
        rows := rows.push (start ++ " apart")
        for k in [0:4] do
          for (q,t) in [i,j,0,10].zipIdx do
            let result ← answer i j k q
            rows := rows.push s!"{start} {k} {t} {result}"
  for i in [0:8] do
    for j in [0:8] do
      let start := s!"selection-v1 scopes {i} {j}"
      match solve 96 (joint (independentHead i) (independentHead j)) with
      | .exhausted => failure
      | .accept _ => rows := rows.push (start ++ " overlap")
      | .conflict => rows := rows.push (start ++ " apart")
  return rows.toList

-- Compare a computed reference with the supplied lines. A failed
-- reference computation cannot certify any transcript.
def validate (reference : Option (List String)) (rows : List String) : Bool :=
  decide (reference = some rows)

theorem validate_iff (reference : Option (List String)) (rows : List String) :
    validate reference rows = true ↔ reference = some rows :=
  decide_eq_true_iff

-- Equating the receivers fixes X in both patterns. Cases 0 and 3
-- would then need X = Tag<X>, which has no finite solution.
#guard apart 96 (header 0) (header 3)
#guard !apart 96 (header 0) (header 2)
#guard answer 3 6 0 3 = some "body 3 U64 Bool Tag<Bool>"
#guard answer 3 6 0 6 = some "body 6 U64 Bool Tag<U64>"
#guard answer 6 3 0 0 = some "missing"

end SelectionCases

def main (args : List String) : IO Unit := do
  let (file,bad) ← match args with
    | [file] => pure (file,[])
    | file :: "--reject" :: first :: more => pure (file,first :: more)
    | _ => throw (IO.userError "expected selection evidence")
  let rows ← IO.FS.lines file
  let reference := SelectionCases.expected
  unless SelectionCases.validate reference rows.toList do
    throw (IO.userError "invalid selection transcript")
  for path in bad do
    let altered ← IO.FS.lines path
    if SelectionCases.validate reference altered.toList then
      throw (IO.userError s!"accepted a changed selection transcript at {path}")
  IO.println s!"selection-v1 {rows.size} comparisons agree, {bad.length} mutations refused"
