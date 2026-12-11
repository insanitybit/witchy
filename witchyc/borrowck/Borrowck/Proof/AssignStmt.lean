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

theorem assign_use_sound {P n after st st' m x o} (henv : EnvOK env)
    (hI : Inv env ext stk (lunion (lerase after x) o.uses) st fr m) (hx : x < env.N) (hok : opOK env.N o = true)
    (hc : checkAssign env st after x (.use o) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.use o))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨av, st1, slots, he, hb, ha⟩ := checkAssign_use hc
  rw [exec_assign]
  simp only [evalRv]
  refine Safe.bind (evalOperand_sound hI (fun y hy => hy) (fun y hy => by simp [hy]) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, -, -, -, -, hmv⟩
  have hv' := buildSlots_part hb (by simp) (tyOK_lts (henv x hx)) hv
  refine Safe.bind (storeLocal_sound hI1 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
    hmv.2.1) ?_
  rintro m2 ⟨hI2, -⟩
  exact ⟨rfl, rfl, hI2 after (fun y hy hxy => by simp [hy, hxy])⟩

theorem assign_borrow_sound {P n after st st' m x site k p} (henv : EnvOK env)
    (hsite : env.site site = some { place := p, kind := k })
    (hI : Inv env ext stk (lunion (lerase after x) [p.root]) st fr m) (hx : x < env.N) (hp : p.root < env.N)
    (hpd : p.deref = false)
    (hc : checkAssign env st after x (.borrow site k p) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.borrow site k p))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨hinit, pi, pt, hpi, hpt, hacc, slots, hb, ha⟩ := checkAssign_borrow hc
  simp only [hpd, Bool.false_eq_true, ite_false] at hb
  have hm := hI.mem
  have hq := placeInfo_qf hpi hpd
  have hpi' : placeInfo env.adts env.locals { root := p.root, pf := p.pf } = some pi := by
    rw [← place_eq_local hpd hq]; exact hpi
  -- the pointee is in the fragment
  have hptok : ptOK env.adts pt = true := by
    have he := buildSlots_erase hb _ _ (List.mem_singleton_self _)
    have hty := henv x hx
    simp only [borrowAV] at he
    cases hlt : (env.local x).ty with
    | adt a as => rw [hlt] at he; simp [Ty.erase] at he
    | leaf t =>
      rw [hlt] at he hty
      cases t with
      | base b => simp [Ty.erase, Leaf.erase] at he
      | ref k' l' pt' =>
        simp only [Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.ref.injEq] at he
        simp only [tyOK, leafOK, Bool.and_eq_true] at hty
        have he2 : pt.erase = pt'.erase := by
          obtain ⟨-, h2⟩ := he; simp at h2; exact h2.symm
        rw [ptOK_erase hty.2 he2]; exact hty.2
  have hlive : ∀ y ∈ lerase after x, y ∈ lunion (lerase after x) [p.root] := by
    intro y hy; simp at hy ⊢; exact Or.inl hy
  have hk := keep_owner (w := k == .mut) hm hpd hp (by cases k <;> simp) hacc
  have hI1 := hI.access (m' := revoke m none (fr.addr p.root p.pf) (k == .mut)) hlive rfl rfl rfl
    (deact_revoke _ _ _ _) hk rfl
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
      obtain ⟨w', hw', hpw⟩ := place_cell (pf := p.pf) hal hv1ok hpi' hpt hptok
      exact ⟨pi, pt, w', rfl, hpi', hpt, hptok, by rw [cellAt_revoke]; exact hw', hpw⟩
  have hI2 : Inv env ext stk (lerase after x) st fr
      (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).1 :=
    hI1.lift ⟨hm2, hI1.wf, fun y hy hyl hyi => by
      obtain ⟨u, hu, huok⟩ := hI1.held y hy hyl hyi
      exact ⟨u, hu, ValOK_keep (keepFor_newLoan hI1.mem) (sitesIn_holder hyl) huok⟩⟩
      (Frozen.newLoan hI1.las hI1.mem (local_mem hm hp p.pf)) (hI1.tok.congr rfl rfl rfl rfl)
  -- the value
  have hval : ValOK env fr ext (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k
      (fr.addr p.root p.pf) none).1.loans (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k
      (fr.addr p.root p.pf) none).1.toks
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).set
      (borrowAV st (env.local p.root).nslots site k pt [] p.root).ty
      (.lf (.ref (fr.addr p.root p.pf)
        (Sem.newLoan (revoke m none (fr.addr p.root p.pf) (k == .mut)) k (fr.addr p.root p.pf) none).2)) := by
    refine ⟨_, rfl, fr.addr p.root p.pf, _, { kind := k, addr := fr.addr p.root p.pf, parent := none, active := true },
      rfl, by simp [newLoan_fst, newLoan_snd], rfl, rfl, rfl, rfl, .site site, ?_, ?_⟩
    · simp [borrowAV, AV.set, List.getD_eq_getElem?_getD, List.getElem?_append_right]
    · exact ⟨{ place := p, kind := k }, pi, hsite, rfl, hpd, hp, hpi, hpt, hptok, rfl⟩
  have hv' := buildSlots_part hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hval
  refine Safe.bind (storeLocal_sound hI2 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
    Flight.nil) ?_
  rintro m3 ⟨hI3, -⟩
  exact ⟨rfl, rfl, hI3 after (fun y hy hxy => by simp [hy, hxy])⟩


theorem adtOK_field {adts : List AdtDecl} {a : Nat} {d : AdtDecl} {vr : Variant} {f : Leaf}
    (h : adtOK adts a = true) (hd : adts[a]? = some d) (hv : vr ∈ d.variants) (hf : f ∈ vr.fields) :
    leafOK adts d.nparams f = true := by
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
  rintro ⟨m1, vs⟩ ⟨hI1, hvs, -, -, -, -, hmv⟩
  obtain ⟨hvl, hvall⟩ := All2_iff.mp hvs
  have hvr' : vr ∈ d.variants := List.mem_of_getElem? hvr
  -- every field value is a leaf of the field's type
  have hfields : All2 (fun (f : Leaf) v => ∃ lv, v = .lf lv ∧
      LVOK env fr ext m1.loans m1.toks (slotSet slots) (f.subst args) lv) vr.fields vs := by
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
  have hval : ValOK env fr ext m1.loans m1.toks (slotSet slots) (env.local x).ty (.con tag lvs) := by
    rw [hty]
    exact ⟨tag, lvs, d, vr, hd, hvr, rfl, hll.symm, fun i h1 h2 => hlall i h1⟩
  have hfl : Flight (allLa fr stk) m1 (Val.con tag lvs).toks := by
    rw [toks_con_leaves, ← mapM_asLeaf_eq hmap]; exact hmv.2.1
  refine Safe.bind (storeLocal_sound hI1 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hval
    hfl) ?_
  rintro m2 ⟨hI2, -⟩
  exact ⟨rfl, rfl, hI2 after (fun y hy hxy => by simp [hy, hxy])⟩

end Borrowck.Proof
