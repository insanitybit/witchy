import Formation

/- A type input read from a declared bound, possibly after one or more
   projections. Caller terms use their own context. Slots belong to the
   callee. The relation is supplied by checked premises or visible impls.
   This model checks selection and propagation for unary heads. -/
namespace Inputs
open Scope

inductive Access where
  | input (traitId : Nat)
  | output (traitId item : Nat)
  deriving DecidableEq, Repr

structure Entry where
  receiver : Term
  access : Access
  value : Term
  deriving DecidableEq, Repr

structure Fact where
  slot : Nat
  value : Term
  deriving DecidableEq, Repr

structure Need where
  receiver : Nat
  access : Access
  result : Nat
  deriving DecidableEq, Repr

structure Call where
  signature : Context
  caller : Context
  width : Nat
  table : List Entry
  known : List Fact
  wants : List Need

def Values (c : Call) (op : Access) (x y : Term) : Prop :=
  Entry.mk x op y ∈ c.table

def candidates (c : Call) (op : Access) (x : Term) : List Term :=
  c.table.filterMap fun e =>
    if e.receiver = x ∧ e.access = op then some e.value else none

theorem candidates_iff {c : Call} {op : Access} {x y : Term} :
    y ∈ candidates c op x ↔ Values c op x y := by
  simp only [candidates, List.mem_filterMap, Values]
  constructor
  · rintro ⟨⟨t,a,v⟩, mem, h⟩
    split at h
    next hits =>
      obtain ⟨rfl,rfl⟩ := hits
      cases h
      exact mem
    · contradiction
  · intro mem
    exact ⟨⟨x,op,y⟩,mem,by simp⟩

def Unique (c : Call) (op : Access) (x y : Term) : Prop :=
  Values c op x y ∧ ∀ z, Values c op x z → z = y

def choose (c : Call) (op : Access) (x : Term) : Option Term :=
  match candidates c op x with
  | [] => none
  | y :: ys => if ys.all (fun z => decide (z = y)) then some y else none

theorem choose_iff {c : Call} {op : Access} {x y : Term} :
    choose c op x = some y ↔ Unique c op x y := by
  simp only [Unique, ← candidates_iff, choose]
  cases candidates c op x with
  | nil => simp
  | cons z zs =>
    simp only [List.mem_cons]
    constructor
    · split
      next agree =>
        intro same
        cases same
        refine ⟨.inl rfl, ?_⟩
        rintro a (rfl | m)
        · rfl
        · exact of_decide_eq_true (List.all_eq_true.mp agree _ m)
      · simp
    · rintro ⟨_, all⟩
      obtain rfl := all z (.inl rfl)
      rw [ite_eq_left (List.all_eq_true.mpr fun a m => decide_eq_true (all a (.inr m)))]

inductive Forced (c : Call) : Fact → Prop where
  | given {p} : p ∈ c.known → Forced c p
  | through {q x y} : q ∈ c.wants → Forced c ⟨q.receiver, x⟩ →
      Unique c q.access x y → Forced c ⟨q.result, y⟩

def follow (c : Call) (q : Need) (p : Fact) : Option Fact :=
  if p.slot = q.receiver then (choose c q.access p.value).map (Fact.mk q.result)
  else none

def consequences (c : Call) (seen : List Fact) : List Fact :=
  c.wants.flatMap fun q => seen.filterMap (follow c q)

def collect (c : Call) : Nat → List Fact
  | 0 => c.known
  | n+1 =>
    let seen := collect c n
    (seen ++ consequences c seen).eraseDups

variable {c : Call} {n : Nat} {p : Fact} {fs : List Fact}

theorem step :
    p ∈ consequences c fs ↔
    ∃ q ∈ c.wants, ∃ x y, Fact.mk q.receiver x ∈ fs ∧
      Unique c q.access x y ∧ p = ⟨q.result, y⟩ := by
  simp only [consequences, List.mem_flatMap, List.mem_filterMap]
  constructor
  · rintro ⟨q,hq,⟨i,x⟩,hx,h⟩
    simp only [follow] at h
    split at h
    next eq =>
      change i = q.receiver at eq
      cases eq
      obtain ⟨y,selected,rfl⟩ := Option.map_eq_some_iff.mp h
      exact ⟨q,hq,x,y,hx,choose_iff.mp selected,rfl⟩
    · contradiction
  · rintro ⟨q,hq,x,y,hx,only,rfl⟩
    exact ⟨q,hq,⟨q.receiver,x⟩,hx,by simp [follow,choose_iff.mpr only]⟩

theorem collected (m : p ∈ collect c n) : Forced c p := by
  induction n generalizing p with
  | zero => exact .given m
  | succ n ih =>
    simp only [collect,List.mem_eraseDups,List.mem_append] at m
    rcases m with old | next
    · exact ih old
    · obtain ⟨q,hq,x,y,seen,one,rfl⟩ := step.mp next
      exact .through hq (ih seen) one

theorem seeded (h : p ∈ c.known) : p ∈ collect c n := by
  induction n with
  | zero => exact h
  | succ n ih =>
    simp only [collect,List.mem_eraseDups,List.mem_append]
    exact .inl ih

def Satisfied (c : Call) (fs : List Fact) (q : Need) : Prop :=
  ∃ x y, Fact.mk q.receiver x ∈ fs ∧ Fact.mk q.result y ∈ fs ∧ Values c q.access x y

def Admissible (c : Call) (fs : List Fact) : Prop :=
  (∀ a ∈ c.known, a ∈ fs) ∧
  (∀ a ∈ fs, a.slot < c.width ∧ Has c.signature c.caller a.value .ty) ∧
  (∀ a ∈ fs, ∀ b ∈ fs, a.slot = b.slot → a.value = b.value) ∧
  (∀ i, i < c.width → ∃ a ∈ fs, a.slot = i) ∧
  ∀ q ∈ c.wants, Satisfied c fs q

def satisfied (c : Call) (fs : List Fact) (q : Need) : Bool :=
  fs.any fun a => fs.any fun b =>
    decide (a.slot = q.receiver ∧ b.slot = q.result ∧ Entry.mk a.value q.access b.value ∈ c.table)

theorem satisfied_iff (c : Call) (fs : List Fact) (q : Need) :
    satisfied c fs q = true ↔ Satisfied c fs q := by
  simp only [satisfied, List.any_eq_true, decide_eq_true_eq, Satisfied, Values]
  constructor
  · rintro ⟨⟨i,x⟩,hx,⟨j,y⟩,hy,hi,hj,row⟩
    change i = q.receiver at hi
    change j = q.result at hj
    subst i j
    exact ⟨x,y,hx,hy,row⟩
  · rintro ⟨x,y,hx,hy,row⟩
    exact ⟨_,hx,_,hy,rfl,rfl,row⟩

def check (c : Call) (fs : List Fact) : Bool :=
  (c.known.all fun a => decide (a ∈ fs)) &&
  (fs.all fun a => decide (a.slot < c.width ∧ infer c.signature c.caller a.value = some .ty)) &&
  (fs.all fun a => fs.all fun b => decide (a.slot = b.slot → a.value = b.value)) &&
  ((List.range c.width).all fun i => fs.any fun a => decide (a.slot = i)) &&
  (c.wants.all (satisfied c fs))

theorem check_iff (c : Call) (fs : List Fact) : check c fs = true ↔ Admissible c fs := by
  simp only [check, Admissible, Bool.and_eq_true, List.all_eq_true, List.any_eq_true,
    decide_eq_true_eq, Formation.typed_iff, List.mem_range, satisfied_iff, and_assoc]

def solve (c : Call) (rounds : Nat) : Option (List Fact) :=
  let fs := collect c rounds
  if check c fs then some fs else none

theorem solve_sound (h : solve c n = some fs) :
    Admissible c fs ∧ ∀ a ∈ fs, Forced c a := by
  unfold solve at h
  dsimp at h
  split at h
  next ok =>
    cases h
    exact ⟨(check_iff _ _).mp ok, fun _ m => collected m⟩
  · contradiction

-- The incoming constraints are mandatory. A value chosen by the
-- independent evaluator must occur in every admissible substitution,
-- even one supplied explicitly by a programmer.
theorem necessary (known : Forced c p) (ok : Admissible c fs) : p ∈ fs := by
  induction known with
  | given h => exact ok.1 _ h
  | @through q x y need _ unique prior =>
    obtain ⟨a,b,ha,hb,hit⟩ := ok.2.2.2.2 q need
    have eq : a = x := ok.2.2.1 _ ha _ prior rfl
    subst a
    have eq' : b = y := unique.2 b hit
    subst b
    exact hb

theorem determined {other : List Fact} (h : solve c n = some fs) (ok : Admissible c other) :
    ∀ p, p ∈ fs ↔ p ∈ other := by
  obtain ⟨valid, derived⟩ := solve_sound h
  intro a
  constructor
  · exact fun m => necessary (derived _ m) ok
  · intro m
    obtain ⟨b,mem,index⟩ := valid.2.2.2.1 a.slot (ok.2.1 a m).1
    have eq := ok.2.2.1 b (necessary (derived _ mem) ok) a m index
    have same : b = a := by cases b; cases a; simp_all
    exact same ▸ mem

-- A set of slots with no incoming data cannot be filled by a cycle
-- or by the positional coincidence of an unrelated trait argument.
theorem unreachable (region : Nat → Prop)
    (empty : ∀ a ∈ c.known, ¬ region a.slot)
    (closed : ∀ q ∈ c.wants, region q.result → region q.receiver)
    (h : Forced c p) : ¬ region p.slot := by
  induction h with
  | given m => exact empty _ m
  | through m _ _ ih => exact fun hit => ih (closed _ m hit)

theorem needs_input (region : Nat → Prop)
    (empty : ∀ a ∈ c.known, ¬ region a.slot)
    (closed : ∀ q ∈ c.wants, region q.result → region q.receiver)
    {i : Nat} (slot : i < c.width) (inside : region i) :
    solve c n = none := by
  cases h : solve c n with
  | none => rfl
  | some xs =>
    obtain ⟨valid, forced⟩ := solve_sound h
    obtain ⟨x,m,rfl⟩ := valid.2.2.2.1 i slot
    exact absurd inside (unreachable region empty closed (forced x m))

theorem collect_order {d : Call} (known : ∀ a, a ∈ c.known ↔ a ∈ d.known)
    (needs : ∀ q, q ∈ c.wants ↔ q ∈ d.wants)
    (entries : ∀ e, e ∈ c.table ↔ e ∈ d.table) :
    ∀ a, a ∈ collect c n ↔ a ∈ collect d n := by
  induction n with
  | zero => exact known
  | succ n ih =>
    intro a
    simp only [collect,List.mem_eraseDups,List.mem_append,step,needs,ih,Unique,Values,entries]

theorem admissible_order {d : Call} {gs : List Fact}
    (known : ∀ a, a ∈ c.known ↔ a ∈ d.known)
    (needs : ∀ q, q ∈ c.wants ↔ q ∈ d.wants)
    (entries : ∀ e, e ∈ c.table ↔ e ∈ d.table)
    (width : c.width = d.width) (sig : c.signature = d.signature) (slots : c.caller = d.caller)
    (same : ∀ a, a ∈ fs ↔ a ∈ gs) : Admissible c fs ↔ Admissible d gs := by
  simp only [Admissible, known, needs, width, sig, slots, same, Satisfied, Values, entries]

theorem admission_order {d : Call}
    (known : ∀ a, a ∈ c.known ↔ a ∈ d.known)
    (needs : ∀ q, q ∈ c.wants ↔ q ∈ d.wants)
    (entries : ∀ e, e ∈ c.table ↔ e ∈ d.table)
    (width : c.width = d.width) (sig : c.signature = d.signature) (slots : c.caller = d.caller) :
    solve c n = none ↔ solve d n = none := by
  have both := admissible_order known needs entries width sig slots
    (collect_order (n := n) known needs entries)
  have same : check c (collect c n) = true ↔ check d (collect d n) = true := by
    simpa only [check_iff] using both
  simp only [solve, same]
  split <;> simp

end Inputs
