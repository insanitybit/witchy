import EffectGraph

/- The Rust grid and this reader separately construct 1,024 requests.
   Four routes use a view with a quiet concrete implementation, call
   through either arm of a recursive pair, or leave the view unused.
   Only the declared interface may justify a caller promise. -/
namespace EffectGraph.Cases
open Permissions

def console (name : String) : Option Guarantees :=
  if name = "console.write" then some ⟨false,false,true,true⟩ else none

def graph (seed : Nat) (demand : Guarantees) : Program :=
  let route := seed / 64 % 4
  let ask := Action.through (mask seed (seed < 512)) 4
  let exit (site : Nat) := Action.deferCall 3 :: (if route = site then [ask] else [])
  let root := if route = 1 ∨ route = 2 then [.call 1] else exit 0
  let release := if seed.testBit 8 then [Action.external "console.write"] else []
  [⟨demand,root⟩,
   ⟨demand,.tailIf 2 :: exit 1⟩,
   ⟨demand,.tailIf 1 :: exit 2⟩,
   ⟨demand,release⟩,
   ⟨Example.strict,[]⟩]

def single : Event → Guarantees
  | .allocate => ⟨true,false,false,false⟩
  | .block => ⟨false,true,false,false⟩
  | .reenter => ⟨false,false,true,false⟩
  | .pause => ⟨false,false,false,true⟩

def answers (seed : Nat) (g : Guarantees) : Bool :=
  validate (graph seed g) console

theorem declared {seed : Nat} {g : Guarantees} {host : Host}
    {trace : List Event} {b : Body} {t : Stack}
    (approved : answers seed g = true) (impl : Implements host console)
    (start : (graph seed g)[0]? = some b)
    (run : Steps (graph seed g) host [⟨b.code,[]⟩] trace t) :
    respects g trace := by
  have declaredBounds : b.bounds = g := by
    simp [graph] at start
    rw [← start]
  have pick : target (graph seed g) g 0 = true :=
    target_iff.mpr ⟨b,start,accepts_iff.mpr (by rw [declaredBounds]; exact fun _ h => h)⟩
  have ready : Safe (graph seed g) console g [⟨b.code,[]⟩] :=
    safe_cons.mpr ⟨entry approved pick start,by simp [Safe]⟩
  exact (prefixes approved impl ready run).1

theorem individual {seed : Nat} {e : Event} {host : Host} {trace : List Event}
    {b : Body} {t : Stack} (approved : answers seed (single e) = true)
    (impl : Implements host console) (start : (graph seed (single e))[0]? = some b)
    (run : Steps (graph seed (single e)) host [⟨b.code,[]⟩] trace t) :
    e ∉ trace := by
  intro h
  have no := declared approved impl start run e h
  cases e <;> simp [single,excludes] at no

def line (seed : Nat) : String :=
  let requested := mask (seed / 8) true
  let result := if answers seed requested then
      "accept " ++ String.join (events.map fun e => if answers seed (single e) then "1" else "0")
    else "reject"
  s!"effect-graph-v1 {seed} {result}"

def expected : List String := (List.range 1024).map line

def validateRows (rows : List String) : Bool := decide (rows = expected)

theorem rows_exact {rows : List String} (ok : validateRows rows = true) :
    rows = (List.range 1024).map line := by
  change rows = expected
  exact of_decide_eq_true ok

#guard line 63 == "effect-graph-v1 63 accept 1111"
#guard line 327 == "effect-graph-v1 327 accept 0011"
#guard line 640 == "effect-graph-v1 640 reject"
#guard line 704 == "effect-graph-v1 704 accept 1111"

end EffectGraph.Cases

def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "expected effect graph evidence")
  let rows ← IO.FS.lines path
  unless EffectGraph.Cases.validateRows rows.toList do
    throw (IO.userError "invalid effect graph transcript")
  IO.println s!"effect-graph-v1 {rows.size} comparisons agree"
