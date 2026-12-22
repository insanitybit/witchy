import Instantiation

/- Preserve inherited equations when a caller instantiates several
   distinct formal inputs with one type. Owners may merge. Their
   equations must agree at the call, even if both were well formed
   and consistent before instantiation. -/
namespace Inherited
open Scope Premises Instantiation

def frame (f : Frame) (d : Context) (u : Nat → Term) : Frame :=
  {f with slots := d, receiver := subst u f.receiver}

def head (u : Nat → Term) (x : Head) : Head :=
  ⟨x.id, x.inputs.map (subst u)⟩

def binding (u : Nat → Term) (x : Binding) : Binding :=
  ⟨x.name, subst u x.value⟩

def clause (u : Nat → Term) (b : Bound) : Bound :=
  ⟨head u b.head, b.bindings.map (binding u)⟩

def query (u : Nat → Term) (q : Request) : Request :=
  ⟨clause u q.origin, binding u q.entry⟩

def equation (u : Nat → Term) (e : Equation) : Equation :=
  ⟨head u e.owner, binding u e.entry⟩

structure ContextOK (f : Frame) (d : Context) (u : Nat → Term) : Prop where
  receiver : Has f.signature f.slots f.receiver .ty
  decls : ∀ i a, f.declarations i = some a → checkParents f a = true
  valid : Valid f.signature f.slots d u

variable {f : Frame} {d : Context} {u : Nat → Term} {b p : Bound}
  {roots : List Bound} {q : Request} {e : Equation} {es : List Equation}

theorem clause_formed (ok : ContextOK f d u) (h : Formed f b) :
    Formed (frame f d u) (clause u b) := by
  obtain ⟨a, ha, supplied, names, entries⟩ := h
  refine ⟨a, ha, supplied_subst supplied ok.valid, ?_, ?_⟩
  · simpa [clause, binding, List.map_map, Function.comp_def] using names
  · intro x member
    obtain ⟨y, hy, rfl⟩ := List.mem_map.mp member
    exact substitution (entries y hy) ok.valid

theorem argument_typed {s g : Context} {ks : List Kind} {xs : List Term} {t : Term}
    (given : Formation.Supplied s g ks xs) (member : t ∈ xs) : ∃ k, Has s g t k := by
  induction ks generalizing xs with
  | nil => cases xs <;> simp_all [Formation.Supplied]
  | cons k ks ih =>
    cases xs with
    | nil => simp at member
    | cons x xs =>
      change Has s g x k ∧ Formation.Supplied s g ks xs at given
      rcases List.mem_cons.mp member with rfl | rest
      · exact ⟨k, given.1⟩
      · exact ih given.2 rest

theorem edge_comp {a : Decl} {args : List Term}
    (supplied : Formation.Supplied f.signature f.slots (.ty :: a.inputs) args)
    (formed : Formed (template f a) p) (u : Nat → Term) :
    applyBound (args.map (subst u)) p = clause u (applyBound args p) := by
  obtain ⟨decl, _, inputs, _, typed⟩ := formed
  have inputs_eq : p.head.inputs.map (subst (Formation.applyArgs (args.map (subst u)))) =
      (p.head.inputs.map (subst (Formation.applyArgs args))).map (subst u) := by
    rw [List.map_map]
    apply List.map_congr_left
    intro t mem
    obtain ⟨k, has⟩ := argument_typed inputs mem
    exact (instantiate supplied has u).symm
  unfold clause head applyBound
  simp only [inputs_eq, Bound.mk.injEq, true_and]
  rw [List.map_map]
  apply List.map_congr_left
  intro x hx
  exact congrArg (Binding.mk x.name) (instantiate supplied (typed x hx) u).symm

theorem parents_map (ok : ContextOK f d u) (h : Formed f b) :
    parents (frame f d u) (clause u b) = (parents f b).map (clause u) := by
  obtain ⟨a, decl, given, _⟩ := h
  have supply : Formation.Supplied f.signature f.slots (.ty :: a.inputs)
      (f.receiver :: b.head.inputs) := And.intro ok.receiver given
  simp only [parents, frame, clause, head, decl, List.map_map]
  apply List.map_congr_left
  intro edge member
  exact edge_comp supply ((checkParents_iff f a).mp (ok.decls _ a decl) edge member) u

theorem required_iff (ok : ContextOK f d u) (base : ∀ b ∈ roots, Formed f b) :
    Required (frame f d u) (roots.map (clause u)) p ↔
      ∃ b, Required f roots b ∧ clause u b = p := by
  constructor
  · intro h
    induction h with
    | written given =>
      obtain ⟨b, hb, rfl⟩ := List.mem_map.mp given
      exact ⟨_, .written hb, rfl⟩
    | inheritFrom _ mem ih =>
      obtain ⟨b, source, rfl⟩ := ih
      rw [parents_map ok (required_formed ok.receiver ok.decls base source)] at mem
      obtain ⟨p, hp, rfl⟩ := List.mem_map.mp mem
      exact ⟨_, .inheritFrom source hp, rfl⟩
  · rintro ⟨b, h, rfl⟩
    induction h with
    | written member => exact .written (List.mem_map_of_mem member)
    | inheritFrom h mem ih =>
      apply Required.inheritFrom ih
      rw [parents_map ok (required_formed ok.receiver ok.decls base h)]
      exact List.mem_map_of_mem mem

theorem singleton_iff (ok : ContextOK f d u) (h : Formed f b) :
    Required (frame f d u) [clause u b] p ↔
      ∃ x, Required f [b] x ∧ clause u x = p :=
  required_iff (roots := [b]) ok (by simpa)

theorem candidate_iff {item : Nat} {y : Head}
    (ok : ContextOK f d u) (h : Formed f b) :
    Candidate (frame f d u) (clause u b) item y ↔
      ∃ x, Candidate f b item x ∧ head u x = y := by
  unfold Candidate
  have eq : declares (frame f d u) (clause u b).head item = declares f b.head item := rfl
  rw [eq]
  split
  · exact ⟨fun h => ⟨_, rfl, h.symm⟩, by rintro ⟨x, rfl, rfl⟩; rfl⟩
  · constructor
    · rintro ⟨p, given, rfl, declared⟩
      obtain ⟨x, hx, rfl⟩ := (singleton_iff ok h).mp given
      exact ⟨_, ⟨x, hx, rfl, declared⟩, rfl⟩
    · rintro ⟨y, ⟨x, given, rfl, declared⟩, rfl⟩
      exact ⟨_, (singleton_iff ok h).mpr ⟨x, given, rfl⟩, rfl, declared⟩

theorem owner_preserved {item : Nat} {x : Head} (ok : ContextOK f d u)
    (h : Formed f b) (unique : Owner f b item x) :
    Owner (frame f d u) (clause u b) item (head u x) := by
  refine ⟨(candidate_iff ok h).mpr ⟨x, unique.1, rfl⟩, ?_⟩
  intro other hy
  obtain ⟨y, source, rfl⟩ := (candidate_iff ok h).mp hy
  exact congrArg (head u) (unique.2 y source)

theorem request_iff (ok : ContextOK f d u) (base : ∀ b ∈ roots, Formed f b) :
    Requests (frame f d u) (roots.map (clause u)) q ↔
      ∃ x, Requests f roots x ∧ query u x = q := by
  constructor
  · rintro ⟨origin, entry⟩
    obtain ⟨b, source, eq⟩ := (required_iff ok base).mp origin
    rw [← eq] at entry
    obtain ⟨e, he, value⟩ := List.mem_map.mp entry
    exact ⟨⟨b, e⟩, ⟨source, he⟩, by simp only [query, eq, value]⟩
  · rintro ⟨x, ⟨origin, entry⟩, rfl⟩
    exact ⟨(required_iff ok base).mpr ⟨_, origin, rfl⟩, List.mem_map_of_mem entry⟩

theorem identifies (ok : ContextOK f d u) (h : Formed f q.origin) (chosen : Identifies f q e) :
    Identifies (frame f d u) (query u q) (equation u e) :=
  ⟨owner_preserved ok h chosen.1, congrArg (binding u) chosen.2⟩

theorem solution (ok : ContextOK f d u) (prior : Solution f roots es)
    (check : agree (es.map (equation u)) = true) :
    Solution (frame f d u) (roots.map (clause u)) (es.map (equation u)) := by
  have base : ∀ b ∈ roots, Formed f b := fun b hb => prior.2.1 b (.written hb)
  refine ⟨substitution ok.receiver ok.valid, ?_, ?_, ?_, agree_iff.mp check⟩
  · intro p here
    obtain ⟨x, source, rfl⟩ := (required_iff ok base).mp here
    exact clause_formed ok (prior.2.1 _ source)
  · intro q here
    obtain ⟨x, source, rfl⟩ := (request_iff ok base).mp here
    obtain ⟨e, mem, chosen⟩ := prior.2.2.1 x source
    exact ⟨_, List.mem_map_of_mem mem, identifies ok (prior.2.1 _ source.1) chosen⟩
  · intro e mem
    obtain ⟨x, source, rfl⟩ := List.mem_map.mp mem
    obtain ⟨r, hr, chosen⟩ := prior.2.2.2.1 x source
    exact ⟨_, (request_iff ok base).mpr ⟨_, hr, rfl⟩, identifies ok (prior.2.1 _ hr.1) chosen⟩

-- Any successful concrete rerun has precisely the inherited equations
-- of the original solution after substitution. They can occur in a
-- different order or with different multiplicities.
theorem requires_each {ys : List Equation} (ok : ContextOK f d u)
    (prior : Solution f roots es)
    (later : Solution (frame f d u) (roots.map (clause u)) ys) :
    ∀ e ∈ es.map (equation u), e ∈ ys := by
  have base : ∀ b ∈ roots, Formed f b := fun b hb => prior.2.1 b (.written hb)
  intro e mem
  obtain ⟨x, source, rfl⟩ := List.mem_map.mp mem
  obtain ⟨r, hr, chosen⟩ := prior.2.2.2.1 x source
  obtain ⟨z, hz, label⟩ := later.2.2.1 (query u r) ((request_iff ok base).mpr ⟨_, hr, rfl⟩)
  exact identifies_unique label (identifies ok (prior.2.1 _ hr.1) chosen) ▸ hz

theorem compatible_iff (ok : ContextOK f d u) (prior : Solution f roots es) :
    agree (es.map (equation u)) = true ↔
      ∃ ys, Solution (frame f d u) (roots.map (clause u)) ys := by
  constructor
  · exact fun h => ⟨_, solution ok prior h⟩
  · rintro ⟨ys, later⟩
    have keep := requires_each ok prior later
    exact agree_iff.mpr fun x hx y hy => later.2.2.2.2 x (keep _ hx) y (keep _ hy)

theorem commuting {ys : List Equation} {n m : Nat} (ok : ContextOK f d u)
    (before : solve f roots n = some es)
    (after : solve (frame f d u) (roots.map (clause u)) m = some ys) (e : Equation) :
    e ∈ ys ↔ e ∈ es.map (equation u) := by
  have prior := solve_sound before
  have later := solve_sound after
  have mapped := solution ok prior ((compatible_iff ok prior).mpr ⟨ys, later⟩)
  exact ⟨solution_subset (fun _ => Iff.rfl) later mapped e, requires_each ok prior later e⟩

theorem collapse {n : Nat} (ok : ContextOK f d u)
    (before : solve f roots n = some es)
    (clash : agree (es.map (equation u)) = false) (m : Nat) :
    solve (frame f d u) (roots.map (clause u)) m = none := by
  cases after : solve (frame f d u) (roots.map (clause u)) m with
  | none => rfl
  | some ys =>
    have yes := (compatible_iff ok (solve_sound before)).mpr ⟨_, solve_sound after⟩
    simp [clash] at yes

variable {n : Nat} {bs : List Bound}

theorem collect_map (ok : ContextOK f d u) (base : ∀ b ∈ roots, Formed f b) :
    p ∈ collect (frame f d u) (roots.map (clause u)) n ↔
      ∃ x ∈ collect f roots n, clause u x = p := by
  induction n generalizing p with
  | zero => exact List.mem_map
  | succ n ih =>
    rw [step]
    constructor
    · rintro (old | ⟨a, origin, here⟩)
      · obtain ⟨x, hx, rfl⟩ := ih.mp old
        exact ⟨_, step.mpr (.inl hx), rfl⟩
      · obtain ⟨x, hx, rfl⟩ := ih.mp origin
        rw [parents_map ok (required_formed ok.receiver ok.decls base (collected hx))] at here
        obtain ⟨y, hy, rfl⟩ := List.mem_map.mp here
        exact ⟨_, step.mpr (.inr ⟨_, hx, hy⟩), rfl⟩
    · rintro ⟨x, hx, rfl⟩
      rcases step.mp hx with old | ⟨a, origin, here⟩
      · exact .inl (ih.mpr ⟨_, old, rfl⟩)
      · refine .inr ⟨_, ih.mpr ⟨_, origin, rfl⟩, ?_⟩
        rw [parents_map ok (required_formed ok.receiver ok.decls base (collected origin))]
        exact List.mem_map_of_mem here

theorem saturate_map (ok : ContextOK f d u) (base : ∀ b ∈ roots, Formed f b)
    (before : saturate f roots n = some bs) :
    ∃ cs, saturate (frame f d u) (roots.map (clause u)) n = some cs := by
  have finished := saturated before
  simp only [saturate] at before
  split at before
  · cases before
    have closed : Closed (frame f d u)
        (collect (frame f d u) (roots.map (clause u)) n) := by
      intro p given q edge
      obtain ⟨x, hx, rfl⟩ := (collect_map ok base).mp given
      rw [parents_map ok (required_formed ok.receiver ok.decls base (collected hx))] at edge
      obtain ⟨y, hy, rfl⟩ := List.mem_map.mp edge
      exact (collect_map ok base).mpr ⟨_, finished.1 _ hx _ hy, rfl⟩
    exact ⟨_, ite_eq_left (by simpa [Closed] using closed)⟩
  · contradiction

theorem select_map {item : Nat} {owner : Head} (ok : ContextOK f d u) (h : Formed f b)
    (before : select f n b item = some owner) :
    select (frame f d u) n (clause u b) item = some (head u owner) := by
  have preserved := owner_preserved ok h (selected before)
  have eq : declares (frame f d u) (clause u b).head item = declares f b.head item := rfl
  cases localItem : declares f b.head item with
  | true =>
    simp [select, localItem] at before
    simp only [select, eq, localItem, ↓reduceIte, ← before]
    rfl
  | false =>
    cases done : saturate f [b] n with
    | none => simp [select, localItem, done] at before
    | some inherited =>
      obtain ⟨cs, reached⟩ := saturate_map ok (by simpa using h) done
      change saturate (frame f d u) [clause u b] n = some cs at reached
      have direct := eq.trans localItem
      have found : only (choices (frame f d u) cs item) = some (head u owner) := by
        apply only_iff.mpr
        simpa [Owner, choices_iff reached direct] using preserved
      simp [select, direct, reached, found]

theorem label_all {qs : List Request}
    (given : ∀ q ∈ qs, ∃ x, select f n q.origin q.entry.name = some x ∧
      Equation.mk x q.entry ∈ es) :
    ∃ ys, labels f n qs = some ys ∧ ∀ e ∈ ys, e ∈ es := by
  induction qs with
  | nil => exact ⟨[], rfl, by simp⟩
  | cons q qs ih =>
    obtain ⟨owner, selected, used⟩ := given _ List.mem_cons_self
    obtain ⟨ys, done, sub⟩ := ih fun x hx => given _ (List.mem_cons_of_mem _ hx)
    refine ⟨⟨owner,q.entry⟩ :: ys, by simp [labels, selected, done], ?_⟩
    intro e he
    exact (List.mem_cons.mp he).elim (fun eq => eq.symm ▸ used) (sub e)

-- An accepted caller can reuse the same depth bound. Identifying slots
-- may shorten the closure but cannot lengthen an inheritance path.
theorem solve_map (ok : ContextOK f d u) (before : solve f roots n = some es)
    (check : agree (es.map (equation u)) = true) :
    ∃ ys, solve (frame f d u) (roots.map (clause u)) n = some ys := by
  have prior := solve_sound before
  have base : ∀ b ∈ roots, Formed f b := fun b hb => prior.2.1 b (.written hb)
  have later := solution ok prior check
  unfold solve at before
  split at before
  · contradiction
  next bs first =>
    split at before
    · split at before
      next answers selected =>
        split at before
        · cases before
          obtain ⟨cs, reached⟩ := saturate_map ok base first
          have typed : cs.all (checkBound (frame f d u)) = true :=
            List.all_eq_true.mpr fun p hp =>
              (checkBound_iff _ _).mpr (later.2.1 _ (((saturated reached).2 p).mp hp))
          have given : ∀ q ∈ requests cs, ∃ x,
              select (frame f d u) n q.origin q.entry.name = some x ∧
              Equation.mk x q.entry ∈ es.map (equation u) := by
            intro q hq
            obtain ⟨r, hr, rfl⟩ := (request_iff ok base).mp ((requested reached q).mp hq)
            obtain ⟨x, chosen, member⟩ := labels_used selected ((requested first r).mpr hr)
            exact ⟨_, select_map ok (prior.2.1 _ hr.1) chosen,
              List.mem_map_of_mem (f := equation u) member⟩
          obtain ⟨ys, labeled, subset⟩ := label_all given
          have consistent : agree ys = true :=
            agree_iff.mpr fun x hx y hy => later.2.2.2.2 x (subset _ hx) y (subset _ hy)
          exact ⟨ys, by simp only [solve, reached, Scope.complete later.1, typed, and_self,
            labeled, consistent, ↓reduceIte]⟩
        · contradiction
      · contradiction
    · contradiction

theorem recheck_iff (ok : ContextOK f d u) (before : solve f roots n = some es) :
    (∃ ys, solve (frame f d u) (roots.map (clause u)) n = some ys) ↔
      agree (es.map (equation u)) = true := by
  refine ⟨?_, solve_map ok before⟩
  rintro ⟨ys, after⟩
  exact (compatible_iff ok (solve_sound before)).mpr ⟨ys, solve_sound after⟩

namespace Example

-- Via<A> inherits Select<A>. A caller may supply the same key for
-- A and B, including when forwarding an abstract key from its caller.
def env : Env
  | 0 => some ⟨[.ty], [0], []⟩
  | 1 => some ⟨[.ty], [], [⟨⟨0, [.var 1]⟩, []⟩]⟩
  | _ => none

def outer : Frame :=
  ⟨(fun _ => some .ty), (fun i => if i < 2 then some .ty else none), .head 2, env⟩

def written (output : Nat) : List Bound :=
  [⟨⟨1, [.var 0]⟩, [⟨0, .head 0⟩]⟩, ⟨⟨0, [.var 1]⟩, [⟨0, .head output⟩]⟩]

def call (args : Nat → Term) (output : Nat) (depth : Nat) : Option (List Equation) :=
  solve (frame outer empty args) ((written output).map (clause args)) depth

#guard (solve outer (written 1) 1).isSome
#guard (call Term.head 1 1).isSome
#guard (call (fun _ => .head 0) 0 1).isSome
#guard (call (fun _ => .head 0) 1 1).isNone
#guard (call (fun _ => .head 0) 1 7).isNone
#guard (call Term.head 1 0).isNone
#guard (call (fun _ => .var 0) 0 1).isNone

end Example

end Inherited
