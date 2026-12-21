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

namespace Rows

-- The numeric payload identity includes its loan origin. Concrete
-- representations order labels independently in the two sums.
abbrev Arm := Nat × Nat
abbrev Layout := List Arm

def locate (arm : Arm) : Layout → Option Nat
  | [] => none
  | x :: xs => if x.1 = arm.1 then
                 if x.2 = arm.2 then some 0 else none
               else (locate arm xs).map Nat.succ

theorem locate_sound {a : Arm} {ys : Layout} {j : Nat}
    (h : locate a ys = some j) : ys[j]? = some a := by
  induction ys generalizing j with
  | nil => simp [locate] at h
  | cons y ys ih =>
    simp only [locate] at h
    split at h
    · split at h
      · simp at h
        subst j
        simp
        exact Prod.ext (by assumption) (by assumption)
      · contradiction
    · cases step : locate a ys with
      | none => simp [step] at h
      | some k =>
        simp [step] at h
        subst j
        exact ih step

def table (target : Layout) : Layout → Option (List Nat)
  | [] => some []
  | x :: xs => do
    let tag ← locate x target
    return tag :: (← table target xs)

theorem retag {src dst : Layout} {tags : List Nat} {i : Nat} {a : Arm}
    (good : table dst src = some tags) (arm : src[i]? = some a) :
    ∃ j, tags[i]? = some j ∧ dst[j]? = some a := by
  induction src generalizing tags i with
  | nil => simp at arm
  | cons x xs ih =>
    cases l : locate x dst with
    | none => simp [table, l] at good
    | some j =>
      cases r : table dst xs with
      | none => simp [table, l, r] at good
      | some js =>
        simp [table, l, r] at good
        subst tags
        cases i with
        | zero =>
          simp at arm
          subst a
          exact ⟨j, rfl, locate_sound l⟩
        | succ k => exact ih r (i := k) arm

theorem compose {src mid dst : Layout} {first second : List Nat} {i : Nat} {a : Arm}
    (f : table mid src = some first) (s : table dst mid = some second)
    (arm : src[i]? = some a) :
    ∃ j k, first[i]? = some j ∧ second[j]? = some k ∧ dst[k]? = some a := by
  obtain ⟨j, hj, m⟩ := retag f arm
  obtain ⟨k, hk, d⟩ := retag s m
  exact ⟨j, k, hj, hk, d⟩

example : table [(0,0),(1,7),(2,2)] [(1,7),(2,2)] = some [1,2] := by rfl
example : table [(0,0),(1,7),(2,2)] [(1,8)] = none := by rfl
end Rows
