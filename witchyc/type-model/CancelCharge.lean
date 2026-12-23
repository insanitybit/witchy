import CancelBudget

/- A caller may report a final value after the handler returns.
   Earlier failed attempts to cancel lose their partial sums.
   The caller's report is added to the last attempt alone. -/
namespace CancelBudget

def addReport (v : Fin limit) : Answer → Answer
  | .done n =>
    let sum := n + amount (.report v)
    if sum ≥ limit then .overflow else .done sum
  | a => a

def extend (v : Fin limit) (r : Outcome) : Outcome :=
  match r.answer with
  | .done n => ⟨addReport v (.done n), r.seen ++ [.report v], []⟩
  | a => ⟨a, r.seen, r.rest ++ [.report v]⟩

theorem seen_extend (p : Packet) (v : Fin limit) (r : Outcome) :
    extend v ⟨r.answer,p :: r.seen,r.rest⟩ =
      ⟨(extend v r).answer,p :: (extend v r).seen,(extend v r).rest⟩ := by
  obtain ⟨a,seen,rest⟩ := r
  cases a <;> rfl

theorem extend_step {c : Counter} (ready : Open c) (ps : List Packet) (v : Fin limit) :
    loop c (ps ++ [.report v]) = extend v (loop c ps) := by
  induction ps generalizing c with
  | nil =>
    simp only [List.nil_append,loop,tick_spec,plain,Bool.and_false,Bool.false_eq_true,
      ↓reduceIte,Nat.add_zero,extend,addReport]
    split
    · simp
    · have := ready.1
      simp [show c.told ≠ 2 by omega]
  | cons p ps ih =>
    rw [List.cons_append,loop,loop]
    dsimp only
    split
    · rfl
    next small =>
      split
      · rfl
      next few =>
        rw [ih (continue_step ready small few),seen_extend]

theorem extend_run (ps : List Packet) (v : Fin limit) :
    run (ps ++ [.report v]) = extend v (run ps) :=
  extend_step (by simp [Open,fresh,limit] : Open fresh) ps v

theorem extend_series {ps : List Packet} {as : List Answer} (valid : Series ps as)
    (v : Fin limit) (fits : Answer.overflow ∉ as.map (addReport v)) :
    Series (ps ++ [.report v]) (as.map (addReport v)) := by
  induction valid with
  | @ends ps n done =>
    have ok : ¬ n + amount (.report v) ≥ limit := by
      intro tooLarge
      simp [addReport,tooLarge] at fits
    simp only [List.map_cons,List.map_nil,addReport,ite_eq_right ok]
    apply Series.ends
    simp [extend_run,extend,done,addReport,ok]
  | @again ps k rest wait next ih =>
    simp only [List.map_cons,addReport]
    apply Series.again
    · simp [extend_run,extend,wait]
    · have tail : Answer.overflow ∉ rest.map (addReport v) := by
        intro member
        exact fits (List.mem_cons_of_mem _ member)
      simpa [extend_run,extend,wait] using ih tail


open View Suspension

-- Printing the initial token, each cancellation result, then the
-- result of cancelling a finished task. Overflow is a trap.
def line : Answer → Option Nat
  | .pending n | .done n => some n
  | .overflow => none

def transcript (first : Packet) (as : List Answer) : Option (List Nat) := do
  let lines ← as.mapM line
  return wire first :: (lines ++ [0])

def observe (d : Methods) (s : Site) (h : Heap) (x : Value) (item : Nat)
    (out : Fixed) (r : Record) (v : Fin limit) : Option (List Nat) := do
  guard (validate d s h x item out r)
  guard (Answer.overflow ∉ r.answers.map (addReport v))
  transcript r.first (r.answers.map (addReport v))

theorem observe_sound {d : Methods} {s : Site} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {r : Record} {v : Fin limit} {lines : List Nat}
    (ok : observe d s h x item out r v = some lines) :
    selected d s = some (.sequence r.first r.rest) ∧
    s.handle.witness.interface = s.interface ∧ r.loan = s.handle.loan ∧
    s.demand.nosuspend = false ∧ shape x = out ∧
    (∃ first last, start s (catalog d) h x item out [] = some first ∧
      request s h (r.rest.length + 1) r.rest first = some last ∧
      Safe s true out last ∧ last.1 = .returned x ∧ receipts last.2 = [s.token]) ∧
    Trace (r.rest ++ [.report v]) (r.answers.map (addReport v)) ∧
    transcript r.first (r.answers.map (addReport v)) = some lines := by
  simp [observe, Option.bind_eq_some_iff,guard] at ok
  obtain ⟨yes,fits,shown⟩ := ok
  obtain ⟨pick,iface,loan,eff,res,valid,safe⟩ := verified yes
  have extended := extend_series (trace_iff.mp valid) v (by simpa using fits)
  exact ⟨pick,iface,loan,eff,res,safe,trace_iff.mpr extended,shown⟩

theorem observe_unique {d : Methods} {s : Site} {h : Heap} {x : Value} {item : Nat}
    {out : Fixed} {r t : Record} {v : Fin limit} {a b : List Nat}
    (one : observe d s h x item out r v = some a)
    (two : observe d s h x item out t v = some b) : r = t ∧ a = b := by
  have valid : ∀ {q ys}, observe d s h x item out q v = some ys →
      validate d s h x item out q = true := by
    intro q ys ok
    simp [observe,Option.bind_eq_some_iff,guard] at ok
    exact ok.1
  have := record_unique (valid one) (valid two)
  subst t
  exact ⟨rfl,Option.some.inj (one.symm.trans two)⟩

end CancelBudget
