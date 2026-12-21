-- Bounds for affine sizes. An untrusted search can supply a derivation
-- of contradiction from the premises and the denial of a requested bound.
-- Integer witnesses are checked independently of their discovery order.
namespace Linear

structure Row where
  coeff : List Int
  limit : Int
  deriving Repr, DecidableEq

abbrev Assignment := Nat → Int

def dot (v : Assignment) : List Int → Int
  | [] => 0
  | a :: rest => a * v 0 + dot (fun i => v (i + 1)) rest

def Holds (v : Assignment) (r : Row) : Prop := dot v r.coeff ≤ r.limit

def Satisfies (v : Assignment) (rows : List Row) : Prop := ∀ r ∈ rows, Holds v r

def plus : List Int → List Int → List Int
  | [], b => b
  | a, [] => a
  | a :: as, b :: bs => (a + b) :: plus as bs

theorem dot_plus (x y : List Int) (v : Assignment) :
    dot v (plus x y) = dot v x + dot v y := by
  induction x generalizing y v with
  | nil => simp [dot, plus]
  | cons a xs ih =>
    cases y with
    | nil => simp [dot, plus]
    | cons b ys => simp only [dot, plus, Int.add_mul, ih]; omega

def scale (k : Int) (xs : List Int) := xs.map (fun a => k * a)

theorem dot_scale (k : Int) (xs : List Int) (v : Assignment) :
    dot v (scale k xs) = k * dot v xs := by
  induction xs generalizing v with
  | nil => simp [dot, scale]
  | cons a xs ih =>
    change (k * a) * v 0 + dot (fun i => v (i+1)) (scale k xs) = _
    rw [ih, dot, Int.mul_add, Int.mul_assoc]

def combine (a b : Nat) (x y : Row) : Row :=
  ⟨plus (scale a x.coeff) (scale b y.coeff), a * x.limit + b * y.limit⟩

theorem combine_valid {v : Assignment} {x y : Row} (hx : Holds v x) (hy : Holds v y) (a b : Nat) :
    Holds v (combine a b x y) := by
  simp only [Holds, combine, dot_plus, dot_scale]
  exact Int.add_le_add (Int.mul_le_mul_of_nonneg_left hx (Int.natCast_nonneg a))
    (Int.mul_le_mul_of_nonneg_left hy (Int.natCast_nonneg b))

def divide (d : Nat) (quotient : List Int) (x : Row) : Option Row :=
  if 0 < d ∧ scale d quotient = x.coeff then some ⟨quotient, x.limit / d⟩ else none

theorem divide_valid {v : Assignment} {x y : Row} {d : Nat} {q : List Int}
    (hx : Holds v x) (hd : divide d q x = some y) : Holds v y := by
  unfold divide at hd
  split at hd
  · rename_i h
    cases hd
    unfold Holds at hx
    rw [← h.2, dot_scale, Int.mul_comm] at hx
    exact (Int.le_ediv_iff_mul_le (by omega : 0 < (d : Int))).2 hx
  · contradiction

inductive Derivation where
  | fact (index : Nat)
  | add (a b : Nat) (left right : Derivation)
  | reduce (d : Nat) (quotient : List Int) (child : Derivation)

def derive (rows : List Row) : Derivation → Option Row
  | .fact i => rows[i]?
  | .add a b l r => do return combine a b (← derive rows l) (← derive rows r)
  | .reduce d q p => do divide d q (← derive rows p)

theorem derive_valid {v : Assignment} {rows : List Row} (h : Satisfies v rows)
    (p : Derivation) {result : Row} (ok : derive rows p = some result) : Holds v result := by
  induction p generalizing result with
  | fact i => exact h result (List.mem_of_getElem? ok)
  | add a b l r hl hr =>
    cases e : derive rows l <;> cases f : derive rows r <;> simp [derive, e, f] at ok
    subst result
    exact combine_valid (hl e) (hr f) a b
  | reduce d q p ih =>
    cases e : derive rows p <;> simp [derive, e] at ok
    exact divide_valid (ih e) ok

def deny (target : Row) : Row := ⟨scale (-1) target.coeff, -target.limit - 1⟩

def check (facts : List Row) (target : Row) (p : Derivation) : Bool :=
  match derive (deny target :: facts) p with
  | some row => row.coeff.all (· == 0) && decide (row.limit < 0)
  | none => false

theorem dot_zero (xs : List Int) (zero : xs.all (· == 0)) (v : Assignment) : dot v xs = 0 := by
  induction xs generalizing v with
  | nil => rfl
  | cons a xs ih =>
    simp only [List.all_cons, Bool.and_eq_true, beq_iff_eq] at zero
    simp [dot, zero.1, ih zero.2]

theorem check_sound {v : Assignment} {facts : List Row} {target : Row} {p : Derivation}
    (valid : Satisfies v facts) (ok : check facts target p) : Holds v target := by
  apply Classical.byContradiction
  intro failed
  have neg : Holds v (deny target) := by
    unfold Holds at failed
    simp [Holds, deny, dot_scale]
    omega
  have full : Satisfies v (deny target :: facts) := by
    intro r hr
    rcases List.mem_cons.mp hr with eq | rest
    · exact eq ▸ neg
    · exact valid r rest
  unfold check at ok
  cases e : derive (deny target :: facts) p with
  | none => simp [e] at ok
  | some row =>
    simp only [e, Bool.and_eq_true, decide_eq_true_eq] at ok
    have sound := derive_valid full p e
    unfold Holds at sound
    rw [dot_zero _ ok.1] at sound
    exact (Int.not_le.mpr ok.2) sound

-- 2 * (x - y) ≤ 1 implies x ≤ y, including negative x - y.
#guard check [⟨[2,-2], 1⟩] ⟨[1,-1], 0⟩ (.add 1 1 (.fact 0) (.reduce 2 [1,-1] (.fact 1)))
#guard !(check [⟨[2,-2], 1⟩] ⟨[1,-1], -1⟩ (.add 1 1 (.fact 0) (.reduce 2 [1,-1] (.fact 1))))
#guard !(check [⟨[2,-2], 1⟩] ⟨[1,-1], 0⟩ (.add 1 1 (.fact 0) (.reduce 3 [1,-1] (.fact 1))))
#guard !(check [] ⟨[1], 0⟩ (.fact 1))

end Linear

namespace Linear

def counter (facts : List Row) (target : Row) (v : Assignment) : Bool :=
  facts.all (fun r => decide (dot v r.coeff ≤ r.limit)) &&
    decide (target.limit < dot v target.coeff)

theorem counter_valid {facts : List Row} {target : Row} {v : Assignment}
    (ok : counter facts target v) : Satisfies v facts ∧ ¬Holds v target := by
  simpa [counter, Satisfies, Holds, List.all_eq_true] using ok

-- Postfix evidence. Fact zero denotes the denial. A reduction carries
-- its claimed quotient so the checker verifies all columns, including
-- the ones the compiler has already eliminated.
def step (stack : List Derivation) (s : String) : Option (List Derivation) := do
  let body := (s.drop 1).toString
  if s.startsWith "f" then return .fact (← body.toNat?) :: stack
  if s.startsWith "a" then
    let r :: l :: rest := stack | none
    let [a, b] := body.splitOn "," | none
    return .add (← a.toNat?) (← b.toNat?) l r :: rest
  if s.startsWith "d" then
    let p :: rest := stack | none
    let [d, qs] := body.splitOn ":" | none
    return .reduce (← d.toNat?) (← (qs.splitOn ",").mapM String.toInt?) p :: rest
  none

def validate (a b t : Int) (line : String) : Option Bool := do
  let "linear-v1" :: ka :: kb :: kt :: words := line.splitOn " " | none
  guard (ka == toString a && kb == toString b && kt == toString t)
  let facts : List Row := [⟨[a, -a, 0], b⟩, ⟨[0, 1, -1], 0⟩]
  let goal : Row := ⟨[1, 0, -1], t⟩
  if let ["counter", sx, sy, sz] := words then
    let args ← [sx, sy, sz].mapM String.toNat?
    guard (args.all (· < 2^64))
    guard (counter facts goal (fun i => (args[i]?.getD 0 : Nat)))
    return false
  let [proof] ← words.foldlM step [] | none
  guard (check facts goal proof)
  return true

#guard validate 2 0 0 "linear-v1 2 0 0 f2 f1 d2:1,-1,0 f0 a1,1 a1,1" == some true
#guard validate 2 0 0 "linear-v2 2 0 0 f2 f1 d2:1,-1,0 f0 a1,1 a1,1" == none
#guard validate 2 0 0 "linear-v1 2 0 0 f2 f1 d2:1,-1,1 f0 a1,1 a1,1" == none
#guard validate 2 0 0 "linear-v1 2 0 0 counter 1 0 0" == none
#guard validate 2 2 0 "linear-v1 2 2 0 counter 1 0 0" == some false
#guard validate 2 2 0 "linear-v1 2 2 0 counter 1 0 1" == none
#guard validate 2 2 0 "linear-v1 2 2 0 counter 1 1 0" == none

end Linear

def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "expected linear-v1 evidence")
  let mut lines := (← IO.FS.readFile path).trimAscii.toString.splitOn "\n"
  let mut proved := 0
  let mut denied := 0
  for a in [1:6] do
    for b in [:8] do
      for t in [:5] do
        let line :: rest := lines | throw (IO.userError "missing size evidence")
        let some verdict := Linear.validate a ((b : Int)-4) ((t : Int)-2) line
          | throw (IO.userError ("invalid size evidence " ++ line))
        lines := rest
        if verdict then proved := proved+1 else denied := denied+1
  unless lines.isEmpty do throw (IO.userError "extra size evidence")
  IO.println s!"linear-v1 {proved} proofs and {denied} counterexamples checked"
