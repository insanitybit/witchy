import Dispatch

/- A structural case may consume only the permissions of every admissible
   matching input. Nominal matching and formation supply storage facts.
   A copied wrapper implies copying only along inline storage paths. -/
namespace CaseSlot

inductive Value where
  | copy | owner | pinned
  deriving DecidableEq

structure Domain where
  owners : Bool
  pinned : Bool

def admits (d : Domain) : Value → Bool
  | .copy => true
  | .owner => d.owners
  | .pinned => d.pinned

def covers (source wanted : Domain) : Bool :=
  (!source.owners || wanted.owners) && (!source.pinned || wanted.pinned)

theorem covers_iff (a b : Domain) :
    covers a b = true ↔ ∀ v, admits a v = true → admits b v = true := by
  obtain ⟨o, p⟩ := a
  obtain ⟨q, r⟩ := b
  constructor
  · intro ok v
    cases v <;> cases o <;> cases p <;> simp_all [covers, admits]
  · intro h
    have ho := h .owner
    have hp := h .pinned
    cases o <;> cases p <;> simp_all [admits, covers]

inductive Storage where
  | inline | marker | checkedCopy | pinnedMarker

def field (d : Domain) : Storage → Domain
  | .inline => ⟨d.owners, false⟩
  | .marker => ⟨true, false⟩
  | .checkedCopy => ⟨false, false⟩
  | .pinnedMarker => ⟨true, true⟩

def wrap : Storage → Value → Value
  | .inline, v => v
  | _, _ => .copy

def formation : Storage → Value → Bool
  | .pinnedMarker, _ => true
  | .checkedCopy, v => decide (v = .copy)
  | _, v => decide (v ≠ .pinned)

def join (a b : Value) : Value := if a = .copy ∧ b = .copy then .copy else .owner

inductive Shape where
  | slot (id : Nat) (wanted : Domain)
  | closed (v : Value)
  | one (storage : Storage) (p : Shape)
  | two (p q : Shape)

abbrev Subst := Nat → Value

def value (σ : Subst) : Shape → Value
  | .slot i _ => σ i
  | .closed v => v
  | .one k p => wrap k (value σ p)
  | .two p q => join (value σ p) (value σ q)

def Formed (σ : Subst) : Shape → Prop
  | .slot .. | .closed .. => True
  | .one k p => formation k (value σ p) = true ∧ Formed σ p
  | .two p q => formation .inline (value σ p) = true ∧ formation .inline (value σ q) = true ∧
      Formed σ p ∧ Formed σ q

def Usable (σ : Subst) : Shape → Prop
  | .slot i d => admits d (σ i) = true
  | .closed .. => True
  | .one _ p => Usable σ p
  | .two p q => Usable σ p ∧ Usable σ q

def check (d : Domain) : Shape → Bool
  | .slot _ wanted => covers d wanted
  | .closed .. => true
  | .one k p => check (field d k) p
  | .two p q => check (field d .inline) p && check (field d .inline) q

theorem child (d : Domain) (k : Storage) (v : Value)
    (f : formation k v = true) (a : admits d (wrap k v) = true) :
    admits (field d k) v = true := by
  cases k <;> cases v <;> simp_all [formation, admits, field, wrap]

theorem children (d : Domain) (x y : Value)
    (f : formation .inline x = true) (g : formation .inline y = true)
    (a : admits d (join x y) = true) :
    admits (field d .inline) x = true ∧ admits (field d .inline) y = true := by
  cases x <;> cases y <;> simp_all [formation, admits, field, join]

theorem check_sound (p : Shape) (σ : Subst) (d : Domain)
    (ok : check d p = true) (wf : Formed σ p) (call : admits d (value σ p) = true) :
    Usable σ p := by
  induction p generalizing d with
  | slot i wanted => exact (covers_iff d wanted).mp ok (σ i) call
  | closed => exact True.intro
  | one k p ih =>
    simp only [Formed] at wf
    exact ih (field d k) ok wf.2 (child d k _ wf.1 call)
  | two p q left right =>
    simp only [Formed] at wf
    simp only [check, Bool.and_eq_true] at ok
    obtain ⟨a, b⟩ := children d _ _ wf.1 wf.2.1 call
    exact And.intro (left _ ok.1 wf.2.2.1 a) (right _ ok.2 wf.2.2.2 b)

/-- An intersection-free table selects a single enabled body. The
    caller supplies proofs for the bodies, including the fallback. -/
theorem selected_body {α : Type} (t : Dispatch.Table α) (key : Nat) (post : α → Prop)
    (coherent : Dispatch.Valid t)
    (base : post t.fallback)
    (exactCase : ∀ b ∈ Dispatch.exactAt t key, post b)
    (structural : ∀ b ∈ Dispatch.patternsAt t key, post b) :
    post (Dispatch.select t key) ∧
      ∀ b, Dispatch.Chooses t key b → b = Dispatch.select t key := by
  refine ⟨?_, fun b h => (Dispatch.unique coherent h).symm⟩
  generalize he : Dispatch.select t key = body
  have h := Dispatch.select_sound t key
  rw [he] at h
  cases h with
  | exactMatch _ mem => exact exactCase _ mem
  | patternMatch _ _ mem => exact structural _ mem
  | fallback => exact base

private def pattern (index : Nat) (wide : Bool) : Shape :=
  let pinned := index == 4 || index == 5
  let s := Shape.slot 0 ⟨pinned || wide, pinned && wide⟩
  match index with
  | 0 => .one .inline s
  | 1 => .one .marker s
  | 2 => .one .inline (.one .inline s)
  | 3 => .one .inline (.one .marker s)
  | 4 => .one .pinnedMarker s
  | 5 => .one .inline (.one .pinnedMarker s)
  | 6 => .two s (.closed .copy)
  | _ => .two (.closed .copy) s

/-- Keys 0, 1 and 2 denote the unrelated type, the head applied
    to U64 and the same head applied to Bool. Site 3 removes the
    exact case while retaining key 1. -/
def verdict (shape : Nat) (owners wide : Bool) (site : Nat) : String :=
  if !check ⟨owners, false⟩ (pattern shape wide) then
    if shape == 4 || shape == 5 then "move" else "copy"
  else
    let key := if site == 3 then 1 else site
    let slots := if key == 2 then "case Bool" else "case U64"
    let t : Dispatch.Table String := ⟨"fallback Bool",
      if site == 3 then [] else [(1, "exact")], [(fun k => k != 0, slots)]⟩
    Dispatch.select t key

def reply (seed : Nat) : String :=
  verdict (seed / 64) (seed / 32 % 2 == 1) (seed / 16 % 2 == 1) (seed / 4 % 4)

theorem route_and_order (i mode : Nat) (h : mode < 4) :
    reply (i * 4 + mode) = reply (i * 4) := by
  unfold reply
  rw [show (i * 4 + mode) / 64 = i * 4 / 64 by omega,
      show (i * 4 + mode) / 32 = i * 4 / 32 by omega,
      show (i * 4 + mode) / 16 = i * 4 / 16 by omega,
      show (i * 4 + mode) / 4 = i * 4 / 4 by omega]

def expected := (List.range 512).map fun seed => s!"case-v1 {seed} {reply seed}"

def validate (lines : List String) : Bool := decide (lines = expected)

theorem validate_iff (lines : List String) : validate lines = true ↔ lines = expected :=
  decide_eq_true_iff

end CaseSlot

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected case evidence")
  let lines ← IO.FS.lines file
  if !CaseSlot.validate lines.toList then
    throw (IO.userError "invalid case transcript")
  IO.println s!"case-v1 {lines.size} comparisons agree"
