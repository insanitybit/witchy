import Borrowck.Check

/-!
The fragment of the core the soundness proof covers, as a computable check.

* Types: numbers, addresses, permission tokens, references and records or sums. A
  reference points at a number, at a `PointsTo` token, or at a record or sum whose fields
  are all numbers and that takes no lifetime arguments, so no reference is ever reached
  through another one.
  A record or sum field is a leaf of these kinds. Every lifetime variable a type mentions
  is one of its declaration's slots or parameters.
* Statements: all of them. A borrow names a place of a local or a place behind a
  reference a local holds (a reborrow). Calls reach functions with bodies, functions known only by
  their signature, and the token operations that create no loan (`alloc`, `free`,
  `into_parts`, `from_parts`, `release`, `split`, `join`, `cell`, `unsplit`); `borrow`,
  `borrow_mut`, `init` and `take` are not in the fragment.
* Functions: the signature's types are of these kinds, and the parameters are the first
  locals, with the signature's types and one slot per lifetime parameter.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof

def ltOK (ns : Nat) : Lt → Bool
  | .v i => decide (i < ns)
  | .static => true

/-- A pointee: a number, a `PointsTo` token, or a record or sum of numbers with no lifetime
arguments. -/
def ptOK (adts : List AdtDecl) : Pointee → Bool
  | .base b => b == .int || b == .pt
  | .adt a as => as.isEmpty &&
      match adts[a]? with
      | some d => d.variants.all fun v => v.fields.all (· == .base .int)
      | none => false

def leafOK (adts : List AdtDecl) (ns : Nat) : Leaf → Bool
  | .base _ => true
  | .ref _ l p => ltOK ns l && ptOK adts p

def adtOK (adts : List AdtDecl) (a : Nat) : Bool :=
  match adts[a]? with
  | some d => d.variants.all fun v => v.fields.all (leafOK adts d.nparams)
  | none => false

def tyOK (adts : List AdtDecl) (ns : Nat) : Ty → Bool
  | .leaf t => leafOK adts ns t
  | .adt a as => as.all (ltOK ns) && adtOK adts a

def opOK (N : Nat) : Operand → Bool
  | .copy p => decide (p.root < N)
  | .move x => decide (x < N)
  | .const _ => true

/-- The token operations in the fragment: those that create no loan. -/
def builtinOK : Builtin → Bool
  | .borrow | .borrowMut | .init | .take => false
  | _ => true

def rvOK (N : Nat) : Rv → Bool
  | .use o => opOK N o
  | .borrow _ _ p => decide (p.root < N)
  | .con _ os => os.all (opOK N)
  | .call (.fn _) os => os.all (opOK N)
  | .call (.builtin b) os => builtinOK b && os.all (opOK N)

mutual
def stmtOK (N : Nat) : Stmt → Bool
  | .skip => true
  | .seq a b => stmtOK N a && stmtOK N b
  | .assign x rv => decide (x < N) && rvOK N rv
  | .write p o => decide (p.root < N) && opOK N o
  | .ite c a b => opOK N c && stmtOK N a && stmtOK N b
  | .mtch x arms => decide (x < N) && armsOK N arms
  | .loop b => stmtOK N b
  | .brk => true
  | .cont => true
  | .ret o => opOK N o
  | .kill x => decide (x < N)
def armsOK (N : Nat) : Arms → Bool
  | .nil => true
  | .cons bs s r => bs.all (fun b => decide (b < N)) && stmtOK N s && armsOK N r
end

/-- The signature's types are in the fragment. -/
def sigOK (adts : List AdtDecl) (sig : Sig) : Bool :=
  sig.params.all (tyOK adts sig.nlts) && tyOK adts sig.nlts sig.result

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
    stmtOK f.locals.length body &&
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
