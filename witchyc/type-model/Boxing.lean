-- The input to try_box is one unsigned literal. Demands are collected
-- at the named positions after resolving calls and lexical bindings.
namespace Boxing

inductive Width where
  | u8 | u16 | u64
  deriving DecidableEq, Repr

inductive Ty where
  | scalar (w : Width)
  | owner (item : Ty)
  | result (ok err : Ty)
  deriving DecidableEq, Repr

inductive Position where
  | input | success | failure | unboxed | call
  deriving DecidableEq, Repr

def atWidth (w : Width) : Position → Ty
  | .input | .failure | .unboxed => .scalar w
  | .success => .owner (.scalar w)
  | .call => .result (.owner (.scalar w)) (.scalar w)

def read : Ty → Width
  | .scalar w => w
  | .owner x => read x
  | .result _ y => read y

theorem recover (w : Width) (p : Position) : read (atWidth w p) = w := by
  cases p <;> rfl

def bits : Width → Nat
  | .u8 => 8
  | .u16 => 16
  | .u64 => 64

abbrev Demands := List (Position × Ty)

-- Read once, then validate every position, including the one read.
def choose : Demands → Width
  | [] => .u64
  | (_, t) :: _ => read t

def infer (n : Nat) (ds : Demands) : Option Width :=
  let w := choose ds
  if n < 2^(bits w) ∧ ds.all (fun d => decide (d.2 = atWidth w d.1)) then
    some w
  else none

def Valid (n : Nat) (ds : Demands) (w : Width) : Prop :=
  n < 2^(bits w) ∧ (ds = [] → w = .u64) ∧
  ∀ p t, (p, t) ∈ ds → t = atWidth w p

theorem forced {ds : Demands} {n : Nat} {w : Width} (h : Valid n ds w) :
    choose ds = w := by
  cases ds with
  | nil => exact (h.2.1 rfl).symm
  | cons d ds =>
    rcases d with ⟨p,t⟩
    simp only [choose, h.2.2 p t (by simp), recover]

theorem infer_iff {ds : Demands} {n : Nat} {w : Width} :
    infer n ds = some w ↔ Valid n ds w := by
  constructor
  · intro h
    simp only [infer, List.all_eq_true, decide_eq_true_eq] at h
    split at h
    · rename_i ok
      cases h
      exact ⟨ok.1, fun hd => by rw [hd]; rfl, fun p t mem => ok.2 (p,t) mem⟩
    · contradiction
  · intro h
    simp only [infer, forced h, List.all_eq_true, decide_eq_true_eq]
    exact ite_eq_left ⟨h.1, fun ⟨p,t⟩ mem => h.2.2 p t mem⟩

theorem unique {ds : Demands} {n : Nat} {u v : Width}
    (hu : Valid n ds u) (hv : Valid n ds v) : u = v :=
  (forced hu).symm.trans (forced hv)

theorem permute {xs ys : Demands} {n : Nat} {w : Width} (h : xs.Perm ys) :
    infer n xs = some w ↔ infer n ys = some w := by
  have empty : xs = [] ↔ ys = [] := by
    simpa using (show xs.length = 0 ↔ ys.length = 0 by rw [h.length_eq])
  simp only [infer_iff, Valid, empty, h.mem_iff]

-- Even if the error type alone suggests a width, the complete
-- success owner and the returned input have to agree.
theorem conflicting {n : Nat} {ds : Demands} {x y : Ty}
    (h : (.call, .result (.owner x) y) ∈ ds) (ne : x ≠ y) :
    infer n ds = none := by
  cases eq : infer n ds with
  | none => rfl
  | some w =>
    have same := (infer_iff.mp eq).2.2 _ _ h
    simp [atWidth] at same
    exact False.elim (ne (same.1.trans same.2.symm))

def useAt (p : Position) (k : Nat) : Demands :=
  match k % 4 with
  | 0 => []
  | 1 => [(p, atWidth .u8 p)]
  | 2 => [(p, atWidth .u16 p)]
  | _ => [(p, atWidth .u64 p)]

def grid (s : Nat) : Nat × Demands :=
  let payload := useAt .input s
  let ok := useAt (if s / 1024 % 2 = 0 then .success else .unboxed) (s / 4)
  let err := useAt .failure (s / 16)
  let written := useAt .call (s / 64)
  let arms := if s / 512 % 2 = 0 then ok ++ err else err ++ ok
  (if s / 256 % 2 = 0 then 42 else 256, payload ++ written ++ arms)

def Width.name : Width → String
  | .u8 => "U8"
  | .u16 => "U16"
  | .u64 => "U64"

def printGrid : IO Unit := do
  for seed in [:2048] do
    let (n, ds) := grid seed
    let decision := match infer n ds with
      | some w => s!"{w.name} Box<{w.name}> {w.name}"
      | none => "reject"
    IO.println s!"box-v1 {seed} {decision}"

end Boxing

def main := Boxing.printGrid
