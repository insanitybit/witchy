import Borrowck.Proof.Basic

/-!
The invariant relating the checker's abstract states to a memory of the semantics.

A run is a stack of frames. The running frame's invariant is `FInv`: a reference held by a
local that is live and initialized (in the checker's view) points at the place of a borrow
site in its loan set, or, through a symbolic loan, at a place of a caller's frame, through a
loan of the same kind that is still active. Every active loan on a local's place has an
initialized target of the place's type. A token held by such a local is alive.

`Inv` adds the suspended frames: each keeps its own `FInv` for the locals live after its
call, the frames' storage is disjoint, and a symbolic loan's meaning (`Ext`) is a site of a
frame below.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof

open Sem

/-! Well-formedness in the shape the proof unfolds: the checker's `tyWF`, `sigWF` and `fnWF`
(`fnOK_of`). -/

def leafOK (ns : Nat) : Leaf → Bool
  | .base _ => true
  | .ref _ l p => ltOK ns l && p.lts.all (ltOK ns)

def adtOK (adts : List AdtDecl) (a : Nat) : Bool :=
  match adts[a]? with
  | some d => d.variants.all fun v => v.fields.all (leafOK d.nparams)
  | none => false

def tyOK (adts : List AdtDecl) (ns : Nat) : Ty → Bool
  | .leaf t => leafOK ns t
  | .adt a as => as.all (ltOK ns) && adtOK adts a

def sigOK (adts : List AdtDecl) (sig : Sig) : Bool :=
  sig.params.all (tyOK adts sig.nlts) && tyOK adts sig.nlts sig.result &&
  sig.outlives.all fun p => decide (p.1 < sig.nlts) && decide (p.2 < sig.nlts)

def fnOK (adts : List AdtDecl) (f : FnDecl) : Bool :=
  sigOK adts f.sig &&
  match f.body with
  | none => true
  | some body =>
    stmtOK adts f.locals f.locals.length body &&
    f.locals.all (fun l => tyOK adts l.nslots l.ty) &&
    decide ((collectSites body).map (·.1)).Nodup &&
    paramsOK f

theorem leafOK_of {ns} {t : Leaf} (hw : leafWF ns t = true) : leafOK ns t = true := by
  cases t with
  | base b => rfl
  | ref k l p =>
    simp only [leafWF, Leaf.lts, List.all_cons, Bool.and_eq_true] at hw
    simp [leafOK, hw.1, hw.2]

theorem tyOK_of {adts ns} {t : Ty} (hw : tyWF adts ns t = true) : tyOK adts ns t = true := by
  cases t with
  | leaf t => exact leafOK_of hw
  | adt a as =>
    simp only [tyWF, Bool.and_eq_true] at hw
    simp only [tyOK, hw.1, Bool.true_and]
    simp only [adtWF] at hw
    simp only [adtOK]
    cases hd : adts[a]? with
    | none => simp [hd] at hw
    | some d =>
      simp only [hd, List.all_eq_true] at hw ⊢
      exact fun v hv f hf => leafOK_of (hw.2 v hv f hf)

theorem sigOK_of {adts} {sig : Sig} (hw : sigWF adts sig = true) : sigOK adts sig = true := by
  simp only [sigWF, Bool.and_eq_true, List.all_eq_true] at hw
  simp only [sigOK, Bool.and_eq_true, List.all_eq_true]
  exact ⟨⟨fun t ht => tyOK_of (hw.1.1 t ht), tyOK_of hw.1.2⟩, hw.2⟩

/-! Values of pointee type: a leaf of a base type, or a record or sum of such leaves and
references. Only the shape: the references are typed by the target's owner. -/

/-- The shape of a leaf value of a base type: a number, an address or a token. -/
def BShape : Base → LV → Prop
  | .int, v => ∃ n, v = .int n
  | .raw, v => ∃ a, v = .raw a
  | .pt, v => ∃ t, v = .tok t
  | .range, v => ∃ t, v = .tok t
  | .atok, v => ∃ t, v = .tok t
  | .alloc, v => ∃ t, v = .tok t
  | .counted, v => ∃ t, v = .tok t
  | .node, v => ∃ t, v = .tok t

/-- A field value of a pointee: a leaf of the field's base type, or a reference for a
reference field. -/
def PtLV : Leaf → LV → Prop
  | .base b, v => BShape b v
  | .ref .., v => ∃ a l, v = .ref a l

def PtVal (adts : List AdtDecl) : Pointee → Val → Prop
  | .base b, v => ∃ lv, v = .lf lv ∧ BShape b lv
  | .adt a _, v => ∃ tag fs d vr, adts[a]? = some d ∧ d.variants[tag]? = some vr ∧
      v = .con tag fs ∧ fs.length = vr.fields.length ∧
      ∀ i (h1 : i < vr.fields.length) (h2 : i < fs.length), PtLV vr.fields[i] fs[i]

/-- A leaf of a base type that is not a token is a number or an address, and holds no
token. -/
theorem BShape.noTok {b : Base} {v : LV} (h : BShape b v) (hb : b.isToken = false) :
    (∃ n, v = .int n) ∨ ∃ a, v = .raw a := by
  cases b <;> simp [Base.isToken] at hb
  · exact Or.inl h
  · exact Or.inr h

theorem PtLV.cases {f : Leaf} {v : LV} (h : PtLV f v) :
    (∃ b, BShape b v) ∨ ∃ a l, v = .ref a l := by
  cases f with
  | base b => exact Or.inl ⟨b, h⟩
  | ref k l p => exact Or.inr h

theorem PtVal_mem {adts : List AdtDecl} {a : Nat} {as : List Lt} {v : Val} (h : PtVal adts (.adt a as) v) :
    ∃ tag fs, v = .con tag fs ∧ ∀ lv ∈ fs, (∃ b, BShape b lv) ∨ ∃ a l, lv = .ref a l := by
  obtain ⟨tag, fs, d, vr, -, -, rfl, h4, h5⟩ := h
  refine ⟨tag, fs, rfl, fun lv hlv => ?_⟩
  obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hlv
  exact (h5 i (h4 ▸ hi) hi).cases

theorem mem_adtFields {adts : List AdtDecl} {a : Nat} {d : AdtDecl} {vr : Variant} {f : Leaf}
    (hd : adts[a]? = some d) (hvr : vr ∈ d.variants) (hf : f ∈ vr.fields) : f ∈ adtFields adts a := by
  simp only [adtFields, hd]
  generalize d.variants = vs at hvr
  induction vs with
  | nil => cases hvr
  | cons v vs ih =>
    rcases List.mem_cons.mp hvr with rfl | h
    · exact List.mem_append_left _ hf
    · exact List.mem_append_right _ (ih h)

/-- A pointee value of a type holding no reference: its fields are numbers. -/
theorem PtVal_flat {adts : List AdtDecl} {a : Nat} {as : List Lt} {v : Val} (h : PtVal adts (.adt a as) v)
    (hnr : (Pointee.adt a as).toTy.hasRef adts = false) :
    ∃ tag fs, v = .con tag fs ∧ ∀ lv ∈ fs, ∃ b, BShape b lv := by
  obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := h
  refine ⟨tag, fs, rfl, fun lv hlv => ?_⟩
  obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hlv
  have hp := h5 i (h4 ▸ hi) hi
  cases hg : vr.fields[i]'(h4 ▸ hi) with
  | base b => rw [hg] at hp; exact ⟨b, hp⟩
  | ref k l p =>
    have := mem_adtFields h1 (List.mem_of_getElem? h2) (hg ▸ List.getElem_mem (h4 ▸ hi))
    simp only [Pointee.toTy, Ty.hasRef, List.any_eq_false] at hnr
    exact absurd rfl (hnr _ this)

theorem PtVal_erase {adts : List AdtDecl} {p q : Pointee} {v : Val} (he : q.erase = p.erase)
    (h : PtVal adts p v) : PtVal adts q v := by
  cases p <;> cases q <;> simp_all [Pointee.erase] <;> (obtain ⟨rfl, -⟩ := he; exact h)

theorem PtVal_ne_lf_ref {adts : List AdtDecl} {b : Base} {v : Val} (h : PtVal adts (.base b) v) {a l}
    (he : v = .lf (.ref a l)) : False := by
  obtain ⟨lv, rfl, h⟩ := h
  cases he; cases b <;> obtain ⟨_, h⟩ := h <;> cases h

theorem Leaf.noTok_of_copy {f : Leaf} (h : f.isCopy = true) : f.hasTok = false := by
  cases f with
  | base b => cases b <;> simp_all [Leaf.isCopy, Leaf.hasTok, Base.isToken]
  | ref k l p => rfl

theorem noTok_of_copy {adts : List AdtDecl} {pt : Pointee} (h : pt.toTy.isCopy adts = true) :
    pt.toTy.hasTok adts = false := by
  cases pt with
  | base b => exact Leaf.noTok_of_copy (f := .base b) h
  | adt a as =>
    simp only [Pointee.toTy, Ty.isCopy, Ty.hasTok, List.all_eq_true, List.any_eq_false] at h ⊢
    intro f hf e; rw [Leaf.noTok_of_copy (h f hf)] at e; cases e

/-- A field leaf of a pointee holding no token. -/
theorem PtLV.noTok {f : Leaf} {v : LV} (h : PtLV f v) (hf : f.hasTok = false) :
    (∃ n, v = .int n) ∨ (∃ a, v = .raw a) ∨ ∃ a l, v = .ref a l := by
  cases f with
  | base b => rcases BShape.noTok h hf with h | h
              · exact Or.inl h
              · exact Or.inr (Or.inl h)
  | ref k l p => exact Or.inr (Or.inr h)

theorem PtVal_mem_noTok {adts : List AdtDecl} {a : Nat} {as : List Lt} {v : Val} (h : PtVal adts (.adt a as) v)
    (hn : (Pointee.adt a as).toTy.hasTok adts = false) :
    ∃ tag fs, v = .con tag fs ∧ ∀ lv ∈ fs, (∃ n, lv = .int n) ∨ (∃ a, lv = .raw a) ∨ ∃ a l, lv = .ref a l := by
  obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := h
  refine ⟨tag, fs, rfl, fun lv hlv => ?_⟩
  obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hlv
  have hm := mem_adtFields h1 (List.mem_of_getElem? h2) (List.getElem_mem (h4 ▸ hi))
  simp only [Pointee.toTy, Ty.hasTok, List.any_eq_false] at hn
  exact (h5 i (h4 ▸ hi) hi).noTok (by simpa using hn _ hm)

def _root_.Borrowck.Env.N (env : Env) : Nat := env.fn.locals.length

/-- Borrow site `n` witnesses a loan of kind `k` on address `a` to a `pt`. -/
def SiteWit (env : Env) (fr : Frame) (n : Nat) (k : RK) (a : Addr) (pt : Pointee) : Prop :=
  ∃ si pi, env.site n = some si ∧ si.kind = k ∧ si.place.deref = false ∧
    si.place.root < env.N ∧ placeInfo env.adts env.locals si.place = some pi ∧
    pi.ty.toPointee = some pt ∧ a = fr.addr si.place.root si.place.pf

/-- The meaning of a function's symbolic loans, given by the caller: `wit i k a pt` says what
lifetime parameter `i` may point at; `pin i rp rd pos` says that a loan `rd` taken through the
loan `rp` is pinned by a reborrow site of a caller whose holder is the cell `pos`. -/
structure Ext where
  wit : Nat → RK → Addr → Pointee → Prop
  pin : Nat → LoanR → LoanR → Addr → Prop

/-- What a member of a loan set witnesses: a site of this frame, or a place of a caller. -/
def Wit (env : Env) (fr : Frame) (ext : Ext) : Loan → RK → Addr → Pointee → Prop
  | .site n, k, a, pt => SiteWit env fr n k a pt
  | .sym i, k, a, pt => ext.wit i k a pt ∧ a.aid ∉ fr.la

abbrev Loans := Nat → Option LoanR
abbrev Toks := Nat → Option TokR

def TokVal (tk : Toks) (k : TK) (v : LV) : Prop :=
  ∃ t r, v = .tok t ∧ tk t = some r ∧ r.alive = true ∧ r.kind = k

/-- A leaf value of a base type. A token is alive. -/
def BaseVal (tk : Toks) : Base → LV → Prop
  | .int, v => ∃ n, v = .int n
  | .raw, v => ∃ a, v = .raw a
  | .pt, v => TokVal tk .pt v
  | .range, v => TokVal tk .range v
  | .atok, v => TokVal tk .atok v
  | .alloc, v => TokVal tk .owner v
  | .counted, v => TokVal tk .counted v
  | .node, v => TokVal tk .node v

theorem BaseVal.shape {tk : Toks} {b : Base} {v : LV} (h : BaseVal tk b v) : BShape b v := by
  cases b <;> simp only [BaseVal, TokVal] at h
  all_goals first
    | exact h
    | (obtain ⟨t, -, rfl, -⟩ := h; exact ⟨t, rfl⟩)

theorem BaseVal_of_shape {tk : Toks} {b : Base} {v : LV} (h : BShape b v) (hb : b.isToken = false) :
    BaseVal tk b v := by
  cases b <;> simp [Base.isToken] at hb
  · exact h
  · exact h

/-- Address `a` lies inside address `b`: the same cell, and the whole cell or the same field. -/
def Within (a b : Addr) : Prop :=
  a.aid = b.aid ∧ a.idx = b.idx ∧ (b.fld = none ∨ a.fld = b.fld)

/-! Reborrows: loans taken through a reference, and what keeps them in force. -/

/-- The live cell at `pos` holds a reference under loan `l`. -/
def RefAt (m : Mem) (pos : Addr) (l : Nat) : Prop :=
  isLive m pos.aid = true ∧ ∃ a, cellAt m pos = some (.lf (.ref a l))

/-- Site `n` reborrows through the reference held at `pos`: it is a place behind that
reference, of the kind of the loan `rd` taken through `rp`, at `rd`'s address. -/
def PinSite (env : Env) (fr : Frame) (n : Nat) (rp rd : LoanR) (pos : Addr) : Prop :=
  ∃ si, env.site n = some si ∧ si.place.deref = true ∧ si.place.root < env.N ∧
    pos = fr.addr si.place.root si.place.pf ∧ rd.kind = si.kind ∧
    refTarget rp.addr si.place.qf = .ok rd.addr

/-- A member of a loan set pins the loan `rd`, taken through `rp`, at the holder `pos`: a
reborrow site of this frame, or a caller's pin on a cell outside this frame. -/
def PinW (env : Env) (fr : Frame) (ext : Ext) : Loan → LoanR → LoanR → Addr → Prop
  | .site n, rp, rd, pos => PinSite env fr n rp rd pos
  | .sym i, rp, rd, pos => ext.pin i rp rd pos ∧ pos.aid ∉ fr.la

/-- The loan `rd` lies inside a place a member of `W` witnesses, with a kind no stronger. -/
def CovW (env : Env) (fr : Frame) (ext : Ext) (W : Loan → Prop) (rd : LoanR) : Prop :=
  ∃ L k a pt, W L ∧ Wit env fr ext L k a pt ∧ Within rd.addr a ∧ (rd.kind = .mut → k = .mut)

/-- Every cell holding the `&mut` parent of `rd` is pinned by a member of `W`. -/
def PinOK (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (W : Loan → Prop) (rd : LoanR) : Prop :=
  ∀ p rp, rd.parent = some p → m.loans p = some rp → rp.kind = .mut →
    ∀ pos, RefAt m pos p → ∃ L, W L ∧ PinW env fr ext L rp rd pos

/-- Every edge of `p`'s chain stays inside its parent's target: the chain crosses into no
heap cell. -/
def Pure (m : Mem) (p : Nat) : Prop :=
  ∀ e ∈ chainOf m p, ∀ re q rq, m.loans e = some re → re.parent = some q → m.loans q = some rq →
    Within re.addr rq.addr

/-- One loan of a chain a value holds: active, witnessed by members of `W` or below a heap edge
(`borrow` and `borrow_mut` through a reference to a `PointsTo` token), and pinned by members of
`W`. -/
def ElOK (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (W : Loan → Prop) (d : Nat) : Prop :=
  ∃ rd, m.loans d = some rd ∧ rd.active = true ∧ (CovW env fr ext W rd ∨ ¬ Pure m d) ∧
    PinOK env fr ext m W rd

/-- Every loan of `l`'s chain is in force for `W`. -/
def ChainOK (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (W : Loan → Prop) (l : Nat) : Prop :=
  ∀ d ∈ chainOf m l, ElOK env fr ext m W d

/-- `a` with pointee `pt` is the place `a'` with pointee `pt'` (up to lifetimes: a site's
pointee is in its root's lifetimes, a reference's in its holder's), or a field of it. -/
def SubAt (adts : List AdtDecl) (a' : Addr) (pt' : Pointee) (a : Addr) (pt : Pointee) : Prop :=
  (a = a' ∧ pt.erase = pt'.erase) ∨ (a'.fld = none ∧ ∃ j f, a = { a' with fld := some j } ∧
    pt'.toTy.field adts j = some f ∧ (Ty.leaf f).toPointee = some pt)

/-- The loans of the references in a value. -/
def _root_.Borrowck.Sem.Val.loans : Val → List Nat
  | .lf (.ref _ l) => [l]
  | .con _ fs => fs.filterMap fun | .ref _ l => some l | _ => none
  | _ => []

/-- A mutable loan. -/
def MutL (m : Mem) (p : Nat) : Prop := ∃ r, m.loans p = some r ∧ r.kind = .mut

/-- Loan `p` has a valid heap edge below it: a child that is not inside `p`'s target. -/
def HeapKid (m : Mem) (p : Nat) : Prop :=
  ∃ d rd rp, m.loans d = some rd ∧ rd.parent = some p ∧ m.loans p = some rp ∧
    ¬ Within rd.addr rp.addr ∧ validLoan m d = true

/-- Each mutable loan is held by at most one cell, and a held loan exists. A held `&mut` loan
has no valid heap edge below it: `borrow_mut` takes its edge through a reference it consumes. -/
structure RefInv (m : Mem) : Prop where
  ex : ∀ pos l, RefAt m pos l → ∃ r, m.loans l = some r
  uniq : ∀ pos pos' l, RefAt m pos l → RefAt m pos' l → MutL m l → pos = pos'
  heap : ∀ pos p, RefAt m pos p → MutL m p → ¬ HeapKid m p

/-- No loan of the chains of `C` was taken through `p`. -/
def NoEdge (m : Mem) (C : Nat → Prop) (p : Nat) : Prop :=
  ∀ l, C l → ∀ e ∈ chainOf m l, ∀ re, m.loans e = some re → re.parent ≠ some p

/-- The top loan of a reference to `a` of pointee `pt`: a member of `W` witnesses `a` or the
place `a` is a field of, with a kind no weaker. -/
def TopWit (env : Env) (fr : Frame) (ext : Ext) (W : Loan → Prop) (k : RK) (a : Addr) (pt : Pointee) :
    Prop :=
  ∃ L k' a' pt', W L ∧ Wit env fr ext L k' a' pt' ∧ (k = .mut → k' = .mut) ∧ SubAt env.adts a' pt' a pt

/-- The top of a reference into the heap: a whole cell holding a number, below a heap edge. -/
def HeapTop (m : Mem) (l : Nat) (a : Addr) (pt : Pointee) : Prop :=
  pt = .base .int ∧ a.fld = none ∧ ¬ Pure m l

/-- A leaf value of a leaf type, whose lifetimes have loan sets `S`. -/
def LVOK (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (S : Lt → LSet) :
    Leaf → LV → Prop
  | .base b, v => BaseVal m.toks b v
  | .ref k lt pt, v => ∃ a l r, v = .ref a l ∧ m.loans l = some r ∧ r.active = true ∧ r.kind = k ∧
      r.addr = a ∧ ChainOK env fr ext m (· ∈ S lt) l ∧
      (TopWit env fr ext (· ∈ S lt) k a pt ∨ HeapTop m l a pt)

def ValOK (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (S : Lt → LSet) :
    Ty → Val → Prop
  | .leaf t, v => ∃ lv, v = .lf lv ∧ LVOK env fr ext m S t lv
  | .adt a args, v => ∃ tag fs d vr, env.adts[a]? = some d ∧ d.variants[tag]? = some vr ∧
      v = .con tag fs ∧ fs.length = vr.fields.length ∧
      ∀ i (h1 : i < vr.fields.length) (h2 : i < fs.length),
        LVOK env fr ext m S (vr.fields[i].subst args) fs[i]

/-- A loan taken through a parent loan: the parent is older, exists, is mutable if the child
is, and its target holds the child's, or (a heap edge: `borrow` and `borrow_mut` through a
reference to a `PointsTo` token) the child is on another allocation and the parent's chain has
no heap edge. -/
def ParentOK (m : Mem) (l : Nat) (r : LoanR) : Prop :=
  ∀ p, r.parent = some p → p < l ∧ ∃ rp, m.loans p = some rp ∧ (r.kind = .mut → rp.kind = .mut) ∧
    (Within r.addr rp.addr ∨ (r.addr.aid ≠ rp.addr.aid ∧ Pure m p))

/-- The loan table is a forest of Tree-Borrows-style loans: every loan's parent chain is well
formed, and two valid loans that overlap with one of them mutable are on one chain. -/
structure LoanTree (m : Mem) : Prop where
  wf : ∀ l r, m.loans l = some r → r.addr.aid < m.nextA ∧ ParentOK m l r
  tree : ∀ i j ri rj, i ≠ j → m.loans i = some ri → m.loans j = some rj → validLoan m i = true →
    validLoan m j = true → ri.addr.overlap rj.addr = true → (ri.kind = .mut ∨ rj.kind = .mut) →
    i ∈ chainOf m j ∨ j ∈ chainOf m i
  /-- A `&mut` loan with a valid heap edge below it has no other valid descendant on its own
  target: `borrow_mut` revoked them, and the loan is held nowhere after. -/
  heap : ∀ p rp, m.loans p = some rp → rp.kind = .mut → HeapKid m p →
    ∀ j rj, m.loans j = some rj → validLoan m j = true → p ∈ chainOf m j → j ≠ p →
      rj.addr.overlap rp.addr = false

/-- The child of a heap edge is off the storage `K` of every frame. -/
def HeapAid (K : List Nat) (m : Mem) : Prop :=
  ∀ d rd p rp, m.loans d = some rd → rd.parent = some p → m.loans p = some rp →
    ¬ Within rd.addr rp.addr → rd.addr.aid ∉ K

/-- Memory facts that do not mention the checker's state. -/
structure MemOK (env : Env) (fr : Frame) (m : Mem) : Prop where
  la_len : fr.la.length = env.N
  la_nodup : fr.la.Nodup
  la_alloc : ∀ x (h : x < fr.la.length), ∃ v, m.allocs fr.la[x] = some { live := true, cells := [v] }
  la_lt : ∀ x (h : x < fr.la.length), fr.la[x] < m.nextA
  allocs_fresh : ∀ aid, m.nextA ≤ aid → m.allocs aid = none
  loans_fresh : ∀ l, m.nextL ≤ l → m.loans l = none
  loans : LoanTree m
  haid : HeapAid fr.la m
  /-- An active root loan on a place of a local has an initialized target of the place's type. -/
  targets : ∀ l r, m.loans l = some r → r.active = true → r.parent = none → ∀ z (hz : z < fr.la.length),
    r.addr.aid = fr.la[z] → ∃ pi pt v, r.addr.idx = 0 ∧
      placeInfo env.adts env.locals { root := z, pf := r.addr.fld } = some pi ∧
      pi.ty.toPointee = some pt ∧ cellAt m r.addr = some v ∧
      PtVal env.adts pt v

/-- A reference leaf of a value of type `ty`: to `a` under loan `l`, of pointee `pt` (lifetimes in
the value's space). -/
def RefLeaf (adts : List AdtDecl) : Ty → Val → Pointee → Addr → Nat → Prop
  | .leaf (.ref _ _ p), v, pt, a, l => pt = p ∧ v = .lf (.ref a l)
  | .leaf _, _, _, _, _ => False
  | .adt b as, v, pt, a, l => ∃ (tag : Nat) (fs : List LV) (d : AdtDecl) (vr : Variant) (i : Nat) (k : RK) (lt : Lt) (p : Pointee),
      adts[b]? = some d ∧ d.variants[tag]? = some vr ∧ v = .con tag fs ∧
      vr.fields[i]? = some (Leaf.ref k lt p) ∧ pt = Pointee.subst as p ∧ fs[i]? = some (LV.ref a l)

/-- A value of record or sum `b` with arguments `as`, typed except at its token fields: those
are typed by the owner of the place that holds them. -/
def TgtVal (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (S : Lt → LSet) (b : Nat) (as : List Lt)
    (w : Val) : Prop :=
  ∃ tag fs d vr, env.adts[b]? = some d ∧ d.variants[tag]? = some vr ∧
    w = .con tag fs ∧ fs.length = vr.fields.length ∧
    ∀ i (h1 : i < vr.fields.length) (h2 : i < fs.length),
      (vr.fields[i].hasTok = true ∧ ∃ t, fs[i] = .tok t) ∨ LVOK env fr ext m S (vr.fields[i].subst as) fs[i]

/-- The value `w` of record or sum `b` with arguments `as` holds an active shared reference to the
record or sum `b'` with arguments `as'` at `a'`. -/
def ShrHop (adts : List AdtDecl) (m : Mem) (b : Nat) (as : List Lt) (w : Val) (b' : Nat) (as' : List Lt)
    (a' : Addr) : Prop :=
  ∃ l r, RefLeaf adts (.adt b as) w (.adt b' as') a' l ∧ m.loans l = some r ∧ r.active = true ∧
    r.addr = a' ∧ r.kind = .shr

/-- The record or sum `b'` with arguments `as'` at `a'` is reached from the one at `a` through
active shared references, at any depth (lifetimes in the space of the first). -/
inductive Below (adts : List AdtDecl) (m : Mem) (b : Nat) (as : List Lt) (a : Addr) :
    Nat → List Lt → Addr → Prop
  | refl : Below adts m b as a b as a
  | hop {b1 as1 a1 w b2 as2 a2} : Below adts m b as a b1 as1 a1 → cellAt m a1 = some w →
      ShrHop adts m b1 as1 w b2 as2 a2 → Below adts m b as a b2 as2 a2

/-- What the record or sum at `a` holds, and everything reached from it through shared
references, is typed in the loan sets `S`. -/
def DeepOK (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (S : Lt → LSet) (b : Nat) (as : List Lt)
    (a : Addr) : Prop :=
  ∀ b' as' a', Below env.adts m b as a b' as' a' → ∃ w, cellAt m a' = some w ∧ TgtVal env fr ext m S b' as' w

/-- What the references of a value point at, at every depth: the target of each active reference
to a record or sum is a value of the pointee type in the value's own loan sets, except at its
token fields, and so is everything reached from it through shared references. -/
def TgtOK (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (S : Lt → LSet) (ty : Ty) (v : Val) : Prop :=
  ∀ b as a l r, RefLeaf env.adts ty v (.adt b as) a l → m.loans l = some r → r.active = true →
    r.addr = a → DeepOK env fr ext m S b as a

/-- The checker's state has a holder per local, with at least its declared slots. -/
structure StWF (env : Env) (st : AState) : Prop where
  len : st.length = env.N
  slen : ∀ x, x < env.N → (env.local x).nslots ≤ (getH st x).slots.length

/-- One frame's invariant at a program point with live set `L` and abstract state `st`. -/
structure FInv (env : Env) (ext : Ext) (L : List Nat) (st : AState) (fr : Frame) (m : Mem) :
    Prop where
  mem : MemOK env fr m
  wf : StWF env st
  held : ∀ x, x < env.N → x ∈ L → (getH st x).init = .yes →
    ∃ v, cellAt m (fr.addr x none) = some v ∧
      ValOK env fr ext m (getH st x).set (env.local x).ty v
  /-- What a live, initialized local's references point at is typed in the local's sets. -/
  tgt : ∀ x, x < env.N → x ∈ L → (getH st x).init = .yes → ∀ v, cellAt m (fr.addr x none) = some v →
    TgtOK env fr ext m (getH st x).set (env.local x).ty v

/-- A loan held by the record or sum at `a` or by one reached from it through shared references. -/
def LoanBelow (adts : List AdtDecl) (m : Mem) (b : Nat) (as : List Lt) (a : Addr) (l : Nat) : Prop :=
  ∃ b' as' a' w, Below adts m b as a b' as' a' ∧ cellAt m a' = some w ∧ l ∈ w.loans

/-- A loan of the target of an active reference to a record or sum that the value `v` of type
`ty` holds, or of what that target reaches through shared references. -/
def TgtLoan (adts : List AdtDecl) (m : Mem) (ty : Ty) (v : Val) (l : Nat) : Prop :=
  ∃ b as a l0 r, RefLeaf adts ty v (.adt b as) a l0 ∧ m.loans l0 = some r ∧ r.active = true ∧
    r.addr = a ∧ LoanBelow adts m b as a l

/-- Loan `l` is held by a local of `L` that is initialized in `st`, or by the target of one of
its references. -/
def HeldIn (env : Env) (L : List Nat) (st : AState) (fr : Frame) (m : Mem) (l : Nat) : Prop :=
  ∃ x ∈ L, x < env.N ∧ (getH st x).init = .yes ∧ ∃ v, cellAt m (fr.addr x none) = some v ∧
    (l ∈ v.loans ∨ TgtLoan env.adts m (env.local x).ty v l)

/-- A suspended frame: its function, the meaning of its symbolic loans, the locals live
after the call it is waiting on, its abstract state there, and its storage. -/
structure SFrame where
  env : Env
  ext : Ext
  live : List Nat
  st : AState
  fr : Frame

/-- Each symbolic loan stands for sites of frames below. -/
def Ground (ext : Ext) (stk : List SFrame) : Prop :=
  (∀ i k a pt, ext.wit i k a pt → ∃ F ∈ stk, ∃ n, SiteWit F.env F.fr n k a pt) ∧
  ∀ i rp rd pos, ext.pin i rp rd pos → ∃ F ∈ stk, ∃ n, PinSite F.env F.fr n rp rd pos

def StackGround : List SFrame → Prop
  | [] => True
  | F :: stk => Ground F.ext stk ∧ StackGround stk

/-! Writes through `&mut`. A value written through a `&mut` is typed by the holder's loan sets for
the pointee's lifetimes; the target local is typed by its own. `InvW` relates the two. -/

/-- What the members of `S` witness and pin, members of `S'` (in another view) do too. -/
def WInc (env : Env) (fr : Frame) (ext : Ext) (S : LSet) (env' : Env) (fr' : Frame) (ext' : Ext)
    (S' : LSet) : Prop :=
  (∀ L ∈ S, ∀ k a pt, Wit env fr ext L k a pt → ∃ L' ∈ S', Wit env' fr' ext' L' k a pt) ∧
  (∀ L ∈ S, ∀ rp rd pos, PinW env fr ext L rp rd pos → ∃ L' ∈ S', PinW env' fr' ext' L' rp rd pos)

/-- A `&mut` leaf of a value of type `ty`: to `a` under loan `l`, of pointee `pt` (lifetimes in
the value's space). -/
def MutAt (adts : List AdtDecl) : Ty → Val → Pointee → Addr → Nat → Prop
  | .leaf (.ref .mut _ p), v, pt, a, l => pt = p ∧ v = .lf (.ref a l)
  | .leaf _, _, _, _, _ => False
  | .adt b as, v, pt, a, l => ∃ (tag : Nat) (fs : List LV) (d : AdtDecl) (vr : Variant) (i : Nat) (lt : Lt) (p : Pointee), adts[b]? = some d ∧ d.variants[tag]? = some vr ∧
      v = .con tag fs ∧ vr.fields[i]? = some (Leaf.ref .mut lt p) ∧ pt = Pointee.subst as p ∧ fs[i]? = some (LV.ref a l)

/-- Each active `&mut` leaf of a value to a live, initialized local `z` of a frame of `Fs`: the
value's set for each pointee lifetime is witnessed by `z`'s set at the same position, and the
other way round at an invariant slot of `z`. -/
def ValW (Fs : List SFrame) (m : Mem) (env : Env) (fr : Frame) (ext : Ext) (S : Lt → LSet) (ty : Ty)
    (v : Val) : Prop :=
  ∀ pt a l r, MutAt env.adts ty v pt a l → m.loans l = some r → r.active = true → r.addr = a →
  ∀ Z ∈ Fs, ∀ z, z < Z.fr.la.length → a = Z.fr.addr z none → z ∈ Z.live → (getH Z.st z).init = .yes →
  ∀ (i : Nat) lh lz, pt.lts[i]? = some lh → (Z.env.local z).ty.lts[i]? = some lz →
    WInc env fr ext (S lh) Z.env Z.fr Z.ext ((getH Z.st z).set lz) ∧
    ∀ j, lz = .v j → (Z.env.local z).ty.slotInv Z.env.adts j = true →
      WInc Z.env Z.fr Z.ext ((getH Z.st z).set lz) env fr ext (S lh)

/-- Every live, initialized local of every frame satisfies `ValW`. -/
def InvW (Fs : List SFrame) (m : Mem) : Prop :=
  ∀ H ∈ Fs, ∀ h, h < H.env.N → h ∈ H.live → (getH H.st h).init = .yes → ∀ v,
    cellAt m (H.fr.addr h none) = some v →
    ValW Fs m H.env H.fr H.ext (getH H.st h).set (H.env.local h).ty v

/-- Each active `&mut` leaf of a value to a record or sum, against each live, initialized local
of `Fs` holding an active `&mut` leaf whose loan is a strict ancestor on the leaf's chain: the
ancestor's pointee is the same record or sum, and the value's set for each pointee lifetime is
witnessed by the ancestor's set at the same position. A value written through the leaf is then
typed for the ancestor too. -/
def ValB (Fs : List SFrame) (m : Mem) (env : Env) (fr : Frame) (ext : Ext) (S : Lt → LSet) (ty : Ty)
    (v : Val) : Prop :=
  ∀ b as a l r, MutAt env.adts ty v (.adt b as) a l → m.loans l = some r → r.active = true → r.addr = a →
  ∀ G ∈ Fs, ∀ y, y < G.env.N → y ∈ G.live → (getH G.st y).init = .yes → ∀ vy,
    cellAt m (G.fr.addr y none) = some vy →
  ∀ pt' a' q rq, MutAt G.env.adts (G.env.local y).ty vy pt' a' q → m.loans q = some rq →
    rq.active = true → rq.addr = a' → q ∈ chainOf m l → q ≠ l →
  ∃ as', pt' = .adt b as' ∧ ∀ μ : Lt,
    WInc env fr ext (S (μ.subst as)) G.env G.fr G.ext ((getH G.st y).set (μ.subst as'))

/-- Every live, initialized local of every frame satisfies `ValB`. -/
def InvB (Fs : List SFrame) (m : Mem) : Prop :=
  ∀ H ∈ Fs, ∀ h, h < H.env.N → h ∈ H.live → (getH H.st h).init = .yes → ∀ v,
    cellAt m (H.fr.addr h none) = some v →
    ValB Fs m H.env H.fr H.ext (getH H.st h).set (H.env.local h).ty v

/-- The storage of every frame. -/
def allLa (fr : Frame) (stk : List SFrame) : List Nat := fr.la ++ (stk.map fun F => F.fr.la).flatten

/-! Tokens. The token invariant is physical: it speaks of the cells of the frames' storage and
the token table, not of the checker's states. -/

/-- The tokens a cell of allocation `aid` holds are distinct, alive, and record `aid` as their
home. -/
def HomeOK (tk : Toks) (aid : Nat) (v : Val) : Prop :=
  v.toks.Nodup ∧ ∀ t ∈ v.toks, ∃ r, tk t = some r ∧ r.home = aid ∧ r.alive = true

/-- An allocation whose cells hold what they hold: frame storage, or a live allocation. -/
def Holds (K : List Nat) (m : Mem) (aid : Nat) : Prop := aid ∈ K ∨ isLive m aid = true

/-- Token `t` sits in a cell of frame storage or of the live heap. -/
def InCells (K : List Nat) (m : Mem) (t : Nat) : Prop :=
  ∃ aid, Holds K m aid ∧ ∃ al, m.allocs aid = some al ∧ ∃ v ∈ al.cells, t ∈ v.toks

/-- An owner or an `AllocationToken`: the permission for the allocation as a whole. -/
def Whole (k : TK) : Prop := k = .owner ∨ k = .atok

/-- A `PointsTo` or `PointsToRange` token: the permission for a run of cells. -/
def Part (k : TK) : Prop := k = .pt ∨ k = .range

/-- A handle of a counted allocation. -/
def Handle (k : TK) : Prop := k = .counted ∨ k = .node

@[simp] theorem handle_iff {k : TK} : Handle k ↔ k = .counted ∨ k = .node := Iff.rfl

/-- The token table against the storage `K` of every frame: a token in a cell of `K` or of the
live heap is homed there (so two cells never hold one token); tokens beyond `nextT` are unused; a live token's
allocation is not frame storage, and when the token is an owner or an `AllocationToken`, the
allocation is live and no other live owner or `AllocationToken` names it. -/
structure TokBase (K : List Nat) (m : Mem) : Prop where
  homes : ∀ aid, Holds K m aid → ∀ al, m.allocs aid = some al → ∀ v ∈ al.cells, HomeOK m.toks aid v
  fresh : ∀ t, m.nextT ≤ t → m.toks t = none
  aid : ∀ t r, m.toks t = some r → r.alive = true → r.aid < m.nextA ∧ r.aid ∉ K
  live : ∀ t r, m.toks t = some r → r.alive = true → Whole r.kind → isLive m r.aid = true
  uniq : ∀ t t' r r', m.toks t = some r → m.toks t' = some r' → r.alive = true → r'.alive = true →
    Whole r.kind → Whole r'.kind → r.aid = r'.aid → t = t'

/-- Token `t` is in the table and alive, with record `r`. -/
def Live (tk : Toks) (t : Nat) (r : TokR) : Prop := tk t = some r ∧ r.alive = true

/-- The cell intervals of the live parts (`PointsTo` and `PointsToRange` tokens): each is
ordered, two on one allocation are disjoint or one is empty, and a nonempty one lies inside
the allocation's live `AllocationToken`. So a live owner excludes nonempty parts, and a
nonempty part names a live allocation. -/
structure Ivl (tk : Toks) : Prop where
  le : ∀ t r, Live tk t r → Part r.kind → r.lo ≤ r.hi
  disj : ∀ t t' r r', Live tk t r → Live tk t' r' → t ≠ t' → Part r.kind → Part r'.kind →
    r.aid = r'.aid → r.hi ≤ r'.lo ∨ r'.hi ≤ r.lo ∨ r.hi ≤ r.lo ∨ r'.hi ≤ r'.lo
  cover : ∀ t r, Live tk t r → Part r.kind → r.lo < r.hi →
    ∃ w rw, Live tk w rw ∧ rw.kind = .atok ∧ rw.aid = r.aid ∧ r.hi ≤ rw.hi
  /-- A `PointsTo` token names one cell. -/
  pt : ∀ t r, Live tk t r → r.kind = .pt → r.lo < r.hi

/-- `v` is a node in a cell of `aid`, whose live tokens are all nodes. -/
def NodeIn (tk : Toks) (aid : Nat) (v : Val) : Prop :=
  (∃ t r, v = .lf (.tok t) ∧ tk t = some r ∧ r.kind = .node) ∧
    ∀ t r, Live tk t r → r.aid = aid → r.kind = .node

/-- A live allocation that is not frame storage (the heap) holds numbers, uninitialized
cells, and nodes, the last only in a node's own allocation. -/
def HeapCells (K : List Nat) (m : Mem) : Prop :=
  ∀ aid, aid ∉ K → isLive m aid = true → ∀ al, m.allocs aid = some al →
    ∀ v ∈ al.cells, v = .uninit ∨ (∃ n, v = .lf (.int n)) ∨ NodeIn m.toks aid v

/-- A live handle of a counted allocation names the second cell of a live allocation of two
cells, the count and the value. Every live token of that allocation is a handle of its kind, and they are
no more than the count: so the allocation is not freed while one is left. The count is exact
except inside an operation, but safety needs only this side. -/
def Counts (m : Mem) : Prop :=
  ∀ t r, Live m.toks t r → Handle r.kind → r.lo = 1 ∧ ∃ (ts : List Nat) (n : Int) (x : LV),
    (∀ t' r', Live m.toks t' r' → r'.aid = r.aid → r'.kind = r.kind ∧ t' ∈ ts) ∧
    (ts.length : Int) ≤ n ∧ m.allocs r.aid = some { live := true, cells := [.lf (.int n), .lf x] } ∧
    (r.kind = .counted → ∃ i, x = .int i)

/-- The token invariant: the table against the storage, the parts' intervals, the heap's cells,
and the counts. -/
structure TokInv (K : List Nat) (m : Mem) : Prop extends TokBase K m where
  ivl : Ivl m.toks
  heap : HeapCells K m
  counts : Counts m

/-- Tokens in flight (in values being moved): distinct, and in no cell of `K` or of
the live heap. -/
def Flight (K : List Nat) (m : Mem) (ts : List Nat) : Prop := ts.Nodup ∧ ∀ t ∈ ts, ¬ InCells K m t

/-- The tokens a heap edge of kind `k` is taken through: a `PointsTo`, or a counted handle when
the edge is shared. -/
def EdgeTok (tk : TK) (k : RK) : Prop := tk = .pt ∨ (tk = .counted ∧ k = .shr)

/-- A valid heap edge whose parent's cell is live: the parent's cell holds a live `PointsTo`
token or counted handle, the child's target is the token's cell, and that cell holds a number. -/
def HeapInv (m : Mem) : Prop :=
  ∀ d rd p rp, m.loans d = some rd → rd.parent = some p → m.loans p = some rp →
    ¬ Within rd.addr rp.addr → validLoan m d = true → isLive m rp.addr.aid = true →
    ∃ t tr, cellAt m rp.addr = some (.lf (.tok t)) ∧ Live m.toks t tr ∧ EdgeTok tr.kind rd.kind ∧
      rd.addr = { aid := tr.aid, idx := tr.lo, fld := none } ∧ ∃ n, cellAt m rd.addr = some (.lf (.int n))

/-- The meanings of the lifetime parameters respect the outlives bounds: a lifetime that
outlives `'a` stands for no more than `'a` does. -/
def ExtOutl (ext : Ext) (sig : Sig) : Prop :=
  ∀ a, a < sig.nlts → ∀ i ∈ upClosure sig a,
    (∀ k addr pt, ext.wit i k addr pt → ext.wit a k addr pt) ∧
    (∀ rp rd pos, ext.pin i rp rd pos → ext.pin a rp rd pos)

/-- The invariant of a running frame with the suspended frames `stk` below it. -/
structure Inv (env : Env) (ext : Ext) (stk : List SFrame) (L : List Nat) (st : AState)
    (fr : Frame) (m : Mem) : Prop extends FInv env ext L st fr m where
  outer : ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m
  las : (allLa fr stk).Nodup
  ground : Ground ext stk
  sground : StackGround stk
  adts : ∀ F ∈ stk, F.env.adts = env.adts
  tok : TokInv (allLa fr stk) m
  refs : RefInv m
  hinv : HeapInv m
  w : InvW (⟨env, ext, L, st, fr⟩ :: stk) m
  b : InvB (⟨env, ext, L, st, fr⟩ :: stk) m
  outl : ExtOutl ext env.fn.sig

/-! The abstract order: a weaker state promises less. -/

def Weaker (env : Env) (st st' : AState) : Prop :=
  ∀ x, x < env.N → ((getH st' x).init = .yes → (getH st x).init = .yes) ∧
    ∀ lt L, L ∈ (getH st x).set lt → L ∈ (getH st' x).set lt

end Borrowck.Proof
