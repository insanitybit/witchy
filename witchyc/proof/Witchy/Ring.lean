import Lean
namespace WitchyRing

def occupied (cap head length index : Nat) : Prop :=
  (head ≤ index ∧ index < head + length) ∨
  (head ≤ index + cap ∧ index + cap < head + length)

theorem pop_front_next (cap head length index : Nat)
    (_indexBound : index < cap) (lengthBound : length ≤ cap)
    (positive : 0 < length) (nextBound : head + 1 < cap) :
    (index ≠ head ∧ occupied cap head length index) ↔
    occupied cap (head + 1) (length - 1) index := by
  unfold occupied
  omega

theorem pop_front_wrap (cap head length index : Nat)
    (indexBound : index < cap) (lengthBound : length ≤ cap)
    (positive : 0 < length) (wrap : head + 1 = cap) :
    (index ≠ head ∧ occupied cap head length index) ↔
    occupied cap 0 (length - 1) index := by
  unfold occupied
  omega

theorem pop_front_cells_next {α : Type} (cells : Nat → Option α) (cap head length index : Nat)
    (indexBound : index < cap) (lengthBound : length ≤ cap)
    (positive : 0 < length) (nextBound : head + 1 < cap)
    (entry : (index < cap ∧ cells index ≠ none) ↔ occupied cap head length index) :
    (index < cap ∧ (if index = head then none else cells index) ≠ none) ↔
    occupied cap (head + 1) (length - 1) index := by
  rw [← pop_front_next cap head length index indexBound lengthBound positive nextBound]
  by_cases equal : index = head
  · simp [equal]
  · simp [equal, entry]

theorem pop_front_cells_wrap {α : Type} (cells : Nat → Option α) (cap head length index : Nat)
    (indexBound : index < cap) (lengthBound : length ≤ cap)
    (positive : 0 < length) (wrap : head + 1 = cap)
    (entry : (index < cap ∧ cells index ≠ none) ↔ occupied cap head length index) :
    (index < cap ∧ (if index = head then none else cells index) ≠ none) ↔
    occupied cap 0 (length - 1) index := by
  rw [← pop_front_wrap cap head length index indexBound lengthBound positive wrap]
  by_cases equal : index = head
  · simp [equal]
  · simp [equal, entry]

end WitchyRing
