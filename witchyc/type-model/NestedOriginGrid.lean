import NestedOrigin

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected lending evidence")
  let lines ← IO.FS.lines file
  if !NestedOrigin.validate lines.toList then
    throw (IO.userError "invalid nested origin transcript")
  IO.println s!"nested-v1 {lines.size} comparisons agree"
