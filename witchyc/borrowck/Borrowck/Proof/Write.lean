import Borrowck.Proof.AssignStmt

/-! Writes: `p := o` for a field of a local or a place behind a `&mut`. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem exec_write (P : Program) (n : Nat) (fr : Frame) (m : Mem) (p : Place) (o : Operand) :
    exec P (n + 1) fr m (.write p o) =
      (do let (m1, v) ← Sem.evalOperand fr m o; let m2 ← writePlace fr m1 p v; .ok (fr, m2, .normal)) := by
  rw [exec]

/-- Replacing a local's cell keeps the memory facts when every active root loan on it still
has a target of its type. -/
theorem MemOK.update {m : Mem} (hm : MemOK env fr m) {z : Nat} (hz : z < env.N) {v : Val}
    (htg : ∀ l r, m.loans l = some r → r.active = true → r.parent = none →
      r.addr.aid = (fr.addr z none).aid →
      ∃ pi pt w, r.addr.idx = 0 ∧
        placeInfo env.adts env.locals { root := z, pf := r.addr.fld } = some pi ∧
        pi.ty.toPointee = some pt ∧ ptOK env.adts pt = true ∧
        cellAt { m with allocs := upd m.allocs (fr.addr z none).aid (some { live := true, cells := [v] }) }
          r.addr = some w ∧ PtVal env.adts pt w) :
    MemOK env fr { m with allocs := upd m.allocs (fr.addr z none).aid (some { live := true, cells := [v] }) } where
  la_len := hm.la_len
  la_nodup := hm.la_nodup
  la_alloc := by
    intro y hy
    by_cases hxy : fr.la[y] = (fr.addr z none).aid
    · exact ⟨v, by simp [hxy]⟩
    · simp only [upd_other _ _ hxy]; exact hm.la_alloc y hy
  la_lt := hm.la_lt
  allocs_fresh := by
    intro aid ha
    have hz' : z < fr.la.length := by rw [hm.la_len]; exact hz
    have : aid ≠ (fr.addr z none).aid := by
      rw [addr_aid hz']; have := hm.la_lt z hz'; simp at ha; omega
    simp only [upd_other _ _ this]; exact hm.allocs_fresh aid ha
  loans_fresh := hm.loans_fresh
  loans := hm.loans.congr rfl (Nat.le_refl _)
  targets := by
    intro l r h hact hroot z' hz' hza
    have hz2 : z < fr.la.length := by rw [hm.la_len]; exact hz
    by_cases he : r.addr.aid = (fr.addr z none).aid
    · have hzz : z' = z := by
        rw [hza, addr_aid hz2] at he
        exact (List.Nodup.getElem_inj hm.la_nodup).mp he
      subst hzz
      exact htg l r h hact hroot he
    · rw [cellAt_other he]
      exact hm.targets l r h hact hroot z' hz' hza

/-- A write leaves the cells it does not overlap alone. -/
theorem cellAt_setCell_other {m m' : Mem} {t b : Addr} {v : Val} (h : setCell m t v = some m')
    (hb : b.aid = t.aid → b.idx = t.idx → ovlF b.fld t.fld = false) : cellAt m' b = cellAt m b := by
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some h
  by_cases ha : b.aid = t.aid
  · simp only [cellAt, Option.bind_eq_bind, ha, upd_same, hal, Option.bind_some]
    by_cases hi : b.idx = t.idx
    · have hf := hb ha hi
      rw [hi, List.getElem?_set_self ((List.getElem?_eq_some_iff.mp hold).1), hold]
      simp only [Option.bind_some]
      rcases hnv with ⟨hn, -⟩ | ⟨i, tg, fs, x, hti, rfl, rfl, hlt, rfl⟩
      · simp [ovlF, hn] at hf
      · cases hbf : b.fld with
        | none => simp [ovlF, hbf] at hf
        | some j =>
          simp only [ovlF, hbf, hti, Option.isNone_some, Bool.false_or, beq_eq_false_iff_ne, ne_eq,
            Option.some.injEq, Bool.or_eq_false_iff, Bool.false_eq_true, false_and] at hf
          simp only
          rw [List.getElem?_set_ne (Ne.symm (by simpa using hf))]
    · rw [List.getElem?_set_ne (Ne.symm hi)]
  · rw [cellAt_other ha]

theorem cellAt_setCell_self {m m' : Mem} {t : Addr} {v : Val} (h : setCell m t v = some m') :
    cellAt m' t = some v := by
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some h
  have hlt : t.idx < al.cells.length := (List.getElem?_eq_some_iff.mp hold).1
  simp only [cellAt, Option.bind_eq_bind, upd_same, Option.bind_some, List.getElem?_set_self hlt]
  rcases hnv with ⟨hn, rfl⟩ | ⟨i, tg, fs, x, hti, rfl, rfl, hl, rfl⟩
  · simp [hn]
  · simp [hti, List.getElem?_set_self hl]

/-! The slots after a write to a field. -/

theorem mem_writeSlots {inv : Nat → Bool} {slots : List LSet} {cs : List Contrib} {j : Nat} {x : Loan} :
    x ∈ (writeSlots inv slots cs).getD j [] ↔ j < slots.length ∧
      (x ∈ slots.getD j [] ∨ (inv j = false ∧ ∃ c ∈ cs, c.dl = .v j ∧ x ∈ c.set)) := by
  unfold writeSlots
  rw [List.getD_eq_getElem?_getD, getElem?_enumL_map]
  by_cases hj : j < slots.length
  · simp only [hj, dite_true, Option.getD_some, true_and]
    rw [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hj, Option.getD_some]
    cases hi : inv j
    · simp only [Bool.false_eq_true, ite_false, true_and]
      rw [mem_foldl_union]
    · simp
  · simp [hj]

theorem writeSlots_length (inv : Nat → Bool) (slots : List LSet) (cs : List Contrib) :
    (writeSlots inv slots cs).length = slots.length := by
  simp [writeSlots, enumL]

theorem setSub_writeSlots (inv : Nat → Bool) (slots : List LSet) (cs : List Contrib) :
    SetSub (slotSet slots) (slotSet (writeSlots inv slots cs)) := by
  intro lt n hn
  cases lt with
  | static => simp [slotSet] at hn
  | v j =>
    simp only [slotSet] at hn ⊢
    refine mem_writeSlots.mpr ⟨?_, Or.inl hn⟩
    rw [List.getD_eq_getElem?_getD] at hn
    by_cases hj : j < slots.length
    · exact hj
    · rw [List.getElem?_eq_none (by omega)] at hn; simp at hn

theorem contribs_mem {dty : Ty} {av : AV} {cs : List Contrib} (h : contribs dty av = some cs) :
    dty.erase = av.ty.erase ∧ ∀ dl sl, (dl, sl) ∈ dty.lts.zip av.ty.lts → ({ dl, set := av.set sl } : Contrib) ∈ cs := by
  simp only [contribs] at h
  cases ht : transfer dty av.ty with
  | none => simp [ht] at h
  | some pairs =>
    simp only [ht, Option.map_some, Option.some.injEq] at h
    unfold transfer at ht
    split at ht
    · rename_i he
      simp only [Option.some.injEq] at ht
      subst ht h
      exact ⟨he, fun dl sl hds => List.mem_map.mpr ⟨(dl, sl), hds, rfl⟩⟩
    · simp at ht

/-- The value written to a field has the root's new slots. -/
theorem written_ok {inv : Nat → Bool} {slots : List LSet} {cs : List Contrib} {dty : Ty} {av : AV}
    (hcs : contribs dty av = some cs) (hf : fieldWriteOK inv slots cs = true)
    (hlts : ∀ lt ∈ dty.lts, ∀ j, lt = .v j → j < slots.length) {m v}
    (hv : ValOK env fr ext m av.set av.ty v) : ValOK env fr ext m (slotSet (writeSlots inv slots cs)) dty v := by
  obtain ⟨he, hmem⟩ := contribs_mem hcs
  refine ValOK_transfer (fun n h => by simp [AV.set] at h) he ?_ hv
  intro dl sl hds n hn
  have hc := hmem dl sl hds
  have hok := List.all_eq_true.mp hf _ hc
  cases dl with
  | static =>
    simp at hok
    simp [hok] at hn
  | v j =>
    have hj := hlts (.v j) (List.of_mem_zip hds).1 j rfl
    simp only [slotSet]
    refine mem_writeSlots.mpr ⟨hj, ?_⟩
    simp only [Bool.or_eq_true, Bool.not_eq_true'] at hok
    rcases hok with hi | hq
    · exact Or.inr ⟨hi, _, hc, rfl, hn⟩
    · exact Or.inl ((LSet.eqv_iff.mp hq).1 _ hn)


theorem getH_init_killThrough {st : AState} {x y : Nat} {pf : Option Nat} (hy : y < st.length) :
    (getH (killThrough env st x pf) y).init = (getH st y).init := by
  rw [getH_killThrough hy]

theorem StWF.killThrough {st : AState} (hw : StWF env st) (x : Nat) (pf : Option Nat) :
    StWF env (killThrough env st x pf) where
  len := by rw [killThrough_length]; exact hw.len
  slen := by
    intro y hy
    rw [killThrough_slen (by rw [hw.len]; exact hy)]
    exact hw.slen y hy

theorem StWF.setSlots {st : AState} (hw : StWF env st) {x : Nat} {h : Holder}
    (hl : (getH st x).slots.length ≤ h.slots.length) : StWF env (setH st x h) where
  len := by simp [hw.len]
  slen := by
    intro y hy
    by_cases hxy : y = x
    · subst hxy
      rw [getH_setH_same (by rw [hw.len]; exact hy)]
      exact Nat.le_trans (hw.slen y hy) hl
    · rw [getH_setH_other hxy]; exact hw.slen y hy

/-- A field write. -/
theorem write_field_sound {P n after st st' m p o} (henv : EnvOK env)
    (hI : Inv env ext stk (lunion (lunion after [p.root]) o.uses) st fr m) (hp : p.root < env.N)
    (hok : opOK env.N o = true) (hd : p.deref = false)
    (hc : checkWrite env st after p o = .ok st') :
    Safe (exec P (n + 1) fr m (.write p o)) fun r => r.2.2 = .normal ∧ Inv env ext stk after st' r.1 r.2.1 := by
  obtain ⟨hinit, pi, hpi, av, st1, cs, he, hcs, hinit1, hpf, hnt, hacc, hfw, rfl⟩ := checkWrite_field hc hd
  clear hc
  generalize (env.local p.root).ty.slotInv env.adts = inv at hfw ⊢
  rw [exec_write]
  refine Safe.bind (evalOperand_sound hI (fun y hy => hy) (fun y hy => by simp [hy]) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, hS, hsame, hk1, htk1, -, hun, -⟩
  simp only at hI1 hv hk1 hun ⊢
  have hq := placeInfo_qf hpi hd
  obtain ⟨i, hi⟩ : ∃ i, p.pf = some i := by
    cases h : p.pf with
    | none => simp [h] at hpf
    | some i => exact ⟨i, rfl⟩
  have hpi' : placeInfo env.adts env.locals { root := p.root, pf := some i } = some pi := by
    rw [← hi, ← place_eq_local hd hq]; exact hpi
  obtain ⟨loc, hloc, hcase⟩ := placeInfo_local hpi'
  have hloc' := local_eq hloc
  rcases hcase with ⟨h, -⟩ | ⟨i', f, hii, hf, hpty⟩
  · cases h
  cases hii
  rw [← hloc'] at hf
  obtain ⟨a, args, hrt⟩ : ∃ a args, (env.local p.root).ty = .adt a args := by
    cases hrt : (env.local p.root).ty with
    | leaf t => rw [hrt] at hf; simp [Ty.field] at hf
    | adt a args => exact ⟨a, args, rfl⟩
  rw [hrt] at hf
  obtain ⟨d, vr, g, hd', hvr, hg, hfg⟩ := field_some hf
  have hm1 := hI1.mem
  have hrl : p.root ∈ lunion (lunion after [p.root]) o.uses := by simp
  obtain ⟨v0, hv0, hv0ok⟩ := hI1.held p.root hp hrl hinit1
  obtain ⟨v1, hal⟩ := local_alloc hm1 hp
  rw [cellAt_local hal, Option.some.injEq] at hv0
  subst hv0
  rw [hrt] at hv0ok
  obtain ⟨tag, fs, d2, vr2, h1, h2, hfs, h4, h5⟩ := hv0ok
  rw [hd'] at h1; cases h1
  rw [hvr] at h2
  have htag : tag = 0 := by
    cases tag with
    | zero => rfl
    | succ n => simp at h2
  subst htag
  simp at h2; subst h2
  subst hfs
  obtain ⟨hi1, hgi⟩ := List.getElem?_eq_some_iff.mp hg
  -- the written value is a leaf
  obtain ⟨hera, -⟩ := contribs_mem hcs
  rw [hpty] at hera
  obtain ⟨x, rfl, hxt⟩ : ∃ x, v = .lf x ∧ tokOf x = none := by
    cases hat : av.ty with
    | adt _ _ => rw [hat] at hera; simp [Ty.erase] at hera
    | leaf t =>
      rw [hat] at hv hera; obtain ⟨lv, rfl, hlv⟩ := hv
      refine ⟨lv, rfl, LVOK_notok hlv ?_⟩
      rw [hpty] at hnt
      simp only [Ty.erase, Ty.leaf.injEq] at hera
      rw [← Leaf.hasTok_erase, ← hera, Leaf.hasTok_erase]
      simpa [Ty.hasTok] using hnt
  -- the owner's write
  obtain ⟨M2, hM2⟩ : ∃ M2, M2 = revoke m1 none (fr.addr p.root p.pf) true := ⟨_, rfl⟩
  have hk2 : KeepFor env fr ext (Covd st1 (lunion (lunion after [p.root]) o.uses)) m1 M2 := by
    rw [hM2]; exact keep_owner (w := true) hm1 hd hp (by simp) hacc
  have hd2 : Deact m1.loans M2.loans := by rw [hM2]; exact deact_revoke _ _ _ _
  have hm2 : MemOK env fr M2 := by
    rw [hM2]; exact hm1.deact rfl rfl rfl (deact_revoke _ _ _ _)
  have hal2 : M2.allocs (fr.addr p.root none).aid = some { live := true, cells := [.con 0 fs] } := by
    rw [hM2, revoke_allocs]; exact hal
  have hwhole : cellAt M2 { fr.addr p.root p.pf with fld := none } = some (.con 0 fs) := by
    have := cellAt_local hal2; exact this
  simp only [writePlace, hd, Bool.false_eq_true, ite_false, ← hM2, hwhole]
  have hil : i < fs.length := by omega
  obtain ⟨M3, hs⟩ : ∃ M3, setCell M2 (fr.addr p.root p.pf) (.lf x) = some M3 := by
    simp [setCell, Frame.addr, hi] at hal2 ⊢
    simp [hal2, hil]
  rw [hs]
  have htok : TokInv (allLa fr stk) M3 := by
    have h2 : TokInv (allLa fr stk) M2 := by rw [hM2]; exact hI1.tok.congr rfl rfl rfl rfl
    refine h2.setCell (List.mem_append_left _ (local_mem hm1 hp _)) hs (fun h => by simp [Frame.addr, hi] at h) ?_
    intro _; rw [toks_lf, hxt]; rfl
  have hz : Frozen (keepLa stk) (fun q => False ∨ q ∈ (Val.lf x).loans ∧ MutL M2 q) m1 M3 := by
    have h1 : Frozen (keepLa stk) (fun _ => False) m1 M2 := by rw [hM2]; exact frozen_owner hI1.las hm1 hp p.pf true
    exact h1.trans hm1.loans (Frozen.setCell hI1.las (local_mem hm1 hp _) hs)
  have hlo3 : M3.loans = M2.loans := by obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs; rw [h]
  have htk3 : TokKeep m1 M3 := TokKeep.of_eq (by
    obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs; rw [h, hM2]; rfl)
  have hrefs : RefInv M3 := by
    have h2 : RefInv M2 := by rw [hM2]; exact hI1.refs.revoke
    refine h2.setCell hs ?_ ?_ (List.Nodup.sublist List.filter_sublist (by cases x <;> simp [loans_lf, refOf]))
    · intro q hq
      obtain ⟨lt, hc⟩ := hv.chain hq
      obtain ⟨rd, hrd, -⟩ := hc q (mem_chainOf_self m1 q)
      exact hd2.2 q rd hrd
    · intro q hq hmq pos hr
      exact hun.free q (mem_mutLoans_one.mpr ⟨hq, MutL.of_deact hd2 hmq⟩) pos (by rw [hM2] at hr; exact RefAt_revoke.mp hr)
  have hRA : ∀ pos q, RefAt M3 pos q →
      (RefAt m1 pos q ∧ ¬ ∃ pf', pos = fr.addr p.root pf' ∧ (p.pf = none ∨ pf' = p.pf)) ∨ q ∈ (Val.lf x).loans := by
    intro pos q hr
    rcases RefAt_setCell hs hr with ⟨h, hn⟩ | ⟨-, -, hin⟩
    · refine Or.inl ⟨by rw [hM2] at h; exact RefAt_revoke.mp h, ?_⟩
      rintro ⟨pf', h1, h2⟩
      subst h1
      rcases h2 with h2 | h2
      · rw [hi] at h2; cases h2
      · subst h2; exact hn ⟨rfl, rfl, by rw [hi]; simp [Frame.addr, ovlF]⟩
    · exact Or.inr hin.mem
  have hdead : ∀ (h : Holder) lt L, L ∈ h.set lt →
      L ∉ ({ h with slots := h.slots.map fun s => s.filter fun l => !deadThrough env p.root p.pf l } : Holder).set lt →
      ∀ rp rd pos, PinW env fr ext L rp rd pos → ∃ pf', pos = fr.addr p.root pf' ∧ (p.pf = none ∨ pf' = p.pf) :=
    fun h lt L hL hL' _ _ _ hpw => pin_dead hL hL' hpw
  have hheld0 : ∀ l ∈ (Val.con 0 fs).loans, HeldIn env (lunion (lunion after [p.root]) o.uses) st1 fr m1 l :=
    fun l hl => ⟨p.root, hrl, hp, hinit1, _, cellAt_local hal, hl⟩
  have hnox : ∀ l ∈ (Val.lf x).loans ++ (Val.con 0 fs).loans, ∀ q ∈ (Val.lf x).loans, MutL m1 q →
      NoEdge m1 (· = l) q := by
    intro l hl q hq hmq
    have hq' := mem_mutLoans_one.mpr ⟨hq, hmq⟩
    rcases List.mem_append.mp hl with hl | hl
    · exact (hun.self q hq').mono fun l' h => by subst h; simpa using hl
    · exact (hun.held q hq').mono fun l' h => by subst h; exact hheld0 l' hl
  -- values of `m1` with sets protected by the access survive the write unchanged in their sets
  have hkeep3 : ∀ (S : Lt → LSet) t w, SitesIn S (Covd st1 (lunion (lunion after [p.root]) o.uses)) →
      (∀ l ∈ w.loans, l ∈ (Val.lf x).loans ++ (Val.con 0 fs).loans) →
      ValOK env fr ext m1 S t w → ValOK env fr ext M3 S t w :=
    fun S t w hS hw hv => store_keep (Dead := fun _ => False) hm1 hk2 hd2 hlo3 htk3
      (fun pos q hr => (hRA pos q hr).elim (fun h => Or.inl ⟨h.1, id⟩) Or.inr) hS
      ⟨fun _ _ _ h _ _ => h, fun _ _ h => h⟩ (fun _ _ hL hL' => absurd hL hL')
      (fun l hl => hnox l (hw l hl)) hv
  have hmem3 : ∀ l ∈ (Val.con 0 (fs.set i x)).loans, l ∈ (Val.lf x).loans ++ (Val.con 0 fs).loans := by
    intro l hl
    rw [loans_con] at hl
    obtain ⟨y, hy, hyr⟩ := List.mem_filterMap.mp hl
    rcases List.mem_or_eq_of_mem_set hy with hy | rfl
    · exact List.mem_append_right _ (by rw [loans_con]; exact List.mem_filterMap.mpr ⟨y, hy, hyr⟩)
    · refine List.mem_append_left _ ?_
      rw [loans_lf]; simp [hyr]
  obtain ⟨al, old, nv, hal3, hold, hM3, hnv⟩ := setCell_some hs
  have hal3' : M2.allocs (fr.addr p.root none).aid = some al := hal3
  rw [hal2] at hal3'; cases hal3'
  simp [Frame.addr] at hold; subst hold
  have hnv' : nv = .con 0 (fs.set i x) := by
    rcases hnv with ⟨h, -⟩ | ⟨i2, t2, fs2, x2, h1, h2, h3, -, h5⟩
    · simp [Frame.addr, hi] at h
    · simp [Frame.addr, hi] at h1; subst h1
      simp at h2 h3; obtain ⟨rfl, rfl⟩ := h2; subst h3; exact h5
  subst hnv'
  have hM3' : M3 =
      { M2 with allocs := upd M2.allocs (fr.addr p.root none).aid (some { live := true, cells := [.con 0 (fs.set i x)] }) } := by
    rw [hM3]; simp [Frame.addr]
  refine ⟨rfl, ?_⟩
  -- the invariant after the write
  have hwf1 := hI1.wf
  have hslen : (env.local p.root).nslots ≤ (getH st1 p.root).slots.length := hwf1.slen _ hp
  refine hI1.lift ⟨?_, ?_, ?_⟩ hz ?_ htok hrefs
  · rw [hM3']
    refine hm2.update hp ?_
    intro l r hl hact hroot haid
    have hz : p.root < fr.la.length := by rw [hm2.la_len]; exact hp
    obtain ⟨pi2, pt2, w2, hidx, hpi2, hpt2, hok2, hw2, hpw2⟩ :=
      hm2.targets l r hl hact hroot p.root hz (by rw [haid, addr_aid hz])
    refine ⟨pi2, pt2, w2, hidx, hpi2, hpt2, hok2, ?_, hpw2⟩
    rw [← hM3', cellAt_setCell_other hs]
    · exact hw2
    · intro _ _
      cases hov : r.addr.overlap (fr.addr p.root p.pf)
      · simpa [Addr.overlap, haid, hidx, Frame.addr] using hov
      · rw [hM2] at hl
        have := (revoke_then_disj hl hact hov).1
        cases this
  · exact (hwf1.setSlots (by simp [writeSlots_length])).killThrough _ _
  · intro y hy hyl hyi
    have hys : y <
        (setH st1 p.root { init := (getH st1 p.root).init, slots := writeSlots inv (getH st1 p.root).slots cs }).length := by
      simp [hwf1.len]; exact hy
    rw [getH_killThrough hys] at hyi ⊢
    have hyl' : y ∈ lunion (lunion after [p.root]) o.uses := by simp [hyl]
    by_cases hxy : y = p.root
    · subst hxy
      rw [getH_setH_same (by rw [hwf1.len]; exact hp)] at hyi ⊢
      refine ⟨.con 0 (fs.set i x), ?_, ?_⟩
      · rw [hM3']; exact cellAt_local (by simp; rfl)
      · refine ValOK_mono_w (setSubW_killThrough _ _ _) (fun l hl => pinsKept_store hd2 hlo3 hRA
          (hdead _) fun q hq hmq => hnox l (hmem3 l hl) q hq hmq) ?_
        simp only [holder_set]
        rw [hrt]
        refine ⟨0, fs.set i x, d, vr, hd', by simp [hvr], rfl, by simp [h4], fun j hj1 hj2 => ?_⟩
        have hjl : j < fs.length := by simpa using hj2
        by_cases hij : j = i
        · subst hij
          simp only [List.getElem_set_self]
          have hvx := hkeep3 _ _ _ (fun lt n hn => (hS lt n hn).same hsame)
            (fun l hl => List.mem_append_left _ hl) hv
          have hw := written_ok (inv := inv) hcs hfw ?_ hvx
          · rw [hpty, hfg, ← hgi] at hw
            obtain ⟨lv, hlv, hlvok⟩ := hw
            simp at hlv; subst hlv
            exact hlvok
          · have htyok := henv _ hp
            rw [hrt] at htyok
            simp only [tyOK, Bool.and_eq_true, List.all_eq_true] at htyok
            have hvrm : vr ∈ d.variants := by simp [hvr]
            have hlts := fieldTy_lts (adtOK_field htyok.2 hd' hvrm (List.mem_of_getElem? hg)) htyok.1
            intro lt hlt k hk
            subst hk
            rw [hpty, hfg] at hlt
            have := hlts _ hlt
            simp only [ltOK, decide_eq_true_eq] at this
            omega
        · have hji : i ≠ j := Ne.symm hij
          simp only [List.getElem_set_ne hji]
          have h5j := h5 j hj1 hjl
          obtain ⟨lv, hlv, h5k⟩ := hkeep3 (getH st1 p.root).set (.leaf _) (.lf fs[j]) (sitesIn_holder hrl)
            (fun l hl => List.mem_append_right _ (by
              rw [loans_lf] at hl; rw [loans_con]
              exact List.mem_filterMap.mpr ⟨fs[j], List.getElem_mem hjl, by simpa using hl⟩))
            ⟨fs[j], rfl, h5j⟩
          cases hlv
          simp only [holder_set] at h5k
          exact LVOK_mono (setSub_writeSlots _ _ _) h5k
    · rw [getH_setH_other hxy] at hyi ⊢
      obtain ⟨w, hw, hwok⟩ := hI1.held y hy hyl' hyi
      have hz : p.root < fr.la.length := by rw [hm1.la_len]; exact hp
      have hy' : y < fr.la.length := by rw [hm1.la_len]; exact hy
      have hne : (fr.addr y none).aid ≠ (fr.addr p.root none).aid := by
        rw [addr_aid hy', addr_aid hz]
        intro h; exact hxy ((List.Nodup.getElem_inj hm1.la_nodup).mp h)
      refine ⟨w, ?_, ?_⟩
      · rw [hM3', cellAt_other hne, hM2, cellAt_revoke]; exact hw
      · exact store_keep hm1 hk2 hd2 hlo3 htk3 hRA (sitesIn_holder hyl') (setSubW_killThrough _ _ _)
          (hdead _) (fun l hl q hq hmq => (hun.held q (mem_mutLoans_one.mpr ⟨hq, hmq⟩)).mono
            fun l' h => by subst h; exact ⟨y, hyl', hy, hyi, w, hw, hl⟩) hwok
  · intro F hF q hq
    simp only [false_or] at hq
    exact hun.outer F hF q (mem_mutLoans_one.mpr ⟨hq.1, MutL.of_deact hd2 hq.2⟩)

end Borrowck.Proof
