import Borrowck.Proof.Tokens

/-! Operands: the checker's view, and reading them in the semantics. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-! Reading the checker back. -/

theorem requireInit_ok {st : AState} {x : Nat} {u} (h : requireInit env st x = .ok u) :
    (getH st x).init = .yes := by
  unfold requireInit at h
  split at h <;> simp_all

theorem pinfo_ok {p : Place} {pi} (h : pinfo env p = .ok pi) :
    placeInfo env.adts env.locals p = some pi := by
  unfold pinfo at h
  split at h <;> simp_all

theorem checkAccess_ok {st live p ak u} (h : checkAccess env st live p ak = .ok u) :
    accessOK env st live p ak = true := by
  unfold checkAccess at h
  split at h
  · assumption
  · dsimp only at h
    split at h <;> simp at h

theorem evalOperand_copy {st live p av st1}
    (h : Borrowck.evalOperand env st live (.copy p) = .ok (av, st1)) :
    (getH st p.root).init = .yes ∧ ∃ pi, placeInfo env.adts env.locals p = some pi ∧
      pi.ty.isCopy env.adts = true ∧ accessOK env st live p .read = true ∧
      av = { ty := pi.ty, env := (getH st p.root).slots } ∧ st1 = st := by
  simp only [Borrowck.evalOperand, ex_bind_ok] at h
  obtain ⟨u, hi, pi, hpi, h⟩ := h
  split at h
  · simp at h
  · rename_i hc
    simp only [ex_bind_ok, ex_pure_ok, Prod.mk.injEq] at h
    obtain ⟨u', ha, rfl, rfl⟩ := h
    exact ⟨requireInit_ok hi, pi, pinfo_ok hpi, by simpa using hc, checkAccess_ok ha, rfl, rfl⟩

theorem evalOperand_move {st live x av st1}
    (h : Borrowck.evalOperand env st live (.move x) = .ok (av, st1)) :
    (getH st x).init = .yes ∧ accessOK env st live { root := x } .move = true ∧
      av = { ty := (env.local x).ty, env := (getH st x).slots } ∧
      st1 = setH st x { getH st x with init := .no } := by
  simp only [Borrowck.evalOperand, ex_bind_ok, ex_pure_ok, Prod.mk.injEq] at h
  obtain ⟨u, hi, u', ha, rfl, rfl⟩ := h
  exact ⟨requireInit_ok hi, checkAccess_ok ha, rfl, rfl⟩

theorem evalOperand_const {st live n av st1}
    (h : Borrowck.evalOperand env st live (.const n) = .ok (av, st1)) :
    av = { ty := tInt, env := [] } ∧ st1 = st := by
  simp only [Borrowck.evalOperand, ex_pure_ok, Prod.mk.injEq] at h
  exact ⟨h.1.symm, h.2.symm⟩

/-! Abstract states. -/

@[simp] theorem getH_setH_same {st : AState} {x : Nat} {h : Holder} (hx : x < st.length) :
    getH (setH st x h) x = h := by
  simp [getH, setH, List.getD_eq_getElem?_getD, hx]

@[simp] theorem getH_setH_other {st : AState} {x y : Nat} {h : Holder} (hxy : y ≠ x) :
    getH (setH st x h) y = getH st y := by
  simp [getH, setH, List.getD_eq_getElem?_getD, List.getElem?_set, Ne.symm hxy]

@[simp] theorem setH_length {st : AState} {x : Nat} {h : Holder} : (setH st x h).length = st.length := by
  simp [setH]

/-- Two states with the same loan sets everywhere. -/
def SameSlots (st st' : AState) : Prop := ∀ x, (getH st' x).slots = (getH st x).slots

theorem StWF.same {st st'} (hw : StWF env st) (hl : st'.length = st.length)
    (hs : SameSlots st st') : StWF env st' where
  len := hl.trans hw.len
  slen := fun x hx => by rw [hs x]; exact hw.slen x hx

theorem SameSlots.refl (st : AState) : SameSlots st st := fun _ => rfl

theorem SameSlots.trans {a b c : AState} (h1 : SameSlots a b) (h2 : SameSlots b c) : SameSlots a c :=
  fun x => (h2 x).trans (h1 x)

theorem sameSlots_setInit {st : AState} {x : Nat} {i : Init} :
    SameSlots st (setH st x { getH st x with init := i }) := by
  intro y
  by_cases hy : y = x
  · subst hy
    by_cases hx : y < st.length
    · simp [hx]
    · simp [getH, setH, List.getD_eq_getElem?_getD, hx]
  · simp [hy]

theorem Covd.same {st st' live n} (hs : SameSlots st st') (h : Covd st live n) : Covd st' live n := by
  obtain ⟨y, hy, s, hsl, hn⟩ := h
  exact ⟨y, hy, s, by rw [hs]; exact hsl, hn⟩

theorem KeepFor.same {C C' : Nat → Prop} {m m'} (hk : KeepFor env fr ext C m m')
    (hc : ∀ n, C' n → C n) : KeepFor env fr ext C' m m' := hk.weaken hc

/-! Reading cells. -/

theorem readCell_ok {m : Mem} {a : Addr} {v : Val} (h : cellAt m a = some v) (hv : v ≠ .uninit) :
    readCell m a = .ok v := by
  unfold readCell; rw [h]
  cases v <;> first | rfl | exact absurd rfl hv

theorem PtVal_ne_uninit {adts pt v} (h : PtVal adts pt v) : v ≠ .uninit := by
  cases pt with
  | base b => obtain ⟨_, rfl, -⟩ := h; simp
  | adt a as => obtain ⟨_, _, _, _, _, _, rfl, _⟩ := h; simp

theorem ValOK_ne_uninit {m S t v} (h : ValOK env fr ext m S t v) : v ≠ .uninit := by
  cases t with
  | leaf l => obtain ⟨_, rfl, _⟩ := h; simp
  | adt a as => obtain ⟨_, _, _, _, _, _, rfl, _⟩ := h; simp

theorem ValOK_of_PtVal {m S} {pt : Pointee} {v : Val}
    (hn : pt.toTy.hasTok env.adts = false) (hnr : pt.toTy.hasRef env.adts = false) (h : PtVal env.adts pt v) : ValOK env fr ext m S pt.toTy v := by
  cases pt with
  | base b =>
    obtain ⟨lv, rfl, h⟩ := h
    exact ⟨lv, rfl, BaseVal_of_shape h hn⟩
  | adt a as =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := h
    refine ⟨tag, fs, d, vr, h1, h2, rfl, h4, fun i hi1 hi2 => ?_⟩
    have hmem := mem_adtFields h1 (List.mem_of_getElem? h2) (List.getElem_mem hi1)
    have hp := h5 i hi1 hi2
    cases hg : vr.fields[i] with
    | base b =>
      rw [hg] at hp hmem
      simp only [Pointee.toTy, Ty.hasTok, List.any_eq_false] at hn
      exact BaseVal_of_shape hp (by simpa [Leaf.hasTok] using hn _ hmem)
    | ref k l p =>
      rw [hg] at hmem
      simp only [Pointee.toTy, Ty.hasRef, List.any_eq_false] at hnr
      exact absurd rfl (hnr _ hmem)

/-- The local's cell. -/
theorem local_alloc {m : Mem} (hm : MemOK env fr m) {x : Nat} (hx : x < env.N) :
    ∃ v, m.allocs (fr.addr x none).aid = some { live := true, cells := [v] } := by
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  rw [addr_aid hx']
  exact hm.la_alloc x hx'

theorem addr_aid_pf {x : Nat} {pf pf' : Option Nat} : (fr.addr x pf).aid = (fr.addr x pf').aid := rfl

/-- After the owner overwrites a whole local, no active root loan is on it. -/
theorem no_active_after_overwrite {m : Mem} (hm : MemOK env fr m) {x : Nat} (hx : x < env.N) :
    ∀ l r, (revoke m none (fr.addr x none) true).loans l = some r → r.active = true →
      r.parent = none → r.addr.aid ≠ (fr.addr x none).aid := by
  intro l r h hact hroot haid
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  rw [revoke_loans] at h
  cases h0 : m.loans l with
  | none => simp [h0] at h
  | some r0 =>
    simp only [h0, Option.map_some, Option.some.injEq] at h
    split at h
    · subst h; simp at hact
    · rename_i hrv
      subst h
      apply hrv
      rw [addr_aid hx'] at haid
      obtain ⟨pi, pt, v, hidx, -⟩ := hm.targets l r0 h0 hact hroot x hx' haid
      simp [revokes, hact, Addr.overlap, Frame.addr, ovlF, haid, hidx, addr_aid hx',
        List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx']

/-- Replacing a local's whole cell keeps the memory facts when no active root loan is on it. -/
theorem MemOK.store_whole {m : Mem} (hm : MemOK env fr m) {x : Nat} (hx : x < env.N) {v : Val}
    (hno : ∀ l r, m.loans l = some r → r.active = true → r.parent = none →
      r.addr.aid ≠ (fr.addr x none).aid) :
    MemOK env fr { m with allocs := upd m.allocs (fr.addr x none).aid (some { live := true, cells := [v] }) } where
  la_len := hm.la_len
  la_nodup := hm.la_nodup
  la_alloc := by
    intro y hy
    by_cases hxy : fr.la[y] = (fr.addr x none).aid
    · exact ⟨v, by simp [hxy]⟩
    · simp only [upd_other _ _ hxy]; exact hm.la_alloc y hy
  la_lt := hm.la_lt
  allocs_fresh := by
    intro aid ha
    have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
    have : aid ≠ (fr.addr x none).aid := by
      rw [addr_aid hx']; have := hm.la_lt x hx'; simp at ha; omega
    simp only [upd_other _ _ this]; exact hm.allocs_fresh aid ha
  loans_fresh := hm.loans_fresh
  loans := hm.loans.congr rfl (Nat.le_refl _)
  haid := hm.haid
  targets := by
    intro l r h hact hroot z hz hza
    have hne := hno l r h hact hroot
    rw [cellAt_other hne]
    exact hm.targets l r h hact hroot z hz hza

end Borrowck.Proof

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem FInv.anti {L live st m} (hI : FInv env ext L st fr m) (hl : ∀ x ∈ live, x ∈ L) :
    FInv env ext live st fr m where
  mem := hI.mem
  wf := hI.wf
  held := fun x hx hxl hy => hI.held x hx (hl x hxl) hy
  tgt := fun x hx hxl hy => hI.tgt x hx (hl x hxl) hy

theorem Inv.anti {stk L live st m} (hI : Inv env ext stk L st fr m) (hl : ∀ x ∈ live, x ∈ L) :
    Inv env ext stk live st fr m :=
  { hI with toFInv := hI.toFInv.anti hl, w := hI.w.anti hl, b := hI.b.anti hl }

theorem placeInfo_qf {adts locals} {p : Place} {pi} (h : placeInfo adts locals p = some pi)
    (hd : p.deref = false) : p.qf = none := by
  cases hq : p.qf with
  | none => rfl
  | some j =>
    exfalso
    simp only [placeInfo, hd, hq, Option.bind_eq_bind] at h
    cases hl : locals[p.root]? with
    | none => simp [hl] at h
    | some loc =>
      cases hpf : p.pf with
      | none => simp [hl, hpf] at h
      | some i =>
        cases hf : loc.ty.field adts i <;> simp [hl, hpf, hf] at h

theorem place_eq_local {p : Place} (hd : p.deref = false) (hq : p.qf = none) :
    p = { root := p.root, pf := p.pf } := by
  cases p; simp_all

theorem placeInfo_deref {adts locals} {p : Place} {pi} (h : placeInfo adts locals p = some pi)
    (hd : p.deref = true) :
    ∃ loc k l pt, locals[p.root]? = some loc ∧
      ((p.pf = none ∧ loc.ty = .leaf (.ref k l pt)) ∨
       (∃ i, p.pf = some i ∧ loc.ty.field adts i = some (.ref k l pt))) ∧
      pi.derefKind = some k ∧ pi.derefLt = l ∧
      ((p.qf = none ∧ pi.ty = pt.toTy) ∨
       (∃ j f, p.qf = some j ∧ pt.toTy.field adts j = some f ∧ pi.ty = .leaf f)) := by
  simp only [placeInfo, hd, Option.bind_eq_bind, ite_true] at h
  cases hl : locals[p.root]? with
  | none => simp [hl] at h
  | some loc =>
    simp only [hl, Option.bind_some] at h
    cases hpf : p.pf with
    | none =>
      simp only [hpf] at h
      split at h
      · rename_i k l pt hty
        refine ⟨loc, k, l, pt, rfl, Or.inl ⟨rfl, hty⟩, ?_⟩
        cases hq : p.qf with
        | none =>
          simp [hq] at h; subst h; exact ⟨rfl, rfl, Or.inl ⟨rfl, rfl⟩⟩
        | some j =>
          cases hf : pt.toTy.field adts j with
          | none => simp [hq, hf] at h
          | some f =>
            simp [hq, hf] at h; subst h; exact ⟨rfl, rfl, Or.inr ⟨j, f, rfl, hf, rfl⟩⟩
      · simp at h
    | some i =>
      simp only [hpf] at h
      cases hf0 : loc.ty.field adts i with
      | none => simp [hf0] at h
      | some f0 =>
        simp only [hf0, Option.map_some, Option.bind_some] at h
        split at h
        · rename_i k l pt hty
          simp only [Ty.leaf.injEq] at hty
          subst hty
          refine ⟨loc, k, l, pt, rfl, Or.inr ⟨i, rfl, hf0⟩, ?_⟩
          cases hq : p.qf with
          | none =>
            simp [hq] at h; subst h; exact ⟨rfl, rfl, Or.inl ⟨rfl, rfl⟩⟩
          | some j =>
            cases hf : pt.toTy.field adts j with
            | none => simp [hq, hf] at h
            | some f =>
              simp [hq, hf] at h; subst h; exact ⟨rfl, rfl, Or.inr ⟨j, f, rfl, hf, rfl⟩⟩
        · simp at h

/-- The value at a place of a local holding a well-typed value. -/
theorem place_value {m : Mem} {x : Nat} {pf : Option Nat} {pi : PlaceInfo} {M S} {v : Val}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v] })
    (hv : ValOK env fr ext M S (env.local x).ty v)
    (hpi : placeInfo env.adts env.locals { root := x, pf } = some pi) :
    ∃ w, cellAt m (fr.addr x pf) = some w ∧ ValOK env fr ext M S pi.ty w := by
  obtain ⟨loc, hloc, hcase⟩ := placeInfo_local hpi
  rw [local_eq hloc] at hv
  simp only [Frame.addr] at hal ⊢
  rcases hcase with ⟨rfl, hty⟩ | ⟨i, f, rfl, hf, hty⟩
  · rw [hty]; exact ⟨v, cellAt_one_none hal, hv⟩
  · rw [hty]
    cases hlt : loc.ty with
    | leaf t => rw [hlt] at hf; simp [Ty.field] at hf
    | adt a args =>
      rw [hlt] at hf hv
      obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
      obtain ⟨tag, fs, d', vr', h1, h2, h3, h4, h5⟩ := hv
      rw [hd] at h1; cases h1
      rw [hvr] at h2
      have htag : tag = 0 := by
        cases tag with
        | zero => rfl
        | succ n => simp at h2
      subst htag
      simp at h2; subst h2
      obtain ⟨hi, rfl⟩ := List.getElem?_eq_some_iff.mp hg
      have hf' := h5 i hi (h4 ▸ hi)
      rw [← hfg] at hf'
      rw [h3] at hal
      refine ⟨.lf fs[i], ?_, fs[i], rfl, hf'⟩
      rw [cellAt_one_con hal]
      simp [List.getElem?_eq_getElem (h4 ▸ hi : i < fs.length)]

/-- The reference held at a place of a local. -/
theorem holder_cell {m : Mem} {x : Nat} {pf : Option Nat} {k l pt} {M S} {v : Val}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v] })
    (hv : ValOK env fr ext M S (env.local x).ty v)
    (hty : (pf = none ∧ (env.local x).ty = .leaf (.ref k l pt)) ∨
      (∃ i, pf = some i ∧ (env.local x).ty.field env.adts i = some (.ref k l pt))) :
    ∃ a l0, cellAt m (fr.addr x pf) = some (.lf (.ref a l0)) ∧
      LVOK env fr ext M S (.ref k l pt) (.ref a l0) := by
  simp only [Frame.addr] at hal ⊢
  rcases hty with ⟨rfl, hty⟩ | ⟨i, rfl, hf⟩
  · rw [hty] at hv
    obtain ⟨lv, rfl, hlv⟩ := hv
    obtain ⟨a, l0, r, rfl, -⟩ := id hlv
    exact ⟨a, l0, cellAt_one_none hal, hlv⟩
  · cases hlt : (env.local x).ty with
    | leaf t => rw [hlt] at hf; simp [Ty.field] at hf
    | adt a args =>
      rw [hlt] at hf hv
      obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
      obtain ⟨tag, fs, d', vr', h1, h2, h3, h4, h5⟩ := hv
      rw [hd] at h1; cases h1
      rw [hvr] at h2
      have htag : tag = 0 := by
        cases tag with
        | zero => rfl
        | succ n => simp at h2
      subst htag
      simp at h2; subst h2
      obtain ⟨hi, rfl⟩ := List.getElem?_eq_some_iff.mp hg
      have hf' := h5 i hi (h4 ▸ hi)
      rw [← hfg] at hf'
      obtain ⟨a', l0, r, hfs, -⟩ := id hf'
      rw [hfs] at hf'
      rw [h3] at hal
      refine ⟨a', l0, ?_, hf'⟩
      rw [cellAt_one_con hal]
      simp [List.getElem?_eq_getElem (h4 ▸ hi : i < fs.length), hfs]

/-- Where a reference's target is: a place of this frame's local `z`. -/
def TopLoc (env : Env) (fr : Frame) (a : Addr) (pt : Pointee) : Prop :=
  ∃ z pi pt0, z < env.N ∧ a = fr.addr z a.fld ∧ a.idx = 0 ∧
    placeInfo env.adts env.locals { root := z, pf := a.fld } = some pi ∧ pi.ty.toPointee = some pt0 ∧
    pt0.erase = pt.erase

theorem SiteWit.loc {n k a pt} (h : SiteWit env fr n k a pt) : TopLoc env fr a pt := by
  obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, haddr⟩ := h
  have hq := placeInfo_qf hpi hd
  have hplace : ({ root := si.place.root, pf := a.fld } : Place) = si.place := by
    rw [haddr]; exact (place_eq_local hd hq).symm
  refine ⟨si.place.root, pi, pt, hroot, by rw [haddr]; rfl, by rw [haddr]; rfl, by rw [hplace]; exact hpi, hpt, rfl⟩

theorem TopLoc.target {m : Mem} (hm : MemOK env fr m) {a pt l r} (h : TopLoc env fr a pt)
    (hl : m.loans l = some r) (hact : r.active = true) (hroot : r.parent = none) (hadr : r.addr = a) :
    ∃ w, cellAt m a = some w ∧ PtVal env.adts pt w ∧ isLive m a.aid = true := by
  obtain ⟨z, pi, pt0, hz, hza, hidx, hpi, hpt, hpe⟩ := h
  have hz' : z < fr.la.length := by rw [hm.la_len]; exact hz
  have hza' : r.addr.aid = fr.la[z] := by rw [hadr, hza, addr_aid hz']
  obtain ⟨pi', pt', w, -, hpi', hpt', hw, hpw⟩ := hm.targets l r hl hact hroot z hz' hza'
  rw [hadr] at hpi' hw
  rw [hpi] at hpi'; cases hpi'
  rw [hpt] at hpt'; cases hpt'
  refine ⟨w, hw, PtVal_erase hpe.symm hpw, ?_⟩
  obtain ⟨v, hv⟩ := hm.la_alloc _ hz'
  rw [hza, addr_aid hz']; simp [isLive, hv]

theorem cellAt_field_of_whole {m : Mem} {a : Addr} {t : Nat} {fs : List LV} {j : Nat}
    (ha : a.fld = none) (h : cellAt m a = some (.con t fs)) :
    cellAt m { a with fld := some j } = (fs[j]?).map Val.lf := by
  simp only [cellAt, ha, Option.bind_eq_bind] at h ⊢
  cases hal : m.allocs a.aid with
  | none => simp [hal] at h
  | some al =>
    cases hc : al.cells[a.idx]? with
    | none => simp [hal, hc] at h
    | some c => simp [hal, hc] at h ⊢; subst h; rfl


theorem Ty.toPointee_toTy {t : Ty} {pt : Pointee} (h : t.toPointee = some pt) : pt.toTy = t := by
  cases t with
  | leaf l => cases l <;> simp [Ty.toPointee] at h; subst h; rfl
  | adt a as => simp [Ty.toPointee] at h; subst h; rfl

/-- A field of a place of a local whose pointee is `pt'`. -/
theorem TopLoc.sub {a' a : Addr} {pt' pt : Pointee} (h : TopLoc env fr a' pt')
    (hs : SubAt env.adts a' pt' a pt) : TopLoc env fr a pt := by
  rcases hs with ⟨rfl, he⟩ | ⟨hn, j, f, rfl, hf, hpt⟩
  · obtain ⟨z, pi, pt0, h1, h2, h3, h4, h5, h6⟩ := h
    exact ⟨z, pi, pt0, h1, h2, h3, h4, h5, h6.trans he.symm⟩
  obtain ⟨z, pi, pt0, hz, hza, hidx, hpi, hpt', hpe⟩ := h
  rw [hn] at hpi
  obtain ⟨loc, hloc, ⟨-, hty⟩ | ⟨i, g, hi, -⟩⟩ := placeInfo_local hpi
  · -- the field of the erased pointee is the field of the place's pointee
    have hf' : ∃ f', pt0.toTy.field env.adts j = some f' ∧ (Ty.leaf f').toPointee = some pt := by
      cases pt' with
      | base b => simp [Pointee.toTy, Ty.field] at hf
      | adt c as =>
        cases pt0 with
        | base b => simp [Pointee.erase] at hpe
        | adt c' as' =>
          simp only [Pointee.erase, Pointee.adt.injEq] at hpe
          obtain ⟨rfl, -⟩ := hpe
          obtain ⟨d, vr, g, hd, hvr, hg, rfl⟩ := field_some hf
          refine ⟨g.subst as', ?_, ?_⟩
          · obtain ⟨nm, np, vs⟩ := d; simp only at hvr; subst hvr
            simp [Pointee.toTy, Ty.field, fieldLeaf, recordFields, hd, hg]
          · cases g with
            | base b => simpa [Leaf.subst, Ty.toPointee] using hpt
            | ref k l p => simp [Leaf.subst, Ty.toPointee] at hpt
    obtain ⟨f', hf', hpt⟩ := hf'
    refine ⟨z, { ty := .leaf f' }, pt, hz, ?_, hidx, ?_, hpt, rfl⟩
    · simp only [Frame.addr] at hza ⊢
      cases a'; simp_all
    · have hlf : loc.ty.field env.adts j = some f' := by
        rw [← hty, ← Ty.toPointee_toTy hpt']; exact hf'
      simp [placeInfo, hloc, hlf]
  · cases hi

/-- A place inside the target of an active root loan has the type the place's local gives it. -/
theorem TopLoc.within_target {m : Mem} (hm : MemOK env fr m) {a pt l r} (h : TopLoc env fr a pt)
    (hl : m.loans l = some r) (hact : r.active = true) (hroot : r.parent = none)
    (hwi : Within a r.addr) :
    ∃ w, cellAt m a = some w ∧ PtVal env.adts pt w ∧ isLive m a.aid = true := by
  obtain ⟨z, pi, pt0, hz, hza, hidx, hpi, hpt, hpe⟩ := h
  suffices ∃ w, cellAt m a = some w ∧ PtVal env.adts pt0 w ∧ isLive m a.aid = true by
    obtain ⟨w, h1, h2, h3⟩ := this; exact ⟨w, h1, PtVal_erase hpe.symm h2, h3⟩
  have hz' : z < fr.la.length := by rw [hm.la_len]; exact hz
  have hza' : r.addr.aid = fr.la[z] := by rw [← hwi.1, hza, addr_aid hz']
  obtain ⟨pi', pt', w, hidx', hpi', hpt', hw, hpw⟩ := hm.targets l r hl hact hroot z hz' hza'
  have hlive : isLive m a.aid = true := by
    obtain ⟨v, hv⟩ := hm.la_alloc _ hz'
    rw [hza, addr_aid hz']; simp [isLive, hv]
  have haeq : ∀ {b c : Addr}, b.aid = c.aid → b.idx = c.idx → b.fld = c.fld → b = c := by
    intro b c h1 h2 h3; cases b; cases c; simp only at h1 h2 h3; subst h1 h2 h3; rfl
  obtain ⟨haid, hix, hf⟩ := hwi
  by_cases hfe : a.fld = r.addr.fld
  · have : a = r.addr := haeq haid hix hfe
    subst this
    rw [hpi] at hpi'; cases hpi'; rw [hpt] at hpt'; cases hpt'
    exact ⟨w, hw, hpw, hlive⟩
  have hf : r.addr.fld = none := hf.resolve_right hfe
  rcases hfa : a.fld with _ | j
  · exact absurd (by rw [hfa, hf]) hfe
  rw [hf] at hpi'
  rw [hfa] at hpi
  obtain ⟨loc, hloc, hl1⟩ := placeInfo_local hpi'
  obtain ⟨loc', hloc', hl2⟩ := placeInfo_local hpi
  obtain ⟨-, hty⟩ := hl1.resolve_right (by rintro ⟨_, _, h0, _⟩; cases h0)
  obtain ⟨i, f, hi, hfi, hty'⟩ := hl2.resolve_left (by rintro ⟨h0, _⟩; cases h0)
  cases hi
  rw [hloc] at hloc'; cases hloc'
  rw [← hty, ← Ty.toPointee_toTy hpt'] at hfi
  rw [hty'] at hpt
  obtain ⟨b, rfl, rfl⟩ : ∃ b, f = .base b ∧ pt0 = .base b := by
    cases f with
    | base b => simp [Ty.toPointee] at hpt; exact ⟨b, rfl, hpt.symm⟩
    | ref k l p => simp [Ty.toPointee] at hpt
  have hae : a = { r.addr with fld := some j } := haeq haid hix (by rw [hfa])
  cases pt' with
  | base b => simp [Pointee.toTy, Ty.field] at hfi
  | adt c as =>
    obtain ⟨d, vr, g, hd, hvr, hg, hgf⟩ := field_some hfi
    obtain ⟨tag, fs, d', vr', hd', hvr', hv, hlen, hall⟩ := hpw
    subst hv
    have hw' := cellAt_field_of_whole (j := j) hf hw
    rw [hd] at hd'; cases hd'
    rw [hvr] at hvr'
    have htag : tag = 0 := by
      cases tag with
      | zero => rfl
      | succ n => simp at hvr'
    subst htag
    simp at hvr'; subst hvr'
    have hj : j < fs.length := by
      rw [hlen]; exact (List.getElem?_eq_some_iff.mp hg).1
    have hgj := List.getElem?_eq_some_iff.mp hg
    have hp := hall j hgj.1 hj
    obtain ⟨g', hg'⟩ : ∃ k, g = .base k := by
      cases g with
      | base k => exact ⟨k, rfl⟩
      | ref k l p => simp [Leaf.subst] at hgf
    rw [hgj.2, hg'] at hp
    rw [hg'] at hgf; simp only [Leaf.subst, Leaf.base.injEq] at hgf; subst hgf
    refine ⟨.lf fs[j], ?_, ⟨fs[j], rfl, hp⟩, hlive⟩
    rw [hae, hw', List.getElem?_eq_getElem hj]; rfl

/-- The target of a reference held by the running frame: an initialized, live cell of its
pointee type, in this frame or a suspended one. -/
theorem wit_loc {stk L st m} (hI : Inv env ext stk L st fr m) {Lo k a pt}
    (hw : Wit env fr ext Lo k a pt) :
    TopLoc env fr a pt ∨
      ∃ F ∈ stk, TopLoc F.env F.fr a pt ∧ a.aid ∉ fr.la ∧ F.env.adts = env.adts := by
  cases Lo with
  | site n =>
    have hsw : SiteWit env fr n k a pt := hw
    exact Or.inl (SiteWit.loc hsw)
  | sym i =>
    obtain ⟨he, hn⟩ := hw
    obtain ⟨F, hF, n, hsw⟩ := hI.ground.1 i k a pt he
    exact Or.inr ⟨F, hF, hsw.loc, hn, hI.adts F hF⟩

/-- Where the top of a chain points. -/
theorem topwit_loc {stk L st m} (hI : Inv env ext stk L st fr m) {W k a pt}
    (hw : TopWit env fr ext W k a pt) :
    TopLoc env fr a pt ∨
      ∃ F ∈ stk, TopLoc F.env F.fr a pt ∧ a.aid ∉ fr.la ∧ F.env.adts = env.adts := by
  obtain ⟨Lo, k', a', pt', -, hw', -, hs⟩ := hw
  have hloc := wit_loc hI hw'
  rcases hloc with hloc | ⟨F, hF, hloc, hnot, hadts⟩
  · exact Or.inl (hloc.sub hs)
  · have hs' : SubAt F.env.adts a' pt' a pt := by rw [hadts]; exact hs
    have hn : a.aid ∉ fr.la := by
      rcases hs with ⟨rfl, -⟩ | ⟨-, j, f, rfl, -⟩
      · exact hnot
      · exact hnot
    exact Or.inr ⟨F, hF, hloc.sub hs', hn, hadts⟩

theorem TopLoc.aid_mem {m : Mem} (hm : MemOK env fr m) {a pt} (h : TopLoc env fr a pt) : a.aid ∈ fr.la := by
  obtain ⟨z, pi, -, hz, hza, -⟩ := h
  have hz' : z < fr.la.length := by rw [hm.la_len]; exact hz
  rw [hza, addr_aid hz']; exact List.getElem_mem hz'

theorem TopLoc.live {m : Mem} (hm : MemOK env fr m) {a pt} (h : TopLoc env fr a pt) : isLive m a.aid = true := by
  obtain ⟨z, pi, -, hz, hza, -⟩ := h
  have hz' : z < fr.la.length := by rw [hm.la_len]; exact hz
  obtain ⟨v, hv⟩ := hm.la_alloc z hz'
  rw [hza, addr_aid hz']; simp [isLive, hv]

/-- No heap edge's child is on the storage of a frame. -/
theorem Inv.haidAll {stk L st m} (hI : Inv env ext stk L st fr m) : HeapAid (allLa fr stk) m := by
  intro d rd p rp h1 h2 h3 hw hK
  rw [allLa_eq] at hK
  rcases List.mem_append.mp hK with h | h
  · exact hI.mem.haid d rd p rp h1 h2 h3 hw h
  · obtain ⟨F, hF, ha⟩ := mem_keepLa.mp h
    exact (hI.outer F hF).mem.haid d rd p rp h1 h2 h3 hw ha

/-- A witnessed place is on the storage of a frame, and live. -/
theorem wit_mem {stk L st m} (hI : Inv env ext stk L st fr m) {Lo k a pt}
    (hw : Wit env fr ext Lo k a pt) : a.aid ∈ allLa fr stk ∧ isLive m a.aid = true := by
  have hloc := wit_loc hI hw
  rw [allLa_eq]
  rcases hloc with hloc | ⟨F, hF, hloc, -⟩
  · exact ⟨List.mem_append_left _ (hloc.aid_mem hI.mem), hloc.live hI.mem⟩
  · exact ⟨List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, hloc.aid_mem (hI.outer F hF).mem⟩),
      hloc.live (hI.outer F hF).mem⟩

/-- A live `PointsTo` token names a live allocation. -/
theorem pt_live {stk L st m} (hI : Inv env ext stk L st fr m) {t tr} (hl : Live m.toks t tr)
    (hk : tr.kind = .pt) : isLive m tr.aid = true := by
  have hnw : Part tr.kind := Or.inl hk
  obtain ⟨w, rw, hlw, hwk, hwa, -⟩ := hI.tok.ivl.cover t tr hl hnw (hI.tok.ivl.pt t tr hl hk)
  rw [← hwa]; exact hI.tok.live w rw hlw.1 hlw.2 (Or.inr hwk)

/-- The allocation a handle names is live, with its count and its value. -/
theorem _root_.Borrowck.Proof.Counts.cells {m : Mem} (h : Counts m) {t tr} (hl : Live m.toks t tr)
    (hk : Handle tr.kind) : isLive m tr.aid = true ∧ tr.lo = 1 ∧ ∃ (n : Int) (x : LV),
      m.allocs tr.aid = some { live := true, cells := [.lf (.int n), .lf x] } ∧
      (tr.kind = .counted → ∃ i, x = .int i) := by
  obtain ⟨h1, ts, n, x, -, -, h4, h5⟩ := h t tr hl hk
  exact ⟨by simp [isLive, h4], h1, n, x, h4, h5⟩

/-- A token a heap edge is taken through names a live allocation. -/
theorem edge_live {stk L st m} (hI : Inv env ext stk L st fr m) {t tr k} (hl : Live m.toks t tr)
    (hk : EdgeTok tr.kind k) : isLive m tr.aid = true := by
  rcases hk with hk | ⟨hk, -⟩
  · exact pt_live hI hl hk
  · exact (hI.tok.counts.cells hl (Or.inl hk)).1

/-- The target of a reference: below a root on a frame's storage, or below a heap edge in a heap
cell holding a number. -/
theorem ref_target {stk L st m} (hI : Inv env ext stk L st fr m) {S k l pt a l0}
    (h : LVOK env fr ext m S (.ref k l pt) (.ref a l0)) :
    ∃ r0 w, m.loans l0 = some r0 ∧ r0.active = true ∧ r0.kind = k ∧ r0.addr = a ∧
      ChainOK env fr ext m (· ∈ S l) l0 ∧ cellAt m a = some w ∧ PtVal env.adts pt w ∧
      isLive m a.aid = true ∧ (TopLoc env fr a pt ∨
        (∃ F ∈ stk, TopLoc F.env F.fr a pt ∧ a.aid ∉ fr.la ∧ F.env.adts = env.adts) ∨
        (pt = .base .int ∧ a.fld = none ∧ a.aid ∉ allLa fr stk)) := by
  obtain ⟨a', l', r0, he, h1, h2, h3, h4, h5, hw⟩ := h
  simp only [LV.ref.injEq] at he
  obtain ⟨rfl, rfl⟩ := he
  have ht := hI.mem.loans
  obtain ⟨y, hy, ry, hry, hanc, hwi, -, hpure⟩ := chain_anchor ht l0 r0 h1
  obtain ⟨ry', hry', hay, hcovy, -⟩ := h5 y hy
  rw [hry] at hry'; cases hry'
  rw [h4] at hwi
  rcases hanc with hroot | ⟨q, rq, hq, hrq, hwq⟩
  · rcases hw with hw | ⟨-, -, hnp⟩
    · have hloc := topwit_loc hI hw
      rcases hloc with hloc | ⟨F, hF, hloc, hnot, hadts⟩
      · obtain ⟨w, hw, hpw, hlive⟩ := hloc.within_target hI.mem hry hay hroot hwi
        exact ⟨r0, w, h1, h2, h3, h4, h5, hw, hpw, hlive, Or.inl hloc⟩
      · obtain ⟨w, hw, hpw, hlive⟩ := hloc.within_target (hI.outer F hF).mem hry hay hroot hwi
        rw [hadts] at hpw
        exact ⟨r0, w, h1, h2, h3, h4, h5, hw, hpw, hlive, Or.inr (Or.inl ⟨F, hF, hloc, hnot, hadts⟩)⟩
    · exact absurd (hpure hroot) hnp
  · have haa : a.aid ∉ allLa fr stk := by
      rw [hwi.aid]; exact hI.haidAll y ry q rq hry hq hrq hwq
    rcases hw with hw | ⟨hpt, hfld, -⟩
    · exfalso
      obtain ⟨L, k', a', pt', -, hw', -, hs⟩ := hw
      have ha' : a.aid = a'.aid := by
        rcases hs with ⟨rfl, -⟩ | ⟨-, j, f, rfl, -⟩ <;> rfl
      exact haa (ha' ▸ (wit_mem hI hw').1)
    · subst hpt
      have hv : validLoan m l0 = true := List.all_eq_true.mpr fun d hd => by
        obtain ⟨rd, hrd, ha, -⟩ := h5 d hd; simp [loanActive, hrd, ha]
      have hvy := validLoan_of_mem ht hv hy
      have hqc : q ∈ chainOf m l0 := chainOf_trans' ht hy hry hq
      obtain ⟨-, hpq⟩ := ht.heap_edge hry hq hrq hwq
      obtain ⟨rq', hrq', -, hcq, -⟩ := h5 q hqc
      rw [hrq] at hrq'; cases hrq'
      have hlq : isLive m rq.addr.aid = true := by
        rcases hcq with ⟨L, k', a', pt', -, hw', hwi', -⟩ | hcq
        · rw [hwi'.aid]; exact (wit_mem hI hw').2
        · exact absurd hpq hcq
      obtain ⟨t, tr, -, c2, c3, c4, n, c5⟩ := hI.hinv y ry q rq hry hq hrq hwq hvy hlq
      have hay' : a = ry.addr := by
        obtain ⟨e1, e2, -⟩ := hwi
        rw [c4] at e1 e2 ⊢
        cases a; simp_all
      have hlive : isLive m a.aid = true := by rw [hay', c4]; exact edge_live hI c2 c3
      exact ⟨r0, _, h1, h2, h3, h4, h5, by rw [hay']; exact c5, ⟨_, rfl, n, rfl⟩,
        hlive, Or.inr (Or.inr ⟨rfl, by rw [hay', c4], haa⟩)⟩

/-- An allocation some live token other than a handle names is not counted. -/
theorem _root_.Borrowck.Proof.Counts.ne {m : Mem} (h : Counts m) {t tr} (hl : Live m.toks t tr)
    (hk : ¬ Handle tr.kind) : ∀ t' r', Live m.toks t' r' → Handle r'.kind → r'.aid ≠ tr.aid :=
  fun t' r' hl' hk' ha => by
    obtain ⟨-, ts, n, x, h2, -⟩ := h t' r' hl' hk'
    exact hk ((h2 t tr hl ha.symm).1 ▸ hk')

/-- A `&mut` reference to a heap cell is below a `PointsTo` token, so not to the value of a
counted allocation. -/
theorem mut_uncounted {stk L st m} (hI : Inv env ext stk L st fr m) {W l0 r0}
    (h0 : m.loans l0 = some r0) (hk : r0.kind = .mut) (h5 : ChainOK env fr ext m W l0)
    (hnK : r0.addr.aid ∉ allLa fr stk) :
    ∀ t r, Live m.toks t r → Handle r.kind → r.aid ≠ r0.addr.aid := by
  have ht := hI.mem.loans
  obtain ⟨y, hy, ry, hry, hanc, hwi, hky, -⟩ := chain_anchor ht l0 r0 h0
  have hv : validLoan m l0 = true := List.all_eq_true.mpr fun d hd => by
    obtain ⟨rd, hrd, ha, -⟩ := h5 d hd; simp [loanActive, hrd, ha]
  have hvy := validLoan_of_mem ht hv hy
  rcases hanc with hroot | ⟨q, rq, hq, hrq, hwq⟩
  · obtain ⟨ry', hry', hay, hcovy, -⟩ := h5 y hy
    rw [hry] at hry'; cases hry'
    exfalso
    rcases hcovy with ⟨L, k', a', pt', -, hw', hwi', -⟩ | hn
    · exact hnK (by rw [hwi.aid, hwi'.aid]; exact (wit_mem hI hw').1)
    · refine hn fun e he re p rp hre hpe _ => ?_
      rw [chainOf_root hry hroot, List.mem_singleton] at he; subst he
      rw [hry] at hre; cases hre; rw [hroot] at hpe; cases hpe
  · have hqc : q ∈ chainOf m l0 := chainOf_trans' ht hy hry hq
    obtain ⟨-, hpq⟩ := ht.heap_edge hry hq hrq hwq
    obtain ⟨rq', hrq', -, hcq, -⟩ := h5 q hqc
    rw [hrq] at hrq'; cases hrq'
    have hlq : isLive m rq.addr.aid = true := by
      rcases hcq with ⟨L, k', a', pt', -, hw', hwi', -⟩ | hcq
      · rw [hwi'.aid]; exact (wit_mem hI hw').2
      · exact absurd hpq hcq
    obtain ⟨t, tr, -, c2, c3, c4, -⟩ := hI.hinv y ry q rq hry hq hrq hwq hvy hlq
    have hpt : tr.kind = .pt := c3.resolve_right fun h => by rw [hky hk] at h; cases h.2
    rw [hwi.aid, c4]
    exact hI.tok.counts.ne c2 (by rw [hpt]; simp)

end Borrowck.Proof
