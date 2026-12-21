-- Offline fragment. A scope is a declaration in one checked program.
namespace Witchy

inductive Term where
  | param (scope index : Nat)
  | scalar (name : String)
  | nominal (name : String) (arg : Term)
  | shared (arg : Term)
  deriving DecidableEq, Repr

structure Head where
  traitId : String
  inputs : List Term
  deriving DecidableEq, Repr

structure Equation where
  receiver : Term
  head : Head
  item : String
  output : Term
  deriving DecidableEq, Repr

structure Query where
  receiver : Term
  item : String
  qualifier : Option Head

def matchesQuery (q : Query) (e : Equation) : Bool :=
  decide (q.receiver = e.receiver ∧ q.item = e.item ∧
    (q.qualifier = none ∨ q.qualifier = some e.head))

inductive Verdict where
  | missing
  | ambiguous
  | conflict
  | found (evidence : Equation)
  deriving DecidableEq, Repr

-- Repeated paths to the same equation are harmless. A short name with
-- distinct heads remains ambiguous even when the outputs agree.
def resolve (env : List Equation) (q : Query) : Verdict :=
  match env.filter (matchesQuery q) with
  | [] => .missing
  | e :: es =>
    if es.any (fun other => decide (other.head ≠ e.head)) then .ambiguous
    else if es.all (fun other => decide (other = e)) then .found e
    else .conflict

theorem resolve_sound {env : List Equation} {q : Query} {e : Equation}
    (h : resolve env q = .found e) :
    e ∈ env ∧ matchesQuery q e = true ∧
    ∀ other ∈ env, matchesQuery q other = true → other = e := by
  unfold resolve at h
  split at h
  · contradiction
  next a rest he =>
    split at h
    · contradiction
    split at h
    next same =>
      cases h
      have mem : e ∈ env.filter (matchesQuery q) := by simp [he]
      obtain ⟨ha, hm⟩ := List.mem_filter.mp mem
      refine ⟨ha, hm, ?_⟩
      intro other ho hit
      have m := List.mem_filter.mpr (show other ∈ env ∧ matchesQuery q other = true from ⟨ho, hit⟩)
      rw [he, List.mem_cons] at m
      exact m.elim id (fun r => of_decide_eq_true (List.all_eq_true.mp same other r))
    · contradiction

theorem distinctScopes (s t i j : Nat) (h : s ≠ t) :
    Term.param s i ≠ Term.param t j := by simp [h]

def exampleEnv (s : Nat) : List Equation :=
  [⟨.param s 0, ⟨"Read", [.param s 1]⟩, "Out", .scalar "U64"⟩,
   ⟨.param s 0, ⟨"Read", [.scalar "Bool"]⟩, "Out", .scalar "Bool"⟩]

example : resolve (exampleEnv 0) ⟨.param 0 0, "Out", none⟩ = .ambiguous := by decide
example : resolve (exampleEnv 0) ⟨.param 0 0, "Out", some ⟨"Read", [.param 1 1]⟩⟩ = .missing := by decide
example : resolve (exampleEnv 0) ⟨.param 0 0, "Out", some ⟨"Read", [.param 0 1]⟩⟩ =
    .found ⟨.param 0 0, ⟨"Read", [.param 0 1]⟩, "Out", .scalar "U64"⟩ := by decide

-- Each step has to start at the previous output. An equation about
-- another receiver or another declaration is never a step in this path.
def walk (env : List Equation) (receiver : Term) : List (Head × String) → Option Term
  | [] => some receiver
  | (head, item) :: rest =>
    match resolve env ⟨receiver, item, some head⟩ with
    | .found e => walk env e.output rest
    | _ => none

inductive Path (env : List Equation) : Term → List (Head × String) → Term → Prop where
  | done (x) : Path env x [] x
  | step {x h i y rest z} : Equation.mk x h i y ∈ env → Path env y rest z →
      Path env x ((h, i) :: rest) z

theorem walk_sound {env : List Equation} {x z : Term} {path : List (Head × String)}
    (h : walk env x path = some z) : Path env x path z := by
  induction path generalizing x with
  | nil =>
    simp [walk] at h
    subst z
    exact .done x
  | cons pair rest ih =>
    obtain ⟨head, item⟩ := pair
    simp only [walk] at h
    split at h <;> try contradiction
    next e eqn =>
      obtain ⟨mem, hit, _⟩ := resolve_sound eqn
      simp [matchesQuery] at hit
      rcases e with ⟨receiver, actual, output, value⟩
      simp at hit
      rcases hit with ⟨rfl, rfl, rfl⟩
      exact .step mem (ih h)

def databasePath : List (Head × String) :=
  [(⟨"Database", []⟩, "Table"), (⟨"Table", []⟩, "Row"), (⟨"Row", []⟩, "Key")]

def databaseEnv : List Equation :=
  databasePath.zipIdx.map fun ((head, name), n) => ⟨.param 0 n, head, name, .param 0 (n+1)⟩

example : walk databaseEnv (.param 0 0) databasePath = some (.param 0 3) := by decide
example : walk databaseEnv (.param 1 0) databasePath = none := by decide

-- A data declaration imposes requirements even when its result omits
-- the parameter entirely. Inputs have already been substituted here.
structure Requirement where
  receiver : Term
  head : Head
  deriving DecidableEq

def form (facts required : List Requirement) (body : Term) : Option Term :=
  if required.all (fun r => decide (r ∈ facts)) then some body else none

theorem form_iff {facts required : List Requirement} {body result : Term} :
    form facts required body = some result ↔
      body = result ∧ ∀ r ∈ required, r ∈ facts := by
  simp [form, List.all_eq_true, and_comm]

def Term.bind (σ : Nat → Nat → Term) : Term → Term
  | .param s i => σ s i
  | .scalar n => .scalar n
  | .nominal n t => .nominal n (t.bind σ)
  | .shared t => .shared (t.bind σ)

theorem Term.bind_id (t : Term) : t.bind Term.param = t := by
  induction t <;> simp_all [Term.bind]

theorem Term.bind_comp (t : Term) (σ τ : Nat → Nat → Term) :
    (t.bind σ).bind τ = t.bind (fun s i => (σ s i).bind τ) := by
  induction t <;> simp_all [Term.bind]

def Requirement.bind (σ : Nat → Nat → Term) (r : Requirement) : Requirement :=
  ⟨r.receiver.bind σ, ⟨r.head.traitId, r.head.inputs.map (Term.bind σ)⟩⟩

theorem call_iff {facts required : List Requirement} {σ : Nat → Nat → Term}
    {body result : Term} :
    form facts (required.map (Requirement.bind σ)) (body.bind σ) = some result ↔
      body.bind σ = result ∧ ∀ r ∈ required, r.bind σ ∈ facts := by
  simp [form_iff]

def encode (x : Term) : Requirement := ⟨.nominal "Event" x, ⟨"Encode", []⟩⟩

def atSlot (s : Nat) (x : Term) : Nat → Nat → Term :=
  fun t i => if t = s ∧ i = 0 then x else .param t i

example : (Term.shared (.param 1 0)).bind (atSlot 0 (.scalar "Bool")) =
    .shared (.param 1 0) := by decide

def score (ty : Term) : Requirement := ⟨ty, ⟨"Score", []⟩⟩

example : form [score (.param 1 0)] [score (.param 0 0)] (.scalar "U64") = none := by decide
example : form [⟨.param 0 0, ⟨"Read", [.scalar "U64"]⟩⟩]
    [⟨.param 0 0, ⟨"Read", [.scalar "Bool"]⟩⟩] (.scalar "Bool") = none := by decide

-- Ordinary defaults are projections into a prefix or a fixed term.
-- The receiver of a trait occupies the first slot in the prefix.
inductive Default where
  | earlier (slot : Nat)
  | fixed (ty : Term)

def readDefault (prefixArgs : List Term) : Default → Option Term
  | .earlier n => prefixArgs[n]?
  | .fixed t => some t

def complete (args : List Term) : List Default → Option (List Term)
  | [] => some args
  | d :: ds => do
    let t ← readDefault args d
    complete (args ++ [t]) ds

inductive Completes : List Term → List Default → List Term → Prop where
  | done (ts) : Completes ts [] ts
  | slot {ts ds result n t} : ts[n]? = some t →
      Completes (ts ++ [t]) ds result → Completes ts (.earlier n :: ds) result
  | fixed {ts ds result t} :
      Completes (ts ++ [t]) ds result → Completes ts (.fixed t :: ds) result

theorem complete_sound {args result : List Term} {ds : List Default}
    (h : complete args ds = some result) : Completes args ds result := by
  induction ds generalizing args with
  | nil => simp [complete] at h; subst result; exact .done _
  | cons d ds ih =>
    cases d with
    | fixed t => exact .fixed (ih h)
    | earlier n =>
      cases eq : args[n]? with
      | none => simp [complete, readDefault, eq] at h
      | some t =>
        simp [complete, readDefault, eq] at h
        exact .slot eq (ih h)

example : complete [.param 0 0] [.earlier 1] = none := by decide
example : complete [.param 0 0] [.earlier 0, .earlier 1] =
    some [.param 0 0, .param 0 0, .param 0 0] := by decide

end Witchy

open Witchy

def atom : Term → String
  | .param s i => s!"p{s}.{i}"
  | .scalar n => n
  | .nominal n arg => s!"{n}<{atom arg}>"
  | .shared arg => s!"&{atom arg}"

def projectionExample : IO Unit := do
  let env := exampleEnv 0
  let query : Query := ⟨.param 0 0, "Out", some ⟨"Read", [.param 0 1]⟩⟩
  for e in env do
    let [arg] := e.head.inputs | throw (IO.userError "expected one input")
    IO.println s!"projection-v1 premise {atom e.receiver} {e.head.traitId} {atom arg} {e.item} {atom e.output}"
  let .found e := resolve env query | throw (IO.userError "unresolved")
  IO.println s!"projection-v1 result {atom e.output}"
  let conflict := { e with output := .scalar "Bool" }
  for decision in [resolve env { query with qualifier := none },
                   resolve [e, conflict] query,
                   resolve env { query with qualifier := some ⟨"Read", [.scalar "U64"]⟩ }] do
    match decision with
    | .ambiguous => IO.println "projection-v1 ambiguous"
    | .conflict => IO.println "projection-v1 conflict"
    | .missing => IO.println "projection-v1 missing"
    | .found _ => throw (IO.userError "unexpected evidence")

  let some key := walk databaseEnv (.param 0 0) databasePath | throw (IO.userError "missing key")
  for step in databaseEnv do
    IO.println s!"projection-v1 path {atom step.receiver} {step.head.traitId} {step.item} {atom step.output}"
  IO.println s!"projection-v1 key {atom key}"

  for t in ["Square", "Plain"] do
    let result := form [score (.scalar "Square")] [score (.scalar t)] (.scalar "U64")
    IO.println s!"projection-v1 alias {t} {result.isSome}"

  let some [self, rhs] := complete [.param 0 0] [.earlier 0]
    | throw (IO.userError "missing default")
  IO.println s!"projection-v1 default {atom self} Add {atom rhs}"

  let premise := encode (.param 0 0)
  let outer := premise.bind (atSlot 0 (.param 1 0))
  for t in ["U64", "Bool"] do
    let req := outer.bind (atSlot 1 (.scalar t))
    let result := form [encode (.scalar "U64")] [req] (.scalar "U64")
    IO.println s!"projection-v1 where {atom req.receiver} {req.head.traitId} {result.isSome}"
