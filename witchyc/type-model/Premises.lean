import Formation

/- A bound for one receiver carries the identity and arguments of a trait
   application, and zero or more equations. Ancestors are instantiated
   from the declaration. The application includes its full argument list
   after the separate check for omitted defaults. -/
namespace Premises
open Scope

structure Head where
  id : Nat
  inputs : List Term
  deriving DecidableEq, Repr

structure Binding where
  name : Nat
  value : Term
  deriving DecidableEq, Repr

structure Bound where
  head : Head
  bindings : List Binding
  deriving DecidableEq, Repr

structure Decl where
  inputs : List Kind
  outputs : List Nat
  parents : List Bound

abbrev Env := Nat → Option Decl

structure Frame where
  signature : Context
  slots : Context
  receiver : Term
  declarations : Env

def applyBound (args : List Term) (b : Bound) : Bound :=
  let replace := subst (Formation.applyArgs args)
  ⟨⟨b.head.id, b.head.inputs.map replace⟩,
    b.bindings.map (fun e => ⟨e.name, replace e.value⟩)⟩

-- Slot zero denotes Self in a parent template. Other slots correspond
-- to the ordered inputs. Substitution under lifetime binders is lifted.
def parents (f : Frame) (b : Bound) : List Bound :=
  match f.declarations b.head.id with
  | none => []
  | some d => d.parents.map (applyBound (f.receiver :: b.head.inputs))

inductive Required (f : Frame) (roots : List Bound) : Bound → Prop where
  | written {b} : b ∈ roots → Required f roots b
  | inheritFrom {b p} : Required f roots b → p ∈ parents f b → Required f roots p

def Formed (f : Frame) (b : Bound) : Prop :=
  ∃ d, f.declarations b.head.id = some d ∧
    Formation.Supplied f.signature f.slots d.inputs b.head.inputs ∧
    (b.bindings.map Binding.name).Nodup ∧
    ∀ e ∈ b.bindings, Has f.signature f.slots e.value .ty

def checkBound (f : Frame) (b : Bound) : Bool :=
  match f.declarations b.head.id with
  | none => false
  | some d => Formation.checkArgs f.signature f.slots d.inputs b.head.inputs &&
    decide (b.bindings.map Binding.name).Nodup &&
    b.bindings.all fun e => decide (infer f.signature f.slots e.value = some .ty)

theorem checkBound_iff (f : Frame) (b : Bound) : checkBound f b = true ↔ Formed f b := by
  cases h : f.declarations b.head.id <;>
    simp [checkBound, Formed, h, Formation.args_iff, Formation.typed_iff, and_assoc]

-- Preserve whole clauses when expanding. Joining only on the trait
-- identifier here would make the result depend on the order of roots.
def collect (f : Frame) (roots : List Bound) : Nat → List Bound
  | 0 => roots
  | n+1 =>
    let bs := collect f roots n
    (bs ++ bs.flatMap (parents f)).eraseDups

def Closed (f : Frame) (bs : List Bound) : Prop :=
  ∀ b ∈ bs, ∀ p ∈ parents f b, p ∈ bs

def saturate (f : Frame) (roots : List Bound) (fuel : Nat) : Option (List Bound) :=
  let bs := collect f roots fuel
  if bs.all (fun b => (parents f b).all (fun p => decide (p ∈ bs)))
  then some bs else none

variable {f : Frame} {roots bs : List Bound} {n : Nat} {b : Bound}

theorem step {p : Bound} :
    p ∈ collect f roots (n+1) ↔ p ∈ collect f roots n ∨
      ∃ t ∈ collect f roots n, p ∈ parents f t := by
  simp only [collect, List.mem_eraseDups, List.mem_append, List.mem_flatMap]

theorem from_roots (h : b ∈ roots) : b ∈ collect f roots n := by
  induction n with
  | zero => exact h
  | succ n ih => exact step.mpr (.inl ih)

theorem collected (h : b ∈ collect f roots n) : Required f roots b := by
  induction n generalizing b with
  | zero => exact .written h
  | succ n ih =>
    rcases step.mp h with given | ⟨p, hp, next⟩
    · exact ih given
    · exact .inheritFrom (ih hp) next

theorem saturated (h : saturate f roots n = some bs) :
    Closed f bs ∧ ∀ p, p ∈ bs ↔ Required f roots p := by
  unfold saturate at h
  simp only at h
  split at h
  next done =>
    cases h
    have closed : Closed f (collect f roots n) := by
      simpa [Closed] using done
    refine ⟨closed, fun p => ⟨collected, ?_⟩⟩
    intro derivation
    induction derivation with
    | written mem => exact from_roots mem
    | inheritFrom _ mem ih => exact closed _ ih _ mem
  · contradiction

theorem permuted {other : List Bound} (same : ∀ p, p ∈ roots ↔ p ∈ other)
    (h : Required f roots b) : Required f other b := by
  induction h with
  | written mem => exact .written ((same _).mp mem)
  | inheritFrom _ mem ih => exact .inheritFrom ih mem

theorem independent {other ys : List Bound} {fuel : Nat}
    (same : ∀ p, p ∈ roots ↔ p ∈ other)
    (a : saturate f roots n = some bs) (c : saturate f other fuel = some ys) :
    b ∈ bs ↔ b ∈ ys := by
  rw [(saturated a).2, (saturated c).2]
  exact ⟨permuted same, permuted fun p => (same p).symm⟩

def declares (f : Frame) (head : Head) (item : Nat) : Bool :=
  match f.declarations head.id with
  | none => false
  | some d => decide (item ∈ d.outputs)

-- A directly named declaration is qualified. In its absence every
-- reachable declaration of the item must have the same full head.
def Candidate (f : Frame) (origin : Bound) (name : Nat) (owner : Head) : Prop :=
  if declares f origin.head name then owner = origin.head
  else ∃ p, Required f [origin] p ∧ p.head = owner ∧ declares f owner name = true

def Owner (f : Frame) (origin : Bound) (name : Nat) (owner : Head) : Prop :=
  Candidate f origin name owner ∧ ∀ h, Candidate f origin name h → h = owner

def only (heads : List Head) : Option Head :=
  match heads with
  | [] => none
  | x :: xs => if xs.all (fun y => decide (y = x)) then some x else none

theorem only_iff {heads : List Head} {x : Head} :
    only heads = some x ↔ x ∈ heads ∧ ∀ y ∈ heads, y = x := by
  cases heads with
  | nil => simp [only]
  | cons a rest =>
    simp only [only, List.mem_cons, List.all_eq_true, decide_eq_true_eq]
    constructor
    · split
      next same =>
        intro eq
        cases eq
        exact ⟨.inl rfl, fun y h => h.elim id (same y)⟩
      · intro h; contradiction
    · rintro ⟨_, h⟩
      have eq := h a (.inl rfl)
      rw [ite_eq_left (fun y m => (h y (.inr m)).trans eq.symm), eq]

def choices (f : Frame) (bs : List Bound) (name : Nat) : List Head :=
  (bs.map Bound.head).filter (fun h => declares f h name)

def select (f : Frame) (fuel : Nat) (origin : Bound) (name : Nat) : Option Head :=
  if declares f origin.head name then some origin.head else do
    let above ← saturate f [origin] fuel
    only (choices f above name)

variable {item : Nat} {head : Head}

theorem choices_iff (closed : saturate f [b] n = some bs)
    (inherited : declares f b.head item = false) :
    head ∈ choices f bs item ↔ Candidate f b item head := by
  simp [choices, Candidate, inherited, (saturated closed).2]
  constructor
  · rintro ⟨⟨p, m, eq⟩, d⟩
    exact ⟨p, m, eq, d⟩
  · rintro ⟨p, m, eq, d⟩
    exact ⟨⟨p, m, eq⟩, d⟩

theorem selected (h : select f n b item = some head) : Owner f b item head := by
  cases direct : declares f b.head item with
  | true =>
    simp [select, direct] at h
    simp [Owner, Candidate, direct, h.symm]
  | false =>
    cases done : saturate f [b] n with
    | none => simp [select, direct, done] at h
    | some above =>
      have result : only (choices f above item) = some head := by
        simpa [select, direct, done] using h
      simpa [Owner, choices_iff done direct] using only_iff.mp result

theorem unique {a c : Head} {m : Nat}
    (x : select f n b item = some a) (y : select f m b item = some c) : a = c :=
  (selected y).2 a (selected x).1

theorem ambiguous {a c : Head}
    (one : Candidate f b item a) (two : Candidate f b item c) (different : a ≠ c) :
    select f n b item = none := by
  cases h : select f n b item with
  | none => rfl
  | some owner =>
    have uniq := (selected h).2
    exact False.elim (different ((uniq a one).trans (uniq c two).symm))

structure Request where
  origin : Bound
  entry : Binding
  deriving DecidableEq, Repr

structure Equation where
  owner : Head
  entry : Binding
  deriving DecidableEq, Repr

def Requests (f : Frame) (roots : List Bound) (q : Request) : Prop :=
  Required f roots q.origin ∧ q.entry ∈ q.origin.bindings

def requests (bs : List Bound) : List Request :=
  bs.flatMap (fun x => x.bindings.map (fun e => ⟨x, e⟩))

theorem requested (done : saturate f roots n = some bs) (q : Request) :
    q ∈ requests bs ↔ Requests f roots q := by
  cases q
  simp [requests, Requests, (saturated done).2]

def labels (f : Frame) (n : Nat) : List Request → Option (List Equation)
  | [] => some []
  | x :: xs => do
    let owner ← select f n x.origin x.entry.name
    let tail ← labels f n xs
    return ⟨owner, x.entry⟩ :: tail

def Identifies (f : Frame) (q : Request) (e : Equation) : Prop :=
  Owner f q.origin q.entry.name e.owner ∧ e.entry = q.entry

theorem identifies_unique {q : Request} {x y : Equation}
    (a : Identifies f q x) (c : Identifies f q y) : x = y := by
  have he := c.1.2 _ a.1.1
  have hv := a.2.trans c.2.symm
  cases x; cases y
  simp_all

variable {qs : List Request} {es : List Equation}

theorem labels_sound (h : labels f n qs = some es) :
    (∀ q ∈ qs, ∃ e ∈ es, Identifies f q e) ∧
    (∀ e ∈ es, ∃ q ∈ qs, Identifies f q e) := by
  induction qs generalizing es with
  | nil => simp [labels] at h; simp [h]
  | cons q qs ih =>
    cases owner : select f n q.origin q.entry.name with
    | none => simp [labels, owner] at h
    | some a =>
      cases rest : labels f n qs with
      | none => simp [labels, owner, rest] at h
      | some tail =>
        simp [labels, owner, rest] at h
        subst es
        have given : Identifies f q ⟨a, q.entry⟩ := ⟨selected owner, rfl⟩
        constructor
        · intro r hr
          rcases List.mem_cons.mp hr with eq | mem
          · subst r; exact ⟨_, List.mem_cons_self, given⟩
          · obtain ⟨e, hmem, found⟩ := (ih rest).1 r mem
            exact ⟨e, List.mem_cons_of_mem _ hmem, found⟩
        · intro e he
          rcases List.mem_cons.mp he with eq | mem
          · subst e; exact ⟨q, List.mem_cons_self, given⟩
          · obtain ⟨r, hmem, found⟩ := (ih rest).2 e mem
            exact ⟨r, List.mem_cons_of_mem _ hmem, found⟩

def Consistent (es : List Equation) : Prop :=
  ∀ x ∈ es, ∀ y ∈ es,
    x.owner = y.owner → x.entry.name = y.entry.name → x.entry.value = y.entry.value

def agree (es : List Equation) : Bool :=
  es.all fun x => es.all fun y => decide
    (x.owner = y.owner → x.entry.name = y.entry.name → x.entry.value = y.entry.value)

theorem agree_iff : agree es = true ↔ Consistent es := by
  simp only [agree, Consistent, List.all_eq_true, decide_eq_true_eq]

def Solution (f : Frame) (roots : List Bound) (es : List Equation) : Prop :=
  Has f.signature f.slots f.receiver .ty ∧
  (∀ p, Required f roots p → Formed f p) ∧
  (∀ q, Requests f roots q → ∃ e ∈ es, Identifies f q e) ∧
  (∀ e ∈ es, ∃ q, Requests f roots q ∧ Identifies f q e) ∧
  Consistent es

def solve (f : Frame) (roots : List Bound) (n : Nat) : Option (List Equation) :=
  match saturate f roots n with
  | none => none
  | some bs =>
    if infer f.signature f.slots f.receiver = some .ty ∧ bs.all (checkBound f) = true then
      match labels f n (requests bs) with
      | some es => if agree es then some es else none
      | none => none
    else none

theorem solve_sound (h : solve f roots n = some es) : Solution f roots es := by
  unfold solve at h
  split at h
  · contradiction
  next all done =>
    split at h
    next facts =>
      split at h
      next rs result =>
        split at h
        next good =>
          cases h
          refine ⟨Scope.sound facts.1, ?_, ?_, ?_, agree_iff.mp good⟩
          · intro p m
            exact (checkBound_iff f p).mp (List.all_eq_true.mp facts.2 p (((saturated done).2 p).mpr m))
          · exact fun q r => (labels_sound result).1 q ((requested done q).mpr r)
          · intro e mem
            obtain ⟨q, given, label⟩ := (labels_sound result).2 e mem
            exact ⟨q, (requested done q).mp given, label⟩
        · contradiction
      · contradiction
    · contradiction

-- Every answer in one valid solution is present in any other solution
-- even if a diamond or an explicitly repeated bound changes the order.
theorem solution_subset {other : List Bound} {ys : List Equation}
    (same : ∀ p, p ∈ roots ↔ p ∈ other)
    (x : Solution f roots es) (y : Solution f other ys) :
    ∀ e ∈ es, e ∈ ys := by
  intro e mem
  obtain ⟨q, ⟨origin, entry⟩, h⟩ := x.2.2.2.1 e mem
  obtain ⟨z, hz, given⟩ := y.2.2.1 q ⟨permuted same origin, entry⟩
  exact identifies_unique given h ▸ hz

theorem solution_independent {other : List Bound} {ys : List Equation} {m : Nat}
    (same : ∀ p, p ∈ roots ↔ p ∈ other)
    (x : solve f roots n = some es) (y : solve f other m = some ys) (e : Equation) :
    e ∈ es ↔ e ∈ ys :=
  ⟨solution_subset same (solve_sound x) (solve_sound y) e,
    solution_subset (fun p => (same p).symm) (solve_sound y) (solve_sound x) e⟩

theorem conflict {a c : Request} {owner : Head}
    (one : Requests f roots a) (two : Requests f roots c)
    (x : Owner f a.origin a.entry.name owner) (y : Owner f c.origin c.entry.name owner)
    (same : a.entry.name = c.entry.name) (bad : a.entry.value ≠ c.entry.value) :
    solve f roots n = none := by
  cases h : solve f roots n with
  | none => rfl
  | some answers =>
    have sol := solve_sound h
    obtain ⟨i, hi, oi, ei⟩ := sol.2.2.1 _ one
    obtain ⟨j, hj, oj, ej⟩ := sol.2.2.1 _ two
    have owners := (x.2 _ oi.1).trans (y.2 _ oj.1).symm
    have values := sol.2.2.2.2 i hi j hj owners (by rw [ei, ej, same])
    rw [ei, ej] at values
    exact False.elim (bad values)

-- Reordering cannot change admission, even at the fuel boundary.
-- This is stronger than comparing the outputs of two successful runs.
theorem collect_same {ys : List Bound} (same : ∀ p, p ∈ roots ↔ p ∈ ys) (p : Bound) :
    p ∈ collect f roots n ↔ p ∈ collect f ys n := by
  induction n generalizing p with
  | zero => exact same p
  | succ n ih => simp only [step, ih]

theorem saturate_same {ys : List Bound} (same : ∀ p, p ∈ roots ↔ p ∈ ys)
    (h : saturate f roots n = some bs) :
    ∃ cs, saturate f ys n = some cs ∧ ∀ p, p ∈ bs ↔ p ∈ cs := by
  unfold saturate at h
  simp only at h
  split at h
  next done =>
    cases h
    have mem := collect_same (n := n) (f := f) same
    have ok : (collect f ys n).all (fun b => (parents f b).all
        (fun p => decide (p ∈ collect f ys n))) = true := by
      simp only [List.all_eq_true, decide_eq_true_eq] at done ⊢
      intro x hx p hp
      exact (mem p).mp (done x ((mem x).mpr hx) p hp)
    exact ⟨_, by simp only [saturate, ok, ↓reduceIte], mem⟩
  · contradiction

theorem labels_used (h : labels f n qs = some es) {q : Request} (m : q ∈ qs) :
    ∃ a, select f n q.origin q.entry.name = some a ∧ (⟨a, q.entry⟩ : Equation) ∈ es := by
  induction qs generalizing es with
  | nil => contradiction
  | cons x xs ih =>
    cases owner : select f n x.origin x.entry.name with
    | none => simp [labels, owner] at h
    | some a =>
      cases rest : labels f n xs with
      | none => simp [labels, owner, rest] at h
      | some tail =>
        simp [labels, owner, rest] at h
        subst es
        rcases List.mem_cons.mp m with eq | mem
        · subst q; exact ⟨a, owner, List.mem_cons_self⟩
        · obtain ⟨k, hk, hm⟩ := ih rest mem
          exact ⟨k, hk, List.mem_cons_of_mem _ hm⟩

theorem replay {rs : List Request} (h : labels f n qs = some es)
    (given : ∀ q ∈ rs, q ∈ qs) :
    ∃ xs, labels f n rs = some xs ∧ ∀ e ∈ xs, e ∈ es := by
  induction rs with
  | nil => exact ⟨[], rfl, by simp⟩
  | cons r rs ih =>
    obtain ⟨a, ha, use⟩ := labels_used h (given r List.mem_cons_self)
    obtain ⟨ys, hy, all⟩ := ih fun q mem => given q (List.mem_cons_of_mem _ mem)
    refine ⟨⟨a,r.entry⟩ :: ys, by simp [labels, ha, hy], ?_⟩
    intro e he
    exact (List.mem_cons.mp he).elim (fun eq => eq.symm ▸ use) (all e)

theorem reorder {ys : List Bound} (same : ∀ p, p ∈ roots ↔ p ∈ ys)
    (h : solve f roots n = some es) : ∃ xs, solve f ys n = some xs := by
  have sound := solve_sound h
  unfold solve at h
  split at h
  · contradiction
  next bs first =>
    split at h
    next forms =>
      split at h
      next rs assignment =>
        split at h
        next consistent =>
          cases h
          obtain ⟨cs, reached, mem⟩ := saturate_same same first
          have valid : cs.all (checkBound f) = true := by
            exact List.all_eq_true.mpr fun p hp => List.all_eq_true.mp forms.2 p ((mem p).mpr hp)
          have given : ∀ r ∈ requests cs, r ∈ requests bs := by
            intro r hr
            obtain ⟨origin, item⟩ := (requested reached r).mp hr
            exact (requested first r).mpr ⟨permuted (fun p => (same p).symm) origin, item⟩
          obtain ⟨xs, hx, sub⟩ := replay assignment given
          have good : agree xs = true := agree_iff.mpr fun x a y c =>
            sound.2.2.2.2 x (sub x a) y (sub y c)
          exact ⟨xs, by simp only [solve, reached, forms.1, valid, and_self, hx, good, ↓reduceIte]⟩
        · contradiction
      · contradiction
    · contradiction

theorem refusal_independent {ys : List Bound} (same : ∀ p, p ∈ roots ↔ p ∈ ys) :
    solve f roots n = none ↔ solve f ys n = none := by
  constructor
  · intro h
    cases y : solve f ys n with
    | none => rfl
    | some xs =>
      obtain ⟨_, bad⟩ := reorder (fun p => (same p).symm) y
      simp [h] at bad
  · intro h
    cases x : solve f roots n with
    | none => rfl
    | some xs =>
      obtain ⟨_, bad⟩ := reorder same x
      simp [h] at bad

-- Check an edge once in its own declaration. The receiver and the
-- arguments are supplied simultaneously, even under a lifetime binder.
def template (f : Frame) (d : Decl) : Frame :=
  { f with slots := fun i => (Kind.ty :: d.inputs)[i]?, receiver := .var 0 }

def ValidParents (f : Frame) (d : Decl) : Prop :=
  ∀ p ∈ d.parents, Formed (template f d) p

def checkParents (f : Frame) (d : Decl) : Bool :=
  d.parents.all (checkBound (template f d))

theorem checkParents_iff (f : Frame) (d : Decl) :
    checkParents f d = true ↔ ValidParents f d := by
  simp [checkParents, ValidParents, checkBound_iff]

theorem supplied_subst {s g t : Context} {ks : List Kind} {xs : List Term} {u : Nat → Term}
    (given : Formation.Supplied s g ks xs)
    (valid : ∀ i a, g i = some a → Has s t (u i) a) :
    Formation.Supplied s t ks (xs.map (subst u)) := by
  induction ks generalizing xs with
  | nil => cases xs <;> simp_all [Formation.Supplied]
  | cons k ks ih =>
    cases xs with
    | nil => simp [Formation.Supplied] at given
    | cons x xs =>
      change Has s g x k ∧ Formation.Supplied s g ks xs at given
      exact And.intro (substitution given.1 valid) (ih given.2)

theorem instantiate_parent {d : Decl} {p : Bound} {args : List Term}
    (edge : Formed (template f d) p)
    (receiver : Has f.signature f.slots f.receiver .ty)
    (actual : Formation.Supplied f.signature f.slots d.inputs args) :
    Formed f (applyBound (f.receiver :: args) p) := by
  have supply : Formation.Supplied f.signature f.slots (.ty :: d.inputs) (f.receiver :: args) :=
    And.intro receiver actual
  obtain ⟨parent, decl, inputs, nodup, equations⟩ := edge
  refine ⟨parent, decl, supplied_subst inputs (Formation.supplied_at supply), ?_, ?_⟩
  · simpa [applyBound, List.map_map, Function.comp_def] using nodup
  · intro e he
    obtain ⟨old, mem, rfl⟩ := List.mem_map.mp he
    exact substitution (equations old mem) (Formation.supplied_at supply)

theorem required_formed
    (receiver : Has f.signature f.slots f.receiver .ty)
    (checked : ∀ i d, f.declarations i = some d → checkParents f d = true)
    (written : ∀ r ∈ roots, Formed f r)
    (h : Required f roots b) : Formed f b := by
  induction h with
  | written member => exact written _ member
  | @inheritFrom base target _ edge ih =>
    obtain ⟨d, decl, actual, _⟩ := ih
    simp only [parents, decl, List.mem_map] at edge
    obtain ⟨p, member, rfl⟩ := edge
    exact instantiate_parent ((checkParents_iff f d).mp (checked _ d decl) p member) receiver actual

end Premises
