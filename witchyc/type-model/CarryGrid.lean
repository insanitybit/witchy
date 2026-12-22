import Carry

namespace Carry.Examples
open Scope Premises

-- Heads 0 and 1 denote U64 and Bool. Entry, Sheet and Store use
-- heads 2, 3 and 4. Permit has one instance, for U64.
def signature : Context
  | 0 | 1 => some .ty
  | 2 | 3 | 4 => some (.arrow .ty .ty)
  | 5 => some (.arrow .ty .premise)
  | _ => none

def context : Context
  | 0 | 1 => some .ty
  | _ => none

def entry (v : Term) : Term := .app (.head 2) v
def sheet (v : Term) : Term := .app (.head 3) v
def store (v : Term) : Term := .app (.head 4) v

-- Database<H>.Table, Table<H>.Row, Row<H>.Key and Mark.
def traits : Premises.Env
  | 0 | 1 | 2 => some ⟨[.ty], [0], []⟩
  | 3 => some ⟨[], [], []⟩
  | _ => none

def outputs : Nat → Nat → List Bound
  | 0, 0 => [⟨⟨1,[.var 2]⟩,[]⟩]
  | 1, 0 => [⟨⟨2,[.var 2]⟩,[]⟩]
  | 2, 0 => [⟨⟨3,[]⟩,[]⟩]
  | _, _ => []

def permit (x : Term) : Term := .app (.head 5) x

-- Both aliases erase the argument after checking its kind and premise.
def aliases (key input : Term) : Nat → Option Formation.Decl
  | 0 => some ⟨[.ty], entry key, [permit (.var 0)]⟩
  | 1 => some ⟨[.ty], input, [permit (.var 0)]⟩
  | _ => none

def book (key input : Term) : Book :=
  ⟨signature, context, traits, aliases key input, [permit (.head 0)], outputs⟩

def binding (x : Term) (id : Nat) (h y : Term) : Fact := ⟨x, ⟨⟨id,[h]⟩,[⟨0,y⟩]⟩⟩

-- D and T are rigid parameters. The implementation for Entry<V>
-- yields V. Any extra equality in the signature is a separate constraint.
def facts (h k : Term) (claim : Nat) (reverse : Bool) : List Fact :=
  let known := [binding (.var 0) 0 h (.var 1), binding (.var 1) 1 h (entry k),
                binding (entry k) 2 h k]
  let other := if k = .head 0 then Term.head 1 else .head 0
  let all := if claim = 0 then known else binding (entry k) 2 h (if claim = 1 then k else other) :: known
  if reverse then all.reverse else all

def useAlias (i : Nat) (t : Term) (choice : Nat) : Use :=
  let arg := match choice with
    | 1 => Term.head 1
    | 2 => Term.head 99
    | _ => Term.head 0
  ⟨t, some (i, [arg])⟩

def path (h k arg : Term) (shape : Nat) : List Step :=
  let plain := shape = 0
  let x := if plain then Use.mk (entry k) none else useAlias 0 (entry k) ((shape-1)/4)
  let a := if plain then Use.mk arg none else useAlias 1 arg ((shape-1)%4)
  [⟨⟨.var 0,none⟩,0,[⟨h,none⟩],0,.var 1⟩,
   ⟨⟨.var 1,none⟩,1,[⟨h,none⟩],0,entry k⟩,
   ⟨x,2,[a],0,k⟩]

def showTy : Term → String
  | .head 0 => "U64"
  | .head 1 => "Bool"
  | .app (.head 2) t => "Entry<" ++ showTy t ++ ">"
  | .app (.head 3) t => "Sheet<" ++ showTy t ++ ">"
  | .app (.head 4) t => "Store<" ++ showTy t ++ ">"
  | _ => "invalid"

def observe (head key shape claim : Nat) (reverse : Bool) : String := Id.run do
  let h := Term.head head
  let k := Term.head key
  let arg := if (shape-1)%4 = 3 then Term.head (1-head) else h
  let b := book k arg
  let some (y, fs) := follow b 1 (facts h k claim reverse) (.var 0) (path h k arg shape)
    | return "refuse"
  -- All three promised bounds must have been instantiated.
  if Fact.mk (.var 1) ⟨⟨1,[h]⟩,[]⟩ ∉ fs ∨ Fact.mk (entry k) ⟨⟨2,[h]⟩,[]⟩ ∉ fs ∨
      Fact.mk y ⟨⟨3,[]⟩,[]⟩ ∉ fs then return "lost"
  let v := showTy y
  let r := showTy (entry k)
  let input := showTy h
  -- With no written equality for Key the signature has a hidden
  -- parameter. Its actual substitution is checked at the call.
  let last := if claim = 0 then "p2:" ++ v else v
  let table := sheet (entry k)
  let actual := [store table, table] ++ (if claim = 0 then [y] else [])
  let args := String.intercalate "|" (actual.map showTy)
  return s!"accept {v} [D.Database<{input}>.Table=T|{r}.Row<{input}>.Key={last}|T.Table<{input}>.Row={r}] [{args}]"

def expected : List String := Id.run do
  let mut rows := #[]
  for head in [:2] do
    for key in [:2] do
      for shape in [:13] do
        for claim in [:3] do
          for reverse in [false, true] do
            let seen := observe head key shape claim reverse
            rows := rows.push s!"carry-v1 {head} {key} {shape} {claim} {reverse} {seen}"
  return rows.toList

def validate (lines : List String) : Bool := decide (lines = expected)

theorem validate_iff (lines : List String) : validate lines = true ↔ lines = expected :=
  decide_eq_true_iff

end Carry.Examples

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected path evidence")
  let rows ← IO.FS.lines file
  if !Carry.Examples.validate rows.toList then
    throw (IO.userError "invalid projection path transcript")
  IO.println s!"carry-v1 {rows.size} comparisons agree"
