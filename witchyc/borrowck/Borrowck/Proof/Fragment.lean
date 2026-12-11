import Borrowck.Check

/-!
The fragment of the core the soundness proof covers, as a computable check.

* Types: numbers, references and records or sums. A reference points at a number or at a
  record or sum whose fields are all numbers and that takes no lifetime arguments, so no
  reference is ever reached through another one (invariance plays no part). A record or
  sum field is a number or such a reference. Every lifetime variable a type mentions is one
  of its declaration's slots or parameters.
* Statements: everything but calls. A borrow names a place of a local, not a place behind
  a reference (no reborrows). Every local named exists, and borrow sites are numbered
  apart.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof

def ltOK (ns : Nat) : Lt → Bool
  | .v i => decide (i < ns)
  | .static => true

/-- A pointee: a number, or a record or sum of numbers with no lifetime arguments. -/
def ptOK (adts : List AdtDecl) : Pointee → Bool
  | .base b => b == .int
  | .adt a as => as.isEmpty &&
      match adts[a]? with
      | some d => d.variants.all fun v => v.fields.all (· == .base .int)
      | none => false

def leafOK (adts : List AdtDecl) (ns : Nat) : Leaf → Bool
  | .base b => b == .int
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

def rvOK (N : Nat) : Rv → Bool
  | .use o => opOK N o
  | .borrow _ _ p => decide (p.root < N) && !p.deref
  | .con _ os => os.all (opOK N)
  | .call _ _ => false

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

/-- One function is in the fragment. -/
def fnInFragment (adts : List AdtDecl) (f : FnDecl) : Bool :=
  match f.body with
  | none => true
  | some body =>
    stmtOK f.locals.length body &&
    f.locals.all (fun l => tyOK adts l.nslots l.ty) &&
    decide ((collectSites body).map (·.1)).Nodup

/-- The program is in the fragment: every function is. -/
def inFragment (P : Program) : Bool := P.fns.all (fnInFragment P.adts)

end Borrowck.Proof
