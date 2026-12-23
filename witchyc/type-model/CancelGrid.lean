import CancelCharge

namespace CancelBudget.Grid
open View Suspension

def shapeId : Interface := ⟨5,[.word],[(7,.word)]⟩
def entries : List Method := [⟨false,false⟩,⟨true,true⟩]
def held : Handle := ⟨⟨2,9,true⟩,⟨3,shapeId,entries,false⟩⟩
def heap : Heap := fun n => if n = 2 then some (9,3,true) else none
def recycled : Heap := fun n => if n = 2 then some (10,3,true) else none

def signatures : Permissions.Table := fun i slot => do
  if i ≠ shapeId then none else
    let m ← entries[slot]?
    some ⟨m,⟨true,true,true,!m.suspends⟩⟩

def site (slot : Nat) (quiet : Bool) : Site :=
  ⟨signatures,held,shapeId,slot,⟨true,true,true,quiet⟩,11⟩

def active := site 1 false

def other : Site :=
  {active with handle := {held with witness := {held.witness with owner := 4}}}
def second : Heap := fun n => if n = 2 then some (9,4,true) else none

def methods (first : Packet) (small big : List Packet) : Methods :=
  ⟨fun i => if i = shapeId then some entries else none, fun owner i slot =>
    if i = shapeId ∧ (owner = 3 ∨ owner = 4) then
      let ps := if owner = 3 then small else big
      ([.immediate .done,.sequence first ps] : List Body)[slot]?
    else none⟩
def handler (first : Packet) (small : List Packet) := methods first small []

def wait (i : Nat) := Packet.wait ⟨i % also, Nat.mod_lt _ (by decide)⟩
def extra (i : Nat) := Packet.extra ⟨i % also, Nat.mod_lt _ (by decide)⟩
def word (i : Nat) : Fin limit := ⟨i % limit, Nat.mod_lt _ (by decide)⟩
def report (i : Nat) := Packet.report (word i)

-- Decode bijective base three, least significant digit first.
-- Reject nonzero remainders at the search bound.
def script : Nat → Nat → Nat → Option (List Packet)
  | _, 0, _ => some []
  | 0, _+1, _ => none
  | fuel+1, n+1, pos => do
    let packet := match n % 3 with
      | 0 => wait pos
      | 1 => report (reported + pos)
      | _ => extra pos
    return packet :: (← script fuel (n/3) (pos+1))

def record (ps : List Packet) (s : Site := active) : Record :=
  ⟨entry s (.number 0) 7 .word, s.handle.loan, wait 17, ps, attempts (ps.length + 1) ps⟩

def exampleAt (n : Nat) : Option (List Nat) := do
  let ps ← script 5 n 1
  let r := record ps
  let marker := word (10000 + 1000 * ps.length + n)
  observe (handler (wait 17) ps) active heap (.number n) 7 .word r marker

def sample : List Packet := [wait 1, wait 2, report (reported + 3),wait 4,wait 5]
def counted := handler (wait 17) sample
def checkSample (r : Record) :=
  validate counted active heap (.number 130) 7 .word r
def normal := record sample

#guard (run sample).answer == .pending 5
#guard normal.answers == [.pending 5,.done 0]
#guard (run [wait 1,wait 2,extra 3,wait 4]).answer == .done 0
#guard (run [wait 1,wait 2,extra 3,wait 4,wait 5]).answer == .pending 5
#guard attempts 7 [wait 1,wait 2,wait 3,wait 4,wait 5,wait 6] ==
  [.pending 3,.pending 6,.done 0]
#guard attempts 6 [wait 1,wait 2,wait 3,wait 4,wait 5] == [.pending 3,.done 0]
#guard (run [report (reported + 5), report 9]).answer == .done 14
#guard (run (List.replicate 4 (report (reported - 1)))).answer == .done (limit - 4)
#guard (run (List.replicate 5 (report (reported - 1)))).answer == .overflow
#guard exampleAt 0 == some [17,10000,0]
#guard exampleAt 121 == some [17,3,15121,0]
#guard exampleAt 130 == some [17,5,15130,0]
#guard exampleAt 139 == some [17,5,15139,0]
#guard exampleAt 364 == none

-- Four large reports fit within one cancellation. A fifth one
-- can exceed U64 even when a later call would have room for it.
def large := List.replicate 4 (report (reported - 1))
def splitAtWait := large ++ [wait 5,wait 6,wait 7,report 9]
def account (ps : List Packet) (last : Nat) :=
  observe (methods (wait 17) [] ps) other second (.number (last-1)) 7 .word (record ps other) (word last)

#guard account large 3 == some [17, limit - 1, 0]
#guard account large 4 == none
#guard account (large ++ [report 4]) 0 == none
#guard account (large ++ [wait 5,wait 6,report 4,wait 8]) 0 == none
#guard account splitAtWait 13 == some [17,7,22,0]
#guard account splitAtWait (reported + 13) == some [17,7,22,0]
#guard account (large ++ [wait 5,wait 6,wait 7] ++ large) 3 ==
  some [17,7,limit - 1,0]
#guard account (large ++ [wait 5,wait 6,wait 7] ++ large) 4 == none

-- The two entries here have exactly the same erased instructions,
-- permissions, slot and behavior. Their nominal owners still differ.
def twin := methods (wait 17) sample sample
#guard validate twin other second (.number 130) 7 .word (record sample other)
#guard validate twin active heap (.number 130) 7 .word normal

def probes : List Bool := [
  validate twin other second (.number 130) 7 .word normal,
  validate twin active heap (.number 130) 7 .word (record sample other),
  checkSample {normal with entry := {normal.entry with head := {shapeId with traitId := 6}}},
  checkSample {normal with entry := {normal.entry with head := {shapeId with outputs := []}}},
  checkSample {normal with entry := {normal.entry with signatures := [⟨false,false⟩,⟨true,false⟩]}},
  checkSample {normal with entry := {normal.entry with slot := 0}},
  checkSample {normal with entry := {normal.entry with item := 8}},
  checkSample {normal with first := wait 18},
  checkSample {normal with rest := [wait 1, wait 2, extra 3, wait 4, wait 5]},
  checkSample {normal with rest := []},
  checkSample {normal with answers := [.done 3]},
  checkSample {normal with answers := [.pending 4,.done 0]},
  checkSample {normal with answers := [.pending 5,.done 3]},
  checkSample {normal with answers := [.pending 5]},
  checkSample {normal with answers := [.pending 5,.done 0,.done 0]},
  checkSample {normal with answers := [.overflow]},
  checkSample {normal with loan := ⟨2,10,true⟩},
  validate counted active recycled (.number 130) 7 .word normal,
  validate counted (site 1 true) heap (.number 130) 7 .word normal,
  validate counted (site 0 false) heap (.number 130) 7 .word normal,
  validate counted active heap (.number 130) 8 .word normal ]

#guard checkSample normal
#guard probes.all (!·)

-- One application per row. Names and call boundaries are significant.
def row (name : String) (values : List Nat) : String :=
  "cancel-v1 " ++ name ++ " " ++ String.intercalate " " (values.map toString) ++ "\n"

def expected : Option String := do
  let trials ← (List.range 364).mapM fun n => do
    return row s!"script-{n}" (← exampleAt n)
  let justFits ← account large 3
  let retry ← account splitAtWait 13
  let wrapped ← account splitAtWait (reported + 13)
  let twice ← account (large ++ [wait 5,wait 6,wait 7] ++ large) 3
  guard ((run (large ++ [report 4])).answer == .overflow)
  return String.join trials ++ row "limit" justFits ++ row "retry" retry ++
    row "reduce" wrapped ++ row "twice" twice ++ "cancel-v1 overflow trap\n"


end CancelBudget.Grid
open CancelBudget.Grid

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected one trace file")
  let some output := expected | throw (IO.userError "rejected a valid word")
  let raw ← IO.FS.readFile file
  unless output = raw do
    throw (IO.userError "cancel-v1 transcript differs")
  IO.println s!"cancel-v1 369 comparisons agree, {probes.length} invalid records rejected"
