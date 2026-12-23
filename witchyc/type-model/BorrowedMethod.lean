import ClosedRead
import LastRead

/- A static method returns a shared reference to a scalar field of
   one input. Its trait determines the lifetime argument at a call.
   Check the body before actual inputs can collapse two distinct
   formal lifetimes. The continuation then uses concrete addresses,
   so even an alias introduced by a forwarder can invalidate a loan. -/
namespace BorrowedMethod
open Scope Lending EquationScope NestedOrigin EquationUse LastRead

variable {n : Nat}
abbrev Slot (n : Nat) := Fin n
abbrev Arguments (n : Nat) := Slot n → Nat
abbrev Forwarder (n : Nat) := Slot n → Slot n

-- Caller to callee, each forwarder can reorder or duplicate arguments.
def pass (args : Arguments n) : List (Forwarder n) → Arguments n
  | [] => args
  | f :: fs => pass (args ∘ f) fs

-- A result requirement travels in the other direction.
def origin (i : Slot n) : List (Forwarder n) → Slot n
  | [] => i
  | f :: fs => f (origin i fs)

theorem pass_origin (args : Arguments n) (fs : List (Forwarder n)) (i : Slot n) :
    pass args fs i = args (origin i fs) := by
  induction fs generalizing args with
  | nil => rfl
  | cons f fs ih => exact ih (args ∘ f)

structure Body (n : Nat) where
  field : Slot n
  declared : Life
  promise : Life
  equation : Equation

def call (slot : Slot n) (b : Body n) : Call :=
  ⟨b.equation, [.step slot.val], fun _ => .step slot.val, [],
    ⟨.step b.field.val, []⟩, ⟨b.declared, []⟩, ⟨b.promise, []⟩, ⟨.step slot.val, []⟩⟩

-- The only source of a nonpermanent loan in the equation is its
-- single parameter. A receiver containing another loan is excluded.
def bodyOK (slot : Slot n) (b : Body n) : Bool :=
  b.equation.header.isEmpty && EquationUse.check (call slot b)

variable {slot : Slot n} {b : Body n}

theorem body_slot (ok : bodyOK slot b = true) : b.field = slot := by
  -- No relation between independent input lifetimes is available.
  -- One world distinguishing all of them suffices.
  let distinct : World := fun i t => i = t
  have model : Models distinct (call slot b).bounds := by
    intro x y mem
    simp [call] at mem
  have h := EquationUse.safe model (Bool.and_eq_true_iff.mp ok).2
  exact Fin.ext (h.1 slot.val (by exact rfl))

theorem body_scope (ok : bodyOK slot b = true) :
    WellFormed b.equation ∧ b.equation.header = [] ∧ b.equation.arity = 1 ∧
    [b.promise] = b.equation.occurrences.map (occurrence (fun _ => .step slot.val)) := by
  simp only [bodyOK, EquationUse.check, Bool.and_eq_true] at ok
  obtain ⟨formed,count,positions⟩ := origins_chosen ok.2.1.1.1
  exact ⟨formed, by simpa using ok.1, count.symm, positions⟩

-- Inclusion in an independently quantified input for every world
-- forces this origin, even when two arguments later share an address.
theorem independent {idx : Nat} {r : Life}
    (all : ∀ w, Contains w (.step idx) r) : r = .step idx := by
  cases r with
  | permanent => exact False.elim (all (fun _ _ => False) 0 trivial)
  | step j =>
    have same : idx = j := all (fun i t => i = t) j rfl
    rw [same]

theorem declared_origin (ok : bodyOK slot b = true) :
    b.declared = .step slot.val ∧ b.promise = .step slot.val := by
  have chain := fun w => EquationUse.contract (w := w) (c := call slot b)
    (by intro x y mem; simp [call] at mem) (Bool.and_eq_true_iff.mp ok).2
  rw [← body_slot ok]
  exact ⟨independent fun w => (chain w).1.1,
    independent fun w => (compose (chain w).1 (chain w).2.1).1⟩

theorem occurrence_is_local (ok : bodyOK slot b = true) :
    ∃ name, b.equation.occurrences = [some name] := by
  have h := (body_scope ok).2.2.2
  rw [(declared_origin ok).2] at h
  cases occ : b.equation.occurrences with
  | nil => simp [occ] at h
  | cons r rs =>
    cases r with
    | none => simp [occ, occurrence] at h
    | some name =>
      have rest : rs = [] := by simpa [occ, occurrence] using h
      exact ⟨name, by rw [rest]⟩

-- Instantiation may alias, shorten or make a formal region permanent.
-- The lifetime in the selected result still denotes the actual field.
theorem instantiated (ok : bodyOK slot b = true) (v : Slot n → Life) :
    applyAt b.equation [v slot] (fun _ => v slot) = some [encode (v b.field)] := by
  obtain ⟨valid, _, arity, _⟩ := body_scope ok
  obtain ⟨name, occ⟩ := occurrence_is_local ok
  have one : b.equation.locals.length = 1 := valid.1.trans arity
  have args : [v slot] = b.equation.locals.map (fun _ => v slot) := by
    cases ls : b.equation.locals with
    | nil => simp [ls] at one
    | cons x xs =>
      have rest : xs = [] := by simpa [ls] using one
      simp [rest]
  let terms := b.equation.occurrences.map (lower (names b.equation))
  have derived : elaborate b.equation = some terms := by simp [elaborate, valid, terms]
  unfold applyAt
  rw [derived]
  simp only [args, ↓reduceIte, pure]
  have same := apply_in_order derived (encode ∘ (fun _ : Nat => v slot))
  rw [occ] at same
  rw [body_slot ok]
  exact congrArg some same

theorem wrong_body (bad : b.field ≠ slot) : bodyOK slot b = false := by
  cases h : bodyOK slot b with
  | false => rfl
  | true => exact False.elim (bad (body_slot h))

structure Interface (n : Nat) where
  catalogue : ClosedRead.Catalogue
  result : Associated.Key → Slot n
  payload : Associated.Key → Slot n → Term
  method : Associated.Key → Option (Body n)

structure Site (n : Nat) where
  context : Context
  facts : List Term
  use : ClosedRead.Use
  chain : List (Forwarder n)
  args : Arguments n
  events : List Event

def address (i : Interface n) (q : Site n) (k : Associated.Key) : Nat :=
  q.args (origin (i.result k) q.chain)

def check (i : Interface n) (q : Site n) : Option Associated.Key := do
  let (k, t) ← ClosedRead.resolve i.catalogue q.context q.facts q.use
  let m ← i.method k
  if i.payload k m.field = t ∧ bodyOK (i.result k) m = true ∧
      (scan (address i q k) q.events).1 = true then return k
  else none

/-- A separate execution. Input records start with initialized scalar
    fields. Writes and disposals may subsequently remove them. -/
def initial (values : Nat → Nat) : Store := fun a => some (values a)

def runBody (m : Body n) (q : Site n) (values : Nat → Nat) :
    Option (List Nat × Store) := do
  let loan ← borrow (initial values) (pass q.args q.chain m.field) (.step m.field.val)
  execute loan.address (initial values) true q.events

def answer (a : Nat) (es : List Event) (values : Nat → Nat) : List Nat × Store :=
  (List.replicate (reads es) (values a), run (initial values) (changes es))

theorem run_exact (m : Body n) (q : Site n) (values : Nat → Nat) :
    let a := pass q.args q.chain m.field
    runBody m q values = if (scan a q.events).1 then some (answer a q.events values) else none := by
  let a := pass q.args q.chain m.field
  have present : initial values a = some (values a) := rfl
  change execute a (initial values) true q.events = _
  exact exact_execution present q.events

variable {i : Interface n} {q : Site n} {k : Associated.Key}

theorem checked_iff :
    check i q = some k ↔ ∃ t m,
      ClosedRead.Valid i.catalogue q.context q.facts q.use k t ∧ i.method k = some m ∧
      i.payload k m.field = t ∧ bodyOK (i.result k) m = true ∧
      (scan (address i q k) q.events).1 = true := by
  unfold check
  constructor
  · intro ok
    obtain ⟨⟨j,t⟩,selected,rest⟩ := Option.bind_eq_some_iff.mp ok
    obtain ⟨m,method,good⟩ := Option.bind_eq_some_iff.mp rest
    split at good
    · rename_i premises
      cases Option.some.inj good
      exact ⟨t,m,ClosedRead.exact_read.mp selected,method,premises⟩
    · contradiction
  · rintro ⟨t,m,valid,method,premises⟩
    simp [ClosedRead.exact_read.mpr valid, method, premises]

-- Once the header and body have been justified, the only possible
-- refusal in this fragment is an intervening change before a read.
-- Compare with the independently executed body at any initial values.
theorem changes_exact {t : Term} {m : Body n}
    (valid : ClosedRead.Valid i.catalogue q.context q.facts q.use k t)
    (method : i.method k = some m) (shape : i.payload k m.field = t)
    (body : bodyOK (i.result k) m = true) (values : Nat → Nat) :
    check i q = some k ↔
      runBody m q values = some (answer (address i q k) q.events values) := by
  have chosen := ClosedRead.exact_read.mpr valid
  have actual : pass q.args q.chain m.field = address i q k := by
    rw [pass_origin, body_slot body]
    rfl
  rw [run_exact, actual]
  cases h : (scan (address i q k) q.events).1 <;>
    simp [check, chosen, method, shape, body, h]

theorem stale {t : Term} {m : Body n}
    (valid : ClosedRead.Valid i.catalogue q.context q.facts q.use k t)
    (method : i.method k = some m) (shape : i.payload k m.field = t)
    (body : bodyOK (i.result k) m = true) (failed : check i q = none)
    (values : Nat → Nat) : runBody m q values = none := by
  have rejected : check i q ≠ some k := by simp [failed]
  have no := mt (changes_exact valid method shape body values).mpr rejected
  have actual : pass q.args q.chain m.field = address i q k := by
    rw [pass_origin, body_slot body]
    rfl
  rw [run_exact, actual] at no ⊢
  cases h : (scan (address i q k) q.events).1 <;> simp [h] at no ⊢

/-- Every applicable header is the one checked. The field chosen by
    the implementation agrees with the contract before forwarding
    and every read returns its original value after forwarding. -/
theorem sound (ok : check i q = some k) :
    ∃ m, i.method k = some m ∧ m.field = i.result k ∧ WellFormed m.equation ∧
      Has i.catalogue.signature q.context (i.payload k m.field) .ty ∧
      (∀ j ∈ i.catalogue.headers,
        NamedRead.Matches (ClosedRead.site q.use k.receiver) j → j = k) ∧
      ∀ values, runBody m q values = some (answer (address i q k) q.events values) := by
  obtain ⟨t,m,valid,method,shape,body,allowed⟩ := checked_iff.mp ok
  have selected := ClosedRead.exact_read.mpr valid
  refine ⟨m,method,body_slot body,(body_scope body).1,?_,?_,?_⟩
  · rw [shape]
    exact (ClosedRead.typed selected).2
  · intro j mem fits
    exact ClosedRead.unique selected mem fits
  · intro values
    rw [run_exact, pass_origin, body_slot body]
    simp only [address] at allowed ⊢
    simp [allowed]

end BorrowedMethod
