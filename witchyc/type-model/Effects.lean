-- A summary for one effect. Each dependency identifies a method on
-- a parameter, including the substitutions at that call site.
namespace Effects

structure Dependency where
  parameter : Nat
  method : String
  arguments : List Nat
  deriving DecidableEq

structure Summary where
  direct : Bool
  via : List Dependency

def possible (s : Summary) (env : Dependency → Bool) : Bool :=
  s.direct || s.via.any env

def join (s t : Summary) : Summary :=
  ⟨s.direct || t.direct, s.via ++ t.via⟩

theorem join_possible (s t : Summary) (env : Dependency → Bool) :
    possible (join s t) env = (possible s env || possible t env) := by
  simp [join, possible, List.any_append, Bool.or_assoc, Bool.or_left_comm]

def apply (resolve : Dependency → Summary) (s : Summary) : Summary :=
  s.via.foldr (fun d rest => join (resolve d) rest) ⟨s.direct, []⟩

theorem substitution (resolve : Dependency → Summary) (s : Summary)
    (env : Dependency → Bool) :
    possible (apply resolve s) env = possible s (fun d => possible (resolve d) env) := by
  obtain ⟨direct, deps⟩ := s
  induction deps with
  | nil => simp [possible, apply]
  | cons d ds ih =>
    change possible (join (resolve d) (apply resolve ⟨direct, ds⟩)) env = _
    rw [join_possible, ih]
    simp [possible, Bool.or_assoc, Bool.or_left_comm]

def filter (quiet : Dependency → Bool) (s : Summary) : Summary :=
  ⟨s.direct, s.via.filter (fun d => !quiet d)⟩

theorem filter_sound (quiet env : Dependency → Bool) (s : Summary)
    (checked : ∀ d ∈ s.via, quiet d = true → env d = false) :
    possible (filter quiet s) env = possible s env := by
  apply Bool.eq_iff_iff.mpr
  simp only [filter, possible, Bool.or_eq_true, List.any_eq_true, List.mem_filter]
  constructor
  · rintro (h | ⟨d, ⟨hd, _⟩, he⟩)
    · exact Or.inl h
    · exact Or.inr ⟨d, hd, he⟩
  · rintro (h | ⟨d, hd, he⟩)
    · exact Or.inl h
    · have hq : quiet d ≠ true := fun h => by simp [checked d hd h] at he
      exact Or.inr ⟨d, ⟨hd, by simp [hq]⟩, he⟩

theorem filter_empty (s : Summary) :
    filter (fun _ => false) s = s := by
  cases s
  simp [filter]

end Effects
