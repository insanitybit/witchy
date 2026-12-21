-- Constraints on one local type slot, after name and scope resolution.
-- A read such as Vec.len contributes no element equation.
namespace Slot

inductive Hint where
  | read
  | integer
  | known (ty : String)
  deriving DecidableEq

inductive Verdict where
  | needAnnotation
  | conflict
  | solved (ty : String)
  deriving DecidableEq

def equations (hints : List Hint) : List String :=
  hints.filterMap fun h => match h with
    | .known t => some t
    | _ => none

def solve (hints : List Hint) : Verdict :=
  match equations hints with
  | [] => if .integer ∈ hints then .solved "U64" else .needAnnotation
  | x :: rest => if rest.all (· == x) then .solved x else .conflict

theorem read_neutral (xs ys : List Hint) :
    solve (xs ++ .read :: ys) = solve (xs ++ ys) := by
  simp [solve, equations]

theorem solved_iff {hs : List Hint} {t : String} :
    solve hs = .solved t ↔
      (equations hs = [] ∧ .integer ∈ hs ∧ t = "U64") ∨
      (t ∈ equations hs ∧ ∀ u ∈ equations hs, u = t) := by
  unfold solve
  cases eq : equations hs with
  | nil =>
    by_cases h : Hint.integer ∈ hs <;> simp [h, eq_comm]
  | cons x xs =>
    by_cases h : xs.all (· == x) = true
    · have same : ∀ u ∈ xs, u = x := by simpa using List.all_eq_true.mp h
      simp [h]
      constructor
      · intro xt
        subst t
        simp
        exact same
      · intro hyp
        exact hyp.2.1
    · simp [h]
      intro _ xt
      subst t
      simpa [List.all_eq_true] using h

theorem order_independent {xs ys : List Hint} (h : xs.Perm ys) (t : String) :
    solve xs = .solved t ↔ solve ys = .solved t := by
  have hp : (equations xs).Perm (equations ys) := h.filterMap _
  have mem (u) : u ∈ equations xs ↔ u ∈ equations ys := hp.mem_iff
  have empty : equations xs = [] ↔ equations ys = [] := by
    simpa using (show (equations xs).length = 0 ↔ (equations ys).length = 0 by rw [hp.length_eq])
  simp only [solved_iff, empty, mem, h.mem_iff]

example : solve [.read, .known "U8", .integer] = .solved "U8" := by decide
example : solve [.read, .known "Bool", .known "U64"] = .conflict := by decide
example : solve [.read] = .needAnnotation := by decide

end Slot

-- Resolved input, after assigning distinct slots to local names and
-- projected positions. Only equal edges share demands. The independent
-- evaluator floods a component before inspecting any integer defaults.
namespace Slot.Network

abbrev Edges := List (Nat × Nat)

inductive Path (edges : Edges) (start : Nat) : Nat → Prop where
  | here : Path edges start start
  | forward {i j} : Path edges start i → (i, j) ∈ edges → Path edges start j
  | backward {i j} : Path edges start j → (i, j) ∈ edges → Path edges start i

def expand (edges : Edges) (seen : List Nat) : List Nat :=
  seen ++ edges.filterMap (fun e =>
    if e.1 ∈ seen then some e.2 else if e.2 ∈ seen then some e.1 else none)

def visit (edges : Edges) (start : Nat) : Nat → List Nat
  | 0 => [start]
  | n+1 => (expand edges (visit edges start n)).eraseDups

theorem connected {edges : Edges} {x y fuel : Nat} (h : y ∈ visit edges x fuel) :
    Path edges x y := by
  induction fuel generalizing y with
  | zero =>
    simp [visit] at h
    subst y
    exact .here
  | succ n ih =>
    simp only [visit, List.mem_eraseDups, expand, List.mem_append, List.mem_filterMap] at h
    rcases h with old | ⟨⟨a,b⟩, mem, he⟩
    · exact ih old
    · dsimp at he
      split at he
      · rename_i ha
        cases he
        exact .forward (ih ha) mem
      · split at he
        · rename_i hb
          cases he
          exact .backward (ih hb) mem
        · contradiction

structure Problem where
  edges : Edges
  demands : List (Nat × Hint)
  literals : List (Nat × Nat)

def hints (p : Problem) (x : Nat) : List Hint :=
  let keys := visit p.edges x p.edges.length
  p.demands.filterMap fun d => if d.1 ∈ keys then some d.2 else none

def output (p : Problem) (x : Nat) := solve (hints p x)

-- An inferred width must have a determining use on a connected
-- slot, or be the documented fallback requested by a literal.
theorem origin {p : Problem} {x : Nat} {t : String} (h : output p x = .solved t) :
    (t = "U64" ∧ .integer ∈ hints p x) ∨
      ∃ y, Path p.edges x y ∧ (y, .known t) ∈ p.demands := by
  rcases solved_iff.mp h with ⟨_, m, eq⟩ | ⟨m, _⟩
  · exact .inl ⟨eq, m⟩
  · right
    obtain ⟨tag, hm, ht⟩ := List.mem_filterMap.mp m
    cases tag with
    | read | integer => contradiction
    | known v =>
      cases ht
      obtain ⟨⟨y, d⟩, hd, he⟩ := List.mem_filterMap.mp hm
      dsimp at he
      split at he
      · rename_i hy
        cases he
        exact ⟨y, connected hy, hd⟩
      · contradiction

def fits (v : Verdict) (n : Nat) : Bool :=
  match v with
  | .solved "U8" => n < 256
  | .solved "U16" => n < 65536
  | .solved "U64" => n < 2^64
  | _ => false

def obey (v : Verdict) (h : Hint) : Bool :=
  match v, h with
  | .solved x, .known y => x == y
  | .solved _, _ => true
  | _, _ => false

def accepted (p : Problem) : Bool :=
  p.edges.all (fun e => decide (output p e.1 = output p e.2)) &&
  p.demands.all (fun d => obey (output p d.1) d.2) &&
  p.literals.all (fun d => fits (output p d.1) d.2)

theorem sound {p : Problem} (ok : accepted p = true) :
    (∀ x y, (x,y) ∈ p.edges → output p x = output p y) ∧
    (∀ x t, (x, .known t) ∈ p.demands → output p x = .solved t) ∧
    (∀ x n, (x,n) ∈ p.literals → fits (output p x) n = true) := by
  simp only [accepted, Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq] at ok
  refine ⟨fun x y h => ok.1.1 (x,y) h, ?_, fun x n h => ok.2 (x,n) h⟩
  intro x t h
  have eq := ok.1.2 (x, .known t) h
  cases e : output p x <;> simp [obey, e] at eq ⊢
  exact eq

theorem along {p : Problem} {x y : Nat} (ok : accepted p = true)
    (h : Path p.edges x y) : output p x = output p y := by
  induction h with
  | here => rfl
  | forward _ step ih => exact ih.trans ((sound ok).1 _ _ step)
  | backward _ step ih => exact ih.trans ((sound ok).1 _ _ step).symm

def demand (n : Nat) : Hint :=
  match n % 4 with
  | 1 => .known "U8"
  | 2 => .known "U16"
  | 3 => .known "U64"
  | _ => .read

def test (seed : Nat) : Problem :=
  let link := if seed / 64 % 2 = 1 then [(0,1)] else []
  let edges := match seed / 128 % 4 with
    | 0 => [(0,2),(1,3)]
    | 1 => [(2,0),(3,1)]
    | 2 => [(0,4),(4,2),(1,5),(5,3)]
    | _ => [(2,6),(6,4),(4,0),(3,7),(7,5),(5,1)]
  let uses := [(2,demand seed), (3,demand (seed / 4))]
  let literal (n : Nat) := if n % 2 = 0 then 42 else 256
  ⟨edges ++ link, [(0,.integer),(1,.integer)] ++
    (if seed < 512 then uses else uses.reverse),
    [(0,literal (seed / 16)),(1,literal (seed / 32))]⟩

def printGrid : IO Unit := do
  for seed in [:1024] do
    let p := test seed
    let decision := match output p 0, output p 1 with
      | .solved a, .solved b => if accepted p then a ++ " " ++ b else "reject"
      | _, _ => "reject"
    IO.println s!"infer-v1 {seed} {decision}"

end Slot.Network

def main := Slot.Network.printGrid
