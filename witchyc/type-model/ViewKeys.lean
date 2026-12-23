import ReceiverAlias
import View

/- Closed dynamic interfaces. Names and scalar kinds have been resolved,
   positional defaults have been filled and output labels have been sorted.
   Every alias must still meet all its formation premises. -/
namespace ViewKeys
open Equations ReceiverAlias

def fixed : Value → View.Fixed
  | .head 0 => .word
  | .head (n+1) => .nominal n
  | .app f x => .apply (fixed f) (fixed x)

theorem fixed_injective {x y : Value} (eq : fixed x = fixed y) : x = y := by
  induction x generalizing y with
  | head n =>
    cases y with
    | head m => cases n <;> cases m <;> simp_all [fixed]
    | app => cases n <;> simp [fixed] at eq
  | app f x ihf ihx =>
    cases y with
    | head m => cases m <;> simp [fixed] at eq
    | app g z =>
      simp [fixed] at eq
      rw [ihf eq.1, ihx eq.2]

structure Context where
  table : Table
  known : List Need
  fuel : Nat

def atom (c : Context) (x : Source) : Option View.Fixed := do
  let t ← ReceiverAlias.resolve c.table c.known c.fuel 0 x
  return fixed (eval (fun _ => .head 0) t)

def Denotes (ds : Table) (laws : Laws) (x : Source) (a : View.Fixed) : Prop :=
  ∃ v, Forms ds laws 0 (fun _ => .head 0) x v ∧ fixed v = a

def Honest (c : Context) (laws : Laws) : Prop :=
  Satisfies laws (fun _ => .head 0) c.known

theorem atom_sound {c x a laws} (h : atom c x = some a) (ok : Honest c laws) :
    Denotes c.table laws x a := by
  cases done : ReceiverAlias.resolve c.table c.known c.fuel 0 x with
  | none => simp [atom,done] at h
  | some t =>
    simp [atom,done] at h
    exact ⟨_, formed done ok, h⟩

theorem atom_unique {ds laws x a b} (h : Denotes ds laws x a)
    (k : Denotes ds laws x b) : a = b := by
  obtain ⟨v,h,rfl⟩ := h
  obtain ⟨w,k,rfl⟩ := k
  rw [functional h k]

theorem atom_reflects {ds laws x y v w a}
    (h : Forms ds laws 0 (fun _ => .head 0) x v)
    (k : Forms ds laws 0 (fun _ => .head 0) y w)
    (p : Denotes ds laws x a) (q : Denotes ds laws y a) : v = w := by
  exact fixed_injective ((atom_unique ⟨v,h,rfl⟩ p).trans (atom_unique q ⟨w,k,rfl⟩))

def vector (c : Context) : List Source → Option (List View.Fixed)
  | [] => some []
  | t :: ts => do
    let a ← atom c t
    let tail ← vector c ts
    return a :: tail

inductive Reads (ds : Table) (laws : Laws) : List Source → List View.Fixed → Prop where
  | nil : Reads ds laws [] []
  | cons {x a xs as} : Denotes ds laws x a → Reads ds laws xs as →
      Reads ds laws (x :: xs) (a :: as)

theorem vector_sound {c xs vs laws} (h : vector c xs = some vs) (ok : Honest c laws) :
    Reads c.table laws xs vs := by
  induction xs generalizing vs with
  | nil => simp [vector] at h; subst vs; exact .nil
  | cons x xs ih =>
    cases ha : atom c x with
    | none => simp [vector,ha] at h
    | some a =>
      cases hs : vector c xs with
      | none => simp [vector,ha,hs] at h
      | some tail =>
        simp [vector,ha,hs] at h
        subst vs
        exact .cons (atom_sound ha ok) (ih hs)

theorem reads_unique {ds laws xs as bs} (h : Reads ds laws xs as)
    (k : Reads ds laws xs bs) : as = bs := by
  induction h generalizing bs with
  | nil => cases k; rfl
  | cons first _ ih =>
    cases k with
    | cons second rest => rw [atom_unique first second, ih rest]

theorem reads_length {ds laws xs as} (h : Reads ds laws xs as) : xs.length = as.length := by
  induction h <;> simp_all

structure Written where
  traitId : Nat
  inputs : List Source
  labels : List Nat
  outputs : List Source

def Ordered (w : Written) : Prop :=
  w.labels.Pairwise (· < ·) ∧ w.labels.length = w.outputs.length

instance (w : Written) : Decidable (Ordered w) := by unfold Ordered; infer_instance

def key (c : Context) (w : Written) : Option View.Interface := do
  if Ordered w then
    let inputs ← vector c w.inputs
    let outputs ← vector c w.outputs
    return ⟨w.traitId, inputs, w.labels.zip outputs⟩
  else none

def Names (ds : Table) (laws : Laws) (w : Written) (i : View.Interface) : Prop :=
  Ordered w ∧ i.traitId = w.traitId ∧ Reads ds laws w.inputs i.inputs ∧
  ∃ vs, Reads ds laws w.outputs vs ∧ i.outputs = w.labels.zip vs

theorem sound {c w i laws} (h : key c w = some i) (ok : Honest c laws) :
    Names c.table laws w i := by
  unfold key at h
  split at h
  · rename_i order
    cases ha : vector c w.inputs with
    | none => simp [ha] at h
    | some a =>
      cases hb : vector c w.outputs with
      | none => simp [ha,hb] at h
      | some b =>
        simp [ha,hb] at h
        subst i
        exact ⟨order,rfl,vector_sound ha ok,_,vector_sound hb ok,rfl⟩
  · contradiction

theorem unique {ds laws w i j} (h : Names ds laws w i) (k : Names ds laws w j) :
    i = j := by
  obtain ⟨_,a,b,vs,c,d⟩ := h
  obtain ⟨_,e,f,us,g,h⟩ := k
  have same := reads_unique c g
  have inputs := reads_unique b f
  cases i; cases j
  simp_all

theorem all_labels {ds laws w i} (h : Names ds laws w i) :
    i.outputs.map Prod.fst = w.labels := by
  obtain ⟨⟨_,length⟩,_,_,vs,read,eq⟩ := h
  have len := length.trans (reads_length read)
  rw [eq,List.map_fst_zip]
  simp [← len]

theorem no_elision {c w i laws} (ok : Honest c laws) (found : key c w = some i) :
    w.inputs.length = i.inputs.length ∧ w.outputs.length = i.outputs.length := by
  have h := sound found ok
  exact ⟨reads_length h.2.2.1, by rw [← h.1.2, ← all_labels h, List.length_map]⟩

theorem malformed {c w} (bad : ¬ Ordered w) : key c w = none := by
  simp [key,bad]

theorem invalid {c w laws} (ok : Honest c laws)
    (bad : ¬ ∃ i, Names c.table laws w i) : key c w = none := by
  cases h : key c w with
  | none => rfl
  | some i => exact (bad ⟨i,sound h ok⟩).elim

-- A view is constructed from an eligible arm, in declaration order.
-- The input list contains the concrete implementation witnesses.
def arms (i : View.Interface) (all : List View.Witness) : List View.Witness :=
  all.filter (fun w => !w.authority && decide (w.interface = i))

theorem members {i all w} : w ∈ arms i all ↔
    w ∈ all ∧ w.authority = false ∧ w.interface = i := by
  simp [arms]

def lookup (c : Context) (w : Written) (all : List View.Witness) : Option (List View.Witness) :=
  (key c w).map (arms · all)

theorem lookup_exact {c w all group laws}
    (ok : Honest c laws) (found : lookup c w all = some group) :
    ∃ i, Names c.table laws w i ∧ group = arms i all := by
  cases k : key c w with
  | none => simp [lookup,k] at found
  | some i =>
    simp [lookup,k] at found
    exact ⟨i,sound k ok,found.symm⟩

theorem eligible {c w all group laws v}
    (ok : Honest c laws) (found : lookup c w all = some group) (chosen : v ∈ group) :
    v ∈ all ∧ v.authority = false ∧ Names c.table laws w v.interface := by
  obtain ⟨i,valid,rfl⟩ := lookup_exact ok found
  obtain ⟨present,safe,same⟩ := members.mp chosen
  exact ⟨present,safe,same.symm ▸ valid⟩

theorem same_table {c w x all a b laws i} (ok : Honest c laws)
    (one : Names c.table laws w i) (two : Names c.table laws x i)
    (left : lookup c w all = some a) (right : lookup c x all = some b) : a = b := by
  obtain ⟨p,h,rfl⟩ := lookup_exact ok left
  obtain ⟨q,k,rfl⟩ := lookup_exact ok right
  rw [unique h one,unique k two]

theorem same_index {c w x all a b laws i} (ok : Honest c laws)
    (one : Names c.table laws w i) (two : Names c.table laws x i)
    (left : lookup c w all = some a) (right : lookup c x all = some b) (n : Nat) :
    a[n]? = b[n]? := by rw [same_table ok one two left right]

-- Only a requested interface needs a layout. Discarding unused
-- tables preserves every position in each retained one.
def retain (wanted : List View.Interface) (all : List View.Witness) :=
  all.filter (fun v => decide (v.interface ∈ wanted))

theorem retained {i : View.Interface} {wanted : List View.Interface} (need : i ∈ wanted) (all : List View.Witness) :
    arms i (retain wanted all) = arms i all := by
  induction all with
  | nil => rfl
  | cons v vs ih =>
    by_cases keep : v.interface ∈ wanted
    · unfold arms retain at ih ⊢
      simp only [List.filter_cons,keep,decide_true,↓reduceIte,ih]
    · have other : v.interface ≠ i := by
        intro h
        exact keep (h.symm ▸ need)
      simp [arms,retain] at ih
      simp [arms,retain,keep,other,ih]

def layout (wanted : List View.Interface) (all : List View.Witness)
    (i : View.Interface) (limit : Nat) : Option (List View.Witness) :=
  if i ∈ wanted then
    let group := arms i (retain wanted all)
    if 0 < group.length ∧ group.length ≤ limit then some group else none
  else none

theorem complete {wanted all i limit group} :
    layout wanted all i limit = some group ↔ i ∈ wanted ∧
      0 < group.length ∧ group.length ≤ limit ∧ group = arms i all := by
  by_cases need : i ∈ wanted
  · unfold layout
    rw [ite_eq_left need, retained need]
    dsimp only
    split
    · rename_i size
      constructor
      · rintro h
        cases h
        exact ⟨need,size.1,size.2,rfl⟩
      · rintro ⟨_,_,_,rfl⟩
        rfl
    · rename_i bad
      simp [need]
      rintro lo hi rfl
      exact bad ⟨lo,hi⟩
  · simp [layout,need]

theorem no_prefix {wanted all i limit} (large : limit < (arms i all).length) :
    layout wanted all i limit = none := by
  cases h : layout wanted all i limit with
  | none => rfl
  | some group =>
    obtain ⟨_,_,small,rfl⟩ := complete.mp h
    exact (Nat.not_le.mpr large small).elim

theorem built_index {c w laws wanted all limit group i}
    (ok : Honest c laws) (valid : Names c.table laws w i)
    {vs} (found : lookup c w all = some vs) (built : layout wanted all i limit = some group)
    (n : Nat) : group[n]? = vs[n]? := by
  obtain ⟨j,formed,rfl⟩ := lookup_exact ok found
  rw [unique formed valid, (complete.mp built).2.2.2]

-- Conversion needs a live slot of the chosen owner and permission.
def inject (c : Context) (w : Written) (all : List View.Witness)
    (h : View.Heap) (loan : View.Loan) (tag : Nat) : Option View.Handle := do
  let group ← lookup c w all
  let v ← group[tag]?
  let handle : View.Handle := ⟨loan,v⟩
  if View.valid h handle then some handle else none

theorem injected {c w all h loan tag v laws}
    (ok : Honest c laws) (done : inject c w all h loan tag = some v) :
    v.loan = loan ∧ v.witness ∈ all ∧ v.witness.authority = false ∧
    Names c.table laws w v.witness.interface ∧
    h loan.slot = some (loan.generation,v.witness.owner,loan.unique) := by
  cases found : lookup c w all with
  | none => simp [inject,found] at done
  | some group =>
    cases select : group[tag]? with
    | none => simp [inject,found,select] at done
    | some x =>
      obtain ⟨member,safe,uses⟩ := eligible ok found (List.mem_of_getElem? select)
      simp [inject,found,select,View.valid] at done
      obtain ⟨live,rfl⟩ := done
      exact ⟨rfl,member,safe,uses,live⟩

theorem inject_congr {c w x all laws i} (ok : Honest c laws)
    (one : Names c.table laws w i) (two : Names c.table laws x i)
    {a b} (left : lookup c w all = some a) (right : lookup c x all = some b)
    (h loan n) : inject c w all h loan n = inject c x all h loan n := by
  unfold inject
  rw [left,right,same_table ok one two left right]

theorem stale {c w all h loan tag laws}
    (ok : Honest c laws) (gone : h loan.slot = none) : inject c w all h loan tag = none := by
  cases result : inject c w all h loan tag with
  | none => rfl
  | some v =>
    have live := (injected ok result).2.2.2.2
    rw [gone] at live
    contradiction

-- Resolve the actual body with the original loan. A matching
-- declaration or an available tag alone cannot supply code.
def dispatch (c : Context) (w : Written) (env : View.Catalog) (h : View.Heap)
    (v : View.Handle) (slot : Nat) (quiet : Bool) (a b : View.Fixed) (item : Nat) :
    Option View.Code := do
  let i ← key c w
  View.resolve env h v i slot quiet a b item

theorem selected {c w env h v slot quiet a b item code laws}
    (ok : Honest c laws) (run : dispatch c w env h v slot quiet a b item = some code) :
    Names c.table laws w v.witness.interface ∧
    View.resolve env h v v.witness.interface slot quiet a b item = some code := by
  cases k : key c w with
  | none => simp [dispatch,k] at run
  | some i =>
    simp [dispatch,k] at run
    have eq := (View.resolves run).1
    rw [eq]
    exact ⟨sound k ok,run⟩

theorem runs {c w env h v slot quiet a b item code laws}
    (ok : Honest c laws) (found : dispatch c w env h v slot quiet a b item = some code)
    (x : View.Value) (typed : View.shape x = a) :
    ∃ y n, View.execute code x 0 = some (y,n) ∧ View.shape y = b ∧ (quiet = true → n = 0) :=
  View.accepted_runs (selected ok found).2 x typed

theorem no_body {c w env h v slot quiet a b item laws}
    (ok : Honest c laws) (absent : env.body v.witness.owner v.witness.interface slot = none) :
    dispatch c w env h v slot quiet a b item = none := by
  cases found : dispatch c w env h v slot quiet a b item with
  | none => rfl
  | some code =>
    have body := (View.resolves (selected ok found).2).2.2.2.2.1
    rw [absent] at body
    contradiction

/- A body, a checked alias requirement and a live loan. The first
   method observes a word and packs a fresh wrapper. -/
namespace Example
def ds : Table
  | 0 => some ⟨2,[⟨4,.slot 1⟩],.term (.slot 0)⟩
  | 1 => some ⟨1,[],.term (.app (.head 6) (.slot 0))⟩
  | _ => none

def context : Context := ⟨ds,[⟨4,.head 1⟩],3⟩
def laws : Laws := fun n v => n = 4 ∧ v = .head 1
theorem honest : Honest context laws := by
  intro b member
  simp [context] at member
  subst b
  exact ⟨rfl,rfl⟩

def source : Written := ⟨8,[.use 0 [.head 0,.head 1]],[7],[.use 1 [.head 0]]⟩
def direct : Written := ⟨8,[.term (.head 0)],[7],[.term (.app (.head 6) (.head 0))]⟩
def packed := View.Fixed.apply (.nominal 5) .word
def target : View.Interface := ⟨8,[.word],[(7,packed)]⟩
def method : View.Method := ⟨false,false⟩
def row : View.Witness := ⟨3,target,[method],false⟩
def loan : View.Loan := ⟨0,9,false⟩
def heap : View.Heap := fun n => if n = 0 then some (9,3,false) else none
def code := View.Code.add 2 (.pack 5 .done)
def catalog : View.Catalog :=
  ⟨fun i => if i = target then some [method] else none,
   fun owner i slot => if (owner,i,slot) = (3,target,0) then some code else none⟩

theorem spelled : Names ds laws source target :=
  sound (c := context) (by decide) honest

theorem explicit : Names ds laws direct target :=
  sound (c := context) (by decide) honest

theorem bad_unused :
    key context { source with inputs := [.use 0 [.head 0,.head 2]] } = none := by decide

theorem use_direct :
    inject context source [row] heap loan 0 = some ⟨loan,row⟩ ∧
    dispatch context direct catalog heap ⟨loan,row⟩ 0 true .word packed 7 = some code ∧
    View.execute code (.number 40) 0 = some (.wrap 5 (.number 42),0) := by
  refine ⟨?_,?_,by decide⟩
  · rfl
  · decide

theorem no_stub :
    dispatch context direct {catalog with body := fun _ _ _ => none}
      heap ⟨loan,row⟩ 0 true .word packed 7 = none := no_body honest rfl

end Example

end ViewKeys
