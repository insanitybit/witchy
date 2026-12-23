import Permissions

/- A task borrows a receiver and owns one cleanup obligation. Its
   caller supplies a new heap at each attempted resume. The model
   does not let an instruction use the receiver after authorization
   has ceased. A scheduler may stop at any suspension point. -/
namespace Suspension
open View

structure Site where
  table : Permissions.Table
  handle : Handle
  interface : Interface
  slot : Nat
  demand : Permissions.Guarantees
  token : Nat

def permit (s : Site) (h : Heap) :=
  Permissions.authorize s.table h s.handle s.interface s.slot s.demand

inductive State where
  | waiting (next : Code) (held : Value)
  | returned (result : Value)
  | revoked
  deriving DecidableEq, Repr

inductive Event where
  | pause
  | use (heap : Heap) (loan : Loan)
  | cleanup (token : Nat)

abbrev Report := State × List Event

def prepend (events : List Event) (r : Option Report) : Option Report :=
  r.map fun result => (result.1, events ++ result.2)

def finish (s : Site) (q : State) : Option Report :=
  some (q, [.cleanup s.token])

-- A pause yields before inspecting any command. A failed check
-- releases the task's own resources without using a stale view.
def respond (s : Site) (code : Code) (x : Value)
    (run : List Heap → Option Report) : List Heap → Option Report
  | [] => some (.waiting code x, [])
  | h :: rest =>
    match permit s h with
    | none => finish s .revoked
    | some l => prepend [.use h l] (run rest)

def eval (s : Site) : Code → Value → List Heap → Option Report
  | .done, x, _ => finish s (.returned x)
  | .add n c, .number v, input => eval s c (.number (v+n)) input
  | .pack k c, x, input => eval s c (.wrap k x) input
  | .unpack k c, .wrap j x, input => if k = j then eval s c x input else none
  | .pause c, x, input => prepend [.pause] (respond s c x (eval s c x) input)
  | _, _, _ => none

def settle (s : Site) (r : Report) (input : List Heap) : Option Report :=
  match r.1 with
  | .waiting c x => prepend r.2 (respond s c x (eval s c x) input)
  | _ => some r

def receipts : List Event → List Nat
  | [] => []
  | .cleanup n :: rest => n :: receipts rest
  | _ :: rest => receipts rest

def expected (s : Site) : State → List Nat
  | .waiting .. => []
  | _ => [s.token]

def allowed (s : Site) : Event → Prop
  | .pause => s.demand.nosuspend = false
  | .use h l => Permissions.admissible s.table h s.handle s.interface s.slot s.demand l
  | .cleanup n => n = s.token

def normalized (mayPause : Bool) (out : Fixed) : State → Prop
  | .waiting c x => mayPause = true ∧ check mayPause c (shape x) = some out
  | .returned x => shape x = out
  | _ => True

def releaseLast : List Event → Prop
  | [] => True
  | .cleanup _ :: t => t = []
  | _ :: t => releaseLast t

structure Safe (s : Site) (mayPause : Bool) (out : Fixed) (r : Report) : Prop where
  state : normalized mayPause out r.1
  effects : ∀ e ∈ r.2, allowed s e
  cleanup : receipts r.2 = expected s r.1
  last : releaseLast r.2

theorem permit_ok {s : Site} {h : Heap} {l : Loan} (ok : permit s h = some l) :
    allowed s (.use h l) :=
  Permissions.authorize_iff.mp ok

theorem terminal {s : Site} {b : Bool} {out : Fixed} {q : State}
    (valid : normalized b out q) (done : expected s q = [s.token]) :
    Safe s b out (q, [.cleanup s.token]) := by
  exact ⟨valid, by simp [allowed], done.symm, rfl⟩

theorem sound {s : Site} {b : Bool} {out : Fixed} {c : Code}
    (quiet : s.demand.nosuspend = true → b = false)
    (x : Value) (input : List Heap)
    (ok : check b c (shape x) = some out) :
    ∃ r, eval s c x input = some r ∧ Safe s b out r := by
  induction c generalizing x input with
  | done =>
    simp only [check, Option.some.injEq] at ok
    exact ⟨_, by rw [eval, finish], terminal (q := .returned x) ok rfl⟩
  | add n c ih =>
    cases x with
    | number v => simpa only [eval] using ih (.number (v+n)) input ok
    | wrap => simp [shape, check] at ok
  | pack k c ih => simpa only [eval] using ih (.wrap k x) input ok
  | unpack k c ih =>
    cases x with
    | number => simp [shape, check] at ok
    | wrap j x =>
      by_cases same : k = j
      · simp [shape, check, same] at ok
        simpa [eval, same] using ih x input ok
      · simp [shape, check, same] at ok
  | pause c ih =>
    have may : b = true := by cases hb : b <;> simp [check, hb] at ok ⊢
    have loud : s.demand.nosuspend = false := by
      cases h : s.demand.nosuspend with
      | false => rfl
      | true => have bad := quiet h; simp [may] at bad
    simp only [check, may, ↓reduceIte] at ok
    subst b
    cases input with
    | nil =>
      refine ⟨(.waiting c x, [.pause]), rfl, ⟨?_, ?_, rfl, trivial⟩⟩
      · exact ⟨rfl, ok⟩
      · simp [allowed, loud]
    | cons h rest =>
      cases grant : permit s h with
      | none =>
        exact ⟨(.revoked, [.pause, .cleanup s.token]), by simp [eval,respond,grant,finish,prepend],
          ⟨trivial, by simp [allowed,loud], rfl, rfl⟩⟩
      | some loan =>
        obtain ⟨⟨q,t⟩, run, valid⟩ := ih x rest ok
        refine ⟨(q, .pause :: .use h loan :: t), by simp [eval,respond,grant,run,prepend],
          ⟨valid.state, ?_, valid.cleanup, valid.last⟩⟩
        intro e he
        simp only [List.mem_cons] at he
        rcases he with rfl | rfl | he
        · exact loud
        · exact permit_ok grant
        · exact valid.effects _ he

theorem more {s : Site} {r : Report} (done : expected s r.1 = [s.token])
    (input : List Heap) : settle s r input = some r := by
  obtain ⟨q, trace⟩ := r
  cases q <;> simp [expected, settle] at *

theorem extend_prepend (s : Site) (lead : List Event) (r : Option Report)
    (next : List Heap) :
    (prepend lead r).bind (fun t => settle s t next) =
    prepend lead (r.bind fun t => settle s t next) := by
  rcases r with _ | ⟨q,t⟩
  · rfl
  cases q with
  | waiting c x =>
    simp only [prepend, Option.map_some, Option.bind_some, settle]
    cases respond s c x (eval s c x) next <;> simp
  | _ => rfl

-- Supplying a suffix after inspecting an intermediate state gives the
-- same result as running the combined schedule. A prefix cannot replay
-- any instruction before its last pause, or spend a finished token.
theorem append (s : Site) (c : Code) (x : Value) (first second : List Heap) :
    eval s c x (first ++ second) = (eval s c x first).bind (fun t => settle s t second) := by
  induction c generalizing x first with
  | done => rfl
  | add n c ih =>
    cases x with
    | number v => exact ih (.number (v+n)) first
    | wrap => rfl
  | pack k c ih => exact ih (.wrap k x) first
  | unpack k c ih =>
    cases x with
    | number => rfl
    | wrap j y =>
      by_cases same : k = j
      · simpa [eval, same] using ih y first
      · simp [eval, same]
  | pause c ih =>
    cases first with
    | nil => rfl
    | cons h tail =>
      cases grant : permit s h with
      | none => simp [eval, respond, grant, prepend, finish, settle]
      | some loan =>
        simp only [List.cons_append, eval, respond, grant, extend_prepend, ih x tail]

theorem settled {s : Site} {c : Code} {x : Value} {input : List Heap}
    {r : Report} (ran : eval s c x input = some r) (done : expected s r.1 = [s.token])
    (rest : List Heap) : eval s c x (input ++ rest) = some r := by
  rw [append, ran, Option.bind_some, more done]

theorem stale (s : Site) (c : Code) (x : Value) (t : List Event) (h : Heap)
    (dead : h s.handle.loan.slot ≠ some (s.handle.loan.generation,
        s.handle.witness.owner, s.handle.loan.unique)) (rest : List Heap) :
    settle s (.waiting c x, t) (h :: rest) =
      some (.revoked, t ++ [.cleanup s.token]) := by
  have gone : permit s h = none := by
    cases hit : permit s h with
    | none => rfl
    | some loan =>
      obtain ⟨same, live, _⟩ := Permissions.authorize_iff.mp hit
      exact False.elim (dead (same ▸ live))
  simp [settle, respond, gone, finish, prepend]

def pauses : List Event → Nat
  | [] => 0
  | .pause :: es => pauses es + 1
  | _ :: es => pauses es

-- If the scheduler actually obtains a result, it is exactly the
-- result of uninterrupted execution, with the same pause count.
theorem result {s : Site} {c : Code} {x y : Value} {requests : List Heap}
    {trace : List Event} (run : eval s c x requests = some (.returned y, trace))
    (n : Nat) : execute c x n = some (y, n + pauses trace) := by
  induction c generalizing x requests trace n with
  | done =>
    simp [eval, finish] at run
    obtain ⟨rfl,rfl⟩ := run
    rfl
  | add k c ih =>
    cases x with
    | number v => exact ih (x := .number (v+k)) run n
    | wrap => contradiction
  | pack k c ih => exact ih (x := .wrap k x) run n
  | unpack k c ih =>
    cases x with
    | number => contradiction
    | wrap j v =>
      by_cases same : k = j
      · simp [eval, same] at run
        simpa [execute, same] using ih run n
      · simp [eval, same] at run
  | pause c ih =>
    cases requests with
    | nil => simp [eval,respond,prepend] at run
    | cons h rest =>
      cases grant : permit s h with
      | none => simp [eval, respond, grant, prepend, finish] at run
      | some loan =>
        cases step : eval s c x rest with
        | none => simp [eval, respond, grant, step, prepend] at run
        | some r =>
          obtain ⟨q,t⟩ := r
          simp [eval, respond, grant, step, prepend] at run
          obtain ⟨rfl, rfl⟩ := run
          rw [execute, ih step (n+1)]
          simp [pauses, Nat.add_assoc, Nat.add_comm]

-- A live view suffices for a complete schedule. No progress of
-- the external scheduler is assumed for an arbitrary prefix.
theorem complete {s : Site} {h : Heap} {loan : Loan}
    (grant : permit s h = some loan) {c : Code} {x y : Value} {a b : Nat}
    (direct : execute c x a = some (y,b)) :
    ∃ n t, b = a + n ∧ pauses t = n ∧
      eval s c x (List.replicate n h) = some (.returned y, t) := by
  induction c generalizing a x with
  | done =>
    simp [execute] at direct
    obtain ⟨rfl,rfl⟩ := direct
    exact ⟨0, [.cleanup s.token], rfl, rfl, rfl⟩
  | add k c ih =>
    cases x with
    | number v => exact ih (x := .number (v+k)) direct
    | wrap => contradiction
  | pack k c ih => exact ih (x := .wrap k x) direct
  | unpack k c ih =>
    cases x with
    | number => contradiction
    | wrap j v =>
      by_cases same : k = j
      · simp [execute, same] at direct
        simpa [eval, same] using ih direct
      · simp [execute, same] at direct
  | pause c ih =>
    obtain ⟨n,t,eq,count,run⟩ := ih (a := a+1) (x := x) direct
    exact ⟨n+1, .pause :: .use h loan :: t, by omega, by simp [pauses,count],
      by simp [eval, List.replicate_succ, respond, grant, run, prepend]⟩

def select (s : Site) (env : Catalog) (h : Heap) (x : Value) (item : Nat)
    (out : Fixed) : Option Code :=
  resolve env h s.handle s.interface s.slot s.demand.nosuspend (shape x) out item

def start (s : Site) (env : Catalog) (h : Heap) (x : Value) (item : Nat)
    (out : Fixed) (input : List Heap) : Option Report := do
  let l ← permit s h
  let c ← select s env h x item out
  prepend [.use h l] (eval s c x input)

theorem dispatched {s : Site} {env : Catalog} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {loan : Loan} {code : Code}
    (grant : permit s h = some loan) (chosen : select s env h x item out = some code) :
    env.body s.handle.witness.owner s.interface s.slot = some code ∧
    ∃ m, s.handle.witness.entries[s.slot]? = some m ∧
      (s.demand.nosuspend = true → m.suspends = false) ∧
      (∀ input, ∃ r, start s env h x item out input = some r ∧ Safe s m.suspends out r) ∧
      ∃ y n t, execute code x 0 = some (y,n) ∧ shape y = out ∧ pauses t = n ∧
        start s env h x item out (List.replicate n h) = some (.returned y,t) := by
  obtain ⟨_,_,_,_,body,_,_,m,entry,_,quiet,checked⟩ := resolves chosen
  refine ⟨body,m,entry,quiet,?_,?_⟩
  · intro input
    obtain ⟨⟨q,t⟩,run,safe⟩ := sound quiet x input checked
    refine ⟨(q,.use h loan :: t), by simp [start,grant,chosen,run,prepend],
      ⟨safe.state,?_,safe.cleanup,safe.last⟩⟩
    intro e mem
    rcases List.mem_cons.mp mem with rfl | mem
    · exact permit_ok grant
    · exact safe.effects _ mem
  · obtain ⟨y,n,direct,typed,_⟩ := body_sound x 0 checked
    obtain ⟨j,t,eq,len,run⟩ := complete grant direct
    simp only [Nat.zero_add] at eq
    rw [← eq] at len run
    exact ⟨y,n,.use h loan :: t,direct,typed,len, by simp [start,grant,chosen,run,prepend]⟩

theorem quiet {s : Site} {b : Bool} {out : Fixed} {r : Report}
    (safe : Safe s b out r) (q : s.demand.nosuspend = true) : Event.pause ∉ r.2 := by
  intro observed
  have forbidden : s.demand.nosuspend = false := safe.effects _ observed
  simp [q] at forbidden

theorem retained {s : Site} {b : Bool} {out : Fixed} {r : Report}
    (safe : Safe s b out r) {h : Heap} {loan : Loan} (active : Event.use h loan ∈ r.2) :
    loan = s.handle.loan ∧ h loan.slot = some (loan.generation, s.handle.witness.owner, loan.unique) ∧
    s.handle.witness.authority = false ∧ s.handle.witness.interface = s.interface := by
  have granted : Permissions.admissible s.table h s.handle s.interface s.slot s.demand loan :=
    safe.effects _ active
  exact ⟨granted.1, granted.2.1, granted.2.2.1, granted.2.2.2.1⟩

-- A cancellation request is a response to the pause. It selects
-- code in the method just like an ordinary reply. The selected
-- continuation can suspend again. A caller may never discard the
-- outstanding task on the basis of having sent a request.
abbrev Handler := Code → Code

def Handles (reply : Handler) (b : Bool) (out : Fixed) : Prop :=
  ∀ c t, check b c t = some out → check b (reply c) t = some out

theorem ordinary (b : Bool) (out : Fixed) : Handles id b out :=
  fun _ _ ok => ok

def deliver (s : Site) (reply : Handler) (h : Heap) (r : Report) : Option Report :=
  match r.1 with
  | .waiting c x => settle s (.waiting (reply c) x, r.2) [h]
  | _ => some r

-- wasm-tasks initializes at_wait to false. The initial step into
-- an already suspended task is outside the counter. Then at most
-- two further replies at plain waits count. This fragment has only
-- plain waits inside the method. A final report follows its return.
def cancel (s : Site) (reply : Handler) (h : Heap) (r : Report) : Option Report := do
  let first ← deliver s reply h r
  let second ← deliver s reply h first
  deliver s reply h second

theorem unpaid {t : List Event} (openTask : receipts t = []) (tail : List Event) :
    receipts (t ++ tail) = receipts tail ∧ (releaseLast tail → releaseLast (t ++ tail)) := by
  induction t with
  | nil => exact ⟨rfl,id⟩
  | cons e es ih =>
    cases e with
    | cleanup => simp [receipts] at openTask
    | _ => exact ih openTask

theorem deliver_safe {s : Site} {b : Bool} {out : Fixed} {r : Report} {reply : Handler}
    (checked : Handles reply b out) (quiet : s.demand.nosuspend = true → b = false)
    (initial : Safe s b out r) (h : Heap) :
    ∃ t, deliver s reply h r = some t ∧ Safe s b out t := by
  obtain ⟨q,t⟩ := r
  cases q with
  | returned | revoked => exact ⟨_,rfl,initial⟩
  | waiting c x =>
    obtain ⟨_,ok⟩ : b = true ∧ check b c (shape x) = some out := initial.state
    have unpaidTask : receipts t = [] := initial.cleanup
    cases grant : permit s h with
    | none =>
      obtain ⟨unchanged,last⟩ := unpaid unpaidTask [.cleanup s.token]
      refine ⟨(.revoked, t ++ [.cleanup s.token]), by
        simp [deliver,settle,respond,grant,finish,prepend],
        ⟨trivial,?_,unchanged,last rfl⟩⟩
      intro e mem
      rcases List.mem_append.mp mem with old | final
      · exact initial.effects _ old
      · simp at final
        simp [final, allowed]
    | some loan =>
      obtain ⟨⟨q,trace⟩,run,safe⟩ := sound quiet x [] (checked c (shape x) ok)
      obtain ⟨unchanged,last⟩ := unpaid unpaidTask (.use h loan :: trace)
      refine ⟨(q, t ++ .use h loan :: trace), by
        simp [deliver,settle,respond,grant,run,prepend],
        ⟨safe.state,?_,unchanged.trans safe.cleanup,last safe.last⟩⟩
      intro e mem
      rcases List.mem_append.mp mem with old | new
      · exact initial.effects _ old
      · rcases List.mem_cons.mp new with rfl | mem
        · exact permit_ok grant
        · exact safe.effects _ mem

theorem cancel_safe {s : Site} {b : Bool} {out : Fixed} {r : Report} {reply : Handler}
    (checked : Handles reply b out) (quiet : s.demand.nosuspend = true → b = false)
    (initial : Safe s b out r) (h : Heap) :
    ∃ t, cancel s reply h r = some t ∧ Safe s b out t := by
  obtain ⟨t,one,fst⟩ := deliver_safe checked quiet initial h
  obtain ⟨u,two,snd⟩ := deliver_safe checked quiet fst h
  obtain ⟨v,three,third⟩ := deliver_safe checked quiet snd h
  exact ⟨v, by simp [cancel,one,two,three], third⟩

theorem no_replay {s : Site} {r : Report}
    (done : expected s r.1 = [s.token]) (reply : Handler) (h : Heap) :
    cancel s reply h r = some r ∧ deliver s reply h r = some r := by
  obtain ⟨q,t⟩ := r
  cases q <;> simp [cancel, deliver, expected] at *

theorem no_stale_use (s : Site) (reply : Handler) (c : Code) (x : Value) (t : List Event)
    (h : Heap) (dead : h s.handle.loan.slot ≠ some (s.handle.loan.generation,
        s.handle.witness.owner, s.handle.loan.unique)) :
    deliver s reply h (.waiting c x,t) = some (.revoked,t ++ [.cleanup s.token]) :=
  stale s (reply c) x t h dead []

inductive Turn where
  | resume (heap : Heap)
  | cancel (heap : Heap)

def play (s : Site) (reply : Handler) : List Turn → Report → Option Report
  | [], r => some r
  | .resume h :: rest, r => (deliver s id h r).bind (play s reply rest)
  | .cancel h :: rest, r => (cancel s reply h r).bind (play s reply rest)

theorem play_safe {s : Site} {b : Bool} {out : Fixed} {r : Report} {reply : Handler}
    (checked : Handles reply b out) (quiet : s.demand.nosuspend = true → b = false)
    (initial : Safe s b out r) (turns : List Turn) :
    ∃ t, play s reply turns r = some t ∧ Safe s b out t := by
  induction turns generalizing r with
  | nil => exact ⟨r,rfl,initial⟩
  | cons turn rest ih =>
    cases turn with
    | resume h =>
      obtain ⟨t,one,safe⟩ := deliver_safe (ordinary b out) quiet initial h
      simpa [play,one] using ih safe
    | cancel h =>
      obtain ⟨t,one,safe⟩ := cancel_safe checked quiet initial h
      simpa [play,one] using ih safe

-- The dispatch decision fixes both the executing body and its
-- suspension permission. The reply behavior must be justified for
-- that very slot. There is no assumption that a reply terminates.
theorem cooperative {s : Site} {env : Catalog} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {loan : Loan} {code : Code} {reply : Handler}
    (grant : permit s h = some loan) (chosen : select s env h x item out = some code)
    (checked : ∀ m, s.handle.witness.entries[s.slot]? = some m → Handles reply m.suspends out)
    (turns : List Turn) :
    env.body s.handle.witness.owner s.interface s.slot = some code ∧
    ∃ m t, s.handle.witness.entries[s.slot]? = some m ∧
      (start s env h x item out []).bind (play s reply turns) = some t ∧ Safe s m.suspends out t := by
  obtain ⟨body,m,entry,quiet,runs,_⟩ := dispatched grant chosen
  obtain ⟨first,started,initial⟩ := runs []
  obtain ⟨t,run,safe⟩ := play_safe (checked m entry) quiet initial turns
  exact ⟨body,m,t,entry,by simp [started,run],safe⟩

end Suspension
