import Projection

-- Enumerate declaration order, both output equations and the query.
-- A conflict mutates the second head and keeps its output distinct.
open Witchy
namespace Grid

def grid (seed : Nat) : Verdict :=
  let key := Term.param 0 1
  let other := Term.scalar "Bool"
  let query := seed % 5
  let first := if seed / 5 % 2 == 0 then "U64" else "Bool"
  let second := if query == 4 then
      (if first == "U64" then "Bool" else "U64")
    else if seed / 10 % 2 == 0 then "U64" else "Bool"
  let read (arg : Term) : Head := ⟨"Read", [arg]⟩
  let fact (arg : Term) (out : String) : Equation :=
    ⟨.param 0 0, read arg, "Out", .scalar out⟩
  let env := [fact key first, fact (if query == 4 then key else other) second]
  let qualifier := match query with
    | 0 => some (read key)
    | 1 => some (read other)
    | 2 => none
    | 3 => some (read (.scalar "U64"))
    | _ => some (read key)
  resolve (if seed / 20 == 0 then env else env.reverse) ⟨.param 0 0, "Out", qualifier⟩

theorem same_output (value : Term) :
    resolve [⟨.param 0 0, ⟨"Read", [.param 0 1]⟩, "Out", value⟩,
             ⟨.param 0 0, ⟨"Read", [.scalar "Bool"]⟩, "Out", value⟩]
            ⟨.param 0 0, "Out", none⟩ = .ambiguous := by
  rfl

end Grid

def main : IO Unit := do
  for seed in [:40] do
    let result := match Grid.grid seed with
      | .ambiguous => "ambiguous"
      | .missing => "missing"
      | .conflict => "conflict"
      | .found e => atom e.output
    IO.println s!"grid-v1 {seed} {result}"
