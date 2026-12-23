import CaseSlot

def main (args : List String) : IO Unit := do
  let [file] := args | throw (IO.userError "expected case evidence")
  let lines ← IO.FS.lines file
  if !CaseSlot.validate lines.toList then
    throw (IO.userError "invalid case transcript")
  IO.println s!"case-v1 {lines.size} comparisons agree"
