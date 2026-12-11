import Borrowck.Check
import Borrowck.Semantics

/-!
Generic facts for the soundness proof: the list-as-set operations of the checker, reading
`Except` computations back, and a weakest-precondition reading of the semantics' `Res`.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof

/-! Lists of locals and loan sets. -/

@[simp] theorem mem_lunion {a b : List Nat} {x : Nat} : x ∈ lunion a b ↔ x ∈ a ∨ x ∈ b := by
  unfold lunion
  by_cases h : x ∈ a <;> simp [h]

@[simp] theorem mem_lerase {a : List Nat} {x y : Nat} : y ∈ lerase a x ↔ y ∈ a ∧ y ≠ x := by
  simp [lerase]

@[simp] theorem mem_lminus {a b : List Nat} {x : Nat} : x ∈ lminus a b ↔ x ∈ a ∧ x ∉ b := by
  simp [lminus]

theorem lsub_iff {a b : List Nat} : lsub a b = true ↔ ∀ x ∈ a, x ∈ b := by
  simp [lsub]

@[simp] theorem LSet.mem_union {a b : LSet} {x : Loan} : x ∈ a.union b ↔ x ∈ a ∨ x ∈ b := by
  unfold LSet.union
  by_cases h : x ∈ a <;> simp [h]

theorem LSet.sub_iff {a b : LSet} : a.sub b = true ↔ ∀ x ∈ a, x ∈ b := by
  simp [LSet.sub]

theorem LSet.eqv_iff {a b : LSet} : a.eqv b = true ↔ (∀ x ∈ a, x ∈ b) ∧ (∀ x ∈ b, x ∈ a) := by
  simp [LSet.eqv, LSet.sub]

/-! `Except`. -/

@[simp] theorem ex_bind_ok {ε α β} {x : Except ε α} {f : α → Except ε β} {b : β} :
    (x >>= f) = .ok b ↔ ∃ a, x = .ok a ∧ f a = .ok b := by
  cases x <;> simp [bind, Except.bind]

@[simp] theorem ex_pure_ok {ε α} {a b : α} : (pure a : Except ε α) = .ok b ↔ a = b := by
  simp [pure, Except.pure]

@[simp] theorem ex_throw_ok {ε α} {e : ε} {b : α} : (throw e : Except ε α) = .ok b ↔ False := by
  simp [throw, throwThe, MonadExceptOf.throw]

@[simp] theorem ex_error_ok {ε α} {e : ε} {b : α} : (Except.error e : Except ε α) = .ok b ↔ False := by
  simp

theorem ex_ite_ok {ε α} {c : Prop} [Decidable c] {x y : Except ε α} {b : α} :
    ((if c then x else y) = .ok b) ↔ (c ∧ x = .ok b) ∨ (¬c ∧ y = .ok b) := by
  by_cases h : c <;> simp [h]

theorem ex_map_ok {ε α β} {x : Except ε α} {f : α → β} {b : β} :
    (f <$> x) = .ok b ↔ ∃ a, x = .ok a ∧ f a = b := by
  cases x <;> simp [Functor.map, Except.map]

/-- Read an `Except` computation that succeeded back into its parts. -/
macro "exsimp" " at " h:ident : tactic =>
  `(tactic| simp only [ex_bind_ok, ex_ite_ok, ex_throw_ok, ex_pure_ok, false_and, exists_false,
    and_false, false_or, or_false, Prod.mk.injEq] at $h:ident)

/-! The semantics' results, read as a weakest precondition: `Safe r Q` says `r` is not a bad
state, and if it is a result, the result satisfies `Q`. -/

open Sem in
def Safe {α} (r : Res α) (Q : α → Prop) : Prop :=
  match r with
  | .ok a => Q a
  | .bad _ => False
  | _ => True

namespace Safe
open Sem

theorem ok {α} {a : α} {Q : α → Prop} (h : Q a) : Safe (.ok a) Q := h
theorem pure' {α} {a : α} {Q : α → Prop} (h : Q a) : Safe (pure a : Res α) Q := h
theorem stuck {α} {Q : α → Prop} : Safe (.stuck : Res α) Q := trivial
theorem contract {α} {Q : α → Prop} : Safe (.contract : Res α) Q := trivial
theorem outOfFuel {α} {Q : α → Prop} : Safe (.outOfFuel : Res α) Q := trivial

theorem bind {α β} {x : Res α} {f : α → Res β} {Q : α → Prop} {R : β → Prop}
    (hx : Safe x Q) (hf : ∀ a, Q a → Safe (f a) R) : Safe (x >>= f) R := by
  cases x with
  | ok a => exact hf a hx
  | bad b => exact hx.elim
  | stuck => trivial
  | contract => trivial
  | outOfFuel => trivial

theorem mono {α} {x : Res α} {Q R : α → Prop} (hx : Safe x Q) (h : ∀ a, Q a → R a) :
    Safe x R := by
  cases x with
  | ok a => exact h a hx
  | bad b => exact hx.elim
  | _ => trivial

theorem not_bad {α} {x : Res α} {Q : α → Prop} (h : Safe x Q) : ∀ b, x ≠ .bad b := by
  intro b hb; subst hb; exact h

theorem ofBool {b : Bool} {e : Res Unit} (h : b = true) : Safe (Res.ofBool b e) (fun _ => True) := by
  simp [Res.ofBool, h, Safe]

end Safe

instance : LawfulMonad Sem.Res := LawfulMonad.mk'
  (id_map := by intro α x; cases x <;> rfl)
  (pure_bind := by intro α β x f; rfl)
  (bind_assoc := by intro α β γ x f g; cases x <;> rfl)

/-- Two lists related pointwise. -/
inductive All2 {α β} (R : α → β → Prop) : List α → List β → Prop where
  | nil : All2 R [] []
  | cons {a b as bs} : R a b → All2 R as bs → All2 R (a :: as) (b :: bs)

theorem All2.imp {α β} {R S : α → β → Prop} (h : ∀ a b, R a b → S a b) :
    ∀ {as bs}, All2 R as bs → All2 S as bs
  | _, _, .nil => .nil
  | _, _, .cons hr hs => .cons (h _ _ hr) (All2.imp h hs)

theorem All2.length {α β} {R : α → β → Prop} : ∀ {as bs}, All2 R as bs → as.length = bs.length
  | _, _, .nil => rfl
  | _, _, .cons _ hs => by simp [All2.length hs]

@[simp] theorem res_bind_ok {α β} {a : α} {f : α → Sem.Res β} :
    ((Sem.Res.ok a : Sem.Res α) >>= f) = f a := rfl

@[simp] theorem res_pure {α} {a : α} : (pure a : Sem.Res α) = .ok a := rfl

end Borrowck.Proof
