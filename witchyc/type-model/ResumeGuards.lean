/- A statement may step a child task. Its site count concerns only
   resumption of the enclosing task. The store can include an event
   trace, suspended frames and outstanding cleanup obligations. -/
namespace ResumeGuards

inductive Phase where
  | normal
  | seeking (site : Nat)
  deriving DecidableEq, Repr

inductive State (σ : Type) where
  | active (phase : Phase) (store : σ)
  | left (store : σ)
  deriving DecidableEq, Repr

structure Statement (σ : Type) where
  sites : Nat
  act : Phase → σ → State σ

variable {σ : Type}

-- A control transfer exits the current sequence. Its destination
-- (an enclosing loop, a caller or a trap) is part of the store.
def apply (a : Statement σ) : State σ → State σ
  | .left s => .left s
  | .active p s => a.act p s

def allows (first width : Nat) : Phase → Bool
  | .normal => true
  | .seeking i => decide (first ≤ i ∧ i < first + width)

def guarded (first : Nat) (a : Statement σ) : State σ → State σ
  | .left s => .left s
  | .active p s => if allows first a.sites p then a.act p s else .active p s

def run (first : Nat) : List (Statement σ) → State σ → State σ
  | [], s => s
  | a :: rest, s => run (first + a.sites) rest (guarded first a s)

def plain : List (Statement σ) → State σ → State σ
  | [], s => s
  | a :: rest, s => plain rest (apply a s)

def entered : State σ → Prop
  | .left _ | .active .normal _ => True
  | .active (.seeking _) _ => False

def Sound (a : Statement σ) : Prop :=
  a.sites = 0 → ∀ s, entered (a.act .normal s)

def Valid (xs : List (Statement σ)) : Prop := ∀ a ∈ xs, Sound a

def join (a b : Statement σ) : Statement σ :=
  ⟨a.sites + b.sites, fun p s => apply b (a.act p s)⟩

def appendFront (a : Statement σ) : List (Statement σ) → List (Statement σ)
  | [] => [a]
  | b :: bs => if a.sites = 0 ∧ b.sites = 0 then join a b :: bs else a :: b :: bs

def compact : List (Statement σ) → List (Statement σ)
  | [] => []
  | x :: xs => appendFront x (compact xs)

theorem zero_never_selected (first i : Nat) : allows first 0 (.seeking i) = false := by
  simp only [allows, Nat.add_zero, decide_eq_false_iff_not]
  omega

theorem entered_apply {a : Statement σ} (valid : Sound a) (zero : a.sites = 0)
    {s : State σ} (ok : entered s) : entered (apply a s) := by
  cases s with
  | left => trivial
  | active p s =>
    cases p with
    | normal => exact valid zero s
    | seeking => exact False.elim ok

theorem entered_guard (first : Nat) (a : Statement σ)
    {s : State σ} (ok : entered s) : guarded first a s = apply a s := by
  cases s with
  | left => rfl
  | active p s =>
    cases p with
    | normal => rfl
    | seeking => exact False.elim ok

-- Once a subtree with no site is entered, the remaining inner
-- guards have no effect. This includes abrupt exits.
theorem plain_block {xs : List (Statement σ)} (h : Valid xs)
    (empty : ∀ x ∈ xs, x.sites = 0) (first : Nat) (s : State σ) (ok : entered s) :
    run first xs s = plain xs s ∧ entered (plain xs s) := by
  induction xs generalizing first s with
  | nil => exact ⟨rfl, ok⟩
  | cons x xs ih =>
    have next := entered_apply (h x (by simp)) (empty x (by simp)) ok
    rw [run, plain, entered_guard first x ok]
    exact ih (fun a mem => h a (by simp [mem])) (fun a mem => empty a (by simp [mem])) _ _ next

theorem join_sound {a b : Statement σ} (ha : Sound a) (hb : Sound b) :
    Sound (join a b) := by
  intro z s
  change a.sites + b.sites = 0 at z
  exact entered_apply hb (by omega) (ha (by omega) s)

theorem join_guard {a b : Statement σ} (ha : Sound a)
    (za : a.sites = 0) (zb : b.sites = 0) (first : Nat) (s : State σ) :
    guarded first (join a b) s = guarded (first + a.sites) b (guarded first a s) := by
  cases s with
  | left => rfl
  | active p s =>
    cases p with
    | normal => exact (entered_guard _ b (ha za s)).symm
    | seeking i => simp [guarded, join, za, zb, zero_never_selected]

theorem valid_front {a : Statement σ} (ha : Sound a) {xs : List (Statement σ)}
    (h : Valid xs) : Valid (appendFront a xs) := by
  cases xs with
  | nil => simpa [Valid, appendFront] using ha
  | cons b bs =>
    simp only [Valid, List.forall_mem_cons] at h
    rw [appendFront]
    split
    · exact List.forall_mem_cons.mpr ⟨join_sound ha h.1, h.2⟩
    · exact List.forall_mem_cons.mpr ⟨ha, List.forall_mem_cons.mpr h⟩

theorem valid_compact {xs : List (Statement σ)} (h : Valid xs) : Valid (compact xs) := by
  induction xs with
  | nil => exact h
  | cons a xs ih =>
    exact valid_front (h a (by simp)) (ih (fun x mem => h x (by simp [mem])))

theorem run_front {a : Statement σ} (ha : Sound a) (xs : List (Statement σ))
    (first : Nat) (s : State σ) :
    run first (appendFront a xs) s = run (first + a.sites) xs (guarded first a s) := by
  cases xs with
  | nil => rfl
  | cons b bs =>
    rw [appendFront]
    split
    · rename_i z
      rw [run, run, join_guard ha z.1 z.2]
      simp [join, Nat.add_assoc]
    · rfl

theorem compact_correct {xs : List (Statement σ)} (h : Valid xs)
    (first : Nat) (s : State σ) : run first (compact xs) s = run first xs s := by
  induction xs generalizing first s with
  | nil => rfl
  | cons a xs ih =>
    rw [compact, run_front (h a (by simp)), run]
    exact ih (fun x mem => h x (by simp [mem])) _ _

-- Keep site numbers after a group, including all later calls.
def widths (xs : List (Statement σ)) : List Nat :=
  (xs.map Statement.sites).filter (· != 0)

theorem same_sites (xs : List (Statement σ)) : widths (compact xs) = widths xs := by
  induction xs with
  | nil => rfl
  | cons a xs ih =>
    have step (ys : List (Statement σ)) : widths (appendFront a ys) = widths (a :: ys) := by
      cases ys with
      | nil => rfl
      | cons b bs =>
        rw [appendFront]
        split
        · rename_i z
          simp [widths, join, z.1, z.2]
        · rfl
    rw [compact, step]
    simp [widths, List.filter_cons] at ih ⊢
    rw [ih]

-- Counting a phase-changing action as site free would be unsound.
def bad : Statement Nat := ⟨0, fun _ s => .active (.seeking 1) s⟩
def increment : Statement Nat := ⟨0, fun p s => .active p (s + 1)⟩

theorem counterexample : ¬ Sound bad ∧
    run 0 (compact [bad, increment]) (.active .normal 0) ≠
    run 0 [bad, increment] (.active .normal 0) := by
  exact ⟨fun h => h rfl 0, by decide⟩

end ResumeGuards
