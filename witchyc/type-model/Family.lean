-- The receiver and trait inputs select the equation. Its type and
-- scalar binders belong to a separate ordered telescope.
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
  | packet (inner : Ty) (enabled : Bool) (count : Nat)
  deriving DecidableEq

inductive Term where
  | param (index : Nat)
  | array (element : Term) (index : Nat)
  | box (inner : Term)
  | packet (inner : Term) (enabled count : Nat)

inductive SortKey where
  | element | width | flag
  deriving DecidableEq

inductive Arg where
  | element (value : Ty)
  | width (n : Nat)
  | flag (b : Bool)

def kind : Arg → SortKey
  | .element _ => .element
  | .width _ => .width
  | .flag _ => .flag

abbrev Args := List Arg

def element (args : Args) (i : Nat) : Option Ty := do
  let .element t ← args[i]? | none
  return t

def width (args : Args) (i : Nat) : Option Nat := do
  let .width n ← args[i]? | none
  return n

def flag (args : Args) (i : Nat) : Option Bool := do
  let .flag b ← args[i]? | none
  return b

def eval (args : Args) : Term → Option Ty
  | .param i => element args i
  | .array t i => do
    let element ← eval args t
    let n ← width args i
    return .array element n
  | .box t => Ty.box <$> eval args t
  | .packet t b i => do return .packet (← eval args t) (← flag args b) (← width args i)

-- A derivation names the input of the correct sort at each occurrence.
inductive Gives (args : Args) : Term → Ty → Prop
  | param {i t} (found : element args i = some t) : Gives args (.param i) t
  | array {body t i n} (inner : Gives args body t) (found : width args i = some n) :
      Gives args (.array body i) (.array t n)
  | box {body t} (inner : Gives args body t) : Gives args (.box body) (.box t)

  | packet {body t b i v n} (inner : Gives args body t) (on : flag args b = some v)
      (found : width args i = some n) : Gives args (.packet body b i) (.packet t v n)

theorem sound {args : Args} {expr : Term} {result : Ty}
    (ok : eval args expr = some result) : Gives args expr result := by
  induction expr generalizing result with
  | param => exact .param ok
  | array t i ih =>
    cases hv : eval args t with
    | none => simp [eval, hv] at ok
    | some v =>
      cases hn : width args i with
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

  | packet t b i ih =>
    cases hv : eval args t with
    | none => simp [eval, hv] at ok
    | some v =>
      cases hf : flag args b with
      | none => simp [eval, hv, hf] at ok
      | some f =>
        cases hn : width args i with
        | none => simp [eval, hv, hf, hn] at ok
        | some n =>
          simp [eval, hv, hf, hn] at ok
          subst result
          exact .packet (ih hv) hf hn

theorem complete {args : Args} {expr : Term} {result : Ty}
    (derivation : Gives args expr result) : eval args expr = some result := by
  induction derivation with
  | param found => exact found
  | array _ found ih => simp [eval, ih, found]
  | box _ ih => simp [eval, ih]
  | packet _ on found ih => simp [eval, ih, on, found]

theorem unique {args : Args} {expr : Term} {x y : Ty}
    (left : Gives args expr x) (right : Gives args expr y) : x = y :=
  Option.some.inj ((complete left).symm.trans (complete right))

-- These checks depend solely on the ordered kinds. Every input of
-- those kinds supplies the positions the equation reads.
def checks (k : List SortKey) : Term → Prop
  | .param i => k[i]? = some .element
  | .array t i => checks k t ∧ k[i]? = some .width
  | .box t => checks k t
  | .packet t b i => checks k t ∧ k[b]? = some .flag ∧ k[i]? = some .width

theorem total {args : Args} {k : List SortKey} {expr : Term}
    (inputs : args.map kind = k) (valid : checks k expr) : ∃ t, Gives args expr t := by
  subst k
  have length (i : Nat) (h : (args.map kind)[i]? = some .width) : ∃ n, width args i = some n := by
    rw [List.getElem?_map] at h
    cases hi : args[i]? with
    | none => simp [hi] at h
    | some arg =>
      cases arg with
      | width n => exact ⟨n, by simp [width, hi]⟩
      | _ => simp [hi, kind] at h
  induction expr with
  | param i =>
    simp only [checks, List.getElem?_map] at valid
    cases hi : args[i]? with
    | none => simp [hi] at valid
    | some arg =>
      cases arg with
      | element t => exact ⟨t, .param (by simp [element, hi])⟩
      | _ => simp [hi, kind] at valid
  | box _ ih =>
    obtain ⟨t, ht⟩ := ih valid
    exact ⟨_, .box ht⟩
  | array _ i ih =>
    obtain ⟨t, ht⟩ := ih valid.1
    obtain ⟨n, hn⟩ := length i valid.2
    exact ⟨_, .array ht hn⟩
  | packet _ b i ih =>
    obtain ⟨t, ht⟩ := ih valid.1
    obtain ⟨n, hn⟩ := length i valid.2.2
    have hb := valid.2.1
    rw [List.getElem?_map] at hb
    cases hi : args[b]? with
    | none => simp [hi] at hb
    | some arg =>
      cases arg with
      | flag v => exact ⟨_, .packet (v := v) ht (by simp [flag, hi]) hn⟩
      | _ => simp [hi, kind] at hb

def project (lookup : Head → Option Term) (head : Head) (k : List SortKey) (args : Args) : Option Ty :=
  if args.map kind = k then (lookup head).bind (eval args) else none

theorem selected {lookup : Head → Option Term} {head : Head} {k : List SortKey} {args : Args} {ty : Ty}
    (ok : project lookup head k args = some ty) :
    args.map kind = k ∧ ∃ term, lookup head = some term ∧ Gives args term ty := by
  unfold project at ok
  split at ok
  · obtain ⟨term, found, result⟩ := Option.bind_eq_some_iff.mp ok
    exact ⟨by assumption, term, found, sound result⟩
  · contradiction

theorem separate_lengths (t : Ty) (m n : Nat) (different : m ≠ n) :
    eval [.element t,.width m] (.array (.param 0) 1) ≠ eval [.element t,.width n] (.array (.param 0) 1) := by
  simp [eval, element, width, different]

example : eval [.element (.scalar 8),.width 16] (.box (.array (.param 0) 1)) =
    some (.box (.array (.scalar 8) 16)) := by decide
example : eval [.element (.scalar 8), .flag true] (.array (.param 0) 1) = none := by decide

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

example : lend [.element (.scalar 64), .width 2] (.array (.param 0) 1) ⟨1,0⟩ =
    some (⟨1,0⟩, .array (.scalar 64) 2) := by decide

end Family

open Family

def main : IO Unit := do
  let array := Term.array (.param 0) 1
  let lookup (head : Head) := match head.receiver with
    | 0 => resolve array (.chosen (some array))
    | 1 => resolve array (.chosen (some (Term.box array)))
    | 2 => resolve array (.chosen none)
    | _ => resolve array .unknown
  for (id, policy) in [(0, "Inline"), (1, "Heap"), (2, "Defaulted")] do
    for length in [16, 64] do
      let some answer := project lookup ⟨0,id,[]⟩ [.element, .width] [.element (.scalar 64), .width length]
        | throw (IO.userError "missing family equation")
      let (boxed, inner) := match answer with
        | .box t => (true, t)
        | t => (false, t)
      let .array (.scalar 64) width := inner
        | throw (IO.userError "invalid storage representation")
      IO.println s!"projection-v1 family {policy} U64 {width} {boxed}"

  let terms : Args := [.flag true, .element (.scalar 64), .width 7]
  let lookup (_ : Head) := some (Term.packet (.param 1) 0 2)
  let bound : List SortKey := [.flag, .element, .width]
  for x in [0,1,2] do
    for y in [0,1,2] do
      for z in [0,1,2] do
        let args := [terms[x]?.getD (.width 0), terms[y]?.getD (.width 0), terms[z]?.getD (.width 0)]
        let value := project lookup ⟨1,0,[]⟩ bound args
        let ok := value == some (.packet (.scalar 64) true 7)
        IO.println s!"projection-v1 ordered {x}{y}{z} {ok}"
