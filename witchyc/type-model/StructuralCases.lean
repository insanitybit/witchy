import HeaderSelection
import CaseSlot

/- One normalized fallback. Every argument here is a concrete nominal
   tree or a scalar tag. The exposed case arguments are the slot values
   in binder order. No lifetime, brand or proof participates in matching. -/
namespace StructuralCases
open Equations HeaderSelection

/- The leftmost occurrence determines a slot. Replaying the entire key
   makes the match exact, even before applying the linearity restriction. -/
def capture : Term → Value → Assignment
  | .slot _, v => fun _ => v
  | .app a b, .app x y => fun i =>
      if i ∈ slots a then capture a x i else capture b y i
  | _, _ => fun _ => .head 0

theorem recovered (t : Term) (ρ : Assignment) :
    ∀ i ∈ slots t, capture t (eval ρ t) i = ρ i := by
  induction t with
  | slot n => simp [slots, eval, capture]
  | head => simp [slots]
  | app a b left right =>
    intro i hi
    simp only [slots, List.mem_append] at hi
    simp only [eval, capture]
    split
    · next h => exact left i h
    · next h => exact right i (hi.resolve_left h)

def takeCase (k : Key) (h : Header) : Option Result :=
  let ρ := capture h.pattern k.encode
  if h.apply ρ = k then some (h.result ρ) else none

theorem gives {h : Header} {k : Key} {r : Result}
    (m : takeCase k h = some r) :
    ∃ ρ, h.apply ρ = k ∧ h.result ρ = r := by
  unfold takeCase at m
  dsimp only at m
  split at m
  · next eq => exact ⟨_,eq,Option.some.inj m⟩
  · contradiction

theorem obtains {h : Header} (ok : covered h = true) (ρ : Assignment) :
    takeCase (h.apply ρ) h = some (h.result ρ) := by
  have same : h.apply (capture h.pattern (h.apply ρ).encode) = h.apply ρ := by
    apply key_eq.mp
    rw [← pattern_eval, ← pattern_eval]
    exact writes h.pattern (recovered _ _)
  unfold takeCase
  dsimp only
  simp only [same, ↓reduceIte]
  exact congrArg some (by
    unfold Header.result
    rw [output_eq ok same])

def results (hs : List Header) (k : Key) := hs.filterMap (takeCase k)

theorem results_iff {fuel : Nat} {hs : List Header} {k : Key} {r : Result}
    (ok : coherent fuel hs = true) : r ∈ results hs k ↔ Supplies hs k r := by
  rw [results, List.mem_filterMap]
  constructor
  · rintro ⟨h,m,u⟩
    exact ⟨h,m,gives u⟩
  · rintro ⟨h,m,ρ,rfl,rfl⟩
    exact ⟨h,m,obtains (coverage ok m) ρ⟩

theorem one {fuel : Nat} {hs : List Header} (ok : coherent fuel hs = true)
    (k : Key) : (results hs k).length ≤ 1 := by
  induction hs with
  | nil => simp [results]
  | cons h hs ih =>
    simp [coherent] at ok
    change ((h :: hs).filterMap _).length ≤ 1
    cases eq : takeCase k h with
    | none => simpa [List.filterMap_cons, eq, results] using ih ok.2
    | some r =>
      obtain ⟨ρ,s,_⟩ := gives eq
      have empty : results hs k = [] := by
        apply List.eq_nil_iff_forall_not_mem.mpr
        intro t m
        obtain ⟨g,n,σ,u,_⟩ := (results_iff ok.2).mp m
        exact disjoint (ok.1.2 g n) ⟨k,⟨ρ,s⟩,⟨σ,u⟩⟩
      unfold results at empty
      simp [eq, empty]

/- Exact keys have no slots. A structural key must mention each binder
   exactly once in its input list and contain at least one rigid head.
   The receiver tag and identity are fixed for this fallback. -/
structure Pattern where
  args : List Term
  count : Nat
  bodyId : Nat

def Pattern.linear (p : Pattern) : Bool :=
  let seen := slots (spine p.args)
  decide (0 < p.count ∧ seen.Perm (List.range p.count)) &&
    p.args.any (fun t => match t with | .slot _ => false | _ => true)

def Pattern.header (p : Pattern) : Header :=
  ⟨0, .head 0, p.args, spine ((List.range p.count).map Term.slot), p.bodyId⟩

def fixedCase (e : List Value × Nat) : Header :=
  ⟨0, .head 0, e.1.map ground, .head 0, e.2⟩

def requestKey (xs : List Value) : Key := ⟨0,.head 0,xs⟩

theorem fixed_request (e : List Value × Nat) (xs : List Value) :
    Fits (fixedCase e) (requestKey xs) ↔ e.1 = xs := by
  simp [Fits, fixedCase, Header.apply, requestKey, eval, List.map_map,
    Function.comp_def, HeaderSelection.fixed]
  exact ⟨fun ⟨_,m⟩ => m, fun m => ⟨fun _ => .head 0,m⟩⟩

theorem structural_request (p : Pattern) (ρ : Assignment) :
    p.header.apply ρ = requestKey (p.args.map (eval ρ)) := rfl

theorem arguments (p : Pattern) (ρ : Assignment) :
    p.header.result ρ = ⟨p.bodyId, values ((List.range p.count).map ρ)⟩ := by
  simp [Header.result, Pattern.header, eval_spine, List.map_map, Function.comp_def, eval]

structure Plan where
  arity : Nat
  fallback : Nat
  exactCases : List (List Value × Nat)
  patterns : List Pattern

def Plan.exacts (p : Plan) := p.exactCases.map fixedCase
def Plan.shapes (p : Plan) := p.patterns.map Pattern.header

def ready (fuel : Nat) (p : Plan) : Bool :=
  p.exactCases.all (fun e => e.1.length == p.arity) &&
  p.patterns.all (fun q => q.args.length == p.arity && q.linear) &&
  (coherent fuel p.exacts && coherent fuel p.shapes)

theorem validated {fuel : Nat} {p : Plan} (ok : ready fuel p = true) :
    coherent fuel p.exacts = true ∧ coherent fuel p.shapes = true :=
  Bool.and_eq_true _ _ |>.mp ((Bool.and_eq_true _ _).mp ok).2

/- The priority table has a single query, code zero. Both candidate lists
   have already been restricted to matches on this concrete input. -/
def table (p : Plan) (xs : List Value) : Dispatch.Table Result :=
  ⟨⟨p.fallback,values xs⟩,
    (results p.exacts (requestKey xs)).map (fun r => (0,r)),
    (results p.shapes (requestKey xs)).map (fun r => ((fun _ => true),r))⟩

theorem exactsAt (p : Plan) (xs : List Value) (j : Nat) :
    Dispatch.exactAt (table p xs) j =
      if j = 0 then results p.exacts (requestKey xs) else [] := by
  simp only [Dispatch.exactAt, table]
  generalize results p.exacts (requestKey xs) = rs
  induction rs <;> cases j <;> simp_all

theorem shapesAt (p : Plan) (xs : List Value) (j : Nat) :
    Dispatch.patternsAt (table p xs) j = results p.shapes (requestKey xs) := by
  simp only [Dispatch.patternsAt, table]
  generalize results p.shapes (requestKey xs) = rs
  induction rs <;> simp_all

theorem priorities {fuel : Nat} {p : Plan} (ok : ready fuel p = true)
    (xs : List Value) : Dispatch.Valid (table p xs) := by
  obtain ⟨he,hs⟩ := validated ok
  intro j
  rw [exactsAt, shapesAt]
  refine ⟨?_,one hs _⟩
  split
  · exact one he _
  · simp

def Absent (hs : List Header) (xs : List Value) : Prop :=
  ∀ h ∈ hs, ¬ Fits h (requestKey xs)

theorem empty_iff {fuel : Nat} {hs : List Header} {xs : List Value}
    (ok : coherent fuel hs = true) :
    results hs (requestKey xs) = [] ↔ Absent hs xs := by
  rw [List.eq_nil_iff_forall_not_mem]
  constructor
  · rintro empty h m ⟨ρ,matchKey⟩
    exact empty (h.result ρ) ((results_iff ok).mpr ⟨h,m,ρ,matchKey,rfl⟩)
  · intro none r mem
    obtain ⟨h,m,ρ,matchKey,_⟩ := (results_iff ok).mp mem
    exact none h m ⟨ρ,matchKey⟩

inductive Chooses (p : Plan) (xs : List Value) : Result → Prop where
  | exactKey {r} : Supplies p.exacts (requestKey xs) r → Chooses p xs r
  | pattern {r} : Absent p.exacts xs →
      Supplies p.shapes (requestKey xs) r → Chooses p xs r
  | fallback : Absent p.exacts xs → Absent p.shapes xs →
      Chooses p xs ⟨p.fallback,values xs⟩

theorem choice_iff {fuel : Nat} {p : Plan} {xs : List Value} {r : Result}
    (ok : ready fuel p = true) :
    Dispatch.Chooses (table p xs) 0 r ↔ Chooses p xs r := by
  obtain ⟨he,hs⟩ := validated ok
  have ex : Dispatch.exactAt (table p xs) 0 = results p.exacts (requestKey xs) := by
    simp [exactsAt]
  have st := shapesAt p xs 0
  constructor
  · intro c
    cases c with
    | exactMatch r m =>
      rw [ex] at m
      exact .exactKey ((results_iff he).mp m)
    | patternMatch r none m =>
      rw [ex] at none
      rw [st] at m
      exact .pattern ((empty_iff he).mp none) ((results_iff hs).mp m)
    | fallback a b =>
      rw [ex] at a
      rw [st] at b
      exact .fallback ((empty_iff he).mp a) ((empty_iff hs).mp b)
  · intro c
    cases c with
    | exactKey m => exact .exactMatch _ (by rw [ex]; exact (results_iff he).mpr m)
    | pattern a m =>
      exact .patternMatch _ (by rw [ex]; exact (empty_iff he).mpr a)
        (by rw [st]; exact (results_iff hs).mpr m)
    | fallback a b =>
      exact .fallback (by rw [ex]; exact (empty_iff he).mpr a)
        (by rw [st]; exact (empty_iff hs).mpr b)

/- Validation precedes selection. An exhausted check for an overlap
   cannot turn into permission to run the fallback. -/
def resolve (fuel : Nat) (p : Plan) (xs : List Value) : Option Result :=
  if ready fuel p && xs.length == p.arity then some (Dispatch.select (table p xs) 0)
  else none

theorem resolve_iff {fuel : Nat} {p : Plan} {xs : List Value} {r : Result} :
    resolve fuel p xs = some r ↔
      ready fuel p = true ∧ xs.length = p.arity ∧ Chooses p xs r := by
  unfold resolve
  split
  · next h =>
    obtain ⟨ok,size⟩ := Bool.and_eq_true _ _ |>.mp h
    constructor
    · rintro eq
      cases eq
      exact ⟨ok,eq_of_beq size,(choice_iff ok).mp (Dispatch.select_sound _ _)⟩
    · rintro ⟨_,_,m⟩
      exact congrArg some (Dispatch.unique (priorities ok xs) ((choice_iff ok).mpr m))
  · next h =>
    simp only [Bool.and_eq_true, beq_iff_eq] at h
    exact ⟨(fun eq => nomatch eq), fun ⟨a,b,_⟩ => False.elim (h ⟨a,b⟩)⟩

theorem reachable {fuel : Nat} {p : Plan} {xs : List Value}
    (ok : ready fuel p = true) (size : xs.length = p.arity) :
    ∃ r, resolve fuel p xs = some r ∧ ∀ s, Chooses p xs s → s = r :=
  ⟨_, resolve_iff.mpr ⟨ok,size,(choice_iff ok).mp (Dispatch.select_sound _ _)⟩,
    fun _ m => (Dispatch.unique (priorities ok xs) ((choice_iff ok).mpr m)).symm⟩

theorem no_collision {fuel : Nat} {p : Plan} (ok : ready fuel p = true)
    {xs : List Value} {r s : Result} (a : Supplies p.shapes (requestKey xs) r)
    (b : Supplies p.shapes (requestKey xs) s) : r = s :=
  determined (validated ok).2 a b

theorem contract {fuel : Nat} {p : Plan} {xs : List Value} {r : Result}
    (selected : resolve fuel p xs = some r)
    (post : Result → Prop) (base : post ⟨p.fallback,values xs⟩)
    (concrete : ∀ e ∈ p.exactCases, e.1 = xs → post ⟨e.2,.head 0⟩)
    (structural : ∀ q ∈ p.patterns, ∀ ρ, q.args.map (eval ρ) = xs →
      post ⟨q.bodyId,values ((List.range q.count).map ρ)⟩) :
    post r := by
  obtain ⟨ok,_,_⟩ := resolve_iff.mp selected
  obtain ⟨he,hs⟩ := validated ok
  have eq : Dispatch.select (table p xs) 0 = r :=
    Dispatch.unique (priorities ok xs) ((choice_iff ok).mpr (resolve_iff.mp selected).2.2)
  rw [← eq]
  apply (CaseSlot.selected_body _ 0 post (priorities ok xs) base ?_ ?_).1
  · intro b m
    simp only [exactsAt, ↓reduceIte] at m
    obtain ⟨h,hmem,ρ,hx,rfl⟩ := (results_iff he).mp m
    obtain ⟨e,me,rfl⟩ := List.mem_map.mp hmem
    exact concrete e me ((fixed_request e _).mp ⟨ρ,hx⟩)
  · intro b m
    rw [shapesAt] at m
    obtain ⟨h,hmem,ρ,hx,rfl⟩ := (results_iff hs).mp m
    obtain ⟨q,mq,rfl⟩ := List.mem_map.mp hmem
    rw [arguments]
    exact structural q mq ρ (congrArg Key.inputs hx)

theorem same {p q : Plan} {xs : List Value} {r : Result}
    (base : p.fallback = q.fallback)
    (exactKeys : ∀ h, h ∈ p.exacts ↔ h ∈ q.exacts)
    (structural : ∀ h, h ∈ p.shapes ↔ h ∈ q.shapes) :
    Chooses p xs r → Chooses q xs r := by
  intro c
  cases c with
  | exactKey m =>
    obtain ⟨h,mem,s⟩ := m
    exact .exactKey ⟨h,(exactKeys h).mp mem,s⟩
  | pattern n m =>
    obtain ⟨h,mem,s⟩ := m
    exact .pattern (fun g mg => n g ((exactKeys g).mpr mg))
      ⟨h,(structural h).mp mem,s⟩
  | fallback n m =>
    rw [base]
    exact .fallback (fun g mg => n g ((exactKeys g).mpr mg))
      (fun g mg => m g ((structural g).mpr mg))

theorem reordered {m n : Nat} {p q : Plan} {xs : List Value} {r s : Result}
    (base : p.fallback = q.fallback) (a : p.exactCases.Perm q.exactCases)
    (b : p.patterns.Perm q.patterns)
    (first : resolve m p xs = some r) (second : resolve n q xs = some s) :
    r = s := by
  obtain ⟨ok,size,_⟩ := resolve_iff.mp second
  have c : Chooses q xs r := same base (fun _ => (a.map fixedCase).mem_iff)
    (fun _ => (b.map Pattern.header).mem_iff) (resolve_iff.mp first).2.2
  exact Option.some.inj ((resolve_iff.mpr ⟨ok,size,c⟩).symm.trans second)

/- The declarative condition has no fuel. An accepted plan meets it,
   and for each such finite plan a sufficient validation budget exists. -/
def WellFormed (p : Plan) : Prop :=
  (∀ e ∈ p.exactCases, e.1.length = p.arity) ∧
  (∀ q ∈ p.patterns, q.args.length = p.arity ∧ q.linear = true) ∧
  Valid p.exacts ∧ Valid p.shapes

theorem wellFormed {fuel : Nat} {p : Plan} (ok : ready fuel p = true) :
    WellFormed p := by
  obtain ⟨ex,st⟩ := validated ok
  simp only [ready, Bool.and_eq_true, List.all_eq_true, beq_iff_eq] at ok
  exact ⟨ok.1.1,ok.1.2,valid ex,valid st⟩

theorem enough {p : Plan} (wf : WellFormed p) :
    ∃ fuel, ∀ n, fuel ≤ n → ready n p = true := by
  obtain ⟨len,slots,ex,st⟩ := wf
  obtain ⟨i,hi⟩ := eventually_coherent ex
  obtain ⟨j,hj⟩ := eventually_coherent st
  refine ⟨max i j,fun n h => ?_⟩
  simp only [ready, Bool.and_eq_true, List.all_eq_true, beq_iff_eq]
  exact ⟨⟨len,slots⟩,hi n (by omega),hj n (by omega)⟩

theorem enough_to_dispatch {p : Plan} {xs : List Value} {r : Result}
    (wf : WellFormed p) (size : xs.length = p.arity) (choice : Chooses p xs r) :
    ∃ fuel, ∀ n, fuel ≤ n → resolve n p xs = some r := by
  obtain ⟨fuel,valid⟩ := enough wf
  exact ⟨fuel,fun n h => resolve_iff.mpr ⟨valid n h,size,choice⟩⟩

/- Use the independent permission check on every input before giving
   a matched body's obligations to the priority theorem. A correspondence
   between the nominal keys and their storage layouts is an explicit
   premise. Inline fields can convey copy permission. Marker arguments
   and indirections need their own formation evidence. -/
abbrev Layouts := Pattern → List (CaseSlot.Domain × CaseSlot.Shape)

def Admitted (layouts : Layouts) (store : Value → CaseSlot.Value)
    (q : Pattern) (ρ : Assignment) : Prop :=
  ∀ entry ∈ layouts q,
    CaseSlot.Formed (store ∘ ρ) entry.2 ∧
    CaseSlot.admits entry.1 (CaseSlot.value (store ∘ ρ) entry.2) = true

theorem checked_contract {fuel : Nat} {p : Plan} {xs : List Value} {r : Result}
    (selected : resolve fuel p xs = some r)
    (layouts : Layouts) (store : Value → CaseSlot.Value)
    (checks : ∀ q ∈ p.patterns, ∀ entry ∈ layouts q,
      CaseSlot.check entry.1 entry.2 = true)
    (formation : ∀ q ∈ p.patterns, ∀ ρ, q.args.map (eval ρ) = xs →
      Admitted layouts store q ρ)
    (post : Result → Prop) (base : post ⟨p.fallback,values xs⟩)
    (concrete : ∀ e ∈ p.exactCases, e.1 = xs → post ⟨e.2,.head 0⟩)
    (structural : ∀ q ∈ p.patterns, ∀ ρ, q.args.map (eval ρ) = xs →
      (∀ entry ∈ layouts q, CaseSlot.Usable (store ∘ ρ) entry.2) →
      post ⟨q.bodyId,values ((List.range q.count).map ρ)⟩) : post r := by
  apply contract selected post base concrete
  intro q mem ρ m
  apply structural q mem ρ m
  intro entry e
  obtain ⟨formed,admits⟩ := formation q mem ρ m entry e
  exact CaseSlot.check_sound _ _ _ (checks q mem entry e) formed admits

/- The exact case intentionally shadows a structural one. Two patterns
   with the same outer head remain distinct through the second tag.
   A crossing pair intersects only beneath the exact key. -/
namespace Tests

def wrapped (v : Value) : Value := .app (.head 2) v

def simple : Pattern :=
  ⟨[.app (.head 2) (.slot 0),.head 3],1,1⟩

def other : Pattern :=
  ⟨[.app (.head 2) (.slot 0),.head 4],1,2⟩

def crossing : Pattern :=
  ⟨[.app (.head 2) (.head 5),.slot 0],1,3⟩

def plan : Plan :=
  ⟨2,0,[([wrapped (.head 5),.head 3],4)],[simple,other]⟩

def body (p : Plan) (i tag : Nat) :=
  resolve 80 p [wrapped (.head i),.head tag]

example : body plan 5 3 = some ⟨4,.head 0⟩ := by decide
example : body plan 6 3 = some ⟨1,values [.head 6]⟩ := by decide
example : body plan 5 4 = some ⟨2,values [.head 5]⟩ := by decide
example : body plan 5 9 = some ⟨0,values [wrapped (.head 5),.head 9]⟩ := by decide
example : body {plan with patterns := [simple,crossing]} 5 3 = none := by decide
example : body {plan with exactCases := plan.exactCases ++ plan.exactCases} 5 3 = none := by decide
example : resolve 0 plan [wrapped (.head 5),.head 9] = none := by decide
example : resolve 80 plan [.head 5] = none := by decide

end Tests
end StructuralCases
