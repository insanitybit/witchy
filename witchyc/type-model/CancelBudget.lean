import Suspension

/- A cancellation call on an already suspended task. Its first
   step resumes the pause that brought the caller here. The input
   describes *new* pauses, in order, up to termination. A plain wait
   consumes one of the two replies only if it immediately follows
   another plain wait within this call. -/
namespace CancelBudget

def also := 2305843009213693952
def reported := 4611686018427387904
def limit := 18446744073709551616

inductive Packet where
  | wait (token : Fin also)
  | extra (token : Fin also)
  | report (word : Fin limit)
  deriving DecidableEq, Repr

def wire : Packet → Nat
  | .wait i => i.val
  | .extra i => also + i.val
  | .report n => reported + n.val % reported

def amount : Packet → Nat
  | .report n => n.val % reported
  | _ => 0

def plain : Packet → Bool
  | .wait _ => true
  | _ => false

theorem encoding (p : Packet) :
    wire p < limit ∧ (wire p < also ↔ plain p = true) ∧
    (if wire p ≥ reported then wire p - reported else 0) = amount p ∧
    (wire p ≥ reported ↔ ∃ v, p = .report v) := by
  cases p with
  | wait i | extra i =>
    have h := i.isLt
    simp [wire,plain,amount,also,reported,limit] at *
    omega
  | report n =>
    have h := Nat.mod_lt n.val (show reported > 0 by decide)
    simp [wire,plain,amount,also,reported,limit] at *
    exact ⟨by omega,by omega,⟨n,rfl⟩⟩

-- A specification on prefixes counts adjacent pairs directly.
def pairs (previous : Bool) : List Packet → Nat
  | [] => 0
  | p :: rest => (if previous && plain p then 1 else 0) + pairs (plain p) rest

def total (ps : List Packet) : Nat := (ps.map amount).sum

structure Counter where
  previous : Bool
  told : Nat
  sum : Nat
  deriving Repr, DecidableEq

def fresh : Counter := ⟨false,0,0⟩

def Open (c : Counter) : Prop := c.told < 2 ∧ c.sum < limit

def measure (c : Counter) (ps : List Packet) : Counter :=
  ⟨(ps.getLast?.map plain).getD c.previous, c.told + pairs c.previous ps, c.sum + total ps⟩

def tick (c : Counter) (word : Nat) : Counter :=
  if word ≥ reported then ⟨false,c.told,c.sum + (word - reported)⟩
  else if word < also then ⟨true,c.told + (if c.previous then 1 else 0),c.sum⟩
  else ⟨false,c.told,c.sum⟩

theorem tick_spec (c : Counter) (p : Packet) :
    tick c (wire p) = ⟨plain p,c.told + (if c.previous && plain p then 1 else 0),
      c.sum + amount p⟩ := by
  obtain ⟨_,w,h,_⟩ := encoding p
  unfold tick
  split <;> rename_i ge
  · have no : plain p = false := by
      have : ¬ wire p < also := by unfold reported at ge; unfold also; omega
      exact Bool.eq_false_iff.mpr (mt w.mpr this)
    simp [ge] at h
    simp [no,h]
  · simp [ge] at h
    split <;> rename_i lt
    · simp [w.mp lt,← h]
    · have no := Bool.eq_false_iff.mpr (mt w.mpr lt)
      simp [no,← h]

theorem measure_nil (c : Counter) : measure c [] = c := by
  simp [measure,pairs,total]

theorem measure_step (c : Counter) (p : Packet) (ps : List Packet) :
    measure c (p :: ps) = measure (tick c (wire p)) ps := by
  rw [tick_spec]
  cases ps <;> simp [measure,total,pairs,Nat.add_assoc,List.getLast?_cons]

theorem measure_append (c : Counter) (xs ys : List Packet) :
    measure c (xs ++ ys) = measure (measure c xs) ys := by
  induction xs generalizing c with
  | nil => simp [measure_nil]
  | cons p ps ih => rw [List.cons_append,measure_step,measure_step c,ih]

inductive Answer where
  | done (sum : Nat)
  | pending (token : Nat)
  | overflow
  deriving DecidableEq, Repr

structure Outcome where
  answer : Answer
  seen : List Packet
  rest : List Packet
  deriving DecidableEq, Repr

def loop (c : Counter) : List Packet → Outcome
  | [] => ⟨.done c.sum,[],[]⟩
  | p :: ps =>
    let next := tick c (wire p)
    if next.sum ≥ limit then ⟨.overflow,[p],ps⟩
    else if next.told = 2 then ⟨.pending (wire p),[p],ps⟩
    else
      let r := loop next ps
      ⟨r.answer,p :: r.seen,r.rest⟩

def run := loop fresh

-- No proper prefix already called for a return or a trap.
def Earlier (c : Counter) (ps : List Packet) : Prop :=
  ∀ a p b, ps = a ++ p :: b → Open (measure c a)

def Terminal (endAt : Counter) (r : Outcome) : Prop :=
  match r.answer with
  | .done n => Open endAt ∧ n = endAt.sum ∧ r.rest = []
  | .pending t => endAt.told = 2 ∧ endAt.sum < limit ∧
      ∃ k, r.seen.getLast? = some (.wait k) ∧ k.val = t
  | .overflow => endAt.told < 2 ∧ endAt.sum ≥ limit ∧
      ∃ n, r.seen.getLast? = some (.report n)

structure Correct (c : Counter) (input : List Packet) (r : Outcome) : Prop where
  partition : input = r.seen ++ r.rest
  first : Earlier c r.seen
  terminal : Terminal (measure c r.seen) r

theorem earlier_cons {c : Counter} {p : Packet} {ps : List Packet}
    (ready : Open c) (prev : Earlier (tick c (wire p)) ps) : Earlier c (p :: ps) := by
  intro a q b eq
  cases a with
  | nil => simpa [measure_nil]
  | cons x xs =>
    obtain ⟨rfl,h⟩ := List.cons.inj eq
    rw [measure_step]
    exact prev xs q b h

theorem carry (p : Packet) (c : Counter) (r : Outcome)
    (done : Terminal c r) : Terminal c ⟨r.answer,p :: r.seen,r.rest⟩ := by
  obtain ⟨a,ps,rest⟩ := r
  cases a <;> cases ps <;> simp_all [Terminal,List.getLast?_cons]

theorem overflow_step {c : Counter} {p : Packet} (ready : Open c)
    (h : (tick c (wire p)).sum ≥ limit) :
    (tick c (wire p)).told < 2 ∧ ∃ n, p = .report n := by
  rw [tick_spec] at *
  cases p <;> simp [amount,plain,Open] at *
  all_goals first | omega | exact ⟨ready.1,_,rfl⟩

theorem wait_step {c : Counter} {p : Packet} (ready : Open c)
    (h : (tick c (wire p)).told = 2) :
    ∃ t, p = .wait t := by
  rw [tick_spec] at h
  cases p <;> simp [plain,Open] at *
  all_goals first | omega | exact ⟨_,rfl⟩

theorem continue_step {c : Counter} {p : Packet} (ready : Open c)
    (low : ¬ (tick c (wire p)).sum ≥ limit)
    (few : (tick c (wire p)).told ≠ 2) : Open (tick c (wire p)) := by
  rw [tick_spec] at low few ⊢
  simp only [Open] at *
  cases v : (c.previous && plain p) <;> simp [v] at few ⊢ <;> omega

theorem sound {c : Counter} (ready : Open c) (ps : List Packet) :
    Correct c ps (loop c ps) := by
  induction ps generalizing c with
  | nil =>
    simp [loop]
    exact ⟨rfl,by simp [Earlier],by simp [Terminal,measure_nil,ready]⟩
  | cons p ps ih =>
    have one : Earlier c [p] := earlier_cons ready (by simp [Earlier])
    rw [loop]
    dsimp
    split
    · next huge =>
      obtain ⟨ok,n,eq⟩ := overflow_step ready huge
      refine ⟨rfl,one,?_⟩
      simp only [Terminal,measure_step,measure_nil]
      exact ⟨ok,huge,n,by simp [eq]⟩
    · next low =>
      split
      · next enough =>
        obtain ⟨k,eq⟩ := wait_step ready enough
        refine ⟨rfl,one,?_⟩
        simp only [Terminal,measure_step,measure_nil]
        exact ⟨enough,Nat.lt_of_not_ge low,k,by simp [eq],by simp [eq,wire]⟩
      · next few =>
        have later := ih (continue_step ready low few)
        refine ⟨?_,earlier_cons ready later.first,?_⟩
        · exact congrArg (List.cons p) later.partition
        · rw [measure_step]
          exact carry p _ _ later.terminal

theorem checked (ps : List Packet) : Correct fresh ps (run ps) :=
  sound (by unfold Open fresh; decide) ps

theorem final_if_open {c : Counter} {r : Outcome} (done : Terminal c r)
    (low : Open c) : r.rest = [] := by
  unfold Terminal at done
  split at done
  · exact done.2.2
  · have := low.1; have := done.1; omega
  · have := low.2; have := done.2.1; omega

theorem cut {c : Counter} {ps : List Packet} {a b : Outcome}
    (one : Correct c ps a) (two : Correct c ps b) (extra : List Packet)
    (more : b.seen = a.seen ++ extra) (remaining : a.rest = extra ++ b.rest) :
    a.seen = b.seen ∧ a.rest = b.rest := by
  cases extra with
  | nil => simp_all
  | cons p xs =>
    have openEnd := two.first a.seen p xs more
    have nil := final_if_open one.terminal openEnd
    simp [nil] at remaining

theorem answers {c : Counter} {a b : Outcome}
    (left : Terminal c a) (right : Terminal c b) (same : a.seen = b.seen) :
    a.answer = b.answer := by
  unfold Terminal at left right
  unfold Open at *
  split at left <;> split at right <;> grind

theorem unique {c : Counter} {ps : List Packet} {a b : Outcome}
    (one : Correct c ps a) (two : Correct c ps b) : a = b := by
  have cuts : a.seen = b.seen ∧ a.rest = b.rest := by
    have eq := one.partition.symm.trans two.partition
    rcases List.append_eq_append_iff.mp eq with ⟨xs,h,k⟩ | ⟨ys,h,k⟩
    · exact cut one two xs h k
    · obtain ⟨m,n⟩ := cut two one ys h k
      exact ⟨m.symm,n.symm⟩
  obtain ⟨seen,rest⟩ := cuts
  have right := two.terminal
  rw [← seen] at right
  have answer := answers one.terminal right seen
  cases a; cases b; simp_all

def accepts (input : List Packet) (out : Outcome) : Bool :=
  decide (run input = out)

theorem accepts_iff (input : List Packet) (out : Outcome) :
    accepts input out = true ↔ Correct fresh input out := by
  rw [accepts,decide_eq_true_iff]
  constructor
  · rintro rfl
    exact checked input
  · exact unique (checked input)

-- Erasure of a method that pauses once for each remaining packet.
-- The task is waiting at an earlier pause when cancellation starts.
-- The value is held by the method through the complete sequence.
open View Suspension

def continuation : List Packet → Code
  | [] => .done
  | _ :: tail => .pause (continuation tail)

theorem method_checks (ps : List Packet) (ty : Fixed) :
    check true (continuation ps) ty = some ty := by
  induction ps <;> simp_all [check,continuation]

def respondMany (s : Site) (h : Heap) : Nat → Report → Option Report
  | 0, r => some r
  | n+1, r => (deliver s id h r).bind (respondMany s h n)

theorem preserves {s : Site} {b : Bool} {out : Fixed}
    (quiet : s.demand.nosuspend = true → b = false)
    (h : Heap) (n : Nat) {r : Report} (ready : Safe s b out r) :
    ∃ t, respondMany s h n r = some t ∧ Safe s b out t := by
  induction n generalizing r with
  | zero => exact ⟨r,rfl,ready⟩
  | succ n ih =>
    obtain ⟨t,one,valid⟩ := deliver_safe (ordinary b out) quiet ready h
    simpa [respondMany,one] using ih valid

theorem pauses_left {s : Site} {h : Heap} {l : Loan} {x : Value}
    (grant : permit s h = some l) (seen rest : List Packet)
    {r : Report} (waiting : r.1 = .waiting (continuation (seen ++ rest)) x) :
    ∃ t, respondMany s h seen.length r = some t ∧ t.1 = .waiting (continuation rest) x := by
  induction seen generalizing r with
  | nil => exact ⟨r,rfl,waiting⟩
  | cons p ps ih =>
    let next := (State.waiting (continuation (ps ++ rest)) x,r.2 ++ [.use h l,.pause])
    have first : deliver s id h r = some next := by
      simp [next,deliver,waiting,settle,respond,grant,eval,continuation,prepend]
    simpa [respondMany,first] using ih (r := next) rfl

theorem response_end {s : Site} {h : Heap} {l : Loan} {x : Value}
    (grant : permit s h = some l) (ps : List Packet)
    {r : Report} (waiting : r.1 = .waiting (continuation ps) x) :
    ∃ t, respondMany s h (ps.length + 1) r = some t ∧ t.1 = .returned x := by
  induction ps generalizing r with
  | nil =>
    exact ⟨(.returned x,r.2 ++ [.use h l,.cleanup s.token]), by
      simp [respondMany,deliver,waiting,settle,respond,grant,eval,continuation,finish,prepend],rfl⟩
  | cons p ps ih =>
    let next := (State.waiting (continuation ps) x,r.2 ++ [.use h l,.pause])
    have first : deliver s id h r = some next := by
      simp [next,deliver,waiting,settle,respond,grant,eval,continuation,prepend]
    rw [List.length_cons,respondMany, first]
    exact ih (r := next) rfl

def replies (r : Outcome) : Nat :=
  match r.answer with
  | .done _ => r.seen.length + 1
  | _ => r.seen.length

def after (x : Value) (r : Outcome) : State :=
  match r.answer with
  | .done _ => .returned x
  | _ => .waiting (continuation r.rest) x

def charge (s : Site) (a : Answer) : List Nat :=
  match a with
  | .done _ => [s.token]
  | _ => []

theorem faithful {s : Site} {h : Heap} {l : Loan} {x : Value}
    (grant : permit s h = some l) {ps : List Packet} {o : Outcome}
    (proof : Correct fresh ps o)
    {r : Report} (waiting : r.1 = .waiting (continuation ps) x) :
    ∃ t, respondMany s h (replies o) r = some t ∧ t.1 = after x o := by
  obtain ⟨partition,_,terminal⟩ := proof
  rw [partition] at waiting
  cases ans : o.answer with
  | done n =>
    simp [Terminal,ans] at terminal
    rw [terminal.2.2,List.append_nil] at waiting
    simpa [replies,after,ans] using response_end grant o.seen waiting
  | pending n | overflow =>
    simpa [replies,after,ans] using pauses_left grant o.seen o.rest waiting

theorem cancel_run {s : Site} {h : Heap} {l : Loan} {x : Value}
    {b : Bool} {out : Fixed} {r : Report} {ps : List Packet}
    (grant : permit s h = some l) (quiet : s.demand.nosuspend = true → b = false)
    (ready : Safe s b out r) (waiting : r.1 = .waiting (continuation ps) x) :
    ∃ t, respondMany s h (replies (run ps)) r = some t ∧ Safe s b out t ∧
      t.1 = after x (run ps) ∧ receipts t.2 = charge s (run ps).answer := by
  obtain ⟨t,steps,safe⟩ := preserves quiet h (replies (run ps)) ready
  obtain ⟨v,steps',state⟩ := faithful grant (checked ps) waiting
  rw [steps] at steps'
  obtain rfl := Option.some.inj steps'
  refine ⟨_,steps,safe,state,?_⟩
  rw [safe.cleanup,state]
  cases ans : (run ps).answer <;> simp [after,charge,expected,ans]

-- Progress for repeated cancellation of a finite stream. Each
-- unfinished call consumes at least one pause. Reports count only in
-- the call that steps past them. Overflow traps the requesting task.
theorem sum_split (ps : List Packet) :
    total ps = total (run ps).seen + total (run ps).rest := by
  have h := congrArg total (checked ps).partition
  simpa [total,List.sum_append] using h

theorem no_overflow (ps : List Packet) (small : total ps < limit) :
    (run ps).answer ≠ .overflow := by
  intro h
  have closed := (checked ps).terminal
  simp [Terminal,h,fresh,measure] at closed
  have := closed.2.1
  have := sum_split ps
  omega

theorem shorter (ps : List Packet) {k : Nat} (openCall : (run ps).answer = .pending k) :
    (run ps).rest.length < ps.length := by
  have done := (checked ps).terminal
  simp only [Terminal,openCall] at done
  obtain ⟨i,h,_⟩ := done.2.2
  have size := congrArg List.length (checked ps).partition
  rw [List.length_append] at size
  cases seen : (run ps).seen with
  | nil => simp [seen] at h
  | cons p xs => rw [seen,List.length_cons] at size; omega

inductive Series : List Packet → List Answer → Prop
  | ends {ps n} : (run ps).answer = .done n → Series ps [.done n]
  | again {ps k rest} : (run ps).answer = .pending k → Series (run ps).rest rest →
      Series ps (.pending k :: rest)

def attempts : Nat → List Packet → List Answer
  | 0, _ => []
  | n+1, ps =>
    match (run ps).answer with
    | .pending k => .pending k :: attempts n (run ps).rest
    | a => [a]

theorem eventually {fuel : Nat} {ps : List Packet} (small : total ps < limit)
    (enough : ps.length < fuel) : Series ps (attempts fuel ps) := by
  induction fuel generalizing ps with
  | zero => omega
  | succ fuel ih =>
    rw [attempts]
    cases a : (run ps).answer with
    | overflow => exact absurd a (no_overflow ps small)
    | done n => exact .ends a
    | pending k =>
      have := shorter ps a
      have := sum_split ps
      exact .again a (ih (by omega) (by omega))

theorem same {ps : List Packet} {a b : List Answer} (one : Series ps a) (two : Series ps b) :
    a = b := by
  induction one generalizing b with
  | ends eq => cases two <;> grind
  | again eq prev ih =>
    cases two with
    | ends done => grind
    | again pending rest =>
      have := ih rest
      grind

-- A successful trace specifies each prefix by its first stopping
-- point, with a fresh counter after every unfinished call.
inductive Trace : List Packet → List Answer → Prop
  | ends {ps r n} : Correct fresh ps r → r.answer = .done n → Trace ps [.done n]
  | again {ps r k rest} : Correct fresh ps r → r.answer = .pending k →
      Trace r.rest rest → Trace ps (.pending k :: rest)

theorem trace_iff {ps : List Packet} {xs : List Answer} :
    Trace ps xs ↔ Series ps xs := by
  constructor
  · intro h
    induction h with
    | @ends ps r n correct done =>
      obtain rfl := unique (checked ps) correct
      exact .ends done
    | @again ps r k rest correct pending _ ih =>
      obtain rfl := unique (checked ps) correct
      exact .again pending ih
  · intro h
    induction h with
    | ends done => exact .ends (checked _) done
    | again pending _ ih => exact .again (checked _) pending ih

theorem bounded {fuel : Nat} {ps : List Packet} {xs : List Answer}
    (enough : ps.length < fuel) (valid : Series ps xs) :
    attempts fuel ps = xs ∧ Answer.overflow ∉ xs := by
  induction valid generalizing fuel with
  | ends done =>
    cases fuel with
    | zero => omega
    | succ n => simp [attempts,done]
  | @again ps k rest pending _ ih =>
    cases fuel with
    | zero => omega
    | succ n =>
      have := shorter ps pending
      obtain ⟨eq,safe⟩ := ih (fuel := n) (by omega)
      simp [attempts,pending,eq,safe]

theorem completes {fuel : Nat} {ps : List Packet} (enough : ps.length < fuel)
    (fits : Answer.overflow ∉ attempts fuel ps) : Series ps (attempts fuel ps) := by
  induction fuel generalizing ps with
  | zero => omega
  | succ n ih =>
    rw [attempts] at fits ⊢
    cases e : (run ps).answer with
    | done k => exact .ends e
    | overflow => simp [e] at fits
    | pending k =>
      simp [e] at fits
      have := shorter ps e
      exact .again e (ih (by omega) fits)

theorem trace_check {fuel : Nat} {ps : List Packet} {xs : List Answer}
    (enough : ps.length < fuel) :
    attempts fuel ps = xs ∧ Answer.overflow ∉ xs ↔ Trace ps xs := by
  rw [trace_iff]
  constructor
  · rintro ⟨rfl,fits⟩
    exact completes enough fits
  · exact bounded enough

-- Each call uses the number of replies determined by the prefix
-- that the controller consumed. Only a pending wait permits a retry.
def request (s : Site) (h : Heap) : Nat → List Packet → Report → Option Report
  | 0, _, r => some r
  | n+1, ps, r => do
    let next ← respondMany s h (replies (run ps)) r
    match (run ps).answer with
    | .pending _ => request s h n (run ps).rest next
    | _ => some next

theorem returned {s : Site} {h : Heap} {l : Loan} {x : Value}
    {b : Bool} {out : Fixed} {r : Report} {ps : List Packet} {fuel : Nat}
    (grant : permit s h = some l) (quiet : s.demand.nosuspend = true → b = false)
    (ready : Safe s b out r) (waiting : r.1 = .waiting (continuation ps) x)
    (enough : ps.length < fuel) (fits : Answer.overflow ∉ attempts fuel ps) :
    ∃ t, request s h fuel ps r = some t ∧ Safe s b out t ∧
      t.1 = .returned x ∧ receipts t.2 = [s.token] := by
  induction fuel generalizing ps r with
  | zero => omega
  | succ fuel ih =>
    obtain ⟨t,run',safe,state,paid⟩ := cancel_run grant quiet ready waiting
    rw [request,run']
    rw [attempts] at fits
    cases a : (run ps).answer with
    | overflow => simp [a] at fits
    | done n =>
      simp [after,a,charge] at state paid
      exact ⟨t,rfl,safe,state,paid⟩
    | pending k =>
      have := shorter ps a
      simp [after,a] at state fits
      exact ih safe state (by omega) fits

theorem dispatched_series {s : Site} {env : Catalog} {h : Heap} {l : Loan}
    {x : Value} {item : Nat} {out : Fixed} {ps : List Packet}
    (grant : permit s h = some l)
    (choice : select s env h x item out = some (.pause (continuation ps)))
    (fits : Answer.overflow ∉ attempts (ps.length+1) ps) :
    env.body s.handle.witness.owner s.interface s.slot = some (.pause (continuation ps)) ∧
    s.demand.nosuspend = false ∧ shape x = out ∧ Series ps (attempts (ps.length+1) ps) ∧
    ∃ r t, start s env h x item out [] = some r ∧
      request s h (ps.length+1) ps r = some t ∧ Safe s true out t ∧
      t.1 = .returned x ∧ receipts t.2 = [s.token] := by
  obtain ⟨body,m,_,quiet,runs,_⟩ := dispatched grant choice
  obtain ⟨r,first,ok⟩ := runs []
  have state : r.1 = .waiting (continuation ps) x := by
    simp [start,grant,choice,eval,respond,prepend] at first
    rw [← first]
  have paused : m.suspends = true ∧ check m.suspends (continuation ps) (shape x) = some out := by
    have := ok.state
    rwa [state,normalized] at this
  have allow : s.demand.nosuspend = false := by
    have := paused.1
    grind
  have shapeOK : shape x = out := by
    have := paused.2
    simpa [paused.1,method_checks] using this
  obtain ⟨t,steps,last,endAt,once⟩ := returned grant quiet ok state (Nat.lt_succ_self _) fits
  rw [paused.1] at last
  exact ⟨body,allow,shapeOK,completes (Nat.lt_succ_self _) fits,r,t,first,steps,last,endAt,once⟩

-- A method table must retain the tokens, not merely a count of
-- pauses. Distinct methods can have identical code after erasure.
inductive Body where
  | immediate (code : Code)
  | sequence (first : Packet) (rest : List Packet)
  deriving DecidableEq, Repr

def erase : Body → Code
  | .immediate code => code
  | .sequence _ ps => .pause (continuation ps)

structure Methods where
  signature : Interface → Option (List Method)
  implementation : Nat → Interface → Nat → Option Body

def catalog (d : Methods) : Catalog :=
  ⟨d.signature, fun owner i slot => (d.implementation owner i slot).map erase⟩

def selected (d : Methods) (s : Site) : Option Body :=
  d.implementation s.handle.witness.owner s.interface s.slot

-- The transcript retains the selected nominal head even if another
-- body erases to identical instructions and produces the same tokens.
structure Entry where
  owner : Nat
  head : Interface
  signatures : List Method
  slot : Nat
  input : Fixed
  output : Fixed
  item : Nat
  deriving DecidableEq

def entry (s : Site) (x : Value) (item : Nat) (out : Fixed) : Entry :=
  ⟨s.handle.witness.owner,s.interface,s.handle.witness.entries,s.slot,shape x,out,item⟩

structure Record where
  entry : Entry
  loan : Loan
  first : Packet
  rest : List Packet
  answers : List Answer
  deriving DecidableEq

-- A report can overflow a single call. Splitting a larger sum
-- across two calls can still succeed.
def validate (d : Methods) (s : Site) (h : Heap) (x : Value) (item : Nat)
    (out : Fixed) (r : Record) : Bool :=
  decide (r.entry = entry s x item out ∧ permit s h = some r.loan ∧
    selected d s = some (.sequence r.first r.rest) ∧
    select s (catalog d) h x item out = some (.pause (continuation r.rest)) ∧
    attempts (r.rest.length+1) r.rest = r.answers ∧ Answer.overflow ∉ r.answers)

theorem validates {d : Methods} {s : Site} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {r : Record} :
    validate d s h x item out r = true ↔
    r.entry = entry s x item out ∧
    Permissions.admissible s.table h s.handle s.interface s.slot s.demand r.loan ∧
    selected d s = some (.sequence r.first r.rest) ∧
    select s (catalog d) h x item out = some (.pause (continuation r.rest)) ∧
    Trace r.rest r.answers := by
  rw [validate,decide_eq_true_iff,permit,Permissions.authorize_iff,
    trace_check (Nat.lt_succ_self _)]

theorem verified {d : Methods} {s : Site} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {r : Record} (ok : validate d s h x item out r = true) :
    selected d s = some (.sequence r.first r.rest) ∧
    s.handle.witness.interface = s.interface ∧ r.loan = s.handle.loan ∧
    s.demand.nosuspend = false ∧ shape x = out ∧ Trace r.rest r.answers ∧
    ∃ first last, start s (catalog d) h x item out [] = some first ∧
      request s h (r.rest.length + 1) r.rest first = some last ∧
      Safe s true out last ∧ last.1 = .returned x ∧ receipts last.2 = [s.token] := by
  obtain ⟨_,auth,pick,choice,series⟩ := validates.mp ok
  obtain ⟨eq,fits⟩ := (trace_check (Nat.lt_succ_self _)).mpr series
  rw [← eq] at fits
  have grant : permit s h = some r.loan := Permissions.authorize_iff.mpr auth
  obtain ⟨_,may,shapeOut,_,runs⟩ := dispatched_series grant choice fits
  exact ⟨pick,auth.2.2.2.1,auth.1,may,shapeOut,series,runs⟩

theorem exact_entry {d : Methods} {s : Site} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {r : Record} (ok : validate d s h x item out r = true) :
    r.entry = entry s x item out ∧
    d.implementation r.entry.owner r.entry.head r.entry.slot =
      some (.sequence r.first r.rest) ∧
    r.entry.head = s.handle.witness.interface ∧ r.entry.output = r.entry.input := by
  have key := (validates.mp ok).1
  obtain ⟨body,iface,_,_,shapeOut,_⟩ := verified ok
  rw [key]
  exact ⟨rfl,body,iface.symm,shapeOut.symm⟩

-- A record cannot be replayed at a different entry. This also
-- applies when the two entries issue identical packet streams.
theorem entry_unique {d e : Methods} {s t : Site} {h k : Heap} {x y : Value}
    {i j : Nat} {a b : Fixed} {r : Record}
    (one : validate d s h x i a r = true) (two : validate e t k y j b r = true) :
    s.handle.witness.owner = t.handle.witness.owner ∧
    s.interface = t.interface ∧ s.handle.witness.entries = t.handle.witness.entries ∧
    s.slot = t.slot ∧ shape x = shape y ∧ a = b ∧ i = j ∧ s.handle.loan = t.handle.loan := by
  have eq := (exact_entry one).1.symm.trans (exact_entry two).1
  have sameLoan := (verified one).2.2.1.symm.trans (verified two).2.2.1
  simpa only [entry,Entry.mk.injEq,← and_assoc] using And.intro eq sameLoan

theorem record_unique {d : Methods} {s : Site} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {r t : Record} (one : validate d s h x item out r = true)
    (two : validate d s h x item out t = true) : r = t := by
  rw [validate,decide_eq_true_iff] at one two
  cases r; cases t
  simp only at one two
  grind

end CancelBudget
