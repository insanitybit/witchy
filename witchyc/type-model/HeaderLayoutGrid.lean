import HeaderCompletion

namespace HeaderLayout
open Scope Formation HeaderCompletion

def sig : Context
  | 0 | 1 | 2 | 3 => some .ty
  | 4 => some (.arrow .ty .ty)
  | 5 => some (.arrow .ty .premise)
  | _ => none

def emptyScope : Context := fun _ => none
def readFact (ty : Term) : Term := .app (.head 5) ty

-- The erasing alias and its target each require Read at the argument.
def wrapped (via : Bool) (p : Position) (x : Nat) : Entry :=
  let needed := readFact (.var 0)
  let all := if via then [needed, needed] else [needed]
  ⟨p, ⟨[.ty], .app (.head 4) (.var 0), all⟩, [.head x]⟩

def ordered (n : Nat) (a b c : Row) : List Row :=
  match n with
  | 0 => [a, b, c]
  | 1 => [a, c, b]
  | 2 => [b, a, c]
  | 3 => [b, c, a]
  | 4 => [c, a, b]
  | _ => [c, b, a]

def payload : Term → String
  | .app (.head 4) (.head 0) => "Wrapped<U64>"
  | .app (.head 4) (.head 1) => "Wrapped<Bool>"
  | .app (.head 4) (.head 2) => "Wrapped<Chunk>"
  | .head 1 => "Bool"
  | _ => "unknown"

def display (xs : Layout) : String :=
  let label : Position → String
    | .field 0 => "data"
    | .field _ => "flag"
    | .payload 0 _ => "Data"
    | .payload _ _ => "Flag"
  let kind := match xs with
    | (.payload _ _, _) :: _ => "sum"
    | _ => "record"
  let fields := xs.map fun (p, t) => label p ++ "=" ++ payload t
  kind ++ "[" ++ String.intercalate "," fields ++ "]"

def answer (seed : Nat) : String :=
  let base := seed % 2
  let via := decide (seed / 2 % 2 = 1)
  let sum := seed / 4 % 2
  let mark := fun i => if sum = 1 then Position.payload i 0 else Position.field i
  let first := wrapped via (mark 0) 2
  let flag : Entry := ⟨mark 1, ⟨[], .head 1, []⟩, []⟩
  let entries := if seed / 8 % 2 = 0 then [first, flag] else [flag, first]
  let support := seed / 96
  let owner := if support = 1 then 1 - base else base
  let leaf : Row := ⟨readFact (.head owner), []⟩
  let chunk : Row := ⟨readFact (.head 2), [wrapped via (.field 0) base]⟩
  let packet : Row := ⟨readFact (.head 3), entries⟩
  let rows := (ordered (seed / 16 % 6) leaf chunk packet).filter fun r =>
    !(support == 2 && decide (r.fact = chunk.fact)) &&
    !(support == 3 && decide (r.fact = leaf.fact))
  let facts := finish sig emptyScope [] rows
  match trial sig emptyScope facts chunk, trial sig emptyScope facts packet with
  | some fields, some slots => display fields ++ " " ++ display slots
  | _, _ => "refused"

#guard answer 0 = "record[data=Wrapped<U64>] record[data=Wrapped<Chunk>,flag=Bool]"
#guard answer 95 = "record[data=Wrapped<Bool>] sum[Flag=Bool,Data=Wrapped<Chunk>]"
#guard answer 96 = "refused"
#guard answer 192 = "refused"
#guard answer 288 = "refused"

def expected : List String :=
  (List.range 384).map fun seed => s!"header-layout-v1 {seed} {answer seed}"

def validate (rows : List String) := decide (rows = expected)

theorem validate_iff (rows : List String) : validate rows = true ↔ rows = expected :=
  decide_eq_true_iff

end HeaderLayout

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected header layout evidence")
  let rows ← IO.FS.lines file
  if !HeaderLayout.validate rows.toList then
    throw (IO.userError "invalid header layout transcript")
  IO.println s!"header-layout-v1 {rows.size} comparisons agree"
