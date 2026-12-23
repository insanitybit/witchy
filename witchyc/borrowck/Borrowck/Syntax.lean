/-
Witchy core: the language every function's loan behaviour is lowered to before the
reference checker and the semantics see it.

The core is first order. Generic code reaches it monomorphised, and closures reach it as
records of their captures plus a function taking the record, so neither appears here.
Nested records are flattened by the lowering: a record's fields are leaves (numbers,
references, permission tokens), and a reference points at a number, a token or a record.
-/
namespace Borrowck

/-- Shared (`&`) or unique (`&mut`). -/
inductive RK where
  | shr
  | mut
  deriving DecidableEq, Repr, Inhabited

/-- A lifetime written in a type. `v i` is a variable of the enclosing declaration:
a slot of a local, a lifetime parameter of a function, or a parameter of a record. -/
inductive Lt where
  | v (i : Nat)
  | static
  deriving DecidableEq, Repr, Inhabited

/-- Leaf types that hold no lifetime. The four token types are linear ghost values. -/
inductive Base where
  | int
  | raw     -- `RawAllocation<Int>`: a copyable address with an allocation identity
  | pt      -- `PointsTo<Int>`: permission for one cell
  | range   -- `PointsToRange<Int>`: permission for a run of cells
  | atok    -- `AllocationToken<Int>`: the allocation as a whole
  | alloc   -- `Allocation<Int>`: the owner in owner mode
  | counted -- `Rc<Int>`: one of the handles of a counted allocation
  | node    -- `Rc<Cell<Option<Node>>>`: a handle of a counted cell that holds another such handle
  deriving DecidableEq, Repr, Inhabited

/-- What a reference points at. -/
inductive Pointee where
  | base (b : Base)
  | adt (a : Nat) (args : List Lt)
  deriving DecidableEq, Repr, Inhabited

/-- The type of a record field or of a scalar local. -/
inductive Leaf where
  | base (b : Base)
  | ref (k : RK) (l : Lt) (p : Pointee)
  deriving DecidableEq, Repr, Inhabited

/-- The type of a local, parameter or result. -/
inductive Ty where
  | leaf (t : Leaf)
  | adt (a : Nat) (args : List Lt)
  deriving DecidableEq, Repr, Inhabited

structure Variant where
  name : String
  fields : List Leaf
  fieldNames : List String := []
  deriving Repr, Inhabited

/-- A record (one variant) or sum (several). Fields mention parameters `v 0 .. nparams-1`. -/
structure AdtDecl where
  name : String
  nparams : Nat
  variants : List Variant
  deriving Repr, Inhabited

/-- A place: a local, optionally one of its fields, optionally dereferenced, optionally a
field of the referent. `(*x.f).g` is `{root := x, pf := f, deref := true, qf := g}`. -/
structure Place where
  root : Nat
  pf : Option Nat := none
  deref : Bool := false
  qf : Option Nat := none
  deriving DecidableEq, Repr, Inhabited

inductive Operand where
  | copy (p : Place)
  | move (x : Nat)
  | const (n : Int)
  deriving DecidableEq, Repr, Inhabited

/-- Operations on permission tokens and allocations, with the signatures in `builtinSig`. -/
inductive Builtin where
  | alloc | free | intoParts | fromParts | release
  | split | join | cell | unsplit
  | borrow | borrowMut | init | take
  | counted | share | get | finish
  | node | nodeShare | nodeSet | nodeTake | nodeEnd
  deriving DecidableEq, Repr, Inhabited

inductive Callee where
  | fn (i : Nat)
  | builtin (b : Builtin)
  deriving DecidableEq, Repr, Inhabited

inductive Rv where
  | use (o : Operand)
  /-- `&place` or `&mut place`; `site` names this borrow in the function. -/
  | borrow (site : Nat) (k : RK) (p : Place)
  /-- Build a value of the destination's record or sum type. -/
  | con (tag : Nat) (ops : List Operand)
  | call (f : Callee) (args : List Operand)
  deriving DecidableEq, Repr, Inhabited

mutual
inductive Stmt where
  | skip
  | seq (a b : Stmt)
  /-- Assign a whole local: a strong update. -/
  | assign (x : Nat) (rv : Rv)
  /-- Write a field of a local, or through a reference. -/
  | write (p : Place) (o : Operand)
  | ite (c : Operand) (a b : Stmt)
  /-- Move a record or sum out of a local and bind the fields of its variant. -/
  | mtch (x : Nat) (arms : Arms)
  | loop (body : Stmt)
  | brk
  | cont
  | ret (o : Operand)
  /-- The local's storage ends (its scope closes). -/
  | kill (x : Nat)
  deriving Repr, Inhabited
inductive Arms where
  | nil
  | cons (binders : List Nat) (s : Stmt) (rest : Arms)
  deriving Repr, Inhabited
end

def Arms.get : Arms → Nat → Option (List Nat × Stmt)
  | .nil, _ => none
  | .cons bs s _, 0 => some (bs, s)
  | .cons _ _ r, n + 1 => r.get n

def Arms.length : Arms → Nat
  | .nil => 0
  | .cons _ _ r => r.length + 1

structure Sig where
  nlts : Nat
  /-- `(a, b)` is `'a: 'b`. -/
  outlives : List (Nat × Nat) := []
  params : List Ty
  result : Ty
  deriving Repr, Inhabited

structure Local where
  name : String
  ty : Ty
  /-- Number of lifetime slots of this local: its type mentions `v 0 .. nslots-1`. -/
  nslots : Nat
  deriving Repr, Inhabited

structure FnDecl where
  name : String
  sig : Sig
  /-- The first `sig.params.length` locals are the parameters. -/
  locals : List Local
  /-- `none` for a function known only by its signature. -/
  body : Option Stmt
  /-- For each borrow site: its source line, for messages. -/
  siteLines : List Nat := []
  deriving Repr, Inhabited

structure Program where
  adts : List AdtDecl
  fns : List FnDecl
  deriving Repr, Inhabited

/-! Built-in records used by the token operations. -/

def adtParts : Nat := 0
def adtHalves : Nat := 1
def adtCellSplit : Nat := 2
def adtContents : Nat := 3

def builtinAdts : List AdtDecl :=
  [ { name := "Parts", nparams := 0,
      variants := [{ name := "Parts", fields := [.base .raw, .base .atok, .base .range],
                     fieldNames := ["raw", "whole", "range"] }] },
    { name := "Halves", nparams := 0,
      variants := [{ name := "Halves", fields := [.base .range, .base .range],
                     fieldNames := ["low", "high"] }] },
    { name := "CellSplit", nparams := 0,
      variants := [{ name := "CellSplit", fields := [.base .range, .base .pt, .base .range],
                     fieldNames := ["low", "cell", "high"] }] },
    { name := "Contents", nparams := 0,
      variants := [{ name := "Empty", fields := [], fieldNames := [] },
                   { name := "Holds", fields := [.base .node], fieldNames := ["node"] }] } ]

def tInt : Ty := .leaf (.base .int)
def tBase (b : Base) : Ty := .leaf (.base b)

/-- The signatures of the token operations (section 5 of the ownership design). -/
def builtinSig : Builtin → Sig
  | .alloc => { nlts := 0, params := [tInt], result := tBase .alloc }
  | .free => { nlts := 0, params := [tBase .alloc], result := tInt }
  | .intoParts => { nlts := 0, params := [tBase .alloc], result := .adt adtParts [] }
  | .fromParts => { nlts := 0, params := [tBase .raw, tBase .atok, tBase .range],
                    result := tBase .alloc }
  | .release => { nlts := 0, params := [tBase .raw, tBase .atok, tBase .range], result := tInt }
  | .split => { nlts := 0, params := [tBase .range, tInt], result := .adt adtHalves [] }
  | .join => { nlts := 0, params := [tBase .range, tBase .range], result := tBase .range }
  | .cell => { nlts := 0, params := [tBase .range, tInt], result := .adt adtCellSplit [] }
  | .unsplit => { nlts := 0, params := [tBase .range, tBase .pt, tBase .range],
                  result := tBase .range }
  | .borrow => { nlts := 1, params := [tBase .raw, .leaf (.ref .shr (.v 0) (.base .pt))],
                 result := .leaf (.ref .shr (.v 0) (.base .int)) }
  | .borrowMut => { nlts := 1, params := [tBase .raw, .leaf (.ref .mut (.v 0) (.base .pt))],
                    result := .leaf (.ref .mut (.v 0) (.base .int)) }
  | .init => { nlts := 1, params := [tBase .raw, .leaf (.ref .mut (.v 0) (.base .pt)), tInt],
               result := tInt }
  | .take => { nlts := 1, params := [tBase .raw, .leaf (.ref .mut (.v 0) (.base .pt))],
               result := tInt }
  | .counted => { nlts := 0, params := [tInt], result := tBase .counted }
  | .share => { nlts := 1, params := [.leaf (.ref .shr (.v 0) (.base .counted))],
                result := tBase .counted }
  | .get => { nlts := 1, params := [.leaf (.ref .shr (.v 0) (.base .counted))],
              result := .leaf (.ref .shr (.v 0) (.base .int)) }
  | .finish => { nlts := 0, params := [tBase .counted], result := tInt }
  | .node => { nlts := 0, params := [], result := tBase .node }
  | .nodeShare => { nlts := 1, params := [.leaf (.ref .shr (.v 0) (.base .node))],
                    result := tBase .node }
  | .nodeSet => { nlts := 1, params := [.leaf (.ref .shr (.v 0) (.base .node)), tBase .node],
                  result := .adt adtContents [] }
  | .nodeTake => { nlts := 1, params := [.leaf (.ref .shr (.v 0) (.base .node))],
                   result := .adt adtContents [] }
  | .nodeEnd => { nlts := 0, params := [tBase .node], result := .adt adtContents [] }

def Builtin.name : Builtin → String
  | .alloc => "alloc" | .free => "free" | .intoParts => "into_parts"
  | .fromParts => "from_parts" | .release => "release" | .split => "split"
  | .join => "join" | .cell => "cell" | .unsplit => "unsplit" | .borrow => "borrow"
  | .borrowMut => "borrow_mut" | .init => "init" | .take => "take"
  | .counted => "counted" | .share => "counted_share" | .get => "counted_get"
  | .finish => "counted_end" | .node => "node" | .nodeShare => "node_share"
  | .nodeSet => "node_set" | .nodeTake => "node_take" | .nodeEnd => "node_end"

def allBuiltins : List Builtin :=
  [.alloc, .free, .intoParts, .fromParts, .release, .split, .join, .cell, .unsplit,
   .borrow, .borrowMut, .init, .take, .counted, .share, .get, .finish,
   .node, .nodeShare, .nodeSet, .nodeTake, .nodeEnd]

end Borrowck
