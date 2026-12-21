-- Exact premises for a nominal application or an erasing type alias.
-- The caller supplies its available facts after impl selection and
-- normalization. Equality here compares the whole scoped proposition.
import Scope

namespace Formation
open Scope

structure Decl where
  kinds : List Kind
  result : Term
  premises : List Term

def context (d : Decl) : Context := fun i => d.kinds[i]?

def applyArgs : List Term → Nat → Term
  | [], i => .var i
  | x::_, 0 => x
  | _::xs, i+1 => applyArgs xs i

def Supplied (s g : Context) : List Kind → List Term → Prop
  | [], [] => True
  | k::ks, x::xs => Has s g x k ∧ Supplied s g ks xs
  | _, _ => False

def checkArgs (s g : Context) : List Kind → List Term → Bool
  | [], [] => true
  | k::ks, x::xs => decide (infer s g x = some k) && checkArgs s g ks xs
  | _, _ => false

theorem typed_iff {s g : Context} {x : Term} {k : Kind} :
    infer s g x = some k ↔ Has s g x k := ⟨sound, complete⟩

theorem args_iff (s g : Context) (ks : List Kind) (xs : List Term) :
    checkArgs s g ks xs = true ↔ Supplied s g ks xs := by
  induction ks generalizing xs with
  | nil => cases xs <;> simp [checkArgs, Supplied]
  | cons k ks ih => cases xs <;> simp [checkArgs, Supplied, typed_iff, ih]

theorem supplied_at {s g : Context} {ks : List Kind} {xs : List Term}
    (h : Supplied s g ks xs) (i : Nat) (k : Kind) (member : ks[i]? = some k) :
    Has s g (applyArgs xs i) k := by
  induction ks generalizing xs i with
  | nil => simp at member
  | cons head rest ih =>
    cases xs with
    | nil => simp [Supplied] at h
    | cons x xs =>
      change Has s g x head ∧ Supplied s g rest xs at h
      cases i with
      | zero =>
        have eq : head = k := by simpa using member
        exact eq ▸ h.1
      | succ i => exact ih h.2 i (by simpa using member)

def Admitted (s g : Context) (fs : List Term) (d : Decl) (args : List Term) : Prop :=
  Has s (context d) d.result .ty ∧
  (∀ p ∈ d.premises, Has s (context d) p .premise) ∧
  Supplied s g d.kinds args ∧
  ∀ p ∈ d.premises, subst (applyArgs args) p ∈ fs

def check (s g : Context) (fs : List Term) (d : Decl) (args : List Term) : Bool :=
  decide (infer s (context d) d.result = some .ty) &&
  d.premises.all (fun p => decide (infer s (context d) p = some .premise)) &&
  checkArgs s g d.kinds args &&
  d.premises.all (fun p => decide (subst (applyArgs args) p ∈ fs))

def form (s g : Context) (fs : List Term) (d : Decl) (args : List Term) : Option Term :=
  if check s g fs d args then some (subst (applyArgs args) d.result) else none

theorem check_iff (s g : Context) (fs : List Term) (d : Decl) (args : List Term) :
    check s g fs d args = true ↔ Admitted s g fs d args := by
  simp [check, Admitted, typed_iff, args_iff, and_assoc]

theorem form_iff {s g : Context} {fs : List Term} {d : Decl} {args : List Term} {t : Term} :
    form s g fs d args = some t ↔
    Admitted s g fs d args ∧ subst (applyArgs args) d.result = t := by
  unfold form
  split <;> rename_i h <;> simp [← check_iff, h]

theorem result_typed {s g : Context} {fs : List Term} {d : Decl} {args : List Term} {t : Term}
    (h : form s g fs d args = some t) : Has s g t .ty := by
  obtain ⟨⟨body, _, supplied, _⟩, rfl⟩ := form_iff.mp h
  exact substitution body (supplied_at supplied)

theorem evidence_typed {s g : Context} {fs : List Term} {d : Decl} {args : List Term}
    {t p : Term} (h : form s g fs d args = some t) (hp : p ∈ d.premises) :
    Has s g (subst (applyArgs args) p) .premise := by
  obtain ⟨⟨_, premises, supplied, _⟩, _⟩ := form_iff.mp h
  exact substitution (premises p hp) (supplied_at supplied)

-- The interpretation can represent any later caller, including a
-- particular implementation environment. No body is assumed correct
-- from the presence of its name.
theorem transfer {s g : Context} {fs : List Term} {d : Decl} {args : List Term} {t : Term}
    (h : form s g fs d args = some t)
    (later : Nat → Term) (holds : Term → Prop)
    (caller : ∀ q ∈ fs, holds (subst later q)) :
    ∀ p ∈ d.premises, holds (subst later (subst (applyArgs args) p)) := by
  obtain ⟨⟨_, _, _, supplied⟩, _⟩ := form_iff.mp h
  exact fun p member => caller _ (supplied p member)

theorem missing {s g : Context} {fs : List Term} {d : Decl} {args : List Term} {p : Term}
    (needed : p ∈ d.premises) (absent : subst (applyArgs args) p ∉ fs) :
    form s g fs d args = none := by
  cases h : form s g fs d args with
  | none => rfl
  | some t =>
    obtain ⟨⟨_, _, _, supplied⟩, _⟩ := form_iff.mp h
    exact False.elim (absent (supplied p needed))

theorem no_escape {s g : Context} {fs : List Term} {d : Decl} {args : List Term} {t : Term}
    (h : form s g fs d args = some t) {n : Nat} (absent : g n = none) :
    ¬ Free n t ∧ ∀ p ∈ d.premises, ¬ Free n (subst (applyArgs args) p) := by
  constructor
  · intro leak
    obtain ⟨_, eq⟩ := free_kind (result_typed h) leak
    simp [absent] at eq
  · intro p hp leak
    obtain ⟨_, eq⟩ := free_kind (evidence_typed h hp) leak
    simp [absent] at eq

-- Two constructors, a reference with a universally bound lifetime
-- and two trait heads. A fact can differ in its head, receiver,
-- applied argument or slot order. Only the alias erases the slots.
def signature : Context
  | 0 => some .ty
  | 1 | 2 => some (.arrow .ty .ty)
  | 3 => some (.arrow .life (.arrow .ty .ty))
  | 4 | 5 => some (.arrow .ty (.arrow .ty .premise))
  | 6 | 7 => some (.arrow .ty (.arrow .ty .ty))
  | _ => none

def caller : Context
  | 0 | 1 => some .ty
  | _ => none

def clause (i : Nat) : Term :=
  let head : Term := .head (4 + i / 12)
  let variableSlot := (i / 2) % 2
  let input := i % 2
  match (i / 4) % 3 with
  | 0 => .app (.app head (.app (.head 1) (.var variableSlot))) (.var input)
  | 1 => .app (.app head (.app (.head 2) (.var variableSlot))) (.var input)
  | _ =>
    let ref := Term.app (.app (.head 3) (.var 0)) (.var (variableSlot + 1))
    .every (.app (.app head ref) (.var (input + 1)))

def exampleDecl (shape i : Nat) : Decl :=
  let target : Term := if shape = 0 then .head 0 else .app (.app (.head (5+shape)) (.var 0)) (.var 1)
  ⟨[.ty, .ty], target, [clause i]⟩

def query (shape i j : Nat) : Bool :=
  (form signature caller [clause j] (exampleDecl shape i) [.var 1, .var 0]).isSome

#guard query 0 0 3
#guard !query 0 0 0
#guard !query 0 0 15
#guard query 2 8 11
#guard !query 2 8 9

def expected : List String := Id.run do
  let mut rows := []
  for shape in [0:3] do
    for i in [0:12] do
      for j in [0:24] do
        rows := s!"formation-v1 {shape} {i} {j} {query shape i j}" :: rows
  return rows.reverse

def validate (rows : List String) : Bool := decide (rows = expected)

theorem validate_iff (rows : List String) : validate rows = true ↔ rows = expected := by
  exact decide_eq_true_iff

end Formation

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected formation evidence")
  let rows ← IO.FS.lines file
  if !Formation.validate rows.toList then
    throw (IO.userError "invalid formation transcript")
  IO.println s!"formation-v1 {rows.size} comparisons agree"
