import Instantiation
import Lending

/- A selected associated family already includes its declaring trait,
   receiver and trait inputs. Only the step varies under the binder.
   All other arguments and the requested predicate are in the caller's
   scope. A completed output slot is justified by an exact application. -/
namespace Ranked
open Scope Formation

structure Key where
  family : Term
  fixed : List Term
  predicate : Term
  deriving DecidableEq, Repr

def parameters : List Kind → Kind
  | [] => .ty
  | k :: ks => .arrow k (parameters ks)

def allowed : Kind → Bool
  | .ty | .size | .flag => true
  | _ => false

def Well (s g : Context) (ks : List Kind) (p : Key) : Prop :=
  (∀ k ∈ ks, allowed k = true) ∧
  Has s g p.family (.arrow .life (parameters ks)) ∧
  Supplied s g ks p.fixed ∧ Has s g p.predicate (.arrow .ty .premise)

def check (s g : Context) (ks : List Kind) (p : Key) : Bool :=
  ks.all allowed &&
  decide (infer s g p.family = some (.arrow .life (parameters ks))) &&
  checkArgs s g ks p.fixed &&
  decide (infer s g p.predicate = some (.arrow .ty .premise))

theorem check_iff (s g : Context) (ks : List Kind) (p : Key) :
    check s g ks p = true ↔ Well s g ks p := by
  simp only [check, Well, Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq,
    typed_iff, args_iff, and_assoc]

def emit (p : Key) (step : Term) : Term :=
  .app p.predicate (p.fixed.foldl Term.app (.app p.family step))

def inside (p : Key) : Key :=
  ⟨rename Nat.succ p.family, p.fixed.map (rename Nat.succ), rename Nat.succ p.predicate⟩

def lower (p : Key) : Term := .every (emit (inside p) (.var 0))

def replace (u : Nat → Term) (p : Key) : Key :=
  ⟨subst u p.family, p.fixed.map (subst u), subst u p.predicate⟩

variable {s g d : Context} {ks : List Kind} {p : Key} {step : Term}
  {u : Nat → Term} {xs : List Term}

theorem apply_typed {f : Term} (head : Has s g f (parameters ks))
    (args : Supplied s g ks xs) : Has s g (xs.foldl Term.app f) .ty := by
  induction ks generalizing xs f with
  | nil =>
    cases xs with
    | nil => exact head
    | cons => contradiction
  | cons k ks ih =>
    cases xs with
    | nil => contradiction
    | cons x xs =>
      change Has s g x k ∧ Supplied s g ks xs at args
      exact ih (f := .app f x) (xs := xs) (.app head args.1) args.2

theorem emit_typed (ok : Well s g ks p) (life : Has s g step .life) :
    Has s g (emit p step) .premise :=
  .app ok.2.2.2 (apply_typed (.app ok.2.1 life) ok.2.2.1)

theorem args_subst (ok : Supplied s g ks xs) (v : Instantiation.Valid s g d u) :
    Supplied s d ks (xs.map (subst u)) := by
  induction ks generalizing xs with
  | nil => cases xs <;> simp_all [Supplied]
  | cons k ks ih =>
    cases xs with
    | nil => contradiction
    | cons x xs =>
      change Has s g x k ∧ Supplied s g ks xs at ok
      exact And.intro (substitution ok.1 v) (ih ok.2)

theorem replace_typed (ok : Well s g ks p) (v : Instantiation.Valid s g d u) :
    Well s d ks (replace u p) :=
  ⟨ok.1, substitution ok.2.1 v, args_subst ok.2.2.1 v, substitution ok.2.2.2 v⟩

theorem inside_typed (ok : Well s g ks p) : Well s (under g) ks (inside p) := by
  have lift : Instantiation.Valid s g (under g) (fun i => .var (Nat.succ i)) :=
    Instantiation.valid_rename (fun _ _ h => h)
  have eq : rename Nat.succ = subst (fun i => .var (Nat.succ i)) :=
    funext (Instantiation.rename_as_subst _)
  unfold inside
  rw [eq]
  exact replace_typed ok lift

theorem lower_typed (ok : Well s g ks p) : Has s g (lower p) .premise :=
  .every (emit_typed (inside_typed ok) (.var rfl))

theorem apply_subst (u : Nat → Term) (xs : List Term) (f : Term) :
    subst u (xs.foldl Term.app f) =
      (xs.map (subst u)).foldl Term.app (subst u f) := by
  induction xs generalizing f with
  | nil => rfl
  | cons x xs ih => exact ih (.app f x)

theorem emit_subst (u : Nat → Term) (p : Key) (t : Term) :
    subst u (emit p t) = emit (replace u p) (subst u t) := by
  simp only [emit, replace, subst, apply_subst]

theorem under_subst (u : Nat → Term) (p : Key) :
    replace (liftSub u) (inside p) = inside (replace u p) := by
  have commute : (subst (liftSub u)) ∘ (rename Nat.succ) = (rename Nat.succ) ∘ (subst u) := by
    funext t
    simp only [Function.comp_apply, Instantiation.subst_rename, Instantiation.rename_subst]
    rfl
  simp only [replace, inside, List.map_map, commute, Instantiation.subst_rename,
    Instantiation.rename_subst]
  rfl

theorem lower_subst (u : Nat → Term) (p : Key) :
    subst u (lower p) = lower (replace u p) := by
  simp only [lower, subst, emit_subst, under_subst, liftSub]

def supply (t : Term) (u : Nat → Term) : Nat → Term
  | 0 => t
  | i+1 => u i

theorem exact_scope (p : Key) (t : Term) (u : Nat → Term) :
    replace (supply t u) (inside p) = replace u p := by
  have untouched : subst (supply t u) ∘ rename Nat.succ = subst u := by
    funext x
    simp only [Function.comp_apply, Instantiation.subst_rename]
    rfl
  simp only [replace, inside, List.map_map, untouched, Instantiation.subst_rename]
  rfl

theorem open_step (p : Key) (t : Term) (u : Nat → Term) :
    subst (supply t u) (emit (inside p) (.var 0)) = emit (replace u p) t := by
  rw [emit_subst, exact_scope]
  rfl

theorem open_typed (ok : Well s g ks p) (v : Instantiation.Valid s g d u)
    (life : Has s d step .life) :
    Has s d (subst (supply step u) (emit (inside p) (.var 0))) .premise := by
  rw [open_step]
  exact emit_typed (replace_typed ok v) life

theorem no_escape {i : Nat} (ok : Well s g ks p) (v : Instantiation.Valid s g d u)
    (absent : d i = none) : ¬ Free i (lower (replace u p)) := by
  rw [← lower_subst]
  exact Instantiation.fresh (lower_typed ok) v absent

abbrev Slot := Term × List Term

def slot (p : Key) : Slot := (p.family, p.fixed)

def slots (p q : Key) : List Slot :=
  if slot p = slot q then [slot p] else [slot p, slot q]

theorem member_iff {k : Slot} (p q : Key) :
    k ∈ slots p q ↔ k = slot p ∨ k = slot q := by
  unfold slots
  split <;> simp_all

theorem slots_unique (p q : Key) : (slots p q).Nodup := by
  unfold slots
  split <;> simp_all

theorem one_slot_iff (p q : Key) :
    (slots p q).length = 1 ↔ p.family = q.family ∧ p.fixed = q.fixed := by
  simp only [slots, slot, Prod.mk.injEq]
  split <;> simp_all

theorem slots_commute (p q : Key) : (slots p q).Perm (slots q p) := by
  by_cases e : slot p = slot q
  · simp [slots, e]
  · simp only [slots, ite_eq_right e, ite_eq_right (Ne.symm e)]
    exact List.Perm.swap _ _ _

structure Fact where
  key : Key
  domain : Lending.Head

def supports (facts : List Fact) (p : Key) : Bool :=
  facts.any fun fact => decide (fact.key = p) && Lending.check fact.domain

def Witness (facts : List Fact) (p : Key) (live : Nat) : Prop :=
  ∃ fact ∈ facts, fact.key = p ∧
    ∀ l, Lending.valid live l → Lending.covers fact.domain l

theorem supports_iff (facts : List Fact) (p : Key) (live : Nat) :
    supports facts p = true ↔ Witness facts p live := by
  simp only [supports, Witness, List.any_eq_true, Bool.and_eq_true, decide_eq_true_eq,
    Lending.check_iff live]

theorem singleton_iff (f : Fact) (p : Key) :
    supports [f] p = true ↔ f.key = p ∧ f.domain = .every := by
  simp [supports, Lending.check]

theorem wrong_family {f : Fact} (bad : f.key.family ≠ p.family) :
    supports [f] p = false := by
  apply Bool.eq_false_iff.mpr
  intro h
  exact bad (congrArg Key.family ((singleton_iff f p).mp h).1)

theorem wrong_inputs {f : Fact} (bad : f.key.fixed ≠ p.fixed) :
    supports [f] p = false := by
  apply Bool.eq_false_iff.mpr
  intro h
  exact bad (congrArg Key.fixed ((singleton_iff f p).mp h).1)

theorem wrong_predicate {f : Fact} (bad : f.key.predicate ≠ p.predicate) :
    supports [f] p = false := by
  apply Bool.eq_false_iff.mpr
  intro h
  exact bad (congrArg Key.predicate ((singleton_iff f p).mp h).1)

theorem static_only (q : Key) : supports [⟨q, .staticOnly⟩] p = false := by
  simp [supports, Lending.check]

def accepts (s g : Context) (ks : List Kind) (facts : List Fact) (p : Key) : Bool :=
  check s g ks p && supports facts p

theorem accepts_iff (s g : Context) (ks : List Kind) (facts : List Fact) (p : Key) (live : Nat) :
    accepts s g ks facts p = true ↔ Well s g ks p ∧ Witness facts p live := by
  simp only [accepts, Bool.and_eq_true, check_iff, supports_iff _ _ live]

-- The interpretation of a particular live step is supplied by the
-- surrounding semantics. Use that same term throughout the opening.
theorem specialize {facts : List Fact} {live : Nat} {l : Lending.Life}
    (encode : Lending.Life → Term) (verified : accepts s g ks facts p = true)
    (permitted : Lending.valid live l) (v : Instantiation.Valid s g d u)
    (life : Has s d (encode l) .life) :
    ∃ fact ∈ facts, Lending.covers fact.domain l ∧
      emit (replace u fact.key) (encode l) = subst (supply (encode l) u) (emit (inside p) (.var 0)) ∧
      Has s d (emit (replace u fact.key) (encode l)) .premise := by
  obtain ⟨well, f, mem, same, good⟩ := (accepts_iff s g ks facts p live).mp verified
  refine ⟨f, mem, good l permitted, ?_⟩
  rw [same, open_step]
  exact ⟨rfl, emit_typed (replace_typed well v) life⟩

end Ranked
