import EquationScope
import NestedOrigin

/- Use an elaborated equation as a method contract. The first occurrence
   is the result reference. Any others are loans inside its referent.
   An application supplies actuals in declaration order. -/
namespace EquationUse
open Lending NestedOrigin EquationScope Scope

def encode : Life → Term
  | .permanent => .head 0
  | .step i => .var i

theorem encode_injective {x y : Life} (h : encode x = encode y) : x = y := by
  cases x <;> cases y <;> simp_all [encode]

theorem equal_lists {xs ys : List Life} (h : xs.map encode = ys.map encode) : xs = ys := by
  induction xs generalizing ys with
  | nil => cases ys <;> simp_all
  | cons x xs ih =>
    cases ys with
    | nil => contradiction
    | cons y ys =>
      simp only [List.map_cons, List.cons.injEq] at h
      rw [encode_injective h.1, ih h.2]

def occurrence (v : Nat → Life) : Region → Life
  | none => .permanent
  | some n => v n

def applyAt (e : Equation) (args : List Life) (v : Nat → Life) : Option (List Term) := do
  let ts ← elaborate e
  if args = e.locals.map v then
    return ts.map (subst (actual (names e) (encode ∘ v)))
  else none

theorem applied {e : Equation} {args : List Life} {v : Nat → Life} {ts : List Term}
    (ok : applyAt e args v = some ts) :
    WellFormed e ∧ args = e.locals.map v ∧ args.length = e.arity ∧
    ts = (e.occurrences.map (occurrence v)).map encode := by
  unfold applyAt at ok
  cases h : elaborate e with
  | none => simp [h] at ok
  | some terms =>
    by_cases good : args = e.locals.map v
    · simp [h, good] at ok
      refine ⟨(elaborated h).1, good, by simp [good,exact_arity h], ?_⟩
      rw [← ok, apply_in_order h, List.map_map]
      exact List.map_congr_left fun x _ => by cases x <;> rfl
    · simp [h, good] at ok

structure Call where
  equation : Equation
  args : List Life
  valuation : Nat → Life
  bounds : Bounds
  source : Origins
  declared : Origins
  promise : Origins
  request : Origins

def positions (x : Origins) := x.step :: x.inside

def matchesEquation (c : Call) : Bool :=
  decide (applyAt c.equation c.args c.valuation = some ((positions c.promise).map encode))

def check (c : Call) : Bool :=
  matchesEquation c &&
  accept c.bounds c.source c.declared &&
  accept c.bounds c.declared c.promise &&
  accept c.bounds c.promise c.request

theorem origins_chosen {c : Call} (ok : matchesEquation c = true) :
    WellFormed c.equation ∧ c.args.length = c.equation.arity ∧
    positions c.promise = c.equation.occurrences.map (occurrence c.valuation) := by
  obtain ⟨well,_,count,eq⟩ := applied (of_decide_eq_true ok)
  refine ⟨well,count,?_⟩
  exact equal_lists eq

theorem contract {w : World} {c : Call} (model : Models w c.bounds)
    (ok : check c = true) :
    Safe w c.source c.declared ∧ Safe w c.declared c.promise ∧ Safe w c.promise c.request := by
  simp only [check,Bool.and_eq_true] at ok
  exact ⟨sound model ok.1.1.2, sound model ok.1.2, sound model ok.2⟩

theorem safe {w : World} {c : Call} (model : Models w c.bounds) (ok : check c = true) :
    Safe w c.source c.request := by
  obtain ⟨a,b,d⟩ := contract model ok
  exact compose (compose a b) d

theorem cannot_extend {w : World} {c : Call} {t : Nat} (model : Models w c.bounds)
    (ok : check c = true) (dead : ¬ live w t c.source.step) :
    ¬ live w t c.request.step :=
  fun useAt => dead (step_live (safe model ok) useAt)

theorem preserve_element {w : World} {c : Call} (model : Models w c.bounds)
    (ok : check c = true) (times : List Nat) :
    usable w c.source.inside times ↔ usable w c.request.inside times :=
  (safe model ok).2 times

/- A small actual body and continuation. A record field is a store
   address. Reading it creates a shared reference. A store change can
   replace or dispose a cell. The caller protects the returned reference
   for the interval from creation through its last read. -/
abbrev Store := Nat → Option Nat

structure Loan where
  address : Nat
  value : Nat
  origin : Life

def borrow (σ : Store) (address : Nat) (origin : Life) : Option Loan := do
  let value ← σ address
  return ⟨address, value, origin⟩

structure Change where
  address : Nat
  write : Option Nat

def perform (σ : Store) (x : Change) : Store :=
  fun i => if x.address = i then x.write else σ i

def run (σ : Store) (xs : List Change) : Store := xs.foldl perform σ

def permitted (w : World) (r : Life) (address : Nat) (start : Nat) : List Change → Prop
  | [] => True
  | x :: xs => (live w start r → x.address ≠ address) ∧ permitted w r address (start+1) xs

theorem unchanged {w : World} {r : Life} {address start : Nat} {xs : List Change}
    (σ : Store) (legal : permitted w r address start xs)
    (held : ∀ t, start ≤ t → t ≤ start + xs.length → live w t r) :
    run σ xs address = σ address := by
  induction xs generalizing σ start with
  | nil => rfl
  | cons x xs ih =>
    obtain ⟨other,tail⟩ := legal
    change run (perform σ x) xs address = _
    rw [ih (perform σ x) tail]
    · simp [perform, other (held start (Nat.le_refl _) (Nat.le_add_right _ _))]
    · intro t fromHere toEnd
      apply held t
      · omega
      · simp only [List.length_cons]
        omega

-- The method body is the field borrow itself. Its source must meet
-- the contract, and a live field of this record must still exist.
theorem borrow_then_read {w : World} {c : Call} {address start : Nat} {xs : List Change}
    {σ : Store} (model : Models w c.bounds) (ok : check c = true)
    (field : live w start c.source.step → ∃ n, σ address = some n)
    (legal : permitted w c.request.step address start xs)
    (held : ∀ t, start ≤ t → t ≤ start + xs.length → live w t c.request.step) :
    ∃ l, borrow σ address c.source.step = some l ∧
      l.address = address ∧ l.origin = c.source.step ∧
      live w (start + xs.length) l.origin ∧ run σ xs l.address = some l.value := by
  have useAt := (safe model ok).1
  obtain ⟨n,present⟩ := field (useAt start (held start (Nat.le_refl _) (Nat.le_add_right _ _)))
  refine ⟨⟨address, n, c.source.step⟩, by simp [borrow,present], rfl, rfl, ?_, ?_⟩
  · exact useAt _ (held _ (Nat.le_add_right _ _) (Nat.le_refl _))
  · exact (unchanged σ legal held).trans present

theorem no_early_write {w : World} {r : Life} {address start : Nat} {xs : List Change}
    {value : Option Nat} (held : live w start r) :
    ¬ permitted w r address start (⟨address,value⟩ :: xs) :=
  fun legal => legal.1 held rfl

theorem after_last_read {w : World} {r : Life} {address start : Nat}
    (ended : ¬ live w start r) (value : Option Nat) :
    permitted w r address start [⟨address,value⟩] :=
  ⟨fun h => False.elim (ended h), trivial⟩

end EquationUse
