import NamedRead

namespace NamedCases
open Associated NamedRead

def declaration (key : Key) : Decl :=
  if key.item = 0 then ⟨.size, some (.size 2)⟩ else ⟨.flag, some (.flag false)⟩

def equation (base : Nat) (key : Key) : Selection :=
  let flag := key.item = 1
  if key.traitId ≠ 0 then .selected none
  else if key.inputs = [1] then .selected (some (if flag then .flag true else .size 7))
  else if base ≠ key.receiver then .selected (some (if flag then .flag true else .size 40))
  else .selected none

def headers (seed : Nat) : List Key := Id.run do
  let mut result := []
  for receiver in [:2] do
    for item in [:2] do
      result := ⟨0, receiver, 0, [0], item⟩ :: result
      if seed / 20 % 2 = 1 then result := ⟨0, receiver, 0, [1], item⟩ :: result
      if seed / 40 % 2 = 1 then result := ⟨0, receiver, 1, [0], item⟩ :: result
  return if seed / 160 % 2 = 0 then result.reverse else result

def table (seed : Nat) : Table :=
  ⟨headers seed, fun _ => true, fun _ => true,
    ⟨declaration, equation (seed / 80 % 2), fun _ => none⟩⟩

-- The bare read has no qualifier. The first application explicitly
-- names Layout and takes its default input. The second supplies Bool.
def site (seed : Nat) : Site :=
  let head := match seed / 4 % 5 with
    | 0 => none
    | 1 | 2 => some (0, [0])
    | 3 => some (0, [1])
    | _ => some (1, [0])
  ⟨0, seed / 2 % 2, seed % 2, head⟩

def showValue : Value → String
  | .size n => toString n.toNat
  | .flag b => toString b

def answer (seed : Nat) : String :=
  let t := table seed
  let use := site seed
  let claim := if seed < 320 then use else { use with qualifier := some (0, [0]) }
  match resolve t use, resolve t claim with
  | some (key, body), some (_, promised) =>
    let subject := if key.receiver = 0 then "Packet" else "Page"
    let head := if key.traitId = 0 then "Layout" else "Other"
    let input := if key.inputs = [0] then "Bool" else "U64"
    let item := if key.item = 0 then "WIDTH" else "FAST"
    s!"{subject} {head} {input} {item} {showValue body} {showValue promised}"
  | _, _ => if (candidates use t.keys).length > 1 then "ambiguous" else "missing"

#guard answer 0 = "Packet Layout Bool WIDTH 2 2"
#guard answer 16 = "missing"
#guard answer 21 = "ambiguous"
#guard answer 352 = "Packet Layout U64 WIDTH 7 2"

def expected := (List.range 640).map fun seed => s!"named-read-v1 {seed} {answer seed}"
def validate (rows : List String) := decide (rows = expected)

theorem validate_iff (rows : List String) : validate rows = true ↔ rows = expected :=
  decide_eq_true_iff

end NamedCases

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected named constant evidence")
  let rows ← IO.FS.lines file
  if !NamedCases.validate rows.toList then
    throw (IO.userError "invalid named constant transcript")
  IO.println s!"named-read-v1 {rows.size} comparisons agree"
