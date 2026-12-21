import Projection

/- One demanded associated constant under a direct, nominal or
   shared receiver. The two calls have distinct parameter scopes.
   Inputs are a finite instance environment and one threshold. -/
namespace Subject
open Witchy

inductive Shape where
  | direct | wrapped | shared
  deriving DecidableEq, Repr, Inhabited

def Shape.wrap (r : Shape) (x : Term) : Term :=
  match r with
  | .direct => x
  | .wrapped => .nominal "Wrap" x
  | .shared => .shared x

def Shape.text : Shape → String
  | .direct => "direct"
  | .wrapped => "wrapped"
  | .shared => "shared"

def request (r : Shape) (key : String) (slot : Term) : Requirement :=
  ⟨r.wrap slot, ⟨"Layout", [.scalar key]⟩⟩

def forward (r : Shape) (key : String) (argument : Term) : Requirement :=
  let need := request r key (.param 0 0)
  let relay := need.bind (atSlot 0 (.param 1 0))
  relay.bind (atSlot 1 argument)

theorem forward_eq (r : Shape) (k : String) (x : Term) :
    forward r k x = request r k x := by
  cases r <;> rfl

theorem bind_qualified (p : Requirement) (σ τ : Nat → Nat → Term) :
    (p.bind σ).bind τ = p.bind (fun s i => (σ s i).bind τ) := by
  simp [Requirement.bind, Term.bind_comp, List.map_map, Function.comp_def]

def query (p : Requirement) : Query := ⟨p.receiver, "WIDTH", some p.head⟩

inductive Answer where
  | missing | range | applied (width : Nat) | invalid
  deriving DecidableEq, Repr, Inhabited

def readWidth (e : Equation) : Option Nat :=
  match e.output with
  | .scalar n => n.toNat?
  | _ => none

def applyBound (env : List Equation) (p : Requirement) (limit : Nat) : Answer :=
  match resolve env (query p) with
  | .missing => .missing
  | .found e =>
    match readWidth e with
    | some w =>
      if w < 2^64 ∧ limit < 2^64 then
        if limit ≤ w then .applied w else .range
      else .invalid
    | none => .invalid
  | _ => .invalid

def Selected (env : List Equation) (p : Requirement) (w : Nat) : Prop :=
  ∃ e ∈ env, matchesQuery (query p) e = true ∧
    (∀ q ∈ env, matchesQuery (query p) q = true → q = e) ∧ readWidth e = some w

theorem applied {env : List Equation} {r : Shape} {k : String} {x : Term} {limit w : Nat}
    (h : applyBound env (forward r k x) limit = .applied w) :
    Selected env (request r k x) w ∧ limit ≤ w ∧ w < 2^64 := by
  rw [forward_eq] at h
  unfold applyBound at h
  split at h <;> try contradiction
  next e found =>
    split at h <;> try contradiction
    next n hn =>
      split at h <;> try contradiction
      next fits =>
        split at h <;> try contradiction
        next le =>
          cases h
          obtain ⟨mem, hit, only⟩ := resolve_sound found
          exact ⟨⟨e, mem, hit, only, hn⟩, le, fits.1⟩

theorem small {env : List Equation} {p : Requirement} {limit : Nat}
    (h : applyBound env p limit = .range) :
    ∃ w, Selected env p w ∧ w < limit ∧ limit < 2^64 := by
  unfold applyBound at h
  split at h <;> try contradiction
  next e found =>
    split at h <;> try contradiction
    next w hw =>
      split at h <;> try contradiction
      next fits =>
        split at h <;> try contradiction
        next lt =>
          obtain ⟨mem, hit, only⟩ := resolve_sound found
          exact ⟨w, ⟨e, mem, hit, only, hw⟩, Nat.lt_of_not_ge lt, fits.2⟩

theorem missing {env : List Equation} {p : Requirement} {limit : Nat}
    (h : applyBound env p limit = .missing) :
    ∀ e ∈ env, matchesQuery (query p) e ≠ true := by
  have no : resolve env (query p) = .missing := by
    unfold applyBound at h
    split at h <;> try assumption
    · split at h <;> try contradiction
      split at h <;> try contradiction
      split at h <;> contradiction
    · contradiction
  unfold resolve at no
  split at no
  next hempty =>
    intro e mem hit
    have inList := List.mem_filter.mpr (And.intro mem hit)
    rw [hempty] at inList
    contradiction
  next =>
    split at no <;> try contradiction
    split at no <;> contradiction

structure Case where
  env : List Equation
  receiver : Shape
  atom : String
  key : String
  limit : Nat

def Case.run (c : Case) : Answer :=
  applyBound c.env (forward c.receiver c.key (.scalar c.atom)) c.limit

def Case.row (c : Case) (seed : Nat) : Option String :=
  let tag := s!"subject-v1 {seed}"
  match c.run with
  | .missing => some (tag ++ " reject missing")
  | .range => some (tag ++ " reject range")
  | .invalid => none
  | .applied w =>
    some s!"{tag} {c.receiver.text} p0.0 p1.0 {c.atom} Layout {c.key} WIDTH p0.2 p1.2 {w} ≥ {c.limit}"

theorem verified {c : Case} {seed : Nat} {line : String} (h : c.row seed = some line) :
    let req := request c.receiver c.key (.scalar c.atom)
    let tag := s!"subject-v1 {seed}"
    (line = tag ++ " reject missing" ∧
      ∀ e ∈ c.env, matchesQuery (query req) e ≠ true) ∨
    (line = tag ++ " reject range" ∧
      ∃ w, Selected c.env req w ∧ w < c.limit ∧ c.limit < 2^64) ∨
    (∃ w, line = s!"{tag} {c.receiver.text} p0.0 p1.0 {c.atom} Layout {c.key} WIDTH p0.2 p1.2 {w} ≥ {c.limit}" ∧
      Selected c.env req w ∧ c.limit ≤ w ∧ w < 2^64) := by
  dsimp only
  cases answer : c.run with
  | invalid => simp [Case.row, answer] at h
  | missing =>
    simp only [Case.row, answer, Option.some.injEq] at h
    rw [Case.run, forward_eq] at answer
    exact .inl ⟨h.symm, Subject.missing answer⟩
  | range =>
    simp only [Case.row, answer, Option.some.injEq] at h
    rw [Case.run, forward_eq] at answer
    exact .inr (.inl ⟨h.symm, small answer⟩)
  | applied w =>
    simp only [Case.row, answer, Option.some.injEq] at h
    exact .inr (.inr ⟨w, h.symm, Subject.applied answer⟩)

def exampleCase (seed : Nat) : Case :=
  let n := seed / 60
  let rs := [Shape.direct, .wrapped, .shared]
  let atoms := ["Packet", "Card"]
  let keys := ["U64", "Bool"]
  let r := rs[seed % 3]!
  let a := atoms[seed / 3 % 2]!
  let k := keys[seed / 6 % 2]!
  let env := rs.zipIdx.flatMap fun (shape, i) =>
    atoms.zipIdx.flatMap fun (atom, j) =>
      keys.zipIdx.filterMap fun (key, h) =>
        if n = 5 ∧ shape = r ∧ atom = a ∧ key = k then none
        else
          let w := if n = 4 then 2 else (n + i + 2*j + 3*h) % 4
          let req := request shape key (.scalar atom)
          some (Equation.mk req.receiver req.head "WIDTH" (.scalar (toString w)))
  ⟨env, r, a, k, seed / 12 % 5⟩

#guard (exampleCase 1).row 1 = some "subject-v1 1 wrapped p0.0 p1.0 Packet Layout U64 WIDTH p0.2 p1.2 1 ≥ 0"
#guard (exampleCase 12).run = .range
#guard (exampleCase 300).run = .missing
#guard (exampleCase 242).run = .applied 2

end Subject

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected subject-v1 input")
  let rows ← IO.FS.lines file
  unless rows.size = 360 do throw (IO.userError "wrong subject-v1 count")
  let mut applied := 0
  let mut small := 0
  let mut missing := 0
  for i in [:rows.size] do
    let c := Subject.exampleCase i
    unless c.row i == some rows[i]! do
      throw (IO.userError s!"subject-v1 mismatch at {i}, found {rows[i]!}, expected {c.row i}")
    match c.run with
    | .applied _ => applied := applied + 1
    | .range => small := small + 1
    | .missing => missing := missing + 1
    | .invalid => throw (IO.userError "invalid subject-v1 environment")
  IO.println s!"subject-v1 360 comparisons agree ({applied} applied, {small} too small, {missing} missing)"
