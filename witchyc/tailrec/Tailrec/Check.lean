import Tailrec.Syntax
import Tailrec.Semantics

namespace Tailrec

/-- Whether an expression may evaluate to a current-frame reference, given the set of
    variables `tainted` that may hold a current-frame reference.
    Note: arithmetic and comparisons always produce `U64` or `Bool` (`false`);
    dereferencing an external (untainted) reference produces a non-frame value (`false`). -/
def exprMayHoldFrameRef (tainted : List VarId) : Expr → Bool
  | .litU64 _ => false
  | .litBool _ => false
  | .litOwn _ => false
  | .var x => x ∈ tainted
  | .add _ _ => false
  | .sub _ _ => false
  | .mul _ _ => false
  | .eq _ _ => false
  | .lt _ _ => false
  | .le _ _ => false
  | .not _ => false
  | .borrowExt _ => false
  | .borrowFrame _ => true
  | .deref a => exprMayHoldFrameRef tainted a

/-- Check that every `.borrowFrame slot` borrows a slot already bound in the current iteration. -/
def exprWellScoped (bound : List VarId) : Expr → Bool
  | .litU64 _ | .litBool _ | .litOwn _ | .borrowExt _ => true
  | .var _ => true
  | .borrowFrame slot => slot ∈ bound
  | .add a b | .sub a b | .mul a b | .eq a b | .lt a b | .le a b =>
    exprWellScoped bound a && exprWellScoped bound b
  | .not a | .deref a => exprWellScoped bound a

/-- Executable admission checker for a `tailrec` statement body targeting SCC `allowed`
    within program `p`. Enforces:
    1. Strict tail position (rejects `nonTailAdd`).
    2. No pending post-call cleanup/destructors (rejects `dropAfterCall`).
    3. Every tail call targets a function in `allowed` with matching parameter arity.
    4. No tail-call argument (or returned value) carries a current-frame reference.
    5. Every `borrowFrame slot` borrows a slot bound in the current iteration. -/
def checkStmt (p : Program) (allowed : List FuncId) (bound tainted : List VarId) : Stmt → Bool
  | .ret e => exprWellScoped bound e && !exprMayHoldFrameRef tainted e
  | .tailCall callee args =>
    (callee ∈ allowed) &&
    (match p.get? callee with
     | some f => args.length == f.params.length
     | none => false) &&
    args.all (fun a => exprWellScoped bound a && !exprMayHoldFrameRef tainted a)
  | .letBind x e rest =>
    exprWellScoped bound e &&
    let tainted' := if exprMayHoldFrameRef tainted e then x :: tainted else tainted.filter (· != x)
    checkStmt p allowed (x :: bound) tainted' rest
  | .drop _ rest =>
    checkStmt p allowed bound tainted rest
  | .ite cond yes no =>
    exprWellScoped bound cond &&
    checkStmt p allowed bound tainted yes &&
    checkStmt p allowed bound tainted no
  | .nonTailAdd _ _ _ => false
  | .dropAfterCall _ _ _ => false

/-- Whether a statement contains at least one tail call into `allowed`. -/
def hasTailCall (allowed : List FuncId) : Stmt → Bool
  | .ret _ => false
  | .tailCall callee _ => callee ∈ allowed
  | .letBind _ _ rest => hasTailCall allowed rest
  | .drop _ rest => hasTailCall allowed rest
  | .ite _ yes no => hasTailCall allowed yes || hasTailCall allowed no
  | .nonTailAdd _ _ _ => false
  | .dropAfterCall _ _ _ => false

/-- Admission predicate for a self-recursive `tailrec` function at index `selfId` in program `p`. -/
def checkSelfTailrec (p : Program) (selfId : FuncId) : Bool :=
  match p.get? selfId with
  | some f =>
    f.isTailrec &&
    hasTailCall [selfId] f.body &&
    checkStmt p [selfId] f.params [] f.body
  | none => false

/-- Admission predicate for a mutually recursive `tailrec` SCC `scc` in program `p`. -/
def checkMutualSCC (p : Program) (scc : List FuncId) : Bool :=
  !scc.isEmpty &&
  scc.all (fun fid =>
    match p.get? fid with
    | some f => f.isTailrec && hasTailCall scc f.body && checkStmt p scc f.params [] f.body
    | none => false)

end Tailrec
