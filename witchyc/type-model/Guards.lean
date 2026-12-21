import Size

-- A body after checking its types. A scope carries its explicit release.
-- Labels identify closed callees or cleanup sites. No theorem below
-- assigns resources to labels or establishes that an elaborator chose
-- the correct cleanup operation.
namespace Guards
open SizeModel

inductive Test where
  | eq | ne | lt | le | gt | ge
  deriving Repr, DecidableEq

def holds (a b : Nat) : Test → Bool
  | .eq => a == b
  | .ne => a != b
  | .lt => a < b
  | .le => a ≤ b
  | .gt => a > b
  | .ge => a ≥ b

inductive Event where
  | call (label : Nat)
  | release (site : Nat)
  deriving Repr, DecidableEq

inductive Block where
  | finish (returns : Bool)
  | call (label : Nat)
  | seq (first next : Block)
  | guard (a : Expr) (op : Test) (b : Expr) (yes no : Block)
  | scope (site : Nat) (body : Block)

structure Trace where
  events : List Event
  returns : Bool
  deriving Repr, DecidableEq

def schedule (v : Nat → Nat) : Block → Option Trace
  | .finish r => some ⟨[],r⟩
  | .call f => some ⟨[.call f], false⟩
  | .seq p q => do
    let t ← schedule v p
    if t.returns then return t
    let u ← schedule v q
    return ⟨t.events ++ u.events, u.returns⟩
  | .guard x op y p q => do
    let a ← eval v x
    let b ← eval v y
    if holds a b op then schedule v p else schedule v q
  | .scope i p => do
    let t ← schedule v p
    return ⟨t.events ++ [.release i], t.returns⟩

inductive Runs (v : Nat → Nat) : Block → Trace → Prop where
  | finish (r) : Runs v (.finish r) ⟨[],r⟩
  | call (f) : Runs v (.call f) ⟨[.call f],false⟩
  | stop {p q t} : Runs v p t → t.returns = true → Runs v (.seq p q) t
  | next {p q t u} : Runs v p t → t.returns = false → Runs v q u →
      Runs v (.seq p q) ⟨t.events ++ u.events,u.returns⟩
  | yes {p q x op y a b t} : Defined v x a → Defined v y b →
      holds a b op = true → Runs v p t → Runs v (.guard x op y p q) t
  | no {p q x op y a b t} : Defined v x a → Defined v y b →
      holds a b op = false → Runs v q t → Runs v (.guard x op y p q) t
  | leave {i p t} : Runs v p t →
      Runs v (.scope i p) ⟨t.events ++ [.release i],t.returns⟩

theorem schedule_sound {v p t} (h : schedule v p = some t) : Runs v p t := by
  induction p generalizing t with
  | finish r => simp [schedule] at h; exact h ▸ Runs.finish r
  | call f => simp [schedule] at h; exact h ▸ Runs.call f
  | seq p q hp hq =>
    cases a : schedule v p with
    | none => simp [schedule, a] at h
    | some s =>
      cases b : s.returns with
      | true =>
        have eq : s = t := by simpa [schedule, a, b] using h
        exact eq ▸ Runs.stop (hp a) b
      | false =>
        cases c : schedule v q with
        | none => simp [schedule, a, b, c] at h
        | some u =>
          have eq : Trace.mk (s.events ++ u.events) u.returns = t :=
            by simpa [schedule, a, b, c] using h
          exact eq ▸ Runs.next (hp a) b (hq c)
  | guard x op y p q hp hq =>
    cases a : eval v x <;> cases b : eval v y <;> simp [schedule, a, b] at h
    split at h
    next g => exact Runs.yes (eval_sound a) (eval_sound b) g (hp h)
    next g => exact Runs.no (eval_sound a) (eval_sound b) (by simpa using g) (hq h)
  | scope i p hp =>
    cases a : schedule v p with
    | none => simp [schedule, a] at h
    | some s =>
      have eq : Trace.mk (s.events ++ [.release i]) s.returns = t :=
        by simpa [schedule, a] using h
      exact eq ▸ Runs.leave (hp a)

theorem eval_complete {v e n} (h : Defined v e n) : eval v e = some n := by
  induction h with
  | arg i h => simp [eval, fit, h]
  | lit n h => simp [eval, fit, h]
  | add _ _ h ih₁ ih₂ => simp [eval, ih₁, ih₂, fit, h]
  | sub _ _ h ih₁ ih₂ => simp [eval, ih₁, ih₂, h]
  | scale ok _ h ih => simp [eval, fit, ok, ih, h]

theorem schedule_complete {v p t} (h : Runs v p t) : schedule v p = some t := by
  induction h with
  | finish => rfl
  | call => rfl
  | stop _ r ih => simp [schedule, ih, r]
  | next _ r _ hp hq => simp [schedule, hp, hq, r]
  | yes x y g _ hp => simp [schedule, eval_complete x, eval_complete y, g, hp]
  | no x y g _ hq => simp [schedule, eval_complete x, eval_complete y, g, hq]
  | leave _ hp => simp [schedule, hp]

theorem runs_unique {v p s t} (a : Runs v p s) (b : Runs v p t) : s = t :=
  Option.some.inj ((schedule_complete a).symm.trans (schedule_complete b))

theorem no_suffix {v p t} (q : Block) (h : schedule v p = some t)
    (r : t.returns = true) : schedule v (.seq p q) = some t := by
  simp [schedule,h,r]

theorem release_once {v p t} (i : Nat) (h : schedule v p = some t)
    (fresh : Event.release i ∉ t.events) :
    ∃ u, schedule v (.scope i p) = some u ∧
      u.events.count (.release i) = 1 ∧ u.returns = t.returns := by
  refine ⟨⟨t.events ++ [.release i], t.returns⟩, ?_, ?_, rfl⟩
  · simp [schedule, h]
  · simp [List.count_append, List.count_eq_zero_of_not_mem fresh]

-- Emission under one conditional early return followed by a second
-- call. No release sites are supplied by the compiler grid.
def exampleBody (op : Test) : Block :=
  .seq (.guard (.scale 2 (.add (.arg 0) (.lit 1))) op (.arg 1)
    (.seq (.call 1) (.finish true)) (.finish false)) (.call 2)

def verdict (op : Test) (n m : Nat) : String :=
  match schedule (fun i => if i = 0 then n else m) (exampleBody op) with
  | some ⟨[.call 1], true⟩ => "first"
  | some ⟨[.call 2], false⟩ => "second"
  | none => "reject"
  | _ => "invalid"

example : verdict .gt 20 41 = "first" := by decide
example : verdict .gt 20 42 = "second" := by decide
example : verdict .gt (2^63 - 1) 0 = "reject" := by decide
example : schedule (fun _ => 0) (.scope 7 (.seq (.finish true) (.call 3))) =
    some ⟨[.release 7],true⟩ := by decide

def rows : List String :=
  [("==", Test.eq), ("!=", .ne), ("<", .lt),
    ("<=", .le), (">", .gt), (">=", .ge)].flatMap fun (tag, op) =>
  [0, 1, 2, 20, 2^63 - 2, 2^63 - 1, limit].flatMap fun n =>
  [0, 2, 4, 41, 42, limit].map fun m =>
    s!"guard-v1 {tag} {n} {m} {verdict op n m}"

end Guards

def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "expected a guard transcript")
  let input ← IO.FS.readFile path
  unless input == String.join (Guards.rows.map (· ++ "\n")) do
    throw (IO.userError "invalid guard transcript or mismatched instance selection")
  IO.println s!"guard-v1 {Guards.rows.length} comparisons agree"
