import LastRead

/- A method returns &'m U64 from &'m Entry<'a> and &Key<'b>.
   Each record stores a reference and an ordinary number. Its storage
   slot and the referent of its stored reference are distinct paths.
   An impl can identify the two inner lifetimes. A generic caller
   knows only the method signature, so must cover either header. -/
namespace QueryLoan
open Lending NestedOrigin LastRead EquationUse

inductive Path where
  | entry
  | held
  | key
  | item
  deriving DecidableEq, Repr

-- Lifetime 0 is the receiver borrow, 1 the entry's stored reference,
-- 2 the borrow of the query, 3 the query's own inner lifetime.
def origin (tied : Bool) : Path → Life
  | .entry => .step 0
  | .held => .step 1
  | .key => .step 2
  | .item => if tied then .step 1 else .step 3

def premises (tied : Bool) : Bounds :=
  [(.step 1,.step 0),(origin tied .item,.step 2)]

def Permitted (tied : Bool) (p : Path) : Prop :=
  ∀ w, Models w (premises tied) → Contains w (origin tied p) (.step 0)

def body (tied : Bool) (p : Path) : Bool :=
  reaches (premises tied) (origin tied p) (.step 0)

-- The receiver and what it holds can outlive both the query itself
-- and anything held only by an unrelated inner lifetime.
def witness : World := fun i t => t = 0 ∨ i < 2

theorem allowed (tied : Bool) : Models witness (premises tied) := by
  intro x y m
  simp only [premises,List.mem_cons,List.not_mem_nil,or_false,Prod.mk.injEq] at m
  rcases m with ⟨rfl,rfl⟩ | ⟨rfl,rfl⟩
  · intro t h
    simp [live,witness]
  · cases tied <;> simp [Contains,origin,live,witness]

theorem decision (tied : Bool) (p : Path) :
    body tied p = true ↔ Permitted tied p := by
  constructor
  · exact fun h _ ok => path_sound ok h
  · intro yes
    have keep := yes witness (allowed tied) 1 (by simp [live,witness])
    cases tied <;> cases p <;> first | decide | simp [origin,live,witness] at keep

inductive View where
  | direct (tied : Bool)
  | generic

def Visible : View → Bool → Prop
  | .direct b,tied => tied = b
  | .generic,_ => True

def supports (v : View) (p : Path) : Bool :=
  match v with
  | .direct b => body b p
  | .generic => body false p || body true p

theorem supports_iff (v : View) (p : Path) :
    supports v p = true ↔ ∃ tied, Visible v tied ∧ Permitted tied p := by
  cases v with
  | direct b => simp [supports,Visible,decision]
  | generic =>
    simp only [supports,Bool.or_eq_true,decision,Visible,true_and]
    constructor
    · exact fun h => h.elim (fun a => ⟨false,a⟩) (fun a => ⟨true,a⟩)
    · rintro ⟨b,h⟩
      cases b
      · exact .inl h
      · exact .inr h

def paths (v : View) := [Path.entry,.held,.key,.item].filter (supports v)

theorem paths_iff {v : View} {p : Path} :
    p ∈ paths v ↔ ∃ tied, Visible v tied ∧ Permitted tied p := by
  rw [← supports_iff]
  have every : p ∈ [Path.entry,.held,.key,.item] := by cases p <;> simp
  simp [paths,every]

theorem forwarded {v : View} {p : Path} (m : p ∈ paths v) : p ∈ paths .generic := by
  obtain ⟨b,_,ok⟩ := paths_iff.mp m
  exact paths_iff.mpr ⟨b,trivial,ok⟩

-- A forwarding step passes on the arguments but abstracts over the
-- implementation. Any positive number of steps has the same view.
def view (tied : Bool) : Nat → View
  | 0 => .direct tied
  | _+1 => .generic

theorem covers (tied : Bool) (n : Nat) : Visible (view tied n) tied := by
  cases n
  · rfl
  · trivial

abbrev Addresses := Path → Nat

def retains (v : View) (args : Addresses) : List Nat :=
  (paths v).map args

def safe (v : View) (args : Addresses) (es : List Event) : Bool :=
  (retains v args).all (fun a => (scan a es).1)

def Available (v : View) (args : Addresses) (σ : Store) : Prop :=
  ∀ p ∈ paths v, ∃ x, σ (args p) = some x

def Reads (args : Addresses) (σ : Store) (es : List Event) (p : Path) : Prop :=
  ∃ x, σ (args p) = some x ∧ execute (args p) σ true es =
    some (List.replicate (reads es) x, run σ (changes es))

theorem reads_iff {args : Addresses} {σ : Store} {es : List Event} {p : Path}
    (existsValue : ∃ x, σ (args p) = some x) :
    Reads args σ es p ↔ (scan (args p) es).1 = true := by
  obtain ⟨x,h⟩ := existsValue
  simp [Reads,h,exact_execution h]

-- A checked continuation must run for every implementation the
-- caller can see. Two paths may refer to the same address.
theorem all_paths {v : View} {args : Addresses} {es : List Event} :
    safe v args es = true ↔ ∀ p ∈ paths v, (scan (args p) es).1 = true := by
  simp [safe,retains]

theorem continuation {v : View} {args : Addresses} {σ : Store} {es : List Event}
    (live : Available v args σ) :
    safe v args es = true ↔
      ∀ tied, Visible v tied → ∀ p, Permitted tied p → Reads args σ es p := by
  rw [all_paths]
  constructor
  · intro all tied visible p permit
    have m : p ∈ paths v := paths_iff.mpr ⟨tied,visible,permit⟩
    exact (reads_iff (live p m)).mpr (all p m)
  · intro every p m
    obtain ⟨tied,visible,permit⟩ := paths_iff.mp m
    exact (reads_iff (live p m)).mp (every tied visible p permit)

inductive Verdict where
  | badBody
  | busy
  | returns (dest : Nat) (loans : List Nat)
  deriving DecidableEq, Repr

def check (tied : Bool) (p : Path) (n : Nat) (args : Addresses) (es : List Event) : Verdict :=
  if body tied p then
    let v := view tied n
    if safe v args es then .returns (args p) (retains v args) else .busy
  else .badBody

theorem sound {tied : Bool} {p : Path} {n a : Nat} {args : Addresses}
    {σ : Store} {loans : List Nat} {es : List Event}
    (live : Available (view tied n) args σ)
    (ok : check tied p n args es = .returns a loans) :
    Permitted tied p ∧ a = args p ∧ a ∈ loans ∧ Reads args σ es p ∧
    (∀ q, Permitted tied q → Reads args σ es q) := by
  unfold check at ok
  split at ok
  · next valid =>
    dsimp only at ok
    split at ok
    · next checked =>
      cases ok
      have permit := (decision tied p).mp valid
      have seen := covers tied n
      have covered := (continuation live).mp checked tied seen
      exact ⟨permit,rfl,List.mem_map_of_mem (paths_iff.mpr ⟨tied,seen,permit⟩),
        covered p permit,covered⟩
    · contradiction
  · contradiction

-- A generic refusal can be witnessed by a *different* implementation.
-- It never asserts that this particular body must touch the changed
-- value. The visible header and a typed return path exhibit the risk.
theorem risk {tied : Bool} {p : Path} {n : Nat} {args : Addresses}
    {σ : Store} {es : List Event} (live : Available (view tied n) args σ)
    (no : check tied p n args es = .busy) :
    ∃ b q, Visible (view tied n) b ∧ Permitted b q ∧ execute (args q) σ true es = none := by
  have failed : safe (view tied n) args es ≠ true := by
    intro yes
    simp [check,yes] at no
    split at no <;> contradiction
  rw [ne_eq,all_paths] at failed
  obtain ⟨q,notAll⟩ := Classical.not_forall.mp failed
  have m : q ∈ paths (view tied n) := Classical.byContradiction fun no => notAll fun h => absurd h no
  obtain ⟨b,vis,permit⟩ := paths_iff.mp m
  obtain ⟨x,h⟩ := live q m
  have scanFailed : (scan (args q) es).1 ≠ true := fun h => notAll fun _ => h
  exact ⟨b,q,vis,permit,by rw [exact_execution h,ite_eq_right scanFailed]⟩

theorem direct {tied : Bool} {args : Addresses} {es : List Event}
    (ok : safe .generic args es = true) : safe (.direct tied) args es = true := by
  exact all_paths.mpr fun p m => all_paths.mp ok p (forwarded m)

theorem after_read (v : View) (args : Addresses) (x : Change) :
    safe v args [.read,.update x] = true := by
  apply all_paths.mpr
  intro p _
  simp [scan]

theorem conflict {v : View} {args : Addresses} {x : Change} :
    safe v args [.update x,.read] = true ↔ x.address ∉ retains v args := by
  simp [safe,scan]
  constructor
  · exact fun all hit => all x.address hit rfl
  · exact fun no _ hit eq => no (eq.symm ▸ hit)

theorem needed {v : View} {args : Addresses} {allowed : List Nat}
    (ok : ∀ x : Change, x.address ∉ allowed → safe v args [.update x,.read] = true) :
    ∀ a ∈ retains v args, a ∈ allowed := by
  intro a included
  apply Classical.byContradiction
  intro no
  exact conflict.mp (ok ⟨a,none⟩ no) included

-- Each wrapper preserves argument order. Check the declaration at
-- each call, retaining both paths even when their addresses coincide.
def route (tied : Bool) (args : Addresses) : Nat → List (List Nat)
  | 0 => [retains (.direct tied) args]
  | n+1 => retains .generic args :: route tied args n

theorem route_length (tied : Bool) (args : Addresses) (n : Nat) :
    (route tied args n).length = n+1 := by
  induction n with
  | zero => rfl
  | succ n ih => simp [route,ih]

theorem first (tied : Bool) (args : Addresses) (n : Nat) :
    (route tied args n).head? = some (retains (view tied n) args) := by
  cases n <;> rfl

theorem retained_at_calls {tied : Bool} {args : Addresses} {p : Path} {n : Nat}
    (ok : Permitted tied p) : ∀ loans ∈ route tied args n, args p ∈ loans := by
  have m : p ∈ paths (.direct tied) := paths_iff.mpr ⟨tied,rfl,ok⟩
  induction n with
  | zero =>
    intro loans h
    obtain rfl := List.mem_singleton.mp h
    exact List.mem_map_of_mem m
  | succ n ih =>
    intro loans h
    rcases List.mem_cons.mp h with rfl | h
    · exact List.mem_map_of_mem (forwarded m)
    · exact ih loans h

structure Claim where
  donor : Path
  result : Nat
  origins : List (List Nat)
  deriving DecidableEq, Repr

def validate (tied : Bool) (p : Path) (depth : Nat) (args : Addresses)
    (es : List Event) (claim : Claim) : Bool :=
  match check tied p depth args es with
  | .returns a _ => decide (claim = ⟨p,a,route tied args depth⟩)
  | _ => false

theorem validation {tied : Bool} {p : Path} {depth : Nat} {args : Addresses}
    {es : List Event} {claim : Claim} :
    validate tied p depth args es claim = true ↔
      Permitted tied p ∧ safe (view tied depth) args es = true ∧
      claim = ⟨p,args p,route tied args depth⟩ := by
  rw [← decision]
  by_cases valid : body tied p = true
  · by_cases later : safe (view tied depth) args es = true <;>
      simp [validate,check,valid,later]
  · simp [validate,check,valid]

theorem validated {tied : Bool} {p : Path} {depth : Nat} {args : Addresses}
    {es : List Event} {claim : Claim} {σ : Store}
    (live : Available (view tied depth) args σ)
    (valid : validate tied p depth args es claim = true) :
    claim.donor = p ∧ claim.result = args p ∧ claim.origins.length = depth + 1 ∧
    (∀ loans ∈ claim.origins, claim.result ∈ loans) ∧ Reads args σ es claim.donor := by
  obtain ⟨ok,rest,rfl⟩ := validation.mp valid
  exact ⟨rfl,rfl,route_length tied args depth,retained_at_calls ok,
    (continuation live).mp rest tied (covers tied depth) p ok⟩

namespace Example

def addresses : Addresses
  | .item => 0
  | .held => 1
  | .entry => 2
  | .key => 3

def values : Store := fun i => some (i + 7)
def change (i : Nat) : Change := ⟨i,some 8⟩
def before (i : Nat) := [Event.update (change i),.read]
def after (i : Nat) := [Event.read,.update (change i)]

theorem keep_query : check true .item 1 addresses (before 0) = .busy := by decide
theorem old_handle :
    execute (addresses .item) values true (before 0) = none :=
  read_after_write values (change 0) [] [] rfl

-- Even a method returning the entry's own field does not let its
-- generic caller forget that a different impl could use the key.
theorem distinguish :
    check false .entry 0 addresses (before 0) = .returns 2 [2,1] ∧
    check false .entry 1 addresses (before 0) = .busy := by decide

theorem replace_key :
    check true .item 2 addresses (before 3) = .returns 0 [2,1,0] ∧
    execute 0 values true (before 3) = some ([7],perform values (change 3)) := by
  exact ⟨by decide,rfl⟩

theorem then_change :
    check true .item 1 addresses (after 0) = .returns 0 [2,1,0] ∧
    execute 0 values true (after 0) = some ([7],perform values (change 0)) := by
  exact ⟨by decide,rfl⟩

#guard check false .item 0 addresses [] = .badBody
#guard check true .key 0 addresses [] = .badBody
#guard check true .item 2 addresses (before 1) = .busy
#guard check true .item 2 addresses (before 2) = .busy

end Example
end QueryLoan
