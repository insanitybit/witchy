import Formation

/- Transparent signature parts. References, their permissions and lifetimes
   are still constructor applications. A name denotes a declaration in the
   defining environment. Each alias body is checked under its own binders
   and premises, before substituting the caller's actual arguments. -/
namespace Transparent
open Scope Formation

inductive Part where
  | direct (t : Term)
  | named (id : Nat) (args : List Term)

structure Definition where
  inputs : List Kind
  requires : List Term
  body : Part

abbrev Env := Nat → Option Definition

def Definition.scope (d : Definition) : Context := fun i => d.inputs[i]?
def Definition.output (d : Definition) (t : Term) : Decl := ⟨d.inputs, t, d.requires⟩

inductive Resolves (s : Context) (e : Env) :
    Context → List Term → Part → Term → Prop where
  | direct {g fs t} : Has s g t .ty → Resolves s e g fs (.direct t) t
  | named {g fs id args d t} :
      e id = some d →
      Resolves s e d.scope d.requires d.body t →
      Admitted s g fs (d.output t) args →
      Resolves s e g fs (.named id args) (subst (applyArgs args) t)

def normalize (s : Context) (e : Env) : Nat → Context → List Term → Part → Option Term
  | 0, _, _, _ => none
  | _+1, g, _, .direct t => if infer s g t = some .ty then some t else none
  | n+1, g, fs, .named id args => do
      let d ← e id
      let t ← normalize s e n d.scope d.requires d.body
      form s g fs (d.output t) args

variable {s g : Context} {e : Env} {fs : List Term} {p q : Part}
  {x y : Term} {n : Nat}

theorem sound (h : normalize s e n g fs p = some x) : Resolves s e g fs p x := by
  induction n generalizing g fs p x with
  | zero => simp [normalize] at h
  | succ n ih =>
    cases p with
    | direct t =>
      simp only [normalize] at h
      split at h
      · cases h
        exact .direct (Scope.sound (by assumption))
      · contradiction
    | named id args =>
      cases hd : e id with
      | none => simp [normalize, hd] at h
      | some d =>
        cases ht : normalize s e n d.scope d.requires d.body with
        | none => simp [normalize, hd, ht] at h
        | some t =>
          have hf : form s g fs (d.output t) args = some x := by
            simpa [normalize, hd, ht] using h
          obtain ⟨premises, rfl⟩ := form_iff.mp hf
          exact .named hd (ih ht) premises

theorem complete (h : Resolves s e g fs p x) :
    ∃ k, ∀ m ≥ k, normalize s e m g fs p = some x := by
  induction h with
  | direct ok =>
    refine ⟨1, ?_⟩
    rintro (_ | m) hm
    · contradiction
    · simp [normalize, Scope.complete ok]
  | @named g fs id args d t hd _ ok ih =>
    obtain ⟨k, hk⟩ := ih
    refine ⟨k+1, ?_⟩
    rintro (_ | m) hm
    · contradiction
    · have h := hk m (Nat.le_of_succ_le_succ hm)
      simpa [normalize, hd, h] using
        (form_iff.mpr ⟨ok, rfl⟩ : form s g fs (d.output t) args = some (subst (applyArgs args) t))

theorem deterministic (a : Resolves s e g fs p x) (b : Resolves s e g fs p y) : x = y := by
  obtain ⟨m, hm⟩ := complete a
  obtain ⟨k, hk⟩ := complete b
  exact Option.some.inj ((hm (max m k) (Nat.le_max_left _ _)).symm.trans
    (hk (max m k) (Nat.le_max_right _ _)))

theorem typed (h : Resolves s e g fs p x) : Has s g x .ty := by
  cases h with
  | direct ok => exact ok
  | named _ _ ok => exact result_typed (form_iff.mpr ⟨ok, rfl⟩)

def agrees (s : Context) (e : Env) (n : Nat) (g : Context) (fs : List Term)
    (p q : Part) : Bool :=
  match normalize s e n g fs p, normalize s e n g fs q with
  | some a, some b => decide (a = b)
  | _, _ => false

def EqualAt (s : Context) (e : Env) (g : Context) (fs : List Term) (p q : Part) : Prop :=
  ∃ t, Resolves s e g fs p t ∧ Resolves s e g fs q t

theorem agrees_sound (h : agrees s e n g fs p q = true) : EqualAt s e g fs p q := by
  unfold agrees at h
  split at h
  · rename_i a b ha hb
    obtain rfl := of_decide_eq_true h
    exact ⟨_, sound ha, sound hb⟩
  · contradiction

theorem agrees_complete (h : EqualAt s e g fs p q) :
    ∃ k, ∀ m ≥ k, agrees s e m g fs p q = true := by
  obtain ⟨t, ha, hb⟩ := h
  obtain ⟨i, ai⟩ := complete ha
  obtain ⟨j, bj⟩ := complete hb
  refine ⟨max i j, fun m hm => ?_⟩
  simp [agrees, ai m (Nat.le_trans (Nat.le_max_left _ _) hm),
    bj m (Nat.le_trans (Nat.le_max_right _ _) hm)]

theorem preserved {d : Context} {u : Nat → Term}
    (h : agrees s e n g fs p q = true)
    (a : Resolves s e g fs p x) (b : Resolves s e g fs q y)
    (valid : ∀ i k, g i = some k → Has s d (u i) k) :
    Has s d (subst u x) .ty ∧ Has s d (subst u y) .ty ∧ subst u x = subst u y := by
  obtain ⟨t, l, r⟩ := agrees_sound h
  exact ⟨substitution (typed a) valid, substitution (typed b) valid,
    congrArg (subst u) ((deterministic a l).trans (deterministic r b))⟩

theorem borrow_parts {k l step origin elem other : Term}
    (h : agrees s e n g fs p q = true)
    (a : Resolves s e g fs p (.app (.app k step) elem))
    (b : Resolves s e g fs q (.app (.app l origin) other)) :
    k = l ∧ step = origin ∧ elem = other := by
  obtain ⟨t, hl, hr⟩ := agrees_sound h
  have eq := (deterministic a hl).trans (deterministic hr b)
  simpa [and_assoc] using eq

/-- A self-dependency cannot get a justification by exhausting fuel. -/
theorem self_cycle {id : Nat} {d : Definition} {args body : List Term}
    (found : e id = some d) (cycle : d.body = .named id body) :
    normalize s e n g fs (.named id args) = none := by
  induction n generalizing g fs args with
  | zero => rfl
  | succ k ih => simp [normalize, found, cycle, ih]

def compareParts (s : Context) (e : Env) (n : Nat) (g : Context) (fs : List Term) :
    List Part → List Part → Bool
  | [], [] => true
  | l :: ls, r :: rs => agrees s e n g fs l r && compareParts s e n g fs ls rs
  | _, _ => false

inductive MatchParts (s : Context) (e : Env) (g : Context) (fs : List Term) :
    List Part → List Part → Prop where
  | nil : MatchParts s e g fs [] []
  | cons {l r ls rs} : EqualAt s e g fs l r → MatchParts s e g fs ls rs →
      MatchParts s e g fs (l :: ls) (r :: rs)

theorem compare_sound {ls rs : List Part} (h : compareParts s e n g fs ls rs = true) :
    MatchParts s e g fs ls rs := by
  induction ls generalizing rs with
  | nil => cases rs <;> first | exact .nil | contradiction
  | cons l ls ih =>
    cases rs with
    | nil => contradiction
    | cons r rs =>
      have ok := Bool.and_eq_true_iff.mp h
      exact .cons (agrees_sound ok.1) (ih ok.2)

theorem compare_complete {ls rs : List Part} (h : MatchParts s e g fs ls rs) :
    ∃ k, ∀ m ≥ k, compareParts s e m g fs ls rs = true := by
  induction h with
  | nil => exact ⟨0, fun _ _ => rfl⟩
  | cons good _ ih =>
    obtain ⟨i, ai⟩ := agrees_complete good
    obtain ⟨j, bj⟩ := ih
    refine ⟨max i j, fun m hm => ?_⟩
    simp only [compareParts, ai m (Nat.le_trans (Nat.le_max_left _ _) hm),
      bj m (Nat.le_trans (Nat.le_max_right _ _) hm), Bool.and_self]

end Transparent
