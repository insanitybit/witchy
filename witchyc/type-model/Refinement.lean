-- Predicates are fixed before any evidence is requested. Here a cell
-- identifier represents every alias of one scalar storage location.
namespace Refinement
abbrev Store (α : Type) := Nat → α
abbrev Types (α : Type) := Nat → α → Prop

def Valid (Γ : Types α) (s : Store α) : Prop := ∀ i, Γ i (s i)

def write (s : Store α) (i : Nat) (v : α) : Store α :=
  fun j => if j = i then v else s j

theorem write_iff {Γ : Types α} {s : Store α} (h : Valid Γ s) (i : Nat) (v : α) :
    Valid Γ (write s i v) ↔ Γ i v := by
  constructor
  · intro after
    simpa [write] using after i
  · intro shown j
    by_cases same : j = i
    · subst j
      simpa [write] using shown
    · simpa [write, same] using h j

def accept (predicate : α → Bool) (v : α) : Option α :=
  if predicate v then some v else none

theorem conversion (p : α → Bool) (v w : α) :
    accept p v = some w ↔ p v = true ∧ v = w := by
  cases h : p v <;> simp [accept,h]

example : accept (· != 0) (0 : UInt64) = none := by decide
example : accept (· < 3) (1 : UInt64) = some 1 := by decide
example : ¬ (∀ n : UInt64, 1 < 3 → 1 < n) := by
  intro h
  exact (by decide : ¬ ((1 : UInt64) < 0)) (h 0 (by decide))
example : accept (fun n : Int64 => n >= -20 && n <= 20) (-21) = none := by decide
example : accept (fun b : Bool => b) true = some true := by decide

-- Reading or assigning a scalar copies its representation. Taking a
-- unique reference authorizes writes later and requires the same type.
structure Ty where
  base : Nat
  name : Option Nat
  deriving DecidableEq

inductive Plan
  | same | read | prove | reject
  deriving DecidableEq

def plan (loan : Bool) (src dst : Ty) : Plan :=
  if src = dst then .same
  else if loan || src.base != dst.base then .reject
  else if dst.name.isSome then .prove else .read

theorem unique_iff (s t : Ty) :
    plan true s t ≠ .reject ↔ s = t := by
  by_cases h : s = t <;> simp [plan, h]

def meets (tests : Nat → α → Prop) (ty : Ty) (x : α) : Prop :=
  match ty.name with
  | none => True
  | some i => tests i x

theorem plan_sound {s t : Ty} (loan : Bool) (tests : Nat → α → Prop) (x : α)
    (valid : meets tests s x) (ok : plan loan s t ≠ .reject)
    (checked : plan loan s t = .prove → meets tests t x) :
    s.base = t.base ∧ meets tests t x := by
  by_cases same : s = t
  · subst s
    exact ⟨rfl, valid⟩
  have eq : s.base = t.base := by
    by_cases h : s.base = t.base
    · exact h
    · simp [plan, same, h] at ok
  refine ⟨eq, ?_⟩
  have copy : loan = false := by
    cases loan
    · rfl
    · simp [plan, same] at ok
  cases h : t.name with
  | none => simp [meets, h]
  | some _ => exact checked (by simp [plan, same, copy, eq, h])

def through (s : Store α) (alias : Nat → Nat) (r : Nat) (x : α) :=
  write s (alias r) x

theorem alias_write {Γ : Types α} {s : Store α} (valid : Valid Γ s)
    (alias : Nat → Nat) (r other : Nat) (x : α) (same : alias r = alias other) :
    Valid Γ (through s alias r x) ↔ Γ (alias other) x := by
  rw [through, write_iff valid, same]

-- Executing this judgment is an offline way to supply the evidence
-- for .prove. A compiler can instead discharge the same predicate for
-- every execution of a statement before emitting that statement.
abbrev Tests (α : Type) := Nat → α → Bool

def validFor (p : Tests α) (t : Ty) (x : α) : Bool :=
  match t.name with
  | some n => p n x
  | none => true

def convert (p : Tests α) (s t : Ty) (x : α) : Option α :=
  match plan false s t with
  | .reject => none
  | .prove => accept (validFor p t) x
  | .read | .same => some x

theorem validFor_iff (p : Tests α) (t : Ty) (x : α) :
    validFor p t x = true ↔ meets (fun n y => p n y = true) t x := by
  cases h : t.name <;> simp [validFor, meets, h]

theorem convert_iff (p : Tests α) (s t : Ty) (x y : α)
    (good : validFor p s x = true) :
    convert p s t x = some y ↔ s.base = t.base ∧ validFor p t x = true ∧ x = y := by
  by_cases same : s = t
  · subst t
    simp [convert, plan, good]
  by_cases h : s.base = t.base
  · cases hn : t.name with
    | none => simp [convert, plan, same, h, validFor, hn]
    | some id => simp [convert, plan, same, h, hn, conversion]
  · simp [convert, plan, same, h]

def typed (p : Tests α) (decl : Nat → Ty) : Types α :=
  fun i v => validFor p (decl i) v = true

def assign (p : Tests α) (decl : Nat → Ty) (s : Store α)
    (alias : Nat → Nat) (ref : Nat) (src : Ty) (x : α) : Option (Store α) :=
  (convert p src (decl (alias ref)) x).map (through s alias ref)

theorem assign_preserves {p : Tests α} {decl : Nat → Ty} {s after : Store α}
    (valid : Valid (typed p decl) s) (alias : Nat → Nat) (r other : Nat)
    (src : Ty) (x : α) (input : validFor p src x = true)
    (success : assign p decl s alias r src x = some after) :
    Valid (typed p decl) after ∧
      after (alias other) = if alias other = alias r then x else s (alias other) := by
  unfold assign at success
  cases h : convert p src (decl (alias r)) x with
  | none => simp [h] at success
  | some y =>
    obtain ⟨_, holds, rfl⟩ := (convert_iff p src _ x y input).mp h
    simp [h] at success
    subst after
    exact ⟨(alias_write valid alias r r x rfl).mpr holds, rfl⟩

-- A lasting index refinement does not freeze collection length.
def index (limit length i : Nat) : Option Nat :=
  if i < limit ∧ i < length then some i else none

theorem current_bound (i limit length : Nat) :
    index limit length i = some i ↔ i < limit ∧ i < length := by
  simp [index]

theorem shorten (i limit length next : Nat)
    (before : index limit length i = some i) (small : next ≤ i) :
    i < limit ∧ index limit next i = none := by
  exact ⟨((current_bound i limit length).mp before).1,
    by simp [index, Nat.not_lt.mpr small]⟩

def spelling : Plan → String
  | .same => "same"
  | .read => "read"
  | .prove => "prove"
  | .reject => "reject"

def trial (seed : Nat) : String :=
  let name (n : Nat) := if n == 0 then none else some n
  let base := seed % 4
  let src : Ty := ⟨base, name (seed / 8 % 3)⟩
  let dst : Ty := ⟨(base + seed / 4 % 2) % 4, name (seed / 24 % 3)⟩
  spelling (plan (seed / 72 == 3) src dst)

end Refinement

def main : IO Unit := do
  for seed in [:288] do
    IO.println s!"refine-v1 {seed} {Refinement.trial seed}"
