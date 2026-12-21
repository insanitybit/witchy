/- A bounded alias in an environment with two Layout instances.
   The receiver is fixed. The input, the offset and the threshold are
   supplied independently. The caller must satisfy both premises. -/
namespace AliasSize

inductive Key where
  | word | flag
  deriving Repr, DecidableEq

structure Environment where
  wordWidth : Nat
  flagWidth : Nat
  deriving Repr

def select (env : Environment) : Key → Nat
  | .word => env.wordWidth
  | .flag => env.flagWidth

inductive Order where
  | upper | lower
  deriving Repr, DecidableEq

def holds (op : Order) (x y : Nat) : Prop :=
  match op with
  | .upper => x ≤ y
  | .lower => y ≤ x

instance (op : Order) (x y : Nat) : Decidable (holds op x y) := by
  cases op <;> unfold holds <;> infer_instance

structure Application where
  key : Key
  offset : Nat
  op : Order
  threshold : Nat
  deriving Repr

structure Trace where
  key : Key
  slot : Nat
  width : Nat
  offset : Nat
  op : Order
  threshold : Nat
  deriving Repr, DecidableEq

-- These are requirements of the alias and its application. The
-- intermediate is checked before relying on the comparison.
def Valid (e : Environment) (a : Application) (t : Trace) : Prop :=
  t.key = a.key ∧ t.slot = 2 ∧
  t.width = select e a.key ∧ t.offset = a.offset ∧
  t.op = a.op ∧ t.threshold = a.threshold ∧
  t.width ≤ 8 ∧ 8 + t.offset < 2^64 ∧ t.threshold < 2^64 ∧
  t.width + t.offset < 2^64 ∧ holds t.op (t.width + t.offset) t.threshold

def applyAlias (e : Environment) (a : Application) : Option Trace :=
  let w := select e a.key
  if w ≤ 8 ∧ a.offset ≤ 18446744073709551607 ∧ a.threshold < 2^64 ∧
      holds a.op (w + a.offset) a.threshold then
    some ⟨a.key, 2, w, a.offset, a.op, a.threshold⟩
  else none

theorem valid_iff (e : Environment) (a : Application) (t : Trace) :
    applyAlias e a = some t ↔ Valid e a t := by
  unfold applyAlias Valid
  dsimp only
  constructor
  · split
    · rename_i hp
      rcases hp with ⟨hw, ho, ht, hcmp⟩
      intro h
      cases h
      exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, hw, by dsimp only; omega,
        ht, by dsimp only; omega, hcmp⟩
    · simp
  · rintro ⟨k, s, w, d, o, l, h, b, n, _, r⟩
    rw [w, d, l, o] at r
    rw [w] at h
    rw [d] at b
    rw [l] at n
    have offset : a.offset ≤ 18446744073709551607 := by omega
    rw [ite_eq_left ⟨h, offset, n, r⟩]
    cases t
    simp_all

def encode (seed : Nat) (t : Trace) : String :=
  let key := if t.key = .word then "U64" else "Bool"
  let op := if t.op = .upper then "≤" else "≥"
  s!"alias-v1 {seed} Layout {key} WIDTH {t.slot} {t.width} + {t.offset} {op} {t.threshold}"

def verify (seed : Nat) (e : Environment) (a : Application) (line : String) : Bool :=
  if line = s!"alias-v1 {seed} reject" then (applyAlias e a).isNone
  else match applyAlias e a with
    | none => false
    | some t => decide (line = encode seed t)

theorem accepted {seed : Nat} {e : Environment} {a : Application} {line : String}
    (h : verify seed e a line = true) (ok : line ≠ s!"alias-v1 {seed} reject") :
    ∃ t, line = encode seed t ∧ Valid e a t := by
  simp only [verify, ok, ↓reduceIte] at h
  split at h
  · contradiction
  · rename_i t found
    exact ⟨t, of_decide_eq_true h, (valid_iff e a t).mp found⟩

theorem rejected {e : Environment} {a : Application} (h : applyAlias e a = none) :
    ¬ ∃ t, Valid e a t := by
  rintro ⟨t, ht⟩
  have found := (valid_iff e a t).mpr ht
  rw [h] at found
  cases found

theorem refusal {seed : Nat} {e : Environment} {a : Application}
    (h : verify seed e a s!"alias-v1 {seed} reject" = true) :
    ¬ ∃ t, Valid e a t := by
  apply rejected
  simpa [verify] using h

def exampleCase (n : Nat) : Environment × Application :=
  let e := Environment.mk (n % 4) (n / 4 % 4)
  let key := if n / 16 % 2 = 0 then Key.word else Key.flag
  let op := if n / 64 % 2 = 0 then Order.upper else Order.lower
  (e, ⟨key, 1 + n / 32 % 2, op, n / 128⟩)

#guard verify 0 ⟨0, 1⟩ ⟨.word, 1, .upper, 1⟩ "alias-v1 0 Layout U64 WIDTH 2 0 + 1 ≤ 1"
#guard !verify 0 ⟨0, 1⟩ ⟨.word, 1, .upper, 1⟩ "alias-v1 0 Layout Bool WIDTH 2 1 + 1 ≤ 1"
#guard !verify 0 ⟨0, 1⟩ ⟨.word, 1, .upper, 1⟩ "alias-v1 0 Layout U64 WIDTH 0 0 + 1 ≤ 1"
#guard verify 0 ⟨0, 1⟩ ⟨.word, 2^64 - 8, .upper, 2^64 - 1⟩ "alias-v1 0 reject"
#guard (applyAlias ⟨8, 1⟩ ⟨.word, 2^64 - 9, .upper, 2^64 - 1⟩).isSome
#guard verify 0 ⟨9, 1⟩ ⟨.word, 1, .lower, 0⟩ "alias-v1 0 reject"

end AliasSize

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected alias-v1 input")
  let rows ← IO.FS.lines file
  unless rows.size = 768 do throw (IO.userError "wrong alias-v1 count")
  let mut count := 0
  for n in [:rows.size] do
    let (e, a) := AliasSize.exampleCase n
    unless AliasSize.verify n e a rows[n]! do
      throw (IO.userError s!"alias-v1 mismatch at {n}, found {rows[n]!}")
    if (AliasSize.applyAlias e a).isSome then count := count + 1
  IO.println s!"alias-v1 768 comparisons agree ({count} applied bounds, {768 - count} refusals)"
