-- Evaluation for a fixed substitution. The input tree retains every
-- intermediate checked operation, even when algebra cancels a term.
namespace SizeModel

inductive Expr where
  | arg (index : Nat)
  | lit (n : Nat)
  | add (x y : Expr)
  | sub (x y : Expr)
  | scale (k : Nat) (x : Expr)

def limit : Nat := 2^64 - 1

def fit (n : Nat) : Option Nat := if n ≤ limit then some n else none

def eval (args : Nat → Nat) : Expr → Option Nat
  | .arg i => fit (args i)
  | .lit n => fit n
  | .add x y => do fit ((← eval args x) + (← eval args y))
  | .sub x y => do
    let a ← eval args x
    let b ← eval args y
    if b ≤ a then some (a-b) else none
  | .scale k x => do fit ((← fit k) * (← eval args x))

inductive Defined (args : Nat → Nat) : Expr → Nat → Prop where
  | arg (i) : args i ≤ limit → Defined args (.arg i) (args i)
  | lit (n) : n ≤ limit → Defined args (.lit n) n
  | add {x y a b} : Defined args x a → Defined args y b → a+b ≤ limit →
      Defined args (.add x y) (a+b)
  | sub {x y a b} : Defined args x a → Defined args y b → b ≤ a →
      Defined args (.sub x y) (a-b)
  | scale {x a k} : k ≤ limit → Defined args x a → k*a ≤ limit →
      Defined args (.scale k x) (k*a)

theorem fit_some {x n} (h : fit x = some n) : x = n ∧ x ≤ limit := by
  unfold fit at h
  split at h <;> simp_all

theorem eval_sound {args e n} (h : eval args e = some n) : Defined args e n := by
  induction e generalizing n with
  | arg i =>
    obtain ⟨rfl, bound⟩ := fit_some h
    exact .arg i bound
  | lit x =>
    obtain ⟨rfl, bound⟩ := fit_some h
    exact .lit x bound
  | add x y hx hy =>
    cases a : eval args x <;> cases b : eval args y <;> simp [eval, a, b] at h
    obtain ⟨rfl, bound⟩ := fit_some h
    exact .add (hx a) (hy b) bound
  | sub x y hx hy =>
    cases a : eval args x <;> cases b : eval args y <;> simp [eval, a, b] at h
    obtain ⟨bound, rfl⟩ := h
    exact .sub (hx a) (hy b) bound
  | scale k x hx =>
    cases a : eval args x <;> cases b : fit k <;> simp [eval, a, b] at h
    obtain ⟨rfl, kb⟩ := fit_some b
    obtain ⟨rfl, bound⟩ := fit_some h
    exact .scale kb (hx a) bound

def probe : Expr := .sub (.add (.arg 0) (.lit 1)) (.lit 1)

example : eval (fun _ => limit) probe = none := by decide
example : eval (fun _ => 0) (.sub (.arg 0) (.lit 1)) = none := by decide
example : eval (fun _ => 2) (.scale 2 (.add (.arg 0) (.lit 1))) = some 6 := by decide

end SizeModel

namespace SizeModel

-- Only the selected arm needs to be defined at an assignment. The
-- premises range over all assignments that satisfy the respective guard.
def branch (condition : (Nat → Nat) → Bool) (yes no : Expr) (args : Nat → Nat) :=
  eval args (if condition args then yes else no)

theorem branch_sound {guard : (Nat → Nat) → Bool} {yes no : Expr}
    (yt : ∀ args, guard args = true → ∃ n, eval args yes = some n)
    (nt : ∀ args, guard args = false → ∃ n, eval args no = some n)
    (args : Nat → Nat) :
    ∃ n, branch guard yes no args = some n ∧
      Defined args (if guard args then yes else no) n := by
  unfold branch
  cases h : guard args with
  | true =>
    obtain ⟨n, hn⟩ := yt args h
    exact ⟨n, hn, eval_sound hn⟩
  | false =>
    obtain ⟨n, hn⟩ := nt args h
    exact ⟨n, hn, eval_sound hn⟩

def inferLength (factor offset actual : Nat) : Option Nat :=
  if factor = 0 ∨ actual < offset then none
  else
    let candidate := (actual - offset) / factor
    if factor * candidate + offset = actual then fit candidate else none

theorem infer_unique {a b n k : Nat} (h : inferLength a b n = some k) :
    a * k + b = n ∧ k ≤ limit ∧ ∀ j, a * j + b = n → j = k := by
  unfold inferLength at h
  split at h
  · contradiction
  next nz =>
    dsimp at h
    split at h
    next eq =>
      obtain ⟨rfl, bound⟩ := fit_some h
      refine ⟨eq, bound, fun j hj => ?_⟩
      have ha : 0 < a := Nat.pos_of_ne_zero (fun e => nz (Or.inl e))
      exact Nat.eq_of_mul_eq_mul_left ha (Nat.add_right_cancel (hj.trans eq.symm))
    · contradiction

example : inferLength 2 1 5 = some 2 := by decide
example : inferLength 2 0 3 = none := by decide
example : inferLength 0 1 1 = none := by decide
end SizeModel
