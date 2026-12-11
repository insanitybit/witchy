import Borrowck.Proof.WriteDeref

/-! Reborrows: `x := &*p` and `x := &mut *p`, a borrow of a place behind a reference. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-- After an access through `l0` of kind `w`, a valid loan that overlaps the place and conflicts
with the access lies on `l0`'s chain. -/
theorem revoke_conf {m : Mem} {l0 : Nat} {t : Addr} {w : Bool} {j r}
    (h : (revoke m (some l0) t w).loans j = some r) (hv : validLoan (revoke m (some l0) t w) j = true)
    (hov : r.addr.overlap t = true) (hk : w = true ∨ r.kind = .mut) :
    j ∈ chainOf (revoke m (some l0) t w) l0 := by
  have hact := validLoan_active h hv
  rw [chainOf_revoke']
  rw [revoke_loans] at h
  cases h0 : m.loans j with
  | none => simp [h0] at h
  | some r0 =>
    simp only [h0, Option.map_some, Option.some.injEq] at h
    split at h
    · subst h; simp at hact
    · rename_i hrv
      subst h
      have hk' : (w || r0.kind == .mut) = true := by
        rcases hk with h | h <;> simp [h]
      simp only [revokes, hact, hov, hk', Bool.true_and] at hrv
      simpa using hrv

theorem SubAt.within {adts : List AdtDecl} {a' a : Addr} {pt' pt : Pointee} (h : SubAt adts a' pt' a pt) :
    Within a a' := by
  rcases h with ⟨rfl, -⟩ | ⟨hf, j, f, rfl, -, -⟩
  · exact Within.refl _
  · exact ⟨rfl, rfl, Or.inl hf⟩

/-- The place behind a reference to `a` with pointee `pt0` lies inside what `a`'s witness covers. -/
theorem SubAt.deref {adts : List AdtDecl} {a' a : Addr} {pt' pt0 : Pointee} (hs : SubAt adts a' pt' a pt0)
    {qf : Option Nat} {t : Addr} {pt : Pointee} (hrt : refTarget a qf = .ok t)
    (hq : (qf = none ∧ pt = pt0) ∨
      (∃ j f, qf = some j ∧ pt0.toTy.field adts j = some f ∧ (Ty.leaf f).toPointee = some pt)) :
    SubAt adts a' pt' t pt := by
  rcases hq with ⟨rfl, rfl⟩ | ⟨j, f, rfl, hf, hpt⟩
  · simp only [refTarget] at hrt; cases hrt; exact hs
  · simp only [refTarget] at hrt
    cases hfa : a.fld with
    | some _ => simp [hfa] at hrt
    | none =>
      simp only [hfa, Option.isNone_none, ite_true] at hrt; cases hrt
      rcases hs with ⟨rfl, he⟩ | ⟨-, j', f', rfl, -, -⟩
      · obtain ⟨b, rfl, rfl⟩ := toPointee_base hpt
        exact Or.inr ⟨hfa, j, _, rfl, field_base_erase he.symm hf, rfl⟩
      · simp at hfa

/-- A `&mut` holder's whole value holds the reference as a `&mut` leaf, whose pointee's lifetimes are slots. -/
theorem holder_mutAt {m : Mem} {x : Nat} {pf : Option Nat} {l pt} {M S} {v : Val} {a l0}
    (henv : EnvOK env) (hx : x < env.N)
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v] })
    (hv : ValOK env fr ext M S (env.local x).ty v)
    (hty : (pf = none ∧ (env.local x).ty = .leaf (.ref .mut l pt)) ∨
      (∃ i, pf = some i ∧ (env.local x).ty.field env.adts i = some (.ref .mut l pt)))
    (hc : cellAt m (fr.addr x pf) = some (.lf (.ref a l0))) :
    MutAt env.adts (env.local x).ty v pt a l0 ∧ ∀ lt ∈ pt.lts, ltOK (env.local x).nslots lt = true := by
  have htok := henv x hx
  rcases hty with ⟨rfl, hty⟩ | ⟨i, rfl, hf⟩
  · rw [cellAt_local hal, Option.some.injEq] at hc
    subst hc
    rw [hty] at htok ⊢
    refine ⟨⟨rfl, rfl⟩, fun lt hlt => tyOK_lts htok lt (by simp [Ty.lts, Leaf.lts, hlt])⟩
  · cases hlt : (env.local x).ty with
    | leaf t => rw [hlt] at hf; simp [Ty.field] at hf
    | adt b args =>
      rw [hlt] at hf hv htok
      simp only [tyOK, Bool.and_eq_true, List.all_eq_true] at htok
      obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
      obtain ⟨tag, fs, d', vr', h1, h2, h3, h4, h5⟩ := hv
      rw [hd] at h1; cases h1
      rw [hvr] at h2
      have htag : tag = 0 := by
        cases tag with
        | zero => rfl
        | succ n => simp at h2
      subst htag
      simp at h2; subst h2; subst h3
      obtain ⟨hi, hgi⟩ := List.getElem?_eq_some_iff.mp hg
      have hif : i < fs.length := h4 ▸ hi
      rw [cellAt_local_fld hal hif, Option.some.injEq, Val.lf.injEq] at hc
      have hlts := fieldTy_lts (adtOK_field htok.2 hd (by simp [hvr]) (List.mem_of_getElem? hg)) htok.1
      rw [← hfg] at hlts
      cases g with
      | base bb => simp [Leaf.subst] at hfg
      | ref k' lt' p' =>
        simp only [Leaf.subst, Leaf.ref.injEq] at hfg
        obtain ⟨rfl, -, rfl⟩ := hfg
        refine ⟨⟨0, fs, d, vr, i, lt', p', hd, by simp [hvr], rfl, hg, rfl, by simp [hif, hc]⟩, ?_⟩
        intro lt hlt
        exact hlts lt (by simp [Ty.lts, Leaf.lts, Leaf.subst, hlt])

theorem assign_borrow_deref_sound {P n after st st' m x site k p} (henv : EnvOK env)
    (hsite : env.site site = some { place := p, kind := k })
    (hI : Inv env ext stk (lunion (lerase after x) [p.root]) st fr m) (hx : x < env.N) (hp : p.root < env.N)
    (hpd : p.deref = true)
    (hc : checkAssign env st after x (.borrow site k p) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.borrow site k p))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨hinit, pi, pt, hpi, hpt, hshr, hacc, hown, -, slots, hb, ha⟩ := checkAssign_borrow hc
  simp only [hpd, ite_true] at hb
  obtain ⟨loc, k0, l, pt0, hloc, hty, hdk, hdl, hqf⟩ := placeInfo_deref hpi hpd
  rw [← local_eq hloc] at hty
  rw [hdl] at hb
  have hkk : k = .mut → k0 = .mut := by
    intro hkm; subst hkm
    cases k0 <;> first | rfl | exact absurd (hshr hdk) (by simp)
  have hm := hI.mem
  have hrl : p.root ∈ lunion (lerase after x) [p.root] := by simp
  obtain ⟨v0, hv0, hv0ok⟩ := hI.held p.root hp hrl hinit
  obtain ⟨v1, hal⟩ := local_alloc hm hp
  rw [cellAt_local hal, Option.some.injEq] at hv0
  subst hv0
  obtain ⟨a, l0, hcell, hlv⟩ := holder_cell hal hv0ok hty
  obtain ⟨M1, hM1def⟩ : ∃ M1, M1 = revoke m none (fr.addr p.root p.pf) false := ⟨_, rfl⟩
  have hkh : KeepFor env fr ext (Covd st (lunion (lerase after x) [p.root])) m M1 := by
    rw [hM1def]
    refine keep_holder_read hm hp fun n si hn hsi hd => ?_
    obtain ⟨y, hy, sl, hsl, hns⟩ := hn
    by_cases hyr : y = p.root
    · subst hyr
      have := hown hpd
      simp only [holderReadOK, List.all_eq_true] at this
      have h2 := this sl hsl _ hns
      simp only [hsi, hd, Bool.false_or] at h2
      simpa [loanOK, hsi] using h2
    · simp only [lunion, List.mem_append, List.mem_filter, List.mem_singleton] at hy
      rcases hy with hy | ⟨rfl, -⟩
      · exact loanOK_holder hpd hsi hd (accessOK_covd hacc ⟨y, hy, sl, hsl, hns⟩)
      · exact absurd rfl hyr
  have hI1 : Inv env ext stk (lunion (lerase after x) [p.root]) st fr M1 :=
    hI.access (fun y hy => hy) (by rw [hM1def]; rfl) (by rw [hM1def]; rfl) (by rw [hM1def]; rfl)
      (by rw [hM1def]; exact deact_revoke _ _ _ _) hkh
      (by rw [hM1def]; exact frozen_owner hI.las hm hp p.pf false) (by rw [hM1def]; rfl)
  have hlv1 := LVOK_keep hm.loans hkh (sitesIn_holder hrl) hlv (TokKeep.of_eq (by rw [hM1def]; rfl))
  obtain ⟨r0, w, h0, ha0, hk0, hadr, hch0, hw, hpw, hpok, hlive0, -⟩ := ref_target hI1 hlv1
  obtain ⟨a2, l2, r2, he2, -, -, -, -, -, htop⟩ := hlv1
  simp only [LV.ref.injEq] at he2
  obtain ⟨rfl, rfl⟩ := he2
  have hM1 := hI1.mem
  have hread1 : readCell M1 (fr.addr p.root p.pf) = .ok (.lf (.ref a l0)) :=
    readCell_ok (by rw [hM1def, cellAt_revoke]; exact hcell) (by simp)
  have hhold : holderRef fr m p = .ok (M1, a, l0) := by
    simp only [holderRef, ← hM1def, hread1, res_bind_ok]
  have huse : useRef M1 a l0 = .ok () := useRef_ok hch0.valid hlive0
  have hpos : RefAt M1 (fr.addr p.root p.pf) l0 :=
    ⟨by rw [hM1def, isLive_revoke, addr_aid_pf (pf' := none)]; simp [isLive, hal], a,
      by rw [hM1def, cellAt_revoke]; exact hcell⟩
  have hkr : k = .mut → r0.kind = .mut := fun h => hk0 ▸ hkk h
  have hnshr : (k == RK.mut && r0.kind == RK.shr) = false := by
    cases k <;> first | rfl | (rw [hkr rfl]; rfl)
  have htgt : ∀ (t : Addr), (t = a ∨ ∃ j, a.fld = none ∧ t = { a with fld := some j }) →
      ∀ b, t.overlap b = true → r0.addr.overlap b = true := by
    intro t ht b hb
    rw [hadr]
    rcases ht with rfl | ⟨j, hf, rfl⟩
    · exact hb
    · simp only [Addr.overlap, Bool.and_eq_true] at hb ⊢
      exact ⟨hb.1, by simp [ovlF, hf]⟩
  have hw0 : (k == RK.mut) = true → r0.kind = .mut := fun h => hkr (by simpa using h)
  have hsub : ∀ y ∈ lerase after x, y ∈ lunion (lerase after x) [p.root] := by
    intro y hy; simp at hy ⊢; exact Or.inl hy
  -- the new reference's loan set holds the site and the holder's set
  have hWS : ∀ L', L' ∈ (getH st p.root).set l →
      L' ∈ (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).set
        (.v (env.local p.root).nslots) := by
    intro L' hL'
    simp only [holder_set] at hL'
    simp [borrowAV, AV.set, List.getD_eq_getElem?_getD, List.getElem?_append_right, hL']
  have hmem : Loan.site site ∈ (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).set
      (.v (env.local p.root).nslots) := by
    simp [borrowAV, AV.set, List.getD_eq_getElem?_getD, List.getElem?_append_right]
  -- the access through `l0` and the new loan
  have hfin : ∀ t, (t = a ∨ ∃ j, a.fld = none ∧ t = { a with fld := some j }) →
      refTarget r0.addr p.qf = .ok t →
      ((∃ L k' a' pt', L ∈ (getH st p.root).set l ∧ Wit env fr ext L k' a' pt' ∧ (k0 = .mut → k' = .mut) ∧
        SubAt env.adts a' pt' t pt) ∨ (pt = .base .int ∧ t.fld = none ∧ ¬ Pure M1 l0)) →
      Safe (do
        let m2 ← storeLocal fr (Sem.newLoan (revoke M1 (some l0) t (k == .mut)) k t (some l0)).1 x
          (.lf (.ref t (Sem.newLoan (revoke M1 (some l0) t (k == .mut)) k t (some l0)).2))
        .ok (fr, m2, Outcome.normal)) (fun r =>
          r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1) := by
    intro t ht hrt hst
    obtain ⟨M2, hM2def⟩ : ∃ M2, M2 = revoke M1 (some l0) t (k == .mut) := ⟨_, rfl⟩
    rw [← hM2def]
    have hk2 := keep_deref (ext := ext) (t := t) (w := k == .mut) hM1 hpd hp (by cases k <;> simp) hacc h0
      hch0.valid hw0 hpos hrt
    have hz2 := frozen_via (w := k == .mut) hI1.las hM1 hp h0 hch0.valid hw0 (htgt t ht) hpos
    rw [← hM2def] at hk2 hz2
    have hI2 : Inv env ext stk (lerase after x) st fr M2 :=
      hI1.access hsub (by rw [hM2def]; rfl) (by rw [hM2def]; rfl) (by rw [hM2def]; rfl)
        (by rw [hM2def]; exact deact_revoke _ _ _ _) hk2 hz2 (by rw [hM2def]; rfl)
    have hs2 : ∀ d ∈ chainOf M1 l0, M2.loans d = M1.loans d := by
      intro d hd
      obtain ⟨rd, hrd, -⟩ := hch0 d hd
      rw [hM2def, revoke_keep hrd (by simp [revokes, hd]), hrd]
    have h0' : M2.loans l0 = some r0 := by rw [hs2 l0 (mem_chainOf_self _ _)]; exact h0
    have hch2 : ChainOK env fr ext M2 (· ∈ (getH st p.root).set l) l0 :=
      hch0.keep hM1.loans hs2 (fun e _ re q _ _ _ pos hr => by rw [hM2def] at hr; exact RefAt_revoke.mp hr)
    have hm2 := hI2.mem
    have hwi0 : Within t r0.addr := by rw [hadr]; exact refTarget_within (by rw [← hadr]; exact hrt)
    have hm3 : MemOK env fr (Sem.newLoan M2 k t (some l0)).1 :=
      hm2.newLoan_child h0' hkr hwi0
        (fun j r hj hv hov hk => by
          rw [hM2def] at hj hv ⊢
          exact revoke_conf hj hv hov (hk.elim (fun h => Or.inl (by simp [h])) Or.inr))
        (fun hmu => hI2.refs.heap _ l0 (by rw [hM2def]; exact RefAt_revoke.mpr hpos) ⟨r0, h0', hmu⟩)
    have hI3 : Inv env ext stk (lerase after x) st fr (Sem.newLoan M2 k t (some l0)).1 :=
      hI2.lift ⟨hm3, hI2.wf, fun y hy hyl hyi => by
        obtain ⟨u, hu, huok⟩ := hI2.held y hy hyl hyi
        exact ⟨u, hu, ValOK_keep hm2.loans (keepFor_newLoan hm2) (sitesIn_holder hyl) huok⟩⟩
        (Frozen.newLoan_child hm2 h0' hwi0) (OuterFree.none _ _)
        (hI2.tok.congr rfl rfl rfl rfl) (hI2.refs.congr (fun _ _ h => h) (fun l r h => ⟨r, newLoan_keep hm2 h, rfl⟩)
          fun _ h => HeapKid.of_newLoan hm2.loans hm2.loans_fresh (fun q hq => by
            simp only [Option.some.injEq] at hq; subst hq; exact ⟨newLoan_lt hm2.loans_fresh h0', r0, h0', hwi0⟩) h)
        (hI2.hinv.newLoan hm2.loans hm2.loans_fresh fun q rq hq hrq => by
          simp only [Option.some.injEq] at hq; subst hq; rw [h0'] at hrq; cases hrq; exact hwi0)
        (InvW.newLoan hI2)
    have hl2lt : l0 < M2.nextL := newLoan_lt hm2.loans_fresh h0'
    have hnew : (Sem.newLoan M2 k t (some l0)).1.loans M2.nextL =
        some { kind := k, addr := t, parent := some l0, active := true } := by
      simp [newLoan_fst]
    have hval : ValOK env fr ext (Sem.newLoan M2 k t (some l0)).1
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).set
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).ty
        (.lf (.ref t (Sem.newLoan M2 k t (some l0)).2)) := by
      have hnp : ¬ Pure M1 l0 → ¬ Pure (Sem.newLoan M2 k t (some l0)).1 M2.nextL := by
        intro hn hp
        apply hn
        have h1 : Pure (Sem.newLoan M2 k t (some l0)).1 l0 := fun e he re q rq hre hq hrq =>
          hp e (chainOf_sub hm3.loans hnew rfl e he) re q rq hre hq hrq
        have h2 : Pure M2 l0 := Pure.of_spare hm2.loans
          (fun d hd => by obtain ⟨rd, hrd, -⟩ := hch2 d hd; rw [newLoan_keep hm2 hrd, hrd]) h1
        exact Pure.of_spare hM1.loans hs2 h2
      refine ⟨_, rfl, t, _, _, rfl, hnew, rfl, rfl, rfl, ?_, ?_⟩
      rotate_left
      · rcases hst with ⟨L, k', a', pt', hLS, hwitL, hk', hst⟩ | ⟨hpt, hfa, hn⟩
        · exact Or.inl ⟨L, k', a', pt', hWS L hLS, hwitL, fun h => hk' (hkk h), hst⟩
        · exact Or.inr ⟨hpt, hfa, by rw [newLoan_snd]; exact hnp hn⟩
      intro d hd
      rw [newLoan_snd, chainOf_newLoan_self hm2.loans hm2.loans_fresh (fun q hq => by cases hq; exact hl2lt)]
        at hd
      rcases List.mem_cons.mp hd with rfl | hd
      · refine ⟨_, hnew, rfl, ?_, ?_⟩
        · rcases hst with ⟨L, k', a', pt', hLS, hwitL, hk', hst⟩ | ⟨-, -, hn⟩
          · exact Or.inl ⟨L, k', a', pt', hWS L hLS, hwitL, hst.within, fun h => hk' (hkk h)⟩
          · exact Or.inr (hnp hn)
        intro q rq hq hrq hkq pos hr
        simp only [Option.some.injEq] at hq; subst hq
        rw [newLoan_keep hm2 h0', Option.some.injEq] at hrq; subst hrq
        have hr1 : RefAt M1 pos l0 := by
          have := (RefAt_newLoan (m := M2)).mp hr
          rw [hM2def] at this; exact RefAt_revoke.mp this
        have hpe := hI1.refs.uniq pos _ l0 hr1 hpos ⟨r0, h0, hkq⟩
        subst hpe
        exact ⟨.site site, hmem, { place := p, kind := k }, hsite, hpd, hp, rfl, rfl, hrt⟩
      · have hch3 : ChainOK env fr ext (Sem.newLoan M2 k t (some l0)).1 (· ∈ (getH st p.root).set l) l0 :=
          hch2.keep hm2.loans (fun d hd => by obtain ⟨rd, hrd, -⟩ := hch2 d hd; rw [newLoan_keep hm2 hrd, hrd])
            (fun e _ re q _ _ _ pos hr => RefAt_newLoan.mp hr)
        have := hch3.mono (fun L' hL' => hWS L' hL') d
          (by rw [chainOf_newLoan hm2.loans hm2.loans_fresh hl2lt]; exact hd)
        exact this
    have hv' := buildSlots_part hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hval
    have hvalW : ValW (⟨env, ext, lerase after x, st, fr⟩ :: stk) (Sem.newLoan M2 k t (some l0)).1 env fr ext
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).set
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).ty
        (.lf (.ref t (Sem.newLoan M2 k t (some l0)).2)) := by
      intro pt' a' l' r hmut hr hra' hra Z hZ z hz hza hzl hzi i lh lz h1 h2
      simp only [borrowAV] at hmut
      cases k
      · exact hmut.elim
      obtain ⟨hpt', hv⟩ := hmut
      simp only [Val.lf.injEq, LV.ref.injEq] at hv
      obtain ⟨hta', -⟩ := hv
      have htf : t.fld = none := by rw [hta', hza]; rfl
      have hqn : p.qf = none := by
        cases hq : p.qf with
        | none => rfl
        | some j =>
          rw [hq] at hrt; simp only [refTarget] at hrt
          split at hrt
          · simp only [Res.ok.injEq] at hrt; rw [← hrt] at htf; simp at htf
          · cases hrt
      rw [hqn] at hrt; simp only [refTarget, Res.ok.injEq] at hrt
      have hta : a = Z.fr.addr z none := by rw [← hadr, hrt, hta', hza]
      have hpp : pt = pt0 := by
        rcases hqf with ⟨-, hpty⟩ | ⟨j, f, hq, -⟩
        · rw [hpty, toTy_toPointee, Option.some.injEq] at hpt; exact hpt.symm
        · rw [hqn] at hq; cases hq
      rw [hpt', hpp] at h1
      have hk0 : k0 = .mut := hkk rfl
      subst hk0
      obtain ⟨hmutH, hlok⟩ := holder_mutAt henv hp hal hv0ok hty hcell
      have hc1 : cellAt M1 (fr.addr p.root none) = some v1 := by
        rw [hM1def, cellAt_revoke]; exact cellAt_local hal
      have hHW := hI1.w _ List.mem_cons_self p.root hp hrl hinit v1 hc1
      have hset : ∀ n, n ∈ (borrowAV st (env.local p.root).nslots site .mut pt ((getH st p.root).set l) p.root).set lh ↔
          n ∈ (getH st p.root).set lh := by
        intro n
        cases lh with
        | static => simp [AV.set, Holder.set]
        | v j =>
          have hj := hlok _ (List.mem_of_getElem? h1)
          simp only [ltOK, decide_eq_true_eq] at hj
          rw [borrowAV_set_lt hj]
      have key : ∀ Z' ∈ (⟨env, ext, lunion (lerase after x) [p.root], st, fr⟩ :: stk : List SFrame),
          Z'.env = Z.env → Z'.fr = Z.fr → Z'.ext = Z.ext → Z'.st = Z.st → z ∈ Z'.live →
          WInc env fr ext ((borrowAV st (env.local p.root).nslots site .mut pt ((getH st p.root).set l) p.root).set lh)
            Z.env Z.fr Z.ext ((getH Z.st z).set lz) ∧
          ∀ j, lz = .v j → (Z.env.local z).ty.slotInv Z.env.adts j = true →
            WInc Z.env Z.fr Z.ext ((getH Z.st z).set lz) env fr ext
              ((borrowAV st (env.local p.root).nslots site .mut pt ((getH st p.root).set l) p.root).set lh) := by
        intro Z' hZ' he hf hx' hs hzl'
        obtain ⟨e', x', l'', s', f'⟩ := Z'
        dsimp only at he hf hx' hs hzl'
        subst he hf hx' hs
        obtain ⟨hF1, hB1⟩ := hHW pt0 a l0 r0 hmutH h0 ha0 hadr _ hZ' z hz hta hzl' hzi i lh lz h1 h2
        exact ⟨hF1.mono (fun n hn => (hset n).mp hn) (fun _ h => h),
          fun j hj hinv => (hB1 j hj hinv).mono (fun _ h => h) fun n hn => (hset n).mpr hn⟩
      rcases List.mem_cons.mp hZ with rfl | hZ
      · exact key _ List.mem_cons_self rfl rfl rfl rfl (by simp at hzl ⊢; exact Or.inl hzl)
      · exact key _ (List.mem_cons_of_mem _ hZ) rfl rfl rfl rfl hzl
    have hvw' := buildSlots_partW hb (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvalW
    refine Safe.bind (storeLocal_sound hI3 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
      hvw' Flight.nil (by rw [newLoan_snd]; exact unpinned_newLoan hm2 hI2.refs (fun q hq => by cases hq; exact hl2lt))) ?_
    rintro m3 ⟨hI4, -⟩
    exact ⟨rfl, rfl, hI4 after (fun y hy hxy => by simp [hy, hxy])⟩
  rw [exec_assign]
  simp only [evalRv, borrowPlace, hpd, ite_true, hhold, res_bind_ok, huse, h0, hnshr, Bool.false_eq_true,
    ite_false]
  rcases hqf with ⟨hq, hpty⟩ | ⟨j, f, hq, hf, hpty⟩
  · rw [hpty, toTy_toPointee, Option.some.injEq] at hpt
    subst hpt
    have hread2 : readCell (revoke M1 (some l0) a (k == .mut)) a = .ok w :=
      readCell_ok (by rw [cellAt_revoke]; exact hw) (PtVal_ne_uninit hpw)
    simp only [refTarget, hq, res_bind_ok, hread2]
    exact hfin a (Or.inl rfl) (by rw [hadr]; simp [refTarget, hq])
      (htop.imp (fun ⟨L, k', a', pt', hLS, hwitL, hk', hsubL⟩ =>
        ⟨L, k', a', pt', hLS, hwitL, hk', hsubL.deref (by simp [refTarget, hq]) (Or.inl ⟨hq, rfl⟩)⟩) id)
  · rw [hpty] at hpt
    simp only [refTarget, hq]
    cases hfa : a.fld with
    | some _ => simp [hfa]; exact Safe.stuck
    | none =>
    simp only [hfa, Option.isNone_none, ite_true, res_bind_ok]
    have hrt : refTarget a (some j) = .ok { a with fld := some j } := by simp [refTarget, hfa]
    rcases htop with ⟨L1, k1, a1, pt1, hLS, hwitL, hk', hsubL⟩ | ⟨rfl, -, -⟩
    rotate_left
    · simp [Pointee.toTy, Ty.field] at hf
    have hst := hsubL.deref hrt (Or.inr ⟨j, f, rfl, hf, hpt⟩)
    cases pt0 with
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
    | some x0 =>
    obtain ⟨n0, rfl⟩ : ∃ n0, x0 = .int n0 := by
      obtain ⟨bb, rfl, -⟩ := toPointee_base hpt
      have hgb : g = .base bb := by cases g <;> simp_all [Leaf.subst]
      obtain ⟨hj1, hxe⟩ := List.getElem?_eq_some_iff.mp hj
      have hgj := List.getElem?_eq_some_iff.mp hg
      have h5j := h5 j hgj.1 hj1
      simp only [hgj.2, hgb] at h5j
      obtain ⟨n, hn⟩ := h5j
      exact ⟨n, hxe.symm.trans hn⟩
    have hread2 : readCell (revoke M1 (some l0) { a with fld := some j } (k == .mut)) { a with fld := some j } =
        .ok (.lf (.int n0)) :=
      readCell_ok (by rw [cellAt_revoke]; simp [hct, hj]) (by simp)
    simp only [hread2, res_bind_ok]
    exact hfin _ (Or.inr ⟨j, hfa, rfl⟩) (by rw [hadr, hq]; exact hrt) (Or.inl ⟨L1, k1, a1, pt1, hLS, hwitL, hk', hst⟩)

end Borrowck.Proof
