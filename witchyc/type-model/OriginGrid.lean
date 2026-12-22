import Origin
import Projection

/- A closed family of declarations with two borrowed inputs. The written
   result can select either trait, either key or either lifetime. The
   body is a call of a generic reader, applied to a particular input. -/
namespace Witchy.Origin

private def traitName (id : Nat) := if id = 0 then "Pick" else "Fetch"
private def keyName (id : Nat) := if id = 0 then "U64" else "Bool"
private def itemName (id : Nat) := if id = 0 then "Value" else "Extra"

private def equation (h : Head) : Equation :=
  ⟨.param 0 0, ⟨traitName h.traitId, h.inputs.map (fun i => .scalar (keyName i))⟩,
    itemName h.item, .param 0 1⟩

private def reader (heads : List Head) :=
  Witchy.resolve (heads.map equation) ⟨.param 0 0, "Value", none⟩

structure Example where
  readerHeads : List Head
  call : Call

def exampleCase (i : Nat) : Example :=
  let traitId := i % 2
  let input := i / 2 % 2
  let region := i / 4 % 2
  let index := i / 8 % 2
  let change := i / 16
  let base : Head := ⟨traitId, [input], 0⟩
  let alternate := { base with traitId := 1-traitId }
  let key := { base with inputs := [1-input] }
  let sibling := { base with item := 1 }
  let premise : Request := ⟨base, 0, .named region⟩
  let other := { premise with binder := .named (1-region) }
  let result := match change with
    | 7 => { premise with head := alternate }
    | 8 => { premise with head := key }
    | 10 => other
    | 12 => { premise with head := sibling }
    | 21 | 22 | 23 => premise.general
    | 27 => { premise with binder := .named 2 }
    | _ => premise
  let left := { premise with binder := .named 0 }
  let right := { premise with binder := .named 1 }
  let env := match change with
    | 1 | 5 => [premise, { premise with head := alternate }]
    | 2 | 6 => [premise, { premise with head := key }]
    | 11 => [premise, other]
    | 12 => [premise, result]
    | 16 | 19 | 21 | 27 => [premise.general]
    | 17 => [left, right]
    | 18 => [right, left]
    | 20 | 23 => [premise, premise.general]
    | 22 => [premise.general, premise]
    | 24 => [{ premise.general with head := alternate }]
    | 25 => [{ premise.general with head := key }]
    | 26 => [{ premise.general with head := alternate }, premise.general]
    | _ => [premise]
  let useHead := match change with
    | 3 | 5 => alternate
    | 4 | 6 => key
    | _ => base
  let read := match change with
    | 14 => [base, alternate]
    | 15 => [base, key]
    | _ => [useHead]
  let argument := fun (n : Nat) => RefArg.mk n result.head
    (if change = 9 ∧ n ≠ region then 1 else 0)
    (if change = 13 then region else n)
  ⟨read, env, result, [argument 0, argument 1], { argument index with head := useHead }⟩

def Example.row (e : Example) (seed : Nat) : String :=
  let tag := s!"origin-v1 {seed}"
  match reader e.readerHeads with
  | .ambiguous => tag ++ " reject ambiguous"
  | .found evidence =>
    match resolve e.call with
    | .noBound => tag ++ " reject bound"
    | .noMethod => tag ++ " reject method"
    | .conflict => tag ++ " reject conflict"
    | .wrongOrigin => tag ++ " reject origin"
    | .returned slots =>
      let h := e.call.result.head
      let key := String.intercalate "," (h.inputs.map keyName)
      let indices := String.intercalate "," (slots.map toString)
      s!"{tag} accept {evidence.head.traitId} {key} {evidence.item} {indices} {e.call.operand.slot}"
  | _ => tag ++ " invalid declaration"

#guard (exampleCase 0).row 0 = "origin-v1 0 accept Pick U64 Value 0 0"
#guard (exampleCase 8).row 8 = "origin-v1 8 reject origin"
#guard (exampleCase 208).row 208 = "origin-v1 208 accept Pick U64 Value 0,1 0"
#guard (exampleCase 240).row 240 = "origin-v1 240 reject ambiguous"
#guard (exampleCase 284).row 284 = "origin-v1 284 accept Pick U64 Value 1 1"
#guard (exampleCase 300).row 300 = "origin-v1 300 accept Pick U64 Value 1 1"
#guard (exampleCase 308).row 308 = "origin-v1 308 reject origin"
#guard (exampleCase 376).row 376 = "origin-v1 376 accept Pick U64 Value 0,1 1"
#guard (exampleCase 432).row 432 = "origin-v1 432 reject origin"

end Witchy.Origin

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected origin-v1 input")
  let rows ← IO.FS.lines file
  unless rows.size = 448 do throw (IO.userError "wrong origin-v1 count")
  let mut passed := 0
  for i in [:rows.size] do
    let wanted := (Witchy.Origin.exampleCase i).row i
    unless wanted == rows[i]! do
      throw (IO.userError s!"origin-v1 mismatch at {i}, found {rows[i]!}, expected {wanted}")
    if wanted.contains " accept " then passed := passed + 1
  IO.println s!"origin-v1 {rows.size} comparisons agree ({passed} accepted, {rows.size - passed} refused)"
