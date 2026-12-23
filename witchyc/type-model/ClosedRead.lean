import NamedRead
import Instantiation

/- Read a type on a closed receiver. First form the spelling (including
   any alias premises), then select on the resulting nominal identity.
   The output declaration belongs to that full key. Instantiating its
   arguments must establish its own premises as well. -/
namespace ClosedRead
open Scope Formation

structure Catalogue where
  signature : Context
  headers : List Associated.Key
  visible : Associated.Key → Bool
  allowed : Associated.Key → Bool
  output : Associated.Key → Option Decl

structure Use where
  file : Nat
  subject : Decl
  operands : List Term
  item : Nat
  qualifier : Option (Nat × List Nat)
  arguments : List Term

def site (q : Use) (r : Nat) : NamedRead.Site :=
  ⟨q.file, r, q.item, q.qualifier⟩

def receiver (e : Catalogue) (g : Context) (fs : List Term) (q : Use) : Option Nat :=
  match form e.signature g fs q.subject q.operands with
  | some (.head r) => some r
  | _ => none

def applyOutput (e : Catalogue) (g : Context) (fs : List Term)
    (k : Associated.Key) (xs : List Term) : Option Term := do
  if !e.visible k || !e.allowed k then none else
    let d ← e.output k
    form e.signature g fs d xs

abbrev Evidence := Associated.Key × Term

def resolve (e : Catalogue) (g : Context) (fs : List Term) (q : Use) : Option Evidence := do
  let r ← receiver e g fs q
  let k ← NamedRead.select (site q r) e.headers
  let t ← applyOutput e g fs k q.arguments
  return (k,t)

variable {e : Catalogue} {g h : Context} {fs gs : List Term} {q : Use}
  {k j : Associated.Key} {t : Term}

structure Valid (e : Catalogue) (g : Context) (fs : List Term) (q : Use)
    (k : Associated.Key) (t : Term) : Prop where
  formed : form e.signature g fs q.subject q.operands = some (.head k.receiver)
  singleton : NamedRead.candidates (site q k.receiver) e.headers = [k]
  visible : e.visible k
  allowed : e.allowed k
  output : ∃ d, e.output k = some d ∧ form e.signature g fs d q.arguments = some t

theorem receiver_iff {r : Nat} : receiver e g fs q = some r ↔
    form e.signature g fs q.subject q.operands = some (.head r) := by
  unfold receiver
  cases form e.signature g fs q.subject q.operands with
  | none => simp
  | some x => cases x <;> simp

theorem apply_iff {xs : List Term} : applyOutput e g fs k xs = some t ↔
    e.visible k ∧ e.allowed k ∧ ∃ d, e.output k = some d ∧ form e.signature g fs d xs = some t := by
  cases v : e.visible k <;> cases a : e.allowed k <;>
    simp [applyOutput, v, a, Option.bind_eq_some_iff]

theorem exact_read : resolve e g fs q = some (k,t) ↔ Valid e g fs q k t := by
  unfold resolve
  constructor
  · intro ok
    obtain ⟨r, formed, rest⟩ := Option.bind_eq_some_iff.mp ok
    obtain ⟨chosen, picked, rest⟩ := Option.bind_eq_some_iff.mp rest
    obtain ⟨u, applied, result⟩ := Option.bind_eq_some_iff.mp rest
    change some (chosen,u) = some (k,t) at result
    cases Option.some.inj result
    have same : k.receiver = r := (NamedRead.selected picked).2.2.1
    obtain ⟨visible, allowed, output⟩ := apply_iff.mp applied
    subst r
    exact ⟨receiver_iff.mp formed, (NamedRead.select_iff ..).mp picked, visible, allowed, output⟩
  · intro ok
    exact Option.bind_eq_some_iff.mpr ⟨k.receiver, receiver_iff.mpr ok.formed,
      Option.bind_eq_some_iff.mpr ⟨k, (NamedRead.select_iff ..).mpr ok.singleton,
      Option.bind_eq_some_iff.mpr ⟨t, apply_iff.mpr ⟨ok.visible,ok.allowed,ok.output⟩,rfl⟩⟩⟩

theorem typed (ok : resolve e g fs q = some (k,t)) :
    Has e.signature g (.head k.receiver) .ty ∧ Has e.signature g t .ty := by
  have v := exact_read.mp ok
  obtain ⟨_, _, body⟩ := v.output
  exact ⟨result_typed v.formed, result_typed body⟩

theorem selected (ok : resolve e g fs q = some (k,t)) :
    k ∈ e.headers ∧ NamedRead.Matches (site q k.receiver) k :=
  NamedRead.selected ((NamedRead.select_iff ..).mpr (exact_read.mp ok).singleton)

theorem unique (ok : resolve e g fs q = some (k,t)) (mem : j ∈ e.headers)
    (fit : NamedRead.Matches (site q k.receiver) j) : j = k :=
  NamedRead.unique ((NamedRead.select_iff ..).mpr (exact_read.mp ok).singleton) mem fit

theorem order (q : Use) (g : Context) (fs : List Term) {other : List Associated.Key}
    (p : e.headers.Perm other) :
    resolve e g fs q = resolve { e with headers := other } g fs q := by
  unfold resolve
  cases a : receiver e g fs q with
  | none =>
    change receiver { e with headers := other } g fs q = none at a
    simp [a]
  | some r =>
    have b : receiver { e with headers := other } g fs q = some r := a
    simp [b, NamedRead.select_order (site q r) p]
    rfl

theorem blocked (failed : form e.signature g fs q.subject q.operands = none) :
    resolve e g fs q = none := by
  simp [resolve, receiver, failed]

theorem specialize (ok : resolve e g fs q = some (k,t)) {u : Nat → Term}
    (well : Instantiation.Valid e.signature g h u)
    (keep : ∀ p ∈ fs, subst u p ∈ gs) :
    resolve e h gs { q with operands := q.operands.map (subst u), arguments := q.arguments.map (subst u) } = some (k, subst u t) := by
  have v := exact_read.mp ok
  obtain ⟨d, defn, body⟩ := v.output
  exact exact_read.mpr ⟨Instantiation.form_subst v.formed well keep, v.singleton, v.visible,
    v.allowed, d, defn, Instantiation.form_subst body well keep⟩

-- Sharing a projection template leaves the receiver and family
-- arguments at each use. The trait inputs stay in the cache key.
structure Template where
  file : Nat
  traitId : Nat
  inputs : List Nat
  item : Nat
  deriving DecidableEq

def template (k : Associated.Key) : Template :=
  ⟨k.scope,k.traitId,k.inputs,k.item⟩

def instantiate (a : Template) (r : Nat) : Associated.Key :=
  ⟨a.file,r,a.traitId,a.inputs,a.item⟩

def expand (e : Catalogue) (g : Context) (fs : List Term) (q : Use)
    (a : Template) : Option Evidence := do
  let r ← receiver e g fs q
  let key := instantiate a r
  let value ← applyOutput e g fs key q.arguments
  return (key,value)

theorem preserves (ok : resolve e g fs q = some (k,t)) :
    expand e g fs q (template k) = some (k,t) := by
  have v := exact_read.mp ok
  have read : applyOutput e g fs k q.arguments = some t :=
    apply_iff.mpr ⟨v.visible,v.allowed,v.output⟩
  have input := receiver_iff.mpr v.formed
  simp [expand, input, instantiate, template, read]

theorem share {p : Use} {other : Term}
    (one : resolve e g fs q = some (k,t)) (two : resolve e g fs p = some (j,other))
    (same : template k = template j) :
    expand e g fs q (template k) = some (k,t) ∧
      expand e g fs p (template k) = some (j,other) :=
  ⟨preserves one, same.symm ▸ preserves two⟩

theorem no_bypass (a : Template) (failed : form e.signature g fs q.subject q.operands = none) :
    expand e g fs q a = none := by simp [expand,receiver,failed]

-- The template is a lowering of a previously selected application.
-- Without the original selection a qualified alias could silently
-- choose a head when the source shorthand was ambiguous.
theorem recovers {a : Template}
    (ok : expand e g fs q a = some (k,t))
    (chosen : NamedRead.select (site q k.receiver) e.headers = some k) :
    resolve e g fs q = some (k,t) := by
  unfold expand at ok
  obtain ⟨r, formed, rest⟩ := Option.bind_eq_some_iff.mp ok
  obtain ⟨u, applied, result⟩ := Option.bind_eq_some_iff.mp rest
  change some (instantiate a r,u) = some (k,t) at result
  obtain ⟨key, value⟩ := Prod.mk.inj (Option.some.inj result)
  subst k t
  obtain ⟨visible, allowed, output⟩ := apply_iff.mp applied
  exact exact_read.mpr ⟨receiver_iff.mp formed, (NamedRead.select_iff ..).mp chosen,
    visible, allowed, output⟩

theorem lowering_iff : resolve e g fs q = some (k,t) ↔
    NamedRead.select (site q k.receiver) e.headers = some k ∧
      expand e g fs q (template k) = some (k,t) :=
  ⟨fun ok => ⟨(NamedRead.select_iff ..).mpr (exact_read.mp ok).singleton, preserves ok⟩,
    fun ⟨chosen, lowered⟩ => recovers lowered chosen⟩

theorem inaccessible (denied : e.visible k = false ∨ e.allowed k = false) :
    resolve e g fs q ≠ some (k,t) := by
  intro ok
  have v := exact_read.mp ok
  rcases denied with hidden | forbidden
  · exact Bool.noConfusion (v.visible.symm.trans hidden)
  · exact Bool.noConfusion (v.allowed.symm.trans forbidden)

end ClosedRead
