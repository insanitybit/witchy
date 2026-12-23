import ViewKeys

/- The spelling of a view is checked in one module and for a specific
   permission. Reusing a request can change the number of visits, but
   it must preserve failures and every position in every built table. -/
namespace ViewDemand
open ViewKeys

structure Request where
  home : Nat
  unique : Bool
  args : Written

abbrev Scope := Nat → Context

def read (env : Scope) (r : Request) :=
  key (env r.home) r.args

def supply (env : Scope) (b : Bool) : List Request → Option (List View.Interface)
  | [] => some []
  | r::rs => do
    let i ← read env r
    let rest ← supply env b rs
    return if r.unique = b then i::rest else rest

theorem succeeds {env b rs} :
    (∃ keys, supply env b rs = some keys) ↔ ∀ r ∈ rs, ∃ i, read env r = some i := by
  induction rs with
  | nil => simp [supply]
  | cons r tail ih =>
    rw [List.forall_mem_cons, ← ih]
    cases h : read env r <;> cases t : supply env b tail <;> simp [supply,h,t]

theorem includes {env b rs keys} (found : supply env b rs = some keys) (i) :
    i ∈ keys ↔ ∃ r ∈ rs, r.unique = b ∧ read env r = some i := by
  induction rs generalizing keys with
  | nil =>
    simp [supply] at found
    subst keys
    simp
  | cons r tail ih =>
    cases h : read env r with
    | none => simp [supply,h] at found
    | some j =>
      cases t : supply env b tail with
      | none => simp [supply,h,t] at found
      | some items =>
        simp [supply,h,t] at found
        subst keys
        by_cases same : r.unique = b <;>
          simp [h,same,ih t]
        exact or_congr eq_comm Iff.rfl

def build (env : Scope) (rs : List Request) (b : Bool) (all : List View.Witness)
    (i : View.Interface) (limit : Nat) : Option (List View.Witness) := do
  let keys ← supply env b rs
  layout keys all i limit

theorem exact_table {env rs b all i limit group} :
    build env rs b all i limit = some group ↔
      (∀ r ∈ rs, ∃ j, read env r = some j) ∧
      (∃ r ∈ rs, r.unique = b ∧ read env r = some i) ∧
      0 < group.length ∧ group.length ≤ limit ∧ group = arms i all := by
  rw [← succeeds (b := b)]
  cases h : supply env b rs with
  | none => simp [build,h]
  | some ks => simp [build,h,complete,includes h]

theorem permissions {env rs all i limit a c}
    (shared : build env rs false all i limit = some a)
    (exclusive : build env rs true all i limit = some c) :
    a = c := by
  rw [(exact_table.mp shared).2.2.2.2,(exact_table.mp exclusive).2.2.2.2]

theorem reuse {xs ys : List Request} (same : ∀ r, r ∈ xs ↔ r ∈ ys)
    (env b all i limit) :
    build env xs b all i limit = build env ys b all i limit := by
  have eq (a) : build env xs b all i limit = some a ↔ build env ys b all i limit = some a := by
    simp only [exact_table,same]
  cases hx : build env xs b all i limit with
  | some a => exact ((eq a).mp hx).symm
  | none =>
    cases hy : build env ys b all i limit with
    | none => rfl
    | some a =>
      have impossible := (eq a).mpr hy
      rw [hx] at impossible
      contradiction

theorem accountable {env rs b all i limit group} {laws : Nat → ReceiverAlias.Laws}
    (honest : ∀ home, Honest (env home) (laws home))
    (built : build env rs b all i limit = some group) :
    (∀ r ∈ rs, ∃ j, Names (env r.home).table (laws r.home) r.args j) ∧
    (∃ r ∈ rs, r.unique = b ∧ Names (env r.home).table (laws r.home) r.args i) ∧
    group = arms i all := by
  obtain ⟨formed,⟨r,record,mode,head⟩,_,_,table⟩ := exact_table.mp built
  refine ⟨?_,⟨r,record,mode,sound head (honest _)⟩,table⟩
  intro x present
  obtain ⟨j,keyed⟩ := formed x present
  exact ⟨j,sound keyed (honest _)⟩

/- A hint can collide, be out of range or miss a repetition. Skipping
   an entry requires an exact comparison with an entry already kept. -/
deriving instance DecidableEq for ViewKeys.Written
deriving instance DecidableEq for Request

structure Cache where
  kept : List Request
  recent : Nat → Nat

def empty : Cache := ⟨[],fun _ => 0⟩

def record (hint : Request → Nat) (c : Cache) (r : Request) : Cache :=
  if c.kept[c.recent (hint r)]? = some r then c else
    ⟨c.kept ++ [r],fun k => if k = hint r then c.kept.length else c.recent k⟩

theorem kept_step {hint c r q} :
    q ∈ (record hint c r).kept ↔ q ∈ c.kept ∨ q = r := by
  unfold record
  split
  · rename_i h
    have present := List.mem_of_getElem? h
    exact ⟨Or.inl,fun x => x.elim id (fun e => e ▸ present)⟩
  · simp

theorem kept_all {hint c} {rs : List Request} {q} :
    q ∈ (rs.foldl (record hint) c).kept ↔ q ∈ c.kept ∨ q ∈ rs := by
  induction rs generalizing c with
  | nil => simp
  | cons r tail ih =>
    rw [List.foldl_cons,ih,kept_step,List.mem_cons,or_assoc]

theorem cache_correct (hint) (rs : List Request) (env b all i limit) :
    build env (rs.foldl (record hint) empty).kept b all i limit =
      build env rs b all i limit := by
  apply reuse
  intro r
  rw [kept_all]
  simp [empty]

namespace Example
open ViewKeys.Example

def env : Scope
  | 0 => context
  | _ => { context with known := [] }

def localUse : Request := ⟨0,false,source⟩

theorem one_table :
    build env [localUse,localUse] false [row] target 32 = some [row] ∧
    build env [localUse,localUse] true [row] target 32 = none := by
  constructor <;> rfl

theorem other_scope :
    build env [localUse,⟨1,false,source⟩] false [row] target 32 = none := by rfl

end Example
end ViewDemand
