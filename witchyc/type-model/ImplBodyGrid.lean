import CallChain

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

namespace ChainCases
open ImplBody Equations HeaderSelection Permissions ImplementationCases

-- Slot numbers are local to each header. Only the second declaration
-- varies its binder order. The intermediate type comes from the first
-- selection, independently of how we number the next two slots.
def second (reverse : Bool) : Header :=
  let x := Term.slot (if reverse then 1 else 0)
  let y := Term.slot (if reverse then 0 else 1)
  let rx := Term.app (.head 2) x
  ⟨1,rx,[y],.app (.app (.head 3) rx) y,1⟩

def method (e : Expr) (writes : Bool) : Body :=
  let action := if writes then [EffectGraph.Action.external "Console.print_int"] else []
  ⟨⟨mask (if writes then 4 else 7) true,action⟩,e⟩

def evidence (u : Library) (h : Header) (k : Key) (z : Result) (d : Nat) :
    Option String := do
  guard (h.bodyId == z.bodyId)
  let b ← u.definitions[z.bodyId]?
  let ρ ← instantiate 96 h k
  let id ← match k.traitId with
    | 0 => some "Make.start"
    | 1 => some "Finish.close"
    | _ => none
  let direct := if b.flow.code.isEmpty then 0 else 3
  return s!"{id} {written (ρ 0)} {written (ρ 1)} {written z.output} {render b.value} {direct} {bits d}"

def chain (pt rev first next writes make close need : Nat) : Option String := do
  let (x,y,args) := point pt
  let r := Data.duo x y
  let one : CallChain.Site := ⟨0,args⟩
  let two : CallChain.Site := ⟨1,[if pt == 2 then .flag true else .num 11]⟩
  let h := header 3
  let j := second (rev == 1)
  let a := expression (match first with | 0 => 5 | 1 => 7 | 2 => 4 | _ => 6)
  let b := match next with
    | 0 => Expr.duo .this (.arg 0)
    | 1 => Expr.duo (.arg 0) .this
    | _ => Expr.duo .this .this
  let promise := fun i => mask (bits i) true
  let lib : Library :=
    ⟨[h,j],fun i => [promise make,promise close][i]?,
      [method a (writes % 2 == 1),method b (writes / 2 == 1)],["Console.print_int"]⟩
  let choice := CallChain.check OrderedHeaders.receiver 96 lib catalog (promise need) r.ty [one,two]
  if infer h a ≠ some h.output ∨ infer j b ≠ some j.output then
    guard choice.isNone
    return "type"
  if !(validate lib catalog && accepts (promise need) (promise make) &&
       accepts (promise need) (promise close)) then
    guard choice.isNone
    return "effect"
  let ([f,g],out) ← choice | none
  let last ← CallChain.result lib r [one,two] [f,g]
  guard (last.ty == out)
  let start ← evidence lib h (one.key r.ty) f make
  let finish ← evidence lib j (two.key f.output) g close
  return s!"{start} {finish} need {bits need}"

def expected : Option (List String) := do
  let mut rows := #[]
  for p in [:3] do
    for rev in [:2] do
      for a in [:4] do
        for b in [:3] do
          let result ← chain p rev a b 0 0 0 0
          rows := rows.push s!"call-chain-v1 value {p} {rev} {a} {b} {result}"
      for w in [:4] do
        for m in [:4] do
          for c in [:4] do
            for g in [:4] do
              let result ← chain p rev 0 0 w m c g
              rows := rows.push s!"call-chain-v1 effect {p} {rev} {w} {m} {c} {g} {result}"
  return rows.toList

#guard chain 0 1 0 0 0 0 0 0 = some
  "Make.start U64 Bool Tag<Bool> tag(field1) 0 0 Finish.close U64 Bool Duo<Tag<Bool>,U64> duo(receiver,arg0) 0 0 need 0"
#guard chain 1 0 2 0 0 0 0 0 = some "type"
#guard chain 1 0 0 1 0 0 0 0 = some "type"
#guard chain 1 0 0 0 2 0 1 0 = some "effect"
#guard chain 0 1 0 0 0 2 0 2 = some "effect"
#guard chain 2 0 0 0 3 3 3 3 = some
  "Make.start Bool U64 Tag<U64> tag(field1) 3 4 Finish.close U64 Bool Duo<Tag<U64>,Bool> duo(receiver,arg0) 3 4 need 4"

end ChainCases

def main (args : List String) : IO Unit := do
  let (chains,args) := match args with
    | "--chains" :: rest => (true,rest)
    | _ => (false,args)
  let name := if chains then "call-chain-v1" else "impl-body-v1"
  let (file,bad) ← match args with
    | [path] => pure (path, [])
    | path :: "--reject" :: first :: more => pure (path, first :: more)
    | _ => throw (IO.userError s!"expected {name} evidence")
  let rows ← IO.FS.lines file
  let expected := if chains then ChainCases.expected else ImplementationCases.expected
  unless ImplementationCases.agrees expected rows.toList do
    throw (IO.userError s!"invalid {name} transcript")
  for path in bad do
    let altered ← IO.FS.lines path
    if ImplementationCases.agrees expected altered.toList then
      throw (IO.userError s!"accepted a changed {name} transcript at {path}")
  IO.println s!"{name} {rows.size} comparisons agree, {bad.length} mutations refused"
