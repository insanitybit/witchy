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

-- Bounds on a size transfer only at the same application. Endpoints
-- come from checked U64 literals. The valuation gives sizes to keys.
structure RangeFact where
  key : Key
  lo : Nat
  hi : Nat

def holds (sizes : Key → Nat) (fact : RangeFact) : Prop :=
  fact.lo ≤ sizes fact.key ∧ sizes fact.key ≤ fact.hi

def covers (known wanted : RangeFact) : Bool :=
  decide (known.key = wanted.key ∧ wanted.lo ≤ known.lo ∧ known.hi ≤ wanted.hi)

theorem transfer (sizes : Key → Nat) (known wanted : RangeFact)
    (validGiven : holds sizes known) (ok : covers known wanted = true) :
    holds sizes wanted := by
  simp [covers] at ok
  unfold holds at *
  rw [← ok.1]
  exact ⟨Nat.le_trans ok.2.1 validGiven.1, Nat.le_trans validGiven.2 ok.2.2⟩

theorem foreign_input (known wanted : RangeFact)
    (different : known.key.inputs ≠ wanted.key.inputs) :
    covers known wanted = false := by
  have ne : known.key ≠ wanted.key := fun h => different (congrArg Key.inputs h)
  simp [covers, ne]

def trial (seed : Nat) : Bool :=
  let head : Key := ⟨0, 0, 0, [seed % 2], 0⟩
  let need := { head with inputs := [seed / 2 % 2] }
  let lo := if seed / 4 % 2 == 0 then 1 else 2
  let hi := if seed / 8 % 2 == 0 then 4 else 5
  covers ⟨head, lo, hi⟩ ⟨need, 2, 4⟩

-- A length projection omits the element type. Two arrays with
-- different elements can instantiate the same const parameter.
structure ArrayShape where
  element : Nat
  length : Key

def acceptsPair (known : RangeFact) (left right : ArrayShape) (lo hi : Nat) : Bool :=
  decide (left.length = right.length) && covers known ⟨left.length, lo, hi⟩

-- Use an arbitrary realization of the keys, not just the endpoints
-- tested below. The size the callee receives describes both arguments.
theorem pair_sound (sizes : Key → Nat) (known : RangeFact) (left right : ArrayShape)
    (lo hi : Nat) (validGiven : holds sizes known)
    (ok : acceptsPair known left right lo hi = true) :
    ∃ n, sizes left.length = n ∧ sizes right.length = n ∧ lo ≤ n ∧ n ≤ hi := by
  simp only [acceptsPair, Bool.and_eq_true, decide_eq_true_eq] at ok
  exact ⟨_, rfl, congrArg sizes ok.1.symm, transfer sizes known _ validGiven ok.2⟩

theorem pair_identity (known : RangeFact) (left right : ArrayShape) (lo hi : Nat)
    (ok : acceptsPair known left right lo hi = true) :
    known.key = left.length ∧ left.length = right.length := by
  simp [acceptsPair, covers] at ok
  exact ⟨ok.2.1, ok.1⟩

def dimensionTrial (seed : Nat) : Bool :=
  let first : Key := ⟨0, 0, 0, [seed % 2], 0⟩
  let second : Key := ⟨0, seed / 32 % 2, 0, [seed / 2 % 2], 0⟩
  let a : ArrayShape := ⟨8, first⟩
  let b : ArrayShape := ⟨if seed / 64 % 2 == 0 then 64 else 16, second⟩
  acceptsPair ⟨first, 1 + seed / 4 % 2, 4 + seed / 8 % 2⟩ a b 2 4

-- A clause promising the same projected scalar that the body reads.
-- Compare keys before any choice of impl or default. Countermodels in
-- the reverse direction are typed valuations of independent keys.
def sameScalar (claimed returned : Key) : Bool := decide (claimed = returned)

def distinguished : Kind → Bool → Value
  | .size, b => .size (if b then 1 else 0)
  | .flag, b => .flag b

theorem clause_exact (family : Kind) (claimed returned : Key) :
    sameScalar claimed returned = true ↔
      ∀ v : Key → Value, (∀ k, kind (v k) = family) → v returned = v claimed := by
  simp only [sameScalar, decide_eq_true_eq]
  constructor
  · rintro rfl _ _
    rfl
  intro h
  by_cases ne : claimed = returned
  · exact ne
  let values := fun k => distinguished family (decide (claimed = k))
  have typed : ∀ k, kind (values k) = family := by
    intro k
    cases family <;> rfl
  have eq := h values typed
  cases family <;> simp [values, ne, distinguished] at eq

theorem clause_selected (env : Env) (claimed returned : Key) (v : Value)
    (same : sameScalar claimed returned = true) (body : project env returned = some v) :
    project env claimed = some v ∧ kind v = (env.decl claimed).expected ∧
      agree (env.evidence claimed) v := by
  simp [sameScalar] at same
  subst returned
  have found := (read_iff _ _ _ _).mp body
  exact ⟨body, found.2⟩

def trialKey (n : Nat) : Key :=
  ⟨0, 1 + n % 2, n / 2 % 2, [n / 4 % 2], n / 8 % 2⟩

def printKey (key : Key) : String :=
  let head := if key.traitId == 0 then "Left" else "Right"
  let input := if key.inputs == [0] then "p0.0" else "Bool"
  let item := if key.item == 0 then "X" else "Y"
  s!"p{key.scope}.{key.receiver} {head} {input} {item}"

def clauseTrial (seed : Nat) : String :=
  let claimed := trialKey (seed % 16)
  let returned := trialKey (seed / 16 % 16)
  let family := if seed / 256 % 2 == 0 then "U64" else "Bool"
  s!"clause-v1 {seed} {family} {printKey claimed} {printKey returned} {sameScalar claimed returned}"

end Associated

def main : IO Unit := do
  for seed in [:32] do
    IO.println s!"constant-v1 {seed} {Associated.trial seed}"
  for seed in [:128] do
    IO.println s!"dimension-v1 {seed} {Associated.dimensionTrial seed}"
  for seed in [:1024] do
    IO.println (Associated.clauseTrial seed)
