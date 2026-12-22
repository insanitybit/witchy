import Effects
import View

-- A method defines its own interface. The implementation must satisfy it
-- before a caller is entitled to rely on any of its promises.
namespace Permissions

inductive Event where
  | allocate | block | reenter | pause
  deriving DecidableEq, Repr

def events : List Event := [.allocate, .block, .reenter, .pause]

structure Guarantees where
  noalloc : Bool
  noblock : Bool
  noreentry : Bool
  nosuspend : Bool
  deriving DecidableEq, Repr

def excludes (g : Guarantees) : Event → Bool
  | .allocate => g.noalloc
  | .block => g.noblock
  | .reenter => g.noreentry
  | .pause => g.nosuspend

def accepts (demand declared : Guarantees) : Bool :=
  events.all fun e => !excludes demand e || excludes declared e

theorem accepts_iff {demand declared : Guarantees} :
    accepts demand declared = true ↔
      ∀ e, excludes demand e = true → excludes declared e = true := by
  simp only [accepts, List.all_eq_true, Bool.or_eq_true, Bool.not_eq_true']
  constructor
  · intro h e hd
    exact (h e (by cases e <;> simp [events])).resolve_left (by simp [hd])
  · intro h e _
    cases eq : excludes demand e
    · exact Or.inl rfl
    · exact Or.inr (h e eq)

def respects (g : Guarantees) (trace : List Event) : Prop :=
  ∀ e ∈ trace, excludes g e = false

theorem substitute {body : List Event} {caller method : Guarantees}
    (ok : accepts caller method = true) (checked : respects method body) :
    respects caller body := by
  intro e he
  cases eq : excludes caller e with
  | false => rfl
  | true => exact absurd (accepts_iff.mp ok e eq) (by simp [checked e he])

-- One obligation for each possible method call. Resolution can change
-- the receiver and substitute its arguments. It cannot inspect a hidden
-- body to discharge a demand the declaration does not promise.
def permission (g : Guarantees) (e : Event) : Effects.Summary :=
  ⟨!excludes g e, []⟩

theorem forwarding (resolve : Effects.Dependency → Guarantees)
    (s : Effects.Summary) (e : Event) (env : Effects.Dependency → Bool) :
    Effects.possible (Effects.apply (fun d => permission (resolve d) e) s) env =
      Effects.possible s (fun d => !excludes (resolve d) e) := by
  rw [Effects.substitution]
  simp [permission, Effects.possible]

structure Signature where
  receiver : View.Method
  bounds : Guarantees

abbrev Table := View.Interface → Nat → Option Signature

def admissible (table : Table) (heap : View.Heap) (v : View.Handle)
    (i : View.Interface) (slot : Nat) (caller : Guarantees) (l : View.Loan) : Prop :=
  l = v.loan ∧ heap l.slot = some (l.generation, v.witness.owner, l.unique) ∧
  v.witness.authority = false ∧ v.witness.interface = i ∧
  ∃ entry, table i slot = some entry ∧ v.witness.entries[slot]? = some entry.receiver ∧
    (entry.receiver.unique = true → l.unique = true) ∧
    entry.bounds.nosuspend = !entry.receiver.suspends ∧
    ∀ e, excludes caller e = true → excludes entry.bounds e = true

def authorize (table : Table) (heap : View.Heap) (v : View.Handle)
    (i : View.Interface) (slot : Nat) (caller : Guarantees) : Option View.Loan :=
  match table i slot with
  | none => none
  | some entry =>
    if v.witness.entries[slot]? = some entry.receiver ∧
      entry.bounds.nosuspend = !entry.receiver.suspends ∧ accepts caller entry.bounds then
      View.call heap v i slot caller.nosuspend
    else none

theorem authorize_iff {table : Table} {heap : View.Heap} {v : View.Handle}
    {i : View.Interface} {slot : Nat} {caller : Guarantees} {l : View.Loan} :
    authorize table heap v i slot caller = some l ↔ admissible table heap v i slot caller l := by
  constructor
  · intro ok
    cases pick : table i slot with
    | none => simp [authorize, pick] at ok
    | some entry =>
      simp only [authorize, pick] at ok
      split at ok
      · rename_i h
        obtain ⟨same,live,auth,eq,m,hit,u,_⟩ := View.authorized _ _ _ _ _ _ ok
        have ident := Option.some.inj (hit.symm.trans h.1)
        subst m
        exact ⟨same,live,auth,eq,entry,pick,h.1,u,h.2.1,accepts_iff.mp h.2.2⟩
      · contradiction
  · rintro ⟨rfl,live,auth,rfl,entry,pick,hit,u,quiet,respectsAll⟩
    have ok := accepts_iff.mpr respectsAll
    have pause : caller.nosuspend = true → entry.receiver.suspends = false := by
      intro h
      have q : entry.bounds.nosuspend = true := respectsAll .pause h
      simp [quiet] at q
      exact q
    simp [authorize,pick,hit,quiet,ok,View.call,View.valid,live,auth]
    grind

theorem authorized {table : Table} {heap : View.Heap} {v : View.Handle}
    {i : View.Interface} {slot : Nat} {caller : Guarantees} {l : View.Loan}
    (ok : authorize table heap v i slot caller = some l) :
    l = v.loan ∧ heap l.slot = some (l.generation, v.witness.owner, l.unique) ∧
    v.witness.authority = false ∧ v.witness.interface = i ∧
    ∃ entry, table i slot = some entry ∧ v.witness.entries[slot]? = some entry.receiver ∧
      (entry.receiver.unique = true → l.unique = true) ∧
      (caller.nosuspend = true → entry.receiver.suspends = false) ∧
      ∀ trace, respects entry.bounds trace → respects caller trace := by
  obtain ⟨same,live,auth,eq,entry,pick,hit,u,quiet,all⟩ := authorize_iff.mp ok
  refine ⟨same,live,auth,eq,entry,pick,hit,u,?_,fun _ checked => substitute (accepts_iff.mpr all) checked⟩
  intro h
  have q : entry.bounds.nosuspend = true := all .pause h
  simpa [quiet] using q

theorem stale (table : Table) (heap : View.Heap) (v : View.Handle) (i : View.Interface)
    (slot : Nat) (caller : Guarantees) (gone : heap v.loan.slot = none) :
    authorize table heap v i slot caller = none := by
  simp [authorize, View.stale heap v i slot caller.nosuspend gone]
  split <;> simp

theorem inconsistent (table : Table) (heap : View.Heap) (v : View.Handle) (i : View.Interface)
    (slot : Nat) (caller : Guarantees) (entry : Signature)
    (pick : table i slot = some entry) (bad : entry.bounds.nosuspend = entry.receiver.suspends) :
    authorize table heap v i slot caller = none := by
  simp [authorize,pick,bad]

def mask (n : Nat) (quiet : Bool) : Guarantees :=
  ⟨n.testBit 0, n.testBit 1, n.testBit 2, quiet⟩

def grid (seed : Nat) : String :=
  let id : View.Interface := ⟨5, [], []⟩
  let mixed := seed / 64 % 4 == 3
  let bounds := mask seed (seed < 256)
  let entry : Signature := ⟨⟨false, !bounds.nosuspend⟩, bounds⟩
  let table : Table := fun i k => if i = id ∧ k = 1 then some entry else none
  let heap : View.Heap := fun k => if k = 2 then some (9, 3, false) else none
  let view : View.Handle := ⟨⟨2, 9, false⟩, ⟨3, id, [⟨mixed,true⟩, entry.receiver], false⟩⟩
  let caller := mask (seed / 8) true
  match authorize table heap view id 1 caller with
  | none => "reject"
  | some _ =>
    let dependency : Effects.Dependency := ⟨0, "ask", []⟩
    let route : Effects.Summary := ⟨false, [dependency]⟩
    let report := events.map fun e =>
      let method := permission bounds e
      let summary := match seed / 64 % 4 with
        | 1 | 2 => Effects.apply (fun _ => method) route
        | _ => method
      if Effects.possible summary (fun _ => true) then "0" else "1"
    "accept " ++ String.join report

def printGrid : IO Unit := do
  for seed in [:512] do IO.println s!"permission-v1 {seed} {grid seed}"

end Permissions
