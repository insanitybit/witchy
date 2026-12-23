import Permissions

/- A finite graph of types after resolving names and defaults. Each
   node denotes a definition, an argument in its own binder, or an
   application. Reference and box edges carry authority but leave
   the movement of the wrapper independent of its contents. -/
namespace Payload

inductive Mark where
  | authority
  | fixed
  | stores (slot : Nat)
  | same (slot : Nat)
  deriving DecidableEq, Repr

structure Fact where
  owner : Nat
  mark : Mark
  deriving DecidableEq, Repr

inductive Route where
  | alias
  | storage
  | apply
  deriving DecidableEq, Repr

def pass : Route → Mark → Bool
  | .alias, _ => true
  | .storage, .authority | .storage, .stores _ => true
  | .apply, .authority | .apply, .fixed => true
  | _, _ => false

def formal (i : Nat) : Mark → Mark
  | .authority | .stores _ => .stores i
  | .fixed | .same _ => .same i

inductive Edge where
  | base (fact : Fact)
  | via (route : Route) (owner src : Nat)
  | bind (owner body slot arg : Nat)
  deriving DecidableEq, Repr

abbrev Graph := List Edge
abbrev Facts := List Fact

/- Only finite derivations count. An unseeded cycle supplies
   neither authority nor a dependency on a formal input. -/
inductive Has (g : Graph) : Fact → Prop where
  | base {f : Fact} (seed : Edge.base f ∈ g) : Has g f
  | via {r : Route} {a b : Nat} {m : Mark} (edge : Edge.via r a b ∈ g) (allows : pass r m = true)
      (source : Has g ⟨b,m⟩) : Has g ⟨a,m⟩
  | bind {a b i x : Nat} {m : Mark} (edge : Edge.bind a b i x ∈ g)
      (input : Has g ⟨b,formal i m⟩) (actual : Has g ⟨x,m⟩) : Has g ⟨a,m⟩

def push (fs : Facts) : Edge → Facts
  | .base f => [f]
  | .via r a b =>
    (fs.filter fun f => f.owner == b && pass r f.mark).map fun f => ⟨a,f.mark⟩
  | .bind a b i x =>
    (fs.filter fun f => f.owner == x && decide (Fact.mk b (formal i f.mark) ∈ fs)).map fun f => ⟨a,f.mark⟩

def step (g : Graph) (fs : Facts) : Facts :=
  (fs ++ g.flatMap (push fs)).eraseDups

theorem grows {g : Graph} {fs : Facts} : fs ⊆ step g fs := by
  intro f hf
  simp [step,hf]

theorem emitted {e : Edge} {g : Graph} {fs : Facts} {f : Fact}
    (edge : e ∈ g) (out : f ∈ push fs e) : f ∈ step g fs := by
  simp only [step,List.mem_eraseDups,List.mem_append,List.mem_flatMap]
  exact .inr ⟨e,edge,out⟩

def Sound (g : Graph) (fs : Facts) := ∀ f ∈ fs, Has g f

theorem preserves {g : Graph} {fs : Facts} (prior : Sound g fs) : Sound g (step g fs) := by
  intro f hf
  simp only [step,List.mem_eraseDups,List.mem_append,List.mem_flatMap] at hf
  rcases hf with kept | ⟨e,edge,out⟩
  · exact prior _ kept
  cases e with
  | base k =>
    simp [push] at out
    subst f
    exact .base edge
  | via r a b =>
    simp only [push,List.mem_map,List.mem_filter,Bool.and_eq_true,beq_iff_eq] at out
    obtain ⟨⟨owner,m⟩,⟨fact,same,ok⟩,rfl⟩ := out
    change owner = b at same
    subst owner
    exact .via edge ok (prior _ fact)
  | bind a b i x =>
    simp only [push,List.mem_map,List.mem_filter,Bool.and_eq_true,beq_iff_eq,decide_eq_true_eq] at out
    obtain ⟨⟨owner,m⟩,⟨fact,same,arg⟩,rfl⟩ := out
    change owner = x at same
    subst owner
    exact .bind edge (prior _ arg) (prior _ fact)

theorem complete {g : Graph} {fs : Facts} (closed : step g fs ⊆ fs)
    {f : Fact} (cert : Has g f) : f ∈ fs := by
  induction cert with
  | base h => exact closed (emitted h (by simp [push]))
  | @via r a b m h ok _ before =>
    apply closed
    apply emitted h
    apply List.mem_map.mpr
    exact ⟨⟨b,m⟩,List.mem_filter.mpr ⟨before,by simp [ok]⟩,rfl⟩
  | @bind a b i x m edge _ _ input actual =>
    apply closed
    apply emitted edge
    apply List.mem_map.mpr
    exact ⟨⟨x,m⟩,List.mem_filter.mpr ⟨actual,by simp [input]⟩,rfl⟩

def Edge.owner : Edge → Nat
  | .base f => f.owner
  | .via _ a _ | .bind a _ _ _ => a

/-- An upper bound established from the graph, including cyclic input.
    No step can introduce a new kind of mark or a fresh owner. -/
def space (g : Graph) : Facts :=
  g.flatMap fun e => g.filterMap fun
    | .base f => some ⟨e.owner,f.mark⟩
    | _ => none

theorem origins {g : Graph} {f : Fact} (h : Has g f) :
    (∃ e ∈ g, e.owner = f.owner) ∧ ∃ t, Edge.base ⟨t,f.mark⟩ ∈ g := by
  induction h with
  | @base f edge => exact ⟨⟨_,edge,rfl⟩,f.owner,edge⟩
  | via edge _ _ ih => exact ⟨⟨_,edge,rfl⟩,ih.2⟩
  | bind edge _ _ _ actual => exact ⟨⟨_,edge,rfl⟩,actual.2⟩

theorem bounded {g : Graph} {f : Fact} (h : Has g f) : f ∈ space g := by
  obtain ⟨⟨e,edge,ho⟩,n,seed⟩ := origins h
  apply List.mem_flatMap.mpr
  refine ⟨e,edge,List.mem_filterMap.mpr ⟨_,seed,?_⟩⟩
  simp [ho]

def missing (g : Graph) (fs : Facts) :=
  (space g).filter (fun f => decide (f ∉ fs))

theorem missing_iff {g : Graph} {fs : Facts} {f : Fact} :
    f ∈ missing g fs ↔ f ∈ space g ∧ f ∉ fs := by
  simp [missing]

theorem shrink {g : Graph} {fs : Facts} (prior : Sound g fs) (openStep : ¬step g fs ⊆ fs) :
    (missing g (step g fs)).length < (missing g fs).length := by
  have incl : (missing g (step g fs)).Sublist (missing g fs) := by
    have twice : missing g (step g fs) = (missing g fs).filter (fun f => decide (f ∉ step g fs)) := by
      unfold missing
      rw [List.filter_filter]
      apply congrArg (fun p => (space g).filter p)
      funext f
      apply Bool.eq_iff_iff.mpr
      simp only [decide_eq_true_eq,Bool.and_eq_true]
      exact ⟨fun h => ⟨h,fun h₀ => h (grows h₀)⟩,fun h => h.1⟩
    rw [twice]
    exact List.filter_sublist
  have le := incl.length_le
  apply Nat.lt_of_le_of_ne le
  intro same
  have eq := incl.eq_of_length same
  apply openStep
  intro f member
  apply Classical.byContradiction
  intro absent
  have one : f ∈ missing g fs := missing_iff.mpr ⟨bounded (preserves prior _ member),absent⟩
  rw [← eq] at one
  exact (missing_iff.mp one).2 member

def run (g : Graph) : Nat → Facts → Facts
  | 0, fs => fs
  | n+1, fs =>
    let more := step g fs
    if more.all fun f => decide (f ∈ fs) then fs else run g n more

theorem settles {g : Graph} {fuel : Nat} {fs : Facts} (prior : Sound g fs)
    (enough : (missing g fs).length ≤ fuel) :
    Sound g (run g fuel fs) ∧ step g (run g fuel fs) ⊆ run g fuel fs := by
  induction fuel generalizing fs with
  | zero =>
    refine ⟨prior,?_⟩
    change step g fs ⊆ fs
    apply Classical.byContradiction
    intro still
    have := shrink prior still
    omega
  | succ n ih =>
    simp only [run,List.all_eq_true,decide_eq_true_eq]
    split
    next closed => exact ⟨prior,fun _ h => closed _ h⟩
    next still =>
      have decrease := shrink prior (fun sub => still (fun _ h => sub h))
      exact ih (preserves prior) (by omega)

def summary (g : Graph) : Facts := run g (space g).length []

theorem summary_iff {g : Graph} {f : Fact} : f ∈ summary g ↔ Has g f := by
  have enough : (missing g []).length ≤ (space g).length := List.filter_sublist.length_le
  obtain ⟨sound,closed⟩ := settles (g := g) (fs := []) (by intro a h; simp at h) enough
  exact ⟨sound _,complete closed⟩

/- Entries are already grouped by the full static head. Retain the
   declaration id even when several entries erase to the same code.
   Brand checking and method bodies are premises at this boundary. -/
structure Entry where
  decl : Nat
  owner : Nat
  clear : Bool
  cases : List View.Method
  deriving DecidableEq

def Eligible (g : Graph) (e : Entry) : Prop :=
  e.clear = true ∧ ¬Has g ⟨e.owner,.authority⟩ ∧ ¬Has g ⟨e.owner,.fixed⟩

def fits (fs : Facts) (e : Entry) : Bool :=
  e.clear && decide (Fact.mk e.owner .authority ∉ fs) && decide (Fact.mk e.owner .fixed ∉ fs)

def retain (g : Graph) (es : List Entry) := es.filter (fits (summary g))

theorem fits_iff {g : Graph} {e : Entry} :
    fits (summary g) e = true ↔ Eligible g e := by
  simp [fits,Eligible,summary_iff,and_assoc]

theorem retained {g : Graph} {es : List Entry} {e : Entry} :
    e ∈ retain g es ↔ e ∈ es ∧ Eligible g e := by
  simp [retain,fits_iff]

theorem ordered (g : Graph) (es : List Entry) : (retain g es).Sublist es :=
  List.filter_sublist

theorem ignored {g : Graph} {e : Entry} (no : ¬Eligible g e) (before after : List Entry) :
    retain g (before ++ e :: after) = retain g (before ++ after) := by
  have bad : fits (summary g) e ≠ true := fun h => no (fits_iff.mp h)
  simp [retain,List.filter_append,bad]

theorem authority_hidden {g : Graph} {e : Entry} {es : List Entry}
    (h : Has g ⟨e.owner,.authority⟩) : e ∉ retain g es :=
  fun member => (retained.mp member).2.2.1 h

theorem fixed_hidden {g : Graph} {e : Entry} {es : List Entry}
    (h : Has g ⟨e.owner,.fixed⟩) : e ∉ retain g es :=
  fun member => (retained.mp member).2.2.2 h

-- A caller knows the actual receiver and which declaration implements
-- this complete interface. A slot number by itself identifies neither.
deriving instance DecidableEq for View.Witness
deriving instance DecidableEq for View.Handle

structure Evidence where
  arm : Nat
  entry : Entry
  handle : View.Handle

def handle (iface : View.Interface) (e : Entry) (loan : View.Loan) : View.Handle :=
  ⟨loan,⟨e.owner,iface,e.cases,false⟩⟩

def Witnesses (g : Graph) (es : List Entry) (iface : View.Interface) (e : Entry)
    (loan : View.Loan) (p : Evidence) : Prop :=
  (retain g es)[p.arm]? = some e ∧ p.entry = e ∧ p.handle = handle iface e loan

def permit (g : Graph) (es : List Entry) (iface : View.Interface) (e : Entry)
    (loan : View.Loan) (p : Evidence) (table : Permissions.Table) (heap : View.Heap)
    (slot : Nat) (caller : Permissions.Guarantees) : Option View.Loan :=
  if (retain g es)[p.arm]? = some e ∧ p.entry = e ∧ p.handle = handle iface e loan then
    Permissions.authorize table heap p.handle iface slot caller
  else none

theorem permit_iff {g es iface e loan p t h k c l} :
    permit g es iface e loan p t h k c = some l ↔
    Witnesses g es iface e loan p ∧ Permissions.admissible t h p.handle iface k c l := by
  unfold permit Witnesses
  split
  next good => simp [good,Permissions.authorize_iff]
  next bad => simp [bad]

theorem permitted {g es iface e loan p t h k c l}
    (ok : permit g es iface e loan p t h k c = some l) :
    e ∈ es ∧ Eligible g e ∧ l = loan ∧ p.entry = e ∧
    h l.slot = some (l.generation,e.owner,l.unique) ∧
    p.handle.witness.interface = iface ∧
    ∃ sig, t iface k = some sig ∧ e.cases[k]? = some sig.receiver ∧
      (sig.receiver.unique = true → l.unique = true) ∧
      (c.nosuspend = true → sig.receiver.suspends = false) ∧
      ∀ ev, Permissions.excludes c ev = true → Permissions.excludes sig.bounds ev = true := by
  obtain ⟨⟨arm,pick,bind⟩,allowed⟩ := permit_iff.mp ok
  obtain ⟨listed,clean⟩ := retained.mp (List.mem_of_getElem? arm)
  rw [bind] at allowed
  obtain ⟨same,live,_,ifaceEq,sig,decl,slot,uniq,effects,safe⟩ := allowed
  refine ⟨listed,clean,same,pick,live,?_,sig,decl,slot,uniq,?_,safe⟩
  · rw [bind]
    rfl
  · intro quiet
    have off := safe .pause quiet
    change sig.bounds.nosuspend = true at off
    rw [effects] at off
    simpa using off

theorem witness_unique {g es iface e loan p t h k c l f v u}
    (a : permit g es iface e loan p t h k c = some l)
    (b : permit g es iface f v p t h k c = some u) :
    e = f ∧ loan = v ∧ l = u := by
  have one := permitted a
  have two := permitted b
  obtain ⟨l₁,_,_⟩ := (permit_iff.mp a).2
  obtain ⟨l₂,_,_⟩ := (permit_iff.mp b).2
  have same := l₁.trans l₂.symm
  exact ⟨one.2.2.2.1.symm.trans two.2.2.2.1,one.2.2.1.symm.trans (same.trans two.2.2.1),same⟩

/- Adding a fresh declaration cannot change the reachable facts for
   an existing closed group. The group need not be acyclic. -/
def Local (s : Nat → Prop) : Edge → Prop
  | .base _ => True
  | .via _ a b => s a → s b
  | .bind a b _ x => s a → s b ∧ s x

structure Extension (s : Nat → Prop) (g more : Graph) : Prop where
  insideGroup : ∀ e ∈ g, Local s e
  fresh : ∀ e ∈ more, ¬s e.owner

theorem weaken {g larger : Graph} (sub : g ⊆ larger) {f : Fact} (h : Has g f) :
    Has larger f := by
  induction h with
  | base seed => exact .base (sub seed)
  | via edge yes _ ih => exact .via (sub edge) yes ih
  | bind edge _ _ input actual => exact .bind (sub edge) input actual

theorem old_edge {s g more} (ext : Extension s g more) {e}
    (member : e ∈ g ++ more) (inside : s e.owner) : e ∈ g := by
  rcases List.mem_append.mp member with original | extra
  · exact original
  · exact False.elim (ext.fresh _ extra inside)

theorem restrict {s g more} (ext : Extension s g more) {f : Fact}
    (h : Has (g ++ more) f) (inside : s f.owner) : Has g f := by
  induction h with
  | base seed => exact .base (old_edge ext seed inside)
  | via edge ok _ ih =>
    have original := old_edge ext edge inside
    exact .via original ok (ih (ext.insideGroup _ original inside))
  | bind edge _ _ input actual =>
    have original := old_edge ext edge inside
    obtain ⟨a,b⟩ := ext.insideGroup _ original inside
    exact .bind original (input a) (actual b)

theorem invariant {s g more} (ext : Extension s g more) {a} (inside : s a) {m} :
    Has (g ++ more) ⟨a,m⟩ ↔ Has g ⟨a,m⟩ :=
  ⟨fun h => restrict ext h inside,weaken (fun _ h => List.mem_append_left _ h)⟩

theorem existing {s g more} (ext : Extension s g more) {es : List Entry}
    (inside : ∀ e ∈ es, s e.owner) : retain (g ++ more) es = retain g es := by
  induction es with
  | nil => rfl
  | cons head rest ih =>
    have old := inside head List.mem_cons_self
    have same : fits (summary (g ++ more)) head = fits (summary g) head := by
      apply Bool.eq_iff_iff.mpr
      simp only [fits_iff,Eligible,invariant ext old]
    have tail := ih (fun e h => inside e (List.mem_cons_of_mem _ h))
    unfold retain at tail ⊢
    simp only [List.filter_cons,same,tail]

theorem independent {s g more} (ext : Extension s g more)
    {es : List Entry} (inside : ∀ e ∈ es, s e.owner) {new : Entry}
    (denied : ¬Eligible (g ++ more) new) (iface e loan p table heap slot caller) :
    permit (g ++ more) (new :: es) iface e loan p table heap slot caller =
    permit g es iface e loan p table heap slot caller := by
  have dropped : retain (g ++ more) (new :: es) = retain (g ++ more) es :=
    ignored denied [] es
  unfold permit
  rw [dropped, existing ext inside]

end Payload
