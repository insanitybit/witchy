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

namespace Borrowed

inductive Mode where
  | shared | unique
  deriving DecidableEq

/-- Index zero denotes the lifetime introduced by this equation.
    The type and scalar indices range over the family's own arguments. -/
structure Equation where
  region : Nat
  mode : Mode
  element : Nat
  length : Option Nat
  deriving DecidableEq

def Equation.term (e : Equation) : Term :=
  match e.length with
  | none => .param e.element
  | some n => .array (.param e.element) n

def Admits (copy : Bool) (k : List SortKey) (e : Equation) : Prop :=
  e.region = 0 ∧ (copy = true → e.mode = .shared) ∧
  k[e.element]? = some .element ∧ ∀ n, e.length = some n → k[n]? = some .width

def valid (copy : Bool) (k : List SortKey) (e : Equation) : Bool :=
  e.region == 0 && (!copy || e.mode == .shared) && k[e.element]? == some .element &&
    match e.length with
    | none => true
    | some n => k[n]? == some .width

theorem valid_iff {copy : Bool} {k : List SortKey} {e : Equation} :
    valid copy k e = true ↔ Admits copy k e := by
  obtain ⟨r, m, i, n⟩ := e
  cases copy <;> cases n <;> simp [Admits, valid, and_assoc]

theorem checked {copy : Bool} {k : List SortKey} {e : Equation}
    (h : Admits copy k e) : checks k e.term := by
  unfold Equation.term
  split
  · exact h.2.2.1
  next n len => exact ⟨h.2.2.1, h.2.2.2 n len⟩

inductive Choice where
  | abstract
  | selected (explicit : Option Equation)
  deriving DecidableEq

/-- The declaration is checked even if every known impl overrides it.
    A generic caller with no selected impl cannot choose its default. -/
def select (copy : Bool) (k : List SortKey) (fallback : Equation) : Choice → Option Equation
  | .abstract => none
  | .selected impl =>
    let eq := impl.getD fallback
    if valid copy k fallback && valid copy k eq then some eq else none

theorem select_iff {copy : Bool} {k : List SortKey} {fallback e : Equation} {c : Choice} :
    select copy k fallback c = some e ↔
    Admits copy k fallback ∧ Admits copy k e ∧
      ((c = .selected none ∧ e = fallback) ∨ c = .selected (some e)) := by
  simp only [← valid_iff]
  cases c with
  | abstract => simp [select]
  | selected impl =>
    cases impl <;> simp [select] <;> grind

theorem unique_requires_move {k : List SortKey} {copy : Bool} {fallback e : Equation}
    {c : Choice} (h : select copy k fallback c = some e) (u : e.mode = .unique) :
    copy = false := by
  have legal := (select_iff.mp h).2.1.2.1
  cases copy <;> simp_all

structure Result where
  origin : Loan
  mode : Mode
  body : Ty
  deriving DecidableEq

def apply (e : Equation) (args : Args) (loan : Loan) : Option Result :=
  (lend args e.term loan).map fun (l, t) => ⟨l, e.mode, t⟩

theorem apply_iff {args : Args} {e : Equation} {loan : Loan} {r : Result} :
    apply e args loan = some r ↔
      r.origin = loan ∧ r.mode = e.mode ∧ Gives args e.term r.body := by
  obtain ⟨l, m, t⟩ := r
  cases h : lend args e.term loan with
  | none =>
    simp [apply, h]
    exact fun heq _ g => by cases heq; rw [origin_iff.mpr ⟨rfl, g⟩] at h; contradiction
  | some p =>
    obtain ⟨o, ty⟩ := p
    have ⟨heq, got⟩ := origin_iff.mp h
    subst o
    simp [apply, h]
    constructor
    · rintro ⟨rfl, rfl, rfl⟩
      exact ⟨rfl, rfl, got⟩
    · rintro ⟨rfl, rfl, other⟩
      exact ⟨rfl, rfl, unique got other⟩

/-- For every argument list of the declared kinds, the selected
    equation supplies one result with the permission and input loan
    of that occurrence. The representation may be shared between uses. -/
theorem application_total {args : Args} {copy : Bool} {k : List SortKey}
    {fallback e : Equation} {c : Choice} (loan : Loan)
    (selected : select copy k fallback c = some e) (inputs : args.map kind = k) :
    ∃ r, apply e args loan = some r ∧ r.origin = loan ∧ r.mode = e.mode ∧
      ∀ other, apply e args loan = some other → r = other := by
  have ok := (select_iff.mp selected).2.1
  obtain ⟨ty, g⟩ := total inputs (checked ok)
  have h : apply e args loan = some ⟨loan, e.mode, ty⟩ := apply_iff.mpr ⟨rfl, rfl, g⟩
  exact ⟨_, h, rfl, rfl, fun _ q => Option.some.inj (h.symm.trans q)⟩

/-- A signature can mention an inner position without borrowing that
    input's storage. When the shared element type must be static, each
    such position supplies an empty list of local loans at the call. -/
structure Sources where
  own : List Nat
  inner : List Nat
  static : List Nat

def Sources.instantiate (s : Sources) (outer stored : Nat → List Loan) : List Loan :=
  s.own.flatMap outer ++ s.inner.flatMap stored

theorem static_payload {s : Sources} {outer stored : Nat → List Loan}
    (bound : ∀ i ∈ s.inner, i ∈ s.static) (checked : ∀ i ∈ s.static, stored i = []) :
    s.instantiate outer stored = s.own.flatMap outer := by
  have empty : s.inner.flatMap stored = [] := by
    apply List.eq_nil_iff_forall_not_mem.mpr
    intro l h
    obtain ⟨i, member, inside⟩ := List.mem_flatMap.mp h
    rw [checked i (bound i member)] at inside
    contradiction
  simp [Sources.instantiate, empty]

structure Input where
  slot : Nat
  region : Nat
  element : Nat

/-- A borrowed array has one lifetime for its storage and an inner
    position for the element. Both arguments in the grid have the
    same element parameter bounded by 'static. -/
def sources (xs : List Input) (region element : Nat) : Sources :=
  let storage := xs.filter (fun x => x.region == region)
  let contents := xs.filter (fun x => x.element == element)
  ⟨storage.map Input.slot, contents.map Input.slot, contents.map Input.slot⟩

theorem matching_storage {xs : List Input} {region element i : Nat} :
    i ∈ (sources xs region element).own ↔
      ∃ x ∈ xs, x.region = region ∧ x.slot = i := by
  simp [sources, and_assoc]

theorem local_sources {xs : List Input} {region element : Nat} {outer stored : Nat → List Loan}
    (checked : ∀ i ∈ (sources xs region element).static, stored i = []) :
    (sources xs region element).instantiate outer stored =
      ((xs.filter (fun x => x.region == region)).map Input.slot).flatMap outer :=
  static_payload (fun _ h => h) checked

private def listText (xs : List Nat) := String.intercalate "," (xs.map toString)

def window (seed : Nat) : String := Id.run do
  let label := s!"window-v1 {seed}"
  let test := seed / 48
  let route := seed / 16 % 3
  let defaultMode := if seed / 8 % 2 = 0 then Mode.shared else Mode.unique
  let elem := if seed / 4 % 2 = 0 then 64 else 1
  let width := 2 + seed / 2 % 2
  let index := seed % 2
  let (i, j) := if test = 6 then (1, 0) else (0, 1)
  let args := if test = 6 then [Arg.width width, .element (.scalar elem)]
              else [.element (.scalar elem), .width width]
  let fallback : Equation := ⟨if test = 2 then 1 else 0, defaultMode, i, some j⟩
  let declared := match route with
    | 0 => defaultMode
    | 1 => Mode.shared
    | _ => Mode.unique
  let change : Equation := ⟨if test = 3 then 1 else 0, declared, i, some j⟩
  let explicit := if route = 0 ∧ test ≠ 3 then none else some change
  let some e := select (test == 1) (args.map kind) fallback (.selected explicit)
    | return label ++ " reject equation"
  let signature := if test ≠ 4 then declared else
    match declared with | .shared => Mode.unique | .unique => Mode.shared
  if signature ≠ e.mode then return label ++ " reject method"
  let x : Input := ⟨1, 0, 0⟩
  let y : Input := ⟨2, if test = 7 then 0 else 1, 0⟩
  let requested := if index = 0 then x else y
  let source := if test = 5 then (if index = 0 then y else x) else requested
  let inputs := sources [x,y] requested.region requested.element
  let some ⟨input, mode, .array (.scalar t) n⟩ := apply e args ⟨0,source.slot⟩
    | return label ++ " invalid equation"
  if input.input ∉ inputs.own then return label ++ " reject origin"
  let access := match mode with | .shared => "shared" | .unique => "unique"
  let scalar := if t = 64 then "U64" else "Bool"
  return s!"{label} accept {access} {scalar} {n} own={listText inputs.own} inner={listText inputs.inner} static={listText inputs.static}"

#guard window 0 = "window-v1 0 accept shared U64 2 own=1 inner=1,2 static=1,2"
#guard window 39 = "window-v1 39 accept unique Bool 3 own=2 inner=1,2 static=1,2"
#guard window 80 = "window-v1 80 reject equation"
#guard window 120 = "window-v1 120 reject equation"
#guard window 192 = "window-v1 192 reject method"
#guard window 240 = "window-v1 240 reject origin"

end Borrowed

end Family

open Family

def main (args : List String) : IO Unit := do
  if let [file] := args then
    let rows ← IO.FS.lines file
    unless rows.size = 384 do throw (IO.userError "wrong window-v1 count")
    let mut accepted := 0
    for i in [:rows.size] do
      let expected := Borrowed.window i
      unless rows[i]! == expected do
        throw (IO.userError s!"window-v1 mismatch at {i}, expected {expected}, found {rows[i]!}")
      if expected.contains " accept " then accepted := accepted + 1
    IO.println s!"window-v1 {rows.size} comparisons agree ({accepted} accepted, {rows.size - accepted} refused)"
    return
  unless args.isEmpty do throw (IO.userError "expected a window transcript or no arguments")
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
