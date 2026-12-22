import Permissions

/- Effects of a closed, elaborated call graph. Calls may recurse, and
   deferred calls can themselves register cleanup. We check a proposed
   summary for every body, then establish safety for arbitrary finite
   prefixes without assuming the behavior of internal callees. -/
namespace EffectGraph
open Permissions

inductive Action where
  | emit (e : Event)
  | checkpoint
  | tailIf (body : Nat)
  | call (body : Nat)
  | through (declared : Guarantees) (body : Nat)
  | deferCall (body : Nat)
  | external (name : String)
  deriving DecidableEq, Repr

structure Body where
  bounds : Guarantees
  code : List Action

abbrev Program := List Body
abbrev Catalog := String → Option Guarantees
abbrev Host := String → List Event → Prop

def target (p : Program) (g : Guarantees) (i : Nat) : Bool :=
  match p[i]? with
  | none => false
  | some b => accepts g b.bounds

def allowed (p : Program) (c : Catalog) (g : Guarantees) : Action → Bool
  | .emit e => !excludes g e
  | .checkpoint => true
  | .call i | .tailIf i | .deferCall i => target p g i
  | .through d i => accepts g d && target p d i
  | .external name =>
    match c name with
    | none => false
    | some d => accepts g d

def validate (p : Program) (c : Catalog) : Bool :=
  p.all fun b => b.code.all (allowed p c b.bounds)

theorem validate_iff {p : Program} {c : Catalog} :
    validate p c = true ↔ ∀ b ∈ p, ∀ a ∈ b.code, allowed p c b.bounds a = true := by
  simp [validate, List.all_eq_true]

theorem target_iff {p : Program} {g : Guarantees} {i : Nat} :
    target p g i = true ↔ ∃ b, p[i]? = some b ∧ accepts g b.bounds = true := by
  cases h : p[i]? <;> simp [target, h]

theorem trans {g d f : Guarantees} (gd : accepts g d = true)
    (df : accepts d f = true) : accepts g f = true :=
  accepts_iff.mpr fun e h => accepts_iff.mp df e (accepts_iff.mp gd e h)

theorem weaken_target {p : Program} {g d : Guarantees} {i : Nat}
    (gd : accepts g d = true) (ok : target p d i = true) : target p g i = true := by
  obtain ⟨b,h,f⟩ := target_iff.mp ok
  exact target_iff.mpr ⟨b,h,trans gd f⟩

theorem weaken {p : Program} {c : Catalog} {g d : Guarantees} {a : Action}
    (gd : accepts g d = true) (ok : allowed p c d a = true) : allowed p c g a = true := by
  cases a with
  | emit e =>
    simp [allowed] at ok ⊢
    cases h : excludes g e with
    | false => rfl
    | true => exact absurd (accepts_iff.mp gd e h) (by simp [ok])
  | checkpoint => rfl
  | call i | tailIf i | deferCall i => exact weaken_target gd ok
  | through f i =>
    obtain ⟨first,second⟩ := Bool.and_eq_true_iff.mp ok
    exact Bool.and_eq_true_iff.mpr ⟨trans gd first,second⟩
  | external name =>
    cases h : c name with
    | none => simp [allowed,h] at ok
    | some f => simp [allowed,h] at ok ⊢; exact trans gd ok

structure Frame where
  todo : List Action
  pending : List Nat
  deriving DecidableEq, Repr

abbrev Stack := List Frame

def Ready (p : Program) (c : Catalog) (g : Guarantees) (f : Frame) : Prop :=
  (∀ a ∈ f.todo, allowed p c g a = true) ∧ (∀ i ∈ f.pending, target p g i = true)

def Safe (p : Program) (c : Catalog) (g : Guarantees) (s : Stack) : Prop :=
  ∀ f ∈ s, Ready p c g f

theorem entry {p : Program} {c : Catalog} {g : Guarantees} {i : Nat} {b : Body}
    (ok : validate p c = true) (t : target p g i = true) (pick : p[i]? = some b) :
    Ready p c g ⟨b.code, []⟩ := by
  obtain ⟨other,h,sub⟩ := target_iff.mp t
  rw [pick] at h
  cases h
  exact ⟨fun a ha => weaken sub (validate_iff.mp ok b (List.mem_of_getElem? pick) a ha),
    by simp⟩

theorem safe_cons {p : Program} {c : Catalog} {g : Guarantees} {f : Frame} {s : Stack} :
    Safe p c g (f :: s) ↔ Ready p c g f ∧ Safe p c g s := by
  simp [Safe]

theorem ready_cons {p : Program} {c : Catalog} {g : Guarantees}
    {a : Action} {rest : List Action} {pending : List Nat} :
    Ready p c g ⟨a :: rest, pending⟩ ↔
      allowed p c g a = true ∧ Ready p c g ⟨rest,pending⟩ := by
  simp [Ready, and_assoc]

/- The machine inspects no summary. Early exit discards remaining work
   in this frame, leaving the stack of registered cleanups intact. A
   call removes its instruction before entering the callee. -/
inductive Step (p : Program) (host : Host) : Stack → List Event → Stack → Prop where
  | emit : Step p host (⟨.emit e :: rest,ds⟩ :: s) [e] (⟨rest,ds⟩ :: s)
  | call (lookup : p[i]? = some b) :
      Step p host (⟨.call i :: rest,ds⟩ :: s) [] (⟨b.code,[]⟩ :: ⟨rest,ds⟩ :: s)
  | tail (lookup : p[i]? = some b) :
      Step p host (⟨.tailIf i :: rest,ds⟩ :: s) [] (⟨b.code,[]⟩ :: ⟨[],ds⟩ :: s)
  | stay : Step p host (⟨.tailIf i :: rest,ds⟩ :: s) [] (⟨rest,ds⟩ :: s)
  | through (lookup : p[i]? = some b) :
      Step p host (⟨.through d i :: rest,ds⟩ :: s) [] (⟨b.code,[]⟩ :: ⟨rest,ds⟩ :: s)
  | external (run : host name trace) :
      Step p host (⟨.external name :: rest,ds⟩ :: s) trace (⟨rest,ds⟩ :: s)
  | register :
      Step p host (⟨.deferCall i :: rest,ds⟩ :: s) [] (⟨rest,i::ds⟩ :: s)
  | proceed : Step p host (⟨.checkpoint :: rest,ds⟩ :: s) [] (⟨rest,ds⟩ :: s)
  | exit : Step p host (⟨.checkpoint :: rest,ds⟩ :: s) [] (⟨[],ds⟩ :: s)
  | release (lookup : p[i]? = some b) :
      Step p host (⟨[],i::ds⟩ :: s) [] (⟨b.code,[]⟩ :: ⟨[],ds⟩ :: s)
  | pop : Step p host (⟨[],[]⟩ :: s) [] s

def Implements (host : Host) (c : Catalog) : Prop :=
  ∀ name d, c name = some d → ∀ trace, host name trace → respects d trace

def Available (host : Host) (c : Catalog) : Prop :=
  ∀ name d, c name = some d → ∃ trace, host name trace

theorem step_sound {p : Program} {c : Catalog} {g : Guarantees} {host : Host}
    {s t : Stack} {trace : List Event} (ok : validate p c = true)
    (impl : Implements host c) (start : Safe p c g s) (step : Step p host s trace t) :
    respects g trace ∧ Safe p c g t := by
  cases step with
  | emit =>
    rw [safe_cons,ready_cons] at start
    simp only [allowed, Bool.not_eq_true'] at start
    exact ⟨by simpa [respects] using start.1.1, safe_cons.mpr ⟨start.1.2,start.2⟩⟩
  | call pick =>
    rw [safe_cons,ready_cons] at start
    exact ⟨by simp [respects], safe_cons.mpr ⟨entry ok start.1.1 pick,
      safe_cons.mpr ⟨start.1.2,start.2⟩⟩⟩
  | tail pick =>
    rw [safe_cons,ready_cons] at start
    exact ⟨by simp [respects], safe_cons.mpr ⟨entry ok start.1.1 pick,
      safe_cons.mpr ⟨⟨by simp,start.1.2.2⟩,start.2⟩⟩⟩
  | through pick =>
    rw [safe_cons,ready_cons] at start
    have clauses := Bool.and_eq_true_iff.mp start.1.1
    exact ⟨by simp [respects], safe_cons.mpr ⟨entry ok (weaken_target clauses.1 clauses.2) pick,
      safe_cons.mpr ⟨start.1.2,start.2⟩⟩⟩
  | @external name _ _ _ _ run =>
    rw [safe_cons,ready_cons] at start
    refine ⟨?_, safe_cons.mpr ⟨start.1.2,start.2⟩⟩
    cases h : c name with
    | none => simp [allowed,h] at start
    | some d =>
      exact substitute (by simpa [allowed,h] using start.1.1) (impl name d h _ run)
  | register =>
    rw [safe_cons,ready_cons] at start
    refine ⟨by simp [respects], safe_cons.mpr ⟨⟨start.1.2.1,?_⟩,start.2⟩⟩
    simp only [List.forall_mem_cons]
    exact ⟨start.1.1,start.1.2.2⟩
  | stay | proceed =>
    rw [safe_cons,ready_cons] at start
    exact ⟨by simp [respects], safe_cons.mpr ⟨start.1.2,start.2⟩⟩
  | exit =>
    rw [safe_cons] at start
    exact ⟨by simp [respects], safe_cons.mpr ⟨⟨by simp,start.1.2⟩,start.2⟩⟩
  | release pick =>
    rw [safe_cons] at start
    have waiting := start.1.2
    simp only [List.forall_mem_cons] at waiting
    exact ⟨by simp [respects], safe_cons.mpr ⟨entry ok waiting.1 pick,
      safe_cons.mpr ⟨⟨by simp,waiting.2⟩,start.2⟩⟩⟩
  | pop => exact ⟨by simp [respects],(safe_cons.mp start).2⟩

theorem progress {p : Program} {c : Catalog} {g : Guarantees} {host : Host}
    {s : Stack} (available : Available host c) (start : Safe p c g s) :
    s = [] ∨ ∃ trace t, Step p host s trace t := by
  cases s with
  | nil => exact Or.inl rfl
  | cons f rest =>
    right
    have ready := (safe_cons.mp start).1
    obtain ⟨todo,pending⟩ := f
    cases todo with
    | nil =>
      cases pending with
      | nil => exact ⟨_,_,.pop⟩
      | cons i ds =>
        obtain ⟨b,h,_⟩ := target_iff.mp (ready.2 i (by simp))
        exact ⟨_,_,.release h⟩
    | cons a todo =>
      have first := (ready_cons.mp ready).1
      cases a with
      | emit => exact ⟨_,_,.emit⟩
      | tailIf => exact ⟨_,_,.stay⟩
      | checkpoint => exact ⟨_,_,.proceed⟩
      | call =>
        obtain ⟨b,h,_⟩ := target_iff.mp first
        exact ⟨_,_,.call h⟩
      | through =>
        obtain ⟨b,h,_⟩ := target_iff.mp (Bool.and_eq_true_iff.mp first).2
        exact ⟨_,_,.through h⟩
      | deferCall => exact ⟨_,_,.register⟩
      | external name =>
        cases h : c name with
        | none => simp [allowed,h] at first
        | some d =>
          obtain ⟨trace,run⟩ := available name d h
          exact ⟨_,_,.external run⟩

inductive Steps (p : Program) (host : Host) : Stack → List Event → Stack → Prop where
  | nil : Steps p host s [] s
  | cons : Step p host s before u → Steps p host u after t → Steps p host s (before ++ after) t

theorem prefixes {p : Program} {c : Catalog} {g : Guarantees} {host : Host}
    {s t : Stack} {trace : List Event} (ok : validate p c = true)
    (impl : Implements host c) (start : Safe p c g s) (run : Steps p host s trace t) :
    respects g trace ∧ Safe p c g t := by
  induction run with
  | nil => exact ⟨by simp [respects], start⟩
  | cons one _ ih =>
    obtain ⟨left,mid⟩ := step_sound ok impl start one
    obtain ⟨right,final⟩ := ih mid
    refine ⟨?_,final⟩
    intro e he
    exact (List.mem_append.mp he).elim (left e) (right e)

theorem execute {p : Program} {c : Catalog} {host : Host} {i : Nat} {b : Body}
    {t : Stack} {trace : List Event} (ok : validate p c = true)
    (impl : Implements host c) (available : Available host c)
    (pick : p[i]? = some b) (run : Steps p host [⟨b.code,[]⟩] trace t) :
    respects b.bounds trace ∧ (t = [] ∨ ∃ emitted u, Step p host t emitted u) := by
  have self : target p b.bounds i = true :=
    target_iff.mpr ⟨b,pick,accepts_iff.mpr (fun _ h => h)⟩
  have start : Safe p c b.bounds [⟨b.code,[]⟩] :=
    safe_cons.mpr ⟨entry ok self pick, by simp [Safe]⟩
  obtain ⟨good,safe⟩ := prefixes ok impl start run
  exact ⟨good,progress available safe⟩

/- The graph includes the actual implementation behind the signature,
   including when the signature permits more effects than the body. -/
theorem through_body {p : Program} {c : Catalog} {host : Host} {caller body : Body}
    {i : Nat} {d : Guarantees} {t : Stack} {trace : List Event}
    (ok : validate p c = true) (impl : Implements host c)
    (site : caller ∈ p) (useSite : Action.through d i ∈ caller.code)
    (pick : p[i]? = some body) (run : Steps p host [⟨body.code,[]⟩] trace t) :
    respects d trace ∧ respects caller.bounds trace := by
  have pair := Bool.and_eq_true_iff.mp (validate_iff.mp ok caller site _ useSite)
  have start : Safe p c d [⟨body.code,[]⟩] :=
    safe_cons.mpr ⟨entry ok pair.2 pick,by simp [Safe]⟩
  have hd := (prefixes ok impl start run).1
  exact ⟨hd,substitute pair.1 hd⟩

/- Count calls by identity. Emptying the stack requires exactly one
   entry into the cleanup body per registration. This does not imply
   termination of the body or the absence of other calls to it. -/
def registered : Stack → List Nat
  | ⟨.deferCall i :: _, _⟩ :: _ => [i]
  | _ => []

def released : Stack → List Nat
  | ⟨[], i :: _⟩ :: _ => [i]
  | _ => []

def waiting (i : Nat) : Stack → Nat
  | [] => 0
  | f :: s => f.pending.count i + waiting i s

theorem balance {p : Program} {host : Host} {s t : Stack} {trace : List Event}
    (step : Step p host s trace t) (i : Nat) :
    waiting i s + (registered s).count i = waiting i t + (released s).count i := by
  cases step <;> simp [waiting, registered, released, List.count_cons] <;> omega

inductive Audit (p : Program) (host : Host) :
    Stack → List Event → Stack → List Nat → List Nat → Prop where
  | nil : Audit p host s [] s [] []
  | cons : Step p host s before u → Audit p host u after t reg rel →
      Audit p host s (before ++ after) t (registered s ++ reg) (released s ++ rel)

theorem audit_iff {p : Program} {host : Host} {s t : Stack} {trace : List Event} :
    Steps p host s trace t ↔ ∃ reg rel, Audit p host s trace t reg rel := by
  constructor
  · intro run
    induction run with
    | nil => exact ⟨_,_,.nil⟩
    | cons step _ ih =>
      obtain ⟨_,_,tail⟩ := ih
      exact ⟨_,_,.cons step tail⟩
  · rintro ⟨_,_,run⟩
    induction run with
    | nil => exact .nil
    | cons step _ ih => exact .cons step ih

theorem conserved {p : Program} {host : Host} {s t : Stack} {trace : List Event}
    {reg rel : List Nat} (run : Audit p host s trace t reg rel) (i : Nat) :
    waiting i s + reg.count i = waiting i t + rel.count i := by
  induction run with
  | nil => rfl
  | cons step _ ih =>
    have := balance step i
    rw [List.count_append, List.count_append]
    omega

theorem cleanup_entries {p : Program} {host : Host} {code : List Action} {trace : List Event}
    {reg rel : List Nat} (run : Audit p host [⟨code,[]⟩] trace [] reg rel) (i : Nat) :
    reg.count i = rel.count i := by
  simpa [waiting] using conserved run i

/- A selected witness must point to a checked implementation of the
   interface slot. This relation is checked from the chosen method,
   body and signature. Establishing the mapping from source is separate. -/
abbrev BodyTable := Nat → View.Interface → Nat → Option Nat

def witness (p : Program) (table : Table) (defs : BodyTable)
    (owner : Nat) (view : View.Interface) (slot : Nat) : Option Body := do
  let signature ← table view slot
  let i ← defs owner view slot
  let b ← p[i]?
  if accepts signature.bounds b.bounds then return b else none

theorem dynamic {p : Program} {c : Catalog} {host : Host}
    {g : Guarantees} {heap : View.Heap} {v : View.Handle} {loan : View.Loan}
    {table : Table} {defs : BodyTable} {view : View.Interface} {slot : Nat}
    {b : Body} {t : Stack} {trace : List Event}
    (ok : validate p c = true) (impl : Implements host c)
    (permit : authorize table heap v view slot g = some loan)
    (chosen : witness p table defs v.witness.owner view slot = some b)
    (run : Steps p host [⟨b.code,[]⟩] trace t) :
    admissible table heap v view slot g loan ∧ respects g trace := by
  have auth := authorize_iff.mp permit
  refine ⟨auth,?_⟩
  obtain ⟨_,_,_,_,signature,pick,_,_,_,effects⟩ := auth
  cases lookup : defs v.witness.owner view slot with
  | none => simp [witness,pick,lookup] at chosen
  | some i =>
    cases body : p[i]? with
    | none => simp [witness,pick,lookup,body] at chosen
    | some actual =>
      by_cases enough : accepts signature.bounds actual.bounds = true
      · have same : actual = b := by simpa [witness,pick,lookup,body,enough] using chosen
        subst actual
        have allowedBody : target p g i = true :=
          target_iff.mpr ⟨b,body,trans (accepts_iff.mpr effects) enough⟩
        have start : Safe p c g [⟨b.code,[]⟩] :=
          safe_cons.mpr ⟨entry ok allowedBody body,by simp [Safe]⟩
        exact (prefixes ok impl start run).1
      · simp [witness,pick,lookup,body,enough] at chosen

namespace Example

def strict : Guarantees := ⟨true,true,true,true⟩
def write : Guarantees := ⟨true,false,true,true⟩
def waitingIO : Guarantees := ⟨true,false,true,false⟩

-- A single named transition in the model. It makes no claim about
-- the operating system or the native or Wasm logging implementation.
def catalog (name : String) : Option Guarantees :=
  if name = "record" then some write else none

def host (name : String) (trace : List Event) : Prop :=
  name = "record" ∧ trace = [.block]

theorem implements : Implements host catalog := by
  intro name d pick trace run
  obtain ⟨rfl,rfl⟩ := run
  simp [catalog] at pick
  subst d
  simp [respects,excludes,write]

theorem available : Available host catalog := by
  intro name d pick
  by_cases h : name = "record"
  · exact ⟨_,h,rfl⟩
  · simp [catalog,h] at pick

def cleanup : Body := ⟨write,[.external "record"]⟩
def worker : Body := ⟨waitingIO,[.deferCall 1,.checkpoint,.emit .pause]⟩
def graph : Program := [worker,cleanup]

theorem checked : validate graph catalog = true := by decide

theorem early_exit : Audit graph host [⟨worker.code,[]⟩] [.block] [] [1] [1] := by
  exact .cons .register (.cons .exit
    (.cons (.release (b := cleanup) rfl) (.cons (.external (trace := [.block]) ⟨rfl,rfl⟩)
      (.cons .pop (.cons .pop .nil)))))

theorem ordinary : Audit graph host [⟨worker.code,[]⟩] [.pause,.block] [] [1] [1] := by
  exact .cons .register (.cons .proceed (.cons .emit
    (.cons (.release (b := cleanup) rfl) (.cons (.external (trace := [.block]) ⟨rfl,rfl⟩)
      (.cons .pop (.cons .pop .nil))))))

#guard validate [⟨strict,[.call 1]⟩,⟨strict,[.through strict 0]⟩] catalog
#guard !validate [⟨strict,[.call 1]⟩,⟨strict,[.through strict 0,.deferCall 2]⟩,cleanup] catalog
#guard !validate [⟨strict,[.external "unknown"]⟩] catalog
#guard !validate [⟨strict,[.through strict 1]⟩,cleanup] catalog
#guard !validate [⟨strict,[.through write 1]⟩,⟨strict,[]⟩] catalog
#guard !validate [⟨waitingIO,[.call 1]⟩] catalog

end Example
end EffectGraph
