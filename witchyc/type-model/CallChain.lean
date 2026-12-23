import OrderedHeaders
import ImplBody

/- A sequence of method calls on immutable data. The result of a call
   becomes the receiver of the next one. The client supplies the trait
   and the argument values, never the implementation or output type.
   The library fixes one method signature per trait as in ImplBody. -/
namespace CallChain
open Equations HeaderSelection ImplBody Permissions

structure Site where
  traitId : Nat
  args : List Data
  deriving DecidableEq, Repr

def Site.key (q : Site) (r : Value) : Key := ⟨q.traitId,r,q.args.map Data.ty⟩

def Admissible (u : Library) (c : EffectGraph.Catalog) : Prop :=
  Valid u.headers ∧ validate u c = true

def Enabled (u : Library) (g : Guarantees) (k : Key) (z : Result) : Prop :=
  Supplies u.headers k z ∧ ∃ d, u.bounds k.traitId = some d ∧ accepts g d = true

inductive Typed (u : Library) (g : Guarantees) :
    Value → List Site → List Result → Value → Prop where
  | done : Typed u g r [] [] r
  | call (pick : Enabled u g (q.key r) z)
      (next : Typed u g z.output qs zs out) :
      Typed u g r (q :: qs) (z :: zs) out

/- Check the declaration table and bodies once. Selection on each
   concrete receiver retains the matching declaration's body id. -/
def choose (idx : OrderedHeaders.Input) (fuel : Nat) (u : Library)
    (g : Guarantees) (k : Key) : Option Result :=
  match u.bounds k.traitId with
  | none => none
  | some d =>
    if accepts g d then lookup fuel k (OrderedHeaders.candidates idx k u.headers)
    else none

def follow (idx : OrderedHeaders.Input) (fuel : Nat) (u : Library)
    (g : Guarantees) : Value → List Site → Option (List Result × Value)
  | r, [] => some ([],r)
  | r, q :: qs => do
    let z ← choose idx fuel u g (q.key r)
    let (zs,out) ← follow idx fuel u g z.output qs
    return (z :: zs,out)

def check (idx : OrderedHeaders.Input) (fuel : Nat) (u : Library)
    (c : EffectGraph.Catalog) (g : Guarantees) (r : Value) (qs : List Site) :=
  if validate u c && OrderedHeaders.clear idx fuel u.headers then
    follow idx fuel u g r qs
  else none

variable {idx : OrderedHeaders.Input} {fuel : Nat} {u : Library} {c : EffectGraph.Catalog}
    {g : Guarantees} {k : Key} {z : Result} {r out : Value} {qs : List Site} {zs : List Result}

theorem choice :
    choose idx fuel u g k = some z ↔
      lookup fuel k u.headers = some z ∧
      ∃ d, u.bounds k.traitId = some d ∧ accepts g d = true := by
  cases h : u.bounds k.traitId with
  | none => simp [choose,h]
  | some d =>
    simp only [choose,h,OrderedHeaders.lookup_same,Option.some.injEq,exists_eq_left']
    split <;> simp_all

theorem sound_follow (ok : follow idx fuel u g r qs = some (zs,out)) :
    Typed u g r qs zs out := by
  induction qs generalizing r zs with
  | nil =>
    simp [follow] at ok
    obtain ⟨rfl,rfl⟩ := ok
    exact .done
  | cons q qs ih =>
    cases pick : choose idx fuel u g (q.key r) with
    | none => simp [follow,pick] at ok
    | some z =>
      cases next : follow idx fuel u g z.output qs with
      | none => simp [follow,pick,next] at ok
      | some pair =>
        obtain ⟨rest,t⟩ := pair
        simp [follow,pick,next] at ok
        obtain ⟨rfl,rfl⟩ := ok
        obtain ⟨found,accepted⟩ := choice.mp pick
        exact .call ⟨lookup_sound found,accepted⟩ (ih next)

theorem sound (ok : check idx fuel u c g r qs = some (zs,out)) :
    Admissible u c ∧ Typed u g r qs zs out := by
  unfold check at ok
  split at ok
  · next h =>
    obtain ⟨bodies,clear⟩ := Bool.and_eq_true_iff.mp h
    exact ⟨⟨OrderedHeaders.clear_valid clear,bodies⟩,sound_follow ok⟩
  · contradiction

theorem eventually (valid : Valid u.headers) (typed : Typed u g r qs zs out) :
    ∃ m, ∀ n, m ≤ n → ∀ index, follow index n u g r qs = some (zs,out) := by
  induction typed with
  | done => exact ⟨0,fun _ _ _ => rfl⟩
  | @call z qs zs out r q pick _ ih =>
    obtain ⟨i,selected⟩ := HeaderSelection.complete valid pick.1
    obtain ⟨j,tail⟩ := ih
    refine ⟨max i j,fun n hi index => ?_⟩
    have found := selected n (by omega)
    unfold select at found
    split at found
    · have chosen : choose index n u g (q.key r) = some z := choice.mpr ⟨found,pick.2⟩
      simp [follow,chosen,tail n (by omega) index]
    · contradiction

theorem complete (ok : Admissible u c) (typed : Typed u g r qs zs out) :
    ∃ m, ∀ n, m ≤ n → ∀ index, check index n u c g r qs = some (zs,out) := by
  obtain ⟨i,coh⟩ := eventually_coherent ok.1
  obtain ⟨j,all⟩ := eventually ok.1 typed
  refine ⟨max i j,fun n hi index => ?_⟩
  have clear := OrderedHeaders.clear_of_coherent index (coh n (by omega))
  simp [check,ok.2,clear,all n (by omega) index]

theorem unique {zs' : List Result} {out' : Value} (ok : Admissible u c)
    (a : Typed u g r qs zs out) (b : Typed u g r qs zs' out') :
    zs = zs' ∧ out = out' := by
  obtain ⟨i,left⟩ := complete ok a
  obtain ⟨j,right⟩ := complete ok b
  have eq := (left (max i j) (by omega) OrderedHeaders.unindexed).symm.trans
    (right (max i j) (by omega) OrderedHeaders.unindexed)
  simpa using eq

theorem approved (ok : Admissible u c) (pick : Enabled u g k z) :
    ∃ n, approve n u c k g = some z := by
  obtain ⟨n,selected⟩ := HeaderSelection.complete ok.1 pick.1
  exact ⟨n,approval.mpr ⟨ok.2,selected n (Nat.le_refl n),pick.2⟩⟩


/- An active call runs the selected flow to completion before returning
   the value to the caller. The immutable receiver and arguments survive
   a pause. A checkpoint may shorten the flow and run its cleanups.
   All of these exits deliver the same pure value in this fragment. -/
inductive State where
  | ready (receiver : Data) (sites : List Site) (targets : List Result)
  | active (receiver : Data) (site : Site) (target : Result)
      (rest : List Site) (targets : List Result) (frames : EffectGraph.Stack)

def State.frames : State → EffectGraph.Stack
  | .ready .. => []
  | .active _ _ _ _ _ s => s

def Safe (u : Library) (c : EffectGraph.Catalog) (g : Guarantees) (out : Value) :
    State → Prop
  | .ready v sites targets => Typed u g v.ty sites targets out
  | .active v q target sites targets s =>
    Enabled u g (q.key v.ty) target ∧ Typed u g target.output sites targets out ∧
    EffectGraph.Safe u.graph (u.catalog c) g s

inductive Step (u : Library) (host : EffectGraph.Host) : State → List Event → State → Prop where
  | enter {v q} {z : Result} {qs zs} {b : Body} (found : u.definitions[z.bodyId]? = some b) :
      Step u host (.ready v (q::qs) (z::zs)) [] (.active v q z qs zs [⟨b.flow.code,[]⟩])
  | inner {v q z qs zs s t trace} (one : EffectGraph.Step u.graph host s trace t) :
      Step u host (.active v q z qs zs s) trace (.active v q z qs zs t)
  | deliver {v} {q : Site} {z : Result} {qs zs} {b : Body} {w} (found : u.definitions[z.bodyId]? = some b)
      (value : run v q.args b.value = some w) :
      Step u host (.active v q z qs zs []) [] (.ready w qs zs)

variable {host : EffectGraph.Host} {s t : State} {trace : List Event}

theorem callee {v : Data} {q : Site} (ok : Admissible u c)
    (pick : Enabled u g (q.key v.ty) z) :
    ∃ b w, u.definitions[z.bodyId]? = some b ∧ run v q.args b.value = some w ∧
      w.ty = z.output ∧ EffectGraph.Safe u.graph (u.catalog c) g [⟨b.flow.code,[]⟩] ∧
      Fulfills u c g b := by
  obtain ⟨_,approval⟩ := approved ok pick
  obtain ⟨_,_,b,get,⟨w,eval,ty⟩,promise⟩ :=
    provision approval (r := v) (args := q.args) ⟨rfl,rfl⟩
  have graph : u.graph[z.bodyId]? = some b.flow := by simp [Library.graph,get]
  have target := EffectGraph.target_iff.mpr ⟨_,graph,promise⟩
  have head := EffectGraph.entry (validate_iff.mp ok.2).2 target graph
  exact ⟨b,w,get,eval,ty,EffectGraph.safe_cons.mpr ⟨head,by simp [EffectGraph.Safe]⟩,
    fulfillment ok.2 get promise⟩

theorem preservation (ok : Admissible u c) (impl : EffectGraph.Implements host (u.catalog c))
    (start : Safe u c g out s) (one : Step u host s trace t) :
    respects g trace ∧ Safe u c g out t := by
  cases one with
  | enter found =>
    simp only [Safe] at start
    cases start with
    | call pick tail =>
      obtain ⟨_,_,get,_,_,entry,_⟩ := callee ok pick
      rw [found] at get
      cases get
      exact ⟨by simp [respects],pick,tail,entry⟩
  | inner step =>
    obtain ⟨pick,tail,safe⟩ := start
    obtain ⟨events,finish⟩ := EffectGraph.step_sound (validate_iff.mp ok.2).2 impl safe step
    exact ⟨events,pick,tail,finish⟩
  | deliver found value =>
    obtain ⟨pick,tail,_⟩ := start
    obtain ⟨_,_,get,eval,ty,_⟩ := callee ok pick
    rw [found] at get
    cases get
    rw [value] at eval
    cases eval
    exact ⟨by simp [respects],by simpa only [Safe,ty] using tail⟩

theorem progress (ok : Admissible u c) (available : EffectGraph.Available host (u.catalog c))
    (start : Safe u c g out s) :
    (∃ w, s = .ready w [] [] ∧ w.ty = out) ∨ ∃ events next, Step u host s events next := by
  cases s with
  | ready v sites targets =>
    simp only [Safe] at start
    cases start with
    | done => exact .inl ⟨v,rfl,rfl⟩
    | call pick _ =>
      obtain ⟨_,_,get,_⟩ := callee ok pick
      exact .inr ⟨_,_,.enter get⟩
  | active v q z rest targets stack =>
    obtain ⟨pick,_,safe⟩ := start
    right
    rcases EffectGraph.progress available safe with empty | ⟨events,t,step⟩
    · subst stack
      obtain ⟨_,_,get,eval,_⟩ := callee ok pick
      exact ⟨_,_,.deliver get eval⟩
    · exact ⟨_,_,.inner step⟩

theorem authority (safe : Safe u c g out s) : Granted u s.frames := by
  cases s with
  | ready => simp [State.frames,Granted]
  | active => exact granted safe.2.2

theorem balance (one : Step u host s trace t) (i : Nat) :
    EffectGraph.waiting i s.frames + (EffectGraph.registered s.frames).count i =
    EffectGraph.waiting i t.frames + (EffectGraph.released s.frames).count i := by
  cases one with
  | inner step => exact EffectGraph.balance step i
  | enter => simp [State.frames,EffectGraph.waiting,EffectGraph.registered,EffectGraph.released]
  | deliver => rfl

/- Pending body ids are listed in exit order, innermost first.
   A release can remove only the head. In particular a caller's
   pending entry cannot overtake the current callee's entries. -/
def pending : EffectGraph.Stack → List Nat
  | [] => []
  | f :: rest => f.pending ++ pending rest

theorem order (one : Step u host s trace t) :
    EffectGraph.registered s.frames ++ pending s.frames =
      EffectGraph.released s.frames ++ pending t.frames := by
  cases one with
  | enter => rfl
  | deliver => rfl
  | inner step =>
    cases step <;>
      simp [State.frames,EffectGraph.registered,EffectGraph.released,pending]

/- The functional result deliberately omits effects. It can predict
   the returned value but never licenses skipping an operation. -/
def result (u : Library) : Data → List Site → List Result → Option Data
  | v, [], [] => some v
  | v, q :: qs, z :: zs => do
    let b ← u.definitions[z.bodyId]?
    let w ← run v q.args b.value
    result u w qs zs
  | _, _, _ => none

def expected (u : Library) : State → Option Data
  | .ready v sites targets => result u v sites targets
  | .active v q z qs zs _ => result u v (q :: qs) (z :: zs)

theorem total (ok : Admissible u c) (typed : Typed u g r qs zs out) :
    ∀ v : Data, v.ty = r → ∃ w, result u v qs zs = some w ∧ w.ty = out := by
  induction typed with
  | done => exact fun v h => ⟨v,rfl,h⟩
  | call pick _ ih =>
    intro v h
    subst_vars
    obtain ⟨_,w,get,eval,ty,_⟩ := callee ok pick
    obtain ⟨x,tail,output⟩ := ih w ty
    exact ⟨x,by simp [result,get,eval,tail],output⟩

theorem unchanged (one : Step u host s trace t) : expected u s = expected u t := by
  cases one with
  | enter | inner => rfl
  | deliver found value => simp [expected,result,found,value]

inductive Audit (u : Library) (host : EffectGraph.Host) :
    State → List Event → State → List Nat → List Nat → Prop where
  | nil {s : State} : Audit u host s [] s [] []
  | cons {s t : State} : Step u host s before m → Audit u host m after t reg rel →
      Audit u host s (before ++ after) t (EffectGraph.registered s.frames ++ reg)
        (EffectGraph.released s.frames ++ rel)

variable {reg rel : List Nat} {v : Data}

theorem conserved (audit : Audit u host s trace t reg rel) :
    ∀ i, EffectGraph.waiting i s.frames + reg.count i =
      EffectGraph.waiting i t.frames + rel.count i := by
  intro i
  induction audit with
  | nil => rfl
  | cons one _ ih =>
    have step := balance one i
    simp only [List.count_append]
    omega

theorem prefixes (ok : Admissible u c) (impl : EffectGraph.Implements host (u.catalog c))
    (start : Safe u c g out s) (audit : Audit u host s trace t reg rel) :
    respects g trace ∧ Safe u c g out t ∧ expected u s = expected u t := by
  induction audit with
  | nil => exact ⟨by simp [respects],start,rfl⟩
  | cons one _ ih =>
    obtain ⟨before,mid⟩ := preservation ok impl start one
    obtain ⟨after,finish,value⟩ := ih mid
    refine ⟨?_,finish,(unchanged one).trans value⟩
    intro e mem
    exact (List.mem_append.mp mem).elim (before e) (after e)

/- Each finite prefix respects the interface, retains its authority
   restrictions and either can continue or has a result of the promised
   type. Every registration is either pending or matched by an entry
   into its cleanup body. This does not assert that every run ends. -/
theorem execution
    (checked : check idx fuel u c g v.ty qs = some (zs,out))
    (impl : EffectGraph.Implements host (u.catalog c))
    (available : EffectGraph.Available host (u.catalog c))
    (audit : Audit u host (.ready v qs zs) trace t reg rel) :
    respects g trace ∧ Granted u t.frames ∧
    (∀ i, reg.count i = EffectGraph.waiting i t.frames + rel.count i) ∧
    ((∃ w, t = .ready w [] [] ∧ w.ty = out ∧ result u v qs zs = some w) ∨
      ∃ events next, Step u host t events next) := by
  obtain ⟨valid,typed⟩ := sound checked
  obtain ⟨events,finish,value⟩ :=
    prefixes (s := .ready v qs zs) (out := out) (g := g) valid impl typed audit
  refine ⟨events,authority finish,?_,?_⟩
  · simpa only [State.frames,EffectGraph.waiting,Nat.zero_add] using conserved audit
  · rcases progress valid available finish with ⟨w,rfl,ty⟩ | step
    · exact .inl ⟨w,rfl,ty,value⟩
    · exact .inr step

theorem completed {w : Data}
    (checked : check idx fuel u c g v.ty qs = some (zs,out))
    (impl : EffectGraph.Implements host (u.catalog c))
    (audit : Audit u host (.ready v qs zs) trace (.ready w [] []) reg rel) :
    respects g trace ∧ w.ty = out ∧ result u v qs zs = some w ∧
      ∀ i, reg.count i = rel.count i := by
  obtain ⟨valid,typed⟩ := sound checked
  obtain ⟨events,finish,value⟩ :=
    prefixes (s := .ready v qs zs) (out := out) (g := g) valid impl typed audit
  simp only [Safe] at finish
  cases finish
  exact ⟨events,rfl,value,by simpa [State.frames,EffectGraph.waiting] using conserved audit⟩

/- A complete body trace can be followed by the continuation on its
   result. No dispatch decision or accumulator is supplied by the host. -/
theorem lift {q : Site} {f h : EffectGraph.Stack} {after : List Event}
    {reg' rel' : List Nat}
    (flow : EffectGraph.Audit u.graph host f trace h reg rel)
    (tail : Audit u host (.active v q z qs zs h) after t reg' rel') :
    Audit u host (.active v q z qs zs f) (trace ++ after) t (reg ++ reg') (rel ++ rel') := by
  induction flow with
  | nil => exact tail
  | cons step _ ih =>
    simp only [List.append_assoc]
    exact .cons (.inner step) (ih tail)

theorem invoke {q : Site} {b : Body} {after : List Event} {w : Data}
    {reg' rel' : List Nat} (found : u.definitions[z.bodyId]? = some b)
    (eval : run v q.args b.value = some w)
    (flow : EffectGraph.Audit u.graph host [⟨b.flow.code,[]⟩] trace [] reg rel)
    (tail : Audit u host (.ready w qs zs) after t reg' rel') :
    Audit u host (.ready v (q::qs) (z::zs)) (trace ++ after) t (reg ++ reg') (rel ++ rel') := by
  have ret : Audit u host (.active v q z qs zs []) after t reg' rel' :=
    .cons (.deliver found eval) tail
  exact Audit.cons (before := []) (after := trace ++ after) (.enter found) (lift flow ret)

namespace Example
open ImplBody.Example
open EffectGraph.Example

-- The first trait constructs a tag from the receiver's second field.
-- The next one pairs that tag with its input and calls "record".
def second : Header :=
  ⟨1,.app (.head 2) (.slot 0),[.slot 1],
    .app (.app (.head 3) (.app (.head 2) (.slot 0))) (.slot 1),2⟩
def pair : Body := ⟨cleanup,.duo .this (.arg 0)⟩
def program : Library :=
  { lib with
    headers := [h,second]
    definitions := lib.definitions ++ [pair]
    bounds := fun i => if i == 1 then some write else lib.bounds i }
def first : Site := ⟨0,args⟩
def last : Site := ⟨1,[.num 11]⟩
def mid : Data := .tag (.flag true)
def answer : Data := .duo mid (.num 11)
def plan : List Result := [selected,⟨2,answer.ty⟩]

theorem accepted :
    check OrderedHeaders.receiver 96 program catalog waitingIO receiver.ty [first,last] =
      some (plan,answer.ty) := by decide

theorem last_step :
    Audit program EffectGraph.Example.host (.ready mid [last] [⟨2,answer.ty⟩]) [.block]
      (.ready answer [] []) [] [] := by
  have flow : EffectGraph.Audit program.graph EffectGraph.Example.host [⟨pair.flow.code,[]⟩] [.block] [] [] [] :=
    .cons (.external (trace := [.block]) ⟨rfl,rfl⟩) (.cons .pop .nil)
  exact invoke (b := pair) (z := ⟨2,answer.ty⟩) (q := last) (w := answer) rfl rfl flow .nil

theorem completed_call :
    Audit program EffectGraph.Example.host (.ready receiver [first,last] plan) [.pause,.block,.block]
      (.ready answer [] []) [1] [1] := by
  have flow : EffectGraph.Audit program.graph EffectGraph.Example.host [⟨body.flow.code,[]⟩] [.pause,.block] [] [1] [1] :=
    .cons .register (.cons .proceed (.cons .emit
      (.cons (.release (b := cleanup) rfl) (.cons (.external (trace := [.block]) ⟨rfl,rfl⟩)
        (.cons .pop (.cons .pop .nil))))))
  exact invoke (b := body) (z := selected) (q := first) (v := receiver) rfl rfl flow last_step

theorem short_call :
    Audit program EffectGraph.Example.host (.ready receiver [first,last] plan) [.block,.block]
      (.ready answer [] []) [1] [1] := by
  have flow : EffectGraph.Audit program.graph EffectGraph.Example.host [⟨body.flow.code,[]⟩] [.block] [] [1] [1] :=
    .cons .register (.cons .exit
      (.cons (.release (b := cleanup) rfl) (.cons (.external (trace := [.block]) ⟨rfl,rfl⟩)
        (.cons .pop (.cons .pop .nil)))))
  exact invoke (b := body) (z := selected) (q := first) (v := receiver) rfl rfl flow last_step

theorem correct {w : Data}
    (audit : Audit program EffectGraph.Example.host (.ready receiver [first,last] plan)
      trace (.ready w [] []) reg rel) :
    respects waitingIO trace ∧ w = answer ∧ ∀ i, reg.count i = rel.count i := by
  have impl : EffectGraph.Implements EffectGraph.Example.host (program.catalog catalog) := by
    rw [show program.catalog catalog = catalog from record_spec]
    exact implements
  obtain ⟨events,_,value,counts⟩ := completed accepted impl audit
  have chosen : result program receiver [first,last] plan = some answer := by decide
  exact ⟨events,Option.some.inj (value.symm.trans chosen),counts⟩

#guard (check OrderedHeaders.unindexed 0 program catalog waitingIO receiver.ty [first,last]).isNone
#guard (check OrderedHeaders.receiver 96 program catalog write receiver.ty [first,last]).isNone
#guard (check OrderedHeaders.receiver 96 program catalog waitingIO receiver.ty [last,first]).isNone
#guard (check OrderedHeaders.receiver 96 program catalog waitingIO receiver.ty [first,first]).isNone
#guard (check OrderedHeaders.receiver 96 { program with grants := [] }
  catalog waitingIO receiver.ty [first,last]).isNone
#guard (check OrderedHeaders.receiver 96 { program with headers := [h,second,second] }
  catalog waitingIO receiver.ty [first,last]).isNone
#guard (check OrderedHeaders.receiver 96
  { program with definitions := lib.definitions ++ [{ pair with value := .duo (.arg 0) .this }] }
  catalog waitingIO receiver.ty [first,last]).isNone

end Example

end CallChain
