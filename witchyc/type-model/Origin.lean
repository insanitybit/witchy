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
end Witchy.Origin
