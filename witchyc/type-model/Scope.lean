-- A nameless scope model. Only lifetimes can be universally quantified.
-- The kinds of closed constructors and family heads come from a signature.
namespace Scope

inductive Kind where
  | ty | life | brand | size | flag | recordRow | sumRow | premise
  | arrow (input output : Kind)
  deriving DecidableEq, Repr

inductive Term where
  | var (index : Nat)
  | head (id : Nat)
  | app (fn arg : Term)
  | every (body : Term)
  deriving DecidableEq, Repr

abbrev Context := Nat → Option Kind

def under (g : Context) : Context
  | 0 => some .life
  | i+1 => g i

inductive Has (s : Context) : Context → Term → Kind → Prop where
  | var {g i k} : g i = some k → Has s g (.var i) k
  | head {g i k} : s i = some k → Has s g (.head i) k
  | app {g f x a b} : Has s g f (.arrow a b) → Has s g x a → Has s g (.app f x) b
  | every {g p} : Has s (under g) p .premise → Has s g (.every p) .premise

def infer (s g : Context) : Term → Option Kind
  | .var i => g i
  | .head i => s i
  | .app f x => do
    let .arrow a b ← infer s g f | none
    if infer s g x = some a then some b else none
  | .every p => if infer s (under g) p = some .premise then some .premise else none

theorem sound {s g : Context} {t : Term} {k : Kind}
    (ok : infer s g t = some k) : Has s g t k := by
  induction t generalizing g k with
  | var i => exact .var ok
  | head i => exact .head ok
  | app f x hf hx =>
    cases step : infer s g f with
    | none => simp [infer, step] at ok
    | some r =>
      cases r <;> simp [infer, step] at ok
      obtain ⟨arg, rfl⟩ := ok
      exact .app (hf step) (hx arg)
  | every p hp =>
    simp [infer] at ok
    obtain ⟨body, rfl⟩ := ok
    exact .every (hp body)

theorem complete {s g : Context} {t : Term} {k : Kind}
    (h : Has s g t k) : infer s g t = some k := by
  induction h with
  | var e => exact e
  | head e => exact e
  | app _ _ f x => simp [infer, f, x]
  | every _ p => simp [infer, p]

def liftIndex (r : Nat → Nat) : Nat → Nat
  | 0 => 0
  | n+1 => r n + 1

def rename (r : Nat → Nat) : Term → Term
  | .var i => .var (r i)
  | .head h => .head h
  | .app f x => .app (rename r f) (rename r x)
  | .every p => .every (rename (liftIndex r) p)

theorem rename_kind {s g d : Context} {t : Term} {k : Kind} {r : Nat → Nat}
    (h : Has s g t k) (valid : ∀ i a, g i = some a → d (r i) = some a) :
    Has s d (rename r t) k := by
  induction h generalizing d r with
  | var e => exact .var (valid _ _ e)
  | head e => exact .head e
  | app _ _ f x => exact .app (f valid) (x valid)
  | every _ p =>
    apply Has.every
    apply p
    intro i a e
    cases i with
    | zero => exact e
    | succ j => exact valid j a e

def liftSub (u : Nat → Term) : Nat → Term
  | 0 => .var 0
  | n+1 => rename Nat.succ (u n)

def subst (u : Nat → Term) : Term → Term
  | .var i => u i
  | .head h => .head h
  | .app f x => .app (subst u f) (subst u x)
  | .every p => .every (subst (liftSub u) p)

theorem substitution {s g d : Context} {t : Term} {k : Kind} {u : Nat → Term}
    (h : Has s g t k) (valid : ∀ i a, g i = some a → Has s d (u i) a) :
    Has s d (subst u t) k := by
  induction h generalizing d u with
  | var e => exact valid _ _ e
  | head e => exact .head e
  | app _ _ f x => exact .app (f valid) (x valid)
  | every _ p =>
    apply Has.every
    apply p
    intro i a e
    cases i with
    | zero => exact .var e
    | succ j => exact rename_kind (valid j a e) (fun _ _ h => h)

-- Free occurrence is indexed in the outer context. Passing a binder
-- shifts the index and excludes the newly bound variable.
inductive Free : Nat → Term → Prop where
  | var : Free n (.var n)
  | left {f x} : Free n f → Free n (.app f x)
  | right {f x} : Free n x → Free n (.app f x)
  | every {body} : Free (n+1) body → Free n (.every body)

theorem free_kind {s g : Context} {t : Term} {n : Nat} {k : Kind}
    (h : Has s g t k) (found : Free n t) : ∃ a, g n = some a := by
  induction h generalizing n with
  | var e => cases found; exact ⟨_, e⟩
  | head => cases found
  | app _ _ f x =>
    cases found with
    | left hf => exact f hf
    | right hx => exact x hx
  | every _ p =>
    cases found with
    | every body => exact p body

theorem no_escape {s g : Context} {n : Nat} {t : Term} (absent : g n = none)
    (found : Free n t) : infer s g t = none := by
  cases e : infer s g t with
  | none => rfl
  | some k =>
    obtain ⟨a, eq⟩ := free_kind (sound e) found
    simp [absent] at eq

open Term
def sig : Context
  | 0 => some (.arrow .life (.arrow .ty .ty)) -- shared reference
  | 1 => some (.arrow .ty .premise) -- Display
  | 2 => some .ty -- byte
  | 3 => some (.arrow .ty (.arrow .life (.arrow .life .ty))) -- family
  | _ => none

def empty : Context := fun _ => none
def exampleTerm : Term :=
  every (every (app (head 1) (app (app (app (head 3) (var 2)) (var 1)) (var 0))))
def borrowed : Term := app (app (head 0) (var 0)) (head 2)

example : subst (fun _ => borrowed) exampleTerm =
    every (every (app (head 1) (app (app (app (head 3)
      (app (app (head 0) (var 2)) (head 2))) (var 1)) (var 0)))) := by rfl
example : infer sig (under empty) (subst (fun _ => borrowed) exampleTerm) = some .premise := by rfl
example : infer sig empty (subst (fun _ => borrowed) exampleTerm) = none := by rfl
example : infer sig (fun _ => some .brand) exampleTerm = none := by rfl

end Scope
