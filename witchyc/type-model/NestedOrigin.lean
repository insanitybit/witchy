import Lending

/- An application of a lending equation has one step and an ordered
   list of lifetimes inside the element. The equation may later choose
   a mutable reference. Its element must therefore be usable in both
   directions, even if the declarations inspected so far all lend shared. -/
namespace NestedOrigin
open Lending

structure Origins where
  step : Life
  inside : List Life

abbrev Bounds := List (Life × Life)
abbrev World := Nat → Nat → Prop

def live (w : World) (t : Nat) : Life → Prop
  | .permanent => True
  | .step i => w i t

def Contains (w : World) (x y : Life) : Prop :=
  ∀ t, live w t y → live w t x

def Models (w : World) (g : Bounds) : Prop :=
  ∀ x y, (x,y) ∈ g → Contains w x y

/-- The permitted intermediate vertices are explicit. Each recursive
    call removes one, including on a cyclic graph. -/
def path (g : Bounds) : List Life → Life → Life → Bool
  | [], x, y => decide (x = .permanent ∨ x = y ∨ (x,y) ∈ g)
  | k :: ks, x, y => path g ks x y || (path g ks x k && path g ks k y)

def reaches (g : Bounds) (x y : Life) : Bool :=
  path g (g.map Prod.fst) x y

theorem path_sound {g : Bounds} {w : World} (model : Models w g)
    {ks : List Life} {x y : Life} (h : path g ks x y = true) : Contains w x y := by
  induction ks generalizing x y with
  | nil =>
    simp only [path, decide_eq_true_eq] at h
    rcases h with rfl | rfl | edge
    · exact fun _ _ => trivial
    · exact fun _ v => v
    · exact model x y edge
  | cons k ks ih =>
    simp only [path, Bool.or_eq_true, Bool.and_eq_true] at h
    rcases h with ok | ⟨left, right⟩
    · exact ih ok
    · exact fun t a => ih left t (ih right t a)

def agree (g : Bounds) : List Life → List Life → Bool
  | [], [] => true
  | x :: xs, y :: ys => reaches g x y && reaches g y x && agree g xs ys
  | _, _ => false

def accept (g : Bounds) (have₀ want : Origins) : Bool :=
  reaches g have₀.step want.step && agree g have₀.inside want.inside

/-- Each position has its own read or write time. A single time for
    the whole element could conceal a permutation of its loans. -/
def usable (w : World) : List Life → List Nat → Prop
  | [], [] => True
  | l :: ls, t :: ts => live w t l ∧ usable w ls ts
  | _, _ => False

theorem agree_preserves {g : Bounds} {w : World} (model : Models w g)
    {xs ys : List Life} (h : agree g xs ys = true) (ts : List Nat) :
    usable w xs ts ↔ usable w ys ts := by
  induction xs generalizing ys ts with
  | nil => cases ys <;> simp_all [agree]
  | cons x xs ih =>
    cases ys with
    | nil => contradiction
    | cons y ys =>
      simp only [agree, Bool.and_eq_true] at h
      obtain ⟨⟨fwd, rev⟩, tail⟩ := h
      cases ts with
      | nil => exact Iff.rfl
      | cons t ts =>
        exact and_congr ⟨path_sound model rev t, path_sound model fwd t⟩ (ih tail ts)

def Safe (w : World) (a b : Origins) : Prop :=
  Contains w a.step b.step ∧ ∀ ts, usable w a.inside ts ↔ usable w b.inside ts

theorem sound {g : Bounds} {w : World} {a b : Origins}
    (model : Models w g) (checked : accept g a b = true) : Safe w a b := by
  obtain ⟨outer, inner⟩ := Bool.and_eq_true_iff.mp checked
  exact ⟨path_sound model outer, agree_preserves model inner⟩

theorem compose {w : World} {a b c : Origins}
    (ab : Safe w a b) (bc : Safe w b c) : Safe w a c :=
  ⟨fun t h => ab.1 t (bc.1 t h), fun ts => (ab.2 ts).trans (bc.2 ts)⟩

theorem step_live {w : World} {a b : Origins} {t : Nat}
    (h : Safe w a b) (current : live w t b.step) : live w t a.step :=
  h.1 t current

theorem read_element {w : World} {a b : Origins} {ts : List Nat}
    (h : Safe w a b) (given : usable w a.inside ts) : usable w b.inside ts :=
  (h.2 ts).mp given

theorem write_element {w : World} {a b : Origins} {ts : List Nat}
    (h : Safe w a b) (new : usable w b.inside ts) : usable w a.inside ts :=
  (h.2 ts).mpr new

theorem no_escape {w : World} {a b : Origins} {t : Nat}
    (h : Safe w a b) (expired : ¬ live w t a.step) : b.step ≠ .permanent := by
  intro always
  exact expired (h.1 t (by rw [always]; trivial))

/-- Two accepted families can be compared at each component even if
    another region of the same element is empty. -/
theorem same_positions {g : Bounds} {w : World} (model : Models w g)
    {xs ys : List Life} (h : agree g xs ys = true) :
    xs.map (fun l t => live w t l) = ys.map (fun l t => live w t l) := by
  induction xs generalizing ys with
  | nil => cases ys <;> simp_all [agree]
  | cons x xs ih =>
    cases ys with
    | nil => contradiction
    | cons y ys =>
      simp only [agree, Bool.and_eq_true] at h
      obtain ⟨⟨fwd, rev⟩, tail⟩ := h
      have eq : (fun t => live w t x) = (fun t => live w t y) :=
        funext fun t => propext ⟨path_sound model rev t, path_sound model fwd t⟩
      simp only [List.map_cons, eq, ih tail]

def replace (σ : Nat → Life) : Life → Life
  | .permanent => .permanent
  | .step i => σ i

def instantiate (σ : Nat → Life) (a : Origins) : Origins :=
  ⟨replace σ a.step, a.inside.map (replace σ)⟩

def localWorld (w : World) (σ : Nat → Life) : World := fun i t => live w t (σ i)

theorem at_call (w : World) (σ : Nat → Life) (t : Nat) (l : Life) :
    live w t (replace σ l) ↔ live (localWorld w σ) t l := by
  cases l <;> exact Iff.rfl

theorem inner_at_call (w : World) (σ : Nat → Life) (ls : List Life) (ts : List Nat) :
    usable w (ls.map (replace σ)) ts ↔ usable (localWorld w σ) ls ts := by
  induction ls generalizing ts with
  | nil => cases ts <;> exact Iff.rfl
  | cons l ls ih =>
    cases ts with
    | nil => exact Iff.rfl
    | cons t ts => exact and_congr (at_call w σ t l) (ih ts)

theorem substitution {w : World} {g : Bounds} {σ : Nat → Life} {a b : Origins}
    (respects : ∀ x y, (x,y) ∈ g → Contains w (replace σ x) (replace σ y))
    (checked : accept g a b = true) : Safe w (instantiate σ a) (instantiate σ b) := by
  have lifted : Models (localWorld w σ) g := fun x y edge t here =>
    (at_call w σ t x).mp (respects x y edge t ((at_call w σ t y).mpr here))
  have h := sound lifted checked
  exact ⟨fun t hx => (at_call w σ t a.step).mpr (h.1 t ((at_call w σ t b.step).mp hx)),
    fun ts => (inner_at_call w σ a.inside ts).trans ((h.2 ts).trans (inner_at_call w σ b.inside ts).symm)⟩

/-- Equal origin sets do not imply safety. The element lives longer
    than the outer loan. Exchanging them would extend that loan. -/
theorem exchanging (a b : Nat) (different : a ≠ b) :
    let w := fun i t => i = b ∨ t = 0
    ¬ Safe w ⟨.step a, [.step b]⟩ ⟨.step b, [.step a]⟩ := by
  intro w h
  have bad : a = b ∨ (1 : Nat) = 0 := h.1 1 (Or.inl rfl)
  exact bad.elim different (by decide)

/-- A direct field selection can be forwarded by a call with a
    single rigid argument and that same rigid result. All other
    sources are held to every possible field. -/
inductive Trace where
  | field (slot : Nat)
  | rigid (input : Trace)
  | unknown

def candidates (fields : List Origins) : Trace → List Origins
  | .field i => fields[i]?.toList
  | .rigid input => candidates fields input
  | .unknown => fields

inductive Supplies (fields : List Origins) : Trace → Origins → Prop where
  | field {i a} : fields[i]? = some a → Supplies fields (.field i) a
  | rigid {e a} : Supplies fields e a → Supplies fields (.rigid e) a
  | unknown {a} : a ∈ fields → Supplies fields .unknown a

def checkField (g : Bounds) (fields : List Origins) (e : Trace) (target : Origins) : Bool :=
  let xs := candidates fields e
  !xs.isEmpty && xs.all (fun a => accept g a target)

theorem supplied {fields : List Origins} {e : Trace} {a : Origins}
    (h : Supplies fields e a) : a ∈ candidates fields e := by
  induction h with
  | field selected => simp [candidates, selected]
  | rigid _ ih => exact ih
  | unknown known => exact known

theorem field_sound {g : Bounds} {w : World} {fields : List Origins} {e : Trace} {a b : Origins}
    (model : Models w g) (source : Supplies fields e a)
    (h : checkField g fields e b = true) : Safe w a b := by
  have all := (Bool.and_eq_true_iff.mp h).2
  exact sound model (List.all_eq_true.mp all a (supplied source))

theorem unknown_checks_all {g : Bounds} {w : World} {fields : List Origins} {b : Origins}
    (model : Models w g) (checked : checkField g fields .unknown b = true) :
    ∀ a ∈ fields, Safe w a b :=
  fun _ member => field_sound model (.unknown member) checked

theorem missing_field {g : Bounds} {fields : List Origins} {i : Nat} {b : Origins}
    (missing : fields[i]? = none) : checkField g fields (.field i) b = false := by
  simp [checkField, candidates, missing]

/-- A slot can acquire several origins when it is instantiated. Keep
    the type argument in the template until its substitution is known. -/
inductive Part where
  | written (l : Life)
  | element (slot : Nat)

def expand (args : Nat → List Life) (parts : List Part) : List Life :=
  parts.flatMap fun
    | .written l => [l]
    | .element i => args i

theorem expand_append (args : Nat → List Life) (xs ys : List Part) :
    expand args (xs ++ ys) = expand args xs ++ expand args ys := by
  simp [expand]

theorem expand_substitution (args : Nat → List Life) (parts : List Part) (σ : Nat → Life) :
    (expand args parts).map (replace σ) =
      expand (fun i => (args i).map (replace σ)) (parts.map fun
        | .written l => .written (replace σ l)
        | .element i => .element i) := by
  induction parts with
  | nil => rfl
  | cons p ps ih =>
    cases p <;> simp [expand] at ih ⊢ <;> exact ih

/-- The caller may supply precise contents for a shared reference
    or a conservative list of all loans when that read is unknown. -/
structure Read where
  held : List Nat
  through : Option (List Nat)

def Read.allStatic (a : Read) : Bool := (a.through.getD a.held).isEmpty

def Accounts (a : Read) (inside : List Nat) : Prop :=
  ∀ i ∈ inside, i ∈ a.through.getD a.held

theorem static_read {a : Read} {inside : List Nat}
    (observed : Accounts a inside) (checked : a.allStatic = true) : inside = [] := by
  have none : a.through.getD a.held = [] := by simpa [Read.allStatic] using checked
  apply List.eq_nil_iff_forall_not_mem.mpr
  intro loan h
  have seen := observed loan h
  simp [none] at seen

theorem unknown_keeps_slot (i : Nat) (more : List Nat) :
    Read.allStatic ⟨i :: more, none⟩ = false := rfl

theorem static_element_keeps_step (i : Nat) :
    let a : Read := ⟨[i], some []⟩
    a.allStatic = true ∧ a.held ≠ [] := by
  intro a
  exact ⟨rfl, by simp [a]⟩

/-- A direct projected input carries the loan of its contents. For
    a reference passed to the constructor, borrowing its storage and
    carrying what it contains are distinct operations. -/
structure Input where
  slot : Nat
  step : Life
  member : Life

def Input.origins (a : Input) : Origins := ⟨a.step, [a.member]⟩

def storage (arguments : List Input) (result : Origins) : List Nat :=
  (arguments.filter fun a => decide (a.step = result.step)).map Input.slot

def contents (arguments : List Input) (result : Origins) : List Nat :=
  (arguments.filter fun a => decide (a.step = result.step ∨ a.member ∈ result.inside)).map Input.slot

theorem contains_iff (xs : List Input) (r : Origins) (i : Nat) :
    i ∈ contents xs r ↔ ∃ a ∈ xs, (a.step = r.step ∨ a.member ∈ r.inside) ∧ a.slot = i := by
  simp [contents, and_assoc]

theorem storage_iff (xs : List Input) (r : Origins) (i : Nat) :
    i ∈ storage xs r ↔ ∃ a ∈ xs, a.step = r.step ∧ a.slot = i := by
  simp [storage, and_assoc]

theorem source_preserved {xs : List Input} {a : Input} {r : Origins}
    (member : a ∈ xs) (localStep : a.step ≠ .permanent)
    (checked : accept [] a.origins r = true) :
    a.slot ∈ storage xs r ∧ a.slot ∈ contents xs r := by
  have eq : a.step = r.step := by
    have h := (Bool.and_eq_true_iff.mp checked).1
    simpa [reaches, path, Input.origins, localStep] using h
  exact ⟨(storage_iff ..).mpr ⟨a,member,eq,rfl⟩, (contains_iff ..).mpr ⟨a,member,Or.inl eq,rfl⟩⟩

private def label : Life → String
  | .step i => ["'a", "'b", "'c", "'d"][i]?.getD "?"
  | .permanent => "'static"

def row (seed : Nat) : String := Id.run do
  let (a,b) := if seed < 256 then (0,1) else (1,0)
  let first : Input := ⟨1, .step a, .step b⟩
  let second : Input := if seed / 16 % 2 = 1 then { first with slot := 2 }
                        else ⟨2, .step 2, .step 3⟩
  let (arg,other) := if seed / 2 % 2 = 0 then (first,second) else (second,first)
  let required : Origins := match seed / 32 % 8 with
    | 0 => arg.origins
    | 1 => ⟨arg.member, [arg.step]⟩
    | 2 => ⟨.permanent, [arg.member]⟩
    | 3 => ⟨arg.step, [.permanent]⟩
    | 4 => ⟨other.step, [arg.member]⟩
    | 5 => ⟨arg.step, [other.member]⟩
    | 6 => other.origins
    | _ => ⟨arg.step, [arg.step]⟩
  let key := s!"nested-v1 {seed}"
  if !accept [] arg.origins required then return s!"{key} reject origin"
  let args := [first,second]
  let names := String.intercalate "," ((required.step :: required.inside).map label)
  let outer := if seed / 4 % 4 = 2 then (storage args required).map (fun i => s!"own{i}") else []
  let inner := (contents args required).map (fun i => s!"inner{i}")
  let loans := String.intercalate "," (outer ++ inner)
  let element := if seed % 2 = 0 then "U64" else "Bool"
  return s!"{key} accept Source.Item {element} {names} {loans}"

def validate (xs : List String) := decide (xs = (List.range 512).map row)

theorem validate_iff (xs : List String) :
    validate xs = true ↔ xs = (List.range 512).map row :=
  decide_eq_true_iff

end NestedOrigin

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected lending evidence")
  let lines ← IO.FS.lines file
  if !NestedOrigin.validate lines.toList then
    throw (IO.userError "invalid nested origin transcript")
  IO.println s!"nested-v1 {lines.size} comparisons agree"
