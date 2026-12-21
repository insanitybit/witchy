-- The receiver and trait inputs select the equation. Its type and
-- length binders belong to a separate telescope.
namespace Family

structure Head where
  owner : Nat
  receiver : Nat
  inputs : List Nat
  deriving DecidableEq

inductive Ty where
  | scalar (name : Nat)
  | array (element : Ty) (length : Nat)
  | box (inner : Ty)
  deriving DecidableEq

inductive Term where
  | param (index : Nat)
  | array (element : Term) (index : Nat)
  | box (inner : Term)

structure Args where
  types : List Ty
  lengths : List Nat

def eval (args : Args) : Term → Option Ty
  | .param i => args.types[i]?
  | .array t i => do
    let element ← eval args t
    let n ← args.lengths[i]?
    return .array element n
  | .box t => Ty.box <$> eval args t

-- A derivation names the input of the correct sort at each occurrence.
inductive Gives (args : Args) : Term → Ty → Prop
  | param {i t} (found : args.types[i]? = some t) : Gives args (.param i) t
  | array {body t i n} (inner : Gives args body t) (found : args.lengths[i]? = some n) :
      Gives args (.array body i) (.array t n)
  | box {body t} (inner : Gives args body t) : Gives args (.box body) (.box t)

theorem sound {args : Args} {expr : Term} {result : Ty}
    (ok : eval args expr = some result) : Gives args expr result := by
  induction expr generalizing result with
  | param => exact .param ok
  | array t i ih =>
    cases hv : eval args t with
    | none => simp [eval, hv] at ok
    | some v =>
      cases hn : args.lengths[i]? with
      | none => simp [eval, hv, hn] at ok
      | some n =>
        simp [eval, hv, hn] at ok
        subst result
        exact .array (ih hv) hn
  | box t ih =>
    cases hv : eval args t with
    | none => simp [eval, hv] at ok
    | some v =>
      simp [eval, hv] at ok
      subst result
      exact .box (ih hv)

theorem complete {args : Args} {expr : Term} {result : Ty}
    (derivation : Gives args expr result) : eval args expr = some result := by
  induction derivation with
  | param found => exact found
  | array _ found ih => simp [eval, ih, found]
  | box _ ih => simp [eval, ih]

theorem unique {args : Args} {expr : Term} {x y : Ty}
    (left : Gives args expr x) (right : Gives args expr y) : x = y :=
  Option.some.inj ((complete left).symm.trans (complete right))

def project (lookup : Head → Option Term) (head : Head) (args : Args) : Option Ty :=
  (lookup head).bind (eval args)

theorem selected {lookup : Head → Option Term} {head : Head} {args : Args} {ty : Ty}
    (ok : project lookup head args = some ty) :
    ∃ term, lookup head = some term ∧ Gives args term ty := by
  obtain ⟨term, found, result⟩ := Option.bind_eq_some_iff.mp ok
  exact ⟨term, found, sound result⟩

theorem separate_lengths (t : Ty) (m n : Nat) (different : m ≠ n) :
    eval ⟨[t],[m]⟩ (.array (.param 0) 0) ≠ eval ⟨[t],[n]⟩ (.array (.param 0) 0) := by
  simp [eval, different]

example : eval ⟨[.scalar 8],[16]⟩ (.box (.array (.param 0) 0)) =
    some (.box (.array (.scalar 8) 16)) := by decide
example : eval ⟨[.scalar 8],[]⟩ (.array (.param 0) 0) = none := by decide

inductive Selection where
  | unknown
  | chosen (equation : Option Term)

def resolve (fallback : Term) : Selection → Option Term
  | .unknown => none
  | .chosen override => some (override.getD fallback)

theorem default_origin {fallback : Term} {choice : Selection} {args : Args} {ty : Ty}
    (ok : (resolve fallback choice).bind (eval args) = some ty) :
    (choice = .chosen none ∧ Gives args fallback ty) ∨
    ∃ term, choice = .chosen (some term) ∧ Gives args term ty := by
  cases choice with
  | unknown => contradiction
  | chosen override =>
    cases override with
    | none => exact .inl ⟨rfl, sound ok⟩
    | some term => exact .inr ⟨term, rfl, sound ok⟩

example : resolve (.param 0) .unknown = none := rfl

-- The selected equation gives a representation. Its occurrence
-- supplies the lifetime. Two occurrences may share the first and
-- must still retain their own input origins.
structure Loan where
  scope : Nat
  input : Nat
  deriving DecidableEq

def lend (args : Args) (expr : Term) (origin : Loan) : Option (Loan × Ty) :=
  (eval args expr).map (fun t => (origin, t))

theorem origin_iff {args : Args} {expr : Term} {input output : Loan} {ty : Ty} :
    lend args expr input = some (output, ty) ↔ input = output ∧ Gives args expr ty := by
  constructor
  · unfold lend
    cases h : eval args expr with
    | none => simp
    | some t =>
      intro eq
      obtain ⟨rfl, rfl⟩ := Prod.mk.inj (Option.some.inj eq)
      exact ⟨rfl, sound h⟩
  · rintro ⟨rfl, derivation⟩
    simp [lend, complete derivation]

theorem no_exchange {args : Args} {expr : Term} {x y : Loan} {ty : Ty}
    (different : x ≠ y) : lend args expr x ≠ some (y, ty) := by
  intro success
  exact different (origin_iff.mp success).1

example : lend ⟨[.scalar 64], [2]⟩ (.array (.param 0) 0) ⟨1,0⟩ =
    some (⟨1,0⟩, .array (.scalar 64) 2) := by decide

end Family

open Family

def main : IO Unit := do
  let array := Term.array (.param 0) 0
  let lookup (head : Head) := match head.receiver with
    | 0 => resolve array (.chosen (some array))
    | 1 => resolve array (.chosen (some (Term.box array)))
    | 2 => resolve array (.chosen none)
    | _ => resolve array .unknown
  for (id, policy) in [(0, "Inline"), (1, "Heap"), (2, "Defaulted")] do
    for length in [16, 64] do
      let some answer := project lookup ⟨0,id,[]⟩ ⟨[.scalar 64],[length]⟩
        | throw (IO.userError "missing family equation")
      let (boxed, inner) := match answer with
        | .box t => (true, t)
        | t => (false, t)
      let .array (.scalar 64) width := inner
        | throw (IO.userError "invalid storage representation")
      IO.println s!"projection-v1 family {policy} U64 {width} {boxed}"
