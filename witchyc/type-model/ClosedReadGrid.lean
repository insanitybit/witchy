import ClosedRead

namespace ClosedCases
open ClosedRead Scope Formation

-- Packet, Page, Bool, U64, 2, array, Box and Permitted.
def signature : Context
  | 0 | 1 | 2 | 3 => some .ty
  | 4 => some .size
  | 5 => some (.arrow .ty (.arrow .size .ty))
  | 6 => some (.arrow .ty .ty)
  | 7 => some (.arrow .ty .premise)
  | _ => none

def env : Context := fun _ => none
def permitted (t : Term) : Term := .app (.head 7) t
def facts := [permitted (.head 2)]

def keys (n : Nat) : List Associated.Key := Id.run do
  let mut all := []
  for root in [:2] do
    for name in [:2] do
      all := ⟨0, root, 0, [2], name⟩ :: all
      if n / 20 % 2 = 1 then all := ⟨0, root, 0, [3], name⟩ :: all
      if n / 40 % 2 = 1 then all := ⟨0, root, 1, [2], name⟩ :: all
  return if n < 240 then all.reverse else all

def equation (k : Associated.Key) : Decl :=
  let box := decide ((k.receiver = 1) ≠ (k.inputs = [3]))
  if k.item = 0 then ⟨[], .head (if box then 3 else 2), []⟩ else
    let cells := Term.app (.app (.head 5) (.var 0)) (.var 1)
    ⟨[.ty,.size], if box then .app (.head 6) cells else cells, []⟩

def table (n : Nat) : Catalogue :=
  ⟨signature, keys n, fun _ => true, fun _ => true, some ∘ equation⟩

def request (n r mode : Nat) : Use :=
  let header := match n / 4 % 5 with
    | 0 => none
    | 1 | 2 => some (0,[2])
    | 3 => some (0,[3])
    | _ => some (1,[2])
  let item := n / 2 % 2
  let subject : Decl := if mode = 0 then ⟨[],.head r,[]⟩ else
    ⟨[.ty],.head r,[permitted (.var 0)]⟩
  let operands := if mode = 0 then [] else [Term.head (if mode = 1 then 2 else 3)]
  ⟨0,subject,operands,item,header,if item = 0 then [] else [.head 3,.head 4]⟩

def describe : Term → String
  | .head 2 => "Bool"
  | .head 3 => "U64"
  | .app (.app (.head 5) (.head 3)) (.head 4) => "[U64;2]"
  | .app (.head 6) t => "Box<" ++ describe t ++ ">"
  | _ => "invalid"

def result (k : Associated.Key) (t : Term) : String :=
  (if k.receiver = 0 then "Packet " else "Page ") ++ describe t

def answer (n : Nat) : String :=
  let e := table n
  let r := n % 2
  let q := request n r (n / 80 % 3)
  let p := request n (1 - r) 0
  match resolve e env facts q, resolve e env facts p with
  | some (k,t), some (j,u) =>
    let a := template k
    if a ≠ template j || expand e env facts p a ≠ some (j,u) then "invalid" else
      let traitName := if k.traitId = 0 then "Layout" else "Other"
      let input := if k.inputs = [2] then "Bool" else "U64"
      let member := if k.item = 0 then "Item" else "Cells"
      s!"{traitName} {input} {member} {result k t} {result j u}"
  | none, _ =>
    -- The source reports a syntactic collision before checking
    -- formation. Either reason is sufficient to refuse the source.
    if (NamedRead.candidates (site q r) e.headers).length > 1 then "ambiguous"
    else if receiver e env facts q = none then "premise" else "missing"
  | _, none => "invalid"

#guard answer 0 = "Layout Bool Item Packet Bool Page U64"
#guard answer 2 = "Layout Bool Cells Packet [U64;2] Page Box<[U64;2]>"
#guard answer 12 = "missing"
#guard answer 20 = "ambiguous"
#guard answer 80 = answer 0
#guard answer 160 = "premise"
#guard answer 242 = answer 2
#guard resolve { table 0 with visible := fun _ => false } env facts (request 0 0 0) = none
#guard resolve { table 0 with allowed := fun _ => false } env facts (request 0 0 0) = none
#guard resolve (table 0) env facts { request 0 0 0 with file := 1 } = none
#guard resolve (table 0) env facts { request 2 0 0 with arguments := [.head 4,.head 3] } = none
#guard resolve (table 0) env facts { request 2 0 0 with arguments := [] } = none
#guard expand (table 0) env facts (request 0 0 2) ⟨0,0,[2],0⟩ = none

-- Applying one alias to a different element type changes the result.
#guard expand (table 2) env facts { request 2 0 0 with arguments := [.head 2,.head 4] }
  ⟨0,0,[2],1⟩ = some (⟨0,0,0,[2],1⟩, Term.app (.app (.head 5) (.head 2)) (.head 4))
#guard expand (table 2) env facts { request 2 0 0 with arguments := [.head 2,.head 2] }
  ⟨0,0,[2],1⟩ = none

def expected := (List.range 480).map fun seed => s!"closed-read-v1 {seed} {answer seed}"
def validate (rows : List String) := decide (rows = expected)

theorem validate_iff (rows : List String) : validate rows = true ↔ rows = expected :=
  decide_eq_true_iff

end ClosedCases

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected closed projection evidence")
  let rows ← IO.FS.lines file
  unless ClosedCases.validate rows.toList do throw (IO.userError "invalid closed projection transcript")
  IO.println s!"closed-read-v1 {rows.size} comparisons agree"
