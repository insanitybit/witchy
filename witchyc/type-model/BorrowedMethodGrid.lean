import BorrowedMethod
namespace BorrowedCases
open BorrowedMethod Lending Scope LastRead

def bit (seed scale : Nat) := seed / scale % 2
def index (seed scale : Nat) : Slot 2 := if bit seed scale = 0 then 0 else 1

def key : Associated.Key := ⟨0,0,0,[],0⟩
def catalogue : ClosedRead.Catalogue :=
  ⟨(fun k => if k < 2 then some .ty else none), [key], (fun _ => true),
   (fun _ => true), (fun _ => some ⟨[],.head 1,[]⟩)⟩

def useSite : ClosedRead.Use := ⟨0, ⟨[],.head 0,[]⟩, [], 0, some (0,[]), []⟩

def method (s : Nat) : Body 2 :=
  ⟨index s 1, .step (bit s 4), .step (bit s 2), ⟨1, [9], [], [some 9]⟩⟩

def table (s : Nat) : Interface 2 :=
  ⟨catalogue, fun _ => index s 2, fun _ _ => .head 1,
   fun k => if k = key then some (method s) else none⟩

def swap : Forwarder 2 := fun x => if x = 0 then 1 else 0

def adapters (s : Nat) : List (Forwarder 2) :=
  let last := if bit s 8 = 1 then swap else id
  if s < 192 then [last] else [swap, last]

def inputs (s : Nat) : Arguments 2 := fun i => if bit s 16 = 0 then i.val else 0

def events (s : Nat) : List Event :=
  let a := Event.update ⟨0, some 0⟩
  let b := Event.update ⟨1, some 0⟩
  match s / 32 % 6 with
  | 0 => [a, .read]
  | 1 => [b, .read]
  | 2 => [.read]
  | 3 => [.read, a, .read]
  | 4 => [.read, b, .read]
  | _ => [.read, b]

def request (s : Nat) : Site 2 :=
  ⟨fun _ => none, [], useSite, adapters s, inputs s, events s⟩

def route (q : Site 2) : String :=
  let pair (args : Arguments 2) := s!"{args 0}{args 1}"
  String.intercalate "," (pair q.args :: q.chain.map (fun f => pair (fun x => (f x).val)))

def answer (s : Nat) : String :=
  let e := table s
  let q := request s
  let b := method s
  match check e q with
  | some k => s!"ok Word.pick {b.field.val} {route q} {address e q k}"
  | none =>
    let c := call (e.result key) b
    if !NestedOrigin.accept c.bounds c.declared c.promise then "signature"
    else if !bodyOK (e.result key) b then "body"
    else "write"

def row (s : Nat) := s!"borrowed-method-v1 {s} {answer s}"

#guard answer 0 = "write"
#guard answer 1 = "body"
#guard answer 2 = "signature"
#guard answer 7 = "ok Word.pick 1 01,01 1"
#guard answer 8 = "ok Word.pick 0 01,10 1"
#guard answer 24 = "write"
#guard answer 96 = "write"
#guard answer 128 = "ok Word.pick 0 01,01 0"
#guard answer 167 = "ok Word.pick 1 01,01 1"
#guard answer 192 = "ok Word.pick 0 01,10,01 1"
#guard answer 208 = "write"

def validate (rows : List String) := decide (rows = (List.range 384).map row)

theorem validate_iff (rows : List String) :
    validate rows = true ↔ rows = (List.range 384).map row :=
  decide_eq_true_iff

-- In addition to comparing the route, run its body independently.
-- Values 42 and 43 distinguish the two fields even after a write.
def trace (s : Nat) : Option (List Nat) :=
  (runBody (method s) (request s) (fun a => 42 + a)).map Prod.fst

#guard trace 0 = none
#guard trace 7 = some [43]
#guard trace 24 = none
#guard trace 128 = some [42,42]
#guard trace 167 = some [43]
#guard trace 192 = some [43]

end BorrowedCases

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected borrowed method evidence")
  let rows ← IO.FS.lines file
  unless BorrowedCases.validate rows.toList do
    throw (IO.userError "invalid borrowed method transcript")
  IO.println s!"borrowed-method-v1 {rows.size} comparisons agree"
