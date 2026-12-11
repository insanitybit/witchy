import Borrowck.Check

/-!
The fragment of the core the soundness proof covers, as a computable check.

* Types: numbers, addresses, permission tokens, references and records or sums. A
  reference points at a number, at a `PointsTo` token, or at a record or sum whose fields
  are numbers or references.
  A record or sum field is a leaf of these kinds. Every lifetime variable a type mentions
  is one of its declaration's slots or parameters.
* Statements: all of them, except that a place copied through a reference holds only
  references to places holding no reference (`flatOK`), and no place behind a reference whose
  type holds a `&mut` is written (`wrOK`). A borrow names a place of a local or a place behind a
  reference a local holds (a reborrow). Calls reach functions with bodies, functions known only by
  their signature, and every token operation.
* Functions: the signature's types are of these kinds, its outlives bounds name its lifetime
  parameters, and the parameters are the first locals, with the signature's types and one slot
  per lifetime parameter.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof

def ltOK (ns : Nat) : Lt → Bool
  | .v i => decide (i < ns)
  | .static => true

/-- A pointee: a number, a `PointsTo` token, or a record or sum whose fields are numbers or
references. -/
def ptOK (adts : List AdtDecl) : Pointee → Bool
  | .base b => b == .int || b == .pt
  | .adt a _ =>
      match adts[a]? with
      | some d => d.variants.all fun v => v.fields.all fun f => f == .base .int || f.isRef
      | none => false

def leafOK (adts : List AdtDecl) (ns : Nat) : Leaf → Bool
  | .base _ => true
  | .ref _ l p => ltOK ns l && p.lts.all (ltOK ns) && ptOK adts p

def adtOK (adts : List AdtDecl) (a : Nat) : Bool :=
  match adts[a]? with
  | some d => d.variants.all fun v => v.fields.all (leafOK adts d.nparams)
  | none => false

def tyOK (adts : List AdtDecl) (ns : Nat) : Ty → Bool
  | .leaf t => leafOK adts ns t
  | .adt a as => as.all (ltOK ns) && adtOK adts a

/-- A type holds a reference. -/
def _root_.Borrowck.Ty.hasRef (adts : List AdtDecl) : Ty → Bool
  | .leaf t => t.isRef
  | .adt a _ => (adtFields adts a).any Leaf.isRef

/-- A reference leaf whose pointee holds no reference. -/
def _root_.Borrowck.Leaf.flatRef (adts : List AdtDecl) : Leaf → Bool
  | .base _ => true
  | .ref _ _ p => !p.toTy.hasRef adts

/-- Every reference a value of this type holds points at a place holding no reference. -/
def _root_.Borrowck.Ty.refsFlat (adts : List AdtDecl) : Ty → Bool
  | .leaf t => t.flatRef adts
  | .adt a _ => (adtFields adts a).all (Leaf.flatRef adts)

/-- A place copied through a reference holds only references to places holding no reference:
what a holder's reference points at is typed in the holder's view one level deep. -/
def flatOK (adts : List AdtDecl) (locals : List Local) (p : Place) : Bool :=
  !p.deref ||
    match placeInfo adts locals p with
    | some pi => pi.ty.refsFlat adts
    | none => false

/-- A place written through a reference holds no `&mut`: what is written there is copied, or holds no
reference at all. -/
def wrOK (adts : List AdtDecl) (locals : List Local) (p : Place) : Bool :=
  !p.deref ||
    match placeInfo adts locals p with
    | some pi => pi.ty.isCopy adts || !pi.ty.hasRef adts
    | none => false

def opOK (adts : List AdtDecl) (locals : List Local) (N : Nat) : Operand → Bool
  | .copy p => decide (p.root < N) && flatOK adts locals p
  | .move x => decide (x < N)
  | .const _ => true

def rvOK (adts : List AdtDecl) (locals : List Local) (N : Nat) : Rv → Bool
  | .use o => opOK adts locals N o
  | .borrow _ _ p => decide (p.root < N)
  | .con _ os => os.all (opOK adts locals N)
  | .call _ os => os.all (opOK adts locals N)

mutual
def stmtOK (adts : List AdtDecl) (locals : List Local) (N : Nat) : Stmt → Bool
  | .skip => true
  | .seq a b => stmtOK adts locals N a && stmtOK adts locals N b
  | .assign x rv => decide (x < N) && rvOK adts locals N rv
  | .write p o => decide (p.root < N) && wrOK adts locals p && opOK adts locals N o
  | .ite c a b => opOK adts locals N c && stmtOK adts locals N a && stmtOK adts locals N b
  | .mtch x arms => decide (x < N) && armsOK adts locals N arms
  | .loop b => stmtOK adts locals N b
  | .brk => true
  | .cont => true
  | .ret o => opOK adts locals N o
  | .kill x => decide (x < N)
def armsOK (adts : List AdtDecl) (locals : List Local) (N : Nat) : Arms → Bool
  | .nil => true
  | .cons bs s r => bs.all (fun b => decide (b < N)) && stmtOK adts locals N s && armsOK adts locals N r
end

/-- The signature's types are in the fragment, and every lifetime an outlives bound names is one
of its parameters. -/
def sigOK (adts : List AdtDecl) (sig : Sig) : Bool :=
  sig.params.all (tyOK adts sig.nlts) && tyOK adts sig.nlts sig.result &&
  sig.outlives.all fun p => decide (p.1 < sig.nlts) && decide (p.2 < sig.nlts)

/-- The parameters are the first locals, with the signature's types and a slot per
lifetime parameter. -/
def paramsOK (f : FnDecl) : Bool :=
  (List.range f.sig.params.length).all fun i =>
    match f.locals[i]?, f.sig.params[i]? with
    | some loc, some t => loc.ty == t && loc.nslots == f.sig.nlts
    | _, _ => false

/-- One function is in the fragment. -/
def fnInFragment (adts : List AdtDecl) (f : FnDecl) : Bool :=
  sigOK adts f.sig &&
  match f.body with
  | none => true
  | some body =>
    stmtOK adts f.locals f.locals.length body &&
    f.locals.all (fun l => tyOK adts l.nslots l.ty) &&
    decide ((collectSites body).map (·.1)).Nodup &&
    paramsOK f

def adtFieldsAre (adts : List AdtDecl) (a : Nat) (fs : List Leaf) : Bool :=
  match adts[a]? with
  | some d => d.variants.map (·.fields) == [fs]
  | none => false

/-- The records the token operations build are the first three declarations. -/
def builtinAdtsOK (adts : List AdtDecl) : Bool :=
  adtFieldsAre adts adtParts [.base .raw, .base .atok, .base .range] &&
  adtFieldsAre adts adtHalves [.base .range, .base .range] &&
  adtFieldsAre adts adtCellSplit [.base .range, .base .pt, .base .range]

/-- The program is in the fragment: every function is. -/
def inFragment (P : Program) : Bool := builtinAdtsOK P.adts && P.fns.all (fnInFragment P.adts)

end Borrowck.Proof
