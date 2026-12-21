-- Universality over the steps for which the receiver remains live.
namespace Lending

inductive Life where
  | step (index : Nat)
  | permanent
  deriving DecidableEq

def valid (live : Nat) : Life → Prop
  | .step i => i ≤ live
  | .permanent => False

-- The implementation head supplies a domain of accepted borrows.
inductive Head where
  | every
  | staticOnly
  deriving DecidableEq

def covers : Head → Life → Prop
  | .every, _ => True
  | .staticOnly, l => l = .permanent

def check (h : Head) : Bool := h == .every

theorem check_iff (live : Nat) (h : Head) :
    check h = true ↔ ∀ l, valid live l → covers h l := by
  cases h with
  | every => simp [check, covers]
  | staticOnly =>
    constructor
    · intro impossible
      contradiction
    · intro claim
      have impossible := claim (.step live) (Nat.le_refl live)
      cases impossible

theorem use_at {live : Nat} {h : Head} {l : Life}
    (ok : check h = true) (allowed : valid live l) : covers h l :=
  (check_iff live h).mp ok l allowed

-- Each rigid name introduced after this scope is excluded from its
-- assignments. A reference may use the rigid name inside the binder.
def outer (scope : Nat) (names : List Nat) : Bool :=
  names.all (· < scope)

theorem no_escape {scope fresh : Nat} {names : List Nat}
    (later : scope ≤ fresh) (ok : outer scope names = true) : fresh ∉ names := by
  intro found
  have small := (List.all_eq_true.mp ok) fresh found
  exact Nat.not_lt_of_ge later (of_decide_eq_true small)

end Lending
