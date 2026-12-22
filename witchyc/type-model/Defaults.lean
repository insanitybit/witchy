import Formation

/- Trailing defaults. The leading arguments include the receiver and
   lifetime binders where present. Each default is scoped against the
   declaration prefix. A supplied replacement lives in the caller.
   The surrounding signature assigns kinds to resolved family heads. -/
namespace Defaults
open Scope Formation

structure Input where
  kind : Kind
  value : Term
  deriving DecidableEq, Repr

def earlier (ks : List Kind) : Context := fun i => ks[i]?

def permitted : Kind → Bool
  | .ty | .flag | .size => true
  | _ => false

def Well (s : Context) (ks : List Kind) : List Input → Prop
  | [] => True
  | d :: ds => permitted d.kind = true ∧ Has s (earlier ks) d.value d.kind ∧
      Well s (ks ++ [d.kind]) ds

def validate (s : Context) (ks : List Kind) : List Input → Bool
  | [] => true
  | d :: ds => permitted d.kind && decide (infer s (earlier ks) d.value = some d.kind) &&
      validate s (ks ++ [d.kind]) ds

theorem validate_iff (s : Context) (ks : List Kind) (ds : List Input) :
    validate s ks ds = true ↔ Well s ks ds := by
  induction ds generalizing ks with
  | nil => simp [validate, Well]
  | cons d ds ih => simp [validate, Well, typed_iff, ih, and_assoc]

def Written (s g : Context) : List Input → List Term → Prop
  | _, [] => True
  | [], _ :: _ => False
  | d :: ds, x :: xs => Has s g x d.kind ∧ Written s g ds xs

def checkWritten (s g : Context) : List Input → List Term → Bool
  | _, [] => true
  | [], _ :: _ => false
  | d :: ds, x :: xs => decide (infer s g x = some d.kind) && checkWritten s g ds xs

theorem written_iff (s g : Context) (ds : List Input) (ys : List Term) :
    checkWritten s g ds ys = true ↔ Written s g ds ys := by
  induction ys generalizing ds with
  | nil => simp [checkWritten, Written]
  | cons y ys ih => cases ds <;> simp [checkWritten, Written, typed_iff, ih]

def instantiate (xs : List Term) (d : Input) : Term := subst (applyArgs xs) d.value

def extend (xs : List Term) : List Input → List Term → List Term
  | [], _ => xs
  | d :: ds, [] => extend (xs ++ [instantiate xs d]) ds []
  | _ :: ds, y :: ys => extend (xs ++ [y]) ds ys

def fill (s g : Context) (ks : List Kind) (xs : List Term)
    (ds : List Input) (ys : List Term) : Option (List Term) :=
  if validate s ks ds && checkArgs s g ks xs && checkWritten s g ds ys then
    some (extend xs ds ys)
  else none

theorem fill_iff {s g : Context} {ks : List Kind} {xs ys zs : List Term} {ds : List Input} :
    fill s g ks xs ds ys = some zs ↔
    Well s ks ds ∧ Supplied s g ks xs ∧ Written s g ds ys ∧ extend xs ds ys = zs := by
  unfold fill
  split <;> rename_i h
  · simp [Bool.and_eq_true, validate_iff, args_iff, written_iff] at h
    simp [h.1.1, h.1.2, h.2]
  · simp only [Bool.and_eq_true, validate_iff, args_iff, written_iff] at h
    exact iff_of_false (by simp) (fun p => h ⟨⟨p.1, p.2.1⟩, p.2.2.1⟩)

theorem earlier_only {s : Context} {ks : List Kind} {d : Input} {ds : List Input} {i : Nat}
    (h : Well s ks (d :: ds)) (u : Free i d.value) : i < ks.length := by
  obtain ⟨a, ha⟩ := free_kind h.2.1 u
  exact List.getElem?_eq_some_iff.mp ha |>.choose

theorem no_forward {s g : Context} {ks : List Kind} {d : Input} {ds : List Input}
    {i : Nat} (absent : ks.length ≤ i) (u : Free i d.value) (xs ys : List Term) :
    fill s g ks xs (d :: ds) ys = none := by
  cases e : fill s g ks xs (d :: ds) ys with
  | none => rfl
  | some zs => exact False.elim (Nat.not_lt_of_ge absent (earlier_only (fill_iff.mp e).1 u))

theorem instantiate_typed {s g : Context} {ks : List Kind} {xs : List Term}
    {d : Input} (scope : Has s (earlier ks) d.value d.kind) (a : Supplied s g ks xs) :
    Has s g (instantiate xs d) d.kind :=
  substitution scope (supplied_at a)

theorem snoc {s g : Context} {ks : List Kind} {xs : List Term} {k : Kind} {x : Term}
    (h : Supplied s g ks xs) (v : Has s g x k) :
    Supplied s g (ks ++ [k]) (xs ++ [x]) := by
  induction ks generalizing xs with
  | nil => cases xs <;> simp_all [Supplied]
  | cons j js ih =>
    cases xs with
    | nil => simp [Supplied] at h
    | cons a as => exact ⟨h.1, ih h.2⟩

theorem extend_typed {s g : Context} {ks : List Kind} {xs ys : List Term}
    {ds : List Input} (h : Well s ks ds) (a : Supplied s g ks xs) (w : Written s g ds ys) :
    Supplied s g (ks ++ ds.map Input.kind) (extend xs ds ys) := by
  induction ds generalizing ks xs ys with
  | nil => simp [extend, a]
  | cons d ds ih =>
    cases ys with
    | nil =>
      have t := snoc a (instantiate_typed h.2.1 a)
      simpa [extend, List.append_assoc] using ih h.2.2 t (ys := []) (by simp [Written])
    | cons y ys =>
      simpa [extend, List.append_assoc] using ih h.2.2 (snoc a w.1) w.2

theorem fill_typed {s g : Context} {ks : List Kind} {xs ys zs : List Term} {ds : List Input}
    (ok : fill s g ks xs ds ys = some zs) :
    Supplied s g (ks ++ ds.map Input.kind) zs := by
  obtain ⟨h, a, w, rfl⟩ := fill_iff.mp ok
  exact extend_typed h a w

theorem keeps_arguments {s g : Context} {ks : List Kind} {xs ys zs : List Term} {ds : List Input}
    (ok : fill s g ks xs ds ys = some zs) : ∃ rest, zs = xs ++ ys ++ rest := by
  obtain ⟨h, a, w, rfl⟩ := fill_iff.mp ok
  clear ok h a
  induction ds generalizing xs ys with
  | nil =>
    cases ys with
    | nil => exact ⟨[], by simp [extend]⟩
    | cons => simp [Written] at w
  | cons d ds ih =>
    cases ys with
    | nil =>
      obtain ⟨tail, e⟩ := ih (xs := xs ++ [instantiate xs d]) (ys := []) (by simp [Written])
      exact ⟨instantiate xs d :: tail, by simpa [extend] using e⟩
    | cons y ys =>
      obtain ⟨tail, e⟩ := ih (xs := xs ++ [y]) w.2
      exact ⟨tail, by simpa [extend] using e⟩

theorem explicit_same {s g : Context} {ks : List Kind} {xs : List Term}
    {d : Input} {ds : List Input} :
    fill s g ks xs (d :: ds) [] = fill s g ks xs (d :: ds) [instantiate xs d] := by
  apply Option.ext
  intro result
  simp only [fill_iff, Written, extend]
  constructor
  · rintro ⟨h, a, _, e⟩
    exact ⟨h, a, ⟨instantiate_typed h.2.1 a, trivial⟩, e⟩
  · rintro ⟨h, a, _, e⟩
    exact ⟨h, a, trivial, e⟩

theorem argument_scope {s g : Context} {ks : List Kind} {xs : List Term} {i : Nat}
    (a : Supplied s g ks xs) (absent : g i = none) : ∀ x ∈ xs, ¬ Free i x := by
  induction xs generalizing ks with
  | nil => simp
  | cons x xs ih =>
    cases ks with
    | nil => simp [Supplied] at a
    | cons k ks =>
      intro y e leak
      rcases List.mem_cons.mp e with rfl | mem
      · obtain ⟨_, eq⟩ := free_kind a.1 leak
        simp [absent] at eq
      · exact ih a.2 _ mem leak

theorem no_capture {s g : Context} {ks : List Kind} {xs ys zs : List Term} {ds : List Input}
    {i : Nat} (ok : fill s g ks xs ds ys = some zs) (absent : g i = none) :
    ∀ x ∈ zs, ¬ Free i x :=
  argument_scope (fill_typed ok) absent

structure Template where
  leading : List Kind
  trailing : List Input
  result : Term
  required : List Term

def declaration (d : Template) : Decl :=
  ⟨d.leading ++ d.trailing.map Input.kind, d.result, d.required⟩

def elaborate (s g : Context) (facts : List Term) (d : Template)
    (xs ys : List Term) : Option (List Term × Term) := do
  let args ← fill s g d.leading xs d.trailing ys
  let result ← form s g facts (declaration d) args
  return (args, result)

theorem elaborate_iff {s g : Context} {facts xs ys args : List Term} {d : Template} {t : Term} :
    elaborate s g facts d xs ys = some (args,t) ↔
    fill s g d.leading xs d.trailing ys = some args ∧
    form s g facts (declaration d) args = some t := by
  simp [elaborate, Option.bind_eq_some_iff]

theorem result_kind {s g : Context} {facts xs ys args : List Term} {d : Template} {t : Term}
    (e : elaborate s g facts d xs ys = some (args,t)) : Has s g t .ty :=
  result_typed (elaborate_iff.mp e).2

theorem no_hidden_origin {s g : Context} {facts xs ys args : List Term} {d : Template} {t : Term}
    (e : elaborate s g facts d xs ys = some (args,t)) {i : Nat} (absent : g i = none) :
    (∀ x ∈ args, ¬ Free i x) ∧ ¬ Free i t ∧
    ∀ p ∈ d.required, ¬ Free i (subst (applyArgs args) p) := by
  obtain ⟨a, h⟩ := elaborate_iff.mp e
  exact ⟨no_capture a absent, Formation.no_escape h absent⟩

theorem retains_premises {s g : Context} {facts xs ys args : List Term} {d : Template} {t : Term}
    (e : elaborate s g facts d xs ys = some (args,t))
    (later : Nat → Term) (holds : Term → Prop)
    (caller : ∀ q ∈ facts, holds (subst later q)) :
    ∀ p ∈ d.required, holds (subst later (subst (applyArgs args) p)) :=
  transfer (elaborate_iff.mp e).2 later holds caller

theorem unproved {s g : Context} {facts xs ys args : List Term} {d : Template} {p : Term}
    (a : fill s g d.leading xs d.trailing ys = some args)
    (needed : p ∈ d.required) (absent : subst (applyArgs args) p ∉ facts) :
    elaborate s g facts d xs ys = none := by
  have refuse := Formation.missing (s := s) (g := g) (d := declaration d) needed absent
  simp [elaborate, a, refuse]

-- The offline transcript encodes applications before layout erasure.
-- Indices identify the input case, never a successful resolution.
namespace Cases
open Term

def signature : Context
  | 0 | 1 | 3 | 4 => some .ty
  | 2 => some (.arrow .life (.arrow .ty .ty))
  | 5 | 6 => some .size
  | 7 | 8 => some .flag
  | _ => none

def caller : Context
  | 0 | 1 => some .life
  | 2 | 3 => some .ty
  | _ => none

def borrow (r x : Term) : Term := app (app (head 2) r) x

def showTerm : Term → String
  | var 0 => "a"
  | var 1 => "b"
  | var 2 => "P"
  | var 3 => "Q"
  | head 0 => "U64"
  | head 1 => "Bool"
  | head 3 => "One"
  | head 4 => "Two"
  | head 5 => "4"
  | head 6 => "7"
  | head 7 => "F"
  | head 8 => "T"
  | app (app (head 2) r) t => "&" ++ showTerm r ++ showTerm t
  | _ => "outside"

def compute (leading : List Kind) (xs : List Term) (kind : Kind) (term : Term)
    (ys : List Term) (skip : Nat := 0) : String :=
  let slots := [Input.mk kind term, Input.mk kind (var leading.length)]
  match fill signature caller leading xs slots ys with
  | none => "refused"
  | some terms => String.intercalate "," ((terms.drop skip).map showTerm)

def transcript : List String := Id.run do
  let mut rows := #[]
  let inputs := [var 2, var 3, borrow (var 0) (var 2), borrow (var 1) (var 3)]
  -- Slot<'a, X, Y = term, Z = Y>. The two out-of-scope indices
  -- represent a forward use of Z and an absent declaration binder.
  let terms := [var 1, borrow (var 0) (head 0), head 0, head 1, var 3, var 2,
    borrow (var 0) (var 1)]
  let replacements := [[], [head 0], [borrow (var 0) (var 3), var 2]]
  for shape in [:3] do
    for region in [var 0, var 1] do
      for (x,i) in inputs.zipIdx do
        for (t,j) in terms.zipIdx do
          for (ys,k) in replacements.zipIdx do
            let actual := compute [.life,.ty] [region,x] .ty t ys
            rows := rows.push s!"defaults-v1 data {shape} {showTerm region} {i} {j} {k} {actual}"
  for receiver in [head 3, head 4] do
    for x in [head 0, head 1] do
      for (t,i) in [var 0, var 1, var 3, var 2, head 0].zipIdx do
        for (ys,j) in [[], [head 1], [head 0, head 1]].zipIdx do
          let actual := compute [.ty,.ty] [receiver,x] .ty t ys 1
          rows := rows.push s!"defaults-v1 trait {showTerm receiver} {showTerm x} {i} {j} {actual}"
  for (label, kind, a, b) in [("U64", Kind.size, head 5, head 6), ("Bool", .flag, head 7, head 8)] do
    for (x,i) in [a,b].zipIdx do
      for (t,j) in [var 0, a, b].zipIdx do
        for (ys,k) in [[], [a], [b,a]].zipIdx do
          let actual := compute [kind] [x] kind t ys
          rows := rows.push s!"defaults-v1 const {label} {i} {j} {k} {actual}"
  return rows.toList

def checkRows (rows : List String) : Bool := decide (rows = transcript)

theorem exact_rows (rows : List String) : checkRows rows = true ↔ rows = transcript :=
  decide_eq_true_iff

end Cases
end Defaults
