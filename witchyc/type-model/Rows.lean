-- A row is a finite program's lookup function, independent of layout.
-- Payloads name complete field types, including their loan information.
namespace Rows

abbrev Row := Nat → Option Nat

def remove (r : Row) (label : Nat) : Row :=
  fun i => if i = label then none else r i

def extend (r : Row) (label payload : Nat) : Row :=
  fun i => if i = label then some payload else r i

def Fits (r : Row) (label payload : Nat) (rest : Row) : Prop :=
  rest label = none ∧ r = extend rest label payload

theorem split (r : Row) (l t : Nat) (rest : Row) :
    Fits r l t rest ↔ r l = some t ∧ rest = remove r l := by
  constructor
  · rintro ⟨absent, rfl⟩
    constructor
    · simp [extend]
    · funext i
      by_cases h : i = l <;> simp [remove, extend, h, absent]
  · rintro ⟨found, rfl⟩
    constructor
    · simp [remove]
    · funext i
      by_cases h : i = l <;> simp [remove, extend, h, found]

theorem unique {r a b : Row} {l t : Nat} (ha : Fits r l t a) (hb : Fits r l t b) :
    a = b := ((split ..).mp ha).2.trans ((split ..).mp hb).2.symm

theorem preserve {r : Row} {l t i u : Nat} (absent : r l = none)
    (found : r i = some u) : extend r l t i = some u := by
  by_cases h : i = l
  · subst i
    simp [absent] at found
  · simp [extend, h, found]

def solve (fields : List (Nat × Nat)) (r : Row) : Option Row :=
  match fields with
  | [] => some r
  | (l,t)::tail => if r l = some t then solve tail (remove r l) else none

def exampleRow : Row := extend (extend (fun _ => none) 3 42) 1 7
example : (solve [(3,42)] exampleRow).map (· 1) = some (some 7) := by rfl
example : solve [(3,42),(3,42)] exampleRow = none := by rfl
end Rows
