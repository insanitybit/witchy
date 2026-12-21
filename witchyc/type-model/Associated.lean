-- Const projections are keyed by the complete head and item. The
-- checker can have evidence before selection. An omitted definition
-- is known only after an implementation has been selected.
namespace Associated

structure Key where
  scope : Nat
  receiver : Nat
  traitId : Nat
  inputs : List Nat
  item : Nat
  deriving DecidableEq

inductive Kind where
  | size | flag
  deriving DecidableEq

inductive Value where
  | size (n : UInt64)
  | flag (b : Bool)
  deriving DecidableEq

def kind : Value → Kind
  | .size _ => .size
  | .flag _ => .flag

structure Decl where
  expected : Kind
  fallback : Option Value

inductive Selection where
  | pending
  | selected (definition : Option Value)

def valid (d : Decl) (v : Value) := kind v = d.expected

def agree (premise : Option Value) (v : Value) : Prop :=
  premise = none ∨ premise = some v

instance (premise : Option Value) (v : Value) : Decidable (agree premise v) := by
  unfold agree
  infer_instance

def chosen (d : Decl) (s : Selection) (premise : Option Value) : Option Value :=
  match s with
  | .pending => premise
  | .selected none => d.fallback
  | .selected (some v) => some v

def read (d : Decl) (s : Selection) (premise : Option Value) : Option Value :=
  match chosen d s premise with
  | none => none
  | some v => if kind v = d.expected ∧ agree premise v then some v else none

theorem read_iff (d : Decl) (s : Selection) (premise : Option Value) (v : Value) :
    read d s premise = some v ↔ chosen d s premise = some v ∧ valid d v ∧ agree premise v := by
  unfold read valid
  cases h : chosen d s premise with
  | none => simp
  | some w => simp; grind

theorem symbolic (d : Decl) : read d .pending none = none := rfl

theorem override (d : Decl) (a b : Value) (e : Option Value)
    (h : read d (.selected (some a)) e = some b) : a = b := by
  exact Option.some.inj ((read_iff ..).mp h).1

theorem stable (d : Decl) (s : Selection) (e : Option Value) (a b : Value)
    (bound : read d .pending e = some a)
    (applied : read d s e = some b) : a = b := by
  have premise : e = some a := ((read_iff ..).mp bound).1
  have fits := ((read_iff ..).mp applied).2.2
  simp [agree, premise] at fits
  exact fits

structure Env where
  decl : Key → Decl
  selection : Key → Selection
  evidence : Key → Option Value

def project (env : Env) (key : Key) : Option Value :=
  read (env.decl key) (env.selection key) (env.evidence key)

theorem local_change (env : Env) (atKey other : Key) (s : Selection)
    (different : other ≠ atKey) :
    project { env with selection := fun k => if k = atKey then s else env.selection k } other =
      project env other := by
  simp [project, different]

end Associated
