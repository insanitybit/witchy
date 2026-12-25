import Tailrec.Syntax

namespace Tailrec

/-- Local variable environment mapping `VarId` to its current value. -/
abbrev Env := VarId → Option Val

def Env.empty : Env := fun _ => none

def Env.set (env : Env) (x : VarId) (v : Val) : Env :=
  fun y => if y == x then some v else env y

def Env.bindParams : List VarId → List Val → Option Env
  | [], [] => some Env.empty
  | x :: xs, v :: vs =>
    match Env.bindParams xs vs with
    | some env => some (env.set x v)
    | none => none
  | _, _ => none

/-- External caller-owned heap/stack store (unaffected by reusing the callee frame). -/
abbrev ExtStore := Nat → Option Val

/-- Call-stack frame store: maps `(frameDepth, slot)` to its stored value. -/
abbrev FrameStore := Nat → VarId → Option Val

def FrameStore.empty : FrameStore := fun _ _ => none

def FrameStore.write (fs : FrameStore) (d : Nat) (x : VarId) (v : Val) : FrameStore :=
  fun d' y => if d' == d && y == x then some v else fs d' y

def FrameStore.writeEnv (fs : FrameStore) (d : Nat) (xs : List VarId) (vs : List Val) : FrameStore :=
  match xs, vs with
  | x :: xs', v :: vs' => (fs.write d x v).writeEnv d xs' vs'
  | _, _ => fs

/-- Expression evaluation result. -/
inductive ExprRes where
  | ok (v : Val)
  | trap (t : TrapKind)
  | bad (b : BadError)
  deriving DecidableEq, Repr

/-- Evaluate an expression at current call depth `depth`. -/
def evalExpr (ext : ExtStore) (fs : FrameStore) (depth : Nat) (env : Env) : Expr → ExprRes
  | .litU64 n =>
    if n ≤ U64_MAX then .ok (.u64 n) else .trap .overflow
  | .litBool b => .ok (.bool b)
  | .litOwn tag => .ok (.own tag)
  | .var x =>
    match env x with
    | some v => .ok v
    | none => .trap .typeError
  | .add a b =>
    match evalExpr ext fs depth env a with
    | .ok (.u64 x) =>
      match evalExpr ext fs depth env b with
      | .ok (.u64 y) =>
        if x + y ≤ U64_MAX then .ok (.u64 (x + y)) else .trap .overflow
      | .ok _ => .trap .typeError
      | err => err
    | .ok _ => .trap .typeError
    | err => err
  | .sub a b =>
    match evalExpr ext fs depth env a with
    | .ok (.u64 x) =>
      match evalExpr ext fs depth env b with
      | .ok (.u64 y) =>
        if y ≤ x then .ok (.u64 (x - y)) else .trap .underflow
      | .ok _ => .trap .typeError
      | err => err
    | .ok _ => .trap .typeError
    | err => err
  | .mul a b =>
    match evalExpr ext fs depth env a with
    | .ok (.u64 x) =>
      match evalExpr ext fs depth env b with
      | .ok (.u64 y) =>
        if x * y ≤ U64_MAX then .ok (.u64 (x * y)) else .trap .overflow
      | .ok _ => .trap .typeError
      | err => err
    | .ok _ => .trap .typeError
    | err => err
  | .eq a b =>
    match evalExpr ext fs depth env a with
    | .ok (.u64 x) =>
      match evalExpr ext fs depth env b with
      | .ok (.u64 y) => .ok (.bool (x == y))
      | .ok _ => .trap .typeError
      | err => err
    | .ok (.bool x) =>
      match evalExpr ext fs depth env b with
      | .ok (.bool y) => .ok (.bool (x == y))
      | .ok _ => .trap .typeError
      | err => err
    | .ok _ => .trap .typeError
    | err => err
  | .lt a b =>
    match evalExpr ext fs depth env a with
    | .ok (.u64 x) =>
      match evalExpr ext fs depth env b with
      | .ok (.u64 y) => .ok (.bool (decide (x < y)))
      | .ok _ => .trap .typeError
      | err => err
    | .ok _ => .trap .typeError
    | err => err
  | .le a b =>
    match evalExpr ext fs depth env a with
    | .ok (.u64 x) =>
      match evalExpr ext fs depth env b with
      | .ok (.u64 y) => .ok (.bool (decide (x ≤ y)))
      | .ok _ => .trap .typeError
      | err => err
    | .ok _ => .trap .typeError
    | err => err
  | .not a =>
    match evalExpr ext fs depth env a with
    | .ok (.bool b) => .ok (.bool (!b))
    | .ok _ => .trap .typeError
    | err => err
  | .borrowExt id => .ok (.ref (.ext id))
  | .borrowFrame slot => .ok (.ref (.frame depth slot))
  | .deref e =>
    match evalExpr ext fs depth env e with
    | .ok (.ref (.ext id)) =>
      match ext id with
      | some v => .ok v
      | none => .bad (.danglingRef (.ext id))
    | .ok (.ref (.frame d slot)) =>
      match fs d slot with
      | some v => .ok v
      | none => .bad (.danglingRef (.frame d slot))
    | .ok _ => .trap .typeError
    | err => err

/-- Evaluate a list of call arguments left-to-right. -/
inductive ArgsRes where
  | ok (vs : List Val)
  | trap (t : TrapKind)
  | bad (b : BadError)
  deriving DecidableEq, Repr

def evalArgs (ext : ExtStore) (fs : FrameStore) (depth : Nat) (env : Env) : List Expr → ArgsRes
  | [] => .ok []
  | e :: es =>
    match evalExpr ext fs depth env e with
    | .ok v =>
      match evalArgs ext fs depth env es with
      | .ok vs => .ok (v :: vs)
      | .trap t => .trap t
      | .bad b => .bad b
    | .trap t => .trap t
    | .bad b => .bad b

/-- Observable execution outcome: normal return, checked trap, memory-safety error, or divergence. -/
inductive Outcome where
  | ok (v : Val) (drops : List DropEvent) (maxStack : Nat)
  | trap (t : TrapKind) (drops : List DropEvent) (maxStack : Nat)
  | bad (b : BadError) (drops : List DropEvent)
  | diverge (drops : List DropEvent)
  deriving DecidableEq, Repr

/-- Erase peak stack depth when comparing semantic equivalence (return value, traps,
    divergence, and exact destructor drop ordering). -/
inductive ObsOutcome where
  | ok (v : Val) (drops : List DropEvent)
  | trap (t : TrapKind) (drops : List DropEvent)
  | bad (b : BadError) (drops : List DropEvent)
  | diverge (drops : List DropEvent)
  deriving DecidableEq, Repr

def Outcome.observe : Outcome → ObsOutcome
  | .ok v ds _ => .ok v ds
  | .trap t ds _ => .trap t ds
  | .bad b ds => .bad b ds
  | .diverge ds => .diverge ds

def Outcome.maxStack : Outcome → Nat
  | .ok _ _ s => s
  | .trap _ _ s => s
  | .bad _ _ => 0
  | .diverge _ => 0

def Outcome.prependDrops (ds : List DropEvent) : Outcome → Outcome
  | .ok v ds' s => .ok v (ds ++ ds') s
  | .trap t ds' s => .trap t (ds ++ ds') s
  | .bad b ds' => .bad b (ds ++ ds')
  | .diverge ds' => .diverge (ds ++ ds')

def Outcome.raiseStack (s0 : Nat) : Outcome → Outcome
  | .ok v ds s => .ok v ds (Nat.max s0 s)
  | .trap t ds s => .trap t ds (Nat.max s0 s)
  | .bad b ds => .bad b ds
  | .diverge ds => .diverge ds

/-- Record a destructor drop event if `env x` holds an owned value. -/
def dropEvents (env : Env) (x : VarId) : List DropEvent :=
  match env x with
  | some (.own tag) => [tag]
  | _ => []

/-- Single-iteration step outcome of a body inside a frame (for pure/tail-call statements). -/
inductive StepRes where
  | ret (v : Val) (drops : List DropEvent)
  | jump (callee : FuncId) (args : List Val) (drops : List DropEvent)
  | trap (t : TrapKind) (drops : List DropEvent)
  | bad (b : BadError) (drops : List DropEvent)
  deriving DecidableEq, Repr

/-- Execute one straight-line iteration of a tail-position statement until it either
    returns a value, jumps to a tail call, traps, or hits a bad memory access. -/
def stepBody (ext : ExtStore) (fs : FrameStore) (depth : Nat) (env : Env) : Stmt → StepRes
  | .ret e =>
    match evalExpr ext fs depth env e with
    | .ok v => .ret v []
    | .trap t => .trap t []
    | .bad b => .bad b []
  | .tailCall callee args =>
    match evalArgs ext fs depth env args with
    | .ok vs => .jump callee vs []
    | .trap t => .trap t []
    | .bad b => .bad b []
  | .letBind x e rest =>
    match evalExpr ext fs depth env e with
    | .ok v => stepBody ext (fs.write depth x v) depth (env.set x v) rest
    | .trap t => .trap t []
    | .bad b => .bad b []
  | .drop x rest =>
    let ds := dropEvents env x
    match stepBody ext fs depth env rest with
    | .ret v ds' => .ret v (ds ++ ds')
    | .jump c vs ds' => .jump c vs (ds ++ ds')
    | .trap t ds' => .trap t (ds ++ ds')
    | .bad b ds' => .bad b (ds ++ ds')
  | .ite cond yes no =>
    match evalExpr ext fs depth env cond with
    | .ok (.bool true) => stepBody ext fs depth env yes
    | .ok (.bool false) => stepBody ext fs depth env no
    | .ok _ => .trap .typeError []
    | .trap t => .trap t []
    | .bad b => .bad b []
  | .nonTailAdd _ _ _ => .trap .typeError []
  | .dropAfterCall _ _ _ => .trap .typeError []

/-- Structural one-frame statement executor parameterized by a recursive call handler `call`. -/
def execFrame (p : Program) (ext : ExtStore)
    (call : FrameStore → Nat → Func → List Val → Outcome)
    (depth : Nat) (fs : FrameStore) (env : Env) : Stmt → Outcome
  | .ret e =>
    match evalExpr ext fs depth env e with
    | .ok v => .ok v [] depth
    | .trap t => .trap t [] depth
    | .bad b => .bad b []
  | .tailCall callee args =>
    match evalArgs ext fs depth env args with
    | .ok vs =>
      match p.get? callee with
      | some f => (call fs (depth + 1) f vs).raiseStack (depth + 1)
      | none => .trap .badArity [] depth
    | .trap t => .trap t [] depth
    | .bad b => .bad b []
  | .letBind x e rest =>
    match evalExpr ext fs depth env e with
    | .ok v => execFrame p ext call depth (fs.write depth x v) (env.set x v) rest
    | .trap t => .trap t [] depth
    | .bad b => .bad b []
  | .drop x rest =>
    let ds := dropEvents env x
    (execFrame p ext call depth fs env rest).prependDrops ds
  | .ite cond yes no =>
    match evalExpr ext fs depth env cond with
    | .ok (.bool true) => execFrame p ext call depth fs env yes
    | .ok (.bool false) => execFrame p ext call depth fs env no
    | .ok _ => .trap .typeError [] depth
    | .trap t => .trap t [] depth
    | .bad b => .bad b []
  | .nonTailAdd e callee args =>
    match evalExpr ext fs depth env e with
    | .ok (.u64 x) =>
      match evalArgs ext fs depth env args with
      | .ok vs =>
        match p.get? callee with
        | some f =>
          match (call fs (depth + 1) f vs).raiseStack (depth + 1) with
          | .ok (.u64 y) ds s =>
            if x + y ≤ U64_MAX then .ok (.u64 (x + y)) ds s else .trap .overflow ds s
          | .ok _ ds s => .trap .typeError ds s
          | other => other
        | none => .trap .badArity [] depth
      | .trap t => .trap t [] depth
      | .bad b => .bad b []
    | .ok _ => .trap .typeError [] depth
    | .trap t => .trap t [] depth
    | .bad b => .bad b []
  | .dropAfterCall x callee args =>
    let dsAfter := dropEvents env x
    match evalArgs ext fs depth env args with
    | .ok vs =>
      match p.get? callee with
      | some f =>
        match (call fs (depth + 1) f vs).raiseStack (depth + 1) with
        | .ok v ds s => .ok v (ds ++ dsAfter) s
        | other => other
      | none => .trap .badArity [] depth
    | .trap t => .trap t [] depth
    | .bad b => .bad b []

/-- Reference call-stack operational semantics (`evalRecCall`): structurally recursive on `fuel`,
    pushing a fresh stack frame at `depth + 1` on every recursive call. -/
def evalRecCall (p : Program) (ext : ExtStore) :
    Nat → FrameStore → Nat → Func → List Val → Outcome
  | 0, _, _, _, _ => .diverge []
  | fuel + 1, fs, depth, f, args =>
    match Env.bindParams f.params args with
    | some env =>
      execFrame p ext (evalRecCall p ext fuel) depth (fs.writeEnv depth f.params args) env f.body
    | none => .trap .badArity [] depth

/-- Entry point for call-stack execution of function `fid` at depth 1. -/
def evalRec (p : Program) (ext : ExtStore) (fuel : Nat) (fid : FuncId) (args : List Val) : Outcome :=
  match p.get? fid with
  | some f => evalRecCall p ext fuel FrameStore.empty 1 f args
  | none => .trap .badArity [] 1

/-- Lowered Phase 1 self-TCO loop semantics: executes in a SINGLE frame (`depth = 1`),
    re-binding parameters in parallel on every self-tail-call back-edge. -/
def evalSelfLoop (f : Func) (selfId : FuncId) (ext : ExtStore) :
    Nat → FrameStore → List Val → Outcome
  | 0, _, _ => .diverge []
  | fuel + 1, fs, args =>
    match Env.bindParams f.params args with
    | none => .trap .badArity [] 1
    | some env =>
      let fs' := fs.writeEnv 1 f.params args
      match stepBody ext fs' 1 env f.body with
      | .ret v ds => .ok v ds 1
      | .trap t ds => .trap t ds 1
      | .bad b ds => .bad b ds
      | .jump callee vs ds =>
        if callee == selfId then
          (evalSelfLoop f selfId ext fuel fs' vs).prependDrops ds
        else
          .trap .badArity ds 1

/-- Entry point for lowered Phase 1 self-TCO execution. -/
def runSelfLoop (f : Func) (selfId : FuncId) (ext : ExtStore) (fuel : Nat) (args : List Val) : Outcome :=
  evalSelfLoop f selfId ext fuel FrameStore.empty args

/-- Lowered Phase 2 mutual-SCC dispatch loop semantics: executes arbitrary mutual tail
    calls within `scc` inside ONE shared dispatch frame (total stack = 2: stub + dispatch). -/
def evalMutualDispatch (p : Program) (scc : List FuncId) (ext : ExtStore) :
    Nat → FrameStore → FuncId → List Val → Outcome
  | 0, _, _, _ => .diverge []
  | fuel + 1, fs, stateId, args =>
    if !(stateId ∈ scc) then
      .trap .badArity [] 2
    else
      match p.get? stateId with
      | none => .trap .badArity [] 2
      | some f =>
        match Env.bindParams f.params args with
        | none => .trap .badArity [] 2
        | some env =>
          let fs' := fs.writeEnv 2 f.params args
          match stepBody ext fs' 2 env f.body with
          | .ret v ds => .ok v ds 2
          | .trap t ds => .trap t ds 2
          | .bad b ds => .bad b ds
          | .jump callee vs ds =>
            if callee ∈ scc then
              (evalMutualDispatch p scc ext fuel fs' callee vs).prependDrops ds
            else
              .trap .badArity ds 2

/-- Entry point for lowered Phase 2 mutual-SCC stub + dispatch execution. -/
def runMutualLoop (p : Program) (scc : List FuncId) (ext : ExtStore) (fuel : Nat)
    (entryId : FuncId) (args : List Val) : Outcome :=
  evalMutualDispatch p scc ext fuel FrameStore.empty entryId args

end Tailrec
