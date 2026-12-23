/- Value reads of fixed arrays. Store includes the trace and any trap
   information. An index can change the store before returning or trapping.
   Layout supplies a selector at each valid index. The size is fixed, so
   validity does not depend on a value's contents. -/
namespace IndexOrder

structure Step (σ α : Type) where
  index : σ → Option Nat × σ
  select : Nat → Option (α → α)
  quiet : Bool

variable {σ α : Type}

def Valid (a : Step σ α) : Prop :=
  a.quiet = true → ∀ s i t, a.index s = (some i, t) → t = s

def Sound (path : List (Step σ α)) : Prop := ∀ a ∈ path, Valid a

-- The abstract read has already copied the value before the first index.
-- An invalid index stops the path before evaluating any further indices.
def saved : List (Step σ α) → α → σ → Option α × σ
  | [], v, s => (some v, s)
  | a :: rest, v, s =>
    match a.index s with
    | (none, t) => (none, t)
    | (some i, t) =>
      match a.select i with
      | none => (none, t)
      | some f => saved rest (f v) t

-- Keep the address through a prefix, then take one copy of the subarray.
-- A place used for a loan or store keeps its address through the last index.
def address : List (Step σ α) → (σ → α) → σ → Option (σ → α) × σ
  | [], get, s => (some get, s)
  | a :: rest, get, s =>
    match a.index s with
    | (none, t) => (none, t)
    | (some i, t) =>
      match a.select i with
      | none => (none, t)
      | some f => address rest (f ∘ get) t

def read (pre post : List (Step σ α)) (get : σ → α) (s : σ) : Option α × σ :=
  match address pre get s with
  | (none, t) => (none, t)
  | (some field, t) => saved post (field t) t

def delay (path : List (Step σ α)) (get : σ → α) (s : σ) :=
  read (path.takeWhile Step.quiet) (path.dropWhile Step.quiet) get s

theorem split_correct {pre : List (Step σ α)}
    (stable : Sound pre) (quiet : ∀ a ∈ pre, a.quiet = true)
    (post : List (Step σ α)) (get : σ → α) (s : σ) :
    read pre post get s = saved (pre ++ post) (get s) s := by
  induction pre generalizing get s with
  | nil => rfl
  | cons a rest ih =>
    have tail : Sound rest := fun b hb => stable b (List.mem_cons_of_mem a hb)
    have pureTail : ∀ b ∈ rest, b.quiet = true :=
      fun b hb => quiet b (List.mem_cons_of_mem a hb)
    rcases he : a.index s with ⟨_ | i, t⟩
    · simp only [read, address, he, List.cons_append, saved]
    · have eq := stable a (by simp) (quiet a (by simp)) s i t he
      subst t
      cases hs : a.select i with
      | none => simp only [read, address, he, hs, List.cons_append, saved]
      | some f =>
        simpa only [read, address, he, hs, List.cons_append, saved, Function.comp_apply]
          using ih tail pureTail (f ∘ get) s

theorem prefix_quiet (path : List (Step σ α)) :
    ∀ a ∈ path.takeWhile Step.quiet, a.quiet = true := by
  induction path with
  | nil => simp
  | cons a rest ih =>
    by_cases h : a.quiet = true
    · simp only [List.takeWhile_cons_of_pos h, List.mem_cons]
      rintro _ (rfl | hb)
      · exact h
      · exact ih _ hb
    · simp [h]

theorem delayed_correct (path : List (Step σ α)) (sound : Sound path)
    (get : σ → α) (s : σ) : delay path get s = saved path (get s) s := by
  have stable : Sound (path.takeWhile Step.quiet) := by
    intro a ha
    apply sound
    have both := List.mem_append_left (path.dropWhile Step.quiet) ha
    rwa [List.takeWhile_append_dropWhile] at both
  simpa only [delay, List.takeWhile_append_dropWhile] using
    split_correct stable (prefix_quiet path) (path.dropWhile Step.quiet) get s

theorem continue_correct {β : Type} (path : List (Step σ α)) (sound : Sound path)
    (get : σ → α) (s : σ) (k : Option α × σ → β) :
    k (delay path get s) = k (saved path (get s) s) :=
  congrArg k (delayed_correct path sound get s)

theorem index_trap (a : Step σ α) (s t : σ) (h : a.index s = (none, t))
    (v : α) (rest : List (Step σ α)) : saved (a :: rest) v s = (none, t) := by
  simp only [saved, h]

theorem out_of_bounds (a : Step σ α) (s t : σ) (i : Nat)
    (h : a.index s = (some i, t)) (bad : a.select i = none)
    (v : α) (rest : List (Step σ α)) : saved (a :: rest) v s = (none, t) := by
  simp only [saved, h, bad]

-- Completing a prefix once, retaining its view, then resolving the suffix
-- preserves all side effects and traps, including the store at an early exit.
def staged (pre post : List (Step σ α)) (get : σ → α) (s : σ) :=
  match address pre get s with
  | (none, t) => (none, t)
  | (some field, t) => address post field t

theorem staged_correct (pre post : List (Step σ α)) (get : σ → α) (s : σ) :
    staged pre post get s = address (pre ++ post) get s := by
  induction pre generalizing get s with
  | nil => rfl
  | cons a rest ih =>
    rcases he : a.index s with ⟨_ | i, t⟩
    · simp only [staged, address, he, List.cons_append]
    · cases hs : a.select i with
      | none => simp only [staged, address, he, hs, List.cons_append]
      | some f =>
        simpa only [staged, address, he, hs, List.cons_append] using ih (f ∘ get) t

theorem prefix_trap (pre post : List (Step σ α)) (get : σ → α) (s t : σ)
    (h : address pre get s = (none, t)) : address (pre ++ post) get s = (none, t) := by
  rw [← staged_correct]
  simp only [staged, h]

theorem prefix_resume (pre post : List (Step σ α)) (get view : σ → α) (s t : σ)
    (h : address pre get s = (some view, t)) :
    address (pre ++ post) get s = address post view t := by
  rw [← staged_correct]
  simp only [staged, h]

theorem use_address {β : Type} (pre post : List (Step σ α)) (get : σ → α) (s : σ)
    (k : Option (σ → α) × σ → β) :
    k (staged pre post get s) = k (address (pre ++ post) get s) :=
  congrArg k (staged_correct pre post get s)

-- Observe one selected cell. The write happens before the index returns.
def writeIndex (x : Nat) : Step Nat Nat :=
  ⟨fun _ => (some 1, x), fun i => if i = 1 then some id else none, false⟩

theorem before_write (old new : Nat) :
    delay [writeIndex new] id old = (some old, new) := by rfl

theorem after_write (old new : Nat) :
    read [writeIndex new] [] id old = (some new, new) := by rfl

theorem late_load_changes_result (old new : Nat) (h : old ≠ new) :
    delay [writeIndex new] id old ≠ read [writeIndex new] [] id old := by
  rw [before_write, after_write]
  exact fun eq => h (Option.some.inj (congrArg Prod.fst eq))

theorem mislabelled (new : Nat) :
    ¬ Valid {writeIndex new with quiet := true} := by
  intro h
  have bad : new = new + 1 := h rfl (new + 1) 1 new rfl
  exact Nat.ne_of_lt (Nat.lt_succ_self new) bad

end IndexOrder
