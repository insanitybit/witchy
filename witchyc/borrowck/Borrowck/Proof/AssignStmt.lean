import Borrowck.Proof.Assign

/-! The statement `x := rv`. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem exec_assign (P : Program) (n : Nat) (fr : Frame) (m : Mem) (x : Nat) (rv : Rv) :
    exec P (n + 1) fr m (.assign x rv) =
      (do let (m1, v) ← evalRv P n fr m rv; let m2 ← storeLocal fr m1 x v; .ok (fr, m2, .normal)) := by
  rw [exec]

theorem loans_con_leaves (tag : Nat) (lvs : List LV) :
    (Val.con tag lvs).loans = (lvs.map Val.lf).flatMap Val.loans := by
  rw [loans_con]
  induction lvs with
  | nil => rfl
  | cons lv lvs ih => simp only [List.filterMap_cons, List.map_cons, List.flatMap_cons, loans_lf, ih]; cases refOf lv <;> rfl

theorem Unpinned.congr {stk live st m} {vs ws : List Val} (h : ws.flatMap Val.loans = vs.flatMap Val.loans)
    (hu : Unpinned env stk fr live st m vs) : Unpinned env stk fr live st m ws := by
  have hm : mutLoans m ws = mutLoans m vs := by simp only [mutLoans, h]
  exact ⟨hm ▸ hu.nodup, hm ▸ hu.free, by rw [hm, h]; exact hu.self, hm ▸ hu.held, by rw [hm]; exact hu.outer,
    hm ▸ hu.heap⟩

theorem noEdge_newLoan {m : Mem} (hm : MemOK env fr m) {k a par} (hpar : ∀ q, par = some q → q < m.nextL)
    (C : Nat → Prop) : NoEdge (Sem.newLoan m k a par).1 C m.nextL := by
  intro l hl e he re hre hpe
  simp only [newLoan_fst] at hre
  by_cases he' : e = m.nextL
  · subst he'; simp at hre; subst hre; simp at hpe; have := hpar _ hpe; omega
  · rw [upd_other _ _ he'] at hre
    obtain ⟨-, hpo⟩ := hm.loans.wf e re hre
    obtain ⟨-, rp, hrp, -⟩ := hpo _ hpe
    rw [hm.loans_fresh _ (Nat.le_refl _)] at hrp; cases hrp

theorem not_heapKid_newLoan {m : Mem} (hm : MemOK env fr m) {k a par} (hpar : ∀ q, par = some q → q < m.nextL) :
    ¬ HeapKid (Sem.newLoan m k a par).1 m.nextL := by
  rintro ⟨d, rd, rp, hre, hpe, -⟩
  simp only [newLoan_fst] at hre
  by_cases he' : d = m.nextL
  · subst he'; simp at hre; subst hre; simp at hpe; have := hpar _ hpe; omega
  · rw [upd_other _ _ he'] at hre
    obtain ⟨-, hpo⟩ := hm.loans.wf d rd hre
    obtain ⟨-, rp, hrp, -⟩ := hpo _ hpe
    rw [hm.loans_fresh _ (Nat.le_refl _)] at hrp; cases hrp

/-- A fresh loan is held nowhere and no chain goes through it. -/
theorem unpinned_newLoan {stk live st m} (hm : MemOK env fr m) (hr : RefInv m) {k a par}
    (hpar : ∀ q, par = some q → q < m.nextL) :
    Unpinned env stk fr live st (Sem.newLoan m k a par).1 [.lf (.ref a m.nextL)] := by
  have hsub : ∀ p ∈ mutLoans (Sem.newLoan m k a par).1 [.lf (.ref a m.nextL)], p = m.nextL := by
    intro p hp; simp [mutLoans, Val.loans] at hp; exact hp.1
  refine ⟨?_, fun p hp pos hra => ?_, fun p hp => by rw [hsub p hp]; exact noEdge_newLoan hm hpar _,
    fun p hp => by rw [hsub p hp]; exact noEdge_newLoan hm hpar _,
    fun F _ p hp => by rw [hsub p hp]; exact noEdge_newLoan hm hpar _,
    fun p hp => by rw [hsub p hp]; exact not_heapKid_newLoan hm hpar⟩
  · exact List.Nodup.sublist List.filter_sublist (by simp [Val.loans])
  · obtain ⟨r, h⟩ := hr.ex pos p hra
    rw [hsub p hp, hm.loans_fresh _ (Nat.le_refl _)] at h; cases h

theorem Inv.held_lt {stk L st m} (hI : Inv env ext stk L st fr m) :
    ∀ F ∈ (⟨env, ext, L, st, fr⟩ :: stk), ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes →
      ∀ v, cellAt m (F.fr.addr x none) = some v → ∀ l ∈ v.loans, l < m.nextL := by
  intro F hF x hx hxl hxi v hv l hl
  have hFI : FInv F.env F.ext F.live F.st F.fr m := by
    rcases List.mem_cons.mp hF with rfl | hF
    · exact hI.toFInv
    · exact hI.outer F hF
  obtain ⟨v', hv', hok⟩ := hFI.held x hx hxl hxi
  rw [hv, Option.some.injEq] at hv'; subst hv'
  obtain ⟨lt, hc⟩ := hok.chain hl
  obtain ⟨rd, hrd, -⟩ := hc l (mem_chainOf_self m l)
  exact Nat.lt_of_not_le fun h => by rw [hFI.mem.loans_fresh l h] at hrd; cases hrd

theorem newLoan_loans_lt {m : Mem} {k a par l} (hl : l < m.nextL) :
    (Sem.newLoan m k a par).1.loans l = m.loans l := by
  simp only [newLoan_fst, upd, Nat.ne_of_lt hl, ite_false]

/-- A new loan changes no holder's view. -/
theorem InvW.newLoan {stk L st m} (hI : Inv env ext stk L st fr m) {k a par} :
    InvW (⟨env, ext, L, st, fr⟩ :: stk) (Sem.newLoan m k a par).1 :=
  hI.w.stepH (FramesLE.refl _) (fun _ _ _ _ _ _ => rfl) fun F hF x hx hxl hxi v hv l hl r' h1 h2 =>
    ⟨r', by rw [newLoan_loans_lt (hI.held_lt F hF x hx hxl hxi v hv l hl)] at h1; exact h1, h2, rfl⟩

/-- A new loan changes no holder's view. -/
theorem InvB.newLoan {stk L st m} (hI : Inv env ext stk L st fr m) {k a par} :
    InvB (⟨env, ext, L, st, fr⟩ :: stk) (Sem.newLoan m k a par).1 :=
  hI.b.stepH (FramesLE.refl _) (fun _ _ _ _ _ _ => rfl) fun F hF x hx hxl hxi v hv l hl r' h1 h2 =>
    have hlt := hI.held_lt F hF x hx hxl hxi v hv l hl
    ⟨r', by rw [newLoan_loans_lt hlt] at h1; exact h1, h2, rfl,
      chainOf_newLoan hI.mem.loans hI.mem.loans_fresh hlt⟩

/-- A new loan keeps what old references point at typed. -/
theorem DeepOK.newLoan {m : Mem} {S : Lt → LSet} {b : Nat} {as : List Lt} {a : Addr}
    (h : DeepOK env fr ext m S b as a) (hm : MemOK env fr m) {k a' par} :
    DeepOK env fr ext (Sem.newLoan m k a' par).1 S b as a :=
  DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
    (fun l r r0 _ h1 h2 _ h3 => by
      have hlt : l < m.nextL := Nat.lt_of_not_le fun hle => by rw [hm.loans_fresh l hle] at h3; cases h3
      rw [newLoan_loans_lt hlt, h3] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
    (fun _ _ _ _ _ _ _ _ w hw _ => by rw [newLoan_fst]; exact hw)
    (fun w hw _ => by rw [newLoan_fst]; exact hw)
    (fun _ _ _ _ _ h _ _ hv => h ▸ TgtVal_keep (C := fun _ => True) hm.loans (keepFor_newLoan hm)
      (fun _ _ _ => trivial) hv) rfl h

theorem TgtOK.newLoan {m : Mem} {S : Lt → LSet} {ty : Ty} {v : Val} (h : TgtOK env fr ext m S ty v)
    (hm : MemOK env fr m) (hlt : ∀ l ∈ v.loans, l < m.nextL) {k a par} :
    TgtOK env fr ext (Sem.newLoan m k a par).1 S ty v := by
  intro b as a' l r hleaf hr hact hra
  rw [newLoan_loans_lt (hlt l (RefLeaf_loans hleaf))] at hr
  exact (h b as a' l r hleaf hr hact hra).newLoan hm

theorem lts_of_toPointee {t : Ty} {pt : Pointee} (h : t.toPointee = some pt) : t.lts = pt.lts := by
  cases t with
  | leaf l =>
    cases l with
    | base b => simp only [Ty.toPointee, Option.some.injEq] at h; subst h; rfl
    | ref _ _ _ => simp [Ty.toPointee] at h
  | adt a as => simp only [Ty.toPointee, Option.some.injEq] at h; subst h; rfl

theorem borrowAV_set_lt {st : AState} {nv n k pt inh root j} (hj : j < nv) :
    (borrowAV st nv n k pt inh root).set (.v j) = (getH st root).set (.v j) := by
  simp only [borrowAV, AV.set, Holder.set, List.getD_eq_getElem?_getD]
  rw [List.getElem?_append_left (by simp [hj])]
  simp [hj]

/-- A value is typed in any sets that contain its sets at its type's lifetimes. -/
theorem ValOK_sets_lts {M : Mem} {S S' : Lt → LSet} {t : Ty} (hS : ∀ L, L ∉ S .static)
    (h : ∀ lt ∈ t.lts, ∀ L, L ∈ S lt → L ∈ S' lt) {w : Val} (hw : ValOK env fr ext M S t w) :
    ValOK env fr ext M S' t w :=
  ValOK_transfer hS rfl (fun dl sl hds L hL => by
    obtain ⟨i, hi, heq⟩ := List.mem_iff_getElem.mp hds
    simp only [List.getElem_zip, Prod.mk.injEq] at heq
    obtain ⟨rfl, rfl⟩ := heq
    exact h _ (List.getElem_mem _) L hL) hw

theorem TgtVal_sets_lts {M : Mem} {S S' : Lt → LSet} {b : Nat} {as : List Lt} (hS : ∀ L, L ∉ S .static)
    (h : ∀ lt ∈ as, ∀ L, L ∈ S lt → L ∈ S' lt) {w : Val} (hw : TgtVal env fr ext M S b as w) :
    TgtVal env fr ext M S' b as w :=
  TgtVal_transfer hS rfl (fun dl sl hds L hL => by
    obtain ⟨i, hi, heq⟩ := List.mem_iff_getElem.mp hds
    simp only [List.getElem_zip, Prod.mk.injEq] at heq
    obtain ⟨rfl, rfl⟩ := heq
    exact h _ (List.getElem_mem _) L hL) hw

theorem assign_use_sound {P n after st st' m x o} (henv : EnvOK env)
    (hI : Inv env ext stk (lunion (lerase after x) o.uses) st fr m) (hx : x < env.N) (hok : opOK env.N o = true)
    (hc : checkAssign env st after x (.use o) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.use o))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨av, st1, slots, he, hb, ha⟩ := checkAssign_use hc
  rw [exec_assign]
  simp only [evalRv]
  refine Safe.bind (evalOperand_sound hI (fun y hy => hy) (fun y hy => by simp [hy]) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, -, -, -, -, hmv, hun, -, hvw, hvt, hve, -, -, hvb, -⟩
  have hv' := buildSlots_part hb (by simp) (tyOK_lts (henv x hx)) hv
  have hvw' := buildSlots_partW hb (by simp) (tyOK_lts (henv x hx)) (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvw
  have hvb' := buildSlots_partB hb (by simp) (tyOK_lts (henv x hx)) (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvb
  refine Safe.bind (storeLocal_sound hI1 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
    hvw' hvb' hmv.2.1 hun (buildSlots_tgt hb (by simp) (tyOK_lts (henv x hx)) hvt) (buildSlots_tgtEdge hb (by simp) hve)) ?_
  rintro m2 ⟨hI2, -⟩
  exact ⟨rfl, rfl, hI2 after (fun y hy hxy => by simp [hy, hxy])⟩

theorem assign_borrow_sound {P n after st st' m x site k p} (henv : EnvOK env)
    (hsite : env.site site = some { place := p, kind := k })
    (hI : Inv env ext stk (lunion (lerase after x) [p.root]) st fr m) (hx : x < env.N) (hp : p.root < env.N)
    (hpd : p.deref = false)
    (hc : checkAssign env st after x (.borrow site k p) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.borrow site k p))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨hinit, pi, pt, hpi, hpt, -, hacc, -, hself, slots, hb, ha⟩ := checkAssign_borrow hc
  simp only [hpd, Bool.false_eq_true, ite_false] at hb
  have hm := hI.mem
  have hq := placeInfo_qf hpi hpd
  have hpi' : placeInfo env.adts env.locals { root := p.root, pf := p.pf } = some pi := by
    rw [← place_eq_local hpd hq]; exact hpi
  have hlive : ∀ y ∈ lerase after x, y ∈ lunion (lerase after x) [p.root] := by
    intro y hy; simp at hy ⊢; exact Or.inl hy
  have hk := keep_owner (ext := ext) (w := k == .mut) hm hpd hp (by cases k <;> simp) hacc
  have hI1 := hI.access (m' := revoke m none (fr.addr p.root p.pf) (k == .mut)) hlive rfl rfl rfl
    (deact_revoke _ _ _ _) hk (frozen_owner hI.las hm hp p.pf _) rfl
  obtain ⟨v0, hal⟩ := local_alloc hm hp
  obtain ⟨v1, hv1, hv1ok⟩ := hI.held p.root hp (by simp) hinit
  rw [cellAt_local hal, Option.some.injEq] at hv1
  rw [← hv1] at hv1ok
  obtain ⟨w, hw, hwok⟩ := place_value hal hv1ok hpi'
  have hread : readCell (revoke m none (fr.addr p.root p.pf) (k == .mut)) (fr.addr p.root p.pf) = .ok w :=
    readCell_ok (by rw [cellAt_revoke]; exact hw) (ValOK_ne_uninit hwok)
  rw [exec_assign]
  simp only [evalRv, borrowPlace, hpd, Bool.false_eq_true, ite_false, hread, res_bind_ok]
  -- the new loan
  have hm2 : MemOK env fr (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k
      (fr.addr p.root p.pf) none).1 := by
    refine hI1.mem.newLoan ?_ ?_ ?_
    · intro i r hi hact hov
      obtain ⟨hw', hk'⟩ := revoke_then_disj hi hact hov
      refine ⟨?_, hk'⟩
      cases k <;> simp_all
    · have hp' : p.root < fr.la.length := by rw [hm.la_len]; exact hp
      rw [addr_aid hp']; exact hm.la_lt _ hp'
    · intro z hz hza
      have hp' : p.root < fr.la.length := by rw [hm.la_len]; exact hp
      rw [addr_aid hp'] at hza
      have hzr : z = p.root := ((List.Nodup.getElem_inj hm.la_nodup).mp hza).symm
      subst hzr
      obtain ⟨w', hw', hpw⟩ := place_cell (pf := p.pf) hal hv1ok hpi' hpt
      exact ⟨pi, pt, w', rfl, hpi', hpt, by rw [cellAt_revoke]; exact hw', hpw⟩
  have hI2 : Inv env ext stk (lerase after x) st fr
      (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).1 :=
    hI1.lift ⟨hm2, hI1.wf, fun y hy hyl hyi => by
      obtain ⟨u, hu, huok⟩ := hI1.held y hy hyl hyi
      exact ⟨u, hu, ValOK_keep hI1.mem.loans (keepFor_newLoan hI1.mem) (sitesIn_holder hyl) huok⟩,
      fun y hy hyl hyi u hu => (hI1.tgt y hy hyl hyi u hu).newLoan hI1.mem
        (hI1.held_lt _ List.mem_cons_self y hy hyl hyi u hu)⟩
      (Frozen.newLoan hI1.las hI1.mem (local_mem hm hp p.pf)) (OuterFree.none _ _)
      (hI1.tok.congr rfl rfl rfl rfl) (hI1.refs.congr (fun _ _ h => h) (fun l r h => ⟨r, newLoan_keep hI1.mem h, rfl⟩)
        fun _ h => HeapKid.of_newLoan hI1.mem.loans hI1.mem.loans_fresh (fun q hq => by cases hq) h)
      (hI1.hinv.newLoan hI1.mem.loans hI1.mem.loans_fresh fun q rq hq => by cases hq) (InvW.newLoan hI1)
      (InvB.newLoan hI1)
  -- the value
  have hval : ValOK env fr ext (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k
      (fr.addr p.root p.pf) none).1
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).set
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).ty
      (.lf (.ref (fr.addr p.root p.pf)
        (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).2)) := by
    have hnew : (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).1.loans
        (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).2 =
        some { kind := k, addr := fr.addr p.root p.pf, parent := none, active := true } := by
      simp [newLoan_fst, newLoan_snd]
    have hmem : Loan.site site ∈ (borrowAV st (env.local p.root).nslots site k pt [] p.root).set
        (.v (env.local p.root).nslots) := by
      simp [borrowAV, AV.set, List.getD_eq_getElem?_getD, List.getElem?_append_right]
    have hwit : Wit env fr ext (.site site) k (fr.addr p.root p.pf) pt :=
      ⟨{ place := p, kind := k }, pi, hsite, rfl, hpd, hp, hpi, hpt, rfl⟩
    refine ⟨_, rfl, fr.addr p.root p.pf, _, _, rfl, hnew, rfl, rfl, rfl, ?_,
      Or.inl ⟨.site site, k, _, pt, hmem, hwit, id, Or.inl ⟨rfl, rfl⟩⟩⟩
    intro d hd
    rw [chainOf_root hnew rfl, List.mem_singleton] at hd; subst hd
    exact ⟨_, hnew, rfl, Or.inl ⟨.site site, k, _, pt, hmem, hwit, Within.refl _, id⟩,
      fun p' _ h => by cases h⟩
  have hv' := buildSlots_part hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hval
  have hvalW : ValW (⟨env, ext, lerase after x, st, fr⟩ :: stk)
      (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).1 env fr ext
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).set
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).ty
      (.lf (.ref (fr.addr p.root p.pf)
        (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).2)) := by
    intro pt' a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
    simp only [borrowAV] at hmut
    cases k
    · exact hmut.elim
    obtain ⟨hpt', hv⟩ := hmut
    rw [hpt'] at h1
    simp only [Val.lf.injEq, LV.ref.injEq] at hv
    obtain ⟨rfl, -⟩ := hv
    have hp' : p.root < fr.la.length := by rw [hm.la_len]; exact hp
    rcases List.mem_cons.mp hZ with rfl | hZ
    · obtain ⟨hzr, hpf⟩ := addr_inj hm.la_nodup hp' hz hza.symm
      subst hzr
      obtain ⟨loc, hloc, hcase⟩ := placeInfo_local hpi'
      rcases hcase with ⟨-, hty⟩ | ⟨i', f, hpf', -⟩
      rotate_left
      · rw [hpf'] at hpf; cases hpf
      rw [← local_eq hloc] at hty
      have hpte : pt.lts = (env.local p.root).ty.lts := by
        rw [← lts_of_toPointee hpt, hty]
      rw [hpte] at h1
      have h12 : lh = lz := by
        have := h1.symm.trans h2; simpa using this
      rw [h12]
      have hset : (borrowAV st (env.local p.root).nslots site .mut pt [] p.root).set lz =
          (getH st p.root).set lz := by
        cases lz with
        | static => rfl
        | v j =>
          have := tyOK_lts (henv p.root hp) (.v j) (List.mem_of_getElem? h2)
          exact borrowAV_set_lt (by simpa [ltOK] using this)
      rw [hset]
      exact ⟨WInc.refl _, fun _ _ _ => WInc.refl _⟩
    · exfalso
      have hz' : z < Z.fr.la.length := hz
      have := congrArg Addr.aid hza
      rw [addr_aid hp', addr_aid hz'] at this
      exact nodup_append_disj hI.las (List.getElem_mem hp') (this ▸ keepLa_frame hZ z hz')
  have hvw' := buildSlots_partW hb (List.mem_singleton_self _) (tyOK_lts (henv x hx))
    (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvalW
  -- what the new reference points at is the borrowed place's value, typed in the root's sets
  have hvt : TgtOK env fr ext (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k
      (fr.addr p.root p.pf) none).1
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).set
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).ty
      (.lf (.ref (fr.addr p.root p.pf)
        (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).2)) := by
    intro b as a l r hleaf hr hact hra
    simp only [borrowAV, RefLeaf] at hleaf
    obtain ⟨rfl, hv⟩ := hleaf
    simp only [Val.lf.injEq, LV.ref.injEq] at hv
    obtain ⟨rfl, -⟩ := hv
    obtain ⟨loc, hloc, hcase⟩ := placeInfo_local hpi'
    rcases hcase with ⟨hpf0, hty⟩ | ⟨i, f, -, -, hty⟩
    · rw [hty] at hpt
      rw [← local_eq hloc] at hty hpt
      have hpty : pi.ty = .adt b as := by
        rw [hty]; cases h : (env.local p.root).ty with
        | leaf t => rw [h] at hpt; cases t <;> simp [Ty.toPointee] at hpt
        | adt c cs => rw [h] at hpt; simp [Ty.toPointee] at hpt; rw [hpt.1, hpt.2]
      have hw' : cellAt (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k
          (fr.addr p.root p.pf) none).1 (fr.addr p.root p.pf) = some w := by
        rw [newLoan_fst]; exact (cellAt_revoke m none (fr.addr p.root p.pf) (k == .mut) _).trans hw
      -- only the sets at the pointee's lifetimes matter, and the checker spared their loans
      let S0 : Lt → LSet := fun lt => if lt ∈ as then (getH st p.root).set lt else []
      have hk0 := keep_owner' (ext := ext) (C := fun n => ∃ lt ∈ as, Loan.site n ∈ (getH st p.root).set lt)
        (w := k == .mut) (ak := if k == .mut then .write else .read) hm hpd hp (by cases k <;> simp)
        (fun n ⟨lt, hlt, hn⟩ => List.all_eq_true.mp (List.all_eq_true.mp hself lt (by simpa [Pointee.lts] using hlt)) _ hn)
      have hconv : ∀ b1 das w', (∀ lt ∈ das, lt = .static ∨ lt ∈ as) →
          TgtVal env fr ext m (getH st p.root).set b1 das w' →
          TgtVal env fr ext (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k
            (fr.addr p.root p.pf) none).1 (borrowAV st (env.local p.root).nslots site k (.adt b as) [] p.root).set b1 das w' := by
        intro b1 das w' hdas hwt
        have h0 : TgtVal env fr ext m S0 b1 das w' :=
          TgtVal_sets_lts (fun L h => by simp [Holder.set] at h) (fun lt hlt L hL => by
            rcases hdas lt hlt with rfl | hin
            · simp [Holder.set] at hL
            · simp only [S0, hin, ite_true]; exact hL) hwt
        have h1 := TgtVal_keep hm.loans hk0 (fun lt n hn => by
          simp only [S0] at hn; split at hn
          · exact ⟨lt, by assumption, hn⟩
          · simp at hn) h0
        have h2 := TgtVal_keep (C := fun _ => True) hI1.mem.loans
          (keepFor_newLoan (k := k) (a := fr.addr p.root p.pf) (par := none) hI1.mem) (fun _ _ _ => trivial) h1
        refine TgtVal_sets_lts (fun L h => by simp [S0, Holder.set] at h) (fun lt hlt L hL => ?_) h2
        simp only [S0] at hL
        split at hL
        rotate_left
        · simp at hL
        cases lt with
        | static => simp [Holder.set] at hL
        | v j =>
          have hj := tyOK_lts (henv p.root hp) (.v j) (by rw [← hty, hpty]; assumption)
          rw [borrowAV_set_lt (by simpa [ltOK] using hj)]; exact hL
      rw [hpty] at hwok
      refine DeepOK.intro hw' (hconv b as w (fun lt h => Or.inr h) hwok.tgt) fun b1 as1 a1 hh => ?_
      -- below the place: what the local's own references reach
      have hwv : w = v0 := by
        have h1 := cellAt_local hal
        rw [hpf0] at hw; rw [h1] at hw; exact (Option.some.inj hw).symm
      subst hwv
      obtain ⟨l1, r1, hrl1, hr1, hact1, hra1, hk1⟩ := hh
      have hlt1 : l1 < m.nextL := by
        obtain ⟨k2, lt2, hlv2⟩ := ValOK_refLeaf hrl1 hwok
        obtain ⟨_, _, r2, he2, h2, -⟩ := hlv2
        cases he2
        exact Nat.lt_of_not_le fun hle => by rw [hm.loans_fresh l1 hle] at h2; cases h2
      rw [newLoan_loans_lt (by exact hlt1)] at hr1
      obtain ⟨r0, h0, -, ha0, -, hact0⟩ := (deact_revoke m none (fr.addr p.root p.pf) (k == .mut)).1 l1 r1 hr1
      have hz := hI.tgt p.root hp (by simp) hinit w (cellAt_local hal) b1 as1 a1 l1 r0
        (by rw [← hty, hpty]; exact hrl1) h0 (hact0 hact1) (ha0 ▸ hra1)
      obtain ⟨qs, rfl, -⟩ := ShrHop.args ⟨l1, r1, hrl1, hr1, hact1, hra1, hk1⟩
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
          have hlt : l < m.nextL := Nat.lt_of_not_le fun hle => by rw [hm.loans_fresh l hle] at h3; cases h3
          rw [newLoan_loans_lt (by exact hlt)] at h1
          obtain ⟨r4, h4, hk4, ha4, -, hact4⟩ := (deact_revoke m none (fr.addr p.root p.pf) (k == .mut)).1 l r h1
          rw [h3] at h4; cases h4
          exact ⟨hact4 h2, ha4.symm, hk4.symm⟩)
        (fun _ _ _ _ _ _ _ _ w2 hw2 _ => by rw [newLoan_fst]; exact (cellAt_revoke m none (fr.addr p.root p.pf) (k == .mut) _).trans hw2)
        (fun w2 hw2 _ => by rw [newLoan_fst]; exact (cellAt_revoke m none (fr.addr p.root p.pf) (k == .mut) _).trans hw2)
        (fun b2 das sas a2 w2 ⟨he, hin⟩ _ _ hv2 => by subst he; exact hconv _ _ _ hin hv2)
        ⟨rfl, fun lt hlt => by
          obtain ⟨q, -, rfl⟩ := List.mem_map.mp hlt
          exact hsub as q⟩ hz
    · rw [hty] at hpt
      cases f <;> simp [Ty.toPointee] at hpt
  refine Safe.bind (storeLocal_sound hI2 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
    hvw' (ValB.of_root fun _ _ l hm => by
      have hl := MutAt_loans hm
      rw [newLoan_snd] at hl; simp [Val.loans] at hl; subst hl
      exact chainOf_newLoan_self hI1.mem.loans hI1.mem.loans_fresh (fun _ h => by cases h))
    Flight.nil (by rw [newLoan_snd]; exact unpinned_newLoan hI1.mem hI1.refs (fun _ h => by cases h))
    (buildSlots_tgt hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hvt)
    (buildSlots_tgtEdge hb (List.mem_singleton_self _) fun q hq => by
      rw [newLoan_snd] at hq ⊢; simp [mutLoans, Val.loans] at hq; rw [hq.1]
      exact noEdge_newLoan hI1.mem (fun _ h => by cases h) _)) ?_
  rintro m3 ⟨hI3, -⟩
  exact ⟨rfl, rfl, hI3 after (fun y hy hxy => by simp [hy, hxy])⟩


theorem adtOK_field {adts : List AdtDecl} {a : Nat} {d : AdtDecl} {vr : Variant} {f : Leaf}
    (h : adtOK adts a = true) (hd : adts[a]? = some d) (hv : vr ∈ d.variants) (hf : f ∈ vr.fields) :
    leafOK d.nparams f = true := by
  simp only [adtOK, hd, List.all_eq_true] at h
  exact h vr hv f hf

theorem assign_con_sound {P n after st st' m x tag os} (henv : EnvOK env)
    (hI : Inv env ext stk (lunion (lerase after x) (opsUses os)) st fr m) (hx : x < env.N)
    (hok : ∀ o ∈ os, opOK env.N o = true)
    (hc : checkAssign env st after x (.con tag os) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.con tag os))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨a, args, d, vr, hty, hd, hvr, hlen, avs, st1, slots, he, hb, ha⟩ := checkAssign_con hc
  have htyok := henv x hx
  rw [hty] at htyok
  simp only [tyOK, Bool.and_eq_true, List.all_eq_true] at htyok
  obtain ⟨hargs, hadt⟩ := htyok
  have havl := evalOperands_len he
  rw [exec_assign]
  simp only [evalRv, bind_assoc]
  refine Safe.bind (evalOperands_sound hI (fun y hy => hy)
    (fun o ho y hy => by simp only [mem_lunion, mem_opsUses]; exact Or.inr ⟨o, ho, hy⟩) hok he) ?_
  rintro ⟨m1, vs⟩ ⟨hI1, hvs, -, -, -, -, hmv, hun, -, -, hws, hTs, hEs, -, -, hBs, -⟩
  obtain ⟨hvl, hvall⟩ := All2_iff.mp hvs
  obtain ⟨hwl, hwall⟩ := All2_iff.mp hws
  obtain ⟨hbl, hball⟩ := All2_iff.mp hBs
  have hvr' : vr ∈ d.variants := List.mem_of_getElem? hvr
  -- every field value is a leaf of the field's type
  have hfields : All2 (fun (f : Leaf) v => ∃ lv, v = .lf lv ∧
      LVOK env fr ext m1 (slotSet slots) (f.subst args) lv) vr.fields vs := by
    refine All2_iff.mpr ⟨by rw [hlen, ← havl, hvl], fun i hi => ?_⟩
    have hia : i < avs.length := by rw [havl, ← hlen]; exact hi
    have hiv : i < vs.length := by rw [← hvl]; exact hia
    have hpart : (Ty.leaf (vr.fields[i].subst args), avs[i]) ∈
        (vr.fields.map fun f => Ty.leaf (f.subst args)).zip avs := by
      rw [List.mem_iff_getElem]; exact ⟨i, by simp; omega, by simp⟩
    have herase := buildSlots_erase hb _ _ hpart
    have hval := hvall i hia
    have hval' := buildSlots_part hb hpart
      (fieldTy_lts (adtOK_field hadt hd hvr' (List.getElem_mem hi)) hargs) hval
    obtain ⟨lv, hlv, hlvok⟩ := hval'
    exact ⟨lv, hlv, hlvok⟩
  obtain ⟨lvs, hmap, hlvs⟩ := mapM_asLeaf hfields
  simp only [hmap, res_bind_ok]
  obtain ⟨hll, hlall⟩ := All2_iff.mp hlvs
  have hval : ValOK env fr ext m1 (slotSet slots) (env.local x).ty (.con tag lvs) := by
    rw [hty]
    exact ⟨tag, lvs, d, vr, hd, hvr, rfl, hll.symm, fun i h1 h2 => hlall i h1⟩
  have hfl : Flight (allLa fr stk) m1 (Val.con tag lvs).toks := by
    rw [toks_con_leaves, ← mapM_asLeaf_eq hmap]; exact hmv.2.1
  have hvs_eq := mapM_asLeaf_eq hmap
  have hvalW : ValW (⟨env, ext, lunion (lerase after x) (opsUses os), st1, fr⟩ :: stk) m1 env fr ext
      (slotSet slots) (env.local x).ty (.con tag lvs) := by
    rw [hty]
    intro pt a' l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
    have hmut0 := hmut
    obtain ⟨tag', fs, d', vr', i', lt, p, hd', hvr'', hv, hf, hpt, hfs⟩ := hmut
    rw [hd] at hd'; cases hd'
    simp only [Val.con.injEq] at hv; obtain ⟨rfl, rfl⟩ := hv
    rw [hvr] at hvr''; cases hvr''
    obtain ⟨hi1, hfe⟩ := List.getElem?_eq_some_iff.mp hf
    obtain ⟨hi2, hle⟩ := List.getElem?_eq_some_iff.mp hfs
    have hia : i' < avs.length := by rw [havl, ← hlen]; exact hi1
    have hiv : i' < vs.length := by rw [← hvl]; exact hia
    have hpart : (Ty.leaf (vr.fields[i'].subst args), avs[i']) ∈
        (vr.fields.map fun f => Ty.leaf (f.subst args)).zip avs := by
      rw [List.mem_iff_getElem]; exact ⟨i', by simp; omega, by simp⟩
    have hvi : vs[i'] = .lf (.ref a' l) := by
      simp only [hvs_eq, List.getElem_map, hle]
    have hfw := buildSlots_partW (v := vs[i']) hb hpart
      (fieldTy_lts (adtOK_field hadt hd hvr' (List.getElem_mem hi1)) hargs) ?_ (hwall i' hia)
    · refine hfw pt a' l r ?_ hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
      rw [hvi, hfe]; exact ⟨hpt, rfl⟩
    · intro pt0 a0 l0 i0 j0 hm0 hi0
      rw [hvi, hfe] at hm0
      obtain ⟨rfl, hv0⟩ := hm0
      simp only [Val.lf.injEq, LV.ref.injEq] at hv0; obtain ⟨rfl, rfl⟩ := hv0
      rw [hty]; exact MutAt_slotInv hmut0 (hpt ▸ hi0)
  have hvalB : ValB (⟨env, ext, lunion (lerase after x) (opsUses os), st1, fr⟩ :: stk) m1 env fr ext
      (slotSet slots) (env.local x).ty (.con tag lvs) := by
    rw [hty]
    intro b as a' l r hmut hr ha hra G hG y hy hyl hyi vy hvy pt' a2 q rq hmq hrq haq hraq hq hql
    have hmut0 := hmut
    obtain ⟨tag', fs, d', vr', i', lt, p, hd', hvr'', hv, hf, hpt, hfs⟩ := hmut
    rw [hd] at hd'; cases hd'
    simp only [Val.con.injEq] at hv; obtain ⟨rfl, rfl⟩ := hv
    rw [hvr] at hvr''; cases hvr''
    obtain ⟨hi1, hfe⟩ := List.getElem?_eq_some_iff.mp hf
    obtain ⟨hi2, hle⟩ := List.getElem?_eq_some_iff.mp hfs
    have hia : i' < avs.length := by rw [havl, ← hlen]; exact hi1
    have hiv : i' < vs.length := by rw [← hvl]; exact hia
    have hpart : (Ty.leaf (vr.fields[i'].subst args), avs[i']) ∈
        (vr.fields.map fun f => Ty.leaf (f.subst args)).zip avs := by
      rw [List.mem_iff_getElem]; exact ⟨i', by simp; omega, by simp⟩
    have hvi : vs[i'] = .lf (.ref a' l) := by
      simp only [hvs_eq, List.getElem_map, hle]
    have hfw := buildSlots_partB (v := vs[i']) hb hpart
      (fieldTy_lts (adtOK_field hadt hd hvr' (List.getElem_mem hi1)) hargs) ?_ (hball i' hia)
    · refine hfw b as a' l r ?_ hr ha hra G hG y hy hyl hyi vy hvy pt' a2 q rq hmq hrq haq hraq hq hql
      rw [hvi, hfe]; exact ⟨hpt, rfl⟩
    · intro pt0 a0 l0 i0 j0 hm0 hi0
      rw [hvi, hfe] at hm0
      obtain ⟨rfl, hv0⟩ := hm0
      simp only [Val.lf.injEq, LV.ref.injEq] at hv0; obtain ⟨rfl, rfl⟩ := hv0
      rw [hty]; exact MutAt_slotInv hmut0 (hpt ▸ hi0)
  obtain ⟨hTl, hTall⟩ := All2_iff.mp hTs
  -- a reference leaf of the record is a field value's
  have hcl : ∀ pt a' l, RefLeaf env.adts (env.local x).ty (.con tag lvs) pt a' l →
      ∃ i', ∃ hia : i' < avs.length, vs[i']'(by rw [← hvl]; exact hia) = .lf (.ref a' l) ∧
        (Ty.leaf (vr.fields[i']'(by rw [hlen, ← havl]; exact hia) |>.subst args), avs[i']) ∈
          (vr.fields.map fun f => Ty.leaf (f.subst args)).zip avs ∧
        RefLeaf env.adts (Ty.leaf (vr.fields[i']'(by rw [hlen, ← havl]; exact hia) |>.subst args))
          (vs[i']'(by rw [← hvl]; exact hia)) pt a' l := by
    intro pt a' l hleaf
    rw [hty] at hleaf
    obtain ⟨tag', fs, d', vr', i', k', lt, p, hd', hvr'', hv, hf, hpt, hfs⟩ := hleaf
    rw [hd] at hd'; cases hd'
    simp only [Val.con.injEq] at hv; obtain ⟨rfl, rfl⟩ := hv
    rw [hvr] at hvr''; cases hvr''
    obtain ⟨hi1, hfe⟩ := List.getElem?_eq_some_iff.mp hf
    obtain ⟨hi2, hle⟩ := List.getElem?_eq_some_iff.mp hfs
    have hia : i' < avs.length := by rw [havl, ← hlen]; exact hi1
    have hvi : vs[i']'(by rw [← hvl]; exact hia) = .lf (.ref a' l) := by
      simp only [hvs_eq, List.getElem_map, hle]
    refine ⟨i', hia, hvi, by rw [List.mem_iff_getElem]; exact ⟨i', by simp; omega, by simp⟩, ?_⟩
    rw [hvi]; simp only [hfe, Leaf.subst]; exact ⟨hpt, rfl⟩
  have hvt : TgtOK env fr ext m1 (slotSet slots) (env.local x).ty (.con tag lvs) := by
    intro b as a' l r hleaf hr hact hra
    obtain ⟨i', hia, -, hpart, hleaf'⟩ := hcl _ _ _ hleaf
    exact buildSlots_tgt hb hpart (fieldTy_lts (adtOK_field hadt hd hvr' (List.getElem_mem _)) hargs)
      (hTall i' hia) b as a' l r hleaf' hr hact hra
  have hvE : ∀ q ∈ mutLoans m1 [.con tag lvs], NoEdge m1 (TgtLoan env.adts m1 (env.local x).ty (.con tag lvs)) q := by
    intro q hq
    have hq' : q ∈ mutLoans m1 vs := by
      simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil, List.mem_filter] at hq ⊢
      rw [loans_con_leaves, ← mapM_asLeaf_eq hmap] at hq; exact hq
    obtain ⟨hEl, hEall⟩ := All2_iff.mp (hEs q hq')
    rintro l ⟨b, as, a', l0, r, hleaf, h1, h2, h3, h5⟩
    obtain ⟨i', hia, -, hpart, hleaf'⟩ := hcl _ _ _ hleaf
    exact hEall i' hia l (TgtLoan_transfer ⟨b, as, a', l0, r, hleaf', h1, h2, h3, h5⟩
      (buildSlots_erase hb _ _ hpart))
  refine Safe.bind (storeLocal_sound hI1 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hval
    hvalW hvalB hfl (hun.congr (by simp [loans_con_leaves, ← mapM_asLeaf_eq hmap])) hvt hvE) ?_
  rintro m2 ⟨hI2, -⟩
  exact ⟨rfl, rfl, hI2 after (fun y hy hxy => by simp [hy, hxy])⟩

end Borrowck.Proof
