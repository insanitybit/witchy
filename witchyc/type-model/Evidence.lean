import Projection

-- The trusted environment and queries come from the independent example.
-- Supplied equations are witnesses to be checked against it, never axioms.
namespace Evidence
open Witchy

def term (token : String) : Option Term := do
  if token == "U64" || token == "Bool" then return .scalar token
  let [s,i] := token.splitOn "." | none
  let some scope := (s.drop 1).toString.toNat? | none
  let some index := i.toNat? | none
  let t := Term.param scope index
  guard (atom t == token)
  return t

def equation (line : String) : Option Equation := do
  match line.splitOn " " with
  | ["projection-v1", "premise", r, tr, arg, item, value] =>
    return ⟨← term r, ⟨tr, [← term arg]⟩, item, ← term value⟩
  | ["projection-v1", "path", r, tr, item, value] =>
    return ⟨← term r, ⟨tr, []⟩, item, ← term value⟩
  | _ => none

def output (kind line : String) : Option Term := do
  let ["projection-v1", k, value] := line.splitOn " " | none
  guard (k == kind)
  term value

def checkPath (env : List Equation) (root : Term) (path : List (Head × String))
    (evidence : List Equation) (result : Term) : Bool :=
  decide (env = evidence ∧ walk evidence root path = some result)

theorem checked {env evidence : List Equation} {root result : Term} {path : List (Head × String)}
    (valid : checkPath env root path evidence result = true) :
    Path env root path result := by
  have ⟨same, success⟩ := of_decide_eq_true valid
  rw [same]
  exact walk_sound success

def validate (lines : List String) : Option Unit := do
  let [p,q,out,ambiguous,conflict,missing,x,y,z,key] := lines | none
  let env ← [p,q].mapM equation
  let read : Head := ⟨"Read", [.param 0 1]⟩
  guard (checkPath (exampleEnv 0) (.param 0 0) [(read,"Out")] env (← output "result" out))
  let e ← equation p
  guard (ambiguous == "projection-v1 ambiguous" &&
    resolve env ⟨e.receiver, e.item, none⟩ == .ambiguous)
  guard (conflict == "projection-v1 conflict" &&
    resolve [e, {e with output := .scalar "Bool"}] ⟨e.receiver,e.item,some read⟩ == .conflict)
  guard (missing == "projection-v1 missing" &&
    resolve env ⟨e.receiver,e.item,some ⟨"Read",[.scalar "U64"]⟩⟩ == .missing)
  guard (checkPath databaseEnv (.param 0 0) databasePath (← [x,y,z].mapM equation) (← output "key" key))

#guard (equation "projection-v2 path p0.0 Database Table p0.1").isNone
#guard (term "p00.1").isNone
example : checkPath databaseEnv (.param 0 0) databasePath databaseEnv (.param 1 3) = false := by decide
example : checkPath databaseEnv (.param 0 0) databasePath [] (.param 0 3) = false := by decide
end Evidence

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected one projection-v1 evidence file")
  let lines := (← IO.FS.readFile file).trimAscii.toString.splitOn "\n"
  if (Evidence.validate lines).isNone then
    throw (IO.userError "invalid projection-v1 evidence")
  projectionExample
