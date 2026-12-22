/- A projection on a borrowed subject may return a value borrowed from
   the subject. The trait head and its inputs identify the projection.
   The region picks the particular reference that supplied its subject. -/
namespace Witchy.Origin

structure Head where
  traitId : Nat
  inputs : List Nat
  item : Nat
  deriving DecidableEq, Repr

structure RefArg where
  slot : Nat
  head : Head
  pointee : Nat
  region : Nat
  deriving DecidableEq, Repr

inductive Binder where
  | named (region : Nat)
  | every
  deriving DecidableEq, Repr

structure Request where
  head : Head
  pointee : Nat
  binder : Binder
  deriving DecidableEq, Repr

def agrees (r : Request) (a : RefArg) : Bool :=
  r.head == a.head && r.pointee == a.pointee &&
    match r.binder with
    | .named region => region == a.region
    | .every => true

def sources (r : Request) (arguments : List RefArg) : List RefArg :=
  arguments.filter (agrees r)

/-- A reported origin belongs to an input and satisfies the exact
    receiver check. -/
theorem source_sound {r : Request} {arguments : List RefArg} {a : RefArg}
    (h : a ∈ sources r arguments) : a ∈ arguments ∧ agrees r a = true := by
  exact List.mem_filter.mp h

/-- A result tied to a named region cannot come from a reference
    whose region differs, even when its pointee type is identical. -/
theorem named_origin_exact {head : Head} {pointee region : Nat}
    {arguments : List RefArg} {a : RefArg}
    (h : a ∈ sources ⟨head, pointee, .named region⟩ arguments) :
    a.head = head ∧ a.pointee = pointee ∧ a.region = region := by
  obtain ⟨_, ok⟩ := source_sound h
  simp [agrees] at ok
  exact ⟨ok.1.1.symm, ok.1.2.symm, ok.2.symm⟩

private def pick : Head := ⟨7, [11], 2⟩
private def left : RefArg := ⟨0, pick, 5, 13⟩
private def right : RefArg := ⟨1, pick, 5, 17⟩
private def need : Request := ⟨pick, 5, .named 13⟩
private def wrongHead : RefArg := ⟨2, ⟨8, [11], 2⟩, 5, 13⟩

example : sources need [left, right] = [left] := by decide
example : right ∉ sources need [left, right] := by decide
example : wrongHead ∉ sources need [left, wrongHead] := by decide
example : sources { need with binder := .every } [left, right] = [left, right] := by decide

/-- A closure can reuse a captured reference's origin only when the
    representation identifies exactly one matching field. -/
def capture (r : Request) (fields : List RefArg) : Option RefArg :=
  match sources r fields with
  | [a] => some a
  | _ => none

example : capture need [left] = some left := by decide
example : capture { need with binder := .every } [left, right] = none := by decide

theorem capture_iff {r : Request} {fields : List RefArg} {a : RefArg} :
    capture r fields = some a ↔ sources r fields = [a] := by
  unfold capture
  cases sources r fields with
  | nil => simp
  | cons h t => cases t <;> simp

theorem capture_unique {r : Request} {fields : List RefArg} {a b : RefArg}
    (h : capture r fields = some a) (valid : b ∈ fields) (ok : agrees r b) : b = a := by
  have hb : b ∈ sources r fields := List.mem_filter.mpr ⟨valid, ok⟩
  rw [capture_iff.mp h] at hb
  exact List.mem_singleton.mp hb

/-- A signature supplies the allowed projection. The call supplies the
    trait head of the operation and the operand actually borrowed.
    Regions and type parameters are indices in this signature. -/
structure Call where
  bounds : List Request
  result : Request
  arguments : List RefArg
  operand : RefArg
  deriving Repr

/-- Only the outer receiver region may be specialized. A premise at a
    single named region never establishes a universally quantified one. -/
def Request.general (r : Request) := { r with binder := Binder.every }

def Available (Γ : List Request) (r : Request) : Prop :=
  r ∈ Γ ∨ r.general ∈ Γ

instance (Γ : List Request) (r : Request) : Decidable (Available Γ r) := by
  unfold Available
  infer_instance

theorem available_iff {Γ : List Request} {r : Request} :
    Available Γ r ↔ ∃ b ∈ Γ, b.head = r.head ∧ b.pointee = r.pointee ∧
       (b.binder = r.binder ∨ b.binder = .every) := by
  constructor
  · rintro (h | h)
    · exact ⟨r, h, rfl, rfl, .inl rfl⟩
    · exact ⟨r.general, h, rfl, rfl, .inr rfl⟩
  · rintro ⟨⟨h,t,l⟩, mem, rfl, rfl, e⟩
    obtain ⟨_, _, _⟩ := r
    simp_all [Available, Request.general]
    grind

theorem every_requires_every {Γ : List Request} {r : Request} :
    Available Γ r.general ↔ r.general ∈ Γ := by simp [Available, Request.general]

def Permitted (c : Call) : Prop :=
  Available c.bounds c.result ∧ c.operand ∈ c.arguments ∧
  c.operand.head = c.result.head ∧ c.operand.pointee = c.result.pointee ∧
  (∀ i, c.result.binder = .named i → c.operand.region = i)

inductive Verdict where
  | noBound | noMethod | conflict | wrongOrigin
  | returned (slots : List Nat)
  deriving DecidableEq, Repr

/-- Failure to resolve the result is distinct from a method with
    different inputs and from returning a loan of the wrong operand. -/
def resolve (c : Call) : Verdict :=
  if ¬Available c.bounds c.result then .noBound
  else if !c.bounds.any (fun b => b.head == c.operand.head && b.pointee == c.operand.pointee)
    then .noMethod
  else if c.result.head ≠ c.operand.head then .conflict
  else
    let selected := sources c.result c.arguments
    if c.operand ∈ selected then .returned (selected.map RefArg.slot)
    else .wrongOrigin

theorem agrees_iff {r : Request} {a : RefArg} :
    agrees r a = true ↔ a.head = r.head ∧ a.pointee = r.pointee ∧
      (∀ i, r.binder = .named i → a.region = i) := by
  obtain ⟨head, point, binder⟩ := r
  cases binder <;> simp [agrees, and_assoc] <;> grind

theorem returned_iff {c : Call} {slots : List Nat} :
    resolve c = .returned slots ↔
      Permitted c ∧ slots = (sources c.result c.arguments).map RefArg.slot := by
  constructor
  · intro h
    unfold resolve at h
    split at h
    · contradiction
    next present =>
      split at h
      · contradiction
      split at h
      · contradiction
      dsimp only at h
      split at h
      next inside =>
        have ⟨arg, matchArg⟩ := source_sound inside
        exact ⟨⟨by simpa using present, arg, agrees_iff.mp matchArg⟩, (Verdict.returned.inj h).symm⟩
      · contradiction
  · rintro ⟨⟨decl, arg, head, ty, origin⟩, rfl⟩
    have ok : c.operand ∈ sources c.result c.arguments :=
      List.mem_filter.mpr ⟨arg, agrees_iff.mpr ⟨head, ty, origin⟩⟩
    obtain ⟨b, mem, h, t, _⟩ := available_iff.mp decl
    have method : c.bounds.any (fun b => b.head == c.operand.head && b.pointee == c.operand.pointee) = true :=
      List.any_eq_true.mpr ⟨b, mem, by simp [head, ty, h, t]⟩
    have same := head.symm
    simp only [resolve, decl, not_true_eq_false, ↓reduceIte, method, Bool.not_true,
      Bool.false_eq_true, same, ne_eq, ok]

theorem retains_operand {c : Call} {slots : List Nat} (h : resolve c = .returned slots) :
    c.operand.slot ∈ slots := by
  obtain ⟨⟨_, arg, same⟩, rfl⟩ := returned_iff.mp h
  exact List.mem_map.mpr ⟨_, List.mem_filter.mpr ⟨arg, agrees_iff.mpr same⟩, rfl⟩
end Witchy.Origin
