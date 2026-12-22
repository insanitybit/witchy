import Defaults

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected default evidence")
  let rows ← IO.FS.lines file
  if !Defaults.Cases.checkRows rows.toList then
    throw (IO.userError "invalid defaults transcript")
  IO.println s!"defaults-v1 {rows.size} comparisons agree"
