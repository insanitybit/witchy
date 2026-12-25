namespace Tailrec

/-- Upper bound for Witchy `U64` arithmetic (`2^64 - 1`). -/
def U64_MAX : Nat := 18446744073709551615

abbrev VarId := Nat
abbrev FuncId := Nat
abbrev DropEvent := Nat

/-- Memory locations distinguish caller-owned external memory from stack-frame storage. -/
inductive Loc where
  | ext (id : Nat)
  | frame (depth : Nat) (slot : VarId)
  deriving DecidableEq, Repr

/-- Runtime values in the core tail-call IR. -/
inductive Val where
  | u64 (n : Nat)
  | bool (b : Bool)
  | own (tag : DropEvent)
  | ref (loc : Loc)
  deriving DecidableEq, Repr

/-- Checked arithmetic traps modeled identically to Witchy's Wasm/Native backends. -/
inductive TrapKind where
  | overflow
  | underflow
  | typeError
  | badArity
  deriving DecidableEq, Repr

/-- Memory-safety violations (borrowing a frame slot overwritten by loop reuse). -/
inductive BadError where
  | danglingRef (loc : Loc)
  deriving DecidableEq, Repr

/-- Expressions with checked unsigned arithmetic, comparisons, and borrows. -/
inductive Expr where
  | litU64 (n : Nat)
  | litBool (b : Bool)
  | litOwn (tag : DropEvent)
  | var (x : VarId)
  | add (a b : Expr)
  | sub (a b : Expr)
  | mul (a b : Expr)
  | eq (a b : Expr)
  | lt (a b : Expr)
  | le (a b : Expr)
  | not (a : Expr)
  | borrowExt (id : Nat)
  | borrowFrame (slot : VarId)
  | deref (e : Expr)
  deriving DecidableEq, Repr

/-- Core statements: pure returns, tail calls, non-tail calls, explicit drops,
    pending post-call drops (`dropAfter`), local bindings, and branches. -/
inductive Stmt where
  | ret (e : Expr)
  | tailCall (callee : FuncId) (args : List Expr)
  | letBind (x : VarId) (e : Expr) (rest : Stmt)
  | drop (x : VarId) (rest : Stmt)
  | ite (cond : Expr) (yes no : Stmt)
  | nonTailAdd (e : Expr) (callee : FuncId) (args : List Expr)
  | dropAfterCall (x : VarId) (callee : FuncId) (args : List Expr)
  deriving DecidableEq, Repr

/-- A function definition in the core IR. -/
structure Func where
  name : String
  params : List VarId
  body : Stmt
  isTailrec : Bool
  deriving DecidableEq, Repr

/-- A program is a finite list of functions indexed by `FuncId`. -/
abbrev Program := List Func

def Program.get? (p : Program) (id : FuncId) : Option Func :=
  p[id]?

end Tailrec
