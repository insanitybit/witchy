-- Scoped scalar arguments. Evaluate a finite list of weighted slots,
-- independently of the compiler's ordered map and interned indices.
namespace Scalar

structure Slot where
  owner : Nat
  index : Nat
  deriving DecidableEq, Repr

abbrev Terms := List (Slot × Int)
abbrev Assignment := Slot → Int

structure Affine where
  base : Int
  terms : Terms
  deriving DecidableEq, Repr

def dot (v : Assignment) : Terms → Int
  | [] => 0
  | (i, k) :: rest => k * v i + dot v rest

def eval (v : Assignment) (a : Affine) := a.base + dot v a.terms

def add (a b : Affine) : Affine := ⟨a.base + b.base, a.terms ++ b.terms⟩

def scale (k : Int) (a : Affine) : Affine :=
  ⟨k * a.base, a.terms.map fun (i,c) => (i,k*c)⟩

def variableAt (s : Slot) : Affine := ⟨0, [(s,1)]⟩

def replace (owner : Nat) (args : Nat → Affine) (s : Slot) : Affine :=
  if s.owner = owner then args s.index else variableAt s

def applyTerms (sub : Slot → Affine) : Terms → Affine
  | [] => ⟨0, []⟩
  | (s, k) :: rest => add (scale k (sub s)) (applyTerms sub rest)

def substitute (sub : Slot → Affine) (a : Affine) :=
  add ⟨a.base, []⟩ (applyTerms sub a.terms)

theorem dot_append (v : Assignment) (a b : Terms) :
    dot v (a ++ b) = dot v a + dot v b := by
  induction a with
  | nil => simp [dot]
  | cons p rest ih =>
    cases p
    simp only [List.cons_append, dot, ih]
    omega

theorem dot_scaled (v : Assignment) (k : Int) (ts : Terms) :
    dot v (ts.map fun (i,c) => (i,k*c)) = k * dot v ts := by
  induction ts with
  | nil => simp [dot]
  | cons p rest ih =>
    cases p
    simp only [List.map_cons, dot, ih, Int.mul_add, Int.mul_assoc]

theorem eval_add (v : Assignment) (a b : Affine) :
    eval v (add a b) = eval v a + eval v b := by
  simp only [eval, add, dot_append]
  omega

theorem eval_scale (v : Assignment) (k : Int) (a : Affine) :
    eval v (scale k a) = k * eval v a := by
  simp only [eval, scale, dot_scaled, Int.mul_add]

theorem eval_terms (v : Assignment) (sub : Slot → Affine) (ts : Terms) :
    eval v (applyTerms sub ts) = dot (fun s => eval v (sub s)) ts := by
  induction ts with
  | nil => simp [applyTerms, eval, dot]
  | cons p rest ih =>
    cases p
    simp only [applyTerms, dot, eval_add, eval_scale, ih]

theorem substitute_eval (v : Assignment) (sub : Slot → Affine) (a : Affine) :
    eval v (substitute sub a) = eval (fun s => eval v (sub s)) a := by
  rw [substitute, eval_add, eval_terms]
  simp [eval, dot]

theorem other_owner (v : Assignment) (f : Nat) (args : Nat → Affine)
    (s : Slot) (hne : s.owner ≠ f) : eval v (replace f args s) = v s := by
  simp [replace, hne, variableAt, eval, dot]

inductive Argument where
  | number (n : Nat)
  | flag (b : Bool)
  deriving DecidableEq, Repr

def limit : Nat := 18446744073709551615

def close (v : Assignment) (lo hi : Nat) (a : Affine) : Option Argument :=
  let z := eval v a
  if 0 ≤ z ∧ lo ≤ z.toNat ∧ z.toNat ≤ hi ∧ z.toNat ≤ limit then
    some (.number z.toNat)
  else none

theorem close_range {v : Assignment} {lo hi : Nat} {a : Affine} {arg : Argument}
    (h : close v lo hi a = some arg) :
    ∃ n, arg = .number n ∧ eval v a = n ∧ lo ≤ n ∧ n ≤ hi ∧ n ≤ limit := by
  unfold close at h
  dsimp only at h
  split at h
  · rename_i good
    refine ⟨(eval v a).toNat, (Option.some.inj h).symm, ?_, good.2⟩
    omega
  · contradiction

theorem same_key (v : Assignment) (a b : Affine) (lo hi : Nat)
    (h : eval v a = eval v b) : close v lo hi a = close v lo hi b := by
  simp [close, h]

theorem kinds_disjoint (b : Bool) (n : Nat) : Argument.number n ≠ Argument.flag b := by
  intro h
  cases h

private def values := [0, 1, 2, 3, 4, 42, limit / 2, limit]
private def trial (x y : Nat) : String := Id.run do
  let a : Affine := ⟨3, [(⟨7,0⟩,2), (⟨9,0⟩,-1)]⟩
  let first := substitute (replace 7 fun _ => ⟨x, []⟩) a
  let result := close (fun _ => y) 0 limit first
  return match result with
    | some (.number n) => toString n
    | _ => "reject"

def grid : IO Unit := do
  for x in values do
    for y in values do
      IO.println s!"scalar-v1 {x} {y} {trial x y}"

end Scalar

def main := Scalar.grid
