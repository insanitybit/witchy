import EquationDecision

/- Compare erased, well-scoped impl patterns. The trait, receiver
   and ordered inputs determine the impl. Its output is a result.
   Each header has a private numbering of slots. The same slot may
   occur under different constructors or in several arguments. -/
namespace HeaderSelection
open Equations

structure Header where
  traitId : Nat
  receiver : Term
  inputs : List Term
  output : Term
  bodyId : Nat
  deriving DecidableEq

structure Key where
  traitId : Nat
  receiver : Value
  inputs : List Value
  deriving DecidableEq

def Header.apply (h : Header) (ρ : Assignment) : Key :=
  ⟨h.traitId, eval ρ h.receiver, h.inputs.map (eval ρ)⟩

def Fits (h : Header) (k : Key) : Prop := ∃ ρ, h.apply ρ = k

def Overlap (h g : Header) : Prop := ∃ k, Fits h k ∧ Fits g k

def spine : List Term → Term
  | [] => .head 0
  | v :: vs => .app v (spine vs)

def values : List Value → Value
  | [] => .head 0
  | v :: vs => .app v (values vs)

theorem values_eq {xs ys : List Value} :
    values xs = values ys ↔ xs = ys := by
  induction xs generalizing ys with
  | nil => cases ys <;> simp [values]
  | cons x xs ih => cases ys <;> simp [values, ih]

def Header.pattern (h : Header) : Term :=
  .app (.head h.traitId) (.app h.receiver (spine h.inputs))

def Key.encode (k : Key) : Value :=
  .app (.head k.traitId) (.app k.receiver (values k.inputs))

theorem key_eq {k l : Key} : k.encode = l.encode ↔ k = l := by
  cases k; cases l; simp [Key.encode, values_eq]

theorem eval_spine (ρ : Assignment) (xs : List Term) :
    eval ρ (spine xs) = values (xs.map (eval ρ)) := by
  induction xs with
  | nil => rfl
  | cons x xs ih => simp [spine, eval, ih, values]

theorem pattern_eval (ρ : Assignment) (h : Header) :
    eval ρ h.pattern = (h.apply ρ).encode := by
  simp [Header.pattern, Header.apply, Key.encode, eval, eval_spine]

def renumber (f : Nat → Nat) : Term → Term
  | .head i => .head i
  | .slot i => .slot (f i)
  | .app a b => .app (renumber f a) (renumber f b)

theorem eval_renumber (f : Nat → Nat) (ρ : Assignment) (t : Term) :
    eval ρ (renumber f t) = eval (ρ ∘ f) t := by
  induction t <;> simp_all [renumber, eval]

def left (i : Nat) := 2 * i
def right (i : Nat) := 2 * i + 1
def pair (ρ σ : Assignment) : Assignment :=
  fun i => if i % 2 = 0 then ρ (i / 2) else σ (i / 2)

theorem pair_left (ρ σ : Assignment) : pair ρ σ ∘ left = ρ := by
  funext i
  simp [Function.comp, left, pair]

theorem pair_right (ρ σ : Assignment) : pair ρ σ ∘ right = σ := by
  funext i
  simp only [Function.comp, pair]
  split
  · next h => unfold right at h; omega
  · rw [show right i / 2 = i by unfold right; omega]

def joint (h g : Header) : Equations :=
  [(renumber left h.pattern, renumber right g.pattern)]

theorem jointly (h g : Header) (ρ : Assignment) :
    Models (joint h g) ρ ↔ h.apply (ρ ∘ left) = g.apply (ρ ∘ right) := by
  simp [Models, joint, eval_renumber, pattern_eval, key_eq]

theorem independent (h g : Header) :
    (∃ ρ, Models (joint h g) ρ) ↔ Overlap h g := by
  constructor
  · rintro ⟨ρ,m⟩
    exact ⟨_, ⟨_,rfl⟩, ⟨_, ((jointly h g ρ).mp m).symm⟩⟩
  · rintro ⟨k,⟨ρ,ha⟩,⟨σ,hb⟩⟩
    refine ⟨pair ρ σ, (jointly h g _).mpr ?_⟩
    rw [pair_left, pair_right, ha, hb]

def apart (fuel : Nat) (h g : Header) : Bool :=
  match solve fuel (joint h g) with
  | .conflict => true
  | _ => false

theorem apart_iff (fuel : Nat) (h g : Header) :
    apart fuel h g = true ↔ solve fuel (joint h g) = .conflict := by
  unfold apart
  cases solve fuel (joint h g) <;> simp

theorem disjoint {fuel : Nat} {h g : Header} (ok : apart fuel h g = true) :
    ¬Overlap h g := by
  rw [← independent]
  exact fun ⟨ρ, m⟩ => conflict_impossible ((apart_iff _ _ _).mp ok) ρ m

theorem eventually_apart (h g : Header) :
    ¬Overlap h g ↔ ∃ fuel, ∀ n, fuel ≤ n → apart n h g = true := by
  rw [← independent, not_exists, eventually_conflict]
  simp only [apart_iff]

theorem eventually_meet (h g : Header) :
    Overlap h g ↔ ∃ fuel plan, ∀ n, fuel ≤ n → solve n (joint h g) = .accept plan := by
  rw [← independent, eventually_accept]

/- Every slot the output reads must be determined by the key. -/
def covered (h : Header) : Bool :=
  (slots h.output).all fun i => decide (i ∈ slots h.pattern)

theorem reads {ρ σ : Assignment} {t : Term} (v : eval ρ t = eval σ t)
    {i : Nat} (inside : i ∈ slots t) : ρ i = σ i := by
  induction t with
  | head j => simp [slots] at inside
  | slot j => simp [slots] at inside; exact inside.symm ▸ v
  | app a b ha hb =>
    simp [eval] at v
    simp [slots] at inside
    exact inside.elim (ha v.1) (hb v.2)

theorem writes {ρ σ : Assignment} (t : Term) (agree : ∀ i ∈ slots t, ρ i = σ i) :
    eval ρ t = eval σ t := by
  induction t with
  | head j => rfl
  | slot j => exact agree j (by simp [slots])
  | app a b ha hb =>
    simp only [eval]
    rw [ha (fun i m => agree i (by simp [slots, m])),
        hb (fun i m => agree i (by simp [slots, m]))]

theorem output_eq {h : Header} {ρ σ : Assignment}
    (valid : covered h = true) (e : h.apply ρ = h.apply σ) :
    eval ρ h.output = eval σ h.output := by
  simp [covered] at valid
  have x : eval ρ h.pattern = eval σ h.pattern := by rw [pattern_eval, pattern_eval, e]
  exact writes _ fun i m => reads x (valid i m)

def ground : Value → Term
  | .head i => .head i
  | .app a b => .app (ground a) (ground b)

theorem fixed (ρ : Assignment) (v : Value) : eval ρ (ground v) = v := by
  induction v <;> simp_all [ground, eval]

def request (h : Header) (k : Key) : Equations := [(h.pattern, ground k.encode)]

theorem request_iff (h : Header) (k : Key) (ρ : Assignment) :
    Models (request h k) ρ ↔ h.apply ρ = k := by
  simp [Models, request, fixed, pattern_eval, key_eq]

def instantiate (fuel : Nat) (h : Header) (k : Key) : Option Assignment :=
  match solve fuel (request h k) with
  | .accept plan => some (realize plan fun _ => .head 0)
  | _ => none

theorem instantiated {fuel : Nat} {h : Header} {k : Key} {ρ : Assignment}
    (ok : instantiate fuel h k = some ρ) : h.apply ρ = k := by
  unfold instantiate at ok
  split at ok
  · next plan eq =>
    cases ok
    exact (request_iff h k _).mp (witness eq _)
  all_goals contradiction

theorem eventually_fits (h : Header) (k : Key) :
    Fits h k ↔ ∃ fuel ρ, ∀ n, fuel ≤ n → instantiate n h k = some ρ := by
  constructor
  · rintro ⟨ρ,v⟩
    obtain ⟨fuel,plan,works⟩ := (eventually_accept (request h k)).mp ⟨ρ,(request_iff h k ρ).mpr v⟩
    refine ⟨fuel,realize plan (fun _ => .head 0),fun n m => ?_⟩
    simp only [instantiate, works n m]
  · rintro ⟨fuel,ρ,ok⟩
    exact ⟨ρ, instantiated (ok fuel (Nat.le_refl _))⟩

def coherent (fuel : Nat) : List Header → Bool
  | [] => true
  | h :: rest => covered h && rest.all (apart fuel h) && coherent fuel rest

theorem coverage {fuel : Nat} {hs : List Header} {h : Header}
    (ok : coherent fuel hs = true) (m : h ∈ hs) : covered h = true := by
  induction hs with
  | nil => contradiction
  | cons g hs ih =>
    simp [coherent] at ok
    rcases List.mem_cons.mp m with rfl | n
    · exact ok.1.1
    · exact ih ok.2 n

theorem unique {fuel : Nat} {hs : List Header} {k : Key} {h g : Header}
    (ok : coherent fuel hs = true) (m : h ∈ hs) (n : g ∈ hs)
    (a : Fits h k) (b : Fits g k) : h = g := by
  induction hs with
  | nil => contradiction
  | cons f hs ih =>
    simp [coherent] at ok
    rcases List.mem_cons.mp m with rfl | mh
    · rcases List.mem_cons.mp n with rfl | ng
      · rfl
      · exact False.elim (disjoint (ok.1.2 g ng) ⟨k,a,b⟩)
    · rcases List.mem_cons.mp n with rfl | ng
      · exact False.elim (disjoint (ok.1.2 h mh) ⟨k,b,a⟩)
      · exact ih ok.2 mh ng

structure Result where
  bodyId : Nat
  output : Value
  deriving DecidableEq, Repr

def Header.result (h : Header) (ρ : Assignment) : Result :=
  ⟨h.bodyId, eval ρ h.output⟩

def lookup (fuel : Nat) (k : Key) : List Header → Option Result
  | [] => none
  | h :: hs =>
    match instantiate fuel h k with
    | some ρ => some (h.result ρ)
    | none => lookup fuel k hs

def select (fuel : Nat) (hs : List Header) (k : Key) : Option Result :=
  if coherent fuel hs then lookup fuel k hs else none

def Supplies (hs : List Header) (k : Key) (r : Result) : Prop :=
  ∃ h ∈ hs, ∃ ρ, h.apply ρ = k ∧ h.result ρ = r

theorem lookup_sound {fuel : Nat} {k : Key} {hs : List Header} {r : Result}
    (ok : lookup fuel k hs = some r) : Supplies hs k r := by
  induction hs with
  | nil => contradiction
  | cons h hs ih =>
    cases eq : instantiate fuel h k with
    | none =>
      obtain ⟨g,m,ρ,a,b⟩ := ih (by simpa [lookup, eq] using ok)
      exact ⟨g,List.mem_cons_of_mem _ m,ρ,a,b⟩
    | some ρ =>
      exact ⟨h,List.mem_cons_self ..,ρ,instantiated eq,by simpa [lookup, eq] using ok⟩

theorem determined {fuel : Nat} {k : Key} {hs : List Header} {r s : Result}
    (v : coherent fuel hs = true) (a : Supplies hs k r) (b : Supplies hs k s) : r = s := by
  obtain ⟨h,m,ρ,x,rfl⟩ := a
  obtain ⟨g,n,σ,y,rfl⟩ := b
  have eq := unique v m n ⟨ρ,x⟩ ⟨σ,y⟩
  subst g
  simp [Header.result, output_eq (coverage v m) (x.trans y.symm)]

theorem sound {fuel : Nat} {k : Key} {hs : List Header} {r : Result}
    (ok : select fuel hs k = some r) :
    Supplies hs k r ∧ ∀ s, Supplies hs k s → s = r := by
  unfold select at ok
  split at ok
  · next v => exact ⟨lookup_sound ok, fun _ b => determined v b (lookup_sound ok)⟩
  · contradiction

/- Completeness is eventual. A bounded comparison may refuse to
   establish apartness. It must never silently skip an ambiguous pair. -/
def Valid : List Header → Prop
  | [] => True
  | h :: hs => covered h = true ∧ (∀ g ∈ hs, ¬Overlap h g) ∧ Valid hs

theorem valid {fuel : Nat} {hs : List Header} (ok : coherent fuel hs = true) :
    Valid hs := by
  induction hs with
  | nil => trivial
  | cons h hs ih =>
    simp [coherent] at ok
    exact ⟨ok.1.1,fun g m => disjoint (ok.1.2 g m),ih ok.2⟩

theorem finite_budget (hs : List Header) (h : Header) (clear : ∀ g ∈ hs, ¬Overlap h g) :
    ∃ fuel, ∀ n, fuel ≤ n → hs.all (apart n h) = true := by
  induction hs with
  | nil => exact ⟨0, fun _ _ => rfl⟩
  | cons g hs ih =>
    obtain ⟨i,x⟩ := (eventually_apart h g).mp (clear g (List.mem_cons_self ..))
    obtain ⟨j,y⟩ := ih (fun t m => clear t (List.mem_cons_of_mem _ m))
    refine ⟨max i j,fun n step => ?_⟩
    rw [List.all_cons, x n (by omega), y n (by omega)]
    rfl

theorem eventually_coherent {hs : List Header} (ok : Valid hs) :
    ∃ fuel, ∀ n, fuel ≤ n → coherent n hs = true := by
  induction hs with
  | nil => exact ⟨0,fun _ _ => rfl⟩
  | cons h hs ih =>
    obtain ⟨covered,clear,tail⟩ := ok
    obtain ⟨i,x⟩ := finite_budget hs h clear
    obtain ⟨j,y⟩ := ih tail
    refine ⟨max i j,fun n step => ?_⟩
    rw [coherent, covered, x n (by omega), y n (by omega)]
    rfl

theorem found {fuel : Nat} {k : Key} {hs : List Header} {h : Header}
    {ρ : Assignment} (m : h ∈ hs) (ok : instantiate fuel h k = some ρ) :
    ∃ s, lookup fuel k hs = some s := by
  induction hs with
  | nil => contradiction
  | cons g hs ih =>
    rcases List.mem_cons.mp m with rfl | n
    · simp [lookup, ok]
    · cases eq : instantiate fuel g k with
      | none => simpa [lookup, eq] using ih n
      | some σ => simp [lookup, eq]

theorem complete {k : Key} {hs : List Header} {r : Result}
    (ok : Valid hs) (supplies : Supplies hs k r) :
    ∃ fuel, ∀ n, fuel ≤ n → select n hs k = some r := by
  obtain ⟨i,coh⟩ := eventually_coherent ok
  obtain ⟨h,m,ρ,hk,hr⟩ := supplies
  obtain ⟨j,σ,pick⟩ := (eventually_fits h k).mp ⟨ρ,hk⟩
  refine ⟨max i j,fun n step => ?_⟩
  have v := coh n (by omega)
  obtain ⟨s,choice⟩ := found m (pick n (by omega))
  have eq := determined v (lookup_sound choice) ⟨h,m,ρ,hk,hr⟩
  simp [select,v,choice,eq]

theorem stable {k : Key} {hs gs : List Header} {r s : Result} {m n : Nat}
    (p : hs.Perm gs) (a : select m hs k = some r) (b : select n gs k = some s) :
    r = s := by
  obtain ⟨h,mem,ρ,eq,v⟩ := (sound a).1
  exact (sound b).2 r ⟨h,p.mem_iff.mp mem,ρ,eq,v⟩

theorem collision {fuel : Nat} {h g : Header} {plan : List Binding}
    (ok : solve fuel (joint h g) = .accept plan) : Overlap h g :=
  (independent _ _).mp ⟨_,witness ok (fun _ => .head 0)⟩

def excludes (fuel : Nat) (k : Key) (h : Header) : Bool :=
  match solve fuel (request h k) with
  | .conflict => true
  | _ => false

theorem missing {fuel : Nat} {k : Key} {hs : List Header}
    (ok : hs.all (excludes fuel k) = true) : ∀ h ∈ hs, ¬Fits h k := by
  rintro h m ⟨ρ,use_h⟩
  have hm := List.all_eq_true.mp ok h m
  have neq : solve fuel (request h k) = .conflict := by
    unfold excludes at hm
    cases eq : solve fuel (request h k) <;> simp_all
  exact conflict_impossible neq ρ ((request_iff _ _ _).mpr use_h)

theorem missing_eventually (k : Key) (hs : List Header) (no : ∀ h ∈ hs, ¬Fits h k) :
    ∃ fuel, ∀ n, fuel ≤ n → hs.all (excludes n k) = true := by
  induction hs with
  | nil => exact ⟨0, fun _ _ => rfl⟩
  | cons h hs ih =>
    have impossible : ∀ ρ, ¬Models (request h k) ρ := by
      intro ρ m
      exact no h (List.mem_cons_self ..) ⟨ρ,(request_iff _ _ _).mp m⟩
    obtain ⟨i,x⟩ := (eventually_conflict _).mp impossible
    obtain ⟨j,y⟩ := ih (fun t m => no t (List.mem_cons_of_mem _ m))
    refine ⟨max i j,fun n step => ?_⟩
    rw [List.all_cons, y n (by omega)]
    simp [excludes, x n (by omega)]

end HeaderSelection
