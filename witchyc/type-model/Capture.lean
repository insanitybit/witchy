import Scope

/- Read the environment of a generated closure. The source supplies
   which scoped slots it uses and which declarations link them. A
   directed bound on T can require U. A where premise involving two
   slots is available from either, with both slots in scope. -/
namespace Capture

structure Slot where
  owner : Nat
  index : Nat
  kind : Scope.Kind
  deriving DecidableEq

inductive Fact where
  | needs (receiver argument : Slot)
  | mark (receiver argument : Slot) (universal : Bool)
  | atLeast (left right : Slot)
  deriving DecidableEq

def Fact.inputs : Fact → List Slot
  | .needs x y | .mark x y _ | .atLeast x y => [x,y]

def Fact.triggers : Fact → List Slot
  | .needs x _ => [x]
  | f => f.inputs

structure Context where
  declared : List Slot
  used : List Slot
  premises : List Fact

inductive Reach (c : Context) : Slot → Prop where
  | root {x} : x ∈ c.used → Reach c x
  | follow {p x y} : p ∈ c.premises → x ∈ p.triggers →
      Reach c x → y ∈ p.inputs → Reach c y

def fires (seen : List Slot) (p : Fact) : Bool :=
  p.triggers.any fun x => decide (x ∈ seen)

def grow (c : Context) (seen : List Slot) : List Slot :=
  c.declared.filter fun x => decide (x ∈ seen) ||
    c.premises.any fun p => fires seen p && decide (x ∈ p.inputs)

def collect (c : Context) : Nat → List Slot
  | 0 => c.declared.filter fun x => decide (x ∈ c.used)
  | n+1 => grow c (collect c n)

def closed (c : Context) (s : List Slot) : Bool :=
  (c.used.all fun x => decide (x ∈ s)) &&
  (c.premises.all fun p => !fires s p || p.inputs.all fun x => decide (x ∈ s))

theorem collect_sound (c : Context) (fuel : Nat) {x : Slot}
    (mem : x ∈ collect c fuel) : Reach c x := by
  induction fuel generalizing x with
  | zero => exact .root (of_decide_eq_true (List.mem_filter.mp mem).2)
  | succ n ih =>
    have e := (List.mem_filter.mp mem).2
    rcases Bool.or_eq_true_iff.mp e with old | added
    · exact ih (of_decide_eq_true old)
    · obtain ⟨p, hp, step⟩ := List.any_eq_true.mp added
      obtain ⟨fire, input⟩ := Bool.and_eq_true_iff.mp step
      obtain ⟨fromSlot, trigger, prior⟩ := List.any_eq_true.mp fire
      exact .follow hp trigger (ih (of_decide_eq_true prior)) (of_decide_eq_true input)

theorem closed_complete {c : Context} {s : List Slot}
    (ok : closed c s = true) {x : Slot} (path : Reach c x) : x ∈ s := by
  obtain ⟨roots, facts⟩ := Bool.and_eq_true_iff.mp ok
  induction path with
  | root member => exact of_decide_eq_true (List.all_eq_true.mp roots _ member)
  | @follow p x y hp trigger _ input ih =>
    have fire : fires s p = true :=
      List.any_eq_true.mpr ⟨x, trigger, decide_eq_true ih⟩
    have all := List.all_eq_true.mp facts p hp
    simp only [fire, Bool.not_true, Bool.false_or] at all
    exact of_decide_eq_true (List.all_eq_true.mp all y input)

structure Environment where
  parameters : List Slot
  premises : List Fact

def extract (c : Context) : Option Environment :=
  let s := collect c c.declared.length
  if closed c s then some ⟨s, c.premises.filter (fires s)⟩ else none

theorem parameters_iff {c : Context} {e : Environment} (ok : extract c = some e)
    (x : Slot) : x ∈ e.parameters ↔ Reach c x := by
  simp only [extract] at ok
  split at ok
  · rename_i valid
    cases ok
    exact ⟨collect_sound c _, closed_complete valid⟩
  · contradiction

theorem premise_iff {c : Context} {e : Environment} (ok : extract c = some e)
    (p : Fact) : p ∈ e.premises ↔ p ∈ c.premises ∧ ∃ x ∈ p.triggers, Reach c x := by
  have eq := parameters_iff ok
  simp only [extract] at ok
  split at ok
  · cases ok
    simp only [List.mem_filter, fires, List.any_eq_true, decide_eq_true_eq]
    simp only at eq
    simp only [eq]
  · contradiction


private def slots : List Slot :=
  [⟨1,0,.ty⟩, ⟨1,1,.ty⟩, ⟨1,2,.ty⟩, ⟨1,3,.size⟩, ⟨1,4,.size⟩, ⟨1,5,.flag⟩]

private def catalog : List Fact :=
  [.mark ⟨1,0,.ty⟩ ⟨1,1,.ty⟩ true, .mark ⟨1,1,.ty⟩ ⟨1,2,.ty⟩ true,
   .atLeast ⟨1,3,.size⟩ ⟨1,4,.size⟩]

private def sample (seed : Nat) : Context :=
  ⟨slots, slots.filter (fun s => seed.testBit s.index),
    (catalog.zipIdx.filter fun (_,i) => seed.testBit (i+6)).map Prod.fst⟩

private def key (s : Slot) : String :=
  if s.owner = 1 then (["A","B","C","N","M","F"][s.index]?).getD "?" else "?"

private def label (s : Slot) : String :=
  key s ++ ":" ++ match s.kind with
    | .ty => "type"
    | .size => "U64"
    | .flag => "Bool"
    | _ => "?"

private def showFact : Fact → String
  | .mark x y universal =>
    (if universal then "every" else "one") ++ "(" ++ key x ++ ":Tag<" ++ key y ++ ">)"
  | .atLeast x y => key x ++ ">=" ++ key y
  | .needs x y => key x ++ ":" ++ key y

def row (seed : Nat) : Option String := do
  let e ← extract (sample seed)
  let args := String.intercalate "," (e.parameters.map label)
  let terms := String.intercalate "," (e.premises.map showFact)
  return s!"capture-v1 {seed} [{args}] [{terms}]"

def validate (lines : List String) : Bool :=
  (List.range 512).mapM row == some lines

theorem validate_iff (lines : List String) :
    validate lines = true ↔ (List.range 512).mapM row = some lines := by
  simp [validate]

-- A directed requirement cannot import its receiver by selecting its
-- argument. A declaration with the same index in another scope is distinct.
example : (extract ⟨slots, [⟨1,1,.ty⟩], [.needs ⟨1,0,.ty⟩ ⟨1,1,.ty⟩]⟩).map
    Environment.parameters = some [⟨1,1,.ty⟩] := by decide
example : extract ⟨slots, [⟨2,1,.ty⟩], []⟩ = none := by decide

end Capture

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected capture evidence")
  let lines ← IO.FS.lines file
  if !Capture.validate lines.toList then
    throw (IO.userError "capture-v1 mismatch")
  IO.println s!"capture-v1 {lines.size} comparisons agree"
