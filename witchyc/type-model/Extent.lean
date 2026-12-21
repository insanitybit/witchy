-- An independent decision procedure for one inferred affine argument.
-- The caller and callee slots are distinct even when they have the same
-- source spelling. The enumeration below is only for the offline model.
namespace Extent

structure Line where
  factor : Nat
  offset : Nat
  deriving DecidableEq, Repr

def value (l : Line) (n : Nat) := l.factor * n + l.offset

structure Goal where
  formal : Line
  actual : Line
  callerMax : Nat
  calleeMax : Nat
  deriving DecidableEq, Repr

-- Every admissible caller size gives exactly the required length
-- without violating the callee's declared range.
def Works (g : Goal) (q : Line) : Prop :=
  ∀ m, m ≤ g.callerMax →
    value q m ≤ g.calleeMax ∧ value g.formal (value q m) = value g.actual m

def matchesLine (g : Goal) (q : Line) : Bool :=
  decide (g.formal.factor * q.factor = g.actual.factor ∧
          value g.formal q.offset = g.actual.offset ∧
          value q g.callerMax ≤ g.calleeMax)

theorem matches_sound {g : Goal} {q : Line} (h : matchesLine g q = true) :
    Works g q := by
  obtain ⟨slope, intercept, bound⟩ := of_decide_eq_true h
  intro m hm
  constructor
  · exact Nat.le_trans (Nat.add_le_add_right (Nat.mul_le_mul_left q.factor hm) _) bound
  · unfold value at *
    rw [Nat.mul_add, ← Nat.mul_assoc, slope, Nat.add_assoc, intercept]

theorem matches_complete {g : Goal} {q : Line} (h : Works g q)
    (more : 0 < g.callerMax) : matchesLine g q = true := by
  have zero := (h 0 (Nat.zero_le _)).2
  have one := (h 1 more).2
  simp only [value, Nat.mul_zero, Nat.zero_add, Nat.mul_one, Nat.mul_add] at zero one
  unfold matchesLine
  exact decide_eq_true ⟨by omega, zero, (h _ (Nat.le_refl _)).1⟩

theorem unique {g : Goal} {p q : Line} (pos : 0 < g.formal.factor)
    (more : 0 < g.callerMax) (a : Works g p) (b : Works g q) : p = q := by
  have eq : ∀ i, i ≤ g.callerMax → value p i = value q i := by
    intro i hi
    exact Nat.mul_left_cancel pos (Nat.add_right_cancel ((a i hi).2.trans (b i hi).2.symm))
  have zero := eq 0 (Nat.zero_le _)
  have one := eq 1 more
  cases p
  cases q
  simp [value] at zero one
  simp [zero] at one
  simp [zero, one]

def choices (g : Goal) : List Line :=
  (List.range (g.actual.factor + 1)).flatMap fun k =>
    (List.range (g.actual.offset + 1)).map fun b => ⟨k, b⟩

def solve (g : Goal) := (choices g).find? (matchesLine g)

theorem solve_iff {g : Goal} (q : Line) (pos : 0 < g.formal.factor)
    (more : 0 < g.callerMax) : solve g = some q ↔ Works g q := by
  constructor
  · exact fun h => matches_sound (List.find?_some h)
  · intro h
    have ok := matches_complete h more
    obtain ⟨slope, intercept, _⟩ := of_decide_eq_true ok
    have member : q ∈ choices g := by
      have k := Nat.le_mul_of_pos_left q.factor pos
      have b := Nat.le_mul_of_pos_left q.offset pos
      unfold value at intercept
      exact List.mem_flatMap.mpr ⟨q.factor, List.mem_range.mpr (by omega),
        List.mem_map.mpr ⟨q.offset, List.mem_range.mpr (by omega), rfl⟩⟩
    cases e : solve g with
    | none => exact False.elim ((List.find?_eq_none.mp e) q member ok)
    | some p => exact congrArg some (unique pos more (matches_sound (List.find?_some e)) h)

theorem reject_iff {g : Goal} (pos : 0 < g.formal.factor)
    (more : 0 < g.callerMax) : solve g = none ↔ ¬∃ q, Works g q := by
  constructor
  · rintro bad ⟨q,h⟩
    rw [(solve_iff q pos more).mpr h] at bad
    contradiction
  · intro absent
    cases e : solve g with
    | none => rfl
    | some q => exact False.elim (absent ⟨q, (solve_iff q pos more).mp e⟩)

-- A substitution transports the exact interval of admissible indices.
-- It cannot change the element, the access rights or the loan origin.
structure ArrayView where
  element : Nat
  writable : Bool
  origin : Nat
  length : Nat
  deriving DecidableEq, Repr

def view (head : ArrayView) (length : Nat) := { head with length }

theorem same_view {g : Goal} {q : Line} (h : solve g = some q)
    (m : Nat) (hm : m ≤ g.callerMax) (a : ArrayView) :
    view a (value g.formal (value q m)) = view a (value g.actual m) := by
  rw [(matches_sound (List.find?_some h) m hm).2]

theorem index_safe {g : Goal} {q : Line} (h : solve g = some q)
    (m i : Nat) (hm : m ≤ g.callerMax) (hi : i < value g.formal (value q m)) :
    i < value g.actual m := by
  rwa [← (matches_sound (List.find?_some h) m hm).2]

def entry (a b c d : Nat) : String :=
  let outcome := match solve ⟨⟨a,b⟩, ⟨c,d⟩, 10, 24⟩ with
    | none => "reject"
    | some q => s!"{q.factor} {q.offset}"
  s!"extent-v1 {a} {b} {c} {d} {outcome}"

def expected : List String := Id.run do
  let mut output := []
  for a in [1:5] do
    for b in [1:5] do
      for c in [1:7] do
        for d in [1:5] do
          output := entry a b c d :: output
  return output.reverse

def validate (lines : List String) : Bool := decide (lines = expected)

theorem validate_iff (lines : List String) : validate lines = true ↔ lines = expected := by
  exact decide_eq_true_iff

end Extent

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected extent evidence")
  let lines ← IO.FS.lines file
  if !Extent.validate lines.toList then
    throw (IO.userError "invalid extent transcript")
  IO.println s!"extent-v1 {lines.size} comparisons agree"
