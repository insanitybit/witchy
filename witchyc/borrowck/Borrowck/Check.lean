import Borrowck.Types

/-!
The reference loan checker (OWNERSHIP-DESIGN §4 over LIFETIMES-DESIGN §4).

* A loan is a borrow site of this function or a symbolic loan for one of its lifetime
  parameters. A holder (a local) carries one loan set per lifetime slot of its type.
* A backward pass computes which locals are used later (`liveBefore`); the forward pass
  checks every access against the loans held by locals that are live after it.
* Assigning a whole local replaces its sets (strong update). Writing a field of a local
  adds to them. Writing through `&mut` must not widen what the place borrows.
* A loop is walked from its entry state joined with its end state until nothing changes,
  at most eight times.
* A call instantiates each lifetime parameter: the union of the argument sets in covariant
  positions, the place's own set in invariant ones.
* Token types are linear: never copied, never overwritten while held, consumed before
  the function returns.

Every check is a boolean over lists, so that the soundness proof can read it back.
-/
namespace Borrowck

inductive Loan where
  | site (n : Nat)
  | sym (i : Nat)
  deriving DecidableEq, Repr, Inhabited

abbrev LSet := List Loan

def LSet.union (a b : LSet) : LSet := a ++ b.filter fun x => !a.contains x
def LSet.sub (a b : LSet) : Bool := a.all fun x => b.contains x
def LSet.eqv (a b : LSet) : Bool := a.sub b && b.sub a

inductive Init where
  | yes
  | no
  | maybe
  deriving DecidableEq, Repr, Inhabited

def Init.join : Init → Init → Init
  | .yes, .yes => .yes
  | .no, .no => .no
  | _, _ => .maybe

structure Holder where
  init : Init
  slots : List LSet
  deriving Repr, Inhabited

abbrev AState := List Holder

def Holder.set (h : Holder) : Lt → LSet
  | .v i => h.slots.getD i []
  | .static => []

structure SiteInfo where
  place : Place
  kind : RK
  deriving Repr, Inhabited

structure Env where
  adts : List AdtDecl
  fns : List FnDecl
  fn : FnDecl
  sites : List (Nat × SiteInfo)

def Env.locals (env : Env) : List Local := env.fn.locals
def Env.local (env : Env) (x : Nat) : Local := env.fn.locals.getD x default
def Env.name (env : Env) (x : Nat) : String := (env.local x).name
def Env.site (env : Env) (n : Nat) : Option SiteInfo := (env.sites.find? (·.1 == n)).map (·.2)

/-! Lists of locals used as sets. -/

def lunion (a b : List Nat) : List Nat := a ++ b.filter fun x => !a.contains x
def lsub (a b : List Nat) : Bool := a.all fun x => b.contains x
def lerase (a : List Nat) (x : Nat) : List Nat := a.filter (· != x)
def lminus (a b : List Nat) : List Nat := a.filter fun x => !b.contains x

/-! Messages. -/

def showPlace (env : Env) (p : Place) : String :=
  let base := env.name p.root
  let fname (t : Ty) (i : Nat) : String :=
    match t with
    | .adt a _ =>
      match env.adts[a]? with
      | some { variants := [v], .. } => v.fieldNames.getD i (toString i)
      | _ => toString i
    | _ => toString i
  let rootTy := (env.local p.root).ty
  let s1 := match p.pf with
    | none => base
    | some i => base ++ "." ++ fname rootTy i
  if p.deref then
    let inner := "*" ++ s1
    match p.qf with
    | none => inner
    | some j =>
      let pt : Ty := match placeInfo env.adts env.locals { p with qf := none } with
        | some pi => pi.ty
        | none => .leaf (.base .int)
      "(" ++ inner ++ ")." ++ fname pt j
  else s1

def showLt (i : Nat) : String := "'" ++ toString i

def siteLine (env : Env) (n : Nat) : String :=
  match env.fn.siteLines[n]? with
  | some l => s!" (line {l})"
  | none => ""

/-! Liveness: the backward pass. -/

def Operand.uses : Operand → List Nat
  | .copy p => [p.root]
  | .move x => [x]
  | .const _ => []

def opsUses : List Operand → List Nat
  | [] => []
  | o :: os => lunion o.uses (opsUses os)

def Rv.uses : Rv → List Nat
  | .use o => o.uses
  | .borrow _ _ p => [p.root]
  | .con _ os => opsUses os
  | .call _ os => opsUses os

mutual
/-- Locals used later, before `s`, given those live after it, at a `break` and at a
`continue`. A loop's head is the least solution, found by iteration (`n` bounds it). -/
def liveBefore (n : Nat) : Stmt → List Nat → List Nat → List Nat → List Nat
  | .skip, after, _, _ => after
  | .seq a b, after, brk, cnt => liveBefore n a (liveBefore n b after brk cnt) brk cnt
  | .assign x rv, after, _, _ => lunion (lerase after x) rv.uses
  | .write p o, after, _, _ => lunion (lunion after [p.root]) o.uses
  | .ite c a b, after, brk, cnt =>
    lunion c.uses (lunion (liveBefore n a after brk cnt) (liveBefore n b after brk cnt))
  | .mtch x arms, after, brk, cnt => lunion [x] (liveArms n arms after brk cnt)
  | .loop body, after, _, _ => loopLive n body after (n + 2) []
  | .brk, _, brk, _ => brk
  | .cont, _, _, cnt => cnt
  | .ret o, _, _, _ => o.uses
  | .kill x, after, _, _ => lerase after x
termination_by s => (sizeOf s, 1, 0)
def liveArms (n : Nat) : Arms → List Nat → List Nat → List Nat → List Nat
  | .nil, _, _, _ => []
  | .cons bs s rest, after, brk, cnt =>
    lunion (lminus (liveBefore n s after brk cnt) bs) (liveArms n rest after brk cnt)
termination_by a => (sizeOf a, 1, 0)
/-- Iterate the loop head's live set from below. -/
def loopLive (n : Nat) (body : Stmt) (after : List Nat) : Nat → List Nat → List Nat
  | 0, h => h
  | k + 1, h => loopLive n body after k (lunion h (liveBefore n body h after h))
termination_by k => (sizeOf body, 2, k)
end

/-! Abstract states. -/

def getH (st : AState) (x : Nat) : Holder := st.getD x default
def setH (st : AState) (x : Nat) (h : Holder) : AState := st.set x h

/-- At a join, a live holder's invariant slot must carry one set on both paths: its
referent's own holder carries exactly that set, and a union here could let a write through
it borrow what one of the referents never did. -/
def joinHolderOK (inv : Nat → Bool) (live : Bool) (a b : Holder) : Bool :=
  !live || a.init == .no || b.init == .no ||
    (List.range (max a.slots.length b.slots.length)).all fun j =>
      !inv j || (a.slots.getD j []).eqv (b.slots.getD j [])

def joinHolder (a b : Holder) : Holder :=
  { init := a.init.join b.init,
    slots := (List.range (max a.slots.length b.slots.length)).map fun j =>
      (a.slots.getD j []).union (b.slots.getD j []) }

def joinStates (env : Env) (live : List Nat) (a b : AState) : Except String AState :=
  let ok := (enumL a).all fun (x, ha) =>
    joinHolderOK ((env.local x).ty.slotInv env.adts) (live.contains x) ha (b.getD x ha)
  if ok then pure ((enumL a).map fun (x, ha) => joinHolder ha (b.getD x ha))
  else
    let who := (enumL a).find? fun (x, ha) =>
      !joinHolderOK ((env.local x).ty.slotInv env.adts) (live.contains x) ha (b.getD x ha)
    let name := match who with
      | some (x, _) => env.name x
      | none => "?"
    throw s!"lifetime may not live long enough: `{name}` points through `&mut` at places \
      that borrow different loans on the paths that meet here; a value written through it \
      could outlive what one of them borrows. Give each path its own binding."

def joinOpt (env : Env) (live : List Nat) :
    Option AState → Option AState → Except String (Option AState)
  | none, b => pure b
  | a, none => pure a
  | some a, some b => some <$> joinStates env live a b

def holderEqv (a b : Holder) : Bool :=
  a.init == b.init && a.slots.length == b.slots.length &&
    (a.slots.zip b.slots).all fun (x, y) => x.eqv y

def stateEqv (a b : AState) : Bool :=
  a.length == b.length && (a.zip b).all fun (x, y) => holderEqv x y

structure Out where
  fall : Option AState := none
  brk : Option AState := none
  cont : Option AState := none

/-! Accesses. -/

inductive Acc where
  | read
  | write
  | move
  /-- Overwriting a local or a field of it: does not reach through references it held. -/
  | shallow
  deriving DecidableEq, Repr

def ovl (a b : Option Nat) : Bool := a.isNone || b.isNone || a == b

/-- Does access `ak` to `p` conflict with a loan of kind `kq` on `q`? -/
def conflicts (p : Place) (ak : Acc) (q : Place) (kq : RK) : Bool :=
  if p.root != q.root then false else
  match p.deref, q.deref with
  | false, false => ovl p.pf q.pf && (ak != .read || kq == .mut)
  | false, true =>
    ovl p.pf q.pf &&
      (match ak with
       | .shallow => false
       | .read => kq == .mut
       | _ => true)
  | true, false => ovl q.pf p.pf && (kq == .mut || ak != .read)
  | true, true => p.pf == q.pf && ovl p.qf q.qf && (ak != .read || kq == .mut)

def accVerb (env : Env) (p : Place) : Acc → RK → String
  | .read, _ => s!"cannot use `{showPlace env p}` because it was mutably borrowed"
  | .write, .shr => s!"cannot borrow `{showPlace env p}` as mutable because it is also borrowed as immutable"
  | .write, .mut => s!"cannot borrow `{showPlace env p}` as mutable, or write it, because it is also borrowed as mutable"
  | .move, _ => s!"cannot move out of `{showPlace env p}` because it is borrowed"
  | .shallow, _ => s!"cannot assign to `{showPlace env p}` because it is borrowed"

def loanOK (env : Env) (p : Place) (ak : Acc) : Loan → Bool
  | .site n => match env.site n with
    | some si => !conflicts p ak si.place si.kind
    | none => true
  | .sym _ => true

def holderOK (env : Env) (st : AState) (p : Place) (ak : Acc) (h : Nat) : Bool :=
  (getH st h).slots.all fun s => s.all (loanOK env p ak)

/-- Reading the reference a deref place goes through conflicts with no loan on a place of a
local (not behind a reference) that the reference's own holder holds. The access check covers
the holders live afterwards; this covers the holder itself. -/
def holderReadOK (env : Env) (st : AState) (p : Place) : Bool :=
  (getH st p.root).slots.all fun s => s.all fun
    | .site n => match env.site n with
      | some si => si.place.deref || !conflicts { root := p.root, pf := p.pf } .read si.place si.kind
      | none => true
    | .sym _ => true

def accessOK (env : Env) (st : AState) (live : List Nat) (p : Place) (ak : Acc) : Bool :=
  live.all (holderOK env st p ak)

/-- Refuse if a local live after this point holds a loan the access conflicts with. -/
def checkAccess (env : Env) (st : AState) (live : List Nat) (p : Place) (ak : Acc) :
    Except String Unit :=
  if accessOK env st live p ak then pure () else
  let culprit := live.findSome? fun h =>
    ((getH st h).slots.flatten.find? fun l => !loanOK env p ak l).map (h, ·)
  match culprit with
  | some (h, .site n) =>
    let q := match env.site n with
      | some si => (showPlace env si.place, si.kind)
      | none => ("?", .shr)
    throw s!"{accVerb env p ak q.2}: `{q.1}` is borrowed{siteLine env n} and the loan is held \
      by `{env.name h}`, which is used later"
  | _ => throw (accVerb env p ak .mut)

/-- Drop loans taken through the reference a local (or one of its fields) held, when the
local is overwritten: the place they name no longer reaches that memory. -/
def deadThrough (env : Env) (x : Nat) (pf : Option Nat) : Loan → Bool
  | .site n => match env.site n with
    | some si => si.place.root == x && si.place.deref && (pf.isNone || si.place.pf == pf)
    | none => false
  | .sym _ => false

def killThrough (env : Env) (st : AState) (x : Nat) (pf : Option Nat) : AState :=
  st.map fun h => { h with slots := h.slots.map fun s => s.filter fun l => !deadThrough env x pf l }

/-! Values. -/

/-- An abstract value: a type and the loan set of each lifetime variable it mentions. -/
structure AV where
  ty : Ty
  env : List LSet

def AV.set (av : AV) : Lt → LSet
  | .v i => av.env.getD i []
  | .static => []

def requireInit (env : Env) (st : AState) (x : Nat) : Except String Unit :=
  match (getH st x).init with
  | .yes => pure ()
  | .no => throw s!"use of moved or uninitialized value `{env.name x}`"
  | .maybe => throw s!"use of possibly moved or uninitialized value `{env.name x}`"

def pinfo (env : Env) (p : Place) : Except String PlaceInfo :=
  match placeInfo env.adts env.locals p with
  | some pi => pure pi
  | none => throw s!"ill-typed place `{showPlace env p}`"

/-- Evaluate an operand: check the access, move the local if it is moved. -/
def evalOperand (env : Env) (st : AState) (live : List Nat) : Operand →
    Except String (AV × AState)
  | .const _ => pure ({ ty := tInt, env := [] }, st)
  | .copy p => do
    requireInit env st p.root
    let pi ← pinfo env p
    if !(pi.ty.isCopy env.adts) then
      throw s!"cannot copy `{showPlace env p}`: its type is not `Copy`; move the whole local instead"
    checkAccess env st live p .read
    pure ({ ty := pi.ty, env := (getH st p.root).slots }, st)
  | .move x => do
    requireInit env st x
    let loc := env.local x
    checkAccess env st live { root := x } .move
    pure ({ ty := loc.ty, env := (getH st x).slots }, setH st x { getH st x with init := .no })

def evalOperands (env : Env) (live : List Nat) : AState → List Operand →
    Except String (List AV × AState)
  | st, [] => pure ([], st)
  | st, o :: os => do
    let (av, st1) ← evalOperand env st live o
    let (avs, st2) ← evalOperands env live st1 os
    pure (av :: avs, st2)

/-- One position of a value flowing to one lifetime of the destination. -/
structure Contrib where
  dl : Lt
  set : LSet

def contribs (dty : Ty) (av : AV) : Option (List Contrib) :=
  (transfer dty av.ty).map fun pairs => pairs.map fun (dl, sl) => { dl, set := av.set sl }

def slotsOf (nslots : Nat) (cs : List Contrib) : List LSet :=
  (List.range nslots).map fun j =>
    cs.foldl (fun acc c => if c.dl == .v j then acc.union c.set else acc) []

/-- The contributions are consistent: nothing borrowed flows to `'static`, and an invariant
slot receives one set. -/
def contribsOK (inv : Nat → Bool) (cs : List Contrib) : Bool :=
  cs.all fun c =>
    match c.dl with
    | .static => c.set.isEmpty
    | .v j => !inv j || cs.all fun c' => c'.dl != .v j || c'.set.eqv c.set

/-- The sets of a destination of type `dst` receiving each value of `parts` at a
sub-position of type `dty`. -/
def buildSlots (env : Env) (what : String) (dst : Ty) (nslots : Nat) (parts : List (Ty × AV)) :
    Except String (List LSet) :=
  match parts.mapM fun (dty, av) => contribs dty av with
  | none => throw s!"type mismatch for `{what}`"
  | some css =>
    let cs := css.flatten
    if contribsOK (dst.slotInv env.adts) cs then pure (slotsOf nslots cs)
    else if cs.any fun c => c.dl == .static && !c.set.isEmpty then
      throw s!"`{what}` does not live long enough: a `'static` position receives a value that borrows"
    else
      throw s!"lifetime may not live long enough: `{what}` would hold, at one invariant \
        position, values that borrow different loans"

/-- Assign a whole local (strong update). The overwrite is an access to the local itself:
no local live afterwards (`live`) may hold a loan on it. -/
def assignLocal (env : Env) (st : AState) (live : List Nat) (x : Nat) (slots : List LSet) :
    Except String AState := do
  let loc := env.local x
  if loc.ty.hasTok env.adts && (getH st x).init != .no then
    throw s!"assigning to `{loc.name}` would discard the permission token it holds; consume it first"
  checkAccess env st (lerase live x) { root := x } .shallow
  if !(slots.all fun s => s.all (loanOK env { root := x } .shallow)) then
    throw s!"cannot assign to `{loc.name}` because the value assigned to it borrows it"
  pure (killThrough env (setH st x { init := .yes, slots }) x none)

/-- The lifetimes that may stand where `'b` is allowed: `'b` and every `'a` with `'a: 'b`. -/
def upClosure (sig : Sig) (b : Nat) : List Nat :=
  let step (acc : List Nat) : List Nat :=
    sig.outlives.foldl (fun acc (a, c) => if acc.contains c && !acc.contains a then acc ++ [a] else acc) acc
  (List.range (sig.nlts + 1)).foldl (fun acc _ => step acc) [b]

/-- Contributions of the arguments to the callee's lifetimes, with each one's variance. -/
def argContribs (adts : List AdtDecl) (sig : Sig) (avs : List AV) : Option (List (Lt × LSet × Bool)) :=
  ((sig.params.zip avs).mapM fun ((pty : Ty), (av : AV)) =>
    (transfer pty av.ty).map fun (pairs : List (Lt × Lt)) =>
      (pairs.zip (pty.occ adts)).map fun (x : (Lt × Lt) × (Lt × Bool)) => (x.1.1, av.set x.1.2, x.2.2))
  |>.map List.flatten

def unionAll (ss : List LSet) : LSet := ss.foldl LSet.union []

def ownSet (cs : List (Lt × LSet × Bool)) (i : Nat) : LSet :=
  unionAll (cs.filterMap fun (fl, s, inv) => if fl == .v i && !inv then some s else none)

def invSets (cs : List (Lt × LSet × Bool)) (i : Nat) : List LSet :=
  cs.filterMap fun (fl, s, inv) => if fl == .v i && inv then some s else none

def baseSet (cs : List (Lt × LSet × Bool)) (i : Nat) : LSet :=
  match invSets cs i with
  | s :: _ => s
  | [] => ownSet cs i

/-- Instantiate a callee's lifetime parameters from its arguments (LIFETIMES-DESIGN 4.2, 4.4).
A covariant lifetime gets the union of its arguments' sets and of every lifetime that
outlives it; an invariant one gets the set of the place passed `&mut`, which must already
contain all of those. -/
def instOf (sig : Sig) (cs : List (Lt × LSet × Bool)) : List LSet :=
  (List.range sig.nlts).map fun i =>
    match invSets cs i with
    | s :: _ => s
    | [] => unionAll ((upClosure sig i).map (baseSet cs))

def instOK (sig : Sig) (cs : List (Lt × LSet × Bool)) : Bool :=
  (cs.all fun (fl, s, _) => fl != .static || s.isEmpty) &&
  (List.range sig.nlts).all fun i =>
    match invSets cs i with
    | s :: rest => rest.all (·.eqv s) && (ownSet cs i).sub s &&
        (upClosure sig i).all fun j => (baseSet cs j).sub s
    | [] => true

def instantiate (env : Env) (fname : String) (sig : Sig) (avs : List AV) :
    Except String (List LSet) :=
  if avs.length != sig.params.length then throw s!"`{fname}` takes {sig.params.length} arguments" else
  match argContribs env.adts sig avs with
  | none => throw s!"argument type mismatch in call to `{fname}`"
  | some cs =>
    if instOK sig cs then pure (instOf sig cs)
    else if cs.any fun (fl, s, _) => fl == .static && !s.isEmpty then
      throw s!"argument requires that a borrowed value is borrowed for `'static` (call to `{fname}`)"
    else
      throw s!"lifetime may not live long enough: an argument of `{fname}` borrows a loan that \
        the place passed as `&mut` does not already borrow; a value written through `&mut` \
        must borrow only what is already there"

def isHolderSite (env : Env) : Loan → Bool
  | .site n => match env.site n with
    | some si => si.place.deref
    | none => false
  | .sym _ => false

def noTokens (env : Env) (st : AState) : Bool :=
  (enumL env.locals).all fun (x, loc) => !(loc.ty.hasTok env.adts) || (getH st x).init == .no

/-- Every local still holding a token at a return has lost it. -/
def checkNoTokens (env : Env) (st : AState) : Except String Unit :=
  if noTokens env st then pure () else
  match (enumL env.locals).find? fun (x, loc) => loc.ty.hasTok env.adts && (getH st x).init != .no with
  | some (_, loc) => throw s!"`{loc.name}` holds a permission token that is never consumed"
  | none => throw "a permission token is never consumed"

/-- A returned position may carry no loan of this function except one taken through a
reference a local held (that local dies here, and what the reference borrowed is already in
the set), and only the lifetimes the result's lifetime allows. -/
def retLoanOK (env : Env) (sig : Sig) (rl : Lt) : Loan → Bool
  | .site n => isHolderSite env (.site n)
  | .sym i => match rl with
    | .v a => (upClosure sig a).contains i
    | .static => false

/-- `'a` and `'j` outlive each other, so they are the same lifetime. -/
def sameLt (sig : Sig) (a j : Nat) : Bool :=
  decide (j < sig.nlts) && (upClosure sig a).contains j && (upClosure sig j).contains a

/-- A loan of the caller's for a lifetime equal to `'a`. -/
def sameSym (sig : Sig) (a : Nat) : Loan → Bool
  | .sym j => sameLt sig a j
  | .site _ => false

/-- At a result position that is invariant (behind `&mut`) with lifetime `'a`, the returned
set holds `'a`, or a lifetime equal to it (`'a: 'b` and `'b: 'a`), and nothing else of the
caller's: a lifetime that merely outlives `'a` would let the caller write through the result a
value borrowing only `'a` into a place that records the longer lifetime. Rust refuses this too
(`&mut T` is invariant in `T`). -/
def retInvOK (env : Env) (rty : Ty) (av : AV) (pairs : List (Lt × Lt)) : Bool :=
  (pairs.zip (rty.occ env.adts)).all fun ((rl, sl), (_, inv)) =>
    match rl, inv with
    | .v a, true => (av.set sl).any (sameSym env.fn.sig a) &&
        (av.set sl).all fun l => sameSym env.fn.sig a l || isHolderSite env l
    | _, _ => true

/-- Check a return. The returned operand's own locals count as live while it is moved:
a value that also carries a loan taken through a reference it holds itself would otherwise
leave with that loan dropped. -/
def checkReturn (env : Env) (st : AState) (o : Operand) : Except String Unit := do
  let (av, st1) ← evalOperand env st o.uses o
  let sig := env.fn.sig
  let some pairs := transfer sig.result av.ty
    | throw "returned value does not have the result type"
  if pairs.all fun (rl, sl) => (av.set sl).all (retLoanOK env sig rl) then
    if retInvOK env sig.result av pairs then checkNoTokens env st1
    else throw "lifetime may not live long enough: a position behind `&mut` in the result must \
      borrow exactly its own lifetime: the caller may write through it a value that borrows \
      only that lifetime"
  else
    match pairs.findSome? (fun (rl, sl) => ((av.set sl).find? fun l => !retLoanOK env sig rl l).map (rl, ·) : Lt × Lt → Option (Lt × Loan)) with
    | some (_, .site n) =>
      let what := match env.site n with
        | some si => showPlace env si.place
        | none => "a local"
      throw s!"cannot return value referencing local data: it borrows `{what}`{siteLine env n}, \
        which this function owns"
    | some (.v a, .sym i) =>
      throw s!"lifetime may not live long enough: this returns a value borrowed for \
        {showLt i} where the signature promises {showLt a}. Write `{showLt i}: {showLt a}`, \
        or give the argument the lifetime {showLt a}"
    | some (_, .sym i) =>
      throw s!"lifetime may not live long enough: this returns a value borrowed for \
        {showLt i} where the signature promises `'static`"
    | none => throw "lifetime may not live long enough"

/-! The forward pass. -/

def calleeSig (env : Env) : Callee → Except String (String × Sig)
  | .builtin b => pure (b.name, builtinSig b)
  | .fn i => match env.fns[i]? with
    | some f => pure (f.name, f.sig)
    | none => throw "call to an unknown function"

def borrowAV (st : AState) (nv : Nat) (n : Nat) (k : RK) (pt : Pointee) (inh : LSet) (root : Nat) : AV :=
  { ty := .leaf (.ref k (.v nv) pt),
    env := (List.range nv).map (fun i => (getH st root).slots.getD i []) ++ [LSet.union [.site n] inh] }

/-- Check `x := rv`. `live` is the set of locals live after the statement. -/
def checkAssign (env : Env) (st : AState) (live : List Nat) (x : Nat) (rv : Rv) :
    Except String AState := do
  let loc := env.local x
  let liveC := lunion (lerase live x) rv.uses
  match rv with
  | .use o =>
    let (av, st1) ← evalOperand env st liveC o
    let slots ← buildSlots env loc.name loc.ty loc.nslots [(loc.ty, av)]
    assignLocal env st1 liveC x slots
  | .borrow n k p =>
    requireInit env st p.root
    let pi ← pinfo env p
    let some pt := pi.ty.toPointee
      | throw s!"cannot borrow `{showPlace env p}`: a reference to a reference is not part of the core"
    if pi.derefKind == some .shr && k == .mut then
      throw s!"cannot borrow `{showPlace env p}` as mutable, as it is behind a `&` reference"
    checkAccess env st (lerase live x) p (if k == .mut then .write else .read)
    if p.deref && !holderReadOK env st p then
      throw s!"cannot borrow `{showPlace env p}`: `{env.name p.root}` holds a mutable loan on the \
        place of the reference the borrow goes through"
    if !(pt.lts.all fun l => ((getH st p.root).set l).all (loanOK env p (if k == .mut then .write else .read))) then
      throw s!"cannot borrow `{showPlace env p}`: the value there borrows a loan on that place \
        itself, which the new reference would reach"
    let inh : LSet := if p.deref then (getH st p.root).set pi.derefLt else []
    let av := borrowAV st (env.local p.root).nslots n k pt inh p.root
    let slots ← buildSlots env loc.name loc.ty loc.nslots [(loc.ty, av)]
    assignLocal env st (lerase live x) x slots
  | .con tag os =>
    let .adt a args := loc.ty
      | throw s!"`{loc.name}` is not a record or sum"
    let some d := env.adts[a]?
      | throw "unknown type"
    let some vr := d.variants[tag]?
      | throw "unknown variant"
    if vr.fields.length != os.length then
      throw s!"variant `{vr.name}` has {vr.fields.length} fields"
    let (avs, st1) ← evalOperands env liveC st os
    let parts := (vr.fields.map fun f => Ty.leaf (f.subst args)).zip avs
    let slots ← buildSlots env loc.name loc.ty loc.nslots parts
    assignLocal env st1 liveC x slots
  | .call f os =>
    let (fname, sig) ← calleeSig env f
    let (avs, st1) ← evalOperands env liveC st os
    let inst ← instantiate env fname sig avs
    let slots ← buildSlots env loc.name loc.ty loc.nslots [(loc.ty, { ty := sig.result, env := inst })]
    assignLocal env st1 liveC x slots

def writeSlots (inv : Nat → Bool) (slots : List LSet) (cs : List Contrib) : List LSet :=
  (enumL slots).map fun (j, s) =>
    if inv j then s else cs.foldl (fun acc c => if c.dl == .v j then acc.union c.set else acc) s

def fieldWriteOK (inv : Nat → Bool) (slots : List LSet) (cs : List Contrib) : Bool :=
  cs.all fun c => match c.dl with
    | .static => c.set.isEmpty
    | .v j => !inv j || c.set.eqv (slots.getD j [])

/-- Check `p := o` where `p` is a field of a local or a place behind a reference. -/
def checkWrite (env : Env) (st : AState) (live : List Nat) (p : Place) (o : Operand) :
    Except String AState := do
  requireInit env st p.root
  let pi ← pinfo env p
  if pi.ty.hasTok env.adts then
    throw s!"writing `{showPlace env p}` would discard the permission token it holds"
  let liveC := lunion (lunion live [p.root]) o.uses
  let (av, st1) ← evalOperand env st liveC o
  let some cs := contribs pi.ty av
    | throw s!"type mismatch writing `{showPlace env p}`"
  -- The written value is evaluated first: it must not have moved the place's local.
  requireInit env st1 p.root
  let rootH := getH st1 p.root
  let rootTy := (env.local p.root).ty
  if p.deref then
    if pi.derefKind != some .mut then
      throw s!"cannot assign to `{showPlace env p}`, which is behind a `&` reference"
    checkAccess env st1 liveC p .write
    if !(cs.all fun c => c.set.sub (rootH.set c.dl)) then
      throw s!"lifetime may not live long enough: the value written to `{showPlace env p}` \
        borrows a loan that the place does not already borrow; a value written through \
        `&mut` must borrow only what is already there"
    -- At a position invariant in the written place's type the value must borrow exactly what
    -- the place records: the place's own holder carries that set, and a smaller one would let
    -- a later write through the stored `&mut` borrow what its target never recorded.
    let invW := pi.ty.slotInv env.adts
    if cs.all fun c => match c.dl with
        | .v j => !invW j || (rootH.set c.dl).sub c.set
        | .static => true
    then pure st1
    else throw s!"lifetime may not live long enough: the value written to `{showPlace env p}` \
      borrows, at an invariant position, fewer loans than the place records"
  else
    if p.pf.isNone then throw "internal: whole-local write"
    checkAccess env st1 liveC p .shallow
    let inv := rootTy.slotInv env.adts
    if !(fieldWriteOK inv rootH.slots cs) then
      throw s!"lifetime may not live long enough: `{showPlace env p}` receives a value that \
        borrows for `'static` or, at an invariant position, borrows different loans"
    let st2 := setH st1 p.root { rootH with slots := writeSlots inv rootH.slots cs }
    pure (killThrough env st2 p.root p.pf)

/-- Bind the fields of a matched variant. -/
def bindFields (env : Env) (fields : List Leaf) (args : List Lt) (src : List LSet) (live : List Nat) :
    AState → List (Nat × Nat) → Except String AState
  | st, [] => pure st
  | st, (b, i) :: rest => do
    let some f := fields[i]?
      | throw "too many binders"
    let loc := env.local b
    let slots ← buildSlots env loc.name loc.ty loc.nslots [(loc.ty, { ty := .leaf (f.subst args), env := src })]
    -- The matched value is still in flight: binding over a place it borrows would end the
    -- loans of the fields not yet bound.
    if !(src.all fun s => s.all (loanOK env { root := b } .shallow)) then
      throw s!"cannot assign to `{loc.name}` because it is borrowed by the value being matched"
    let st1 ← assignLocal env st live b slots
    -- Like every holder's sets, the matched value's lose the loans taken through `b`'s old value.
    bindFields env fields args (src.map fun s => s.filter fun l => !deadThrough env b none l) live st1 rest

def killOK (env : Env) (st : AState) (after : List Nat) (x : Nat) : Bool :=
  after.all fun h => (getH st h).slots.all fun s => s.all fun l =>
    match l with
    | .site m => match env.site m with
      | some si => !(si.place.root == x && !si.place.deref)
      | none => true
    | .sym _ => true

mutual
def checkStmt (env : Env) (n : Nat) : Stmt → AState → List Nat → List Nat → List Nat →
    Except String Out
  | .skip, st, _, _, _ => pure { fall := some st }
  | .seq a b, st, after, brk, cnt => do
    let oa ← checkStmt env n a st (liveBefore n b after brk cnt) brk cnt
    match oa.fall with
    | none => pure oa
    | some st1 =>
      let ob ← checkStmt env n b st1 after brk cnt
      pure { fall := ob.fall,
             brk := ← joinOpt env brk oa.brk ob.brk,
             cont := ← joinOpt env cnt oa.cont ob.cont }
  | .assign x rv, st, after, _, _ => do
    pure { fall := some (← checkAssign env st after x rv) }
  | .write p o, st, after, _, _ => do
    pure { fall := some (← checkWrite env st after p o) }
  | .ite c a b, st, after, brk, cnt => do
    let la := liveBefore n a after brk cnt
    let lb := liveBefore n b after brk cnt
    let (av, st1) ← evalOperand env st (lunion c.uses (lunion la lb)) c
    if av.ty.erase != tInt then throw "condition is not a number"
    let oa ← checkStmt env n a st1 after brk cnt
    let ob ← checkStmt env n b st1 after brk cnt
    pure { fall := ← joinOpt env after oa.fall ob.fall,
           brk := ← joinOpt env brk oa.brk ob.brk,
           cont := ← joinOpt env cnt oa.cont ob.cont }
  | .mtch x arms, st, after, brk, cnt => do
    requireInit env st x
    let loc := env.local x
    let .adt a args := loc.ty
      | throw s!"cannot match on `{loc.name}`: not a record or sum"
    let some d := env.adts[a]?
      | throw "unknown type"
    if arms.length != d.variants.length then
      throw s!"match on `{loc.name}` needs one arm per variant"
    let liveA := lunion (liveArms n arms after brk cnt) [x]
    checkAccess env st liveA { root := x } .move
    let src := (getH st x).slots
    let st1 := setH st x { getH st x with init := .no }
    checkArms env n d.variants args src arms 0 st1 after brk cnt
  | .loop body, st, after, _, _ => do
    let h := liveBefore n (.loop body) after [] []
    if !(lsub (liveBefore n body h after h) h) then
      throw "internal: loop liveness did not settle"
    checkLoop env n body h after st 8
  | .brk, st, _, _, _ => pure { brk := some st }
  | .cont, st, _, _, _ => pure { cont := some st }
  | .ret o, st, _, _, _ => do
    checkReturn env st o
    pure {}
  | .kill x, st, after, _, _ => do
    if !(killOK env st after x) then
      throw s!"borrowed value does not live long enough: `{env.name x}` ends here while a \
        reference to it is used later"
    let loc := env.local x
    if loc.ty.hasTok env.adts && (getH st x).init != .no then
      throw s!"`{loc.name}` holds a permission token that is never consumed"
    let st1 := setH st x { init := .no, slots := List.replicate loc.nslots [] }
    pure { fall := some (killThrough env st1 x none) }
termination_by s => (sizeOf s, 1, 0)
def checkArms (env : Env) (n : Nat) (variants : List Variant) (args : List Lt) (src : List LSet) :
    Arms → Nat → AState → List Nat → List Nat → List Nat → Except String Out
  | .nil, _, _, _, _, _ => pure {}
  | .cons bs s rest, tag, st, after, brk, cnt => do
    let some vr := variants[tag]?
      | throw "too many arms"
    if bs.length != vr.fields.length then
      throw s!"arm `{vr.name}` binds {bs.length} of {vr.fields.length} fields"
    let st1 ← bindFields env vr.fields args src (liveBefore n s after brk cnt) st (bs.zip (List.range bs.length))
    let o1 ← checkStmt env n s st1 after brk cnt
    let o2 ← checkArms env n variants args src rest (tag + 1) st after brk cnt
    pure { fall := ← joinOpt env after o1.fall o2.fall,
           brk := ← joinOpt env brk o1.brk o2.brk,
           cont := ← joinOpt env cnt o1.cont o2.cont }
termination_by a => (sizeOf a, 1, 0)
/-- Walk a loop body until the state at its head is stable, at most `passes` times. -/
def checkLoop (env : Env) (n : Nat) (body : Stmt) (h after : List Nat) (st : AState) :
    Nat → Except String Out
  | 0 => throw "loop: loans keep changing after 8 passes"
  | k + 1 => do
    let o ← checkStmt env n body st h after h
    let e ← joinOpt env h o.fall o.cont
    let st' ← match e with
      | none => pure st
      | some e => joinStates env h st e
    if stateEqv st' st then pure { fall := o.brk }
    else if k == 0 then
      let who := (enumL st).find? fun (x, hd) => !holderEqv hd (st'.getD x hd)
      let name := match who with
        | some (x, _) => env.name x
        | none => "?"
      throw s!"loop: the loans held by `{name}` keep changing after 8 passes"
    else checkLoop env n body h after st' k
termination_by k => (sizeOf body, 2, k)
end

/-! Functions and programs. -/

mutual
def collectSites : Stmt → List (Nat × SiteInfo)
  | .seq a b => collectSites a ++ collectSites b
  | .assign _ (.borrow n k p) => [(n, { place := p, kind := k })]
  | .ite _ a b => collectSites a ++ collectSites b
  | .mtch _ arms => collectSitesArms arms
  | .loop b => collectSites b
  | _ => []
def collectSitesArms : Arms → List (Nat × SiteInfo)
  | .nil => []
  | .cons _ s r => collectSites s ++ collectSitesArms r
end

def initialState (f : FnDecl) : AState :=
  (enumL f.locals).map fun (x, loc) =>
    if x < f.sig.params.length then
      { init := .yes, slots := (List.range loc.nslots).map fun i => [.sym i] }
    else
      { init := .no, slots := List.replicate loc.nslots [] }

def mkEnv (p : Program) (f : FnDecl) (body : Stmt) : Env :=
  { adts := p.adts, fns := p.fns, fn := f, sites := collectSites body }

/-! Well-formedness: what a lowering always produces, and the two shapes the Witchy compiler
refuses at the declaration (W0401, W0403), checked before the forward pass. -/

def ltOK (ns : Nat) : Lt → Bool
  | .v i => decide (i < ns)
  | .static => true

/-- Every lifetime a leaf mentions is one of the `ns` variables of its declaration. -/
def leafWF (ns : Nat) (t : Leaf) : Bool := t.lts.all (ltOK ns)

/-- A declared record or sum whose fields mention only its parameters. -/
def adtWF (adts : List AdtDecl) (a : Nat) : Bool :=
  match adts[a]? with
  | some d => d.variants.all fun v => v.fields.all (leafWF d.nparams)
  | none => false

/-- Every lifetime a type mentions is one of the `ns` variables of its declaration, and a record
or sum it names is declared. -/
def tyWF (adts : List AdtDecl) (ns : Nat) : Ty → Bool
  | .leaf t => leafWF ns t
  | .adt a as => as.all (ltOK ns) && adtWF adts a

/-- A type holds a reference. -/
def Ty.hasRef (adts : List AdtDecl) : Ty → Bool
  | .leaf t => t.isRef
  | .adt a _ => (adtFields adts a).any Leaf.isRef

/-- A reference leaf whose pointee holds no reference. -/
def Leaf.flatRef (adts : List AdtDecl) : Leaf → Bool
  | .base _ => true
  | .ref _ _ p => !p.toTy.hasRef adts

/-- Every reference a value of this type holds points at a place holding no reference. -/
def Ty.refsFlat (adts : List AdtDecl) : Ty → Bool
  | .leaf t => t.flatRef adts
  | .adt a _ => (adtFields adts a).all (Leaf.flatRef adts)

/-- A place copied through a reference holds only references to places holding no reference.
The Witchy compiler refuses the record that would break this: a record field never holds a
reference to a value that holds a reference (W0403). -/
def flatOK (adts : List AdtDecl) (locals : List Local) (p : Place) : Bool :=
  !p.deref ||
    match placeInfo adts locals p with
    | some pi => pi.ty.refsFlat adts
    | none => false

/-- A place written through a reference holds no `&mut`: what is written there is copied, or
holds no reference at all. The Witchy compiler refuses more: through a `&mut` to a value that
holds a reference it changes only the fields that hold none (W0401). -/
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
/-- Every local a statement names exists, every copy through a reference is `flatOK` and every
write through a reference is `wrOK`. -/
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

def flatMsg (env : Env) (p : Place) : String :=
  s!"cannot copy `{showPlace env p}` through a reference: it holds a reference to a value that \
    holds a reference, and a record field cannot hold a reference to a view"

def wrMsg (env : Env) (p : Place) : String :=
  s!"cannot write `{showPlace env p}` through a reference: it holds a `&mut`, and through a \
    `&mut` to a value that holds a reference only its fields that hold none are changed"

def opErr (env : Env) (N : Nat) : Operand → Option String
  | .copy p => if p.root < N then
      (if flatOK env.adts env.locals p then none else some (flatMsg env p))
    else some "use of an unknown local"
  | .move x => if x < N then none else some "use of an unknown local"
  | .const _ => none

def opsErr (env : Env) (N : Nat) (os : List Operand) : Option String :=
  os.findSome? (opErr env N)

mutual
/-- The first reason a statement fails `stmtOK`, for the message. -/
def stmtErr (env : Env) (N : Nat) : Stmt → Option String
  | .seq a b => stmtErr env N a <|> stmtErr env N b
  | .assign _ (.use o) => opErr env N o
  | .assign _ (.con _ os) => opsErr env N os
  | .assign _ (.call _ os) => opsErr env N os
  | .write p o => if wrOK env.adts env.locals p then opErr env N o else some (wrMsg env p)
  | .ite c a b => opErr env N c <|> stmtErr env N a <|> stmtErr env N b
  | .mtch _ arms => armsErr env N arms
  | .loop b => stmtErr env N b
  | .ret o => opErr env N o
  | _ => none
def armsErr (env : Env) (N : Nat) : Arms → Option String
  | .nil => none
  | .cons _ s r => stmtErr env N s <|> armsErr env N r
end

/-- The signature's types are well formed, and every lifetime an outlives bound names is one of
its parameters. -/
def sigWF (adts : List AdtDecl) (sig : Sig) : Bool :=
  sig.params.all (tyWF adts sig.nlts) && tyWF adts sig.nlts sig.result &&
  sig.outlives.all fun p => decide (p.1 < sig.nlts) && decide (p.2 < sig.nlts)

/-- The parameters are the first locals, with the signature's types and a slot per
lifetime parameter. -/
def paramsOK (f : FnDecl) : Bool :=
  (List.range f.sig.params.length).all fun i =>
    match f.locals[i]?, f.sig.params[i]? with
    | some loc, some t => loc.ty == t && loc.nslots == f.sig.nlts
    | _, _ => false

/-- A function is well formed. -/
def fnWF (p : Program) (f : FnDecl) : Except String Unit :=
  if !sigWF p.adts f.sig then throw "ill-formed signature: a type names an undeclared record or \
    a lifetime that is not a parameter" else
  match f.body with
  | none => pure ()
  | some body =>
    if !(f.locals.all fun l => tyWF p.adts l.nslots l.ty) then
      throw "ill-formed local: a type names an undeclared record or a lifetime it has no slot for"
    else if !paramsOK f then
      throw "ill-formed function: the parameters are not its first locals"
    else if !decide ((collectSites body).map (·.1)).Nodup then
      throw "ill-formed body: two borrows share a site"
    else if !stmtOK p.adts f.locals f.locals.length body then
      throw ((stmtErr (mkEnv p f body) f.locals.length body).getD "ill-formed body")
    else pure ()

/-- Check one function's body. -/
def checkBody (p : Program) (f : FnDecl) : Except String Unit := do
  match f.body with
  | none => pure ()
  | some body =>
    let env := mkEnv p f body
    let n := f.locals.length
    let o ← checkStmt env n body (initialState f) [] [] []
    match o.fall with
    | none => pure ()
    | some st =>
      if f.sig.result.erase != tInt then
        throw "missing return: the body can end without returning a value"
      checkReturn env st (.const 0)

/-- Check one function. -/
def checkFn (p : Program) (f : FnDecl) : Except String Unit := do
  fnWF p f
  checkBody p f

def adtFieldsAre (adts : List AdtDecl) (a : Nat) (fs : List Leaf) : Bool :=
  match adts[a]? with
  | some d => d.variants.map (·.fields) == [fs]
  | none => false

/-- The records the token operations build are the first three declarations. -/
def builtinAdtsOK (adts : List AdtDecl) : Bool :=
  adtFieldsAre adts adtParts [.base .raw, .base .atok, .base .range] &&
  adtFieldsAre adts adtHalves [.base .range, .base .range] &&
  adtFieldsAre adts adtCellSplit [.base .range, .base .pt, .base .range]

def checkFns (p : Program) : List FnDecl → Except String Unit
  | [] => pure ()
  | f :: fs => do checkFn p f; checkFns p fs

/-- Check a program: the token operations' records, then every function. -/
def checkProgram (p : Program) : Except String Unit :=
  if !builtinAdtsOK p.adts then
    throw "the first three declarations are not the records the token operations build"
  else checkFns p p.fns

end Borrowck
