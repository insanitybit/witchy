import Inherited

/- Discharge an already selected generic call from the caller's own
   bounds. Both closures include inherited heads. Equations are indexed
   by the declaring application, independently of which edge supplied
   a value. These inputs describe a single receiver. -/
namespace Forward
open Scope Premises Inherited

def Covers (f : Frame) (needs available : List Bound) : Prop :=
  ∀ b, Required f needs b → ∃ a, Required f available a ∧ a.head = b.head

def Fulfills (f : Frame) (d : Context) (u : Nat → Term) (needs available : List Bound) : Prop :=
  ∃ prior requests evidence,
    Solution f needs prior ∧
    Solution (frame f d u) (needs.map (clause u)) requests ∧
    Solution (frame f d u) available evidence ∧
    Covers (frame f d u) (needs.map (clause u)) available ∧
    ∀ e ∈ requests, e ∈ evidence

def discharge (f : Frame) (d : Context) (u : Nat → Term) (needs available : List Bound)
    (n : Nat) : Bool := Id.run do
  let caller := frame f d u
  let some prior := solve f needs n | return false
  let some evidence := solve caller available n | return false
  let some wanted := saturate f needs n | return false
  let some given := saturate caller available n | return false
  let requests := prior.map (equation u)
  return (wanted.all fun x => given.any fun y => decide (y.head = head u x.head)) &&
    requests.all (fun e => decide (e ∈ evidence))

variable {f : Frame} {d : Context} {u : Nat → Term} {needs available : List Bound}
  {n : Nat} {prior evidence : List Equation} {wanted given : List Bound}

theorem covers_iff (ok : ContextOK f d u)
    (base : ∀ x ∈ needs, Formed f x) (left : saturate f needs n = some wanted)
    (right : saturate (frame f d u) available n = some given) :
    (wanted.all fun x => given.any fun y => decide (y.head = head u x.head)) = true ↔
    Covers (frame f d u) (needs.map (clause u)) available := by
  simp only [List.all_eq_true, List.any_eq_true, decide_eq_true_eq,
    (saturated left).2, (saturated right).2]
  constructor
  · intro holds b hb
    obtain ⟨x, hx, rfl⟩ := (required_iff ok base).mp hb
    exact holds x hx
  · intro holds x hx
    exact holds _ ((required_iff ok base).mpr ⟨x, hx, rfl⟩)

theorem discharged_iff (ok : ContextOK f d u)
    (first : solve f needs n = some prior)
    (second : solve (frame f d u) available n = some evidence)
    (left : saturate f needs n = some wanted)
    (right : saturate (frame f d u) available n = some given) :
    discharge f d u needs available n = true ↔ Fulfills f d u needs available := by
  have formal := solve_sound first
  have caller := solve_sound second
  have base : ∀ x ∈ needs, Formed f x := fun x hx => formal.2.1 x (.written hx)
  simp only [discharge, first, second, left, right, Id.run, pure, Bool.and_eq_true,
    covers_iff ok base left right, List.all_eq_true, decide_eq_true_eq]
  constructor
  · rintro ⟨closed, supplied⟩
    -- A separately verified caller solution cannot supply two values
    -- for one projection. No further consistency premise is needed.
    have same : Consistent (prior.map (equation u)) :=
      fun x hx y hy => caller.2.2.2.2 x (supplied x hx) y (supplied y hy)
    exact ⟨_, _, _, formal, solution ok formal (agree_iff.mpr same), caller, closed, supplied⟩
  · rintro ⟨_, ys, supplied, _, after, actual, closed, provided⟩
    exact ⟨closed, fun e h => solution_subset (fun _ => Iff.rfl) actual caller e
      (provided e (requires_each ok formal after e h))⟩

theorem sound (ok : ContextOK f d u) (h : discharge f d u needs available n = true) :
    Fulfills f d u needs available := by
  cases a : solve f needs n with
  | none => simp [discharge, a] at h
  | some prior =>
    cases b : solve (frame f d u) available n with
    | none => simp [discharge, a, b] at h
    | some evidence =>
      cases c : saturate f needs n with
      | none => simp [discharge, a, b, c] at h
      | some wanted =>
        cases e : saturate (frame f d u) available n with
        | none => simp [discharge, a, b, c, e] at h
        | some given => exact (discharged_iff ok a b c e).mp h

theorem preserves (ok : ContextOK f d u) (h : discharge f d u needs available n = true)
    (first : solve f needs n = some prior) :
    ∃ ys, solve (frame f d u) (needs.map (clause u)) n = some ys ∧
      ∀ e, e ∈ ys ↔ e ∈ prior.map (equation u) := by
  obtain ⟨_, _, _, _, after, _⟩ := sound ok h
  have good := (compatible_iff ok (solve_sound first)).mpr ⟨_, after⟩
  obtain ⟨ys, done⟩ := solve_map ok first good
  exact ⟨ys, done, commuting ok first done⟩

end Forward
