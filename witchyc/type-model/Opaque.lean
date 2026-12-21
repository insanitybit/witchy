-- A declaration at one substitution names one abstract result. The public
-- key contains no representation. Producers supply resolved type and trait
-- identities. Correct implementation of those traits is a separate premise.
namespace OpaqueResult

structure Key where
  declaration : Nat
  arguments : List Nat
  deriving DecidableEq

structure Entry where
  key : Key
  hidden : Nat
  bounds : List Nat

structure Producer where
  result : Nat
  witnesses : List Nat

def accepts (e : Entry) (p : Producer) : Bool :=
  decide (p.result = e.hidden) && e.bounds.all fun b => p.witnesses.contains b

def publish (e : Entry) (ps : List Producer) : Option Key :=
  if !ps.isEmpty && ps.all (accepts e) then some e.key else none

theorem sound {e : Entry} {ps : List Producer} {k : Key}
    (ok : publish e ps = some k) :
    k = e.key ∧ ps ≠ [] ∧ ∀ p ∈ ps, p.result = e.hidden ∧
      ∀ b ∈ e.bounds, b ∈ p.witnesses := by
  unfold publish at ok
  split at ok
  · rename_i good
    simp [List.all_eq_true, accepts] at good
    exact ⟨(Option.some.inj ok).symm, good.1, good.2⟩
  · contradiction

theorem agree {e : Entry} {ps : List Producer} {k : Key}
    (ok : publish e ps = some k) {p q : Producer}
    (left : p ∈ ps) (right : q ∈ ps) : p.result = q.result :=
  ((sound ok).2.2 p left).1.trans ((sound ok).2.2 q right).1.symm

theorem distinct {e f : Entry} {ps qs : List Producer} {k : Key}
    (different : e.key ≠ f.key) (left : publish e ps = some k)
    (right : publish f qs = some k) : False :=
  different ((sound left).1.symm.trans (sound right).1)

example : publish ⟨⟨1, [2]⟩, 7, [3]⟩ [⟨7,[3]⟩, ⟨8,[3]⟩] = none := by decide
example : publish ⟨⟨1, [2]⟩, 7, [3]⟩ [⟨7,[]⟩] = none := by decide

end OpaqueResult
