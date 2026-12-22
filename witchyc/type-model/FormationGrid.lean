import Formation

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected formation evidence")
  let rows ← IO.FS.lines file
  if !Formation.validate rows.toList then
    throw (IO.userError "invalid formation transcript")
  IO.println s!"formation-v1 {rows.size} comparisons agree"
