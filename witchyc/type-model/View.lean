-- A view packages a loan and the selected implementation. The heap
-- identifies a loan by its slot and generation. A caller may retire a
-- slot while the method is suspended, so resumption needs a fresh check.
namespace View

structure Method where
  unique : Bool
  suspends : Bool
  deriving DecidableEq

structure Loan where
  slot : Nat
  generation : Nat
  unique : Bool
  deriving DecidableEq

structure Interface where
  traitId : Nat
  inputs : List Nat
  outputs : List (Nat × Nat)
  deriving DecidableEq

structure Witness where
  owner : Nat
  interface : Interface
  entries : List Method
  authority : Bool

structure Handle where
  loan : Loan
  witness : Witness

abbrev Heap := Nat → Option (Nat × Nat × Bool)

def valid (h : Heap) (v : Handle) : Bool :=
  h v.loan.slot == some (v.loan.generation, v.witness.owner, v.loan.unique)

def call (h : Heap) (v : Handle) (interface : Interface) (index : Nat) (quiet : Bool) : Option Loan :=
  if valid h v && !v.witness.authority && decide (v.witness.interface = interface) then
    match v.witness.entries[index]? with
    | some m => if (!m.unique || v.loan.unique) && (!quiet || !m.suspends) then some v.loan else none
    | none => none
  else none

theorem authorized (h : Heap) (v : Handle) (i : Interface) (k : Nat) (q : Bool) (l : Loan)
    (ok : call h v i k q = some l) :
    l = v.loan ∧ h l.slot = some (l.generation, v.witness.owner, l.unique) ∧
    v.witness.authority = false ∧ v.witness.interface = i ∧
    ∃ m, v.witness.entries[k]? = some m ∧ (m.unique = true → l.unique = true) ∧
      (q = true → m.suspends = false) := by
  cases entry : v.witness.entries[k]? with
  | none => simp [call, entry] at ok
  | some m =>
    simp [call, entry, valid] at ok
    grind

theorem stale (h : Heap) (v : Handle) (i : Interface) (k : Nat) (q : Bool)
    (gone : h v.loan.slot = none) : call h v i k q = none := by
  simp [call, valid, gone]

theorem mismatch (h : Heap) (v : Handle) (i : Interface) (k : Nat) (q : Bool)
    (different : v.witness.interface.inputs ≠ i.inputs ∨
                 v.witness.interface.outputs ≠ i.outputs) :
    call h v i k q = none := by
  cases ok : call h v i k q with
  | none => rfl
  | some l =>
    have eq := (authorized h v i k q l ok).2.2.2.1
    simp [eq] at different

-- On a shared view, unrelated mutable or suspending methods have
-- no bearing on this slot. In particular the caller cannot use a
-- quiet shared slot as evidence that every slot is available.
theorem shared_iff (h : Heap) (v : Handle) (k : Nat) (q : Bool) (m : Method)
    (live : valid h v = true) (safe : v.witness.authority = false)
    (shared : v.loan.unique = false) (entry : v.witness.entries[k]? = some m) :
    call h v v.witness.interface k q = some v.loan ↔
      m.unique = false ∧ (q = true → m.suspends = false) := by
  cases q <;> simp [call, live, safe, entry, shared]

end View
