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
