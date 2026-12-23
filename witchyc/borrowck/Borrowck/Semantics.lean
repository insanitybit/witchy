import Borrowck.Types

/-!
Operational semantics of the core.

Memory is a heap of allocations, each with an identity, a live or freed flag and a list of
cells. A local's storage is a one-cell allocation; a token-mode allocation has one cell per
element. A cell holds a value, or is uninitialized.

A reference is an address and the loan it came from. The loan table records, for every
loan, its kind, the address it was taken on, the loan it was taken through (its parent) and
whether it is still active. An access to an address ends (deactivates) every active loan on
an overlapping address that it conflicts with, except the loans the access goes through:
a write ends all of them, a read ends the unique ones. A loan is valid when it and every
loan it was taken through are still active. Using a reference whose loan is not valid is a
bad state: this is how the semantics detects a write through one reference while another,
under a different unique loan, is still to be used, and two unique loans to one cell that
are both used (Stacked/Tree Borrows read the same way).

Tokens are ghost values recorded in a token table: kind, allocation, cell range, whether
alive. Consuming a token kills it; using a dead token is a bad state.

`exec` is a definitional interpreter with fuel. It answers `bad` when it reaches a bad
state, `stuck` on a type confusion, `contract` when a token operation's `requires` (which
Lean proves in the compiler) does not hold, and `outOfFuel` when the fuel runs out.
-/
namespace Borrowck.Sem

structure Addr where
  aid : Nat
  idx : Nat
  fld : Option Nat := none
  deriving DecidableEq, Repr, Inhabited

def ovlF (a b : Option Nat) : Bool :=
  match a, b with
  | some i, some j => i == j
  | _, _ => true

def Addr.overlap (a b : Addr) : Bool := a.aid == b.aid && a.idx == b.idx && ovlF a.fld b.fld

/-- Leaf values. -/
inductive LV where
  | int (n : Int)
  | raw (aid : Nat)
  | tok (t : Nat)
  | ref (a : Addr) (l : Nat)
  deriving DecidableEq, Repr, Inhabited

inductive Val where
  | lf (v : LV)
  | con (tag : Nat) (fs : List LV)
  | uninit
  deriving DecidableEq, Repr, Inhabited

structure Alloc where
  live : Bool
  cells : List Val
  deriving Repr, Inhabited

structure LoanR where
  kind : RK
  addr : Addr
  parent : Option Nat
  active : Bool
  deriving Repr, Inhabited

inductive TK where
  | pt
  | range
  | atok
  | owner
  | counted   -- a handle of a counted allocation: it names the value's cell
  | node      -- a handle of a counted allocation whose value is a cell for another
  deriving DecidableEq, Repr, Inhabited

structure TokR where
  kind : TK
  aid : Nat
  lo : Nat
  hi : Nat
  alive : Bool
  /-- Ghost: the allocation (a local's storage) holding the token. Used only by the proof. -/
  home : Nat := 0
  deriving Repr, Inhabited

structure Mem where
  allocs : Nat → Option Alloc := fun _ => none
  nextA : Nat := 0
  loans : Nat → Option LoanR := fun _ => none
  nextL : Nat := 0
  toks : Nat → Option TokR := fun _ => none
  nextT : Nat := 0

inductive Bad where
  | freed        -- an access to freed memory
  | uninit       -- a read of uninitialized memory
  | revoked      -- a use of a reference whose loan was ended by a conflicting access
  | sharedWrite  -- a write, or a unique borrow, through a shared reference
  | deadToken    -- a use of a token that was consumed (released, joined, restored, ...)
  | doubleFree   -- releasing an allocation that is already freed
  deriving DecidableEq, Repr, Inhabited

inductive Res (α : Type) where
  | ok (a : α)
  | bad (b : Bad)
  | stuck
  | contract
  | outOfFuel
  deriving Repr, Inhabited

def Res.bind {α β} (r : Res α) (f : α → Res β) : Res β :=
  match r with
  | .ok a => f a
  | .bad b => .bad b
  | .stuck => .stuck
  | .contract => .contract
  | .outOfFuel => .outOfFuel

instance : Monad Res where
  pure := .ok
  bind := Res.bind

def upd {α} (f : Nat → α) (k : Nat) (v : α) : Nat → α := fun k' => if k' = k then v else f k'

def Res.ofBool (b : Bool) (e : Res Unit) : Res Unit := if b then .ok () else e

/-! Loans. -/

/-- The loan and every loan it was taken through. Parents are older than children. -/
def chain (m : Mem) : Nat → Nat → List Nat
  | 0, _ => []
  | fuel + 1, l =>
    match m.loans l with
    | some r => l :: (match r.parent with
      | some p => chain m fuel p
      | none => [])
    | none => [l]

def chainOf (m : Mem) (l : Nat) : List Nat := chain m (l + 1) l

def loanActive (m : Mem) (l : Nat) : Bool :=
  match m.loans l with
  | some r => r.active
  | none => false

def validLoan (m : Mem) (l : Nat) : Bool := (chainOf m l).all (loanActive m)

/-- An access through `via` (none: by the owner) to `a`; `w` for a write. -/
def revoke (m : Mem) (via : Option Nat) (a : Addr) (w : Bool) : Mem :=
  let anc : List Nat := match via with
    | some l => chainOf m l
    | none => []
  { m with loans := fun i =>
      match m.loans i with
      | some r =>
        if r.active && r.addr.overlap a && (w || r.kind == .mut) && !anc.contains i then
          some { r with active := false }
        else some r
      | none => none }

def newLoan (m : Mem) (k : RK) (a : Addr) (parent : Option Nat) : Mem × Nat :=
  ({ m with loans := upd m.loans m.nextL (some { kind := k, addr := a, parent, active := true }),
            nextL := m.nextL + 1 }, m.nextL)

/-! Cells. -/

def getAlloc (m : Mem) (aid : Nat) : Option Alloc := m.allocs aid

def cellAt (m : Mem) (a : Addr) : Option Val := do
  let al ← m.allocs a.aid
  let v ← al.cells[a.idx]?
  match a.fld with
  | none => some v
  | some i => match v with
    | .con _ fs => (fs[i]?).map Val.lf
    | .uninit => some .uninit
    | .lf _ => none

def isLive (m : Mem) (aid : Nat) : Bool :=
  match m.allocs aid with
  | some al => al.live
  | none => false

def setCell (m : Mem) (a : Addr) (v : Val) : Option Mem := do
  let al ← m.allocs a.aid
  let old ← al.cells[a.idx]?
  let nv ← match a.fld, old, v with
    | none, _, _ => some v
    | some i, .con t fs, .lf x => if i < fs.length then some (Val.con t (fs.set i x)) else none
    | _, _, _ => none
  some { m with allocs := upd m.allocs a.aid (some { al with cells := al.cells.set a.idx nv }) }

/-! Tokens. -/

def Val.toks : Val → List Nat
  | .lf (.tok t) => [t]
  | .con _ fs => fs.filterMap fun | .tok t => some t | _ => none
  | _ => []

/-- Ghost bookkeeping: tokens stored in allocation `aid` now live there. -/
def setHomes (m : Mem) (v : Val) (aid : Nat) : Mem :=
  { m with toks := fun t =>
      match m.toks t with
      | some r => if v.toks.contains t then some { r with home := aid } else some r
      | none => none }

def newTok (m : Mem) (k : TK) (aid lo hi : Nat) : Mem × Nat :=
  ({ m with toks := upd m.toks m.nextT (some { kind := k, aid, lo, hi, alive := true }),
            nextT := m.nextT + 1 }, m.nextT)

def killTok (m : Mem) (t : Nat) : Mem :=
  { m with toks := fun i => if i = t then (m.toks i).map fun r => { r with alive := false }
                           else m.toks i }

/-- A live token of the given kind. -/
def getTok (m : Mem) (t : Nat) (k : TK) : Res TokR :=
  match m.toks t with
  | some r => if r.kind != k then .stuck else if r.alive then .ok r else .bad .deadToken
  | none => .stuck

def newAlloc (m : Mem) (cells : List Val) : Mem × Nat :=
  ({ m with allocs := upd m.allocs m.nextA (some { live := true, cells }),
            nextA := m.nextA + 1 }, m.nextA)

def freeAlloc (m : Mem) (aid : Nat) : Mem :=
  { m with allocs := fun i => if i = aid then (m.allocs i).map fun a => { a with live := false }
                             else m.allocs i }

/-! Frames and places. -/

structure Frame where
  fn : Nat
  /-- The storage of each local. -/
  la : List Nat
  deriving Repr, Inhabited

def Frame.addr (fr : Frame) (x : Nat) (pf : Option Nat) : Addr :=
  { aid := fr.la.getD x 0, idx := 0, fld := pf }

/-- Use a reference: its loan must be valid and its target allocated. -/
def useRef (m : Mem) (a : Addr) (l : Nat) : Res Unit := do
  Res.ofBool (validLoan m l) (.bad .revoked)
  Res.ofBool (isLive m a.aid) (.bad .freed)

def readCell (m : Mem) (a : Addr) : Res Val :=
  match cellAt m a with
  | some .uninit => .bad .uninit
  | some v => .ok v
  | none => .stuck

/-- The reference held at `x.pf`, read by the owner. -/
def holderRef (fr : Frame) (m : Mem) (p : Place) : Res (Mem × Addr × Nat) := do
  let ha := fr.addr p.root p.pf
  let m1 := revoke m none ha false
  match ← readCell m1 ha with
  | .lf (.ref a l) => .ok (m1, a, l)
  | _ => .stuck

def refTarget (a : Addr) (qf : Option Nat) : Res Addr :=
  match qf with
  | none => .ok a
  | some j => if a.fld.isNone then .ok { a with fld := some j } else .stuck

/-- Read a place by copy. -/
def readPlace (fr : Frame) (m : Mem) (p : Place) : Res (Mem × Val) := do
  if p.deref then
    let (m1, a, l) ← holderRef fr m p
    useRef m1 a l
    let t ← refTarget a p.qf
    let m2 := revoke m1 (some l) t false
    let v ← readCell m2 t
    .ok (m2, v)
  else
    let a := fr.addr p.root p.pf
    let m1 := revoke m none a false
    let v ← readCell m1 a
    .ok (m1, v)

def evalOperand (fr : Frame) (m : Mem) : Operand → Res (Mem × Val)
  | .const n => .ok (m, .lf (.int n))
  | .copy p => readPlace fr m p
  | .move x => do
    let a := fr.addr x none
    let m1 := revoke m none a true
    let v ← readCell m1 a
    match setCell m1 a .uninit with
    | some m2 => .ok (m2, v)
    | none => .stuck

def evalOperands (fr : Frame) : Mem → List Operand → Res (Mem × List Val)
  | m, [] => .ok (m, [])
  | m, o :: os => do
    let (m1, v) ← evalOperand fr m o
    let (m2, vs) ← evalOperands fr m1 os
    .ok (m2, v :: vs)

def borrowPlace (fr : Frame) (m : Mem) (k : RK) (p : Place) : Res (Mem × Val) := do
  if p.deref then
    let (m1, a, l) ← holderRef fr m p
    useRef m1 a l
    let some r := m1.loans l | .stuck
    if k == .mut && r.kind == .shr then .bad .sharedWrite else
    let t ← refTarget a p.qf
    let m2 := revoke m1 (some l) t (k == .mut)
    let _ ← readCell m2 t
    let (m3, nl) := newLoan m2 k t (some l)
    .ok (m3, .lf (.ref t nl))
  else
    let a := fr.addr p.root p.pf
    let m1 := revoke m none a (k == .mut)
    let _ ← readCell m1 a
    let (m2, nl) := newLoan m1 k a none
    .ok (m2, .lf (.ref a nl))

/-- Store a whole local (the owner writes it). -/
def storeLocal (fr : Frame) (m : Mem) (x : Nat) (v : Val) : Res Mem := do
  let a := fr.addr x none
  let m1 := revoke m none a true
  match setCell m1 a v with
  | some m2 => .ok (setHomes m2 v a.aid)
  | none => .stuck

def writePlace (fr : Frame) (m : Mem) (p : Place) (v : Val) : Res Mem := do
  if p.deref then
    let (m1, a, l) ← holderRef fr m p
    useRef m1 a l
    let some r := m1.loans l | .stuck
    if r.kind == .shr then .bad .sharedWrite else
    let t ← refTarget a p.qf
    let m2 := revoke m1 (some l) t true
    let _ ← readCell m2 t
    match setCell m2 t v with
    | some m3 => .ok m3
    | none => .stuck
  else
    let a := fr.addr p.root p.pf
    let m1 := revoke m none a true
    match cellAt m1 { a with fld := none } with
    | some (.con ..) =>
      match setCell m1 a v with
      | some m2 => .ok m2
      | none => .stuck
    | some .uninit => .bad .uninit
    | _ => .stuck

def asLeaf : Val → Res LV
  | .lf v => .ok v
  | .uninit => .bad .uninit
  | .con .. => .stuck

def asTok : Val → Res Nat
  | .lf (.tok t) => .ok t
  | .uninit => .bad .uninit
  | _ => .stuck

def asInt : Val → Res Int
  | .lf (.int n) => .ok n
  | .uninit => .bad .uninit
  | _ => .stuck

def asRaw : Val → Res Nat
  | .lf (.raw a) => .ok a
  | .uninit => .bad .uninit
  | _ => .stuck

/-- The heap cell a `PointsTo` reference names, after using the reference. -/
def permCell (m : Mem) (refv : Val) (rawv : Val) (needMut : Bool) :
    Res (Addr × Nat × Addr × TokR) := do
  let (a, l) ← match refv with
    | .lf (.ref a l) => Res.ok (a, l)
    | .uninit => .bad .uninit
    | _ => .stuck
  useRef m a l
  let some r := m.loans l | .stuck
  if needMut && r.kind == .shr then .bad .sharedWrite else
  let t ← asTok (← readCell m a)
  let tr ← getTok m t .pt
  let raw ← asRaw rawv
  if raw != tr.aid then .contract else
  let h : Addr := { aid := tr.aid, idx := tr.lo }
  Res.ofBool (isLive m h.aid) (.bad .freed)
  .ok (a, l, h, tr)

/-- The value's cell that a reference to a counted handle names, after using the reference. -/
def handleCell (m : Mem) (k : TK) (refv : Val) : Res (Addr × Nat × Addr × TokR) := do
  let (a, l) ← match refv with
    | .lf (.ref a l) => Res.ok (a, l)
    | .uninit => .bad .uninit
    | _ => .stuck
  useRef m a l
  let t ← asTok (← readCell m a)
  let tr ← getTok m t k
  let h : Addr := { aid := tr.aid, idx := tr.lo }
  Res.ofBool (isLive m h.aid) (.bad .freed)
  .ok (a, l, h, tr)

/-- Read a heap cell named by a `PointsTo` token. That the cell is initialized is part of the
operation's `requires` (the token records it, and Lean proves it), so an uninitialized cell
is a contract violation, not a state the reference checker must rule out. -/
def readPerm (m : Mem) (h : Addr) : Res Val :=
  match cellAt m h with
  | some .uninit => .contract
  | some v => .ok v
  | none => .stuck

/-! Handles of kind `k` of a counted allocation. -/

/-- A counted allocation of the value `x`, and its first handle. -/
def newHandle (m : Mem) (k : TK) (x : LV) : Mem × Val :=
  let (m1, aid) := newAlloc m [.lf (.int 1), .lf x]
  let (m2, t) := newTok m1 k aid 1 2
  (m2, .lf (.tok t))

/-- Another handle, and one more in the count. -/
def shareStep (m : Mem) (k : TK) (pv : Val) : Res (Mem × Val) := do
  let (a, l, h, _) ← handleCell m k pv
  let m1 := revoke (revoke m (some l) a false) (some l) h false
  let n ← asInt (← readCell m1 { aid := h.aid, idx := 0 })
  match setCell m1 { aid := h.aid, idx := 0 } (.lf (.int (n + 1))) with
  | some m2 =>
    let (m3, t) := newTok m2 k h.aid 1 2
    .ok (m3, .lf (.tok t))
  | none => .stuck

/-- One handle fewer. The last frees the allocation and gives its value. -/
def endStep (m : Mem) (k : TK) (o : Val) : Res (Mem × Option LV) := do
  let t ← asTok o
  let r ← getTok m t k
  if !isLive m r.aid then .bad .doubleFree else
  let n ← asInt (← readCell m { aid := r.aid, idx := 0 })
  let m1 := killTok m t
  if n == 1 then
    let x ← asLeaf (← readCell m { aid := r.aid, idx := 1 })
    .ok (freeAlloc m1 r.aid, some x)
  else
    match setCell m1 { aid := r.aid, idx := 0 } (.lf (.int (n - 1))) with
    | some m2 => .ok (m2, none)
    | none => .stuck

/-- What a node's cell holds, as a value of the record `Contents`. -/
def contents : LV → Res Val
  | .int _ => .ok (.con 0 [])
  | .tok t => .ok (.con 1 [.tok t])
  | _ => .stuck

/-- Put `x` in the cell of the node that `pv` refers to, and give what it held. -/
def swapStep (m : Mem) (pv : Val) (x : LV) : Res (Mem × Val) := do
  let (a, l, h, _) ← handleCell m .node pv
  let m1 := revoke (revoke m (some l) a false) (some l) h false
  let old ← contents (← asLeaf (← readCell m1 h))
  match setCell m1 h (.lf x) with
  | some m2 => .ok (setHomes m2 (.lf x) h.aid, old)
  | none => .stuck

/-- The token operations of OWNERSHIP-DESIGN §5. -/
def builtinStep (m : Mem) (b : Builtin) (vs : List Val) : Res (Mem × Val) := do
  match b, vs with
  | .alloc, [n] => do
    let k ← asInt n
    if k < 0 then .contract else
    let (m1, aid) := newAlloc m (List.replicate k.toNat .uninit)
    let (m2, t) := newTok m1 .owner aid 0 k.toNat
    .ok (m2, .lf (.tok t))
  | .free, [o] => do
    let t ← asTok o
    let r ← getTok m t .owner
    if !isLive m r.aid then .bad .doubleFree else
    .ok (freeAlloc (killTok m t) r.aid, .lf (.int 0))
  | .intoParts, [o] => do
    let t ← asTok o
    let r ← getTok m t .owner
    let m1 := killTok m t
    let (m2, w) := newTok m1 .atok r.aid 0 r.hi
    let (m3, p) := newTok m2 .range r.aid 0 r.hi
    .ok (m3, .con 0 [.raw r.aid, .tok w, .tok p])
  | .fromParts, [rv, wv, pv] => do
    let raw ← asRaw rv
    let w ← asTok wv
    let p ← asTok pv
    let wr ← getTok m w .atok
    let pr ← getTok m p .range
    if !(wr.aid == raw && pr.aid == raw && pr.lo == 0 && pr.hi == wr.hi) then .contract else
    let m1 := killTok (killTok m w) p
    let (m2, o) := newTok m1 .owner raw 0 wr.hi
    .ok (m2, .lf (.tok o))
  | .release, [rv, wv, pv] => do
    let raw ← asRaw rv
    let w ← asTok wv
    let p ← asTok pv
    let wr ← getTok m w .atok
    let pr ← getTok m p .range
    if !(wr.aid == raw && pr.aid == raw && pr.lo == 0 && pr.hi == wr.hi) then .contract else
    if !isLive m raw then .bad .doubleFree else
    let cells := match m.allocs raw with
      | some al => al.cells
      | none => []
    if !(cells.all (· == .uninit)) then .contract else
    .ok (freeAlloc (killTok (killTok m w) p) raw, .lf (.int 0))
  | .split, [pv, atv] => do
    let p ← asTok pv
    let at0 ← asInt atv
    let pr ← getTok m p .range
    if at0 < 0 || pr.lo + at0.toNat > pr.hi then .contract else
    let mid := pr.lo + at0.toNat
    let m1 := killTok m p
    let (m2, a) := newTok m1 .range pr.aid pr.lo mid
    let (m3, c) := newTok m2 .range pr.aid mid pr.hi
    .ok (m3, .con 0 [.tok a, .tok c])
  | .join, [av, cv] => do
    let a ← asTok av
    let c ← asTok cv
    let ar ← getTok m a .range
    let cr ← getTok m c .range
    if !(ar.aid == cr.aid && ar.hi == cr.lo) then .contract else
    let m1 := killTok (killTok m a) c
    let (m2, j) := newTok m1 .range ar.aid ar.lo cr.hi
    .ok (m2, .lf (.tok j))
  | .cell, [pv, iv] => do
    let p ← asTok pv
    let i ← asInt iv
    let pr ← getTok m p .range
    if i < 0 || pr.lo + i.toNat + 1 > pr.hi then .contract else
    let c := pr.lo + i.toNat
    let m1 := killTok m p
    let (m2, lo) := newTok m1 .range pr.aid pr.lo c
    let (m3, cl) := newTok m2 .pt pr.aid c (c + 1)
    let (m4, hi) := newTok m3 .range pr.aid (c + 1) pr.hi
    .ok (m4, .con 0 [.tok lo, .tok cl, .tok hi])
  | .unsplit, [lv, cv, hv] => do
    let lo ← asTok lv
    let c ← asTok cv
    let hi ← asTok hv
    let lr ← getTok m lo .range
    let cr ← getTok m c .pt
    let hr ← getTok m hi .range
    if !(lr.aid == cr.aid && cr.aid == hr.aid && lr.hi == cr.lo && cr.hi == hr.lo) then .contract else
    let m1 := killTok (killTok (killTok m lo) c) hi
    let (m2, r) := newTok m1 .range lr.aid lr.lo hr.hi
    .ok (m2, .lf (.tok r))
  | .borrow, [rv, pv] => do
    let (a, l, h, _) ← permCell m pv rv false
    let m1 := revoke m (some l) a false
    let m2 := revoke m1 (some l) h false
    let _ ← readPerm m2 h
    let (m3, nl) := newLoan m2 .shr h (some l)
    .ok (m3, .lf (.ref h nl))
  | .borrowMut, [rv, pv] => do
    let (a, l, h, _) ← permCell m pv rv true
    let m1 := revoke m (some l) a true
    let m2 := revoke m1 (some l) h true
    let _ ← readPerm m2 h
    let (m3, nl) := newLoan m2 .mut h (some l)
    .ok (m3, .lf (.ref h nl))
  | .init, [rv, pv, xv] => do
    let x ← asInt xv
    let (a, l, h, _) ← permCell m pv rv true
    let m1 := revoke m (some l) a true
    let m2 := revoke m1 (some l) h true
    match setCell m2 h (.lf (.int x)) with
    | some m3 => .ok (m3, .lf (.int 0))
    | none => .stuck
  | .take, [rv, pv] => do
    let (a, l, h, _) ← permCell m pv rv true
    let m1 := revoke m (some l) a true
    let m2 := revoke m1 (some l) h true
    let v ← readPerm m2 h
    match setCell m2 h .uninit with
    | some m3 => .ok (m3, v)
    | none => .stuck
  -- A counted allocation has two cells: the count, then the value. No reference is ever made to
  -- the count's cell, so changing it ends no loan. `share` counts as a read of the value.
  | .counted, [xv] => do
    let x ← asInt xv
    .ok (newHandle m .counted (.int x))
  | .share, [pv] => shareStep m .counted pv
  | .get, [pv] => do
    let (a, l, h, _) ← handleCell m .counted pv
    let m1 := revoke m (some l) a false
    let m2 := revoke m1 (some l) h false
    let _ ← readCell m2 h
    let (m3, nl) := newLoan m2 .shr h (some l)
    .ok (m3, .lf (.ref h nl))
  -- The last handle frees the allocation and gives the value; another gives 0.
  | .finish, [o] => do
    let (m1, x) ← endStep m .counted o
    .ok (m1, .lf (.int (← asInt (.lf (x.getD (.int 0))))))
  -- A node's value is a cell: another node, or a number when it is empty. No reference is ever
  -- made to it, so changing it through a shared reference ends no loan. What it held is given
  -- back, as is what the last handle's cell holds.
  | .node, [] => .ok (newHandle m .node (.int 0))
  | .nodeShare, [pv] => shareStep m .node pv
  | .nodeSet, [pv, xv] => do
    let t ← asTok xv
    swapStep m pv (.tok t)
  | .nodeTake, [pv] => swapStep m pv (.int 0)
  | .nodeEnd, [o] => do
    let (m1, x) ← endStep m .node o
    .ok (m1, ← contents (x.getD (.int 0)))
  | _, _ => .stuck

inductive Outcome where
  | normal
  | brk
  | cont
  | ret (v : Val)
  deriving Repr, Inhabited

def allocLocals (m : Mem) : List Val → Mem × List Nat
  | [] => (m, [])
  | v :: vs =>
    let (m1, a) := newAlloc m [v]
    let m2 := setHomes m1 v a
    let (m3, as) := allocLocals m2 vs
    (m3, a :: as)

def freeAll (m : Mem) : List Nat → Mem
  | [] => m
  | a :: as => freeAll (freeAlloc m a) as

def bindAll (fr : Frame) : Mem → List (Nat × LV) → Res Mem
  | m, [] => .ok m
  | m, (b, v) :: rest => do
    let m1 ← storeLocal fr m b (.lf v)
    bindAll fr m1 rest

mutual
def exec (P : Program) : Nat → Frame → Mem → Stmt → Res (Frame × Mem × Outcome)
  | 0, _, _, _ => .outOfFuel
  | n + 1, fr, m, s =>
    match s with
    | .skip => .ok (fr, m, .normal)
    | .seq a b => do
      let (fr1, m1, o) ← exec P n fr m a
      match o with
      | .normal => exec P n fr1 m1 b
      | o => .ok (fr1, m1, o)
    | .assign x rv => do
      let (m1, v) ← evalRv P n fr m rv
      let m2 ← storeLocal fr m1 x v
      .ok (fr, m2, .normal)
    | .write p o => do
      let (m1, v) ← evalOperand fr m o
      let m2 ← writePlace fr m1 p v
      .ok (fr, m2, .normal)
    | .ite c a b => do
      let (m1, cv) ← evalOperand fr m c
      let k ← asInt cv
      if k != 0 then exec P n fr m1 a else exec P n fr m1 b
    | .mtch x arms => do
      let (m1, v) ← evalOperand fr m (.move x)
      match v with
      | .con tag fs =>
        match arms.get tag with
        | some (bs, body) => do
          if bs.length != fs.length then .stuck else
          let m2 ← bindAll fr m1 (bs.zip fs)
          exec P n fr m2 body
        | none => .stuck
      | .uninit => .bad .uninit
      | _ => .stuck
    | .loop body => do
      let (fr1, m1, o) ← exec P n fr m body
      match o with
      | .normal | .cont => exec P n fr1 m1 (.loop body)
      | .brk => .ok (fr1, m1, .normal)
      | .ret v => .ok (fr1, m1, .ret v)
    | .brk => .ok (fr, m, .brk)
    | .cont => .ok (fr, m, .cont)
    | .ret o => do
      let (m1, v) ← evalOperand fr m o
      .ok (fr, m1, .ret v)
    | .kill x => do
      let old := fr.la.getD x 0
      let m1 := freeAlloc m old
      let (m2, a) := newAlloc m1 [.uninit]
      .ok ({ fr with la := fr.la.set x a }, m2, .normal)
termination_by n => (n, 2)
def evalRv (P : Program) : Nat → Frame → Mem → Rv → Res (Mem × Val)
  | n, fr, m, rv =>
    match rv with
    | .use o => evalOperand fr m o
    | .borrow _ k p => borrowPlace fr m k p
    | .con tag os => do
      let (m1, vs) ← evalOperands fr m os
      let fs ← vs.mapM asLeaf
      .ok (m1, .con tag fs)
    | .call (.builtin b) os => do
      let (m1, vs) ← evalOperands fr m os
      builtinStep m1 b vs
    | .call (.fn f) os => do
      let (m1, vs) ← evalOperands fr m os
      callFn P n f m1 vs
termination_by n => (n, 1)
def callFn (P : Program) : Nat → Nat → Mem → List Val → Res (Mem × Val)
  | 0, _, _, _ => .outOfFuel
  | n + 1, f, m, vs =>
    match P.fns[f]? with
    | some fd =>
      match fd.body with
      | some body =>
        if vs.length != fd.sig.params.length then .stuck else
        let extra := fd.locals.length - vs.length
        let (m1, la) := allocLocals m (vs ++ List.replicate extra .uninit)
        let fr : Frame := { fn := f, la }
        match exec P n fr m1 body with
        | .ok (fr2, m2, .ret v) => .ok (freeAll m2 fr2.la, v)
        | .ok (fr2, m2, .normal) => .ok (freeAll m2 fr2.la, .lf (.int 0))
        | .ok _ => .stuck
        | .bad b => .bad b
        | .stuck => .stuck
        | .contract => .contract
        | .outOfFuel => .outOfFuel
      | none => .stuck
    | none => .stuck
termination_by n => (n, 0)
end

/-- Run a function on number arguments from empty memory. -/
def runFn (P : Program) (fuel f : Nat) (args : List Int) : Res (Mem × Val) :=
  callFn P fuel f {} (args.map fun n => .lf (.int n))

end Borrowck.Sem
