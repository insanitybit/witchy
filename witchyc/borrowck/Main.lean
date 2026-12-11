import Borrowck

open Borrowck

def showRes : Sem.Res (Sem.Mem × Sem.Val) → String
  | .ok (_, v) => s!"returned {repr v}"
  | .bad b => s!"BAD {repr b}"
  | .stuck => "stuck"
  | .contract => "contract violated"
  | .outOfFuel => "out of fuel"

/-- Check every function; with `run`, also execute each function without parameters. -/
def checkFile (path : String) (run : Bool) : IO UInt32 := do
  let src ← IO.FS.readFile path
  match elabProgram src with
  | .error e =>
    IO.println s!"error: {e}"
    pure 2
  | .ok p =>
    if !builtinAdtsOK p.adts then
      IO.println "error: the first three declarations are not the records the token operations build"
      return 2
    for (i, f) in enumL p.fns do
      if f.body.isSome then
        match checkFn p f with
        | .ok () => IO.println s!"{f.name}: accepted"
        | .error e => IO.println s!"{f.name}: refused: {e}"
        if run && f.sig.params.isEmpty then
          IO.println s!"  run {f.name}: {showRes (Sem.runFn p 10000 i [])}"
    pure 0

def main (args : List String) : IO UInt32 := do
  let (run, files) := match args with
    | "--run" :: fs => (true, fs)
    | fs => (false, fs)
  if files.isEmpty then
    IO.eprintln "usage: witchy-borrowck [--run] FILE.core..."
    return 2
  let mut rc : UInt32 := 0
  for f in files do
    if files.length > 1 then IO.println s!"== {f}"
    let r ← checkFile f run
    if r != 0 then rc := r
  return rc
