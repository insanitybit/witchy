import OrderedHeaders

/- Five choices of input in forward or reversed declaration order.
   The 7, 8 and 10 entry groups exercise the unindexed path, the
   first indexed size and multiple entries at one constructor. -/
namespace ImplIndexGrid
open Equations HeaderSelection OrderedHeaders

def key (i : Nat) : Term :=
  match i with
  | 6 => .app (.head 20) (.head 0)
  | 7 => .app (.head 20) (.head 5)
  | 8 => .app (.head 20) (.head 3)
  | 9 => .app (.head 20) (.head 2)
  | 10 => .app (.head 20) (.head 4)
  | n => .head n

def group (family : Nat) := if family < 30 then family % 5 else 5 + family % 3

def count (family : Nat) : Nat :=
  let size := if family < 30 then family / 5 else (family - 30) / 3
  match size % 3 with
  | 0 => 7
  | 1 => 8
  | _ => 10

def blanket (kind : Nat) : Bool := kind == 2 || kind == 3 || kind == 7

def call (kind : Nat) (ty : Term) (flag : Term) (self a : Term) : Header :=
  let b := match kind with
    | 4 | 6 => Term.head 3
    | 5 | 7 => .app (.head 20) a
    | _ => a
  let flag := if kind == 7 then Term.app (.head 20) flag else flag
  let receiver := if blanket kind then self
    else if kind == 4 then .app (.head 21) ty
    else if kind == 6 then .app (.head 21) (.app (.head 20) ty)
    else .head 22
  let inputs := if kind % 2 == 1 then [flag, b] else [b, flag]
  ⟨0,receiver,inputs,.head 3,0⟩

def declaration (family pos : Nat) : Header :=
  let kind := group family
  let reversed := if family < 30 then family >= 15 else family >= 39
  let i := if reversed then count family - 1 - pos else pos
  let variableInput := blanket kind && i == 2
  let flag := if kind == 7 then (if variableInput then Term.slot 0 else key 11)
    else if variableInput then key 3 else key 5
  let entry := call kind (key i) flag (.slot 0) (if variableInput then .slot 0 else key i)
  {entry with bodyId := pos}

def requestKey (kind j : Nat) : Key :=
  let input := key (j % 12)
  let flag := if kind == 7 then (if j < 12 then key 11 else input)
    else if j < 12 then key 5 else key 3
  (call kind input flag input input).apply (fun _ => .head 0)

def choice (family : Nat) : Input :=
  if count family < 8 then unindexed
  else match group family with
    | 4 => parameter 0
    | 5 | 7 => childInput 1 0
    | 6 => childReceiver 0 0
    | n => column (n % 2)

def showEntries (hs : List Header) : String :=
  "[" ++ String.intercalate "," (hs.map fun h => toString h.bodyId) ++ "]"

def report (seed : Nat) : Option String := do
  let family := seed / 24
  let k := requestKey (group family) (seed % 24)
  let input := choice family
  let hs := (List.range (count family)).map (declaration family)
  let stop := (seed * 7 + 3) % (hs.length + 1)
  let all := candidates input k hs
  let prior := earlier input.tag (input.query k) stop hs
  let reply ← check input 128 hs k
  let selected := match reply with
    | none => "missing"
    | some r => toString r.bodyId
  return s!"impl-index-v1 {seed} {showEntries all} {stop} {showEntries prior} {selected}"

def expected : Option (List String) := (List.range 1152).mapM report

def validate (reference : Option (List String)) (rows : List String) : Bool :=
  decide (reference = some rows)

theorem validate_iff (reference : Option (List String)) (rows : List String) :
    validate reference rows = true ↔ reference = some rows := decide_eq_true_iff

end ImplIndexGrid

def main (args : List String) : IO Unit := do
  let (file,bad) ← match args with
    | [file] => pure (file,[])
    | file :: "--reject" :: first :: more => pure (file,first :: more)
    | _ => throw (IO.userError "expected impl index evidence")
  let rows ← IO.FS.lines file
  let reference := ImplIndexGrid.expected
  unless ImplIndexGrid.validate reference rows.toList do
    throw (IO.userError "invalid impl index transcript")
  for path in bad do
    let altered ← IO.FS.lines path
    if ImplIndexGrid.validate reference altered.toList then
      throw (IO.userError s!"accepted changed impl index evidence at {path}")
  IO.println s!"impl-index-v1 {rows.size} comparisons agree, {bad.length} mutations refused"
