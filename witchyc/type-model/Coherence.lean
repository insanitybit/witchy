-- One receiver, one type input, and one typed constant. Terms are
-- interned after lifetime erasure. A wildcard is independent at each
-- position. Repeated variables and premise-based exclusion are outside
-- this fragment.
namespace Coherence

inductive Const where
  | flag (b : Bool)
  | size (n : UInt64)
  deriving DecidableEq

structure Key where
  traitId : Nat
  receiver : Nat
  input : Nat
  arg : Const
  deriving DecidableEq

structure Impl where
  traitId : Nat
  receiver : Option Nat
  input : Option Nat
  arg : Option Const
  output : Nat
  bodyId : Nat
  deriving DecidableEq

def Fits (p : Option α) (x : α) : Prop := p = none ∨ p = some x

def Applies (i : Impl) (k : Key) : Prop :=
  i.traitId = k.traitId ∧ Fits i.receiver k.receiver ∧
    Fits i.input k.input ∧ Fits i.arg k.arg

def meet [DecidableEq α] (p q : Option α) : Bool :=
  decide (p = none ∨ q = none ∨ p = q)

def intersects (a b : Impl) : Bool :=
  decide (a.traitId = b.traitId) && meet a.receiver b.receiver &&
    meet a.input b.input && meet a.arg b.arg

theorem common [DecidableEq α] {p q : Option α} {x : α}
    (a : Fits p x) (b : Fits q x) : meet p q = true := by
  simp only [meet, decide_eq_true_eq]
  unfold Fits at *
  grind

theorem overlap {a b : Impl} {k : Key} (ha : Applies a k) (hb : Applies b k) :
    intersects a b = true := by
  have eq := ha.1.trans hb.1.symm
  simp [intersects, eq, common ha.2.1 hb.2.1, common ha.2.2.1 hb.2.2.1,
        common ha.2.2.2 hb.2.2.2]

def coherent : List Impl → Bool
  | [] => true
  | i :: rest => rest.all (fun j => !intersects i j) && coherent rest

theorem unique {env : List Impl} {a b : Impl} {k : Key}
    (ok : coherent env = true) (ma : a ∈ env) (mb : b ∈ env)
    (ha : Applies a k) (hb : Applies b k) : a = b := by
  induction env with
  | nil => simp at ma
  | cons i env ih =>
    simp [coherent] at ok
    rcases List.mem_cons.mp ma with rfl | ta
    · rcases List.mem_cons.mp mb with rfl | mb
      · rfl
      · have := ok.1 b mb
        simp [overlap ha hb] at this
    · rcases List.mem_cons.mp mb with rfl | mb
      · have := ok.1 a ta
        simp [overlap hb ha] at this
      · exact ih ok.2 ta mb

def applicable (k : Key) (i : Impl) : Bool :=
  decide (i.traitId = k.traitId) && meet i.receiver (some k.receiver) &&
    meet i.input (some k.input) && meet i.arg (some k.arg)

theorem decision (k : Key) (i : Impl) :
    applicable k i = true ↔ Applies i k := by
  simp [applicable, Applies, meet, Fits, and_assoc]

def select (env : List Impl) (k : Key) : Option Impl :=
  if coherent env then (env.filter (applicable k)).head? else none

theorem witness {env : List Impl} {k : Key} {i : Impl}
    (ok : select env k = some i) :
    i ∈ env ∧ Applies i k ∧ ∀ j ∈ env, Applies j k → j = i := by
  unfold select at ok
  split at ok
  · have mem := List.mem_of_mem_head? (show i ∈ (env.filter (applicable k)).head? from ok)
    obtain ⟨m,h⟩ := List.mem_filter.mp mem
    have a := (decision k i).mp h
    exact ⟨m, a, fun j n b => unique (by assumption) n m b a⟩
  · contradiction

def blanket : Impl := ⟨7,none,some 2,some (.size 1),3,4⟩
def specific : Impl := { blanket with receiver := some 8, bodyId := 5 }
def key : Key := ⟨7,8,2,.size 1⟩
example : select [blanket,specific] key = none := by rfl
example : coherent [specific,{specific with bodyId := 6}] = false := by rfl
example : select [blanket,{specific with arg := some (.flag true)}] key = some blanket := by rfl

-- A deliberately small method language with mathematical naturals.
-- The trait contract is that the output equals the input plus one.
-- Check the selected body itself, including its identity, before use.
inductive Body where
  | arg
  | lit (n : Nat)
  | add (l r : Body)

def eval (n : Nat) : Body → Nat
  | .arg => n
  | .lit m => m
  | .add a b => eval n a + eval n b

def affine : Body → Nat × Nat
  | .arg => (1,0)
  | .lit m => (0,m)
  | .add a b => ((affine a).1 + (affine b).1, (affine a).2 + (affine b).2)

theorem affine_eval (t : Body) (n : Nat) :
    eval n t = (affine t).1 * n + (affine t).2 := by
  induction t with
  | arg => simp [affine, eval]
  | lit => simp [affine, eval]
  | add _ _ a b =>
    simp only [eval, affine, a, b, Nat.add_mul]
    omega

def checked (env : List Impl) (bodies : Nat → Option Body) (k : Key) : Option Body := do
  let i ← select env k
  let b ← bodies i.bodyId
  if affine b = (1,1) then some b else none

theorem fulfills {env : List Impl} {bodies : Nat → Option Body} {k : Key} {b : Body}
    (ok : checked env bodies k = some b) :
    (∃ i ∈ env, Applies i k ∧ bodies i.bodyId = some b ∧
      ∀ j ∈ env, Applies j k → j = i) ∧ ∀ n, eval n b = n + 1 := by
  cases sel : select env k with
  | none => simp [checked, sel] at ok
  | some i =>
    cases body : bodies i.bodyId with
    | none => simp [checked, sel, body] at ok
    | some t =>
      simp [checked, sel, body] at ok
      obtain ⟨shape, rfl⟩ := ok
      obtain ⟨mem, app, only⟩ := witness sel
      exact ⟨⟨i, mem, app, body, only⟩, fun n => by simp [affine_eval, shape]⟩

def implementations : Nat → Option Body
  | 4 => some (.add .arg (.lit 1))
  | 5 => some (.add .arg .arg)
  | _ => none

example : checked [blanket] implementations key = some (.add .arg (.lit 1)) := by rfl
example : checked [specific] implementations key = none := by rfl
example : checked [blanket] (fun _ => none) key = none := by rfl

end Coherence

def main : IO Unit := do
  for seed in [:64] do
    let specific : Coherence.Impl := {
      Coherence.specific with
        input := some (2 + seed / 2 % 2)
        arg := some (.size (1 + UInt64.ofNat (seed % 2))) }
    let query : Coherence.Key := {
      Coherence.key with
        receiver := 8 + seed / 16 % 2
        input := 2 + seed / 8 % 2
        arg := .size (1 + UInt64.ofNat (seed / 4 % 2)) }
    let heads := if seed < 32 then [Coherence.blanket, specific] else [specific, Coherence.blanket]
    let result := match Coherence.select heads query with
      | none => if Coherence.coherent heads then "missing" else "overlap"
      | some i => if i.bodyId == Coherence.blanket.bodyId then "blanket" else "exact"
    IO.println s!"implementation-v1 {seed} {result}"
