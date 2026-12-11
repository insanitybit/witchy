import Borrowck.Proof.Operand

/-! Evaluating operands is safe and gives values of the checker's abstract values. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-- What evaluating an operand gives: the invariant for the live set, a value of the
abstract value whose loans are protected by the live set, and the loans the live set
protects kept. -/
def OpPost (env : Env) (ext : Ext) (stk : List SFrame) (fr : Frame) (st : AState) (live : List Nat)
    (m : Mem) (av : AV) (st1 : AState) (m1 : Mem) (v : Val) : Prop :=
  Inv env ext stk live st1 fr m1 ∧ ValOK env fr ext m1 av.set av.ty v ∧
    SitesIn av.set (Covd st live) ∧ SameSlots st st1 ∧ KeepFor env fr (Covd st live) m.loans m1.loans ∧
    m1.toks = m.toks ∧ TokMove (allLa fr stk) m m1 v.toks

theorem Frozen.setCell {stk : List SFrame} {m m2 : Mem} {t : Addr} {v : Val}
    (hlas : (allLa fr stk).Nodup) (ht : t.aid ∈ fr.la) (hs : setCell m t v = some m2) :
    Frozen (keepLa stk) m m2 := by
  obtain ⟨al, old, nv, hal, hold, rfl, -⟩ := setCell_some hs
  refine Frozen.local hlas (Nat.le_refl _) ?_ (fun l r h _ _ _ => h) (fun l r h _ _ _ => h)
    (fun t r h ha => ⟨r, h, ha, rfl⟩)
  intro aid hn
  have : aid ≠ t.aid := fun h => hn (h ▸ ht)
  simp [upd, this]

theorem Frozen.setHomes (K : List Nat) (m : Mem) (v : Val) (aid : Nat) : Frozen K m (setHomes m v aid) where
  nextA := Nat.le_refl _
  allocs := fun _ _ => rfl
  loans := fun _ _ h _ _ _ => h
  loansNew := fun _ _ h _ _ _ => h
  toks := by
    intro t r h ha
    simp only [Sem.setHomes, h]
    split
    · exact ⟨_, rfl, ha, rfl⟩
    · exact ⟨r, rfl, ha, rfl⟩

theorem local_mem {m : Mem} (hm : MemOK env fr m) {x : Nat} (hx : x < env.N) (pf : Option Nat) :
    (fr.addr x pf).aid ∈ fr.la := by
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  rw [addr_aid hx']; exact List.getElem_mem hx'

theorem cellAt_local {m : Mem} {x : Nat} {live : Bool} {v : Val}
    (hal : m.allocs (fr.addr x none).aid = some { live, cells := [v] }) :
    cellAt m (fr.addr x none) = some v := cellAt_one_none hal

theorem useRef_ok {m : Mem} {a : Addr} {l : Nat} (hv : validLoan m l = true) (hl : isLive m a.aid = true) :
    useRef m a l = .ok () := by
  simp [useRef, Res.ofBool, hv, hl]

theorem evalOperand_sound {stk L st live o av st1 m} (hI : Inv env ext stk L st fr m)
    (hlive : ∀ y ∈ live, y ∈ L) (huses : ∀ y ∈ o.uses, y ∈ live) (hok : opOK env.N o = true)
    (hc : Borrowck.evalOperand env st live o = .ok (av, st1)) :
    Safe (Sem.evalOperand fr m o) fun r => OpPost env ext stk fr st live m av st1 r.1 r.2 := by
  cases o with
  | const n =>
    obtain ⟨rfl, rfl⟩ := evalOperand_const hc
    refine ⟨hI.anti hlive, ⟨.int n, rfl, n, rfl⟩, ?_, SameSlots.refl _, KeepFor.refl, rfl, TokMove.nil⟩
    intro lt n h; cases lt <;> simp [AV.set] at h
  | move x =>
    obtain ⟨hinit, hacc, rfl, rfl⟩ := evalOperand_move hc
    have hx : x < env.N := by simpa [opOK] using hok
    have hxl : x ∈ live := huses x (by simp [Operand.uses])
    have hm := hI.mem
    obtain ⟨v, hv, hvok⟩ := hI.held x hx (hlive x hxl) hinit
    have hk : KeepFor env fr (Covd st live) m.loans (revoke m none (fr.addr x none) true).loans :=
      keep_owner (p := { root := x }) hm rfl hx (by simp) hacc
    have hI1 := hI.access (m' := revoke m none (fr.addr x none) true) hlive rfl rfl rfl
      (deact_revoke _ _ _ _) hk rfl
    obtain ⟨v0, hal⟩ := local_alloc hm hx
    rw [cellAt_local hal, Option.some.injEq] at hv
    rw [← hv] at hvok
    have hread : readCell (revoke m none (fr.addr x none) true) (fr.addr x none) = .ok v0 :=
      readCell_ok (by rw [cellAt_revoke]; exact cellAt_local hal) (ValOK_ne_uninit hvok)
    simp only [Sem.evalOperand, hread, res_bind_ok]
    cases hs : setCell (revoke m none (fr.addr x none) true) (fr.addr x none) .uninit with
    | none => exact Safe.stuck
    | some m2 =>
      have hKx : (fr.addr x none).aid ∈ allLa fr stk := List.mem_append_left _ (local_mem hm hx none)
      have htok : TokInv (allLa fr stk) m2 :=
        (hI.tok.congr (m' := revoke m none (fr.addr x none) true) rfl rfl rfl rfl).setCell hKx hs
          (fun _ => HomeOK_nil (v := .uninit) rfl) (fun h => absurd rfl h)
      have hmove : TokMove (allLa fr stk) m m2 v0.toks := by
        have := TokMove.take (m := revoke m none (fr.addr x none) true)
          (hI.tok.congr (m' := revoke m none (fr.addr x none) true) rfl rfl rfl rfl) hKx hal rfl hs
        exact this
      obtain ⟨al, old, nv, hal', hold, rfl, hnv⟩ := setCell_some hs
      rw [revoke_allocs, hal] at hal'
      cases hal'
      have hnv' : nv = .uninit := by
        rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
        · exact h
        · simp [Frame.addr] at h
      subst hnv'
      have hfld : (fr.addr x none).idx = 0 := rfl
      simp only [hfld, List.set_cons_zero, List.set_nil]
      have hM1 := hI1.mem
      have hno := no_active_after_overwrite hm hx
      refine ⟨hI1.lift ⟨hM1.store_whole hx hno, hI.wf.same (by simp) sameSlots_setInit, ?_⟩
        (Frozen.setCell hI.las (local_mem hm hx none) hs) htok, ?_, ?_, sameSlots_setInit, hk, rfl, hmove⟩
      · intro y hy hyl hyi
        have hxy : y ≠ x := by
          intro h; subst h
          rw [getH_setH_same (by rw [hI.wf.len]; exact hy)] at hyi; cases hyi
        rw [getH_setH_other hxy] at hyi ⊢
        obtain ⟨w, hw, hwok⟩ := hI1.held y hy hyl hyi
        refine ⟨w, ?_, hwok⟩
        have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
          have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
          have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
          rw [addr_aid hy', addr_aid hx']
          intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
        rw [cellAt_other hne]; exact hw
      · exact ValOK_keep hk (sitesIn_holder hxl) hvok
      · exact sitesIn_holder hxl
  | copy p =>
    obtain ⟨hinit, pi, hpi, hcopy, hacc, rfl, hst⟩ := evalOperand_copy hc
    subst st1
    have hroot : p.root < env.N := by simpa [opOK] using hok
    have hrl : p.root ∈ live := huses p.root (by simp [Operand.uses])
    have hm := hI.mem
    obtain ⟨v, hv, hvok⟩ := hI.held p.root hroot (hlive _ hrl) hinit
    obtain ⟨v0, hal⟩ := local_alloc hm hroot
    rw [cellAt_local hal, Option.some.injEq] at hv
    rw [← hv] at hvok
    have hS := sitesIn_holder (st := st) hrl
    simp only [Sem.evalOperand, readPlace]
    cases hd : p.deref with
    | false =>
      have hq := placeInfo_qf hpi hd
      have hk := keep_owner (w := false) hm hd hroot (by simp) hacc
      have hI1 := hI.access (m' := revoke m none (fr.addr p.root p.pf) false) hlive rfl rfl rfl
        (deact_revoke _ _ _ _) hk rfl
      have hpi' : placeInfo env.adts env.locals { root := p.root, pf := p.pf } = some pi := by
        rw [← place_eq_local hd hq]; exact hpi
      obtain ⟨w, hw, hwok⟩ := place_value hal hvok hpi'
      have hread : readCell (revoke m none (fr.addr p.root p.pf) false) (fr.addr p.root p.pf) = .ok w :=
        readCell_ok (by rw [cellAt_revoke]; exact hw) (ValOK_ne_uninit hwok)
      simp only [Bool.false_eq_true, ite_false, hread, res_bind_ok]
      exact ⟨hI1, ValOK_keep hk hS (by simpa using hwok), by simpa using hS, SameSlots.refl _, hk, rfl,
        by rw [ValOK_copy_toks hwok hcopy]; exact TokMove.congr rfl⟩
    | true =>
      obtain ⟨loc, k, l, pt, hloc, hty, hdk, hdl, hqf⟩ := placeInfo_deref hpi hd
      rw [← local_eq hloc] at hty
      obtain ⟨a, l0, hcell, hlv⟩ := holder_cell hal hvok hty
      have hk := keep_holder hm hd hroot hacc
      obtain ⟨M1, hM1def⟩ : ∃ M1, M1 = revoke m none (fr.addr p.root p.pf) false := ⟨_, rfl⟩
      rw [← hM1def] at hk
      have hI1 : Inv env ext stk live st fr M1 :=
        hI.access hlive (by rw [hM1def]; rfl) (by rw [hM1def]; rfl) (by rw [hM1def]; rfl)
          (by rw [hM1def]; exact deact_revoke _ _ _ _) hk (by rw [hM1def]; rfl)
      have hlv1 := LVOK_keep hk hS hlv (TokKeep.of_eq (by rw [hM1def]; rfl))
      obtain ⟨r0, w, h0, ha0, hk0, hadr, hp0, hw, hpw, hpok, hlive0, -⟩ :=
        ref_target hI1 hlv1
      have hread1 : readCell M1 (fr.addr p.root p.pf) = .ok (.lf (.ref a l0)) :=
        readCell_ok (by rw [hM1def, cellAt_revoke]; exact hcell) (by simp)
      have hhold : holderRef fr m p = .ok (M1, a, l0) := by
        simp only [holderRef, ← hM1def, hread1, res_bind_ok]
      have huse : useRef M1 a l0 = .ok () :=
        useRef_ok (by rw [validLoan_root h0 hp0]; exact ha0) hlive0
      simp only [ite_true, hhold, res_bind_ok, huse]
      have htgt : ∀ (t : Addr), (t = a ∨ ∃ j, a.fld = none ∧ t = { a with fld := some j }) →
          ∀ b, t.overlap b = true → r0.addr.overlap b = true := by
        intro t ht b hb
        rw [hadr]
        rcases ht with rfl | ⟨j, hf, rfl⟩
        · exact hb
        · simp only [Addr.overlap, Bool.and_eq_true] at hb ⊢
          exact ⟨hb.1, by simp [ovlF, hf]⟩
      rcases hqf with ⟨hq, hpty⟩ | ⟨j, f, hq, hf, hpty⟩
      · simp only [refTarget, hq, res_bind_ok]
        have hk2 := keep_target (w := false) hI1.mem h0 ha0 hp0 (fun h => by cases h) (htgt a (Or.inl rfl))
        have hread2 : readCell (revoke M1 (some l0) a false) a = .ok w :=
          readCell_ok (by rw [cellAt_revoke]; exact hw) (PtVal_ne_uninit hpw)
        simp only [hread2, res_bind_ok]
        have hk2' : KeepFor env fr (Covd st live) M1.loans (revoke M1 (some l0) a false).loans :=
          keepFor_of_all hk2
        refine ⟨hI1.access (fun x hx => hx) rfl rfl rfl (deact_revoke _ _ _ _) hk2' rfl, ?_, by simpa using hS,
          SameSlots.refl _, hk.trans hk2', by rw [hM1def]; rfl,
          by rw [PtVal_toks hpw]; exact TokMove.congr (by rw [hM1def]; rfl)⟩
        rw [hpty]
        exact ValOK_of_PtVal hpok hpw
      · simp only [refTarget, hq]
        cases hfa : a.fld with
        | some _ => simp [hfa]; exact Safe.stuck
        | none =>
          simp only [hfa, Option.isNone_none, ite_true, res_bind_ok]
          have hk2 := keep_target (w := false) hI1.mem h0 ha0 hp0 (fun h => by cases h) (htgt { a with fld := some j } (Or.inr ⟨j, hfa, rfl⟩))
          have hk2' : KeepFor env fr (Covd st live) M1.loans (revoke M1 (some l0) { a with fld := some j } false).loans :=
            keepFor_of_all hk2
          -- the pointee is a record of numbers
          cases pt with
          | base b => simp [Pointee.toTy, Ty.field] at hf
          | adt a' as' =>
            obtain ⟨d, vr, g, hd', hvr, hg, hfg⟩ := field_some hf
            obtain ⟨tag, fs, d2, vr2, h1, h2, rfl, h4, h5⟩ := hpw
            rw [hd'] at h1; cases h1
            rw [hvr] at h2
            have htag : tag = 0 := by
              cases tag with
              | zero => rfl
              | succ n => simp at h2
            subst htag
            simp at h2; subst h2
            have hct := cellAt_field_of_whole (j := j) hfa hw
            cases hj : fs[j]? with
            | none =>
              simp only [readCell, cellAt_revoke, hct, hj, Option.map_none, res_bind_ok]
              exact Safe.stuck
            | some x =>
              obtain ⟨n, rfl⟩ := h5 x (List.mem_of_getElem? hj)
              have hread2 : readCell (revoke M1 (some l0) { a with fld := some j } false) { a with fld := some j } = .ok (.lf (.int n)) :=
                readCell_ok (by rw [cellAt_revoke]; simp [hct, hj]) (by simp)
              simp only [hread2, res_bind_ok]
              refine ⟨hI1.access (fun x hx => hx) rfl rfl rfl (deact_revoke _ _ _ _) hk2' rfl, ?_,
                by simpa using hS, SameSlots.refl _, hk.trans hk2', by rw [hM1def]; rfl,
                TokMove.congr (by rw [hM1def]; rfl)⟩
              rw [hpty]
              -- the field is a number
              simp only [ptOK, Bool.and_eq_true, List.isEmpty_iff, hd', List.all_eq_true] at hpok
              have hgi : g = .base .int := by
                have := hpok.2 vr (by simp [hvr]) g (List.mem_of_getElem? hg)
                simpa using this
              subst hgi
              rw [hfg]
              exact ⟨.int n, rfl, n, rfl⟩

end Borrowck.Proof
