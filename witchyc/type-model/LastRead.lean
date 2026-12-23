import EquationUse

/- One borrowed field and a finite continuation of reads and external
   changes. The validator scans the suffix for uses. Execution instead
   remembers whether a change has invalidated the returned address.
   Replacing a value with the same number still invalidates it. -/
namespace LastRead
open EquationUse

inductive Event where
  | read
  | update (x : Change)

def changes : List Event → List Change
  | [] => []
  | .read :: es => changes es
  | .update x :: es => x :: changes es

def reads : List Event → Nat
  | [] => 0
  | .read :: es => reads es + 1
  | .update _ :: es => reads es

/-- The flag is the liveness of this particular returned handle.
    The address can still hold a new value after invalidation. -/
def execute (address : Nat) (σ : Store) (valid : Bool) :
    List Event → Option (List Nat × Store)
  | [] => some ([], σ)
  | .read :: es => do
    if !valid then none else
      let v ← σ address
      let (vs, τ) ← execute address σ valid es
      return (v :: vs, τ)
  | .update x :: es =>
    execute address (perform σ x) (valid && decide (x.address ≠ address)) es

/-- A change to the borrowed field is allowed after the final read.
    The second component says whether the continuation reads at all. -/
def scan (address : Nat) : List Event → Bool × Bool
  | [] => (true, false)
  | .read :: es => ((scan address es).1, true)
  | .update x :: es =>
    let (ok, used) := scan address es
    (ok && (!used || decide (x.address ≠ address)), used)

variable {σ : Store} {a n : Nat} {es : List Event}

theorem unused (a : Nat) (es : List Event) :
    (scan a es).2 = false ↔ reads es = 0 := by
  induction es with
  | nil => simp [scan, reads]
  | cons x xs ih => cases x <;> simp [scan, reads, ih]

theorem invalid (σ : Store) (a : Nat) (es : List Event) :
    execute a σ false es =
      if reads es = 0 then some ([], run σ (changes es)) else none := by
  induction es generalizing σ with
  | nil => rfl
  | cons x xs ih =>
    cases x with
    | read => simp [execute, reads]
    | update y =>
      by_cases h : reads xs = 0 <;> simp [execute, reads, changes, ih, run, h]

theorem empty_scan (a : Nat) {es : List Event} (zero : reads es = 0) :
    scan a es = (true, false) := by
  induction es with
  | nil => rfl
  | cons x xs ih =>
    cases x with
    | read => simp [reads] at zero
    | update y => simp [scan, ih (by simpa [reads] using zero)]

theorem exact_execution (present : σ a = some n) (es : List Event) :
    execute a σ true es =
      if (scan a es).1 then some (List.replicate (reads es) n, run σ (changes es)) else none := by
  induction es generalizing σ with
  | nil => rfl
  | cons x xs ih =>
    cases x with
    | read =>
      cases h : (scan a xs).1 <;>
        simp [execute, present, ih present, scan, h, reads, changes, List.replicate_succ]
    | update y =>
      by_cases eq : y.address = a
      · by_cases empty : reads xs = 0
        · simp [execute, eq, invalid, empty, scan, empty_scan a empty, changes, reads, run]
        · have used : (scan a xs).2 = true := by
            cases h : (scan a xs).2
            · exact False.elim (empty ((unused a xs).mp h))
            · rfl
          simp [execute, eq, invalid, empty, scan, used]
      · have still : perform σ y a = some n := by simp [perform, eq, present]
        simp [execute, eq, ih still, scan, changes, reads, run]

theorem read_after_write (σ : Store) (x : Change) (before after : List Event)
    (hit : x.address = a) :
    execute a σ true (.update x :: (before ++ .read :: after)) = none := by
  have used : ∀ ys, reads (ys ++ .read :: after) ≠ 0 := by
    intro ys
    induction ys with
    | nil => simp [reads]
    | cons e es ih => cases e <;> simp [reads, ih]
  simp [execute, hit, invalid, used before]

theorem write_after_read (σ : Store) (a v : Nat) (x : Change) (present : σ a = some v) :
    execute a σ true [.read, .update x] = some ([v], perform σ x) := by
  simp [execute, present]

end LastRead
