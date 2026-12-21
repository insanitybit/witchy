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

-- Constructor identities are resolved before this judgment. A fixed
-- application retains its arguments, even when two layouts coincide.
inductive Fixed where
  | word
  | nominal (id : Nat)
  | apply (head argument : Fixed)
  | array (length : Nat) (element : Fixed)
  deriving DecidableEq, Repr

structure Interface where
  traitId : Nat
  inputs : List Fixed
  outputs : List (Nat × Fixed)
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

-- A method with one fixed argument and one output equation. The
-- receiver grants access, while this fragment transforms the argument.
-- A pause always resumes, leaving the input intact. We count pauses to
-- make the declaration's suspension bound observable. Cancellation and
-- competing loans belong to the separate reader and loan models.
inductive Value where
  | number (n : Nat)
  | wrap (label : Nat) (payload : Value)
  deriving DecidableEq, Repr

def shape : Value → Fixed
  | .number _ => .word
  | .wrap label x => .apply (.nominal label) (shape x)

inductive Code where
  | done
  | add (n : Nat) (next : Code)
  | pack (label : Nat) (next : Code)
  | unpack (label : Nat) (next : Code)
  | pause (next : Code)
  deriving DecidableEq, Repr

def check (suspends : Bool) : Code → Fixed → Option Fixed
  | .done, t => some t
  | .add _ next, .word => check suspends next .word
  | .pack k next, t => check suspends next (.apply (.nominal k) t)
  | .unpack k next, .apply (.nominal j) t => if k = j then check suspends next t else none
  | .pause next, t => if suspends then check suspends next t else none
  | _, _ => none

def execute : Code → Value → Nat → Option (Value × Nat)
  | .done, x, count => some (x, count)
  | .add n next, .number m, count => execute next (.number (m+n)) count
  | .pack k next, x, count => execute next (.wrap k x) count
  | .unpack k next, .wrap j x, count => if k = j then execute next x count else none
  | .pause next, x, count => execute next x (count+1)
  | _, _, _ => none

theorem body_sound {mayPause : Bool} {code : Code} {out : Fixed} (x : Value) (count : Nat)
    (ok : check mayPause code (shape x) = some out) :
    ∃ y n, execute code x count = some (y, n) ∧ shape y = out ∧
      (mayPause = false → n = count) := by
  induction code generalizing x count with
  | done =>
    exact ⟨x, count, rfl, Option.some.inj ok, fun _ => rfl⟩
  | add n next ih =>
    cases x with
    | number m => exact ih (.number (m+n)) count ok
    | wrap => simp [shape, check] at ok
  | pack k next ih => exact ih (.wrap k x) count ok
  | unpack k next ih =>
    cases x with
    | number => simp [shape, check] at ok
    | wrap j y =>
      by_cases same : k = j
      · simp [shape, check, same] at ok
        simpa [execute, same] using ih y count ok
      · simp [shape, check, same] at ok
  | pause next ih =>
    cases mayPause with
    | false => simp [check] at ok
    | true =>
      simp [check] at ok
      simpa [execute] using ih x (count+1) ok

-- A declaration gives the permissions for every slot. Lookup fixes
-- the body by the receiver, full interface and method position. The
-- uniqueness and completeness of source lookup are separate claims.
structure Catalog where
  methods : Interface → Option (List Method)
  body : Nat → Interface → Nat → Option Code

def resolve (env : Catalog) (h : Heap) (v : Handle) (i : Interface)
    (slot : Nat) (quiet : Bool) (input output : Fixed) (item : Nat) : Option Code := do
  if i.inputs ≠ [input] ∨ i.outputs ≠ [(item, output)] then none else
    let methods ← env.methods i
    if v.witness.entries ≠ methods then none else
      let _ ← call h v i slot quiet
      let m ← methods[slot]?
      let code ← env.body v.witness.owner i slot
      if check m.suspends code input = some output then some code else none

theorem resolves {env : Catalog} {h : Heap} {v : Handle} {i : Interface}
    {slot : Nat} {quiet : Bool} {input output : Fixed} {item : Nat} {code : Code}
    (ok : resolve env h v i slot quiet input output item = some code) :
    v.witness.interface = i ∧ i.inputs = [input] ∧ i.outputs = [(item, output)] ∧
    env.methods i = some v.witness.entries ∧ env.body v.witness.owner i slot = some code ∧
    h v.loan.slot = some (v.loan.generation, v.witness.owner, v.loan.unique) ∧
    v.witness.authority = false ∧
    ∃ m, v.witness.entries[slot]? = some m ∧ (m.unique = true → v.loan.unique = true) ∧
      (quiet = true → m.suspends = false) ∧ check m.suspends code input = some output := by
  cases methods : env.methods i with
  | none => simp [resolve, methods] at ok
  | some ms =>
    by_cases same : v.witness.entries = ms
    · subst ms
      cases grant : call h v i slot quiet with
      | none => simp [resolve, methods, grant] at ok
      | some l =>
        obtain ⟨rfl,live,safe,id,m,entry,access,effect⟩ := authorized h v i slot quiet l grant
        cases lookup : env.body v.witness.owner i slot with
        | none => simp [resolve, methods, grant, lookup] at ok
        | some b =>
          simp [resolve, methods, grant, entry, lookup] at ok
          grind
    · simp [resolve, methods, same] at ok

theorem accepted_runs {env : Catalog} {h : Heap} {v : Handle} {i : Interface}
    {slot : Nat} {quiet : Bool} {input output : Fixed} {item : Nat} {code : Code}
    (ok : resolve env h v i slot quiet input output item = some code)
    (x : Value) (typed : shape x = input) :
    ∃ y n, execute code x 0 = some (y,n) ∧ shape y = output ∧ (quiet = true → n = 0) := by
  obtain ⟨_,_,_,_,_,_,_,m,_,_,effect,checked⟩ := resolves ok
  subst input
  obtain ⟨y,n,run,out,stays⟩ := body_sound x 0 checked
  exact ⟨y,n,run,out,fun silent => stays (effect silent)⟩

end View

namespace View

def port (request response : Nat) : Interface :=
  ⟨7, [.apply (.nominal request) .word], [(4, .apply (.nominal response) .word)]⟩

def live : Heap := fun slot => if slot == 2 then some (9, 3, false) else none

def exampleCode (request response : Nat) : Code :=
  .unpack request (.add 1 (.pack response .done))

def decideCase (seed : Nat) : Bool :=
  let request := seed % 2
  let response := 2 + seed / 2 % 2
  let tag := port request response
  let expected := port (seed / 4 % 2) (2 + seed / 8 % 2)
  let suspends := seed / 16 % 2 == 1
  let quiet := seed / 32 % 2 == 1
  let wrong := seed / 64 % 2 == 1
  let entries := [Method.mk false suspends]
  let handle : Handle := ⟨⟨2,9,false⟩, ⟨3,tag,entries,false⟩⟩
  let code := exampleCode request (if wrong then 5 else response)
  let env : Catalog :=
    ⟨fun _ => some entries, fun n head slot =>
      if n = 3 ∧ head = tag ∧ slot = 0 then some code else none⟩
  (resolve env live handle expected 0 quiet (.apply (.nominal request) .word)
    (.apply (.nominal response) .word) 4).isSome

def printGrid : IO Unit := do
  for seed in [:128] do
    IO.println s!"view-v1 {seed} {decideCase seed}"

example : execute (exampleCode 0 2) (.wrap 0 (.number 41)) 0 =
    some (.wrap 2 (.number 42), 0) := by decide
example : check false (.pause (exampleCode 0 2)) (.apply (.nominal 0) .word) = none := by decide
example : execute (.pause (exampleCode 0 2)) (.wrap 0 (.number 41)) 0 =
    some (.wrap 2 (.number 42), 1) := by decide

end View
