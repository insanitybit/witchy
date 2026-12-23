import Payload

namespace Payload.Grid

def parameter (n i : Nat) : Graph :=
  [.base ⟨n,.stores i⟩,.base ⟨n,.same i⟩]

def applyTo (out body : Nat) (args : List Nat) : Graph :=
  .via .apply out body :: args.zipIdx.map fun (arg,i) => .bind out body i arg

-- 0 and 2 are two ordinary record receivers. 1 is the variable
-- receiver. Indices 4 and above name types in its definition. A
-- field with no authority (including Task) contributes no seed.
def graph (shape : Nat) : Graph :=
  let sink : Graph := [.base ⟨4,.authority⟩]
  let fixed : Graph := [.base ⟨4,.fixed⟩]
  let field : Graph := [.via .storage 1 5]
  match shape with
  | 0 => [.via .storage 1 3]
  | 1 => sink ++ [.via .storage 1 4]
  | 2 => [.via .storage 1 7]
  | 3 => [.base ⟨1,.authority⟩]
  | 4 => [.base ⟨8,.authority⟩,.via .storage 1 8]
  | 5 => sink ++ parameter 6 1 ++ applyTo 5 6 [4,3] ++ field
  | 6 => sink ++ parameter 6 0 ++ applyTo 5 6 [4,3] ++ field
  | 7 => sink ++ parameter 6 1 ++ applyTo 5 6 [4,4] ++ field
  | 8 => sink ++ [.base ⟨6,.stores 0⟩,.via .storage 6 4] ++ applyTo 5 6 [3] ++ field
  | 9 => sink ++ [.via .storage 1 4,.via .storage 1 3]
  | 10 => [.base ⟨1,.fixed⟩]
  | 11 => fixed ++ [.via .alias 1 4]
  | 12 => fixed ++ [.via .storage 5 4] ++ field
  | 13 => fixed ++ [.via .alias 6 4,.via .storage 5 6] ++ field
  | 14 => sink ++ parameter 6 1 ++ parameter 7 0 ++ applyTo 8 6 [7,3] ++
          applyTo 5 8 [4] ++ field
  | _ => field ++ [.via .storage 5 3]

def orders : List (List Nat) := [[0,1,2],[2,1,0],[1,2,0],[2,0,1]]

def label : Nat → String
  | 0 => "Left"
  | 1 => "Carrier"
  | 2 => "Right"
  | _ => "invalid"

def entry (u : Bool) (n : Nat) : Entry :=
  ⟨20+n,n,true,[⟨u,false⟩]⟩

def iface : View.Interface := ⟨3,[],[]⟩
def loan (u : Bool) : View.Loan := ⟨9,3,u⟩
def quiet : Permissions.Guarantees := ⟨false,false,false,true⟩

def table (u : Bool) : Permissions.Table := fun h k =>
  if h = iface ∧ k = 0 then some ⟨⟨u,false⟩,quiet⟩ else none

def heap (u : Bool) (target : Nat) : View.Heap := fun n =>
  if n = 9 then some (3,target,u) else none

def proof (u : Bool) (arm target : Nat) : Evidence :=
  ⟨arm,entry u target,handle iface (entry u target) (loan u)⟩

def check (g : Graph) (owners : List Nat) (u : Bool) (target : Nat) (p : Evidence) : Bool :=
  decide (permit g (owners.map (entry u)) iface (entry u target) (loan u) p
          (table u) (heap u target) 0 quiet = some (loan u))

def line (g : Graph) (owners : List Nat) (u : Bool) (target : Nat) : String :=
  let arms := (retain g (owners.map (entry u))).map Entry.owner
  let k := arms.idxOf target
  if check g owners u target (proof u k target) then
    let labels := String.intercalate "," (arms.map label)
    s!"accept Dyn#{u}#Check {labels} {k} {label target}"
  else "refuse hidden"

def expected : String := Id.run do
  let mut rows := #[]
  for shape in [:16] do
    for (order,o) in orders.zipIdx do
      for mode in [:4] do
        for target in [:3] do
          let answer := line (graph shape) order (mode % 2 == 1) target
          rows := rows.push s!"payload-v1 {shape} {o} {mode} {target} {answer}\n"
  return String.join rows.toList

-- Check the actual proof fields, including the case where two layouts
-- and user methods have the same shape, and the case of a moved arm.
def mutations : List Evidence :=
  let p := proof true 1 2
  let h := p.handle
  let w := h.witness
  let alter := fun (v : View.Witness) => {p with handle := {h with witness := v}}
  [{p with arm := 2}, {p with arm := 0},
   {p with entry := entry true 0}, {p with entry := {p.entry with decl := 20}},
   {p with entry := {p.entry with clear := false}},
   {p with handle := {h with loan := ⟨9,2,true⟩}},
   {p with handle := {h with loan := ⟨9,3,false⟩}},
   alter {w with authority := true}, alter {w with owner := 0},
   alter {w with interface := ⟨4,[],[]⟩}, alter {w with interface := ⟨3,[.word],[]⟩},
   alter {w with entries := [⟨true,true⟩]}, alter {w with entries := []}]

def controls : Bool :=
  let u := true
  let es := [0,1,2]
  let g := graph 1
  let ordinary := proof u 1 2
  let cycle : Graph := [.via .storage 1 5,.via .storage 5 1]
  let closed := cycle ++ [.via .storage 5 4,.base ⟨4,.authority⟩]
  let pinned := parameter 5 0 ++ [.base ⟨4,.fixed⟩] ++ applyTo 1 5 [4]
  let box := parameter 5 0 ++ [.base ⟨4,.fixed⟩,.via .storage 6 5] ++ applyTo 1 6 [4]
  check g es u 2 ordinary && mutations.all (fun r => !(check g es u 2 r)) &&
  !(check g es u 1 (proof u 1 1)) &&
  check cycle es u 1 (proof u 1 1) && !(check closed es u 1 (proof u 1 1)) &&
  !(check pinned es u 1 (proof u 1 1)) && check box es u 1 (proof u 1 1)

end Payload.Grid
open Payload.Grid

def main (args : List String) : IO Unit := do
  unless controls do throw (IO.userError "invalid payload controls")
  let file :: remaining := args | throw (IO.userError "expected a payload comparison")
  let models := expected
  let seen ← IO.FS.readFile file
  unless seen == models do throw (IO.userError "payload-v1 mismatch")
  if !remaining.isEmpty then
    let "--reject" :: bad := remaining | throw (IO.userError "expected --reject")
    unless bad.length == 12 do throw (IO.userError "expected twelve changes")
    for examplePath in bad do
      let altered ← IO.FS.readFile examplePath
      if altered == models then throw (IO.userError s!"accepted a changed payload transcript {examplePath}")
  IO.println s!"payload-v1 768 comparisons agree, {mutations.length} invalid records rejected"
  if !remaining.isEmpty then IO.println "payload-v1 12 changed transcripts refused"
