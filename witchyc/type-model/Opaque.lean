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

-- The key names an application at its public head. Body declarations
-- identify the private defaults or overrides behind this head. The two
-- levels of identity are separate even when their layouts happen to agree.
namespace OpaqueResult.Method

structure Head where
  traitId : Nat
  methodId : Nat
  receiver : Nat
  traitArgs : List Nat
  methodArgs : List Nat
  deriving DecidableEq

structure Signature where
  head : Head
  bounds : List Nat
  -- Formal inputs that can flow to this application, closed under
  -- the declared outlives relations and captured type parameters.
  captures : List Nat
  exposesDiscard : Bool := false
  dynamic : Bool := false

structure Body where
  head : Head
  declaration : Nat
  hidden : Nat
  producers : List Producer
  held : List Nat
  carriesAuthority : Bool := false
  requiresDiscard : Bool := false

def entry (s : Signature) (b : Body) : Entry :=
  ⟨⟨b.declaration, s.head.traitId :: s.head.methodId :: s.head.receiver :: s.head.traitArgs.length ::
      (s.head.traitArgs ++ s.head.methodArgs)⟩, b.hidden, s.bounds⟩

def valid (s : Signature) (b : Body) : Bool :=
  decide (b.head = s.head) && (publish (entry s b) b.producers).isSome && !b.carriesAuthority &&
    (!b.requiresDiscard || s.exposesDiscard) && b.held.all (s.captures.contains ·)

-- A checked default remains an obligation even if the selected
-- implementation replaces it. A missing required body has no witness.
def select (s : Signature) (fallback written : Option Body) : Option Body :=
  if !s.dynamic && fallback.toList.all (valid s) && written.toList.all (valid s)
    then written.orElse fun _ => fallback
    else none

theorem selected {s : Signature} {fallback written : Option Body} {b : Body}
    (ok : select s fallback written = some b) :
    s.dynamic = false ∧ (∀ d ∈ fallback, valid s d = true) ∧
      (∀ i ∈ written, valid s i = true) ∧ valid s b = true ∧
      (written = some b ∨ (written = none ∧ fallback = some b)) := by
  unfold select at ok
  split at ok
  · rename_i both
    simp [List.all_eq_true] at both
    rcases both with ⟨⟨static, defs⟩, impls⟩
    refine ⟨static, defs, impls, ?_⟩
    cases written with
    | some i =>
      change some i = some b at ok
      cases ok
      exact ⟨impls b rfl, Or.inl rfl⟩
    | none =>
      change fallback = some b at ok
      exact ⟨defs b ok, Or.inr ⟨rfl, ok⟩⟩
  · contradiction

theorem obligations {s : Signature} {b : Body} (ok : valid s b = true) :
    b.head = s.head ∧ publish (entry s b) b.producers = some (entry s b).key ∧
    b.carriesAuthority = false ∧
    (b.requiresDiscard = true → s.exposesDiscard = true) ∧
    ∀ input ∈ b.held, input ∈ s.captures := by
  simp [valid, List.all_eq_true] at ok
  rcases ok with ⟨⟨⟨⟨identity, pub⟩, noAuth⟩, cleanup⟩, held⟩
  refine ⟨identity, ?_, noAuth, ?_, held⟩
  · unfold publish at pub ⊢
    split <;> simp_all
  · intro req
    simp [req] at cleanup
    exact cleanup

-- The client sees only the public capture list, hence a write allowed
-- while this result is live cannot invalidate a reported source.
def useWhileLive (s : Signature) (fallback written : Option Body) (writes : List Nat) : Option Body :=
  if writes.all fun n => !(s.captures.contains n) then select s fallback written else none

theorem preserves {s : Signature} {fallback written : Option Body} {writes : List Nat} {b : Body}
    (ok : useWhileLive s fallback written writes = some b) :
    (∀ n ∈ b.held, n ∉ writes) ∧
    ∀ p ∈ b.producers, p.result = b.hidden ∧ ∀ t ∈ s.bounds, t ∈ p.witnesses := by
  unfold useWhileLive at ok
  split at ok
  · rename_i free
    simp [List.all_eq_true] at free
    have holds := obligations (selected ok).2.2.2.1
    exact ⟨fun n src write => free n write (holds.2.2.2.2 n src), (sound holds.2.1).2.2⟩
  · contradiction

def project (s : Signature) (fallback written : Option Body) : Option Head :=
  (select s fallback written).map Body.head

theorem identity {s : Signature} {d i : Option Body} {head : Head}
    (ok : project s d i = some head) : head = s.head := by
  unfold project at ok
  cases got : select s d i with
  | none => simp [got] at ok
  | some b =>
    simp [got] at ok
    subst head
    exact (obligations (selected got).2.2.2.1).1

-- Two independent scalar substitutions and both formal origins.
-- An override selects Extra while retaining the default as a premise.
private def trial (seed : Nat) : String := Id.run do
  let origins : List Nat := match seed % 3 with
    | 0 => [0]
    | 1 => [1]
    | _ => [0, 1]
  let route := seed / 6 % 3
  let writes : List Nat := match seed / 18 % 3 with
    | 1 => [0]
    | 2 => [1]
    | _ => []
  let scalar := seed / 54 % 2
  let arg := if scalar == 0 then "U64" else "Bool"
  let s : Signature := { head := ⟨7, 5, 3, [], [scalar]⟩, bounds := [10+scalar], captures := origins }
  let registered := seed / 108 == 0
  let common : Body := {
    head := s.head
    declaration := if route == 0 then 1 else 2
    hidden := if registered then 4 else 6
    producers := [⟨if registered then 4 else 6, if registered then [10+scalar] else []⟩]
    held := [seed / 3 % 2] }
  let alt : Body := {
    head := s.head
    declaration := 3
    hidden := 8
    producers := [⟨8, [10+scalar]⟩]
    held := [0] }
  let fallback := if route == 0 then none else some common
  let written := if route == 0 then some common else if route == 1 then none else some alt
  let some b := useWhileLive s fallback written writes | return "reject"
  let producer := if b.declaration == 2 then "default" else "impl"
  let name := if b.hidden == 4 then "Link" else if b.hidden == 8 then "Extra" else "Missing"
  return s!"{producer} {name}<{arg}> {arg}"

def printGrid : IO Unit := do
  for seed in [:216] do
    IO.println s!"opaque-v1 {seed} {trial seed}"

private def testSig : Signature := { head := ⟨1, 2, 3, [], [4]⟩, bounds := [5], captures := [0,1] }
private def testBody : Body := {
  head := testSig.head, declaration := 7, hidden := 8, producers := [⟨8, [5]⟩], held := [0] }

example : (select testSig none (some testBody)).isSome := by decide
example : (select testSig none none).isNone := by decide
example : (select testSig none (some {testBody with carriesAuthority := true})).isNone := by decide
example : (select testSig none (some {testBody with requiresDiscard := true})).isNone := by decide
example : (select {testSig with dynamic := true} none (some testBody)).isNone := by decide
example : (select testSig none (some {testBody with head := {testSig.head with methodArgs := [9]}})).isNone := by decide
example : (select testSig (some {testBody with held := [2]}) (some testBody)).isNone := by decide

end OpaqueResult.Method

def main := OpaqueResult.Method.printGrid
