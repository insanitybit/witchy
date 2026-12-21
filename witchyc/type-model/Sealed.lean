/- A public projection is identified by its result declaration, the
   captured arguments and the selected trait application. A body may
   prove a promise using a private width. Entailment sees only the
   promise. Here the public arithmetic fragment is w ≤ hi, w + 1 ≥ n. -/
namespace SealedSize

structure Key where
  declaration : Nat
  arguments : List Nat
  head : String
  input : String
  item : String
  deriving DecidableEq

structure Promise where
  key : Key
  cap : Nat
  reserve : Nat
  deriving DecidableEq

def maxU64 : Nat := 18446744073709551615

def Promise.allowed (p : Promise) (width : Nat) : Prop :=
  width ≤ p.cap ∧ p.reserve ≤ width + 1

def publish (p : Promise) (value : Nat) : Option Promise :=
  if p.cap < maxU64 ∧ value ≤ p.cap ∧ p.reserve ≤ value + 1 then some p else none

def entails (p q : Promise) : Bool :=
  decide (p.key = q.key ∧ p.cap ≤ q.cap ∧ q.reserve - 1 ≤ p.reserve - 1)

theorem published {p r : Promise} {w : Nat} (ok : publish p w = some r) :
    r = p ∧ w + 1 ≤ maxU64 ∧ r.allowed w := by
  unfold publish at ok
  split at ok
  · simp only [Option.some.injEq] at ok
    subst r
    unfold Promise.allowed
    exact ⟨rfl, by omega, by omega⟩
  · contradiction

theorem sound {p q : Promise} {w : Nat} (yes : entails p q)
    (witness : p.allowed w) : p.key = q.key ∧ q.allowed w := by
  simp [entails] at yes
  unfold Promise.allowed at *
  exact ⟨yes.1, by omega⟩

theorem complete {p q : Promise} {w : Nat} (nonempty : p.allowed w)
    (same : p.key = q.key) (all : ∀ n, p.allowed n → q.allowed n) : entails p q := by
  unfold Promise.allowed at *
  have a := all p.cap (by omega)
  have b := all (p.reserve - 1) (by omega)
  simp [entails, same]
  omega

theorem chain {p r q : Promise} {w : Nat}
    (produced : publish p w = some r) (call : entails r q) :
    r.key = q.key ∧ w + 1 ≤ maxU64 ∧ q.allowed w := by
  obtain ⟨_, bound, ok⟩ := published produced
  exact ⟨(sound call ok).1, bound, (sound call ok).2⟩

theorem private_change {p a b : Promise} {w v : Nat}
    (first : publish p w = some a) (second : publish p v = some b) :
    a = b ∧ ∀ q, entails a q = entails b q := by
  have h := (published first).1.trans (published second).1.symm
  exact ⟨h, fun _ => by rw [h]⟩

theorem exact_iff {p : Promise} {w : Nat} (nonempty : p.allowed w) :
    (∀ v, p.allowed v → v = w) ↔ p.reserve - 1 = p.cap := by
  unfold Promise.allowed at *
  constructor
  · intro all
    have h₁ := all p.cap (by omega)
    have h₂ := all (p.reserve - 1) (by omega)
    omega
  · intro exactRange v valid
    omega

def row (i : Nat) : String :=
  let flag := i % 2 == 0
  let key : Key := ⟨i / 250 % 2, [], "Layout", if flag then "Bool" else "U64", "WIDTH"⟩
  let other := { key with input := if flag then "U64" else "Bool" }
  let p : Promise := ⟨key, 3, i / 10 % 5⟩
  let q : Promise := ⟨if i < 500 then key else other, 3, i / 50 % 5⟩
  let width := i / 2 % 5
  let value := if flag then width else 4 - width
  let start := s!"sealed-v1 {i}"
  match publish p value with
  | none => s!"{start} reject producer"
  | some r =>
    if r.key != q.key then s!"{start} reject head"
    else if entails r q then
      let lo := r.reserve - 1
      let tag := if lo == r.cap then "exact" else "abstract"
      s!"{start} {r.key.head} {r.key.input} {r.key.item} {lo} {r.cap} {tag}"
    else s!"{start} reject consumer"

#guard row 0 = "sealed-v1 0 Layout Bool WIDTH 0 3 abstract"
#guard row 46 = "sealed-v1 46 Layout Bool WIDTH 3 3 exact"
#guard row 8 = "sealed-v1 8 reject producer"
#guard row 100 = "sealed-v1 100 reject consumer"
#guard row 500 = "sealed-v1 500 reject head"

end SealedSize

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected a sealed-v1 transcript")
  let rows ← IO.FS.lines file
  unless rows.size = 1000 do throw (IO.userError "wrong sealed-v1 count")
  for i in [:rows.size] do
    let expected := SealedSize.row i
    unless rows[i]! == expected do
      throw (IO.userError s!"sealed-v1 mismatch at {i}, found {rows[i]!}, expected {expected}")
  IO.println "sealed-v1 1000 comparisons agree"
