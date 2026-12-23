import Suspension

namespace Suspension.Example
open View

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
def catalog (handler : Code) : Catalog :=
  ⟨fun i => if i = shapeId then some entries else none, fun owner i slot =>
    if owner = 3 ∧ i = shapeId then ([.done,handler] : List Code)[slot]? else none⟩

def yields : Nat → Code → Code
  | 0, c => c
  | n+1, c => .pause (yields n c)

def method (n : Nat) := yields n (.add n .done)

-- A cancellation reply is read only at the last pause. Earlier
-- responses are ignored. The final handler adds the cancellation
-- bonus after combining the held request and the counter.
def reply : Handler
  | .add n .done => .add n (.add 100 .done)
  | c => c

theorem handles (b : Bool) (out : Fixed) : Handles reply b out := by
  intro c t ok
  unfold reply
  split
  · cases t <;> simp_all [check]
  · exact ok

theorem wrong_shape : ¬Handles (fun _ => .pack 0 .done) true .word := by
  intro accepted
  have bad := accepted .done .word rfl
  simp [check] at bad

theorem wrong_effect : ¬Handles (fun _ => .pause .done) false .word := by
  intro accepted
  have bad := accepted .done .word rfl
  simp [check] at bad

def begin (count request : Nat) :=
  start active (catalog (method count)) heap (.number request) 7 .word []

def summarize (r : Option Report) := r.map fun (q,t) => (q, pauses t, receipts t)

def stop (r : Option Report) :=
  r.bind (cancel active reply heap)

def normal (r : Option Report) :=
  r.bind (deliver active id heap)

#guard (permit (site 0 true) heap).isSome
#guard (permit (site 1 true) heap).isNone
#guard (select active (catalog (.pack 0 .done)) heap (.number 4) 7 .word).isNone
#guard (select active (catalog (method 3)) heap (.number 4) 8 .word).isNone
#guard (select (site 0 true) (catalog (method 3)) heap (.number 4) 7 .word) = some .done
#guard summarize (begin 1 4) = some (.waiting (.add 1 .done) (.number 4),1,[])
#guard summarize (stop (begin 1 4)) = some (.returned (.number 105),1,[11])
#guard summarize (normal (begin 1 6)) = some (.returned (.number 7),1,[11])
#guard summarize (stop (begin 3 3)) = some (.returned (.number 106),3,[11])
#guard summarize (stop (begin 4 4)) = some (.waiting (.add 4 .done) (.number 4),4,[])
#guard summarize (stop (stop (begin 4 4))) = some (.returned (.number 108),4,[11])
#guard summarize ((begin 4 4).bind (deliver active reply recycled)) = some (.revoked,1,[11])

-- The observer is limited to the expected numeric reports of these
-- two small programs. The worker observes the updated count after
-- the method returns. Memory, scheduler and report I/O are trusted.
def observe (request : Nat) (r : Option Report) : Option Nat := do
  let (.returned (.number answer), n, [11]) ← summarize r | none
  return answer + (n + request) + 1000

def pending (r : Option Report) : Option Nat := do
  let (.waiting .., n, []) ← summarize r | none
  return n

def single : Option (List Nat) := do
  let first := begin 1 4
  let second := begin 1 6
  return [← pending first, ← observe 4 (stop first),
          ← pending second, ← observe 6 (normal second), 42]

def repeated : Option (List Nat) := do
  let first := begin 3 3
  let second := begin 4 4
  return [← pending first, ← observe 3 (stop first), ← pending second,
          ← pending (stop second), ← observe 4 (stop (stop second))]

#guard single = some [1,1110,1,1014,42]
#guard repeated = some [1,1112,1,4,1116]

def expected : Option (List String) := do
  let a ← single
  let b ← repeated
  return ["suspension-v1 suspend " ++ String.intercalate " " (a.map toString),
          "suspension-v1 retry " ++ String.intercalate " " (b.map toString)]

def validate (rows : List String) := decide (expected = some rows)

theorem validate_iff (rows : List String) : validate rows = true ↔ expected = some rows :=
  decide_eq_true_iff

end Suspension.Example

def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "expected a suspension transcript")
  let rows ← IO.FS.lines path
  unless Suspension.Example.validate rows.toList do
    throw (IO.userError "invalid suspension transcript")
  IO.println s!"suspension-v1 {rows.size} execution traces agree"
