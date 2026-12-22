import Equations

/- Two receivers with a shared pair of slots. Item is Entry<X>
   and Other is X. The two equalities may involve the same receiver.
   Check the written order and actual caller independently. -/
namespace Equations.Examples

inductive Judgment where
  | exhausted
  | inconsistent
  | caller
  | accept
  deriving DecidableEq

def fits (qs : Equations) (ρ : Assignment) : Bool :=
  qs.all fun (l,r) => decide (eval ρ l = eval ρ r)

theorem fits_iff (qs : Equations) (ρ : Assignment) : fits qs ρ = true ↔ Models qs ρ := by
  simp [fits, Models]

def judge (qs : Equations) (actual : Option Assignment) : Judgment :=
  match solve 32 qs with
  | .exhausted => .exhausted
  | .conflict => .inconsistent
  | .accept _ =>
    if actual.all (fits qs) then .accept else .caller

theorem admitted (qs : Equations) (actual : Option Assignment)
    (h : judge qs actual = .accept) :
    (∃ ρ, Models qs ρ) ∧ (∀ ρ, actual = some ρ → Models qs ρ) := by
  unfold judge at h
  split at h <;> try contradiction
  next plan hs =>
    refine ⟨⟨_, witness hs (fun _ => .head 0)⟩, ?_⟩
    rintro ρ rfl
    simpa [fits_iff] using h

theorem use_equation {qs : Equations} {ρ : Assignment} {l r : Term}
    (h : judge qs (some ρ) = .accept) (q : (l,r) ∈ qs) :
    eval ρ l = eval ρ r :=
  (admitted _ _ h).2 ρ rfl (l,r) q

theorem impossible {qs : Equations} {a : Option Assignment}
    (h : judge qs a = .inconsistent) (ρ : Assignment) : ¬ Models qs ρ := by
  unfold judge at h
  split at h
  · contradiction
  · next hs => exact conflict_impossible hs ρ
  · split at h <;> contradiction

theorem wrong_caller {qs : Equations} {ρ : Assignment}
    (h : judge qs (some ρ) = .caller) : ¬ Models qs ρ := by
  intro hm
  unfold judge at h
  split at h <;> simp [fits_iff, hm] at h

def entry (x : Term) : Term := .app (.head 2) x

instance : Inhabited Term := ⟨.head 0⟩

def terms : Array Term :=
  #[entry (.head 0), entry (.head 1), entry (.slot 0), entry (.slot 1),
    .head 0, .head 1, .slot 0, .slot 1, .app (.head 3) (.slot 0)]

def showTerm : Term → String
  | .slot 0 => "T"
  | .slot _ => "U"
  | .head 0 => "U64"
  | .head 1 => "Bool"
  | .head 2 => "Entry"
  | .head _ => "Container"
  | .app f x => s!"{showTerm f}<{showTerm x}>"

def call (client : Nat) : Option (Term × Term) :=
  match client with
  | 0 => none
  | 1 => some (.head 0, .head 0)
  | 2 => some (.head 0, .head 1)
  | _ => some (entry (.head 1), .head 1)

def inputs (args : Term × Term) : Assignment :=
  fun i => eval (fun _ => .head 0) (if i = 0 then args.1 else args.2)

def observe (form : Nat) (a b : Term) (reverse : Bool) (client : Nat) : String := Id.run do
  let l := Term.slot 0
  let r := Term.slot (if form = 0 then 0 else 1)
  let x := if form = 2 then l else entry l
  let y := if form = 1 then entry r else r
  let qs : Equations := [(x,a),(y,b)]
  let qs := if reverse then qs.reverse else qs
  let args := call client
  match judge qs (args.map inputs) with
  | .inconsistent => return "inconsistent"
  | .caller => return "caller"
  | .exhausted => return "exhausted"
  | .accept =>
    let h := if form = 2 then "Other" else "Item"
    let k := if form = 1 then "Item" else "Other"
    let values := match args with
      | none => "declaration"
      | some (m,n) => s!"{showTerm m}|{showTerm n}"
    return s!"accept [Container<T>.Family.{h}={showTerm a}|Container<{showTerm r}>.Family.{k}={showTerm b}] [{values}]"

def expected : List String := Id.run do
  let mut rows := #[]
  for form in [:3] do
    for i in [:terms.size] do
      for j in [:terms.size] do
        for reverse in [false, true] do
          for client in [:4] do
            let seen := observe form terms[i]! terms[j]! reverse client
            rows := rows.push s!"equations-v1 {form} {i} {j} {reverse} {client} {seen}"
  return rows.toList

def validate (rows : List String) : Bool :=
  decide (rows = expected) && rows.all (fun line => !(line.endsWith " exhausted"))

theorem validate_iff (rows : List String) :
    validate rows = true ↔ rows = expected ∧ ∀ row ∈ rows, row.endsWith " exhausted" = false := by
  simp [validate]

end Equations.Examples

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected output equation evidence")
  let rows ← IO.FS.lines file
  if !Equations.Examples.validate rows.toList then
    throw (IO.userError "invalid output equation transcript")
  IO.println s!"equations-v1 {rows.size} comparisons agree"
