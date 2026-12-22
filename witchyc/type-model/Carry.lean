import Premises

/- Normalized equations for multiple receivers, with explicit evidence of
   each alias application in a qualified projection. A result can have a
   different receiver shape from the one that supplied the equation.
   Roots are interface facts or the already selected implementation's
   equations. Selecting implementations and parsing source are separate. -/
namespace Carry
open Scope Premises

structure Book where
  signature : Context
  slots : Context
  traits : Premises.Env
  aliases : Nat → Option Formation.Decl
  clauses : List Term
  outputs : Nat → Nat → List Bound

def frame (b : Book) (x : Term) : Frame :=
  ⟨b.signature, b.slots, x, b.traits⟩

structure Use where
  term : Term
  via : Option (Nat × List Term) := none
  deriving DecidableEq, Repr

def Written (b : Book) (u : Use) : Prop :=
  match u.via with
  | none => True
  | some (i, xs) => ∃ d, b.aliases i = some d ∧
      Formation.Admitted b.signature b.slots b.clauses d xs ∧
      subst (Formation.applyArgs xs) d.result = u.term

def written (b : Book) (u : Use) : Bool :=
  match u.via with
  | none => true
  | some (i, xs) =>
    match b.aliases i with
    | none => false
    | some d => decide (Formation.form b.signature b.slots b.clauses d xs = some u.term)

theorem written_iff (b : Book) (u : Use) : written b u = true ↔ Written b u := by
  cases u with
  | mk t via =>
    cases via with
    | none => simp [written, Written]
    | some pair =>
      obtain ⟨i, xs⟩ := pair
      cases h : b.aliases i <;> simp [written, Written, h, Formation.form_iff]

variable {b : Book} {u : Use} {i : Nat} {xs : List Term} {d : Formation.Decl}

theorem alias_premise (ok : Written b u) (use : u.via = some (i, xs))
    (decl : b.aliases i = some d) {p : Term} (part : p ∈ d.premises) :
    subst (Formation.applyArgs xs) p ∈ b.clauses := by
  simp only [Written, use, decl, Option.some.injEq] at ok
  obtain ⟨_, rfl, h, _⟩ := ok
  exact h.2.2.2 _ part

structure Fact where
  receiver : Term
  bound : Bound
  deriving DecidableEq, Repr

def roots (fs : List Fact) (x : Term) : List Bound :=
  fs.filterMap fun p => if p.receiver = x then some p.bound else none

theorem roots_iff {fs : List Fact} {x : Term} {p : Bound} :
    p ∈ roots fs x ↔ Fact.mk x p ∈ fs := by
  simp only [roots, List.mem_filterMap]
  constructor
  · rintro ⟨⟨a,z⟩, ha, hv⟩
    split at hv
    next eq =>
      change a = x at eq
      cases eq
      cases hv
      exact ha
    · contradiction
  · exact fun h => ⟨⟨x,p⟩, h, by simp⟩

structure Step where
  subject : Use
  traitId : Nat
  inputs : List Use
  name : Nat
  result : Term
  deriving DecidableEq, Repr

def owner (s : Step) : Head := ⟨s.traitId, s.inputs.map Use.term⟩
def equation (s : Step) : Equation := ⟨owner s, ⟨s.name, s.result⟩⟩
def promises (b : Book) (s : Step) : List Bound := b.outputs s.traitId s.name

-- In the promise's declaration, slot zero is the output, slot one is
-- the original receiver and the remaining slots are the trait inputs.
def contract (b : Book) (s : Step) (d : Decl) : Decl :=
  ⟨.ty :: d.inputs, [], promises b s⟩

def expose (b : Book) (s : Step) : List Fact :=
  (promises b s).map fun p =>
    ⟨s.result, applyBound (s.result :: s.subject.term :: (owner s).inputs) p⟩

def Declared (b : Book) (s : Step) : Prop :=
  ∃ d, b.traits s.traitId = some d ∧ s.name ∈ d.outputs ∧
    Formation.Supplied b.signature b.slots d.inputs (owner s).inputs ∧
    ValidParents (frame b s.result) (contract b s d)

def declared (b : Book) (s : Step) : Bool :=
  match b.traits s.traitId with
  | none => false
  | some d => decide (s.name ∈ d.outputs) &&
      Formation.checkArgs b.signature b.slots d.inputs (owner s).inputs &&
      checkParents (frame b s.result) (contract b s d)

theorem declared_iff (b : Book) (s : Step) : declared b s = true ↔ Declared b s := by
  cases h : b.traits s.traitId <;>
    simp [declared, Declared, h, Formation.args_iff, checkParents_iff, and_assoc]

def Proven (b : Book) (fs : List Fact) (s : Step) : Prop :=
  (∀ u ∈ s.subject :: s.inputs, Written b u) ∧ Declared b s ∧
  ∃ es, Solution (frame b s.subject.term) (roots fs s.subject.term) es ∧ equation s ∈ es

def verify (b : Book) (fs : List Fact) (n : Nat) (s : Step) : Bool :=
  (s.subject :: s.inputs).all (written b) && declared b s &&
    match solve (frame b s.subject.term) (roots fs s.subject.term) n with
    | none => false
    | some es => decide (equation s ∈ es)

variable {fs : List Fact} {s : Step} {n : Nat}

theorem verified (ok : verify b fs n s = true) : Proven b fs s := by
  simp only [verify, Bool.and_eq_true, List.all_eq_true, written_iff, declared_iff] at ok
  obtain ⟨⟨formed, decl⟩, selected⟩ := ok
  split at selected
  · contradiction
  next es h => exact ⟨formed, decl, es, solve_sound h, of_decide_eq_true selected⟩

theorem evidence (ok : Proven b fs s) :
    ∃ q, Requests (frame b s.subject.term) (roots fs s.subject.term) q ∧
      Identifies (frame b s.subject.term) q (equation s) := by
  obtain ⟨_, _, es, sol, mem⟩ := ok
  exact sol.2.2.2.1 _ mem

theorem well_typed (ok : Proven b fs s) : Has b.signature b.slots s.result .ty := by
  obtain ⟨q, ⟨required, item⟩, _, eq⟩ := evidence ok
  obtain ⟨_,_,_,sol,_⟩ := ok
  obtain ⟨_,_,_,_,typed⟩ := sol.2.1 _ required
  rw [← eq] at item
  exact typed _ item

theorem carried (ok : Proven b fs s) {p : Fact} (mem : p ∈ expose b s) :
    p.receiver = s.result ∧ Formed (frame b s.result) p.bound := by
  have typed := well_typed ok
  obtain ⟨_, ⟨d, _, _, args, parents⟩, _, sol, _⟩ := ok
  obtain ⟨source, part, rfl⟩ := List.mem_map.mp mem
  have given : Formation.Supplied b.signature b.slots (.ty :: d.inputs)
      (s.subject.term :: (owner s).inputs) := And.intro sol.1 args
  exact ⟨rfl, instantiate_parent (parents source part) typed given⟩

theorem unique_result {other : List Fact} {t : Step}
    (same : ∀ f, f ∈ fs ↔ f ∈ other) (receiver : s.subject.term = t.subject.term)
    (head : owner s = owner t) (name : s.name = t.name)
    (one : Proven b fs s) (two : Proven b other t) : s.result = t.result := by
  obtain ⟨_,_,_,first,a⟩ := one
  obtain ⟨_,_,_,second,c⟩ := two
  rw [← receiver] at second
  have sub := solution_subset (fun p => roots_iff.trans ((same _).symm.trans roots_iff.symm)) second first
  exact first.2.2.2.2 _ a _ (sub _ c) head name

-- These are obligations on an interpretation of trait contracts. They
-- are explicit hypotheses of transfer, never axioms about Rust bodies.
def RespectsParents (b : Book) (holds : Fact → Prop) : Prop :=
  ∀ x q p, holds ⟨x,q⟩ → p ∈ parents (frame b x) q → holds ⟨x,p⟩

def RespectsOutputs (b : Book) (holds : Fact → Prop) : Prop :=
  ∀ x (r : Request) h, holds ⟨x, r.origin⟩ → r.entry ∈ r.origin.bindings →
    Owner (frame b x) r.origin r.entry.name h →
    ∀ p ∈ b.outputs h.id r.entry.name, holds ⟨r.entry.value,
      applyBound (r.entry.value :: x :: h.inputs) p⟩

variable {holds : Fact → Prop} {x y : Term}

theorem inherited (extendsTruth : RespectsParents b holds) (given : ∀ f ∈ fs, holds f)
    {p : Bound} (required : Required (frame b x) (roots fs x) p) : holds ⟨x,p⟩ := by
  induction required with
  | written h => exact given _ (roots_iff.mp h)
  | inheritFrom _ edge prev => exact extendsTruth x _ _ prev edge

theorem transfer (parentsHold : RespectsParents b holds) (outputsHold : RespectsOutputs b holds)
    (given : ∀ f ∈ fs, holds f) (ok : Proven b fs s) :
    ∀ f ∈ expose b s, holds f := by
  obtain ⟨q, ⟨required, mem⟩, chosen, eq⟩ := evidence ok
  have truth := inherited parentsHold given required
  have h := outputsHold _ q _ truth mem chosen
  rw [← eq] at h
  intro f part
  obtain ⟨p, hp, rfl⟩ := List.mem_map.mp part
  exact h _ hp

-- The check after adding the guarantees is needed even at the end
-- of a path. A closed equation can contradict a carried guarantee
-- without the program ever asking for the contradictory item.
inductive Path (b : Book) : List Fact → Term → List Step → Term → List Fact → Prop where
  | done {gs z} : Path b gs z [] z gs
  | project {gs t rest z hs} (proved : Proven b gs t)
      (compatible : ∃ es, Solution (frame b t.result)
        (roots (expose b t ++ gs) t.result) es)
      (tail : Path b (expose b t ++ gs) t.result rest z hs) :
      Path b gs t.subject.term (t :: rest) z hs

def follow (b : Book) (n : Nat) (gs : List Fact) (z : Term) :
    List Step → Option (Term × List Fact)
  | [] => some (z, gs)
  | t :: rest =>
      if z = t.subject.term ∧ verify b gs n t = true then
        let next := expose b t ++ gs
        match solve (frame b t.result) (roots next t.result) n with
        | none => none
        | some _ => follow b n next t.result rest
      else none

variable {steps : List Step} {gs : List Fact}

theorem sound (checked : follow b n fs x steps = some (y, gs)) :
    Path b fs x steps y gs := by
  induction steps generalizing fs x with
  | nil =>
    simp [follow] at checked
    obtain ⟨rfl, rfl⟩ := checked
    exact .done
  | cons t rest ih =>
    simp only [follow] at checked
    split at checked
    next allow =>
      obtain ⟨rfl, ok⟩ := allow
      split at checked
      · contradiction
      next es result => exact .project (verified ok) ⟨es, solve_sound result⟩ (ih checked)
    · contradiction

theorem path_typed (given : Has b.signature b.slots x .ty) (path : Path b fs x steps y gs) :
    Has b.signature b.slots y .ty := by
  induction path with
  | done => exact given
  | project h _ _ ih => exact ih (well_typed h)

theorem path_transfer (parentsHold : RespectsParents b holds) (outputsHold : RespectsOutputs b holds)
    (given : ∀ f ∈ fs, holds f) (path : Path b fs x steps y gs) : ∀ f ∈ gs, holds f := by
  induction path with
  | done => exact given
  | project h _ _ ih =>
    apply ih
    intro f part
    exact (List.mem_append.mp part).elim (transfer parentsHold outputsHold given h f) (given f)

theorem no_escape (given : Has b.signature b.slots x .ty) (absent : b.slots i = none)
    (checked : follow b n fs x steps = some (y, gs)) : ¬ Free i y := by
  intro free
  have typed := complete (path_typed given (sound checked))
  rw [Scope.no_escape absent free] at typed
  contradiction

theorem erasure_cannot_hide (appearance : u ∈ s.subject :: s.inputs)
    (use : u.via = some (i,xs)) (decl : b.aliases i = some d)
    {p : Term} (part : p ∈ d.premises)
    (missing : subst (Formation.applyArgs xs) p ∉ b.clauses) :
    verify b fs n s = false := by
  cases h : verify b fs n s with
  | false => rfl
  | true => exact False.elim (missing (alias_premise ((verified h).1 u appearance) use decl part))

def selector (s : Step) : Head × Nat := (owner s, s.name)

theorem same_guarantees {t : Step} (receiver : s.subject.term = t.subject.term)
    (label : selector s = selector t) (value : s.result = t.result) :
    expose b s = expose b t := by
  have head : owner s = owner t := congrArg Prod.fst label
  have name : s.name = t.name := congrArg Prod.snd label
  have id : s.traitId = t.traitId := congrArg Head.id head
  simp only [expose, promises, id, name, value, receiver, head]

-- Aliases and clause order can differ. Two verified derivations for
-- the same selectors on the same receiver compute the same answer and
-- introduce exactly the same facts, including any attached bindings.
theorem path_unique {other hs : List Fact} {more : List Step} {x' z : Term}
    (one : Path b fs x steps y gs) (two : Path b other x' more z hs)
    (receiver : x = x') (labels : steps.map selector = more.map selector)
    (same : ∀ f, f ∈ fs ↔ f ∈ other) :
    y = z ∧ ∀ f, f ∈ gs ↔ f ∈ hs := by
  induction one generalizing other x' more z hs with
  | done =>
    cases two with
    | done => exact ⟨receiver, same⟩
    | project => simp at labels
  | project h _ _ ih =>
    cases two with
    | done => simp at labels
    | project j _ tail =>
      simp only [List.map_cons, List.cons.injEq] at labels
      have eq := unique_result same receiver (congrArg Prod.fst labels.1)
        (congrArg Prod.snd labels.1) h j
      apply ih tail eq labels.2
      intro f
      rw [same_guarantees receiver labels.1 eq, List.mem_append, List.mem_append, same f]

theorem roots_same {other : List Fact} (same : ∀ f, f ∈ fs ↔ f ∈ other) :
    ∀ p, p ∈ roots fs x ↔ p ∈ roots other x :=
  fun _ => roots_iff.trans ((same _).trans roots_iff.symm)

theorem replay {other : List Fact} (same : ∀ f, f ∈ fs ↔ f ∈ other)
    (ok : verify b fs n s = true) : verify b other n s = true := by
  simp only [verify, Bool.and_eq_true] at *
  obtain ⟨checks, passes⟩ := ok
  refine ⟨checks, ?_⟩
  split at passes
  · contradiction
  next es old =>
    have eq := roots_same (x := s.subject.term) same
    obtain ⟨ys, new⟩ := reorder eq old
    simp only [new, decide_eq_true_eq]
    exact (solution_independent eq old new _).mp (of_decide_eq_true passes)

theorem path_replay {other : List Fact} (same : ∀ f, f ∈ fs ↔ f ∈ other)
    (ok : follow b n fs x steps = some (y, gs)) :
    ∃ hs, follow b n other x steps = some (y, hs) ∧ ∀ f, f ∈ gs ↔ f ∈ hs := by
  induction steps generalizing fs other x with
  | nil =>
    simp [follow] at ok
    obtain ⟨rfl, rfl⟩ := ok
    exact ⟨other, rfl, same⟩
  | cons t rest ih =>
    simp only [follow] at ok
    split at ok
    next good =>
      split at ok
      · contradiction
      next es solved =>
        have more : ∀ f, f ∈ expose b t ++ fs ↔ f ∈ expose b t ++ other := by
          intro f
          rw [List.mem_append, List.mem_append, same f]
        obtain ⟨ys, compatible⟩ := reorder (roots_same more) solved
        obtain ⟨hs, kept, result⟩ := ih more ok
        exact ⟨hs, by simp only [follow, good.1, replay same good.2, and_self, ↓reduceIte, compatible]; exact kept, result⟩
    · contradiction

theorem refusal_independent {other : List Fact} (same : ∀ f, f ∈ fs ↔ f ∈ other) :
    follow b n fs x steps = none ↔ follow b n other x steps = none := by
  constructor
  · intro h
    cases eq : follow b n other x steps with
    | none => rfl
    | some pair =>
      obtain ⟨z, hs⟩ := pair
      obtain ⟨_, bad, _⟩ := path_replay (fun f => (same f).symm) eq
      simp [h] at bad
  · intro h
    cases eq : follow b n fs x steps with
    | none => rfl
    | some pair =>
      obtain ⟨z, hs⟩ := pair
      obtain ⟨_, bad, _⟩ := path_replay same eq
      simp [h] at bad

end Carry
