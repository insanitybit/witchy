-- The available keys come from complete impl headers in one scope.
-- Only the declared input defaults have been filled at this point.
import Associated

namespace NamedRead
open Associated

structure Site where
  scope : Nat
  receiver : Nat
  item : Nat
  qualifier : Option (Nat × List Nat)

def Matches (s : Site) (k : Key) : Prop :=
  k.scope = s.scope ∧ k.receiver = s.receiver ∧ k.item = s.item ∧
    (s.qualifier = none ∨ s.qualifier = some (k.traitId, k.inputs))

instance (s : Site) (k : Key) : Decidable (Matches s k) := by
  unfold Matches
  infer_instance

def candidates (s : Site) (keys : List Key) :=
  keys.filter fun k => decide (Matches s k)

def select (s : Site) (keys : List Key) : Option Key :=
  match candidates s keys with
  | [k] => some k
  | _ => none

theorem select_iff (s : Site) (keys : List Key) (k : Key) :
    select s keys = some k ↔ candidates s keys = [k] := by
  unfold select
  cases candidates s keys with
  | nil => simp
  | cons first rest => cases rest <;> simp

theorem selected {s : Site} {keys : List Key} {k : Key} (h : select s keys = some k) :
    k ∈ keys ∧ Matches s k := by
  have mem : k ∈ candidates s keys := by simp [(select_iff ..).mp h]
  simpa [candidates] using mem

theorem unique {s : Site} {keys : List Key} {k other : Key}
    (h : select s keys = some k) (mem : other ∈ keys) (fit : Matches s other) : other = k := by
  have found : other ∈ candidates s keys := by simp [candidates, mem, fit]
  rw [(select_iff ..).mp h] at found
  exact List.mem_singleton.mp found

theorem qualified {s : Site} {keys : List Key} {k : Key} {id : Nat} {args : List Nat}
    (h : select s keys = some k) (given : s.qualifier = some (id, args)) :
    k.traitId = id ∧ k.inputs = args := by
  have chosen := (selected h).2.2.2.2
  simp [given] at chosen
  exact ⟨chosen.1.symm, chosen.2.symm⟩

theorem select_order (s : Site) {keys other : List Key} (order : keys.Perm other) :
    select s keys = select s other := by
  have perm : (candidates s keys).Perm (candidates s other) := order.filter _
  have same (k : Key) : select s keys = some k ↔ select s other = some k := by
    rw [select_iff, select_iff]
    exact ⟨fun eq => List.perm_singleton.mp (eq ▸ perm.symm),
           fun eq => List.perm_singleton.mp (eq ▸ perm)⟩
  cases left : select s keys with
  | none =>
    cases right : select s other with
    | none => rfl
    | some k => exact left.symm.trans ((same k).mpr right)
  | some k => exact ((same k).mp left).symm

-- Keep formation, visibility and kind checking after the unique
-- syntactic choice. In particular none can break a tie.
structure Table where
  keys : List Key
  visible : Key → Bool
  admitted : Key → Bool
  env : Env

def resolve (t : Table) (s : Site) : Option (Key × Value) :=
  match select s t.keys with
  | none => none
  | some k =>
    if t.visible k && t.admitted k then
      match t.env.selection k with
      | .pending => none
      | .selected _ => (project t.env k).map (fun v => (k, v))
    else none

theorem resolve_iff (t : Table) (s : Site) (k : Key) (v : Value) :
    resolve t s = some (k, v) ↔
      select s t.keys = some k ∧ t.visible k = true ∧ t.admitted k = true ∧
      (∃ a, t.env.selection k = .selected a) ∧ project t.env k = some v := by
  unfold resolve
  cases h : select s t.keys with
  | none => simp
  | some x =>
    by_cases same : x = k
    · subst x
      cases hx : t.env.selection k <;> simp <;> split <;> simp_all [and_assoc]
    · cases hx : t.env.selection x <;> simp [same] <;> split <;> simp_all

theorem ambiguous (t : Table) (s : Site) {a b : Key}
    (ha : a ∈ t.keys) (hb : b ∈ t.keys)
    (ma : Matches s a) (mb : Matches s b) (distinct : a ≠ b) :
    resolve t s = none := by
  cases h : resolve t s with
  | none => rfl
  | some pair =>
    obtain ⟨k,v⟩ := pair
    have choice := ((resolve_iff ..).mp h).1
    exact False.elim (distinct ((unique choice ha ma).trans (unique choice hb mb).symm))

theorem resolved_value {t : Table} {s : Site} {k : Key} {v : Value}
    (h : resolve t s = some (k, v)) :
    Matches s k ∧ t.visible k = true ∧ t.admitted k = true ∧
    kind v = (t.env.decl k).expected ∧ agree (t.env.evidence k) v := by
  obtain ⟨hit, visible, admitted, _, body⟩ := (resolve_iff ..).mp h
  exact ⟨(selected hit).2, visible, admitted, ((read_iff ..).mp body).2⟩

theorem resolved_override {t : Table} {s : Site} {k : Key} {v actual : Value}
    (h : resolve t s = some (k, v)) (eq : t.env.selection k = .selected (some actual)) :
    actual = v := by
  have readout := ((resolve_iff ..).mp h).2.2.2.2
  unfold project at readout
  rw [eq] at readout
  exact Associated.override _ _ _ _ readout

theorem same_slot {t : Table} {s a : Site} {k : Key} {v w : Value}
    (body : resolve t s = some (k, v)) (clause : resolve t a = some (k, w)) : v = w := by
  have left := ((resolve_iff ..).mp body).2.2.2.2
  have right := ((resolve_iff ..).mp clause).2.2.2.2
  exact Option.some.inj (left.symm.trans right)

theorem inactive (t : Table) (s : Site) {k : Key} (one : select s t.keys = some k)
    (blocked : t.visible k = false ∨ t.admitted k = false ∨ t.env.selection k = .pending) :
    resolve t s = none := by
  rcases blocked with h | h | h <;> simp [resolve, one, h]

theorem same_order (t : Table) (s : Site) {ks : List Key} (order : t.keys.Perm ks) :
    resolve t s = resolve { t with keys := ks } s := by
  simp only [resolve, select_order s order]

theorem honest_claim {t : Table} {s : Site} {k : Key} {v : Value}
    (h : resolve t s = some (k, v)) (claim : Value)
    (pending : read (t.env.decl k) .pending (t.env.evidence k) = some claim) : claim = v := by
  exact Associated.stable _ _ _ _ _ pending ((resolve_iff ..).mp h).2.2.2.2

end NamedRead
