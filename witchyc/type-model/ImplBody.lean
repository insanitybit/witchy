import HeaderSelection
import EffectGraph

/- A single-method trait on immutable, copyable values. Each trait
   input is also the type of one argument. The implementation may
   inspect its receiver and arguments and build a new result.
   Check its expression once under the header's private type slots.
   The effect and cleanup code cannot mutate this immutable store. -/
namespace ImplBody
open Equations HeaderSelection Permissions

inductive Data where
  | num (n : UInt64)
  | flag (b : Bool)
  | tag (x : Data)
  | duo (x y : Data)
  deriving DecidableEq, Repr

def Data.ty : Data → Value
  | .num _ => .head 0
  | .flag _ => .head 1
  | .tag d => .app (.head 2) d.ty
  | .duo a b => .app (.app (.head 3) a.ty) b.ty

inductive Expr where
  | this
  | arg (i : Nat)
  | left (p : Expr)
  | right (p : Expr)
  | tag (x : Expr)
  | duo (x y : Expr)
  deriving DecidableEq, Repr

def infer (h : Header) : Expr → Option Term
  | .this => some h.receiver
  | .arg i => h.inputs[i]?
  | .left p => match infer h p with
    | some (.app (.app (.head 3) x) _) => some x
    | _ => none
  | .right p => match infer h p with
    | some (.app (.app (.head 3) _) y) => some y
    | _ => none
  | .tag x => (infer h x).map (.app (.head 2))
  | .duo x y => do
    let a ← infer h x
    let b ← infer h y
    return .app (.app (.head 3) a) b

def run (r : Data) (args : List Data) : Expr → Option Data
  | .this => some r
  | .arg i => args[i]?
  | .left p => match run r args p with
    | some (.duo x _) => some x
    | _ => none
  | .right p => match run r args p with
    | some (.duo _ y) => some y
    | _ => none
  | .tag x => (run r args x).map .tag
  | .duo x y => do
    let a ← run r args x
    let b ← run r args y
    return .duo a b

theorem product {d : Data} {x y : Value}
    (eq : d.ty = .app (.app (.head 3) x) y) :
    ∃ a b, d = .duo a b ∧ a.ty = x ∧ b.ty = y := by
  cases d <;> simp_all [Data.ty]
  exact ⟨_, _, ⟨rfl, rfl⟩, eq⟩

/- No particular solution from the unifier is required. The same
   code meets its result for every valid instantiation of the header. -/
theorem expression {h : Header} {r : Data} {args : List Data}
    {e : Expr} {t : Term} {ρ : Assignment}
    (receiver : r.ty = eval ρ h.receiver)
    (inputs : args.map Data.ty = h.inputs.map (eval ρ))
    (body : infer h e = some t) :
    ∃ v, run r args e = some v ∧ v.ty = eval ρ t := by
  induction e generalizing t with
  | this =>
    have et : h.receiver = t := Option.some.inj body
    exact ⟨r,rfl,et ▸ receiver⟩
  | arg i =>
    have atIndex := congrArg (fun xs : List Value => xs[i]?) inputs
    change h.inputs[i]? = some t at body
    simp only [List.getElem?_map, body, Option.map_some] at atIndex
    cases found : args[i]? with
    | none => simp [found] at atIndex
    | some d => exact ⟨d,found,by simpa [found] using atIndex⟩
  | left p ih =>
    simp only [infer] at body
    split at body
    · next x y hit =>
        obtain ⟨v,a,b⟩ := ih hit
        obtain ⟨u,w,rfl,left,_⟩ := product b
        cases Option.some.inj body
        exact ⟨u,by simp [run,a],left⟩
    · contradiction
  | right p ih =>
    simp only [infer] at body
    split at body
    · next x y hit =>
        obtain ⟨v,a,b⟩ := ih hit
        obtain ⟨u,w,rfl,_,right⟩ := product b
        cases Option.some.inj body
        exact ⟨w,by simp [run,a],right⟩
    · contradiction
  | tag x ih =>
    cases checked : infer h x with
    | none => simp [infer,checked] at body
    | some t =>
      obtain ⟨d,a,b⟩ := ih checked
      simp [infer,checked] at body
      subst_vars
      exact ⟨.tag d,by simp [run,a],by simp [Data.ty,eval,b]⟩
  | duo x y i j =>
    cases a : infer h x with
    | none => simp [infer,a] at body
    | some tx =>
      cases b : infer h y with
      | none => simp [infer,a,b] at body
      | some ty =>
        obtain ⟨v,vx,vt⟩ := i a
        obtain ⟨w,wy,wt⟩ := j b
        simp [infer,a,b] at body
        subst_vars
        exact ⟨.duo v w,by simp [run,vx,wy],by simp [Data.ty,eval,vt,wt]⟩

structure Body where
  flow : EffectGraph.Body
  value : Expr

structure Library where
  headers : List Header
  bounds : Nat → Option Guarantees
  definitions : List Body
  grants : List String

def Library.graph (u : Library) : EffectGraph.Program := u.definitions.map Body.flow

/- The grant lists the external names permitted throughout this closed
   graph. An operation absent from the catalog has no specification. -/
def Library.catalog (u : Library) (c : EffectGraph.Catalog) : EffectGraph.Catalog :=
  fun name => if name ∈ u.grants then c name else none

def checks (u : Library) (h : Header) : Bool :=
  match u.bounds h.traitId, u.definitions[h.bodyId]? with
  | some g, some b => accepts g b.flow.bounds && decide (infer h b.value = some h.output)
  | _, _ => false

def Checked (u : Library) (h : Header) : Prop :=
  ∃ g b, u.bounds h.traitId = some g ∧ u.definitions[h.bodyId]? = some b ∧
    accepts g b.flow.bounds = true ∧ infer h b.value = some h.output

theorem checks_iff {u : Library} {h : Header} :
    checks u h = true ↔ Checked u h := by
  cases sig : u.bounds h.traitId <;> cases get : u.definitions[h.bodyId]? <;>
    simp [checks, Checked, sig, get]

def validate (u : Library) (c : EffectGraph.Catalog) : Bool :=
  u.headers.all (checks u) && EffectGraph.validate u.graph (u.catalog c)

theorem validate_iff {u : Library} {c : EffectGraph.Catalog} :
    validate u c = true ↔
      (∀ h ∈ u.headers, Checked u h) ∧ EffectGraph.validate u.graph (u.catalog c) = true := by
  simp only [validate, Bool.and_eq_true, List.all_eq_true, checks_iff]

def approve (fuel : Nat) (u : Library) (c : EffectGraph.Catalog)
    (k : Key) (g : Guarantees) : Option Result :=
  match u.bounds k.traitId with
  | none => none
  | some d =>
    if validate u c && accepts g d then select fuel u.headers k else none

theorem approval {fuel : Nat} {u : Library} {c : EffectGraph.Catalog}
    {k : Key} {g : Guarantees} {out : Result} :
    approve fuel u c k g = some out ↔
      validate u c = true ∧ select fuel u.headers k = some out ∧
        ∃ d, u.bounds k.traitId = some d ∧ accepts g d = true := by
  cases sig : u.bounds k.traitId with
  | none => simp [approve, sig]
  | some d =>
    simp only [approve, sig, Option.some.injEq, exists_eq_left']
    split <;> simp_all [and_comm]

def Actual (k : Key) (r : Data) (args : List Data) : Prop :=
  k.receiver = r.ty ∧ k.inputs = args.map Data.ty

/- The input values determine the actual key. Require precisely the
   body whose receiver and inputs match, even if another body returns
   the very same type. -/
theorem provision {fuel : Nat} {u : Library} {c : EffectGraph.Catalog}
    {k : Key} {g : Guarantees} {out : Result}
    {r : Data} {args : List Data}
    (ok : approve fuel u c k g = some out) (actual : Actual k r args) :
    Supplies u.headers k out ∧ (∀ alt, Supplies u.headers k alt → alt = out) ∧
      ∃ b, u.definitions[out.bodyId]? = some b ∧
        (∃ v, run r args b.value = some v ∧ v.ty = out.output) ∧
        accepts g b.flow.bounds = true := by
  obtain ⟨all, pick, d, sig, admits⟩ := approval.mp ok
  obtain ⟨supply, only⟩ := HeaderSelection.sound pick
  refine ⟨supply, only, ?_⟩
  obtain ⟨h, m, ρ, rfl, rfl⟩ := supply
  obtain ⟨_, b, bound, get, allowed, checked⟩ := (validate_iff.mp all).1 h m
  change u.bounds h.traitId = some d at sig
  rw [sig] at bound
  cases bound
  exact ⟨b, get, expression (ρ := ρ) actual.1.symm actual.2.symm checked,
    EffectGraph.trans admits allowed⟩

def Granted (u : Library) (s : EffectGraph.Stack) : Prop :=
  ∀ f ∈ s, ∀ name, .external name ∈ f.todo → name ∈ u.grants

theorem granted {u : Library} {c : EffectGraph.Catalog} {g : Guarantees}
    {s : EffectGraph.Stack}
    (ok : EffectGraph.Safe u.graph (u.catalog c) g s) : Granted u s := by
  intro f hf name hn
  have permit := (ok f hf).1 _ hn
  by_cases missing : name ∈ u.grants
  · exact missing
  simp [EffectGraph.allowed, Library.catalog, missing] at permit

def Fulfills (u : Library) (c : EffectGraph.Catalog) (g : Guarantees) (b : Body) : Prop :=
  (∀ host, EffectGraph.Implements host (u.catalog c) →
    EffectGraph.Available host (u.catalog c) →
    ∀ trace t, EffectGraph.Steps u.graph host [⟨b.flow.code,[]⟩] trace t →
      respects g trace ∧ Granted u t ∧
      (t = [] ∨ ∃ emitted next, EffectGraph.Step u.graph host t emitted next)) ∧
  (∀ host trace reg rel, EffectGraph.Audit u.graph host [⟨b.flow.code,[]⟩] trace [] reg rel →
    ∀ i, reg.count i = rel.count i)

theorem fulfillment {u : Library} {c : EffectGraph.Catalog} {g : Guarantees}
    {i : Nat} {b : Body} (all : validate u c = true)
    (get : u.definitions[i]? = some b)
    (accept : accepts g b.flow.bounds = true) : Fulfills u c g b := by
  have valid := (validate_iff.mp all).2
  have graph : u.graph[i]? = some b.flow := by simp [Library.graph, get]
  have t : EffectGraph.target u.graph g i = true :=
    EffectGraph.target_iff.mpr ⟨_, graph, accept⟩
  have start : EffectGraph.Safe u.graph (u.catalog c) g [⟨b.flow.code,[]⟩] :=
    EffectGraph.safe_cons.mpr ⟨EffectGraph.entry valid t graph, by simp [EffectGraph.Safe]⟩
  constructor
  · intro host impl available trace final steps
    obtain ⟨traceOK, safety⟩ := EffectGraph.prefixes valid impl start steps
    exact ⟨traceOK, granted safety, EffectGraph.progress available safety⟩
  · intro host trace reg rel audit
    exact EffectGraph.cleanup_entries audit

theorem sound {fuel : Nat} {u : Library} {c : EffectGraph.Catalog}
    {k : Key} {g : Guarantees} {out : Result}
    {r : Data} {args : List Data}
    (ok : approve fuel u c k g = some out) (actual : Actual k r args) :
    Supplies u.headers k out ∧ (∀ alt, Supplies u.headers k alt → alt = out) ∧
      ∃ b v, u.definitions[out.bodyId]? = some b ∧ run r args b.value = some v ∧
        v.ty = out.output ∧ Fulfills u c g b := by
  obtain ⟨supplies, unique, b, get, ⟨v, body, typed⟩, accepts⟩ := provision ok actual
  exact ⟨supplies, unique, b, v, get, body, typed, fulfillment (approval.mp ok).1 get accepts⟩

namespace Example

-- The chosen result has the second component under one fresh wrapper.
-- A closed computation registers a cleanup, then either leaves at the
-- checkpoint or pauses first. Both paths call the same named operation.
def h : Header := ⟨0,.app (.app (.head 3) (.slot 0)) (.slot 1),
  [.slot 0,.slot 1],.app (.head 2) (.slot 1),0⟩
def body : Body := ⟨EffectGraph.Example.worker, .tag (.right .this)⟩
def lib : Library := ⟨[h], fun n => if n == 0 then some EffectGraph.Example.waitingIO else none,
  [body,⟨EffectGraph.Example.cleanup,.this⟩], ["record"]⟩
def receiver : Data := .duo (.num 42) (.flag true)
def args : List Data := [.num 7,.flag false]
def key : Key := ⟨0,receiver.ty,args.map Data.ty⟩
def selected : Result := ⟨0,.app (.head 2) (.head 1)⟩

theorem approved : approve 96 lib EffectGraph.Example.catalog key
    EffectGraph.Example.waitingIO = some selected := by decide

theorem body_checked : Fulfills lib EffectGraph.Example.catalog
    EffectGraph.Example.waitingIO body := by
  exact fulfillment (i := 0) (approval.mp approved).1 rfl (by decide)

theorem record_spec : lib.catalog EffectGraph.Example.catalog = EffectGraph.Example.catalog := by
  funext n
  by_cases same : n = "record" <;> simp [Library.catalog, lib, EffectGraph.Example.catalog, same]

theorem host_checked :
    EffectGraph.Implements EffectGraph.Example.host (lib.catalog EffectGraph.Example.catalog) ∧
    EffectGraph.Available EffectGraph.Example.host (lib.catalog EffectGraph.Example.catalog) := by
  rw [record_spec]
  exact ⟨EffectGraph.Example.implements, EffectGraph.Example.available⟩

theorem output :
    run receiver args body.value = some (.tag (.flag true)) ∧
    (Data.tag (.flag true)).ty = selected.output := ⟨rfl,rfl⟩

theorem two_paths :
    EffectGraph.Audit lib.graph EffectGraph.Example.host [⟨body.flow.code,[]⟩] [.block] [] [1] [1] ∧
    EffectGraph.Audit lib.graph EffectGraph.Example.host [⟨body.flow.code,[]⟩] [.pause,.block] [] [1] [1] :=
  ⟨EffectGraph.Example.early_exit, EffectGraph.Example.ordinary⟩

-- Keeping the header fixed while returning the opposite field fails
-- generically. One concrete instance can conceal the type error.
def wrong := Expr.tag (.left .this)

theorem wrong_field :
    (Data.tag (.num 42)).ty ≠ selected.output ∧
    (Data.tag (.num 42)).ty = (Data.tag (.num 7)).ty ∧
    infer h wrong ≠ some h.output := by decide

#guard !(validate { lib with grants := [] } EffectGraph.Example.catalog)
#guard !(validate { lib with definitions := [body] } EffectGraph.Example.catalog)
#guard !(validate { lib with definitions := [{body with value := wrong},
  ⟨EffectGraph.Example.cleanup,.this⟩] } EffectGraph.Example.catalog)

end Example

end ImplBody
