import Scope

/- Elaboration of the lifetime occurrences in an associated equation.
   Each header name identifies one distinct lifetime present on the
   receiver or the trait inputs. Names bound by the equation come
   first. A method mentioning the family introduces no extra names. -/
namespace EquationScope
open Scope

-- 'static has no binder. All other names have source identities.
abbrev Region := Option Nat

structure Equation where
  arity : Nat
  locals : List Nat
  header : List Nat
  occurrences : List Region

def names (e : Equation) := e.locals ++ e.header

def allowed (ns : List Nat) : Region → Prop
  | none => True
  | some n => n ∈ ns

instance (ns : List Nat) (r : Region) : Decidable (allowed ns r) := by
  cases r <;> simp only [allowed] <;> infer_instance

def WellFormed (e : Equation) : Prop :=
  e.locals.length = e.arity ∧ (names e).Nodup ∧
  ∀ r ∈ e.occurrences, allowed (names e) r

instance (e : Equation) : Decidable (WellFormed e) := by
  unfold WellFormed
  infer_instance

-- Constructor zero denotes the permanent lifetime.
def signature : Context
  | 0 => some .life
  | _ => none

def context (ns : List Nat) : Context := fun i => ns[i]?.map fun _ => .life

def lower (ns : List Nat) : Region → Term
  | none => .head 0
  | some name => .var (ns.idxOf name)

def elaborate (e : Equation) : Option (List Term) :=
  if WellFormed e then some (e.occurrences.map (lower (names e))) else none

-- The relation describes each source occurrence by its position,
-- independently of the search which computes the position.
inductive Corresponds (ns : List Nat) : Region → Term → Prop where
  | permanent : Corresponds ns none (.head 0)
  | bound {i n} (atSlot : ns[i]? = some n) : Corresponds ns (some n) (.var i)

variable {e : Equation} {ns : List Nat} {r : Region} {t : Term} {terms : List Term}

theorem slot {n : Nat} (mem : n ∈ ns) : ns[ns.idxOf n]? = some n := by
  have lt := List.idxOf_lt_length_iff.mpr mem
  exact List.getElem?_eq_some_iff.mpr ⟨lt,List.getElem_idxOf lt⟩

theorem lower_sound (ok : allowed ns r) : Corresponds ns r (lower ns r) := by
  cases r with
  | none => exact .permanent
  | some _ => exact .bound (slot ok)

theorem in_scope (ok : Corresponds ns r t) : allowed ns r := by
  cases ok with
  | permanent => trivial
  | bound atSlot => exact List.mem_of_getElem? atSlot

theorem typed (ok : Corresponds ns r t) : Has signature (context ns) t .life := by
  cases ok with
  | permanent => exact .head rfl
  | bound atSlot => exact .var (by simp [context,atSlot])

theorem position_unique {i j n : Nat} (once : ns.Nodup)
    (left : ns[i]? = some n) (right : ns[j]? = some n) : i = j := by
  induction ns generalizing i j with
  | nil => simp at left
  | cons x xs ih =>
    obtain ⟨fresh,tail⟩ := List.nodup_cons.mp once
    cases i <;> cases j
    · rfl
    · simp at left
      subst x
      exact (fresh (List.mem_of_getElem? right)).elim
    · simp at right
      subst x
      exact (fresh (List.mem_of_getElem? left)).elim
    · exact congrArg Nat.succ (ih tail left right)

theorem lower_complete (once : ns.Nodup) (ok : Corresponds ns r t) :
    lower ns r = t := by
  cases ok with
  | permanent => rfl
  | bound atSlot =>
    exact congrArg Term.var (position_unique once (slot (List.mem_of_getElem? atSlot)) atSlot)

inductive Sequence (ns : List Nat) : List Region → List Term → Prop where
  | nil : Sequence ns [] []
  | cons {a t rs ts} : Corresponds ns a t → Sequence ns rs ts → Sequence ns (a::rs) (t::ts)

def Derivation (e : Equation) (ts : List Term) : Prop :=
  e.locals.length = e.arity ∧ (names e).Nodup ∧
    Sequence (names e) e.occurrences ts

theorem elaborated (ok : elaborate e = some terms) : WellFormed e ∧
    terms = e.occurrences.map (lower (names e)) := by
  unfold elaborate at ok
  split at ok
  · exact ⟨by assumption, (Option.some.inj ok).symm⟩
  · contradiction

theorem lowers {rs : List Region} (ok : ∀ a ∈ rs, allowed ns a) :
    Sequence ns rs (rs.map (lower ns)) := by
  induction rs with
  | nil => exact .nil
  | cons a more ih =>
    exact .cons (lower_sound (ok a (by simp))) (ih (by
      intro b mem
      exact ok b (List.mem_cons_of_mem _ mem)))

theorem reconstruct {rs : List Region} (once : ns.Nodup)
    (ok : Sequence ns rs terms) :
    (∀ r ∈ rs, allowed ns r) ∧ rs.map (lower ns) = terms := by
  induction ok with
  | nil => simp
  | cons entry rest ih =>
    obtain ⟨legal, same⟩ := ih
    exact ⟨by
      intro r mem
      rcases List.mem_cons.mp mem with eq | tail
      · subst r
        exact in_scope entry
      · exact legal r tail,
      by simp only [List.map_cons,lower_complete once entry,same]⟩

theorem elaborate_iff : elaborate e = some terms ↔ Derivation e terms := by
  constructor
  · intro ok
    obtain ⟨⟨arity,once,bound⟩,rfl⟩ := elaborated ok
    exact ⟨arity,once,lowers bound⟩
  · rintro ⟨arity,once,ok⟩
    obtain ⟨bound,same⟩ := reconstruct once ok
    have wf : WellFormed e := ⟨arity,once,bound⟩
    simp [elaborate,wf,same]

theorem no_invention (ok : elaborate e = some terms) {n : Nat}
    (occurs : some n ∈ e.occurrences) : n ∈ e.locals ∨ n ∈ e.header :=
  List.mem_append.mp ((elaborated ok).1.2.2 _ occurs)

theorem no_capture (ok : elaborate e = some terms) {n : Nat}
    (inside : n ∈ e.locals) : n ∉ e.header :=
  fun outside => (List.nodup_append.mp (elaborated ok).1.2.1).2.2 n inside n outside rfl

theorem exact_arity (ok : elaborate e = some terms) : e.locals.length = e.arity :=
  (elaborated ok).1.1

theorem arity_refusal (bad : e.locals.length ≠ e.arity) : elaborate e = none := by
  simp [elaborate,show ¬ WellFormed e from fun good => bad good.1]

def value (v : Nat → Term) : Region → Term
  | none => .head 0
  | some n => v n

def actual (ns : List Nat) (v : Nat → Term) : Nat → Term :=
  fun i => value v ns[i]?

theorem at_occurrence (v : Nat → Term) (ok : Corresponds ns r t) :
    subst (actual ns v) t = value v r := by
  cases ok with
  | permanent => rfl
  | bound atSlot => simp [subst,actual,atSlot]

theorem apply_in_order (ok : elaborate e = some terms) (v : Nat → Term) :
    terms.map (subst (actual (names e) v)) = e.occurrences.map (value v) := by
  obtain ⟨wf,rfl⟩ := elaborated ok
  rw [List.map_map]
  exact List.map_inj_left.mpr fun a mem => at_occurrence v (lower_sound (wf.2.2 a mem))

theorem application_typed {g : Context} (ok : elaborate e = some terms) (mem : t ∈ terms)
    {v : Nat → Term} (fit : ∀ n ∈ names e, Has signature g (v n) .life) :
    Has signature g (subst (actual (names e) v) t) .life := by
  obtain ⟨wf,rfl⟩ := elaborated ok
  obtain ⟨a,hit,rfl⟩ := List.mem_map.mp mem
  apply substitution (typed (lower_sound (wf.2.2 a hit)))
  intro i k given
  cases h : (names e)[i]? with
  | none => simp [context,h] at given
  | some n =>
    simp [context,h] at given
    subst k
    simpa [actual,h,value] using fit n (List.mem_of_getElem? h)

end EquationScope
