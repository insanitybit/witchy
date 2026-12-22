import Projection

/- A method signature may need just one associated type. A body that
   calls a method on D needs the outputs named by its result and
   parameters. Its slots have their own declaration order and scope.
   One reader returns a scalar from a copyable pair. Its optional second
   argument reads the other component before invoking the reader.
   Every available body is checked generically. -/
namespace Method
open Witchy

inductive Field where
  | key
  | spare
  deriving DecidableEq, Repr

def Field.label : Field → String
  | .key => "Key"
  | .spare => "Spare"

def Field.other : Field → Field
  | .key => .spare
  | .spare => .key

inductive Kind where
  | u64
  | flag
  deriving DecidableEq, Repr

def Kind.label : Kind → String
  | .u64 => "U64"
  | .flag => "Bool"

inductive Value where
  | number (n : UInt64)
  | boolean (b : Bool)

def Value.kind : Value → Kind
  | .number _ => .u64
  | .boolean _ => .flag

structure Provider where
  receiver : String
  body : Option Field
  deriving DecidableEq, Repr

structure Source where
  receiver : String
  catalog : List Provider
  defaultBody : Option Field
  required : Field
  observed : Field
  shape : Field → Kind
  swapped : Bool
  takesOther : Bool

def Source.layout (s : Source) : List Field :=
  if s.swapped then [.spare, .key] else [.key, .spare]

def Source.demand (s : Source) : List Field :=
  s.layout.filter fun f => decide (f = s.required ∨ (s.takesOther = true ∧ f = s.required.other))

theorem demand_iff (s : Source) (f : Field) :
    f ∈ s.demand ↔ f = s.required ∨ (s.takesOther = true ∧ f = s.required.other) := by
  have member : f ∈ s.layout := by
    cases f <;> cases h : s.swapped <;> simp [Source.layout, h]
  simp [Source.demand, member]

def Source.matches (s : Source) : List Provider :=
  s.catalog.filter fun p => decide (p.receiver = s.receiver)

def Source.choose (s : Source) (p : Provider) : Option Field :=
  p.body.orElse fun _ => s.defaultBody

def Source.equations (s : Source) : List Equation :=
  s.layout.map fun f => ⟨.scalar "Pair", ⟨"Side", []⟩, f.label, .scalar (s.shape f).label⟩

def read (s : Source) (f : Field) : Option Term :=
  walk s.equations (.scalar "Pair") [(⟨"Side", []⟩, f.label)]

theorem read_exact (s : Source) (f : Field) :
    read s f = some (.scalar (s.shape f).label) := by
  cases f <;> cases h : s.swapped <;>
    simp [read, walk, resolve, Source.equations, Source.layout, h, matchesQuery, Field.label]

def materialize (s : Source) (f : Field) : Field × Term :=
  (f, .scalar (s.shape f).label)

theorem output_path (s : Source) (f : Field) :
    Path s.equations (.scalar "Pair") [(⟨"Side", []⟩, f.label)] (materialize s f).2 :=
  walk_sound (read_exact s f)

structure Trace where
  provider : Provider
  action : Field
  argument : Option Field
  slots : List (Field × Term)
  result : Kind
  deriving DecidableEq, Repr

/-- Implementation selection, body checking and the two substitutions.
    Compare the projected fields before instantiating their kinds. -/
def elaborate (s : Source) : Option Trace :=
  match s.matches with
  | [p] =>
    match s.choose p with
    | some action =>
      if action = s.required ∧ s.observed = s.required ∧
          (s.defaultBody = none ∨ s.defaultBody = some s.required) then
        some ⟨p, action, if s.takesOther then some action.other else none,
              s.demand.map (materialize s), s.shape action⟩
      else none
    | none => none
  | _ => none

/-- This fragment executes the selected reader on an actual value.
    Projection ordinals have their declaration meaning even when both
    components have the same run-time type. -/
def invoke (t : Trace) (row : Field → Value) : Value :=
  match t.action with
  | .key => row .key
  | .spare => row .spare

structure Fulfills (s : Source) (t : Trace) : Prop where
  declared : t.provider ∈ s.catalog
  receiver : t.provider.receiver = s.receiver
  unique : ∀ p ∈ s.catalog, p.receiver = s.receiver → p = t.provider
  selected : s.choose t.provider = some t.action
  defaultValid : ∀ f, s.defaultBody = some f → f = s.required
  contract : t.action = s.required ∧ s.observed = s.required
  auxiliary : t.argument = if s.takesOther then some s.required.other else none
  order : t.slots.map Prod.fst = s.demand
  derivable : ∀ x ∈ t.slots,
    Path s.equations (.scalar "Pair") [(⟨"Side", []⟩, x.1.label)] x.2
  returns : ∀ row, (∀ f, (row f : Value).kind = s.shape f) →
    invoke t row = row s.required ∧ (invoke t row).kind = t.result ∧
    t.result = s.shape s.observed

theorem sound {s : Source} {t : Trace} (ok : elaborate s = some t) : Fulfills s t := by
  unfold elaborate at ok
  split at ok <;> try contradiction
  next p onlyOne =>
    split at ok <;> try contradiction
    next action selected =>
      split at ok <;> try contradiction
      next h =>
        rcases h with ⟨ha,hc,hd⟩
        cases ok
        have inList : p ∈ s.matches := by simp [onlyOne]
        obtain ⟨declared, receiver⟩ := List.mem_filter.mp inList
        refine ⟨declared, of_decide_eq_true receiver, ?_, selected, ?_, ⟨ha,hc⟩, ?_, ?_, ?_, ?_⟩
        · intro q hq hr
          have hit : q ∈ s.matches := List.mem_filter.mpr ⟨hq, decide_eq_true hr⟩
          simpa [onlyOne] using hit
        · intro f hf
          rcases hd with absent | present
          · simp [absent] at hf
          · simpa [present] using hf.symm
        · simp [ha]
        · simp [materialize, Function.comp_def]
        · intro x hx
          obtain ⟨f, _, rfl⟩ := List.mem_map.mp hx
          exact output_path s f
        · intro row typed
          cases action <;> simp [invoke, typed, hc, ← ha]

theorem demanded {s : Source} {t : Trace} (h : Fulfills s t) (f : Field) :
    f ∈ t.slots.map Prod.fst ↔ f = t.action ∨ t.argument = some f := by
  rw [h.order, demand_iff, h.auxiliary, h.contract.1]
  cases s.takesOther <;> simp [eq_comm]

theorem argument_valid {s : Source} {t : Trace} (h : Fulfills s t)
    (f : Field) (actual : t.argument = some f) (row : Field → Value)
    (typed : ∀ x, (row x).kind = s.shape x) :
    f = t.action.other ∧ (row f).kind = s.shape t.action.other := by
  rw [h.auxiliary] at actual
  split at actual
  · cases Option.some.inj actual
    simp [typed, h.contract.1]
  · contradiction

def check (s : Source) (t : Trace) : Bool :=
  decide (elaborate s = some t)

theorem checked {s : Source} {t : Trace} (valid : check s t = true) : Fulfills s t :=
  sound (of_decide_eq_true valid)

theorem deterministic {s : Source} {a b : Trace}
    (x : check s a = true) (y : check s b = true) : a = b := by
  have ax : elaborate s = some a := of_decide_eq_true x
  have by' : elaborate s = some b := of_decide_eq_true y
  exact Option.some.inj (ax.symm.trans by')

-- Reconstruct the source family independently. Changing one reference
-- in the generic body or the caller must fail even for equal scalars.
def exampleSource (n : Nat) : Source :=
  let bit (i : Nat) := n / i % 2 == 1
  let kind (i : Nat) : Kind := if bit i then .flag else .u64
  let requested (flip : Bool) : Field := if bit 8 != flip then .spare else .key
  let mode := n / 16 % 3
  let change := n / 48 % 3
  let actual := if mode == 1 then none else some (requested (change == 1))
  let inherited := if mode == 0 then none else some (requested (mode == 1 && change == 1))
  { receiver := "Picker", catalog := [⟨"Picker", actual⟩], defaultBody := inherited
    required := requested false, observed := requested (change == 2)
    shape := fun f => match f with | .key => kind 1 | .spare => kind 2
    swapped := bit 4, takesOther := decide (144 ≤ n) }

/-- Version 2 fixes the scopes (interface, wrapper and optionally
    default). Position zero is the first argument in that scope. -/
def evidence (n : Nat) (s : Source) (t : Trace) : List String :=
  let tag := "method-v2 " ++ toString n
  let items (start : Nat) := t.slots.zipIdx.map fun ((f, _), i) =>
    s!"{start}.Side.{f.label}={start + i + 1}"
  let args := String.intercalate "," (t.slots.map fun (_, ty) => atom ty)
  let pair := "Pair<" ++ (s.shape .key).label ++ "," ++ (s.shape .spare).label ++ ">,"
  let iface := "Pick.choose:1.Side." ++ s.required.label ++ "=2"
  let wrapper := t.provider.receiver ++ ".choose:" ++ String.intercalate "," (items 0) ++ ":" ++ pair ++ args
  let inherited := if t.provider.body.isSome then "-" else
    "Pick#choose:" ++ String.intercalate "," (items 1) ++ ":" ++ t.provider.receiver ++ "," ++ pair ++ args
  let reader (field : Field) (kind : Kind) :=
    let (name, ordinal) := match field with
      | .key => ("key", "0")
      | .spare => ("spare", "1")
    "Pair." ++ name ++ ":" ++ (s.shape .key).label ++ "," ++ (s.shape .spare).label ++ ":" ++ ordinal ++ ":" ++ kind.label
  let input := match t.argument with
    | none => "-"
    | some f => reader f (s.shape f)
  [s!"{tag} call {iface} {wrapper}", s!"{tag} body {inherited} {input} {reader t.action t.result}"]

def validate (n : Nat) (s : Source) (lines : List String) : Bool :=
  match elaborate s with
  | some t => decide (lines = evidence n s t)
  | none => decide (lines = [s!"method-v2 {n} reject"])

theorem accepted {n : Nat} {s : Source} {lines : List String}
    (ok : validate n s lines = true) (positive : lines.length = 2) :
    ∃ t, lines = evidence n s t ∧ Fulfills s t := by
  unfold validate at ok
  split at ok
  next t he => exact ⟨t, of_decide_eq_true ok, sound he⟩
  next =>
    have only := of_decide_eq_true ok
    simp [only] at positive

theorem rejected {n : Nat} {s : Source} {lines : List String}
    (ok : validate n s lines = true) (negative : lines.length = 1) : elaborate s = none := by
  unfold validate at ok
  split at ok
  next t he =>
    have only := of_decide_eq_true ok
    simp [only, evidence] at negative
  next he => exact he

#guard (elaborate {exampleSource 0 with catalog := []}).isNone
#guard (elaborate {exampleSource 0 with catalog := [⟨"Picker", some .key⟩, ⟨"Picker", some .spare⟩]}).isNone
#guard (elaborate {exampleSource 0 with defaultBody := some .spare}).isNone
#guard (elaborate (exampleSource 48)).isNone
#guard (elaborate (exampleSource 96)).isNone
#guard !validate 0 (exampleSource 0) ["method-v2 0 reject"]
#guard !validate 48 (exampleSource 48) ["method-v1 48 reject"]

end Method

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected method-v2 evidence")
  let mut lines := (← IO.FS.readFile file).splitOn "\n"
  let mut count := 0
  for n in [:288] do
    let width := if lines.head? == some s!"method-v2 {n} reject" then 1 else 2
    if !Method.validate n (Method.exampleSource n) (lines.take width) then
      throw (IO.userError s!"method-v2 mismatch at case {n}")
    if width == 2 then count := count + 1
    lines := lines.drop width
  if lines != [""] then throw (IO.userError "trailing or unterminated method evidence")
  IO.println s!"method-v2 288 comparisons agree ({count} bodies, {288 - count} refusals)"
