-- Nested fixed arrays under scalar assumptions. Dimensions are ordered
-- from the outside in. The scalar entailment procedure is a parameter.
namespace Matrix

structure View (α : Type) where
  leaf : Nat
  writable : Bool
  origin : Nat
  lengths : List α
  deriving DecidableEq

def subst (f : α → β) (x : View α) : View β :=
  ⟨x.leaf, x.writable, x.origin, x.lengths.map f⟩

theorem compose (f : α → β) (g : β → γ) (x : View α) :
    subst g (subst f x) = subst (g ∘ f) x := by
  simp [subst]

def axes (eq : α → α → Bool) : List α → List α → Bool
  | [], [] => true
  | x :: xs, y :: ys => eq x y && axes eq xs ys
  | _, _ => false

def compatible (eq : α → α → Bool) (x y : View α) : Bool :=
  decide (x.leaf = y.leaf ∧ x.writable = y.writable ∧ x.origin = y.origin) &&
    axes eq x.lengths y.lengths

theorem axes_sound {eq : α → α → Bool} {eval : α → Nat}
    (valid : ∀ a b, eq a b = true → eval a = eval b)
    (xs ys : List α) (ok : axes eq xs ys = true) :
    xs.map eval = ys.map eval := by
  induction xs generalizing ys with
  | nil => cases ys <;> simp_all [axes]
  | cons x xs ih =>
    cases ys with
    | nil => simp [axes] at ok
    | cons y ys =>
      obtain ⟨xy, rest⟩ := Bool.and_eq_true _ _ |>.mp ok
      simp [valid x y xy, ih ys rest]

theorem compatible_sound {eq : α → α → Bool} {eval : α → Nat}
    (valid : ∀ a b, eq a b = true → eval a = eval b)
    {x y : View α} (ok : compatible eq x y = true) :
    subst eval x = subst eval y := by
  simp only [compatible, Bool.and_eq_true, decide_eq_true_eq] at ok
  simp [subst, ok.1.1, ok.1.2.1, ok.1.2.2, axes_sound valid _ _ ok.2]

-- A declaration for appending columns, with the option of supplying
-- a result shape. The selected substitution preserves operand order.
structure Shape where
  rows : Nat
  columns : Nat
  deriving DecidableEq, Repr

structure Problem where
  left : Shape
  right : Shape
  expected : Option Shape
  limit : Nat
  deriving DecidableEq, Repr

structure Solution where
  rows : Nat
  first : Nat
  second : Nat
  deriving DecidableEq, Repr

def result (s : Solution) : Shape := ⟨s.rows, s.first + s.second⟩

def Fits (p : Problem) (s : Solution) : Prop :=
  p.left = ⟨s.rows, s.first⟩ ∧ p.right = ⟨s.rows, s.second⟩ ∧
  s.first ≤ p.limit ∧ s.second ≤ p.limit ∧
  (p.expected = none ∨ p.expected = some (result s))

def infer (p : Problem) : Option Solution :=
  let s : Solution := ⟨p.left.rows, p.left.columns, p.right.columns⟩
  if p.left.rows = p.right.rows ∧ s.first ≤ p.limit ∧ s.second ≤ p.limit ∧
      (p.expected = none ∨ p.expected = some (result s)) then some s else none

theorem infer_iff {p : Problem} {s : Solution} : infer p = some s ↔ Fits p s := by
  rcases p with ⟨⟨h, a⟩, ⟨k, b⟩, out, bound⟩
  rcases s with ⟨r, m, n⟩
  simp only [infer, Fits, Shape.mk.injEq]
  split <;> grind

theorem unique {p : Problem} {s t : Solution} (a : Fits p s) (b : Fits p t) : s = t :=
  Option.some.inj ((infer_iff.mpr a).symm.trans (infer_iff.mpr b))

theorem rejected {p : Problem} (no : infer p = none) (s : Solution) : ¬Fits p s := by
  intro ok
  have found := infer_iff.mpr ok
  simp [no] at found

def inside (s : Shape) (i j : Nat) : Prop := i < s.rows ∧ j < s.columns

-- Read the original operand at the selected column. A valid output
-- access maps to exactly one in-bounds input access.
theorem read_safe {p : Problem} {s : Solution} (ok : infer p = some s)
    {i j : Nat} (h : inside (result s) i j) :
    (j < s.first ∧ inside p.left i j) ∨
    (s.first ≤ j ∧ inside p.right i (j - s.first)) := by
  obtain ⟨left, right, _⟩ := infer_iff.mp ok
  simp [inside, result, left, right] at h ⊢
  omega

def entry (h k a b mode : Nat) : String :=
  let out := if mode = 0 ∨ mode = 2 then none else
    some (Shape.mk (if mode = 5 then h + 1 else h) (if mode = 4 then a + b + 1 else a + b))
  let x : Shape := ⟨h,a⟩
  let y : Shape := ⟨k,b⟩
  let p : Problem := if mode = 3 then ⟨y, x, out, 3⟩ else ⟨x, y, out, 3⟩
  let answer := match infer p with
    | some s => s!"{s.rows} {s.first} {s.second}"
    | none => "reject"
  s!"matrix-v1 {h} {k} {a} {b} {mode} {answer}"

def expected : List String := Id.run do
  let mut lines := []
  for h in [1:3] do
    for k in [1:3] do
      for a in [1:5] do
        for b in [1:5] do
          for mode in [:6] do
            lines := entry h k a b mode :: lines
  return lines.reverse

def validate (lines : List String) : Bool := decide (lines = expected)

theorem validate_iff (lines : List String) : validate lines = true ↔ lines = expected :=
  decide_eq_true_iff

end Matrix

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected matrix evidence")
  let lines ← IO.FS.lines file
  if !Matrix.validate lines.toList then
    throw (IO.userError "invalid matrix transcript")
  IO.println s!"matrix-v1 {lines.size} comparisons agree"
