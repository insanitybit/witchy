-- Constraints on one local type slot, after name and scope resolution.
-- A read such as Vec.len contributes no element equation.
namespace Slot

inductive Hint where
  | read
  | integer
  | known (ty : String)
  deriving DecidableEq

inductive Verdict where
  | needAnnotation
  | conflict
  | solved (ty : String)
  deriving DecidableEq

def equations (hints : List Hint) : List String :=
  hints.filterMap fun h => match h with
    | .known t => some t
    | _ => none

def solve (hints : List Hint) : Verdict :=
  match equations hints with
  | [] => if .integer ∈ hints then .solved "U64" else .needAnnotation
  | x :: rest => if rest.all (· == x) then .solved x else .conflict

theorem read_neutral (xs ys : List Hint) :
    solve (xs ++ .read :: ys) = solve (xs ++ ys) := by
  simp [solve, equations]

theorem solved_iff {hs : List Hint} {t : String} :
    solve hs = .solved t ↔
      (equations hs = [] ∧ .integer ∈ hs ∧ t = "U64") ∨
      (t ∈ equations hs ∧ ∀ u ∈ equations hs, u = t) := by
  unfold solve
  cases eq : equations hs with
  | nil =>
    by_cases h : Hint.integer ∈ hs <;> simp [h, eq_comm]
  | cons x xs =>
    by_cases h : xs.all (· == x) = true
    · have same : ∀ u ∈ xs, u = x := by simpa using List.all_eq_true.mp h
      simp [h]
      constructor
      · intro xt
        subst t
        simp
        exact same
      · intro hyp
        exact hyp.2.1
    · simp [h]
      intro _ xt
      subst t
      simpa [List.all_eq_true] using h

theorem order_independent {xs ys : List Hint} (h : xs.Perm ys) (t : String) :
    solve xs = .solved t ↔ solve ys = .solved t := by
  have hp : (equations xs).Perm (equations ys) := h.filterMap _
  have mem (u) : u ∈ equations xs ↔ u ∈ equations ys := hp.mem_iff
  have empty : equations xs = [] ↔ equations ys = [] := by
    simpa using (show (equations xs).length = 0 ↔ (equations ys).length = 0 by rw [hp.length_eq])
  simp only [solved_iff, empty, mem, h.mem_iff]

example : solve [.read, .known "U8", .integer] = .solved "U8" := by decide
example : solve [.read, .known "Bool", .known "U64"] = .conflict := by decide
example : solve [.read] = .needAnnotation := by decide

end Slot
