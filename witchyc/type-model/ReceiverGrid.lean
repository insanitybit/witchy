import ReceiverAlias

namespace ReceiverAlias.Grid
open Equations HeaderSelection

def fuel := 96
def word : Term := .head 0
def flag : Term := .head 1
def pair (a b : Term) : Term := .app (.app (.head 2) a) b
def a : Term := .slot 0
def b : Term := .slot 1

-- Alias 0 is the spelling used by the impl. Alias 1 swaps its
-- own two input slots. The seventh spelling supplies a default.
def table (shape : Nat) : Table
  | 0 => some <| match shape with
    | 0 => ⟨2,[],.term (pair a b)⟩
    | 1 => ⟨2,[],.term (pair b a)⟩
    | 2 => ⟨2,[],.use 1 [b,a]⟩
    | 3 => ⟨1,[],.term (pair a a)⟩
    | 4 => ⟨1,[],.term (pair word a)⟩
    | 5 => ⟨1,[],.term (pair a flag)⟩
    | 6 => ⟨2,[],.use 1 [a,b]⟩
    | _ => ⟨2,[],.term (pair b b)⟩
  | 1 => some ⟨2,[],.term (pair b a)⟩
  | _ => none

def general (shape : Nat) (back : Bool) : Impl :=
  let n := if shape < 3 then 3 else 2
  let var := fun i => Term.slot (if back then n-1-i else i)
  let args := if shape == 6 then [var 0,flag] else
    if shape < 3 || shape == 7 then [var 0,var 1] else [var 0]
  let arg := if shape == 7 then var 0 else var (n-1)
  ⟨4,n,[],.use 0 args,[arg],var 0,30⟩

def second (other : Nat) : Impl :=
  let r := match other with
    | 0 => Term.head 3
    | 1 => pair flag word
    | 2 => pair word word
    | _ => pair flag flag
  ⟨4,0,[],.term r,[flag],flag,31⟩

def group (shape other order binders : Nat) : List Impl :=
  let xs := [general shape (binders == 1),second other]
  if order == 1 then xs.reverse else xs

def key (n : Nat) : Key :=
  let v := fun k => Value.head ((n/k)%2)
  ⟨4,.app (.app (.head 2) (v 1)) (v 2),[v 4]⟩

def label : Value → String
  | .head 0 => "U64"
  | .head 1 => "Bool"
  | _ => "invalid"

def decision (ds : Table) (src : List Impl) (k : Key) : Option String := do
  let hs ← prepare ds fuel src
  let [h,g] := hs | none
  if !coherent fuel hs then
    let .accept _ := solve fuel (joint h g) | none
    return "refuse overlap"
  let some r := select fuel hs k | do
    guard (hs.all (excludes fuel k))
    return "refuse missing"
  let slot := hs.findIdx (·.bodyId == r.bodyId)
  let d ← src[slot]?
  let picked ← hs[slot]?
  let ρ ← instantiate fuel picked k
  let args := (List.range d.arity).map ρ
  guard (verify ds fuel src [] k ⟨slot,args,r⟩)
  let body := if r.bodyId == 30 then "alias" else "direct"
  let values := if args.isEmpty then "-" else String.intercalate "," (args.map label)
  return s!"accept Give Pair {slot} {body} {values} {label r.output}"

def transcript : Option String := do
  let mut rows := #[]
  for shape in [:8] do
    for other in [:4] do
      for order in [:2] do
        for binders in [:2] do
          let xs := group shape other order binders
          for point in [:8] do
            let answer ← decision (table shape) xs (key point)
            rows := rows.push s!"receiver-v1 {shape} {other} {order} {binders} {point} {answer}"
  return String.intercalate "\n" rows.toList ++ "\n"

-- The outer alias swaps its two arguments. The inner alias drops
-- the second but requires a bound on it. Both have private slots.
def restricted : Table
  | 0 => some ⟨2,[],.use 1 [b,a]⟩
  | 1 => some ⟨2,[⟨9,b⟩],.term a⟩
  | _ => none

def written : Impl := ⟨4,2,[⟨9,a⟩],.use 0 [a,b],[a],b,37⟩
def proof : Evidence := ⟨0,[.head 0,.head 1],⟨37,.head 1⟩⟩
def k : Key := ⟨4,.head 1,[.head 0]⟩
def facts : Facts := [(9,.head 0)]

def mutations : List Evidence :=
  [{proof with origin := 1}, {proof with args := []},
   {proof with args := [.head 0]}, {proof with args := proof.args ++ [.head 0]},
   {proof with args := proof.args.reverse}, {proof with args := [.head 0,.head 0]},
   {proof with result := ⟨36,.head 1⟩}, {proof with result := ⟨37,.head 0⟩}]

def controls : Bool :=
  let run := verify restricted fuel [written] facts k
  let cycle : Table := fun _ => some ⟨2,[],.use 0 [b,a]⟩
  let bad := fun x => (enter restricted fuel x).isNone
  run proof && mutations.all (fun m => !(run m)) &&
  !(verify restricted fuel [written] [] k proof) &&
  !(verify restricted fuel [written] [(9,.head 1)] k proof) &&
  !(verify restricted fuel [written,written] facts k proof) &&
  !(verify restricted 1 [written] facts k proof) &&
  bad {written with inputs := []} && bad {written with arity := 3} &&
  bad {written with needs := []} && bad {written with needs := [⟨9,b⟩]} &&
  bad {written with receiver := .use 0 [a]} && bad {written with receiver := .use 7 [a,b]} &&
  bad {written with output := .slot 2} && bad {written with receiver := .use 0 [a,.slot 2]} &&
  (enter cycle fuel written).isNone &&
  universal [some 1,some 0] && !(universal [some 0,some 0]) && !(universal [none,some 1])

end ReceiverAlias.Grid
open ReceiverAlias.Grid

def main (args : List String) : IO Unit := do
  unless controls do throw (IO.userError "receiver controls")
  let some result := transcript | throw (IO.userError "unresolved header")
  let file :: changes := args | throw (IO.userError "expected an observation file")
  unless (← IO.FS.readFile file) == result do throw (IO.userError "receiver-v1 mismatch")
  if !changes.isEmpty then
    let "--reject" :: bad := changes | throw (IO.userError "expected --reject")
    unless bad.length == 12 do throw (IO.userError "expected twelve changed observations")
    for altered in bad do
      if (← IO.FS.readFile altered) == result then throw (IO.userError s!"unchanged {altered}")
  IO.println s!"receiver-v1 1024 comparisons agree, {mutations.length} invalid records rejected"
  if !changes.isEmpty then IO.println "receiver-v1 12 changed transcripts refused"
