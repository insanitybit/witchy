-- A two-dimensional fragment of impl selection. Each pattern binds
-- fresh slots. No bound on the size of a dimension is used for overlap.
namespace Headers

abbrev Point := Nat × Nat

inductive Head where
  | row (y : Nat)
  | col (x : Nat)
  | same
  | both (flip : Bool)
  | fixed (x y : Nat)

def Fits (p : Head) (a : Point) : Prop :=
  match p with
  | .row y => a.2 = y
  | .col x => a.1 = x
  | .same => a.1 = a.2
  | .both _ => True
  | .fixed x y => a.1 = x ∧ a.2 = y

def bind (p : Head) (a : Point) : Option (List Nat) :=
  match p with
  | .row y => if a.2 = y then some [a.1] else none
  | .col x => if a.1 = x then some [a.2] else none
  | .same => if a.1 = a.2 then some [a.1] else none
  | .both flip => some (if flip then [a.2, a.1] else [a.1, a.2])
  | .fixed x y => if a = (x,y) then some [] else none

def fill : Head → List Nat → Option Point
  | .row y, [x] => some (x,y)
  | .col x, [y] => some (x,y)
  | .same, [v] => some (v,v)
  | .both flip, [x,y] => some (if flip then (y,x) else (x,y))
  | .fixed x y, [] => some (x,y)
  | _, _ => none

theorem fits_iff (p : Head) (a : Point) :
    (bind p a).isSome = true ↔ Fits p a := by
  rcases a with ⟨x,y⟩
  cases p <;> simp [bind,Fits] <;> split <;> simp_all

theorem bind_iff (p : Head) (a : Point) (args : List Nat) :
    bind p a = some args ↔ fill p args = some a := by
  rcases a with ⟨x,y⟩
  match args with
  | [] | [_] | [_,_] | _::_::_::_ =>
    cases p <;> simp [bind,fill] <;> grind

theorem unique (p : Head) (a : Point) (s t : List Nat)
    (hs : fill p s = some a) (ht : fill p t = some a) : s = t := by
  exact Option.some.inj (((bind_iff p a s).mpr hs).symm.trans ((bind_iff p a t).mpr ht))

def witness : Head → Head → Point
  | .fixed x y, _ | _, .fixed x y => (x,y)
  | .row y, .col x | .col x, .row y => (x,y)
  | .row y, _ | _, .row y => (y,y)
  | .col x, _ | _, .col x => (x,x)
  | _, _ => (0,0)

def intersects (p q : Head) : Bool :=
  let a := witness p q
  (bind p a).isSome && (bind q a).isSome

theorem intersects_iff (p q : Head) :
    intersects p q = true ↔ ∃ a, Fits p a ∧ Fits q a := by
  simp only [intersects, Bool.and_eq_true, fits_iff]
  constructor
  · exact fun h => ⟨witness p q, h⟩
  · rintro ⟨⟨x,y⟩, hp, hq⟩
    cases p <;> cases q <;> simp [Fits, witness] at * <;> omega

theorem disjoint (p q : Head) (h : intersects p q = false) (a : Point)
    (s t : List Nat) (hs : fill p s = some a) (ht : fill q t = some a) : False := by
  have yes := (intersects_iff p q).mpr ⟨a,
    (fits_iff p a).mp (by rw [(bind_iff p a s).mpr hs]; rfl),
    (fits_iff q a).mp (by rw [(bind_iff q a t).mpr ht]; rfl)⟩
  simp [h] at yes

def heads : List Head :=
  [.row 1, .row 2, .col 1, .col 2, .same, .both false, .both true, .fixed 2 1]

-- The kind of the outer receiver is part of the head. Method
-- argument coercions cannot be used to identify two impls.
inductive Receiver where
  | value
  | shared
  | unique
  deriving DecidableEq

abbrev Header := Receiver × Head
abbrev Actual := Receiver × Point

def select (h : Header) (v : Actual) : Option (List Nat) :=
  if h.1 = v.1 then bind h.2 v.2 else none

def meet (h k : Header) : Bool :=
  decide (h.1 = k.1) && intersects h.2 k.2

theorem select_iff (h : Header) (v : Actual) (args : List Nat) :
    select h v = some args ↔ h.1 = v.1 ∧ fill h.2 args = some v.2 := by
  simp [select, bind_iff]

theorem meet_iff (h k : Header) :
    meet h k = true ↔ ∃ v a b, select h v = some a ∧ select k v = some b := by
  simp only [meet, Bool.and_eq_true, decide_eq_true_eq, intersects_iff]
  constructor
  · rintro ⟨same, point, hp, hq⟩
    have p := (fits_iff _ _).mpr hp
    have q := (fits_iff _ _).mpr hq
    cases e : bind h.2 point with
    | none => simp [e] at p
    | some a =>
      cases f : bind k.2 point with
      | none => simp [f] at q
      | some b =>
        exact ⟨(h.1,point), a, b, by simp [select, same, e, f]⟩
  · rintro ⟨v, a, b, hp, hq⟩
    obtain ⟨l, p⟩ := (select_iff _ _ _).mp hp
    obtain ⟨r, q⟩ := (select_iff _ _ _).mp hq
    exact ⟨l.trans r.symm, v.2,
      (fits_iff _ _).mp (by rw [(bind_iff _ _ _).mpr p]; rfl),
      (fits_iff _ _).mp (by rw [(bind_iff _ _ _).mpr q]; rfl)⟩

def receivers : List Receiver := [.value, .shared, .unique]
def headers : List Header := receivers.flatMap fun r => heads.map (r, ·)

def expected : List String := Id.run do
  let mut output := []
  for (p,i) in headers.zipIdx do
    for (q,j) in headers.zipIdx do
      output := s!"header-v2 overlap {i} {j} {meet p q}" :: output
    for (kind,r) in receivers.zipIdx do
      for x in [1:4] do
        for y in [1:4] do
          let result := match select p (kind,x,y) with
            | none => "no"
            | some slots => String.intercalate " " ("yes" :: slots.map toString)
          output := s!"header-v2 bind {i} {r} {x} {y} {result}" :: output
  return output.reverse

def validate (lines : List String) : Bool := decide (lines = expected)

theorem validate_iff (lines : List String) : validate lines = true ↔ lines = expected := by
  exact decide_eq_true_iff

end Headers

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected header evidence")
  let lines ← IO.FS.lines file
  if !Headers.validate lines.toList then
    throw (IO.userError "invalid header transcript")
  IO.println s!"header-v2 {lines.size} comparisons agree"
