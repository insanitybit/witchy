import EffectSchedule

/- The versioned mask contains the effect of the wrapper, the generic
dependency, the implementation, two helpers, the final operation, a
separate suspending operation and main. Rust varies declaration order
while the identities used here stay fixed. -/
namespace ScheduleCases

open EffectSchedule

def equations (seed : Nat) : System 8
  | 0 => .either (.both (.flag (seed.testBit 5)) (.read 6))
          (.both (.flag (seed.testBit 1)) (.both (.read 1) (.read 2)))
  | 1 => .flag (seed.testBit 0)
  | 2 => .both (.flag (seed.testBit 2)) (.read 3)
  | 3 => .read 4
  | 4 => .either (.both (.flag (seed.testBit 4)) (.read 3)) (.read 5)
  | 5 => .flag (seed.testBit 3)
  | 6 => .flag true
  | 7 => .read 0

def row (seed : Nat) : String :=
  let facts := solve (equations seed)
  let mask := String.ofList ((List.finRange 8).map (fun i => if facts i then '1' else '0'))
  let decision := if facts 0 then "refuse" else "allow"
  s!"effect-schedule-v1 {seed} {mask} {decision}"

def expected := (List.range 512).map row

def agrees (reference rows : List String) : Bool := decide (reference = rows)

theorem agrees_iff (reference rows : List String) :
    agrees reference rows = true ↔ reference = rows := decide_eq_true_iff

theorem rejection_iff (seed : Nat) :
    solve (equations seed) 0 = true ↔ Cause (equations seed) (.read 0) :=
  causes_iff (equations seed) (.read 0)

#guard row 0 == "effect-schedule-v1 0 00000010 allow"
#guard row 15 == "effect-schedule-v1 15 11111111 refuse"
#guard row 16 == "effect-schedule-v1 16 00000010 allow"
#guard row 32 == "effect-schedule-v1 32 10000011 refuse"

end ScheduleCases

def main (args : List String) : IO Unit := do
  let (file,bad) ← match args with
    | [path] => pure (path, [])
    | path :: "--reject" :: first :: more => pure (path, first :: more)
    | _ => throw (IO.userError "expected effect schedule evidence")
  let rows ← IO.FS.lines file
  let expected := ScheduleCases.expected
  unless ScheduleCases.agrees expected rows.toList do
    throw (IO.userError "invalid effect schedule evidence")
  for path in bad do
    let altered ← IO.FS.lines path
    if ScheduleCases.agrees expected altered.toList then
      throw (IO.userError s!"undetected schedule mutation {path}")
  IO.println s!"effect-schedule-v1 {rows.size} comparisons agree"
