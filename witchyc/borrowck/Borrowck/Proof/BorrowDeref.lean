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

theorem MutAt_refLeaf {adts : List AdtDecl} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (h : MutAt adts ty v pt a l) : RefLeaf adts ty v pt a l := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h.elim
    | ref k lt p => cases k; exact h.elim; exact h
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, lt, q, hd, hvr, hv, hf, hpt, hfs⟩ := h
    exact ⟨tag, fs, d, vr, i, .mut, lt, q, hd, hvr, hv, hf, hpt, hfs⟩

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

/-- A holder's reference's pointee lifetimes are slots of the holder. -/
theorem holder_lts {x : Nat} {pf : Option Nat} {k l pt}
    (henv : EnvOK env) (hx : x < env.N)
    (hty : (pf = none ∧ (env.local x).ty = .leaf (.ref k l pt)) ∨
      (∃ i, pf = some i ∧ (env.local x).ty.field env.adts i = some (.ref k l pt))) :
    ∀ lt ∈ pt.lts, ltOK (env.local x).nslots lt = true := by
  have htok := henv x hx
  rcases hty with ⟨-, hty⟩ | ⟨i, -, hf⟩
  · rw [hty] at htok
    exact fun lt hlt => tyOK_lts htok lt (by simp [Ty.lts, Leaf.lts, hlt])
  · cases hlt : (env.local x).ty with
    | leaf t => rw [hlt] at hf; simp [Ty.field] at hf
    | adt b args =>
      rw [hlt] at hf htok
      simp only [tyOK, Bool.and_eq_true, List.all_eq_true] at htok
      obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
      have hlts := fieldTy_lts (adtOK_field htok.2 hd (by simp [hvr]) (List.mem_of_getElem? hg)) htok.1
      rw [← hfg] at hlts
      intro lt hlt
      exact hlts lt (by simp [Ty.lts, Leaf.lts, hlt])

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
  obtain ⟨hinit, pi, pt, hpi, hpt, hshr, hacc, hown, hself, slots, hb, ha⟩ := checkAssign_borrow hc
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
  obtain ⟨r0, w, h0, ha0, hk0, hadr, hch0, hw, hpw, hlive0, -⟩ := ref_target hI1 hlv1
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
      (∀ b as, pt = .adt b as → t = a ∧ pt0 = pt) →
      Safe (do
        let m2 ← storeLocal fr (Sem.newLoan (revoke M1 (some l0) t (k == .mut)) k t (some l0)).1 x
          (.lf (.ref t (Sem.newLoan (revoke M1 (some l0) t (k == .mut)) k t (some l0)).2))
        .ok (fr, m2, Outcome.normal)) (fun r =>
          r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1) := by
    intro t ht hrt hst hT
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
        exact ⟨u, hu, ValOK_keep hm2.loans (keepFor_newLoan hm2) (sitesIn_holder hyl) huok⟩,
        fun y hy hyl hyi u hu => (hI2.tgt y hy hyl hyi u hu).newLoan hm2
          (hI2.held_lt _ List.mem_cons_self y hy hyl hyi u hu)⟩
        (Frozen.newLoan_child hm2 h0' hwi0) (OuterFree.none _ _)
        (hI2.tok.congr rfl rfl rfl rfl) (hI2.refs.congr (fun _ _ h => h) (fun l r h => ⟨r, newLoan_keep hm2 h, rfl⟩)
          fun _ h => HeapKid.of_newLoan hm2.loans hm2.loans_fresh (fun q hq => by
            simp only [Option.some.injEq] at hq; subst hq; exact ⟨newLoan_lt hm2.loans_fresh h0', r0, h0', hwi0⟩) h)
        (hI2.hinv.newLoan hm2.loans hm2.loans_fresh fun q rq hq hrq => by
          simp only [Option.some.injEq] at hq; subst hq; rw [h0'] at hrq; cases hrq; exact hwi0)
        (InvW.newLoan hI2) (InvB.newLoan hI2)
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
    have hvalB : ValB (⟨env, ext, lerase after x, st, fr⟩ :: stk) (Sem.newLoan M2 k t (some l0)).1 env fr ext
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).set
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).ty
        (.lf (.ref t (Sem.newLoan M2 k t (some l0)).2)) := by
      intro b as a' l' r hmut hr hra' hra G hG z hz hzl hzi wz hwz pt' a2 q rq hmq hrq haq hraq hq hql
      simp only [borrowAV] at hmut
      cases k
      · exact hmut.elim
      obtain ⟨hpt', hv⟩ := hmut
      simp only [Val.lf.injEq, LV.ref.injEq] at hv
      obtain ⟨-, hl'⟩ := hv
      subst hl'
      obtain ⟨-, hpp⟩ := hT b as hpt'.symm
      have hk0 : k0 = .mut := hkk rfl
      subst hk0
      obtain ⟨hmutH, hlok⟩ := holder_mutAt henv hp hal hv0ok hty hcell
      rw [hpp, ← hpt'] at hmutH hlok
      rw [newLoan_snd] at hq hql
      rw [chainOf_newLoan_self hm2.loans hm2.loans_fresh (fun q hq => by cases hq; exact hl2lt)] at hq
      rcases List.mem_cons.mp hq with hqn | hq
      · exact absurd hqn hql
      simp only [ancOf] at hq
      rw [hM2def, chainOf_revoke'] at hq
      obtain ⟨rd, hrd, -⟩ := hch0 q hq
      have hqlt : q < M2.nextL := Nat.lt_of_not_le fun hc => by
        have := hm2.loans_fresh q hc
        rw [hs2 q hq, hrd] at this; cases this
      rw [newLoan_loans_lt hqlt, hs2 q hq] at hrq
      have hcz : cellAt M1 (G.fr.addr z none) = some wz := by
        rw [← hwz, newLoan_fst, hM2def]; rfl
      have hc1 : cellAt M1 (fr.addr p.root none) = some v1 := by
        rw [hM1def, cellAt_revoke]; exact cellAt_local hal
      -- the new reference's sets at the pointee's lifetimes are the holder's
      have hsetμ : ∀ μ : Lt, ∀ n, n ∈ (borrowAV st (env.local p.root).nslots site .mut pt ((getH st p.root).set l)
          p.root).set (μ.subst as) → n ∈ (getH st p.root).set (μ.subst as) := by
        intro μ n hn
        cases hμ : μ.subst as with
        | static => rw [hμ] at hn; simp [AV.set, Holder.set] at hn
        | v j =>
          rw [hμ] at hn
          have hmem : Lt.v j ∈ as := by
            cases μ with
            | static => simp [Lt.subst] at hμ
            | v i =>
              simp only [Lt.subst, List.getD_eq_getElem?_getD] at hμ
              cases hg : as[i]? with
              | none => rw [hg] at hμ; simp at hμ
              | some x => rw [hg] at hμ; simp at hμ; subst hμ; exact List.mem_of_getElem? hg
          have hj := hlok _ (by simpa [Pointee.lts] using hmem)
          simp only [ltOK, decide_eq_true_eq] at hj
          rwa [borrowAV_set_lt hj] at hn
      have hFm : G ∈ (⟨env, ext, lunion (lerase after x) [p.root], st, fr⟩ :: stk : List SFrame) ∧ z ∈ G.live ∨
          G = ⟨env, ext, lerase after x, st, fr⟩ := by
        rcases List.mem_cons.mp hG with rfl | hG
        · exact Or.inr rfl
        · exact Or.inl ⟨List.mem_cons_of_mem _ hG, hzl⟩
      have hHB := hI1.b _ List.mem_cons_self p.root hp hrl hinit v1 hc1
      by_cases hq0 : q = l0
      · subst hq0
        have hFI : FInv G.env G.ext G.live G.st G.fr M1 := by
          rcases List.mem_cons.mp hG with rfl | hG
          · exact (hI1.anti hsub).toFInv
          · exact hI1.outer G hG
        obtain ⟨vy', haly⟩ := local_alloc hFI.mem hz
        rw [cellAt_local haly, Option.some.injEq] at hcz; subst hcz
        obtain ⟨pf, hra2⟩ := refAt_local haly (MutAt_loans hmq)
        have he := hI1.refs.uniq _ _ q hra2 hpos ⟨r0, h0, hkr rfl⟩
        have hyl' : z < G.fr.la.length := by rw [hFI.mem.la_len]; exact hz
        have hpl : p.root < fr.la.length := by rw [hM1.la_len]; exact hp
        have hae : G.fr.la[z] = fr.la[p.root] := by
          rw [← addr_aid (pf := pf) hyl', ← addr_aid (pf := p.pf) hpl, he]
        rcases List.mem_cons.mp hG with rfl | hG
        · have hyr : z = p.root := (List.Nodup.getElem_inj hM1.la_nodup).mp hae
          subst hyr
          dsimp only at haly hmq ⊢
          have hal1 : M1.allocs (fr.addr p.root none).aid = some { live := true, cells := [v1] } := by
            rw [hM1def, revoke_allocs]; exact hal
          rw [hal1, Option.some.injEq] at haly; cases haly
          have := RefLeaf_MutAt_eq hI1.refs hal1 ⟨r0, h0, hkr rfl⟩ (MutAt_refLeaf hmq) hmutH
          subst this
          exact ⟨as, rfl, fun μ => (WInc.refl _).mono (hsetμ μ) fun _ h => h⟩
        · exact absurd (keepLa_frame hG z hyl') (hae ▸ nodup_append_disj hI1.las (List.getElem_mem hpl))
      · have hG1 : ∃ G1 ∈ (⟨env, ext, lunion (lerase after x) [p.root], st, fr⟩ :: stk : List SFrame),
            G1.env = G.env ∧ G1.ext = G.ext ∧ G1.fr = G.fr ∧ G1.st = G.st ∧ z ∈ G1.live := by
          rcases hFm with ⟨hG1, hzl1⟩ | rfl
          · exact ⟨G, hG1, rfl, rfl, rfl, rfl, hzl1⟩
          · exact ⟨_, List.mem_cons_self, rfl, rfl, rfl, rfl, hsub z hzl⟩
        obtain ⟨⟨e1, x1, l1, s1, f1⟩, hG1, he1, hx1, hf1, hs1, hzl1⟩ := hG1
        dsimp only at he1 hx1 hf1 hs1 hzl1
        subst he1 hx1 hf1 hs1
        obtain ⟨as2, h1, h2⟩ := hHB b as a l0 r0 hmutH h0 ha0 hadr _ hG1 z hz hzl1 hzi wz hcz pt' a2 q rq hmq hrq
          haq hraq hq hq0
        exact ⟨as2, h1, fun μ => (h2 μ).mono (hsetμ μ) fun _ h => h⟩
    have hvw' := buildSlots_partW hb (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvalW
    -- what the new reference points at is what the holder's does, typed in the holder's sets
    have hvt : TgtOK env fr ext (Sem.newLoan M2 k t (some l0)).1
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).set
        (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).ty
        (.lf (.ref t (Sem.newLoan M2 k t (some l0)).2)) := by
      intro b as a' l' r hleaf hr hact hra
      simp only [borrowAV, RefLeaf] at hleaf
      obtain ⟨hptb, hv⟩ := hleaf
      simp only [Val.lf.injEq, LV.ref.injEq] at hv
      obtain ⟨rfl, -⟩ := hv
      obtain ⟨rfl, hpp⟩ := hT b as hptb.symm
      obtain ⟨_, _, r1, he1, h1, h2, -, h4, -⟩ := hlv
      cases he1
      have hleaf0 := holder_leaf hal hv0ok hty hcell
      rw [hpp, ← hptb] at hleaf0
      have hD := hI.tgt p.root hp hrl hinit v1 (cellAt_local hal) b as _ l0 r1 hleaf0 h1 h2 h4
      have hlts := holder_lts henv hp hty
      rw [hpp, ← hptb] at hlts
      let S0 : Lt → LSet := fun lt => if lt ∈ as then (getH st p.root).set lt else []
      have hS0 : SitesIn S0 (Covd st (lunion (lerase after x) [p.root])) := fun lt n hn => by
        simp only [S0] at hn; split at hn
        · exact sitesIn_holder hrl lt n hn
        · simp at hn
      have hkC : KeepFor env fr ext (fun n => ∃ lt ∈ as, Loan.site n ∈ (getH st p.root).set lt) M1 M2 := by
        rw [hM2def]
        refine ⟨fun W hW l hc => spare_deref hM1 hpd hp (ak := if k == .mut then .write else .read)
          (by cases k <;> simp) (fun n hn => ?_) h0 hch0.valid hw0 hpos hrt hc,
          fun _ _ _ h => RefAt_revoke.mp h, fun _ h => h.revoke⟩
        obtain ⟨lt, hlt, hn⟩ := hW n hn
        rw [← hptb] at hself
        exact List.all_eq_true.mp (List.all_eq_true.mp hself lt (by simpa [Pointee.lts] using hlt)) _ hn
      -- what a node the holder reaches holds, typed in the new reference's sets
      have hconv : ∀ b1 das w', (∀ lt ∈ das, lt = .static ∨ lt ∈ as) →
          TgtVal env fr ext m (getH st p.root).set b1 das w' →
          TgtVal env fr ext (Sem.newLoan M2 k t (some l0)).1
            (borrowAV st (env.local p.root).nslots site k pt ((getH st p.root).set l) p.root).set b1 das w' := by
        intro b1 das w' hdas hok'
        have h0v : TgtVal env fr ext m S0 b1 das w' :=
          TgtVal_sets_lts (fun L h => by simp [Holder.set] at h) (fun lt hlt L hL => by
            rcases hdas lt hlt with rfl | hin
            · simp [Holder.set] at hL
            · simp only [S0, hin, ite_true]; exact hL) hok'
        have h1v := TgtVal_keep hm.loans hkh hS0 h0v (TokKeep.of_eq (by rw [hM1def]; rfl))
        have h2v := TgtVal_keep hM1.loans hkC (fun lt n hn => by
          simp only [S0] at hn; split at hn
          · exact ⟨lt, by assumption, hn⟩
          · simp at hn) h1v (TokKeep.of_eq (by rw [hM2def]; rfl))
        have h3v := TgtVal_keep (C := fun _ => True) hm2.loans
          (keepFor_newLoan (k := k) (a := t) (par := some l0) hm2) (fun _ _ _ => trivial) h2v
        refine TgtVal_sets_lts (fun L h => by simp [S0, Holder.set] at h) (fun lt hlt L hL => ?_) h3v
        simp only [S0] at hL
        split at hL
        rotate_left
        · simp at hL
        cases lt with
        | static => simp [Holder.set] at hL
        | v j =>
          have hj := hlts (.v j) (by simpa [Pointee.lts, Ty.lts] using ‹_›)
          simp only [ltOK, decide_eq_true_eq] at hj
          simp only [borrowAV, AV.set, List.getD_eq_getElem?_getD]
          rw [List.getElem?_append_left (by simp [hj])]
          simpa [hj, Holder.set, List.getD_eq_getElem?_getD] using hL
      have hdm : Deact m.loans M2.loans := by
        rw [hM2def, hM1def]; exact (deact_revoke _ _ _ _).trans (deact_revoke _ _ _ _)
      have hnl : M2.nextL = m.nextL := by rw [hM2def, hM1def]; rfl
      have hcm : ∀ b, cellAt (Sem.newLoan M2 k t (some l0)).1 b = cellAt m b := by
        intro b; rw [newLoan_fst, hM2def, hM1def]; rfl
      have hsub : ∀ (das : List Lt) (q : Lt), q.subst das = .static ∨ q.subst das ∈ das := by
        intro das q
        cases q with
        | static => exact Or.inl rfl
        | v j =>
          simp only [Lt.subst, List.getD_eq_getElem?_getD]
          cases h : das[j]? with
          | none => exact Or.inl rfl
          | some x => exact Or.inr (List.mem_of_getElem? h)
      refine DeepOK.imp (fun das sas => das = sas ∧ ∀ lt ∈ das, lt = .static ∨ lt ∈ as)
        (fun das sas qs' ⟨he, hin⟩ => ⟨by rw [he], fun lt hlt => by
          obtain ⟨q, -, rfl⟩ := List.mem_map.mp hlt
          rcases hsub das q with h | h
          · exact Or.inl h
          · exact hin _ h⟩) rfl
        (fun l r r2 _ h1 h2 _ h3 => by
          have hlt : l < M2.nextL := hnl ▸ Nat.lt_of_not_le fun hle => by rw [hm.loans_fresh l hle] at h3; cases h3
          rw [newLoan_loans_lt hlt] at h1
          obtain ⟨r4, h4, hk4, ha4, -, hact4⟩ := hdm.1 l r h1
          rw [h3] at h4; cases h4
          exact ⟨hact4 h2, ha4.symm, hk4.symm⟩)
        (fun _ _ _ _ _ _ _ _ w2 hw2 _ => by rw [hcm]; exact hw2)
        (fun w2 hw2 _ => by rw [hcm]; exact hw2)
        (fun b2 das sas a2 w2 ⟨he, hin⟩ _ _ hv2 => by subst he; exact hconv _ _ _ hin hv2)
        ⟨rfl, fun lt hlt => Or.inr hlt⟩ hD
    refine Safe.bind (storeLocal_sound hI3 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
      hvw' (buildSlots_partB hb (List.mem_singleton_self _) (tyOK_lts (henv x hx))
        (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvalB) Flight.nil (by rw [newLoan_snd]; exact unpinned_newLoan hm2 hI2.refs (fun q hq => by cases hq; exact hl2lt))
      (buildSlots_tgt hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hvt)
      (buildSlots_tgtEdge hb (List.mem_singleton_self _) fun q hq => by
        rw [newLoan_snd] at hq ⊢; simp [mutLoans, Val.loans] at hq; rw [hq.1]
        exact noEdge_newLoan hm2 (fun q hq => by cases hq; exact hl2lt) _)) ?_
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
      (fun _ _ _ => ⟨rfl, rfl⟩)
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
    have hread2 : readCell (revoke M1 (some l0) { a with fld := some j } (k == .mut)) { a with fld := some j } =
        .ok (.lf x0) :=
      readCell_ok (by rw [cellAt_revoke]; simp [hct, hj]) (by simp)
    simp only [hread2, res_bind_ok]
    exact hfin _ (Or.inr ⟨j, hfa, rfl⟩) (by rw [hadr, hq]; exact hrt) (Or.inl ⟨L1, k1, a1, pt1, hLS, hwitL, hk', hst⟩)
      (fun b as h => by obtain ⟨bb, -, hb⟩ := toPointee_base hpt; rw [hb] at h; cases h)

end Borrowck.Proof
