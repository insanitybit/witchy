-- Retry an impl header only with the complete fields of its receiver.
-- A row is already elaborated and coherent. Its conclusion is a scoped
-- premise and each payload is an application at the caller's arguments.
import Formation

namespace HeaderCompletion
open Scope Formation

inductive Position where
  | field (ordinal : Nat)
  | payload (arm : Nat) (ordinal : Nat)
  deriving DecidableEq

structure Entry where
  place : Position
  decl : Decl
  args : List Term

structure Row where
  fact : Term
  entries : List Entry

abbrev Layout := List (Position × Term)

def applied (e : Entry) : Position × Term :=
  (e.place, subst (applyArgs e.args) e.decl.result)

def Ready (s g : Context) (known : List Term) (r : Row) : Prop :=
  Has s g r.fact .premise ∧
    ∀ e ∈ r.entries, Admitted s g known e.decl e.args

def test (s g : Context) (known : List Term) (r : Row) : Bool :=
  decide (infer s g r.fact = some .premise) &&
    r.entries.all fun e => check s g known e.decl e.args

def trial (s g : Context) (known : List Term) (r : Row) : Option Layout :=
  if test s g known r then some (r.entries.map applied) else none

theorem test_iff {s g : Context} {known : List Term} {r : Row} :
    test s g known r = true ↔ Ready s g known r := by
  simp [test, Ready, typed_iff, check_iff]

theorem trial_iff {s g : Context} {known : List Term} {r : Row} {layout : Layout} :
    trial s g known r = some layout ↔
      Ready s g known r ∧ r.entries.map applied = layout := by
  simp [trial, test_iff]

theorem trial_length {s g : Context} {known : List Term} {r : Row} {layout : Layout}
    (h : trial s g known r = some layout) : layout.length = r.entries.length := by
  rw [← (trial_iff.mp h).2, List.length_map]

theorem entry_typed {s g : Context} {known : List Term} {r : Row} {layout : Layout}
    (h : trial s g known r = some layout) {p : Position} {v : Term}
    (member : (p, v) ∈ layout) : Has s g v .ty := by
  obtain ⟨ready, rfl⟩ := trial_iff.mp h
  obtain ⟨e, he, eq⟩ := List.mem_map.mp member
  exact result_typed (form_iff.mpr ⟨ready.2 e he, congrArg Prod.snd eq⟩)

theorem Ready.weaken {s g : Context} {known later : List Term} {r : Row}
    (h : Ready s g known r) (inc : known ⊆ later) : Ready s g later r := by
  refine ⟨h.1, fun e he => ?_⟩
  obtain ⟨body, facts, args, needs⟩ := h.2 e he
  exact ⟨body, facts, args, fun p hp => inc (needs p hp)⟩

theorem successful_retry {s g : Context} {known later : List Term} {r : Row} {layout : Layout}
    (h : trial s g known r = some layout) (inc : known ⊆ later) :
    trial s g later r = some layout := by
  obtain ⟨ready, full⟩ := trial_iff.mp h
  exact trial_iff.mpr ⟨ready.weaken inc, full⟩

theorem missing_premise {s g : Context} {known : List Term} {r : Row} {e : Entry}
    (entry : e ∈ r.entries) {p : Term} (asked : p ∈ e.decl.premises)
    (absent : subst (applyArgs e.args) p ∉ known) : trial s g known r = none := by
  have blocked : ¬ Ready s g known r := fun h => absent ((h.2 e entry).2.2.2 p asked)
  simp [trial, test_iff, blocked]

-- A pass commits all and only successful headers. Every recursive
-- call removes at least one row. Blocked trials provide no premises.
def commit (s g : Context) (known : List Term) (rows : List Row) : List Term :=
  (rows.filter (test s g known)).map Row.fact ++ known

def pending (s g : Context) (known : List Term) (rows : List Row) : List Row :=
  rows.filter fun r => !test s g known r

def finish (s g : Context) (known : List Term) (rows : List Row) : List Term :=
  if _h : (pending s g known rows).length < rows.length then
    finish s g (commit s g known rows) (pending s g known rows)
  else known
termination_by rows.length

def Closed (s g : Context) (rows : List Row) (facts : List Term) : Prop :=
  ∀ r ∈ rows, Ready s g facts r → r.fact ∈ facts

structure Least (s g : Context) (initial : List Term) (rows : List Row)
    (facts : List Term) : Prop where
  extendsInitial : initial ⊆ facts
  closed : Closed s g rows facts
  least : ∀ other : List Term, initial ⊆ other → Closed s g rows other → facts ⊆ other

theorem commit_iff {s g : Context} {known : List Term} {rows : List Row} {p : Term} :
    p ∈ commit s g known rows ↔
      (∃ r ∈ rows, Ready s g known r ∧ r.fact = p) ∨ p ∈ known := by
  simp [commit, test_iff, and_assoc]

theorem pending_iff {s g : Context} {known : List Term} {rows : List Row} {r : Row} :
    r ∈ pending s g known rows ↔ r ∈ rows ∧ ¬ Ready s g known r := by
  simp [pending, ← test_iff]

theorem finish_least (s g : Context) (known : List Term) (rows : List Row) :
    Least s g known rows (finish s g known rows) := by
  induction known, rows using finish.induct s g with
  | case1 known rows h ih =>
    rw [finish, dite_eq_left h]
    refine ⟨fun _ hp => ih.extendsInitial (commit_iff.mpr (.inr hp)), ?_, ?_⟩
    · intro r member ready
      by_cases prior : Ready s g known r
      · exact ih.extendsInitial (commit_iff.mpr (.inl ⟨r, member, prior, rfl⟩))
      · exact ih.closed r (pending_iff.mpr ⟨member, prior⟩) ready
    · intro other inc closed
      refine ih.least other ?_ ?_
      · intro p hp
        rcases commit_iff.mp hp with ⟨r, member, ready, rfl⟩ | member
        · exact closed r member (ready.weaken inc)
        · exact inc member
      · exact fun r member => closed r (pending_iff.mp member).1
  | case2 known rows h =>
    rw [finish, dite_eq_right h]
    have eq : (pending s g known rows).length = rows.length :=
      Nat.le_antisymm (List.length_filter_le _ _) (Nat.le_of_not_lt h)
    refine ⟨fun _ hp => hp, ?_, fun _ inc _ => inc⟩
    intro r member ready
    have blocked := List.length_filter_eq_length_iff.mp eq r member
    simp [test_iff.mpr ready] at blocked

theorem finish_weaken {s g : Context} {known later : List Term} {rows more : List Row}
    (facts : known ⊆ later) (headers : rows ⊆ more) :
    finish s g known rows ⊆ finish s g later more := by
  have done := finish_least s g later more
  exact (finish_least s g known rows).least _ (facts.trans done.extendsInitial)
    fun r hr => done.closed r (headers hr)

theorem finish_order {s g : Context} {known : List Term} {rows other : List Row}
    (order : rows.Perm other) (p : Term) :
    p ∈ finish s g known rows ↔ p ∈ finish s g known other := by
  constructor
  · exact fun h => finish_weaken (fun _ hp => hp) (fun _ hr => order.mem_iff.mp hr) h
  · exact fun h => finish_weaken (fun _ hp => hp) (fun _ hr => order.mem_iff.mpr hr) h

theorem layout_order {s g : Context} {known : List Term} {rows other : List Row}
    (order : rows.Perm other) (r : Row) :
    trial s g (finish s g known rows) r = trial s g (finish s g known other) r := by
  have eq : Ready s g (finish s g known rows) r ↔ Ready s g (finish s g known other) r :=
    ⟨fun h => h.weaken fun _ hp => (finish_order order _).mp hp,
     fun h => h.weaken fun _ hp => (finish_order order _).mpr hp⟩
  have same : test s g (finish s g known rows) r = test s g (finish s g known other) r :=
    Bool.eq_iff_iff.mpr (test_iff.trans (eq.trans test_iff.symm))
  simp only [trial, same]

theorem finish_typed {s g : Context} {known : List Term} {rows : List Row}
    (initial : ∀ p ∈ known, Has s g p .premise)
    {p : Term} (inFinal : p ∈ finish s g known rows) : Has s g p .premise := by
  let typed := known ++ (rows.map Row.fact).filter fun q => decide (infer s g q = some .premise)
  have closed : Closed s g rows typed := by
    intro r member ready
    exact List.mem_append.mpr (.inr (List.mem_filter.mpr
      ⟨List.mem_map.mpr ⟨r, member, rfl⟩, decide_eq_true (complete ready.1)⟩))
  have mem := (finish_least s g known rows).least typed
    (fun _ h => List.mem_append.mpr (.inl h)) closed inFinal
  rcases List.mem_append.mp mem with old | fresh
  · exact initial p old
  · exact sound (of_decide_eq_true (List.mem_filter.mp fresh).2)

-- An unseeded component with at least one internal prerequisite in
-- every producing row cannot manufacture a proof by cycling.
theorem unsupported_cycle {s g : Context} {known : List Term} {rows : List Row}
    (inside : Term → Bool) (unseeded : ∀ p ∈ known, inside p = false)
    (depends : ∀ r ∈ rows, inside r.fact = true →
      ∃ e ∈ r.entries, ∃ p ∈ e.decl.premises,
        inside (subst (applyArgs e.args) p) = true) :
    ∀ p ∈ finish s g known rows, inside p = false := by
  let outside := known ++ (rows.map Row.fact).filter fun p => !inside p
  have exclude : ∀ p ∈ outside, inside p = false := by
    intro p hp
    rcases List.mem_append.mp hp with old | fresh
    · exact unseeded p old
    · simpa using (List.mem_filter.mp fresh).2
  have closed : Closed s g rows outside := by
    intro r hr ready
    have nope : inside r.fact = false := by
      cases h : inside r.fact with
      | false => rfl
      | true =>
        obtain ⟨e, he, q, hq, bad⟩ := depends r hr h
        have clear := exclude _ ((ready.2 e he).2.2.2 q hq)
        simp [bad] at clear
    exact List.mem_append.mpr (.inr (List.mem_filter.mpr
      ⟨List.mem_map.mpr ⟨r, hr, rfl⟩, by simp [nope]⟩))
  exact fun p hp => exclude p ((finish_least s g known rows).least outside
    (fun _ h => List.mem_append.mpr (.inl h)) closed hp)

end HeaderCompletion
