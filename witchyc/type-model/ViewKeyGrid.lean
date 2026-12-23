import ViewKeys

/- Aliases in an input or a fixed equation do not change the tag of an
   authorized owner. Exercise both declaration orders and both loans. -/
namespace ViewGrid
open ViewKeys ReceiverAlias Equations

def definitions : Table
  | 0 => some ⟨1,[],.term (.slot 0)⟩
  | 1 => some ⟨2,[],.term (.slot 1)⟩
  | 2 => some ⟨0,[],.use 0 [.head 0]⟩
  | 3 => some ⟨1,[⟨4,.slot 0⟩],.term (.head 0)⟩
  | _ => none

def context : Context := ⟨definitions,[⟨4,.head 1⟩],3⟩

theorem supplied : Honest context Example.laws := by
  intro b h
  simp [context] at h
  subst b
  exact ⟨rfl,rfl⟩

def word := Term.head 0
def flag := Term.head 1
def count : Source := .use 2 []
def port (a b : Source) : Written := ⟨5,[a],[9],[b]⟩

def written : Nat → Written
  | 0 => port (.term word) (.term word)
  | 1 => port count count
  | 2 => port (.use 0 [word]) (.use 1 [flag,word])
  | 3 => port (.term flag) (.term word)
  | 4 => port (.use 0 [flag]) count
  | 5 => port (.term word) (.term flag)
  | 6 => port (.term flag) (.term flag)
  | 7 => port (.use 3 [flag]) (.term word)
  | 8 => port (.use 3 [word]) (.term word)
  | 9 => port (.use 0 [word]) (.use 3 [word])
  | 10 => port (.use 1 [word,flag]) (.use 0 [flag])
  | _ => port count (.use 3 [flag])

def ownerKey (shape owner : Nat) : Written :=
  match owner with
  | 0 => port count (.term word)
  | 1 =>
    let a := if shape % 2 = 1 then flag else word
    let b := if shape / 2 % 2 = 1 then flag else word
    port (.use 0 [a]) (.use 1 [flag,b])
  | _ => port (.term flag) (if shape < 4 then count else .use 0 [flag])

def name : Nat → String
  | 0 => "First"
  | 1 => "Second"
  | 2 => "Third"
  | _ => "unknown"

def suffix : View.Fixed → Option String
  | .word => some "t0_3_U64"
  | .nominal 0 => some "t0_4_Bool"
  | _ => none

def tag (i : View.Interface) (exclusive : Bool) : Option String := do
  if i.traitId ≠ 5 then none else
    let [a] := i.inputs | none
    let [(9,b)] := i.outputs | none
    return s!"Dyn#{exclusive}#Port#in#{← suffix a}#out#Out#{← suffix b}"

def witness (shape : Nat) (exclusive : Bool) (owner : Nat) : Option View.Witness := do
  let i ← key context (ownerKey shape owner)
  return ⟨owner,i,[⟨exclusive,false⟩],false⟩

def rows (shape order : Nat) (exclusive : Bool) : Option (List View.Witness) :=
  let owners := if order == 0 then [0,1,2] else [2,1,0]
  owners.mapM (witness shape exclusive)

def observe (shape order owner view mode : Nat) : Option String := do
  let exclusive := mode == 1
  let all ← rows shape order exclusive
  let w := written view
  let some group := lookup context w all | return "refuse bound"
  let members := group.map View.Witness.owner
  let index := members.idxOf owner
  let loan : View.Loan := ⟨0,4,exclusive⟩
  let heap : View.Heap := fun n => if n = 0 then some (4,owner,exclusive) else none
  let some result := inject context w all heap loan index | return "refuse owner"
  let t ← tag result.witness.interface result.loan.unique
  let owners := String.intercalate "," (members.map name)
  return s!"accept {t} {owners} {index} {name result.witness.owner}"

def transcript : Option String := do
  let mut lines := #[]
  for s in [:8] do
    for d in [:2] do
      for o in [:3] do
        for x in [:12] do
          for m in [:2] do
            let message ← observe s d o x m
            lines := lines.push s!"view-keys-v1 {s} {d} {o} {x} {m} {message}"
  return String.intercalate "\n" lines.toList ++ "\n"

def good : Written := written 7
def invalid : List Written :=
  [written 8, written 9, {good with labels := []}, {good with outputs := []},
   {good with labels := [9,9], outputs := [count,count]},
   {good with labels := [9,3], outputs := [count,count]},
   port (.term (.slot 0)) count, port (.use 1 [word]) count,
   port count (.use 2 [flag]), port count (.use 5 []),
   port (.use 3 [.slot 0]) count, port count (.term (.slot 7))]

def controls : Bool := Id.run do
  let some all := rows 0 0 false | return false
  let some first := all[0]? | return false
  let loan : View.Loan := ⟨1,7,false⟩
  let heap : View.Heap := fun n => if n = 1 then some (7,0,false) else none
  let run := fun w l n => inject context w all heap l n
  let cycle : Context := {context with table := fun _ => some ⟨1,[],.use 0 [.slot 0]⟩}
  return (run good loan 0).isSome && invalid.all (fun w => (key context w).isNone) &&
    (key {context with known := []} good).isNone &&
    (key {context with fuel := 1} (written 1)).isNone &&
    (key cycle (port (.use 0 [word]) (.term word))).isNone &&
    (run {good with traitId := 6} loan 0).isNone &&
    (run {good with labels := [10]} loan 0).isNone &&
    (run good loan 1).isNone && (run good loan 3).isNone &&
    (run good {loan with unique := true} 0).isNone &&
    (run good {loan with generation := 8} 0).isNone &&
    (run good {loan with slot := 0} 0).isNone &&
    (inject context good [{first with authority := true}] heap loan 0).isNone

end ViewGrid
open ViewGrid

def main (args : List String) : IO Unit := do
  unless controls do throw (IO.userError "view key controls")
  let some expected := transcript | throw (IO.userError "unresolved concrete port")
  let file :: changes := args | throw (IO.userError "expected an observation file")
  unless (← IO.FS.readFile file) == expected do throw (IO.userError "view-keys-v1 mismatch")
  if !changes.isEmpty then
    let "--reject" :: bad := changes | throw (IO.userError "expected --reject")
    unless bad.length == 12 do throw (IO.userError "expected twelve changed observations")
    for altered in bad do
      if (← IO.FS.readFile altered) == expected then throw (IO.userError s!"unchanged {altered}")
  IO.println s!"view-keys-v1 1152 comparisons agree, {invalid.length} invalid records rejected"
  if !changes.isEmpty then IO.println "view-keys-v1 12 changed transcripts refused"
