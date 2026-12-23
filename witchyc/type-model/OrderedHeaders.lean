import ColumnIndex

/- Stable filtering of impl headers. The two increasing lists carry
   the original positions. Limit the merge to the earlier entries
   when comparing a declaration against its own group. -/
namespace OrderedHeaders
open Equations HeaderSelection ColumnIndex

abbrev Entry := Nat × Header

def bucket (test : Header → Bool) : Nat → List Header → List Entry
  | _, [] => []
  | start, h :: hs =>
    let rest := bucket test (start + 1) hs
    if test h then (start,h) :: rest else rest

theorem lower {test : Header → Bool} {start : Nat} {hs : List Header} {e : Entry}
    (inside : e ∈ bucket test start hs) : start ≤ e.1 := by
  induction hs generalizing start with
  | nil => contradiction
  | cons h hs ih =>
    simp only [bucket] at inside
    split at inside
    · rcases List.mem_cons.mp inside with rfl | mem
      · exact Nat.le_refl _
      · exact Nat.le_of_succ_le (ih mem)
    · exact Nat.le_of_succ_le (ih inside)

def merge : Nat → List Entry → List Entry → List Entry
  | 0, _, _ => []
  | _+1, [], ys => ys
  | _+1, xs, [] => xs
  | n+1, x :: xs, y :: ys =>
    if x.1 < y.1 then x :: merge n xs (y :: ys)
    else y :: merge n (x :: xs) ys

theorem enough_left {e : Entry} {p q : Header → Bool} {i : Nat} {hs : List Header}
    (before : e.1 < i) (fuel : Nat) (enough : hs.length ≤ fuel) :
    merge (fuel + 1) (e :: bucket p i hs) (bucket q i hs) =
      e :: merge fuel (bucket p i hs) (bucket q i hs) := by
  cases step : bucket q i hs with
  | nil =>
    cases fuel with
    | zero =>
      have same : hs = [] := by simpa using enough
      simp [same, bucket, merge]
    | succ n => cases bucket p i hs <;> rfl
  | cons b bs =>
    have lt : e.1 < b.1 := Nat.lt_of_lt_of_le before (lower (by rw [step]; simp))
    simp [merge, lt]

theorem enough_right {e : Entry} {p q : Header → Bool} {i : Nat} {hs : List Header}
    (before : e.1 < i) (fuel : Nat) (enough : hs.length ≤ fuel) :
    merge (fuel + 1) (bucket p i hs) (e :: bucket q i hs) =
      e :: merge fuel (bucket p i hs) (bucket q i hs) := by
  cases step : bucket p i hs with
  | nil =>
    cases fuel with
    | zero =>
      have same : hs = [] := by simpa using enough
      simp [same, bucket, merge]
    | succ n => rfl
  | cons b bs =>
    have lt : e.1 < b.1 := Nat.lt_of_lt_of_le before (lower (by rw [step]; simp))
    simp [merge, Nat.not_lt_of_ge (Nat.le_of_lt lt)]

theorem ordered (p q : Header → Bool) (separate : ∀ h, p h = true → q h = false)
    (hs : List Header) (i fuel : Nat) (enough : hs.length ≤ fuel) :
    merge fuel (bucket p i hs) (bucket q i hs) = bucket (fun h => p h || q h) i hs := by
  induction hs generalizing i fuel with
  | nil => cases fuel <;> rfl
  | cons h hs ih =>
    cases a : p h with
    | true =>
      cases fuel with
      | zero => simp at enough
      | succ n =>
        have sub : hs.length ≤ n := by simpa using enough
        simp only [bucket, a, separate h a, Bool.true_or, ite_true, Bool.false_eq_true,
          ite_false]
        rw [enough_left (by exact Nat.lt_succ_self i) _ sub, ih _ _ sub]
    | false =>
      cases b : q h with
      | true =>
        cases fuel with
        | zero => simp at enough
        | succ n =>
          have sub : hs.length ≤ n := by simpa using enough
          simp only [bucket, a, b, Bool.false_or, ite_true, Bool.false_eq_true, ite_false]
          rw [enough_right (by exact Nat.lt_succ_self i) _ sub, ih _ _ sub]
      | false =>
        simp only [bucket, a, b, Bool.false_or, Bool.false_eq_true, ite_false]
        exact ih _ _ (Nat.le_of_succ_le enough)

def before (stop : Nat) : List Entry → List Header
  | [] => []
  | (i,h) :: rest => if i < stop then h :: before stop rest else []

theorem too_late (p : Header → Bool) (i : Nat) (hs : List Header) :
    before i (bucket p i hs) = [] := by
  cases step : bucket p i hs with
  | nil => rfl
  | cons e rest =>
    have ge : i ≤ e.1 := lower (by rw [step]; simp)
    simp [before, Nat.not_lt_of_ge ge]

theorem take_bucket (p : Header → Bool) (i n : Nat) (hs : List Header) :
    before (i + n) (bucket p i hs) = (hs.take n).filter p := by
  induction hs generalizing i n with
  | nil => simp [bucket, before]
  | cons h hs ih =>
    cases n with
    | zero => simpa using too_late p i (h :: hs)
    | succ n =>
      have eq : i + (n + 1) = i + 1 + n := by omega
      have step : i < i + 1 + n := by omega
      cases hit : p h <;> simp [bucket, hit, eq, before, step, ih]

def earlier (tag : Header → Option Nat) (query : Option Nat) (n : Nat)
    (hs : List Header) : List Header :=
  match query with
  | none => hs.take n
  | some a =>
    let matchesHead := bucket (fun h => tag h == some a) 0 hs
    let free := bucket (fun h => (tag h).isNone) 0 hs
    before n (merge hs.length matchesHead free)

theorem earlier_eq (tag : Header → Option Nat) (query : Option Nat) (n : Nat)
    (hs : List Header) :
    earlier tag query n hs = (hs.take n).filter (fun h => keep query (tag h)) := by
  cases query with
  | none => exact (List.filter_eq_self.mpr (by intros; rfl)).symm
  | some a =>
    have separate : ∀ h, (tag h == some a) = true → (tag h).isNone = false := by
      intro h hit
      simp [beq_iff_eq.mp hit]
    have eq : (fun h => (tag h == some a) || (tag h).isNone) =
        (fun h => keep (some a) (tag h)) := by
      funext h
      cases tag h <;> simp [keep]
    simp only [earlier, ordered _ _ separate hs 0 _ (Nat.le_refl _), eq]
    simpa using take_bucket (fun h => keep (some a) (tag h)) 0 n hs

/- The filter is parametric in the input. A known head must
   survive application, even when the query has no name for some
   of the constructors in the term language. -/
structure Input where
  tag : Header → Option Nat
  query : Key → Option Nat
  fixed : ∀ h ρ a, tag h = some a → query (h.apply ρ) = some a

def column (i : Nat) : Input :=
  ⟨label i, wanted i, fun _ ρ _ eq => fits_label ⟨ρ,rfl⟩ eq⟩

def receiver : Input :=
  ⟨fun h => rigid h.receiver, fun k => some (outer k.receiver),
    fun _ ρ _ eq => congrArg some (unchanged eq ρ)⟩

def Input.mask (input : Input) (indexable : Nat → Bool) : Input where
  tag h := (input.tag h).filter indexable
  query k := (input.query k).filter indexable
  fixed h ρ a eq := by
    obtain ⟨e,ok⟩ := Option.filter_eq_some_iff.mp eq
    simp [input.fixed h ρ a e, ok]

theorem keeps_fit {h : Header} {k : Key} (input : Input) (fit : Fits h k) :
    keep (input.query k) (input.tag h) = true := by
  obtain ⟨ρ,rfl⟩ := fit
  cases eq : input.tag h with
  | none => cases input.query (h.apply ρ) <;> rfl
  | some a => simp [input.fixed h ρ a eq, keep]

theorem keeps_pair {h g : Header} (input : Input) (hit : Overlap h g) :
    keep (input.tag h) (input.tag g) = true := by
  obtain ⟨_,⟨ρ,rfl⟩,other⟩ := hit
  cases eq : input.tag h with
  | none => rfl
  | some a => rw [← input.fixed h ρ a eq]; exact keeps_fit input other

def candidates (input : Input) (k : Key) (hs : List Header) :=
  earlier input.tag (input.query k) hs.length hs

theorem lookup_same (input : Input) (k : Key) (fuel : Nat) (hs : List Header) :
    lookup fuel k (candidates input k hs) = lookup fuel k hs := by
  simp only [candidates, earlier_eq, List.take_length]
  induction hs with
  | nil => rfl
  | cons h hs ih =>
    cases step : instantiate fuel h k with
    | none => simp [List.filter_cons, lookup, step]; split <;> simp [lookup,step,ih]
    | some ρ =>
      have pass := keeps_fit input ⟨ρ,instantiated step⟩
      simp [pass, lookup, step]

theorem prior {input : Input} {h g : Header} {n : Nat} {hs : List Header}
    (member : g ∈ hs.take n) (both : Overlap h g) :
    g ∈ earlier input.tag (input.tag h) n hs := by
  rw [earlier_eq, List.mem_filter]
  exact ⟨member,keeps_pair input both⟩

/- A strict prefix from the same owner and all blanket entries.
   Each group can index a different input. -/
def comparisons (owner blanket : Input) (h : Header) (n : Nat)
    (own general : List Header) : List Header :=
  earlier owner.tag (owner.tag h) n own ++
    earlier blanket.tag (blanket.tag h) general.length general

theorem checked_pairs {owner blanket : Input} {h g : Header} {n fuel : Nat}
    {own general : List Header}
    (all : (comparisons owner blanket h n own general).all (apart fuel h) = true)
    (member : g ∈ own.take n ++ general) : ¬Overlap h g := by
  intro both
  apply disjoint (List.all_eq_true.mp all g _) both
  unfold comparisons
  rcases List.mem_append.mp member with x | x
  · exact List.mem_append_left _ (prior x both)
  · exact List.mem_append_right _ (prior (by simpa using x) both)

theorem lookup_both (owner blanket : Input) (k : Key) (fuel : Nat) (own general : List Header) :
    lookup fuel k (candidates owner k own ++ candidates blanket k general) =
      lookup fuel k (own ++ general) := by
  have append (xs ys : List Header) :
      lookup fuel k (xs ++ ys) = (lookup fuel k xs).or (lookup fuel k ys) := by
    induction xs with
    | nil => rfl
    | cons h hs ih =>
      cases e : instantiate fuel h k <;> simp [lookup, e, ih]
  rw [append, append, lookup_same, lookup_same]

/- The normalized list may be stored most recent first for checking.
   At a fixed budget a disjoint head can settle a pair whose full
   unification would run out of fuel. Every admitted table must still
   be valid, and acceptance eventually agrees for every valid table. -/
def clear (input : Input) (fuel : Nat) : List Header → Bool
  | [] => true
  | h :: hs =>
    covered h && (earlier input.tag (input.tag h) hs.length hs).all (apart fuel h) &&
      clear input fuel hs

theorem clear_valid {input : Input} {fuel : Nat} {hs : List Header}
    (ok : clear input fuel hs = true) : Valid hs := by
  induction hs with
  | nil => trivial
  | cons h hs ih =>
    simp only [clear, Bool.and_eq_true] at ok
    refine ⟨ok.1.1,?_,ih ok.2⟩
    intro g mem both
    exact disjoint (List.all_eq_true.mp ok.1.2 g (prior (by simpa using mem) both)) both

theorem clear_of_coherent {fuel : Nat} {hs : List Header} (input : Input)
    (ok : coherent fuel hs = true) : clear input fuel hs = true := by
  induction hs with
  | nil => rfl
  | cons h hs ih =>
    simp only [coherent, Bool.and_eq_true, List.all_eq_true] at ok
    simp only [clear, Bool.and_eq_true, earlier_eq, List.take_length, List.all_eq_true]
    exact ⟨⟨ok.1.1, fun g m => ok.1.2 g (List.mem_filter.mp m).1⟩,ih ok.2⟩

def resolve (input : Input) (fuel : Nat) (hs : List Header) (k : Key) : Option Result :=
  if clear input fuel hs then lookup fuel k (candidates input k hs) else none

theorem sound {input : Input} {fuel : Nat} {hs : List Header} {k : Key} {r : Result}
    (ok : resolve input fuel hs k = some r) :
    Valid hs ∧ Supplies hs k r ∧ ∀ s, Supplies hs k s → s = r := by
  unfold resolve at ok
  split at ok
  · next valid =>
    rw [lookup_same] at ok
    have v := clear_valid valid
    obtain ⟨n,enough⟩ := eventually_coherent v
    exact ⟨v,lookup_sound ok,fun _ supply => determined (enough n (Nat.le_refl _)) supply (lookup_sound ok)⟩
  · contradiction

theorem complete {hs : List Header} {k : Key} {r : Result}
    (valid : Valid hs) (supplies : Supplies hs k r) :
    ∃ n, ∀ fuel, n ≤ fuel → ∀ input, resolve input fuel hs k = some r := by
  obtain ⟨n,eventual⟩ := HeaderSelection.complete valid supplies
  refine ⟨n,fun fuel ge input => ?_⟩
  have ok := eventual fuel ge
  unfold select at ok
  split at ok
  · next v => simpa [resolve, clear_of_coherent input v, lookup_same] using ok
  · contradiction

/- Normalize receiver parameters as applications. Count from the
   right of the spine. A variable or an absent argument supplies no
   usable head. -/
def argument : Nat → Term → Option Nat
  | 0, .app _ t => rigid t
  | i+1, .app f _ => argument i f
  | _, _ => none

def actual : Nat → Value → Option Nat
  | 0, .app _ v => some (outer v)
  | i+1, .app f _ => actual i f
  | _, _ => none

theorem argument_fixed {i : Nat} {t : Term} {a : Nat} (ρ : Assignment)
    (eq : argument i t = some a) : actual i (eval ρ t) = some a := by
  induction i generalizing t with
  | zero =>
    cases t with
    | slot | head => contradiction
    | app _ _ => exact congrArg some (unchanged eq ρ)
  | succ i ih =>
    cases t with
    | slot | head => contradiction
    | app _ _ => exact ih eq

def parameter (i : Nat) : Input where
  tag h := argument i h.receiver
  query k := actual i k.receiver
  fixed _ ρ _ eq := argument_fixed ρ eq

/- If direct inputs all have one head, one nominal parameter can
   distinguish otherwise unrelated headers. Read it only when that
   part of the input is already present before substitution. -/
def child (tag : Header → Option Term) (query : Key → Option Value)
    (fixed : ∀ h ρ t, tag h = some t → query (h.apply ρ) = some (eval ρ t))
    (i : Nat) : Input where
  tag h := (tag h).bind (argument i)
  query k := (query k).bind (actual i)
  fixed h ρ _ eq := by
    cases x : tag h with
    | none => simp [x] at eq
    | some t =>
      simp only [x, Option.bind_some] at eq
      simp only [fixed h ρ t x, Option.bind_some]
      exact argument_fixed ρ eq

def childInput (j i : Nat) : Input :=
  child (fun h => h.inputs[j]?) (fun k => k.inputs[j]?) (by
    intro h ρ t eq
    simp [Header.apply, List.getElem?_map, eq]) i

def getTerm : Nat → Term → Option Term
  | 0, .app _ t => some t
  | j+1, .app f _ => getTerm j f
  | _, _ => none

def getValue : Nat → Value → Option Value
  | 0, .app _ v => some v
  | j+1, .app f _ => getValue j f
  | _, _ => none

theorem child_fixed {t u : Term} {i : Nat} (ρ : Assignment) (eq : getTerm i t = some u) :
    getValue i (eval ρ t) = some (eval ρ u) := by
  induction i generalizing t with
  | zero =>
    cases t with
    | slot | head => contradiction
    | app _ _ => cases eq; rfl
  | succ _ ih =>
    cases t with
    | slot | head => contradiction
    | app _ _ => exact ih eq

def childReceiver (j i : Nat) : Input :=
  child (fun h => getTerm j h.receiver) (fun k => getValue j k.receiver)
    (fun _ ρ _ eq => child_fixed ρ eq) i

def unindexed : Input := receiver.mask (fun _ => false)

theorem unindexed_all (k : Key) (hs : List Header) : candidates unindexed k hs = hs := by
  change hs.take hs.length = hs
  exact List.take_length

/- A failed lookup is insufficient evidence of absence. Each
   retained header must conflict with the key. A disagreement in
   rigid heads discharges this obligation for every removed header. -/
def check (input : Input) (fuel : Nat) (hs : List Header) (k : Key) : Option (Option Result) :=
  if clear input fuel hs then
    let next := candidates input k hs
    match lookup fuel k next with
    | some r => some (some r)
    | none => if next.all (excludes fuel k) then some none else none
  else none

theorem present {input : Input} {fuel : Nat} {hs : List Header} {k : Key} {r : Result}
    (ok : check input fuel hs k = some (some r)) :
    Valid hs ∧ Supplies hs k r ∧ ∀ s, Supplies hs k s → s = r := by
  apply sound (input := input) (fuel := fuel)
  unfold check at ok
  split at ok
  · next v =>
    cases found : lookup fuel k (candidates input k hs) with
    | none => simp [found] at ok
    | some s =>
      simp [found] at ok
      simp [resolve,v,found,ok]
  · contradiction

theorem absent {input : Input} {fuel : Nat} {hs : List Header} {k : Key}
    (ok : check input fuel hs k = some none) :
    Valid hs ∧ ∀ h ∈ hs, ¬Fits h k := by
  unfold check at ok
  split at ok
  · next v =>
    refine ⟨clear_valid v,?_⟩
    cases found : lookup fuel k (candidates input k hs) with
    | some s => simp [found] at ok
    | none =>
      simp [found] at ok
      intro h mem fit
      apply missing (List.all_eq_true.mpr ok) h _ fit
      simp only [candidates, earlier_eq, List.take_length, List.mem_filter]
      exact ⟨mem,keeps_fit input fit⟩
  · contradiction

end OrderedHeaders
