import Defaults

/- Mixed trailing defaults. A written prefix may end within the type
   parameters, exactly at the boundary, or inside the scalar parameters.
   No phase may insert a scalar before an omitted type. -/
namespace MixedDefaults
open Scope Formation Defaults

theorem well_parts {s : Context} {ks : List Kind} {left right : List Input} :
    Well s ks (left ++ right) ↔
      Well s ks left ∧ Well s (ks ++ left.map Input.kind) right := by
  induction left generalizing ks with
  | nil => simp [Well]
  | cons d ds ih => simp [Well, ih, and_assoc]

theorem supplied_length {s g : Context} {ks : List Kind} {xs : List Term}
    (h : Supplied s g ks xs) : ks.length = xs.length := by
  induction ks generalizing xs with
  | nil => cases xs <;> simp_all [Supplied]
  | cons _ _ ih =>
    cases xs with
    | nil => simp [Supplied] at h
    | cons _ _ => exact congrArg Nat.succ (ih h.2)

theorem written_length {s g : Context} {ds : List Input} {ys : List Term}
    (h : Written s g ds ys) : ys.length ≤ ds.length := by
  induction ys generalizing ds with
  | nil => simp
  | cons _ _ ih =>
    cases ds with
    | nil => simp [Written] at h
    | cons _ _ => exact Nat.succ_le_succ (ih h.2)

theorem written_parts {s g : Context} {left right : List Input} {ys : List Term} :
    Written s g (left ++ right) ys ↔
      Written s g left (ys.take left.length) ∧ Written s g right (ys.drop left.length) := by
  induction left generalizing ys with
  | nil => simp [Written]
  | cons _ _ ih => cases ys <;> simp [Written, ih, and_assoc]

theorem extend_parts (xs : List Term) (left right : List Input) (ys : List Term) :
    extend xs (left ++ right) ys =
      extend (extend xs left (ys.take left.length)) right (ys.drop left.length) := by
  induction left generalizing xs ys with
  | nil => simp [extend]
  | cons d ds ih =>
    cases ys with
    | nil => simpa [extend] using ih (xs ++ [instantiate xs d]) []
    | cons y ys => simpa [extend] using ih (xs ++ [y]) ys

def splitFill (s g : Context) (ks : List Kind) (xs : List Term)
    (left right : List Input) (ys : List Term) : Option (List Term) := do
  let given ← fill s g ks xs left (ys.take left.length)
  fill s g (ks ++ left.map Input.kind) given right (ys.drop left.length)

theorem split_eq (s g : Context) (ks : List Kind) (xs : List Term)
    (left right : List Input) (ys : List Term) :
    splitFill s g ks xs left right ys = fill s g ks xs (left ++ right) ys := by
  apply Option.ext
  intro zs
  unfold splitFill
  cases first : fill s g ks xs left (ys.take left.length) with
  | none =>
    change none = some zs ↔ _
    rw [fill_iff, well_parts, written_parts]
    constructor
    · intro impossible
      contradiction
    rintro ⟨⟨a,_⟩, b, ⟨c,_⟩, _⟩
    have ok : fill s g ks xs left (ys.take left.length) =
        some (extend xs left (ys.take left.length)) := fill_iff.mpr ⟨a,b,c,rfl⟩
    rw [first] at ok
    contradiction
  | some args =>
    obtain ⟨a,b,c,rfl⟩ := fill_iff.mp first
    have supplied := extend_typed a b c
    simp [fill_iff, well_parts, written_parts, extend_parts, a, b, c, supplied]

-- Completed prefixes are canonical. Replacing any initial segment
-- by its completed arguments cannot change any later default.
theorem written_complete {s g : Context} {ks : List Kind} {xs ys : List Term}
    {ds : List Input} (h : Supplied s g (ks ++ ds.map Input.kind) (xs ++ ys))
    (eq : ks.length = xs.length) : Supplied s g (ds.map Input.kind) ys := by
  induction ks generalizing xs with
  | nil => cases xs <;> simp_all
  | cons _ _ ih =>
    cases xs with
    | nil => simp at eq
    | cons _ _ => exact ih h.2 (by simpa using eq)

theorem explicit {s g : Context} {ks : List Kind} {xs ys zs : List Term}
    {ds : List Input} (ok : fill s g ks xs ds ys = some zs) :
    fill s g ks xs ds (zs.drop xs.length) = some zs := by
  obtain ⟨h,a,w,e⟩ := fill_iff.mp ok
  obtain ⟨rest,rfl⟩ := keeps_arguments ok
  have t := fill_typed ok
  rw [List.append_assoc] at t ⊢
  have full := written_complete t (supplied_length a)
  rw [fill_iff, List.drop_left]
  refine ⟨h,a,?_⟩
  generalize ys ++ rest = tail at full ⊢
  clear ok e h a w t
  induction ds generalizing xs tail with
  | nil => cases tail <;> simp_all [Written, Supplied, extend]
  | cons d ds ih =>
    cases tail with
    | nil => simp [Supplied] at full
    | cons y ys =>
      obtain ⟨hw,he⟩ := ih (xs := xs ++ [y]) ys full.2
      exact ⟨⟨full.1,hw⟩, by simpa [extend] using he⟩

theorem split_some {s g : Context} {ks : List Kind} {xs ys zs : List Term}
    {left right : List Input} :
    fill s g ks xs (left ++ right) ys = some zs ↔
    ∃ middle, fill s g ks xs left (ys.take left.length) = some middle ∧
      fill s g (ks ++ left.map Input.kind) middle right (ys.drop left.length) = some zs := by
  rw [← split_eq]
  unfold splitFill
  cases f : fill s g ks xs left (ys.take left.length) <;> simp

theorem suffix_length {s g : Context} {ks : List Kind} {xs ys zs : List Term}
    {ds : List Input} (ok : fill s g ks xs ds ys = some zs) :
    (zs.drop xs.length).length = ds.length := by
  have a := supplied_length (fill_iff.mp ok).2.1
  have b := supplied_length (fill_typed ok)
  simp only [List.length_append, List.length_map] at b
  simp only [List.length_drop]
  omega

theorem result_prefix {s g : Context} {ks : List Kind} {xs ys zs : List Term}
    {ds : List Input} (ok : fill s g ks xs ds ys = some zs) : zs.take xs.length = xs := by
  obtain ⟨tail, rfl⟩ := keeps_arguments ok
  simp

-- This includes every position in a mixed list, even a position
-- after a defaulted type and before an earlier-slot scalar reference.
theorem write_through {s g : Context} {ks : List Kind} {xs ys zs : List Term}
    {left right : List Input}
    (ok : fill s g ks xs (left ++ right) ys = some zs) :
    fill s g ks xs (left ++ right)
      (((zs.drop xs.length).take left.length) ++ ys.drop left.length) = some zs := by
  obtain ⟨mid, start, finish⟩ := split_some.mp ok
  have same : (zs.drop xs.length).take left.length = mid.drop xs.length := by
    have h := suffix_length start
    have pre := result_prefix finish
    have l := supplied_length (fill_typed start)
    have a := supplied_length (fill_iff.mp start).2.1
    simp only [List.length_append, List.length_map] at l
    have n : xs.length + left.length = mid.length := by omega
    rw [List.take_drop, n, pre]
  rw [same, split_some]
  refine ⟨mid, ?_, ?_⟩
  · rw [← suffix_length start, List.take_left]
    exact explicit start
  · rw [← suffix_length start, List.drop_left, suffix_length start]
    exact finish

def verify (s g : Context) (ks : List Kind) (xs : List Term)
    (left right : List Input) (ys expected : List Term) : Bool :=
  decide (splitFill s g ks xs left right ys = some expected)

theorem verify_iff {s g : Context} {ks : List Kind} {xs ys zs : List Term}
    {left right : List Input} :
    verify s g ks xs left right ys zs = true ↔
    Well s ks (left ++ right) ∧ Supplied s g ks xs ∧
    Written s g (left ++ right) ys ∧ extend xs (left ++ right) ys = zs := by
  simp [verify, split_eq, fill_iff]

theorem one_key {s g : Context} {ks : List Kind} {xs ys a b : List Term}
    {left right : List Input}
    (h : verify s g ks xs left right ys a = true)
    (k : verify s g ks xs left right ys b = true) : a = b := by
  exact (verify_iff.mp h).2.2.2.symm.trans (verify_iff.mp k).2.2.2

-- A shared view may abbreviate its closed key only if the omitted
-- inputs do not depend on the hidden receiver. Test free occurrences
-- under binders, including when a fresh lifetime also has index zero.
def uses (i : Nat) : Term → Bool
  | .var j => decide (i = j)
  | .head _ => false
  | .app f x => uses i f || uses i x
  | .every p => uses (i + 1) p

theorem uses_iff (i : Nat) (t : Term) : uses i t = true ↔ Free i t := by
  induction t generalizing i with
  | var j =>
    simp only [uses, decide_eq_true_eq]
    exact ⟨fun h => h ▸ Free.var, fun h => by cases h; rfl⟩
  | head => constructor <;> intro h <;> cases h
  | app f x ih jh =>
    rw [uses, Bool.or_eq_true, ih, jh]
    constructor
    · exact fun h => h.elim Free.left Free.right
    · intro h
      cases h with
      | left p => exact .inl p
      | right p => exact .inr p
  | every p ih =>
    rw [uses, ih]
    exact ⟨Free.every, fun h => by cases h; assumption⟩

theorem unaffected {t : Term} {u v : Nat → Term}
    (agree : ∀ i, Free i t → u i = v i) : subst u t = subst v t := by
  induction t generalizing u v with
  | var => exact agree _ Free.var
  | head => rfl
  | app _ _ ih jh =>
    simp only [subst, ih (u := u) (v := v) (fun i h => agree i (.left h)),
      jh (u := u) (v := v) (fun i h => agree i (.right h))]
  | every _ ih =>
    apply congrArg Term.every
    apply ih
    intro i h
    cases i with
    | zero => rfl
    | succ i => simp only [liftSub, agree i (.every h)]

def implied (xs : List Term) : List Input → List Term
  | [] => []
  | d :: ds =>
    let t := instantiate xs d
    t :: implied (xs ++ [t]) ds

theorem implied_eq (xs : List Term) (ds : List Input) :
    extend xs ds [] = xs ++ implied xs ds := by
  induction ds generalizing xs with
  | nil => simp [extend, implied]
  | cons d ds ih => simp [extend, implied, ih]

theorem without_self (ds : List Input) (xs : List Term) (a b : Term)
    (safe : ∀ d ∈ ds, ¬ Free 0 d.value) :
    implied (a :: xs) ds = implied (b :: xs) ds := by
  induction ds generalizing xs with
  | nil => rfl
  | cons d ds ih =>
    have first : instantiate (a :: xs) d = instantiate (b :: xs) d := by
      apply unaffected
      intro i h
      cases i with
      | zero => exact (safe d (by simp) h).elim
      | succ => rfl
    simp only [implied, first, List.cons_append]
    rw [ih _ (fun t ht => safe t (List.mem_cons_of_mem _ ht))]

-- A view has one fixed ordered input list. Its explicit part xs is
-- followed by a suffix ys. Slot zero belongs to the erased receiver.
def abbreviate (xs : List Term) (ds : List Input) (ys : List Term) : Bool :=
  ds.all (fun d => !uses 0 d.value) &&
    decide (implied (.var 0 :: xs) ds = ys)

theorem abbreviate_iff (xs : List Term) (ds : List Input) (ys : List Term) :
    abbreviate xs ds ys = true ↔
    (∀ d ∈ ds, ¬ Free 0 d.value) ∧
    ∀ receiver, extend (receiver :: xs) ds [] = (receiver :: xs) ++ ys := by
  have safe_term (t : Term) : uses 0 t = false ↔ ¬ Free 0 t := by
    rw [← uses_iff]
    cases uses 0 t <;> simp
  simp only [abbreviate, Bool.and_eq_true, List.all_eq_true, Bool.not_eq_true',
    safe_term, decide_eq_true_eq]
  constructor
  · rintro ⟨safe,rfl⟩
    refine ⟨safe, fun receiver => ?_⟩
    rw [implied_eq, without_self ds xs receiver (.var 0) safe]
  · rintro ⟨safe,all⟩
    refine ⟨safe, ?_⟩
    have eq := all (.var 0)
    rw [implied_eq] at eq
    exact List.append_cancel_left eq

theorem view_key {s g : Context} {ks : List Kind} {r : Term} {xs ys : List Term} {ds : List Input}
    (ok : abbreviate xs ds ys = true) (decl : Well s ks ds)
    (given : Supplied s g ks (r :: xs)) :
    fill s g ks (r :: xs) ds [] = some ((r :: xs) ++ ys) :=
  fill_iff.mpr ⟨decl,given,by simp [Written],((abbreviate_iff xs ds ys).mp ok).2 r⟩

theorem hidden_refused {xs ys : List Term} {ds : List Input}
    {d : Input} (member : d ∈ ds) (hidden : Free 0 d.value) :
    abbreviate xs ds ys = false := by
  cases h : abbreviate xs ds ys with
  | false => rfl
  | true => exact (((abbreviate_iff xs ds ys).mp h).1 d member hidden).elim

end MixedDefaults
