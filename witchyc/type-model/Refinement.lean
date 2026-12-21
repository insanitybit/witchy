-- Predicates are fixed before any evidence is requested. Here a cell
-- identifier represents every alias of one scalar storage location.
namespace Refinement
abbrev Store := Nat → UInt64
abbrev Types := Nat → UInt64 → Prop

def Valid (Γ : Types) (s : Store) : Prop := ∀ i, Γ i (s i)

def write (s : Store) (i : Nat) (v : UInt64) : Store :=
  fun j => if j = i then v else s j

theorem write_iff {Γ : Types} {s : Store} (h : Valid Γ s) (i : Nat) (v : UInt64) :
    Valid Γ (write s i v) ↔ Γ i v := by
  constructor
  · intro after
    simpa [write] using after i
  · intro shown j
    by_cases same : j = i
    · subst j
      simpa [write] using shown
    · simpa [write, same] using h j

def accept (predicate : UInt64 → Bool) (v : UInt64) : Option UInt64 :=
  if predicate v then some v else none

theorem conversion (p : UInt64 → Bool) (v w : UInt64) :
    accept p v = some w ↔ p v = true ∧ v = w := by
  cases h : p v <;> simp [accept,h]

example : accept (· != 0) 0 = none := by decide
example : accept (· < 3) 1 = some 1 := by decide
example : ¬ (∀ n : UInt64, 1 < 3 → 1 < n) := by
  intro h
  exact (by decide : ¬ ((1 : UInt64) < 0)) (h 0 (by decide))
end Refinement
