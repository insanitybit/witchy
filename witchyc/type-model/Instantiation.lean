import Premises
import Transparent

/- Substitution at a call site. Instantiating an enclosing function must
   not change a callee's local binders. In particular, substituting twice
   is simultaneous even under an arbitrary number of lifetime binders. -/
namespace Instantiation
open Scope

theorem rename_comp (r q : Nat → Nat) (t : Term) :
    rename r (rename q t) = rename (fun i => r (q i)) t := by
  induction t generalizing r q with
  | var | head => rfl
  | app f x hf hx => simp only [rename, hf r q, hx r q]
  | every p ih =>
    simp only [rename, ih (liftIndex r) (liftIndex q)]
    have eq : (fun i => liftIndex r (liftIndex q i)) = liftIndex (fun j => r (q j)) := by
      funext i
      cases i <;> rfl
    rw [eq]

theorem subst_rename (u : Nat → Term) (r : Nat → Nat) (t : Term) :
    subst u (rename r t) = subst (fun i => u (r i)) t := by
  induction t generalizing u r with
  | var | head => rfl
  | app f x hf hx => simp only [subst, rename, hf u r, hx u r]
  | every p ih =>
    simp only [subst, rename, ih (liftSub u) (liftIndex r)]
    have eq : (fun i => liftSub u (liftIndex r i)) = liftSub (fun j => u (r j)) := by
      funext i
      cases i <;> rfl
    rw [eq]

theorem rename_subst (r : Nat → Nat) (u : Nat → Term) (t : Term) :
    rename r (subst u t) = subst (fun i => rename r (u i)) t := by
  induction t generalizing r u with
  | var | head => rfl
  | app f x hf hx => simp only [subst, rename, hf r u, hx r u]
  | every p ih =>
    simp only [subst, rename, ih (liftIndex r) (liftSub u)]
    have eq : (fun i => rename (liftIndex r) (liftSub u i)) =
        liftSub (fun j => rename r (u j)) := by
      funext i
      cases i with
      | zero => rfl
      | succ j =>
        simp only [liftSub, rename_comp]
        rfl
    rw [eq]

theorem compose (v u : Nat → Term) (t : Term) :
    subst v (subst u t) = subst (fun i => subst v (u i)) t := by
  induction t generalizing v u with
  | var | head => rfl
  | app f x hf hx => simp only [subst, hf v u, hx v u]
  | every p ih =>
    simp only [subst, ih (liftSub v) (liftSub u)]
    have eq : (fun i => subst (liftSub v) (liftSub u i)) =
        liftSub (fun j => subst v (u j)) := by
      funext i
      cases i with
      | zero => rfl
      | succ j => simp only [liftSub, subst_rename, rename_subst]
    rw [eq]

variable {s g d : Context} {u v : Nat → Term} {t : Term} {k : Kind}

theorem congr (h : Has s g t k) (same : ∀ i a, g i = some a → u i = v i) :
    subst u t = subst v t := by
  induction h generalizing u v with
  | var src => exact same _ _ src
  | head => rfl
  | app _ _ hf hx => simp only [subst, hf same, hx same]
  | every _ ih =>
    apply congrArg Term.every
    apply ih
    intro i a here
    cases i with
    | zero => rfl
    | succ j => exact congrArg (rename Nat.succ) (same j a here)

theorem rename_as_subst (r : Nat → Nat) (p : Term) :
    rename r p = subst (fun i => .var (r i)) p := by
  induction p generalizing r with
  | var | head => rfl
  | app f x hf hx => simp only [rename, subst, hf, hx]
  | every p ih =>
    simp only [rename, subst, ih]
    have eq : (fun i => Term.var (liftIndex r i)) = liftSub (fun i => .var (r i)) := by
      funext i
      cases i <;> rfl
    rw [eq]

def Valid (s g d : Context) (u : Nat → Term) : Prop :=
  ∀ i a, g i = some a → Has s d (u i) a

theorem valid_comp {c : Context} (one : Valid s g d u) (two : Valid s d c v) :
    Valid s g c (fun i => subst v (u i)) :=
  fun i a here => substitution (one i a here) two

theorem valid_rename {r : Nat → Nat} (h : ∀ i a, g i = some a → d (r i) = some a) :
    Valid s g d (fun i => .var (r i)) := fun i a here => .var (h i a here)

theorem fresh {i : Nat} (h : Has s g t k) (ok : Valid s g d u) (vacant : d i = none) :
    ¬ Free i (subst u t) := by
  intro bad
  obtain ⟨_, src⟩ := free_kind (substitution h ok) bad
  simp [vacant] at src

open Formation

theorem slot {ks : List Kind} {xs : List Term} (h : Supplied s g ks xs)
    (v : Nat → Term) (i : Nat) (a : Kind) (src : ks[i]? = some a) :
    subst v (applyArgs xs i) = applyArgs (xs.map (subst v)) i := by
  induction ks generalizing xs i with
  | nil => simp at src
  | cons k ks ih =>
    cases xs with
    | nil => simp [Supplied] at h
    | cons x xs =>
      cases i with
      | zero => rfl
      | succ i =>
        change Has s g x k ∧ Supplied s g ks xs at h
        exact ih h.2 i (by simpa using src)

theorem instantiate {ks : List Kind} {xs : List Term} (h : Supplied s g ks xs)
    (body : Has s (fun i => ks[i]?) t k) (v : Nat → Term) :
    subst v (subst (applyArgs xs) t) = subst (applyArgs (xs.map (subst v))) t := by
  rw [compose]
  exact congr body (slot h v)

variable {fs gs : List Term} {decl : Decl} {xs : List Term}

theorem form_subst (h : form s g fs decl xs = some t) (ok : Valid s g d u)
    (keep : ∀ p ∈ fs, subst u p ∈ gs) :
    form s d gs decl (xs.map (subst u)) = some (subst u t) := by
  obtain ⟨⟨result, typed, supplied, given⟩, rfl⟩ := form_iff.mp h
  refine form_iff.mpr ⟨⟨result, typed, Premises.supplied_subst supplied ok, ?_⟩,
    (instantiate supplied result u).symm⟩
  intro p hp
  rw [← instantiate supplied (typed p hp) u]
  exact keep _ (given p hp)

open Transparent

def applyPart (u : Nat → Term) : Part → Part
  | .direct t => .direct (subst u t)
  | .named id args => .named id (args.map (subst u))

variable {env : Env} {fuel : Nat} {p q : Part}

theorem normalize_subst (h : normalize s env fuel g fs p = some t) (ok : Valid s g d u)
    (keep : ∀ f ∈ fs, subst u f ∈ gs) :
    normalize s env fuel d gs (applyPart u p) = some (subst u t) := by
  cases fuel with
  | zero => simp [normalize] at h
  | succ n =>
    cases p with
    | direct x =>
      simp only [normalize] at h
      split at h
      next check =>
        cases h
        simp [applyPart, normalize, Scope.complete (substitution (Scope.sound check) ok)]
      · contradiction
    | named id args =>
      cases hd : env id with
      | none => simp [normalize, hd] at h
      | some decl =>
        cases ht : normalize s env n decl.scope decl.requires decl.body with
        | none => simp [normalize, hd, ht] at h
        | some body =>
          have a : form s g fs (decl.output body) args = some t := by
            simpa [normalize, hd, ht] using h
          simpa [normalize, applyPart, hd, ht] using form_subst a ok keep

theorem agrees_subst (h : agrees s env fuel g fs p q = true) (ok : Valid s g d u)
    (keep : ∀ f ∈ fs, subst u f ∈ gs) :
    agrees s env fuel d gs (applyPart u p) (applyPart u q) = true := by
  unfold agrees at h
  split at h
  next a b ha hb =>
    obtain rfl := of_decide_eq_true h
    simp [agrees, normalize_subst ha ok keep, normalize_subst hb ok keep]
  · contradiction

namespace Example
open Term

-- An alias whose representation ignores its parameter still needs
-- the Display premise on a family under both lifetime binders.
def family : Env
  | 0 => some ⟨[.ty], [exampleTerm], .direct (.head 2)⟩
  | 1 => some ⟨[.ty], [exampleTerm], .named 0 [.var 0]⟩
  | _ => none

def generic : Part := .named 1 [.var 0]
def source : Context
  | 0 => some .ty
  | _ => none

def outerBorrow : Term :=
  every (every (app (head 1) (app (app (app (head 3)
    (app (app (head 0) (var 2)) (head 2))) (var 1)) (var 0))))

def captures : Term :=
  every (every (app (head 1) (app (app (app (head 3)
    (app (app (head 0) (var 0)) (head 2))) (var 1)) (var 0))))

#guard agrees sig family 3 source [exampleTerm] generic (.direct (.head 2))
#guard agrees sig family 3 (under empty) [outerBorrow]
  (applyPart (fun _ => borrowed) generic) (.direct (.head 2))
#guard !agrees sig family 3 (under empty) [captures]
  (applyPart (fun _ => borrowed) generic) (.direct (.head 2))
#guard !agrees sig family 3 empty [outerBorrow]
  (applyPart (fun _ => borrowed) generic) (.direct (.head 2))

end Example

end Instantiation
