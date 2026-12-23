import Effects

/- A finite, positive system of effect equations. A fact can be a direct
effect or one dependency in a generic summary. A conjunction can first
test whether the callee uses a parameter, then consult the corresponding
method on its substituted receiver. That second read can be discovered
after the first pass. -/
namespace EffectSchedule

abbrev Facts (n : Nat) := Fin n → Bool

inductive Expr (n : Nat) where
  | flag (b : Bool)
  | read (i : Fin n)
  | either (a b : Expr n)
  | both (a b : Expr n)

variable {n : Nat}
abbrev System (n : Nat) := Fin n → Expr n

def below (s t : Facts n) : Prop := ∀ i, s i = true → t i = true

def value (s : Facts n) : Expr n → Bool
  | .flag b => b
  | .read i => s i
  | .either a b => value s a || value s b
  | .both a b => value s a && value s b

def needed (s : Facts n) : Expr n → List (Fin n)
  | .flag _ => []
  | .read i => [i]
  | .either a b => needed s a ++ needed s b
  | .both a b => needed s a ++ if value s a then needed s b else []

def agrees (xs : List (Fin n)) (s t : Facts n) : Prop :=
  ∀ i, i ∈ xs → s i = t i

theorem monotone {s t : Facts n} (h : below s t) (e : Expr n) :
    value s e = true → value t e = true := by
  induction e with
  | flag b => exact id
  | read i => exact h i
  | either a b ia ib =>
      simp only [value, Bool.or_eq_true]
      exact Or.imp ia ib
  | both a b ia ib =>
      simp only [value, Bool.and_eq_true]
      exact fun w => ⟨ia w.1, ib w.2⟩

theorem stable {s t : Facts n} (e : Expr n) :
    agrees (needed s e) s t → value s e = value t e := by
  induction e with
  | flag b => exact fun _ => rfl
  | read i => exact fun h => h i (by simp [needed])
  | either a b ia ib =>
      intro h
      have ha := ia fun i hi => h i (List.mem_append_left _ hi)
      have hb := ib fun i hi => h i (List.mem_append_right _ hi)
      simp only [value, ha, hb]
  | both a b ia ib =>
      intro h
      have ha := ia fun i hi => h i (List.mem_append_left _ hi)
      simp only [value, ← ha]
      cases hval : value s a with
      | false => simp
      | true =>
          have hb := ib fun i hi => h i (by simp [needed, hval, hi])
          simp [hb]

def dependencies (resolve : Effects.Dependency → Expr n) : List Effects.Dependency → Expr n
  | [] => .flag false
  | d :: ds => .either (resolve d) (dependencies resolve ds)

def instantiate (resolve : Effects.Dependency → Expr n) (summary : Effects.Summary) : Expr n :=
  .either (.flag summary.direct) (dependencies resolve summary.via)

theorem dependency_value (s : Facts n) (resolve : Effects.Dependency → Expr n)
    (ds : List Effects.Dependency) :
    value s (dependencies resolve ds) = ds.any (fun d => value s (resolve d)) := by
  induction ds with
  | nil => rfl
  | cons d ds ih => simp [dependencies, value, ih]

theorem instantiate_value (s : Facts n) (resolve : Effects.Dependency → Expr n)
    (summary : Effects.Summary) :
    value s (instantiate resolve summary) =
    Effects.possible summary (fun d => value s (resolve d)) := by
  simp [instantiate, value, dependency_value, Effects.possible]

def transfer (p : System n) (s : Facts n) : Facts n := fun i => value s (p i)
def closed (p : System n) (s : Facts n) := below (transfer p s) s

structure Work (n : Nat) where
  facts : Facts n
  seen : Fin n → List (Fin n)
  pending : List (Fin n)

def start (n : Nat) : Work n := ⟨fun _ => false, fun _ => [], List.finRange n⟩

-- Retain old observations as well as newly discovered dependencies.
def watch (p : System n) (w : Work n) (i j : Fin n) : List (Fin n) :=
  if j = i then needed w.facts (p i) ++ w.seen i else w.seen j

def revised (p : System n) (w : Work n) (i : Fin n) : Facts n :=
  fun j => if j = i then value w.facts (p i) else w.facts j

def readers (p : System n) (w : Work n) (i : Fin n) : List (Fin n) :=
  (List.finRange n).filter (fun j => decide (i ∈ watch p w i j))

def advance (p : System n) (w : Work n) (i : Fin n) (todo : List (Fin n)) : Work n :=
  ⟨revised p w i, watch p w i,
   todo ++ if w.facts i = value w.facts (p i) then [] else readers p w i⟩

-- A quiet entry is stable under all changes outside its observations.
-- Every fact introduced so far is necessary in every closed solution.
structure Invariant (p : System n) (w : Work n) : Prop where
  growth : below w.facts (transfer p w.facts)
  available : ∀ j, j ∉ w.pending → ∀ t, agrees (w.seen j) w.facts t →
    w.facts j = value t (p j)
  least : ∀ upper, closed p upper → below w.facts upper

theorem initial (p : System n) : Invariant p (start n) := by
  constructor
  · intro i h
    contradiction
  · intro i h
    exact False.elim (h (List.mem_finRange i))
  · intro upper _ i h
    contradiction

theorem increases {p : System n} {w : Work n} (safe : Invariant p w) (i : Fin n) :
    below w.facts (revised p w i) := by
  intro j hj
  by_cases eq : j = i
  · subst j
    simpa [revised, transfer] using safe.growth i hj
  · simp [revised, eq, hj]


theorem undisturbed {p : System n} {w : Work n} {i j : Fin n} {todo : List (Fin n)}
    (absent : j ∉ (advance p w i todo).pending) :
    j ∉ todo ∧ agrees (watch p w i j) w.facts (revised p w i) := by
  have idle : j ∉ todo := fun h => absent (List.mem_append_left _ h)
  have intact : agrees (watch p w i j) w.facts (revised p w i) := by
    intro k hk
    by_cases eq : k = i
    · subst k
      by_cases same : w.facts i = value w.facts (p i)
      · simp [revised, same]
      · exact False.elim (absent (by simp [advance, readers, same, hk, List.mem_finRange]))
    · simp [revised, eq]
  exact ⟨idle, intact⟩

theorem observations {p : System n} {w : Work n} (safe : Invariant p w)
    {i : Fin n} {todo : List (Fin n)} (queue : w.pending = i :: todo)
    (j : Fin n) (absent : j ∉ (advance p w i todo).pending)
    (t : Facts n) (agree : agrees (watch p w i j) (revised p w i) t) :
    revised p w i j = value t (p j) := by
  have both := undisturbed absent
  have chain : agrees (watch p w i j) w.facts t :=
    fun x hx => (both.2 x hx).trans (agree x hx)
  by_cases eq : j = i
  · subst j
    simp only [watch, ite_true] at chain
    simp only [revised, ite_true]
    exact stable (p i) fun x hx => chain x (List.mem_append_left _ hx)
  · simp only [watch, eq, ite_false] at chain
    simp only [revised, eq, ite_false]
    exact safe.available j (by simp [queue, eq, both.1]) t chain

theorem preserves {p : System n} {w : Work n} (safe : Invariant p w)
    {i : Fin n} {todo : List (Fin n)} (queue : w.pending = i :: todo) :
    Invariant p (advance p w i todo) := by
  constructor
  · intro j hj
    apply monotone (increases safe i) (p j)
    change revised p w i j = true at hj
    by_cases eq : j = i
    · subst j
      simpa [revised] using hj
    · apply safe.growth j
      simpa [revised, eq] using hj
  · exact observations safe queue
  · intro upper fixed j hj
    change revised p w i j = true at hj
    by_cases eq : j = i
    · subst j
      apply fixed i
      apply monotone (safe.least upper fixed) (p i)
      simpa [revised] using hj
    · apply safe.least upper fixed j
      simpa [revised, eq] using hj

theorem exhausted {p : System n} {w : Work n} (safe : Invariant p w)
    (empty : w.pending = []) : transfer p w.facts = w.facts := by
  funext j
  exact (safe.available j (by simp [empty]) w.facts (fun _ _ => rfl)).symm


-- Each change adds at most n readers, and each fact can change only
-- once. This bound permits duplicate queue entries in the reference.
def missing (s : Facts n) : List (Fin n) :=
  (List.finRange n).filter (fun i => !s i)

def budget (w : Work n) : Nat := (missing w.facts).length * n + w.pending.length

theorem fewer {s t : Facts n} (h : below s t) (xs : List (Fin n)) :
    (xs.filter (fun i => !t i)).Sublist (xs.filter (fun i => !s i)) := by
  induction xs with
  | nil => exact .slnil
  | cons x xs ih =>
      cases hs : s x with
      | true => simpa [hs, h x hs] using ih
      | false =>
          cases ht : t x with
          | false => simpa [hs, ht] using ih.cons_cons x
          | true => simpa [hs, ht] using ih.cons x

theorem fewer_missing {s t : Facts n} (h : below s t) (i : Fin n) (changed : s i ≠ t i) :
    (missing t).length < (missing s).length := by
  have old : s i = false := by
    cases hx : s i with
    | false => rfl
    | true => exact False.elim (changed (hx.trans (h i hx).symm))
  have fresh : t i = true := by
    cases hx : t i with
    | false => exact False.elim (changed (old.trans hx.symm))
    | true => rfl
  have sub : (missing t).Sublist (missing s) := fewer h (List.finRange n)
  apply Nat.lt_of_not_ge
  intro le
  have hin : i ∈ missing s := by simp [missing, old]
  rw [← sub.eq_of_length_le le] at hin
  simp [missing, fresh] at hin

theorem decreases {p : System n} {w : Work n} (safe : Invariant p w)
    {i : Fin n} {todo : List (Fin n)} (queue : w.pending = i :: todo) :
    budget (advance p w i todo) < budget w := by
  by_cases same : w.facts i = value w.facts (p i)
  · have equal : revised p w i = w.facts := by
      funext j
      by_cases eq : j = i
      · simp [eq, revised, same]
      · simp [revised, eq]
    simp [budget, advance, queue, same, equal]
  · have change : w.facts i ≠ revised p w i i := by simpa [revised] using same
    have dec := fewer_missing (increases safe i) i change
    have charge := Nat.mul_le_mul_right n (Nat.succ_le_of_lt dec)
    rw [Nat.succ_mul] at charge
    have bound : (readers p w i).length ≤ n := by
      unfold readers
      simpa using List.length_filter_le (fun j => decide (i ∈ watch p w i j)) (List.finRange n)
    simp only [budget, advance, queue, same, ite_false, List.length_append, List.length_cons]
    omega

def iterate (p : System n) : Nat → Work n → Work n
  | 0, w => w
  | fuel + 1, w =>
      match w.pending with
      | [] => w
      | i :: todo => iterate p fuel (advance p w i todo)

theorem finishes {p : System n} (fuel : Nat) {w : Work n} (safe : Invariant p w)
    (enough : budget w ≤ fuel) :
    Invariant p (iterate p fuel w) ∧ (iterate p fuel w).pending = [] := by
  induction fuel generalizing w with
  | zero =>
      refine ⟨safe, ?_⟩
      change w.pending = []
      apply List.length_eq_zero_iff.mp
      unfold budget at enough
      omega
  | succ k ih =>
      cases queue : w.pending with
      | nil => simpa [iterate, queue] using And.intro safe queue
      | cons i todo =>
          have less := decreases safe queue
          have rest : budget (advance p w i todo) ≤ k := by omega
          simpa [iterate, queue] using ih (preserves safe queue) rest

def solve (p : System n) : Facts n :=
  (iterate p (budget (start n)) (start n)).facts

theorem exact_solution (p : System n) :
    transfer p (solve p) = solve p ∧ ∀ upper, closed p upper → below (solve p) upper := by
  obtain ⟨safe, empty⟩ := finishes (budget (start n)) (initial p) (Nat.le_refl _)
  exact ⟨exhausted safe empty, safe.least⟩


-- Finite derivations distinguish a genuine cause from a cycle that
-- only points to itself. A guard needs both premises.
inductive Cause (p : System n) : Expr n → Prop where
  | direct : Cause p (.flag true)
  | call (i : Fin n) : Cause p (p i) → Cause p (.read i)
  | left {a b} : Cause p a → Cause p (.either a b)
  | right {a b} : Cause p b → Cause p (.either a b)
  | join {a b} : Cause p a → Cause p b → Cause p (.both a b)

theorem cause_detected {p : System n} {e : Expr n} (h : Cause p e) :
    value (solve p) e = true := by
  induction h with
  | direct => rfl
  | call i _ ih =>
      have eq := congrFun (exact_solution p).1 i
      exact eq.symm.trans ih
  | left _ ih => simp [value, ih]
  | right _ ih => simp [value, ih]
  | join _ _ ha hb => simp [value, ha, hb]

theorem from_causes {p : System n} {s : Facts n}
    (witness : ∀ i, s i = true → Cause p (.read i)) (e : Expr n) :
    value s e = true → Cause p e := by
  induction e with
  | flag b =>
      cases b
      · exact fun h => by contradiction
      · exact fun _ => .direct
  | read i => exact witness i
  | either a b ia ib =>
      simp only [value, Bool.or_eq_true]
      exact fun h => h.elim (fun u => .left (ia u)) (fun u => .right (ib u))
  | both a b ia ib =>
      simp only [value, Bool.and_eq_true]
      exact fun h => .join (ia h.1) (ib h.2)

theorem causes_iff (p : System n) (e : Expr n) :
    value (solve p) e = true ↔ Cause p e := by
  classical
  let causes : Facts n := fun i => decide (Cause p (.read i))
  have written : ∀ i, causes i = true → Cause p (.read i) :=
    fun _ h => of_decide_eq_true h
  have closedCauses : closed p causes := by
    intro i hi
    exact decide_eq_true (.call i (from_causes written _ hi))
  exact ⟨from_causes (fun i h => written i ((exact_solution p).2 causes closedCauses i h)) e,
    cause_detected⟩

theorem effect_iff (p : System n) (resolve : Effects.Dependency → Expr n)
    (summary : Effects.Summary) :
    Effects.possible summary (fun d => value (solve p) (resolve d)) = true ↔
    Cause p (instantiate resolve summary) := by
  rw [← instantiate_value, causes_iff]

-- The first rule sees its receiver's method only after the second
-- rule becomes true. The third rule changes after that new read.
def selected (present : Bool) : System 4
  | 0 => .both (.read 1) (.read 2)
  | 1 => .flag true
  | 2 => .read 3
  | 3 => .flag present

def cycle (present : Bool) : System 2
  | 0 => .read 1
  | 1 => .either (.read 0) (.flag present)

theorem delayed : solve (selected true) 0 = true := by decide
theorem quiet : solve (selected false) 0 = false := by decide
theorem recursive : solve (cycle true) 0 = true := by decide
theorem ungrounded : solve (cycle false) 0 = false := by decide

end EffectSchedule
