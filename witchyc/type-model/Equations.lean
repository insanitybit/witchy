/- Consistency of equations between known associated outputs and their
   written requirements. Constructor identities and parameter slots are
   scoped before comparison. The return value represents all solutions,
   and cannot be used to choose a trait impl or solve caller arguments. -/
namespace Equations

inductive Value where
  | head : Nat → Value
  | app : Value → Value → Value
  deriving DecidableEq, Repr

inductive Term where
  | slot : Nat → Term
  | head : Nat → Term
  | app : Term → Term → Term
  deriving DecidableEq, Repr

abbrev Assignment := Nat → Value
abbrev Constraint := Term × Term
abbrev Equations := List Constraint
abbrev Binding := Nat × Term

def eval (ρ : Assignment) : Term → Value
  | .slot i => ρ i
  | .head i => .head i
  | .app a b => .app (eval ρ a) (eval ρ b)

def Models (qs : Equations) (ρ : Assignment) : Prop :=
  ∀ q ∈ qs, eval ρ q.1 = eval ρ q.2

theorem models_cons (l r : Term) (qs : Equations) (ρ : Assignment) :
    Models ((l,r) :: qs) ρ ↔ eval ρ l = eval ρ r ∧ Models qs ρ := by
  simp [Models]

def uses (i : Nat) : Term → Bool
  | .slot j => decide (j = i)
  | .head _ => false
  | .app a b => uses i a || uses i b

def nodes : Value → Nat
  | .head _ => 1
  | .app a b => nodes a + nodes b + 1

theorem contains (ρ : Assignment) (i : Nat) (t : Term) (h : uses i t = true) :
    t = .slot i ∨ nodes (ρ i) < nodes (eval ρ t) := by
  induction t with
  | slot j => left; simp [uses] at h; rw [h]
  | head => simp [uses] at h
  | app a b ha hb =>
    right
    simp only [eval, nodes]
    simp [uses] at h
    rcases h with h | h
    · rcases ha h with h' | h'
      · subst a; simp [eval]; omega
      · omega
    · rcases hb h with h' | h'
      · subst b; simp [eval]; omega
      · omega

theorem no_cycle (ρ : Assignment) (i : Nat) (t : Term)
    (diff : Term.slot i ≠ t) (h : uses i t = true) : ρ i ≠ eval ρ t := by
  have less := (contains ρ i t h).resolve_left (Ne.symm diff)
  intro eq
  rw [eq] at less
  exact Nat.lt_irrefl _ less

def replace (i : Nat) (v : Term) : Term → Term
  | .slot j => if j = i then v else .slot j
  | .head j => .head j
  | .app a b => .app (replace i v a) (replace i v b)

def set (ρ : Assignment) (i : Nat) (v : Term) : Assignment :=
  fun j => if j = i then eval ρ v else ρ j

theorem eval_replace (ρ : Assignment) (i : Nat) (v t : Term) :
    eval ρ (replace i v t) = eval (set ρ i v) t := by
  induction t with
  | slot j => by_cases h : j = i <;> simp [eval, replace, set, h]
  | head => rfl
  | app a b ha hb => simp [eval, replace, ha, hb]

theorem independent (ρ : Assignment) (i : Nat) (v t : Term)
    (h : uses i t = false) : eval (set ρ i v) t = eval ρ t := by
  induction t with
  | slot j => simp [uses] at h; simp [eval, set, h]
  | head => rfl
  | app a b ha hb => simp [uses] at h; simp [eval, ha h.1, hb h.2]

theorem fixed (ρ : Assignment) (i : Nat) (v : Term)
    (h : ρ i = eval ρ v) : set ρ i v = ρ := by
  funext j
  by_cases eq : j = i <;> simp [set, eq, h]

def applyTo (i : Nat) (v : Term) (qs : Equations) : Equations :=
  qs.map fun (l,r) => (replace i v l, replace i v r)

theorem replace_models (i : Nat) (v : Term) (qs : Equations) (ρ : Assignment) :
    Models (applyTo i v qs) ρ ↔ Models qs (set ρ i v) := by
  induction qs with
  | nil => simp [applyTo, Models]
  | cons q qs ih =>
    obtain ⟨l,r⟩ := q
    change Models ((replace i v l, replace i v r) :: applyTo i v qs) ρ ↔ _
    rw [models_cons, models_cons, eval_replace, eval_replace, ih]

inductive Answer where
  | exhausted
  | conflict
  | accept : List Binding → Answer
  deriving DecidableEq, Repr

def realize : List Binding → Assignment → Assignment
  | [], ρ => ρ
  | (i,t)::rest, ρ => set (realize rest ρ) i t

def Represents : Answer → Assignment → Prop
  | .accept plan, ρ => ∃ σ, realize plan σ = ρ
  | _, _ => False

def Correct (qs : Equations) (answer : Answer) : Prop :=
  answer = .exhausted ∨ ∀ ρ, Models qs ρ ↔ Represents answer ρ

def prepend (i : Nat) (v : Term) : Answer → Answer
  | .accept plan => .accept ((i,v) :: plan)
  | .conflict => .conflict
  | .exhausted => .exhausted

theorem prepend_iff (i : Nat) (v : Term) (a : Answer) (ρ : Assignment) :
    Represents (prepend i v a) ρ ↔ ∃ σ, Represents a σ ∧ set σ i v = ρ := by
  cases a with
  | accept plan =>
    constructor
    · rintro ⟨τ, h⟩
      exact ⟨realize plan τ, ⟨τ, rfl⟩, h⟩
    · rintro ⟨σ, ⟨τ, rfl⟩, h⟩
      exact ⟨τ, h⟩
  | _ => simp [prepend, Represents]

def eliminate (next : Equations → Answer) (i : Nat) (v : Term) (qs : Equations) : Answer :=
  if uses i v then .conflict else prepend i v (next (applyTo i v qs))

theorem eliminate_correct (next : Equations → Answer)
    (ih : ∀ qs, Correct qs (next qs)) (i : Nat) (v : Term) (qs : Equations)
    (diff : Term.slot i ≠ v) :
    Correct ((.slot i, v)::qs) (eliminate next i v qs) := by
  unfold eliminate
  split
  · rename_i h
    right
    intro ρ
    simp [models_cons, eval, no_cycle ρ i v diff h, Represents]
  · rename_i h
    have fresh : uses i v = false := by simpa using h
    rcases ih (applyTo i v qs) with ht | hc
    · left; rw [ht]; rfl
    right
    intro ρ
    rw [models_cons, prepend_iff]
    constructor
    · rintro ⟨eq, rest⟩
      have keep := fixed ρ i v eq
      exact ⟨ρ, (hc ρ).mp ((replace_models i v qs ρ).mpr (keep.symm ▸ rest)), keep⟩
    · rintro ⟨σ, hs, rfl⟩
      refine ⟨?_, (replace_models i v qs σ).mp ((hc σ).mpr hs)⟩
      rw [independent σ i v v fresh]
      simp [eval, set]

def step (next : Equations → Answer) (l r : Term) (qs : Equations) : Answer :=
  if l = r then next qs
  else match l, r with
    | .slot i, t => eliminate next i t qs
    | t, .slot i => eliminate next i t qs
    | .app a b, .app c d => next ((a,c)::(b,d)::qs)
    | _, _ => .conflict

theorem transfer {a b : Equations} {out : Answer}
    (h : ∀ ρ, Models a ρ ↔ Models b ρ) (h' : Correct b out) : Correct a out := by
  rcases h' with e | e
  · exact .inl e
  exact .inr (fun ρ => (h ρ).trans (e ρ))

theorem step_correct (next : Equations → Answer) (ih : ∀ qs, Correct qs (next qs))
    (l r : Term) (qs : Equations) : Correct ((l,r)::qs) (step next l r qs) := by
  unfold step
  split
  · rename_i e; subst r
    exact transfer (by intro ρ; simp [models_cons]) (ih qs)
  rename_i d
  have rev : ∀ ρ, Models ((l,r)::qs) ρ ↔ Models ((r,l)::qs) ρ := by
    intro ρ; simp [models_cons, eq_comm]
  cases l with
  | slot i => exact eliminate_correct next ih i r qs d
  | head i =>
    cases r with
    | slot j => exact transfer rev (eliminate_correct next ih j _ qs (Ne.symm d))
    | head j =>
      have neq : i ≠ j := by intro h; exact d (h ▸ rfl)
      right; intro ρ; simp [models_cons, eval, neq, Represents]
    | app c f => right; intro ρ; simp [models_cons, eval, Represents]
  | app a b =>
    cases r with
    | slot j => exact transfer rev (eliminate_correct next ih j _ qs (Ne.symm d))
    | head j => right; intro ρ; simp [models_cons, eval, Represents]
    | app c f =>
      apply transfer _ (ih ((a,c)::(b,f)::qs))
      intro ρ; simp [models_cons, eval, and_assoc]

def solve : Nat → Equations → Answer
  | _, [] => .accept []
  | 0, _::_ => .exhausted
  | fuel+1, (l,r)::qs => step (solve fuel) l r qs

theorem solve_correct (fuel : Nat) (qs : Equations) : Correct qs (solve fuel qs) := by
  induction fuel generalizing qs with
  | zero =>
    cases qs with
    | nil => right; intro ρ; simp [solve, Models, Represents, realize]
    | cons => exact .inl rfl
  | succ n ih =>
    cases qs with
    | nil => right; intro ρ; simp [solve, Models, Represents, realize]
    | cons p rest => exact step_correct (solve n) ih p.1 p.2 rest

theorem conflict_impossible {qs : Equations} {fuel : Nat}
    (h : solve fuel qs = .conflict) (ρ : Assignment) : ¬ Models qs ρ := by
  have res := solve_correct fuel qs
  rw [h] at res
  exact fun hs => (res.resolve_left (by decide) ρ).mp hs

theorem all_solutions {qs : Equations} {fuel : Nat} {plan : List Binding}
    (h : solve fuel qs = .accept plan) (ρ : Assignment) :
    Models qs ρ ↔ ∃ σ, realize plan σ = ρ := by
  have res := solve_correct fuel qs
  rw [h] at res
  exact res.resolve_left (by simp) ρ

theorem witness {qs : Equations} {fuel : Nat} {plan : List Binding}
    (h : solve fuel qs = .accept plan) (σ : Assignment) : Models qs (realize plan σ) :=
  (all_solutions h _).mpr ⟨σ, rfl⟩

theorem permutation {qs rs : Equations} {m n : Nat} {left right : List Binding}
    (p : qs.Perm rs) (h : solve m qs = .accept left) (g : solve n rs = .accept right)
    (ρ : Assignment) :
    (∃ σ, realize left σ = ρ) ↔ ∃ τ, realize right τ = ρ := by
  rw [← all_solutions h, ← all_solutions g]
  exact ⟨fun f q hq => f q (p.mem_iff.mpr hq), fun f q hq => f q (p.mem_iff.mp hq)⟩

theorem no_disagreement {qs rs : Equations} {m n : Nat} {plan : List Binding}
    (p : qs.Perm rs) (h : solve m qs = .accept plan) : solve n rs ≠ .conflict := by
  intro g
  have f := witness h (fun _ => .head 0)
  exact conflict_impossible g _ (fun q hq => f q (p.mem_iff.mpr hq))

end Equations
