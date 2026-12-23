import HeaderSelection

/- Infer only direct inputs of an already identified header. A missing
   value stays missing until a determining use becomes available.
   Both sides of a constraint are checked again after propagation. -/
namespace HeaderInputs
open Equations HeaderSelection

abbrev Info := Nat → Option Value

def read (p : Info) : Term → Option Value
  | .slot i => p i
  | .head i => some (.head i)
  | .app a b => do return .app (← read p a) (← read p b)

def Accurate (p : Info) (ρ : Assignment) := ∀ i v, p i = some v → ρ i = v

theorem read_sound {p : Info} {ρ : Assignment} (ok : Accurate p ρ)
    {t : Term} {v : Value} (found : read p t = some v) : eval ρ t = v := by
  induction t generalizing v with
  | slot i => exact ok i v found
  | head => simpa [read,eval] using found
  | app a b ia ib =>
    cases ha : read p a <;> cases hb : read p b <;> simp [read,ha,hb] at found
    rw [← found,eval,ia ha,ib hb]

theorem can_read {p : Info} {t : Term} :
    (∃ v, read p t = some v) ↔ ∀ i, uses i t = true → ∃ v, p i = some v := by
  induction t with
  | slot i => simp [read,uses]
  | head => simp [read,uses]
  | app a b ia ib =>
    have both : (∃ v, read p (.app a b) = some v) ↔
        (∃ v, read p a = some v) ∧ (∃ v, read p b = some v) := by
      cases ha : read p a <;> cases hb : read p b <;> simp [read,ha,hb]
    rw [both,ia,ib]
    simp only [uses, Bool.or_eq_true]
    constructor
    · exact fun ⟨l,r⟩ i h => h.elim (l i) (r i)
    · exact fun h => ⟨fun i u => h i (.inl u),fun i u => h i (.inr u)⟩

-- Only a bare slot can take the other term's value. In particular a
-- concrete result never justifies guessing an impl or a receiver.
def rules (qs : Equations) := qs ++ qs.map Prod.swap

theorem rule {qs : Equations} {ρ : Assignment} (ok : Models qs ρ)
    {i : Nat} {t : Term} (m : (Term.slot i,t) ∈ rules qs) : ρ i = eval ρ t := by
  rcases List.mem_append.mp m with h | h
  · exact ok _ h
  · obtain ⟨⟨a,b⟩,mem,e⟩ := List.mem_map.mp h
    simp at e
    rcases e with ⟨rfl,rfl⟩
    exact (ok _ mem).symm

def seek (p : Info) (i : Nat) : Equations → Option Value
  | [] => none
  | (s,t) :: rest =>
    if s = .slot i then (read p t).or (seek p i rest) else seek p i rest

theorem seek_sound {p : Info} {i : Nat} {rs : Equations} {v : Value}
    (ok : seek p i rs = some v) : ∃ t, (Term.slot i,t) ∈ rs ∧ read p t = some v := by
  induction rs with
  | nil => simp [seek] at ok
  | cons q qs ih =>
    obtain ⟨s,t⟩ := q
    by_cases e : s = .slot i
    · subst s
      cases h : read p t with
      | some w =>
        simp [seek,h] at ok
        exact ⟨t,by simp,by rw [h,ok]⟩
      | none =>
        obtain ⟨u,m,a⟩ := ih (by simpa [seek,h] using ok)
        exact ⟨u,.tail _ m,a⟩
    · obtain ⟨u,m,a⟩ := ih (by simpa [seek,e] using ok)
      exact ⟨u,.tail _ m,a⟩

theorem seek_defined {p : Info} {i : Nat} {rs : Equations} {t : Term} {v : Value}
    (m : (Term.slot i,t) ∈ rs) (ok : read p t = some v) :
    ∃ w, seek p i rs = some w := by
  induction rs with
  | nil => cases m
  | cons q qs ih =>
    obtain ⟨s,u⟩ := q
    rcases List.mem_cons.mp m with e | m
    · cases e
      simp [seek,ok]
    · obtain ⟨w,h⟩ := ih m
      by_cases e : s = .slot i <;> cases r : read p u <;> simp [seek,e,h,r]

def collect (qs : Equations) : Nat → Info
  | 0 => fun _ => none
  | n+1 =>
    let p := collect qs n
    fun i => (p i).or (seek p i (rules qs))

theorem forced {qs : Equations} {ρ : Assignment} (ok : Models qs ρ) (n : Nat) :
    Accurate (collect qs n) ρ := by
  induction n with
  | zero => intro i v h; simp [collect] at h
  | succ n ih =>
    intro i v h
    cases old : collect qs n i with
    | some w =>
      simp [collect,old] at h
      exact ih i _ (old.trans (congrArg some h))
    | none =>
      obtain ⟨t,m,a⟩ := seek_sound (p := collect qs n) (i := i) (rs := rules qs)
        (v := v) (by simpa [collect,old] using h)
      exact (rule ok m).trans (read_sound ih a)

inductive Reach (qs : Equations) : Nat → Nat → Prop
  | keep : Reach qs n i → Reach qs (n+1) i
  | learn (m : (Term.slot i,t) ∈ rules qs)
      (deps : ∀ j, uses j t = true → Reach qs n j) : Reach qs (n+1) i

theorem reached {qs : Equations} {n i : Nat} :
    (∃ v, collect qs n i = some v) ↔ Reach qs n i := by
  induction n generalizing i with
  | zero =>
    constructor
    · simp [collect]
    · intro h; cases h
  | succ n ih =>
    cases h : collect qs n i with
    | some v =>
      exact iff_of_true (by simp [collect,h]) (.keep ((ih (i := i)).mp ⟨v,h⟩))
    | none =>
      simp only [collect,h,Option.or]
      constructor
      · rintro ⟨v,ok⟩
        obtain ⟨t,m,e⟩ := seek_sound ok
        exact .learn m fun j u => (ih (i := j)).mp (can_read.mp ⟨v,e⟩ j u)
      · intro r
        cases r with
        | keep old =>
          obtain ⟨_,a⟩ := (ih (i := i)).mpr old
          simp [h] at a
        | learn m deps =>
          obtain ⟨v,e⟩ := can_read.mpr (fun j u => (ih (i := j)).mpr (deps j u))
          exact seek_defined m e

-- A group of unknowns with no source of information cannot supply
-- its own seed, even if all its equations have the same shape.
theorem unseeded {qs : Equations} (inside : Nat → Prop)
    (cycle : ∀ i t, inside i → (Term.slot i,t) ∈ rules qs →
      ∃ j, uses j t = true ∧ inside j)
    (n i : Nat) (inGroup : inside i) : collect qs n i = none := by
  have unreachable : ∀ {k j}, Reach qs k j → ¬ inside j := by
    intro k j path
    induction path with
    | keep _ ih => exact ih
    | learn m _ ih =>
      intro live
      obtain ⟨w,u,g⟩ := cycle _ _ live m
      exact ih w u g
  cases h : collect qs n i with
  | none => rfl
  | some v => exact absurd inGroup (unreachable (reached.mp ⟨v,h⟩))

def agrees (p : Info) (q : Constraint) : Bool :=
  match read p q.1, read p q.2 with
  | some a, some b => decide (a = b)
  | _, _ => false

theorem agrees_iff {p : Info} {q : Constraint} :
    agrees p q = true ↔ ∃ v, read p q.1 = some v ∧ read p q.2 = some v := by
  cases a : read p q.1 <;> cases b : read p q.2 <;> simp [agrees,a,b,eq_comm]

def answer (qs : Equations) (n : Nat) (t : Term) : Option Value :=
  let p := collect qs n
  if qs.all (agrees p) then read p t else none

def Known (qs : Equations) (n : Nat) (t : Term) : Prop :=
  ∀ i, uses i t = true → Reach qs n i

def Ready (qs : Equations) (n : Nat) (t : Term) : Prop :=
  Known qs n t ∧ ∀ q ∈ qs, Known qs n q.1 ∧ Known qs n q.2

theorem known {qs : Equations} {n : Nat} {t : Term} :
    Known qs n t ↔ ∃ v, read (collect qs n) t = some v := by
  simp only [Known,can_read,reached]

-- The completion below is used only to exhibit existence. Any model
-- agrees on every reported result, including on a partially read head.
theorem sound {qs : Equations} {n : Nat} {t : Term} {v : Value}
    (ok : answer qs n t = some v) :
    Ready qs n t ∧ (∃ ρ, Models qs ρ) ∧ ∀ ρ, Models qs ρ → eval ρ t = v := by
  unfold answer at ok
  dsimp only at ok
  split at ok
  · next yes =>
    have all := List.all_eq_true.mp yes
    refine ⟨⟨known.mpr ⟨v,ok⟩,?_⟩,?_,fun _ h => read_sound (forced h n) ok⟩
    · intro q m
      obtain ⟨a,l,r⟩ := agrees_iff.mp (all q m)
      exact ⟨known.mpr ⟨a,l⟩,known.mpr ⟨a,r⟩⟩
    · let ρ : Assignment := fun i => (collect qs n i).getD (.head 0)
      have good : Accurate (collect qs n) ρ := by
        intro i w h
        simp [ρ,h]
      refine ⟨ρ,?_⟩
      intro q m
      obtain ⟨a,l,r⟩ := agrees_iff.mp (all q m)
      exact (read_sound good l).trans (read_sound good r).symm
  · contradiction

theorem complete {qs : Equations} {n : Nat} {t : Term} {ρ : Assignment}
    (ok : Models qs ρ) (ready : Ready qs n t) :
    answer qs n t = some (eval ρ t) := by
  have acc := forced ok n
  have all : qs.all (agrees (collect qs n)) = true := by
    apply List.all_eq_true.mpr
    intro q m
    obtain ⟨a,l⟩ := known.mp (ready.2 q m).1
    obtain ⟨b,r⟩ := known.mp (ready.2 q m).2
    have eq := (read_sound acc l).symm.trans ((ok q m).trans (read_sound acc r))
    exact agrees_iff.mpr ⟨a,l,by rw [eq,r]⟩
  obtain ⟨v,h⟩ := known.mp ready.1
  simp [answer,all,read_sound acc h,h]

theorem conflict {qs : Equations} (bad : ¬ ∃ ρ, Models qs ρ) (n : Nat) (t : Term) :
    answer qs n t = none := by
  cases h : answer qs n t with
  | none => rfl
  | some v => exact absurd (sound h).2.1 bad

theorem later {qs rs : Equations} (subset : ∀ q ∈ qs, q ∈ rs) {n m i : Nat}
    (nm : n ≤ m) (h : Reach qs n i) : Reach rs m i := by
  suffices Reach rs n i by
    induction nm with
    | refl => exact this
    | step _ ih => exact .keep ih
  clear nm
  induction h with
  | keep _ ih => exact .keep ih
  | learn hit _ ih =>
    refine .learn ?_ ih
    rcases List.mem_append.mp hit with k | k
    · exact List.mem_append_left _ (subset _ k)
    · obtain ⟨a,m,e⟩ := List.mem_map.mp k
      exact List.mem_append_right _ (List.mem_map.mpr ⟨a,subset _ m,e⟩)

theorem reorder {qs rs : Equations} {n m : Nat} {t : Term} {v : Value}
    (same : ∀ q, q ∈ qs ↔ q ∈ rs) (nm : n ≤ m) (solved : answer qs n t = some v) :
    answer rs m t = some v := by
  obtain ⟨ready,⟨ρ,ok⟩,fixed⟩ := sound solved
  have extend : ∀ u, Known qs n u → Known rs m u :=
    fun _ known i uses => later (fun q => (same q).mp) nm (known i uses)
  rw [← fixed ρ ok]
  apply complete (ρ := ρ) (fun q a => ok q ((same q).mpr a))
  refine ⟨extend t ready.1,?_⟩
  intro q a
  obtain ⟨l,r⟩ := ready.2 q ((same q).mpr a)
  exact ⟨extend _ l,extend _ r⟩

def settled (p : Info) (q : Constraint) : Bool :=
  match q.1 with
  | .slot i => (p i).isSome || (read p q.2).isNone
  | _ => true

def closed (qs : Equations) (n : Nat) := (rules qs).all (settled (collect qs n))

theorem settled_step {qs : Equations} {n : Nat} (stop : closed qs n = true)
    {t : Term} {i : Nat} (hit : (Term.slot i,t) ∈ rules qs)
    (deps : Known qs n t) : Reach qs n i := by
  obtain ⟨v,a⟩ := known.mp deps
  have h := List.all_eq_true.mp stop _ hit
  apply reached.mp
  cases e : collect qs n i <;> simp [settled,a,e] at h ⊢

theorem fixed {qs : Equations} {n : Nat} (stop : closed qs n = true)
    {k i : Nat} (path : Reach qs k i) : Reach qs n i := by
  induction path with
  | keep _ ih => exact ih
  | learn hit _ ih => exact settled_step stop hit ih

-- Validate the stopping condition before classifying a refusal. Lack
-- of fuel is never reported as a missing input or a contradiction.
theorem refused {qs : Equations} {n : Nat} {t : Term} (stop : closed qs n = true)
    (no : answer qs n t = none) (k : Nat) : answer qs k t = none := by
  cases h : answer qs k t with
  | none => rfl
  | some v =>
    obtain ⟨⟨goal,all⟩,⟨ρ,ok⟩,_⟩ := sound h
    have done : ∀ x, Known qs k x → Known qs n x :=
      fun _ yes i u => fixed stop (yes i u)
    have r : Ready qs n t :=
      ⟨done _ goal,fun q m => ⟨done _ (all q m).1,done _ (all q m).2⟩⟩
    rw [complete ok r] at no
    contradiction

-- Decompose a receiver where the same rigid constructor shape is
-- already visible on both sides. Keep each trait argument whole.
def parts : Term → Term → Equations
  | .app a b,.app x y => parts a x ++ parts b y
  | a,x => [(a,x)]

theorem models_join (a b : Equations) (ρ : Assignment) :
    Models (a ++ b) ρ ↔ Models a ρ ∧ Models b ρ := by
  simp only [Models,List.mem_append]
  constructor
  · exact fun h => ⟨fun q m => h q (.inl m), fun q m => h q (.inr m)⟩
  · exact fun ⟨l,r⟩ q m => m.elim (l q) (r q)

theorem models_parts (a x : Term) (ρ : Assignment) :
    Models (parts a x) ρ ↔ eval ρ a = eval ρ x := by
  induction a generalizing x with
  | app a b ia ib =>
    cases x with
    | app x y => simp [parts,models_join,ia,ib,eval]
    | _ => simp [parts,Models]
  | _ => cases x <;> simp [parts,Models]

def inputs : List Term → List Term → Equations
  | [],[] => []
  | a :: left,b :: right => (a,b) :: inputs left right
  | _,_ => [(.head 0,.head 1)]

theorem models_inputs (a x : List Term) (ρ : Assignment) :
    Models (inputs a x) ρ ↔ a.map (eval ρ) = x.map (eval ρ) := by
  induction a generalizing x with
  | nil => cases x <;> simp [inputs,Models,eval]
  | cons a l ih =>
    cases x with
    | nil => simp [inputs,Models,eval]
    | cons b r => simp [inputs,models_cons,ih]

-- The client's application uses only the key fields of the header.
-- The two scopes can reuse every local number. No associated output
-- or implementation body occurs in the propagation equations.
def bind (h q : Header) : Equations :=
  (.head h.traitId, .head q.traitId) ::
  (parts (renumber left h.receiver) (renumber right q.receiver) ++
   inputs (h.inputs.map (renumber left)) (q.inputs.map (renumber right)))

theorem application (h q : Header) (ρ : Assignment) :
    Models (bind h q) ρ ↔ h.apply (ρ ∘ left) = q.apply (ρ ∘ right) := by
  simp [bind,models_cons,models_join,models_parts,models_inputs,eval,
    eval_renumber,Header.apply,List.map_map,Function.comp_def]

theorem scopes (h q : Header) (ρ σ : Assignment) :
    Models (bind h q) (pair ρ σ) ↔ h.apply ρ = q.apply σ := by
  rw [application,pair_left,pair_right]

theorem determines {h q : Header} {extra : Equations} {n : Nat} {t : Term} {v : Value}
    (ok : answer (bind h q ++ extra) n (renumber right t) = some v) :
    (∃ ρ σ, h.apply ρ = q.apply σ ∧ Models extra (pair ρ σ)) ∧
    ∀ ρ σ, h.apply ρ = q.apply σ → Models extra (pair ρ σ) → eval σ t = v := by
  obtain ⟨_,⟨θ,both⟩,eq⟩ := sound ok
  constructor
  · obtain ⟨app,rest⟩ := (models_join _ _ _).mp both
    refine ⟨θ ∘ left,θ ∘ right,(application _ _ _).mp app,?_⟩
    have back : pair (θ ∘ left) (θ ∘ right) = θ := by
      funext i
      simp only [pair,Function.comp_apply,left,right]
      split <;> congr 1 <;> omega
    rwa [back]
  · intro ρ σ hkey add
    have fixed := eq (pair ρ σ) ((models_join _ _ _).mpr ⟨(scopes _ _ _ _).mpr hkey,add⟩)
    rwa [eval_renumber,pair_right] at fixed

namespace Example

-- Link<T, Boxed<T>> for Maker. Slot zero in the impl and slot zero
-- in the caller have different types. The extra fact can arrive last.
def provider : Header :=
  ⟨0,.head 9,[.slot 0,.app (.head 2) (.slot 0)],.slot 0,0⟩
def request : Header := ⟨0,.head 9,[.slot 1,.slot 0],.head 4,7⟩
def seed : Constraint := (.slot (right 1),.head 1)
def goal : Term := .slot (right 0)
def fromLast := bind provider request ++ [seed]

#guard answer fromLast 2 goal = none
#guard answer fromLast 3 goal = some (.app (.head 2) (.head 1))
#guard answer (seed :: bind provider request) 3 goal = answer fromLast 3 goal
#guard answer (bind provider request) 4 goal = none
#guard closed (bind provider request) 0
#guard !closed fromLast 2
#guard closed fromLast 3
#guard answer (fromLast ++ [(goal,.head 1)]) 3 goal = none
#guard answer (bind provider {request with traitId := 1} ++ [seed]) 3 goal = none
#guard answer (bind provider {request with inputs := [.slot 1]} ++ [seed]) 3 goal = none

theorem result (ρ σ : Assignment) (key : provider.apply ρ = request.apply σ)
    (given : σ 1 = .head 1) : σ 0 = .app (.head 2) (.head 1) := by
  have h : answer (bind provider request ++ [seed]) 3 (renumber right (.slot 0)) =
      some (.app (.head 2) (.head 1)) := by decide
  apply (determines h).2 ρ σ key
  simp [Models,seed,eval,show pair ρ σ (right 1) = σ 1 from congrFun (pair_right ρ σ) 1,given]

end Example
end HeaderInputs
