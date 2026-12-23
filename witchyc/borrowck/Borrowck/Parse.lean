import Borrowck.Syntax

/-!
The concrete form of the core: s-expressions, written by hand in the corpus and by the
compiler later. See `README.md` for the grammar.
-/
namespace Borrowck

inductive SExp where
  | atom (s : String) (line : Nat)
  | str (s : String) (line : Nat)
  | list (items : List SExp) (line : Nat)
  deriving Repr, Inhabited

def SExp.line : SExp → Nat
  | .atom _ l | .str _ l | .list _ l => l

def SExp.show : SExp → String
  | .atom s _ => s
  | .str s _ => "\"" ++ s ++ "\""
  | .list xs _ => "(" ++ " ".intercalate (xs.map SExp.show) ++ ")"

inductive Tok where
  | lp (line : Nat)
  | rp (line : Nat)
  | atom (s : String) (line : Nat)
  | str (s : String) (line : Nat)

partial def tokenize (s : String) : Except String (List Tok) :=
  go s.toList 1 []
where
  isDelim (c : Char) : Bool := c == '(' || c == ')' || c.isWhitespace || c == ';' || c == '"'
  go : List Char → Nat → List Tok → Except String (List Tok)
    | [], _, acc => pure acc.reverse
    | '\n' :: cs, l, acc => go cs (l + 1) acc
    | ';' :: cs, l, acc => go (cs.dropWhile (· != '\n')) l acc
    | '(' :: cs, l, acc => go cs l (.lp l :: acc)
    | ')' :: cs, l, acc => go cs l (.rp l :: acc)
    | '"' :: cs, l, acc =>
      let body := cs.takeWhile (· != '"')
      let rest := cs.dropWhile (· != '"')
      match rest with
      | [] => throw s!"line {l}: unterminated string"
      | _ :: rest' => go rest' l (.str (String.ofList body) l :: acc)
    | c :: cs, l, acc =>
      if c.isWhitespace then go cs l acc
      else
        let w := (c :: cs).takeWhile (fun c => !isDelim c)
        let rest := (c :: cs).dropWhile (fun c => !isDelim c)
        go rest l (.atom (String.ofList w) l :: acc)

partial def parseSExps (ts : List Tok) : Except String (List SExp) := do
  let (xs, rest) ← many ts
  match rest with
  | [] => pure xs
  | .rp l :: _ => throw s!"line {l}: unexpected `)`"
  | _ => throw "parse error"
where
  one : List Tok → Except String (SExp × List Tok)
    | .atom s l :: r => pure (.atom s l, r)
    | .str s l :: r => pure (.str s l, r)
    | .lp l :: r => do
      let (xs, r') ← many r
      match r' with
      | .rp _ :: r'' => pure (.list xs l, r'')
      | _ => throw s!"line {l}: missing `)`"
    | .rp l :: _ => throw s!"line {l}: unexpected `)`"
    | [] => throw "unexpected end of input"
  many : List Tok → Except String (List SExp × List Tok)
    | [] => pure ([], [])
    | ts@(.rp _ :: _) => pure ([], ts)
    | ts => do
      let (x, r) ← one ts
      let (xs, r') ← many r
      pure (x :: xs, r')

/-! Elaboration. -/

structure Decls where
  adts : List AdtDecl := builtinAdts
  fnNames : List String := []

def err {α} (e : SExp) (msg : String) : Except String α :=
  throw s!"line {e.line}: {msg}: {e.show}"

def indexOf (xs : List String) (x : String) : Option Nat := xs.idxOf? x

/-- Lifetime names in scope: a fixed list (signatures, records) or one that grows (a local). -/
structure LtScope where
  names : List String
  grow : Bool

def elabLt (sc : LtScope) (e : SExp) : Except String (Lt × LtScope) :=
  match e with
  | .atom "static" _ => pure (.static, sc)
  | .atom s _ =>
    match indexOf sc.names s with
    | some i => pure (.v i, sc)
    | none =>
      if sc.grow then pure (.v sc.names.length, { sc with names := sc.names ++ [s] })
      else err e "unknown lifetime"
  | _ => err e "expected a lifetime"

def baseOf : String → Option Base
  | "int" => some .int | "raw" => some .raw | "pt" => some .pt | "range" => some .range
  | "counted" => some .counted
  | "node" => some .node
  | "atok" => some .atok | "alloc" => some .alloc | _ => none

def elabLts (sc : LtScope) : List SExp → Except String (List Lt × LtScope)
  | [] => pure ([], sc)
  | e :: es => do
    let (l, sc1) ← elabLt sc e
    let (ls, sc2) ← elabLts sc1 es
    pure (l :: ls, sc2)

def adtIndex (d : Decls) (name : String) : Option Nat := d.adts.findIdx? (·.name == name)

def elabPointee (d : Decls) (sc : LtScope) (e : SExp) : Except String (Pointee × LtScope) :=
  match e with
  | .atom s _ => match baseOf s with
    | some b => pure (.base b, sc)
    | none => match adtIndex d s with
      | some a => pure (.adt a [], sc)
      | none => err e "unknown type"
  | .list (.atom s _ :: args) _ => match adtIndex d s with
    | some a => do
      let (ls, sc1) ← elabLts sc args
      pure (.adt a ls, sc1)
    | none => err e "unknown type (a reference may point at a number, a token or a record)"
  | _ => err e "expected a type"

def elabLeaf (d : Decls) (sc : LtScope) (e : SExp) : Except String (Leaf × LtScope) :=
  match e with
  | .atom s _ => match baseOf s with
    | some b => pure (.base b, sc)
    | none => err e "expected a field type (number, reference or token)"
  | .list [.atom "&" _, l, p] _ => do
    let (lt, sc1) ← elabLt sc l
    let (pt, sc2) ← elabPointee d sc1 p
    pure (.ref .shr lt pt, sc2)
  | .list [.atom "&mut" _, l, p] _ => do
    let (lt, sc1) ← elabLt sc l
    let (pt, sc2) ← elabPointee d sc1 p
    pure (.ref .mut lt pt, sc2)
  | _ => err e "expected a field type (number, reference or token)"

def elabTy (d : Decls) (sc : LtScope) (e : SExp) : Except String (Ty × LtScope) :=
  match e with
  | .atom s _ => match baseOf s with
    | some b => pure (.leaf (.base b), sc)
    | none => match adtIndex d s with
      | some a => pure (.adt a [], sc)
      | none => err e "unknown type"
  | .list (.atom "&" _ :: _) _ | .list (.atom "&mut" _ :: _) _ => do
    let (l, sc1) ← elabLeaf d sc e
    pure (.leaf l, sc1)
  | .list (.atom s _ :: args) _ => match adtIndex d s with
    | some a => do
      let (ls, sc1) ← elabLts sc args
      pure (.adt a ls, sc1)
    | none => err e "unknown type"
  | _ => err e "expected a type"

def atomName : SExp → Except String String
  | .atom s _ => pure s
  | e => err e "expected a name"

def getSection (key : String) (items : List SExp) : Option (List SExp) :=
  items.findSome? fun
    | .list (.atom k _ :: rest) _ => if k == key then some rest else none
    | _ => none

def elabLtDecl (items : List SExp) : Except String (List String) :=
  match getSection "lt" items with
  | some xs => xs.mapM atomName
  | none => pure []

/-- `(type Name (lt a ..) (Variant T ..) ..)` or `(struct Name (lt a ..) (field T) ..)`. -/
def elabAdt (d : Decls) (e : SExp) : Except String AdtDecl := do
  let .list (.atom kw _ :: .atom name _ :: rest) _ := e | err e "bad type declaration"
  let lts ← elabLtDecl rest
  let sc : LtScope := { names := lts, grow := false }
  let body := rest.filter fun
    | .list (.atom "lt" _ :: _) _ => false
    | _ => true
  if kw == "struct" then
    let mut fields : List Leaf := []
    let mut names : List String := []
    for f in body do
      let .list [.atom fname _, ft] _ := f | err f "expected (field type)"
      let (lf, _) ← elabLeaf d sc ft
      fields := fields ++ [lf]
      names := names ++ [fname]
    pure { name, nparams := lts.length, variants := [{ name, fields, fieldNames := names }] }
  else
    let mut vs : List Variant := []
    for v in body do
      let .list (.atom vname _ :: fts) _ := v | err v "expected (Variant type ..)"
      let mut fields : List Leaf := []
      for ft in fts do
        let (lf, _) ← elabLeaf d sc ft
        fields := fields ++ [lf]
      vs := vs ++ [{ name := vname, fields }]
    pure { name, nparams := lts.length, variants := vs }

structure FnCtx where
  decls : Decls
  locals : List Local
  nparams : Nat
  sites : Nat := 0
  siteLines : List Nat := []

abbrev ElabM := StateT FnCtx (Except String)

def localIdx (e : SExp) : ElabM Nat := do
  let .atom s _ := e | err e "expected a local"
  match ((← get).locals.map (·.name)).idxOf? s with
  | some i => pure i
  | none => err e "unknown local"

def fieldIdx (fieldNames : List String) (e : SExp) : Except String Nat :=
  match e with
  | .atom s _ =>
    match s.toNat? with
    | some n => pure n
    | none => match fieldNames.idxOf? s with
      | some i => pure i
      | none => err e "unknown field"
  | _ => err e "expected a field"

def tyFieldNames (d : Decls) : Ty → List String
  | .adt a _ => match d.adts[a]? with
    | some { variants := [v], .. } => v.fieldNames
    | _ => []
  | _ => []

def pointeeFieldNames (d : Decls) : Ty → List String
  | .leaf (.ref _ _ (.adt a _)) => tyFieldNames d (.adt a [])
  | _ => []

def leafFieldTy (d : Decls) (t : Ty) (i : Nat) : Ty :=
  match t with
  | .adt a _ => match d.adts[a]? with
    | some { variants := [v], .. } => match v.fields[i]? with
      | some f => .leaf f
      | none => tInt
    | _ => tInt
  | _ => tInt

/-- Places: `x`, `(. x f)`, `(* x)`, `(* (. x f))`, `(. (* x) g)`, `(. (* (. x f)) g)`. -/
partial def elabPlace (e : SExp) : ElabM Place := do
  let d := (← get).decls
  match e with
  | .atom _ _ => pure { root := ← localIdx e }
  | .list [.atom "*" _, inner] _ => do
    let p ← elabPlace inner
    if p.deref then err e "a place may go through one reference"
    pure { p with deref := true }
  | .list [.atom "." _, inner, f] _ => do
    let p ← elabPlace inner
    let locals := (← get).locals
    let rootTy := (locals.getD p.root default).ty
    if p.deref then
      if p.qf.isSome then err e "nested fields are not part of the core"
      let refTy := match p.pf with
        | none => rootTy
        | some i => leafFieldTy d rootTy i
      let i ← fieldIdx (pointeeFieldNames d refTy) f
      pure { p with qf := some i }
    else
      if p.pf.isSome then err e "nested fields are not part of the core"
      let i ← fieldIdx (tyFieldNames d rootTy) f
      pure { p with pf := some i }
  | _ => err e "expected a place"

def elabOperand (e : SExp) : ElabM Operand := do
  match e with
  | .atom s _ => match s.toInt? with
    | some n => pure (.const n)
    | none => err e "expected an operand: a number, (copy place) or (move local)"
  | .list [.atom "copy" _, p] _ => pure (.copy (← elabPlace p))
  | .list [.atom "move" _, x] _ => pure (.move (← localIdx x))
  | _ => err e "expected an operand: a number, (copy place) or (move local)"

def builtinOf (s : String) : Option Builtin := allBuiltins.find? (·.name == s)

def newSite (line : Nat) : ElabM Nat := do
  let c ← get
  set { c with sites := c.sites + 1, siteLines := c.siteLines ++ [line] }
  pure c.sites

def variantIdx (d : Decls) (t : Ty) (e : SExp) : Except String Nat := do
  let .adt a _ := t | err e "not a record or sum"
  let some ad := d.adts[a]? | err e "unknown type"
  let name ← atomName e
  match ad.variants.findIdx? (·.name == name) with
  | some i => pure i
  | none => err e "unknown variant"

def elabRv (dst : Nat) (e : SExp) : ElabM Rv := do
  let c ← get
  match e with
  | .list [.atom "&" _, p] l => do
    let pl ← elabPlace p
    pure (.borrow (← newSite l) .shr pl)
  | .list [.atom "&mut" _, p] l => do
    let pl ← elabPlace p
    pure (.borrow (← newSite l) .mut pl)
  | .list (.atom "con" _ :: v :: ops) _ => do
    let tag ← variantIdx c.decls (c.locals.getD dst default).ty v
    pure (.con tag (← ops.mapM elabOperand))
  | .list (.atom "call" _ :: f :: args) _ => do
    let fname ← atomName f
    let callee ← match c.decls.fnNames.idxOf? fname, builtinOf fname with
      | some i, _ => pure (Callee.fn i)
      | none, some b => pure (Callee.builtin b)
      | none, none => err f "unknown function"
    pure (.call callee (← args.mapM elabOperand))
  | _ => pure (.use (← elabOperand e))

mutual
partial def elabStmts (es : List SExp) : ElabM Stmt := do
  match es with
  | [] => pure .skip
  | [e] => elabStmt e
  | e :: rest => pure (.seq (← elabStmt e) (← elabStmts rest))
partial def elabStmt (e : SExp) : ElabM Stmt := do
  match e with
  | .list [.atom "let" _, x, rv] _ | .list [.atom ":=" _, x, rv] _ => do
    let xi ← localIdx x
    pure (.assign xi (← elabRv xi rv))
  | .list [.atom "<-" _, p, o] _ => do
    let pl ← elabPlace p
    if !pl.deref && pl.pf.isNone then err e "write a whole local with `:=`"
    pure (.write pl (← elabOperand o))
  | .list [.atom "if" _, c, .list (.atom "then" _ :: a) _, .list (.atom "else" _ :: b) _] _ =>
    pure (.ite (← elabOperand c) (← elabStmts a) (← elabStmts b))
  | .list [.atom "if" _, c, .list (.atom "then" _ :: a) _] _ =>
    pure (.ite (← elabOperand c) (← elabStmts a) .skip)
  | .list (.atom "match" _ :: x :: arms) _ => do
    let xi ← localIdx x
    let c ← get
    let t := (c.locals.getD xi default).ty
    let .adt a _ := t | err e "match needs a record or sum"
    let some ad := c.decls.adts[a]? | err e "unknown type"
    let mut parsed : List (Nat × List Nat × Stmt) := []
    for arm in arms do
      let .list (v :: .list bs _ :: body) _ := arm | err arm "expected (Variant (binders) stmt ..)"
      let tag ← variantIdx c.decls t v
      let bis ← bs.mapM localIdx
      let s ← elabStmts body
      parsed := parsed ++ [(tag, bis, s)]
    let mut out : Arms := .nil
    for i in (List.range ad.variants.length).reverse do
      match parsed.find? (·.1 == i) with
      | some (_, bis, s) => out := .cons bis s out
      | none => err e s!"missing arm for `{(ad.variants.getD i default).name}`"
    pure (.mtch xi out)
  | .list (.atom "loop" _ :: body) _ => pure (.loop (← elabStmts body))
  | .list [.atom "break" _] _ => pure .brk
  | .list [.atom "continue" _] _ => pure .cont
  | .list [.atom "return" _, o] _ => pure (.ret (← elabOperand o))
  | .list [.atom "end" _, x] _ => pure (.kill (← localIdx x))
  | .list (.atom "seq" _ :: body) _ => elabStmts body
  | .list [.atom "skip" _] _ => pure .skip
  | _ => err e "unknown statement"
end

def elabSig (d : Decls) (items : List SExp) : Except String (Sig × List String × List String) := do
  let lts ← elabLtDecl items
  let sc : LtScope := { names := lts, grow := false }
  let outl ← match getSection "outlives" items with
    | some xs => xs.mapM fun
        | .list [a, b] l => do
          let (la, _) ← elabLt sc a
          let (lb, _) ← elabLt sc b
          match la, lb with
          | .v i, .v j => pure (i, j)
          | _, _ => err (.list [a, b] l) "outlives needs two lifetime parameters"
        | x => err x "expected (a b) for 'a: 'b"
    | none => pure []
  let ps := (getSection "params" items).getD []
  let mut names : List String := []
  let mut tys : List Ty := []
  for p in ps do
    let .list [.atom n _, t] _ := p | err p "expected (name type)"
    let (ty, _) ← elabTy d sc t
    names := names ++ [n]
    tys := tys ++ [ty]
  let res ← match getSection "result" items with
    | some [t] => do
      let (ty, _) ← elabTy d sc t
      pure ty
    | _ => pure tInt
  pure ({ nlts := lts.length, outlives := outl, params := tys, result := res }, names, lts)

def elabFn (d : Decls) (e : SExp) : Except String FnDecl := do
  let .list (.atom kw _ :: .atom name _ :: items) _ := e | err e "bad function"
  let (sig, pnames, _) ← elabSig d items
  let mut locals : List Local := (pnames.zip sig.params).map fun (n, t) =>
    { name := n, ty := t, nslots := sig.nlts }
  for l in (getSection "locals" items).getD [] do
    let .list [.atom n _, t] _ := l | err l "expected (name type)"
    let (ty, sc) ← elabTy d { names := [], grow := true } t
    locals := locals ++ [{ name := n, ty, nslots := sc.names.length }]
  if kw == "extern" then
    pure { name, sig, locals, body := none }
  else
    let body := (getSection "body" items).getD []
    let ctx : FnCtx := { decls := d, locals, nparams := sig.params.length }
    let (s, c) ← (elabStmts body).run ctx
    pure { name, sig, locals, body := some s, siteLines := c.siteLines }

def elabProgram (src : String) : Except String Program := do
  let es ← parseSExps (← tokenize src)
  let mut d : Decls := {}
  for e in es do
    match e with
    | .list (.atom "type" _ :: _) _ | .list (.atom "struct" _ :: _) _ =>
      d := { d with adts := d.adts ++ [← elabAdt d e] }
    | .list (.atom "fn" _ :: .atom n _ :: _) _ | .list (.atom "extern" _ :: .atom n _ :: _) _ =>
      d := { d with fnNames := d.fnNames ++ [n] }
    | _ => err e "expected type, struct, fn or extern"
  let mut fns : List FnDecl := []
  for e in es do
    match e with
    | .list (.atom "fn" _ :: _) _ | .list (.atom "extern" _ :: _) _ =>
      fns := fns ++ [← elabFn d e]
    | _ => pure ()
  pure { adts := d.adts, fns }

end Borrowck
