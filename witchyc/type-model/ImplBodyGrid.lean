import ImplBody

namespace ImplementationCases
open ImplBody Equations HeaderSelection Permissions

def shape (i : Nat) : Term :=
  let x := Term.slot 0
  let y := Term.slot 1
  match i with
  | 0 => x
  | 1 => y
  | 2 => .app (.head 2) x
  | 3 => .app (.head 2) y
  | 4 => .app (.app (.head 3) x) y
  | _ => .app (.app (.head 3) y) x

def expression (i : Nat) : Expr :=
  let x := Expr.arg 0
  let y := Expr.arg 1
  let l := Expr.left .this
  let r := Expr.right .this
  match i with
  | 0 => l
  | 1 => r
  | 2 => x
  | 3 => y
  | 4 => .tag l
  | 5 => .tag r
  | 6 => .tag x
  | 7 => .tag y
  | 8 => .duo x y
  | 9 => .duo y x
  | 10 => .duo l r
  | _ => .duo r l

def render : Expr → String
  | .this => "receiver"
  | .arg i => s!"arg{i}"
  | .left .this => "field0"
  | .right .this => "field1"
  | .left x => s!"left({render x})"
  | .right x => s!"right({render x})"
  | .tag x => s!"tag({render x})"
  | .duo x y => s!"duo({render x},{render y})"

def written : Value → String
  | .head 0 => "U64"
  | .head 1 => "Bool"
  | .app (.head 2) v => s!"Tag<{written v}>"
  | .app (.app (.head 3) x) y => s!"Duo<{written x},{written y}>"
  | _ => "invalid"

def point : Nat → Data × Data × List Data
  | 0 => (.num 42,.flag true,[.num 10,.flag false])
  | 1 => (.num 42,.num 52,[.num 10,.num 20])
  | _ => (.flag true,.num 42,[.flag false,.num 10])

def bits : Nat → Nat
  | 0 => 0
  | 1 => 1
  | 2 => 2
  | 3 => 4
  | _ => 7

def header (ty : Nat) : Header := ⟨0, shape 4, [.slot 0,.slot 1], shape ty, 0⟩

-- Only the output operation needs a host assumption. It may allocate
-- and block, never reenter or suspend. The graph checks its use.
def catalog (n : String) : Option Guarantees :=
  if n = "Console.print_int" then some (mask 4 true) else none

def library (ty term : Nat) (writes : Bool) (declared : Nat) : Library :=
  let action := if writes then [EffectGraph.Action.external "Console.print_int"] else []
  let effects := mask (if writes then 4 else 7) true
  ⟨[header ty], fun i => if i == 0 then some (mask (bits declared) true) else none,
    [⟨⟨effects,action⟩,expression term⟩], ["Console.print_int"]⟩

def answer (pt ty e : Nat) (writes : Bool) (d g : Nat) : Option String := do
  let (x,y,args) := point pt
  let r := Data.duo x y
  let k : Key := ⟨0,r.ty,args.map Data.ty⟩
  let lib := library ty e writes d
  let want := mask (bits g) true
  let result := approve 96 lib catalog k want
  if infer (header ty) (expression e) ≠ some (shape ty) then
    guard result.isNone
    return "type"
  if !(validate lib catalog && accepts want (mask (bits d) true)) then
    guard result.isNone
    return "effect"
  let chosen ← result
  let b ← lib.definitions[chosen.bodyId]?
  let value ← run r args b.value
  guard (chosen.output == value.ty)
  let op := if writes then "write 3" else "pure 0"
  return s!"body {written x.ty} {written y.ty} {written value.ty} {render b.value} {op} {bits d} {bits g}"

def expected : Option (List String) := do
  let mut rows := #[]
  for pt in [:3] do
    for ty in [:6] do
      for e in [:12] do
        let outcome ← answer pt ty e false 4 4
        rows := rows.push s!"impl-body-v1 value {pt} {ty} {e} {outcome}"
    for w in [:2] do
      for d in [:5] do
        for g in [:5] do
          let outcome ← answer pt 0 0 (w == 1) d g
          rows := rows.push s!"impl-body-v1 effect {pt} {w} {d} {g} {outcome}"
  return rows.toList

-- A failed reference computation cannot certify a refusal.
def agrees (reference : Option (List String)) (rows : List String) : Bool :=
  decide (reference = some rows)

theorem agrees_iff (reference : Option (List String)) (rows : List String) :
    agrees reference rows = true ↔ reference = some rows := decide_eq_true_iff

-- The slots have equal types at this call. The method must return
-- the first slot for every instantiation.
#guard answer 1 0 1 false 0 0 = some "type"
#guard answer 1 0 0 false 0 0 = some "body U64 U64 U64 field0 pure 0 0 0"
#guard answer 1 0 2 false 0 0 = some "body U64 U64 U64 arg0 pure 0 0 0"
#guard answer 0 0 0 true 1 0 = some "effect"
#guard answer 0 0 0 false 0 1 = some "effect"
#guard answer 2 0 0 true 3 3 = some "body Bool U64 Bool field0 write 3 4 4"
#guard !(validate { library 0 0 true 3 with grants := [] } catalog)
#guard !(validate (library 0 0 true 3) (fun _ => none))
#guard !(validate { library 0 0 false 3 with definitions := [] } catalog)
#guard !(validate { library 0 0 false 3 with bounds := fun _ => none } catalog)

end ImplementationCases

def main (args : List String) : IO Unit := do
  let (file,bad) ← match args with
    | [path] => pure (path, [])
    | path :: "--reject" :: first :: more => pure (path, first :: more)
    | _ => throw (IO.userError "expected impl body evidence")
  let rows ← IO.FS.lines file
  let expected := ImplementationCases.expected
  unless ImplementationCases.agrees expected rows.toList do
    throw (IO.userError "invalid impl body transcript")
  for path in bad do
    let altered ← IO.FS.lines path
    if ImplementationCases.agrees expected altered.toList then
      throw (IO.userError s!"accepted a changed impl body transcript at {path}")
  IO.println s!"impl-body-v1 {rows.size} comparisons agree, {bad.length} mutations refused"
