import Borrowck.Proof.Basic
import Borrowck.Proof.Fragment

/-!
The invariant relating an abstract state of the checker to a memory of the semantics.

A reference held by a local that is live and initialized (in the checker's view) points
at the place of a borrow site in its loan set, through a loan of the same kind that is
still active. Every active loan on a local's place has an initialized target of the
place's type. Two active loans on overlapping places are both shared (the semantics keeps
this by itself: taking a loan revokes what it conflicts with).
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

/-! Values of pointee type: numbers, or records and sums of numbers. -/

def PtVal (adts : List AdtDecl) : Pointee → Val → Prop
  | .base _, v => ∃ n, v = .lf (.int n)
  | .adt a _, v => ∃ tag fs d vr, adts[a]? = some d ∧ d.variants[tag]? = some vr ∧
      v = .con tag fs ∧ fs.length = vr.fields.length ∧ ∀ lv ∈ fs, ∃ n, lv = .int n

def _root_.Borrowck.Env.N (env : Env) : Nat := env.fn.locals.length

/-- Borrow site `n` witnesses a loan of kind `k` on address `a` to a `pt`. -/
def SiteWit (env : Env) (fr : Frame) (n : Nat) (k : RK) (a : Addr) (pt : Pointee) : Prop :=
  ∃ si pi, env.site n = some si ∧ si.kind = k ∧ si.place.deref = false ∧
    si.place.root < env.N ∧ placeInfo env.adts env.locals si.place = some pi ∧
    pi.ty.toPointee = some pt ∧ ptOK env.adts pt = true ∧ a = fr.addr si.place.root si.place.pf

abbrev Loans := Nat → Option LoanR

/-- A leaf value of a leaf type, whose lifetimes have loan sets `S`. -/
def LVOK (env : Env) (fr : Frame) (lo : Loans) (S : Lt → LSet) : Leaf → LV → Prop
  | .base _, v => ∃ n, v = .int n
  | .ref k lt pt, v => ∃ a l r, v = .ref a l ∧ lo l = some r ∧ r.active = true ∧ r.kind = k ∧
      r.addr = a ∧ r.parent = none ∧ ∃ n, Loan.site n ∈ S lt ∧ SiteWit env fr n k a pt

def ValOK (env : Env) (fr : Frame) (lo : Loans) (S : Lt → LSet) : Ty → Val → Prop
  | .leaf t, v => ∃ lv, v = .lf lv ∧ LVOK env fr lo S t lv
  | .adt a args, v => ∃ tag fs d vr, env.adts[a]? = some d ∧ d.variants[tag]? = some vr ∧
      v = .con tag fs ∧ fs.length = vr.fields.length ∧
      ∀ i (h1 : i < vr.fields.length) (h2 : i < fs.length),
        LVOK env fr lo S (vr.fields[i].subst args) fs[i]

/-- Memory facts that do not mention the checker's state. -/
structure MemOK (env : Env) (fr : Frame) (m : Mem) : Prop where
  la_len : fr.la.length = env.N
  la_nodup : fr.la.Nodup
  la_alloc : ∀ x (h : x < fr.la.length), ∃ v, m.allocs fr.la[x] = some { live := true, cells := [v] }
  la_lt : ∀ x (h : x < fr.la.length), fr.la[x] < m.nextA
  allocs_fresh : ∀ aid, m.nextA ≤ aid → m.allocs aid = none
  loans_fresh : ∀ l, m.nextL ≤ l → m.loans l = none
  loans_wf : ∀ l r, m.loans l = some r → r.parent = none ∧ r.addr.aid < m.nextA
  disj : ∀ i j ri rj, i ≠ j → m.loans i = some ri → m.loans j = some rj → ri.active = true →
    rj.active = true → ri.addr.overlap rj.addr = true → ri.kind = .shr ∧ rj.kind = .shr
  /-- An active loan on a place of a local has an initialized target of the place's type. -/
  targets : ∀ l r, m.loans l = some r → r.active = true → ∀ z (hz : z < fr.la.length),
    r.addr.aid = fr.la[z] → ∃ pi pt v, r.addr.idx = 0 ∧
      placeInfo env.adts env.locals { root := z, pf := r.addr.fld } = some pi ∧
      pi.ty.toPointee = some pt ∧ ptOK env.adts pt = true ∧ cellAt m r.addr = some v ∧
      PtVal env.adts pt v

/-- The checker's state has a holder per local, with at least its declared slots. -/
structure StWF (env : Env) (st : AState) : Prop where
  len : st.length = env.N
  slen : ∀ x, x < env.N → (env.local x).nslots ≤ (getH st x).slots.length

/-- The invariant at a program point with live set `L` and abstract state `st`. -/
structure Inv (env : Env) (L : List Nat) (st : AState) (fr : Frame) (m : Mem) : Prop where
  mem : MemOK env fr m
  wf : StWF env st
  held : ∀ x, x < env.N → x ∈ L → (getH st x).init = .yes →
    ∃ v, cellAt m (fr.addr x none) = some v ∧ ValOK env fr m.loans (getH st x).set (env.local x).ty v

/-! The abstract order: a weaker state promises less. -/

def Weaker (env : Env) (st st' : AState) : Prop :=
  ∀ x, x < env.N → ((getH st' x).init = .yes → (getH st x).init = .yes) ∧
    ∀ lt n, Loan.site n ∈ (getH st x).set lt → Loan.site n ∈ (getH st' x).set lt

end Borrowck.Proof
