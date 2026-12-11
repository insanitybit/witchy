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
        pi.ty.toPointee = some pt ∧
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
  haid := hm.haid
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


/-- What the value written to a field points at is typed in the root's new slots. -/
theorem written_tgt {inv : Nat → Bool} {slots : List LSet} {cs : List Contrib} {dty : Ty} {av : AV}
    (hcs : contribs dty av = some cs) (hf : fieldWriteOK inv slots cs = true)
    (hlts : ∀ lt ∈ dty.lts, ∀ j, lt = .v j → j < slots.length) {m v}
    (hv : TgtOK env fr ext m av.set av.ty v) : TgtOK env fr ext m (slotSet (writeSlots inv slots cs)) dty v := by
  obtain ⟨he, hmem⟩ := contribs_mem hcs
  refine TgtOK_transfer (fun n h => by simp [AV.set] at h) he ?_ hv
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

theorem writeSlots_inv {inv : Nat → Bool} {slots : List LSet} {cs : List Contrib} {j : Nat}
    (hj : inv j = true) : ∀ x, x ∈ (writeSlots inv slots cs).getD j [] ↔ x ∈ slots.getD j [] := by
  intro x
  rw [mem_writeSlots, hj]
  constructor
  · rintro ⟨-, h | ⟨h, -⟩⟩
    · exact h
    · cases h
  · intro h
    refine ⟨?_, Or.inl h⟩
    by_cases hn : j < slots.length
    · exact hn
    · rw [List.getD_eq_getElem?_getD, List.getElem?_eq_none (by omega)] at h; simp at h

/-- `ValW` of the value written to a field, with the root's new slots. -/
theorem written_okW {inv : Nat → Bool} {slots : List LSet} {cs : List Contrib} {dty : Ty} {av : AV}
    (hcs : contribs dty av = some cs) (hf : fieldWriteOK inv slots cs = true) {v : Val}
    (hinv : ∀ (pt : Pointee) (a : Addr) (l i j : Nat), MutAt env.adts dty v pt a l → pt.lts[i]? = some (Lt.v j) →
      inv j = true)
    {Fs m} (hv : ValW Fs m env fr ext av.set av.ty v) :
    ValW Fs m env fr ext (slotSet (writeSlots inv slots cs)) dty v := by
  obtain ⟨he, hmem⟩ := contribs_mem hcs
  refine ValW.transfer he (fun n h => by simp [AV.set] at h) (fun n h => by simp [slotSet] at h) ?_ hv
  intro dl sl hds hdl n
  have hc := hmem dl sl hds
  have hok := List.all_eq_true.mp hf _ hc
  cases dl with
  | static =>
    simp at hok
    have h0 : av.set sl = [] := by rw [av_set]; exact hok
    rw [h0]; simp [slotSet]
  | v j =>
    have hij : inv j = true := by
      rcases hdl with h | ⟨j', h, pt, a, l, i, hm, hi⟩
      · cases h
      · cases h; exact hinv pt a l i _ hm hi
    simp only [hij, Bool.not_true, Bool.false_or, LSet.eqv_iff] at hok
    simp only [slotSet]
    rw [writeSlots_inv hij]
    exact ⟨fun h => hok.2 n h, fun h => hok.1 n h⟩

/-- `ValB` of the value written to a field, with the root's new slots. -/
theorem written_okB {inv : Nat → Bool} {slots : List LSet} {cs : List Contrib} {dty : Ty} {av : AV}
    (hcs : contribs dty av = some cs) (hf : fieldWriteOK inv slots cs = true) {v : Val}
    (hinv : ∀ (pt : Pointee) (a : Addr) (l i j : Nat), MutAt env.adts dty v pt a l → pt.lts[i]? = some (Lt.v j) →
      inv j = true)
    {Fs m} (hv : ValB Fs m env fr ext av.set av.ty v) :
    ValB Fs m env fr ext (slotSet (writeSlots inv slots cs)) dty v := by
  obtain ⟨he, hmem⟩ := contribs_mem hcs
  refine ValB.transfer he (fun n h => by simp [AV.set] at h) (fun n h => by simp [slotSet] at h) ?_ hv
  intro dl sl hds hdl n
  have hc := hmem dl sl hds
  have hok := List.all_eq_true.mp hf _ hc
  cases dl with
  | static =>
    simp at hok
    have h0 : av.set sl = [] := by rw [av_set]; exact hok
    rw [h0]; simp [slotSet]
  | v j =>
    have hij : inv j = true := by
      rcases hdl with h | ⟨j', h, pt, a, l, i, hm, hi⟩
      · cases h
      · cases h; exact hinv pt a l i _ hm hi
    simp only [hij, Bool.not_true, Bool.false_or, LSet.eqv_iff] at hok
    simp only [slotSet]
    rw [writeSlots_inv hij]
    exact ⟨fun h => hok.2 n h, fun h => hok.1 n h⟩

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
  generalize hinvE : (env.local p.root).ty.slotInv env.adts = inv at hfw ⊢
  rw [exec_write]
  refine Safe.bind (evalOperand_sound hI (fun y hy => hy) (fun y hy => by simp [hy]) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, hS, hsame, hk1, htk1, -, hun, -, hvw, hvt, hvE, -, -, hvb, -⟩
  simp only at hI1 hv hk1 hun hvw hvt hvE hvb ⊢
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
  have hhi : HeapInv M3 := by
    rw [hM2] at hs; exact hI1.hinv.owner_write hm1.loans (hm1.haid_local hp p.pf) hs
  have htk3 : TokKeep m1 M3 := TokKeep.of_eq (by
    obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs; rw [h, hM2]; rfl)
  have hrefs : RefInv M3 := by
    have h2 : RefInv M2 := by rw [hM2]; exact hI1.refs.revoke
    refine h2.setCell hs ?_ ?_ (List.Nodup.sublist List.filter_sublist (by cases x <;> simp [loans_lf, refOf])) ?_
    · intro q hq
      obtain ⟨lt, hc⟩ := hv.chain hq
      obtain ⟨rd, hrd, -⟩ := hc q (mem_chainOf_self m1 q)
      exact hd2.2 q rd hrd
    · intro q hq hmq pos hr
      exact hun.free q (mem_mutLoans_one.mpr ⟨hq, MutL.of_deact hd2 hmq⟩) pos (by rw [hM2] at hr; exact RefAt_revoke.mp hr)
    · intro q hq hmq hk
      exact hun.heap q (mem_mutLoans_one.mpr ⟨hq, MutL.of_deact hd2 hmq⟩) (hk.deact hd2)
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
    fun l hl => ⟨p.root, hrl, hp, hinit1, _, cellAt_local hal, Or.inl hl⟩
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
  have hkeepG : ∀ (S : Lt → LSet) t w, SitesIn S (Covd st1 (lunion (lunion after [p.root]) o.uses)) →
      (∀ l ∈ w.loans, ∀ q ∈ (Val.lf x).loans, MutL m1 q → NoEdge m1 (· = l) q) →
      ValOK env fr ext m1 S t w → ValOK env fr ext M3 S t w :=
    fun S t w hS hno hv => store_keep (Dead := fun _ => False) hm1 hk2 hd2 hlo3 htk3
      (fun pos q hr => (hRA pos q hr).elim (fun h => Or.inl ⟨h.1, id⟩) Or.inr) hS
      ⟨fun _ _ _ h _ _ => h, fun _ _ h => h⟩ (fun _ _ hL hL' => absurd hL hL') hno hv
  have hcell3 : ∀ l r, M3.loans l = some r → r.active = true →
      m1.loans l = some r ∧ cellAt M3 r.addr = cellAt m1 r.addr := by
    intro l r h1 h2
    rw [hlo3, hM2] at h1
    obtain ⟨h0, hov⟩ := revoke_owner_active h1 h2
    refine ⟨h0, ?_⟩
    rw [cellAt_setCell_other hs, hM2, cellAt_revoke]
    intro ha hi'
    simpa [Addr.overlap, ha, hi'] using hov
  -- what the written value points at, kept across the write
  have htv3 : TgtOK env fr ext M3 av.set av.ty (.lf x) := by
    intro b as a l0 r hleaf hr hact hra
    obtain ⟨h0, hcm⟩ := hcell3 l0 r hr hact
    refine DeepOK.stepWith hcell3 (by rw [← hra, hcm]) (fun b1 as1 a1 w hb hw hok => TgtVal.of_val rfl (fun t u hu hv =>
      hkeepG _ _ _ (fun lt n hn => (hS lt n hn).same hsame) (fun l hl q hq hmq => ?_) hv) hok)
      (hvt b as a l0 r hleaf h0 hact hra)
    exact (hvE q (mem_mutLoans_one.mpr ⟨hq, hmq⟩)).mono fun l' h => by
      subst h; exact ⟨b, as, a, l0, r, hleaf, h0, hact, hra, _, _, _, w, hb, hw, hu _ hl⟩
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
  have hW : InvW (⟨env, ext, after, killThrough env
      (setH st1 p.root { init := (getH st1 p.root).init, slots := writeSlots inv (getH st1 p.root).slots cs })
      p.root p.pf, fr⟩ :: stk) M3 := by
    have hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI1.outer F hF).mem.la_len
    rw [hinit1]
    refine (InvW.store (L' := after) (v := .con 0 (fs.set i x)) hI1.w ?_ hp (by rw [hwf1.len]; exact hp) hm1.la_len hI1.las hmF
      (fun y hy _ => by simp [hy]) ?_ ?_ ?_).killThrough hp p.pf hm1.la_len hI1.las hI1.sground hmF
    · -- the root's new value
      have hrw := hI1.w _ List.mem_cons_self p.root hp hrl hinit1 _ (cellAt_local hal)
      intro pt a' l r hmut hr ha hra Z hZ z hz' hza hzl hzi j lh lz h1 h2
      have hmut0 := hmut
      rw [hrt] at hmut hmut0
      obtain ⟨tag', fs', d', vr', i', lt, q, hd2', hvr2, hv2, hf2, hpt2, hfs2⟩ := hmut
      rw [hd'] at hd2'; cases hd2'
      simp only [Val.con.injEq] at hv2; obtain ⟨rfl, rfl⟩ := hv2
      rw [hvr] at hvr2; simp at hvr2; subst hvr2
      have hlh : ∀ jj, lh = .v jj → inv jj = true := by
        intro jj hjj; rw [← hinvE, hrt]; exact MutAt_slotInv hmut0 (hjj ▸ h1)
      by_cases hij : i' = i
      · subst hij
        have hxv : x = .ref a' l := by simpa [List.getElem?_set, hil] using hfs2
        subst hxv
        have hdty : pi.ty = .leaf (vr.fields[i'].subst args) := by rw [hpty, hfg, ← hgi]
        have hf2' : vr.fields[i'] = .ref .mut lt q := by
          rw [List.getElem?_eq_some_iff.mpr ⟨hi1, rfl⟩] at hf2; simpa using hf2
        have hw2 := written_okW (inv := inv) (slots := (getH st1 p.root).slots) hcs hfw (v := .lf (.ref a' l)) ?_ hvw
        · rw [hdty, hf2'] at hw2
          exact hw2 pt a' l r ⟨hpt2, rfl⟩ hr ha hra Z hZ z hz' hza hzl hzi j lh lz h1 h2
        · intro pt0 a0 l0 i0 j0 hm0 hi0
          rw [hdty, hf2'] at hm0
          obtain ⟨rfl, -⟩ := hm0
          rw [← hinvE, hrt]; exact MutAt_slotInv hmut0 (hpt2 ▸ hi0)
      · have hfs3 : fs[i']? = some (.ref a' l) := by
          rw [List.getElem?_set_ne (Ne.symm hij)] at hfs2; exact hfs2
        rw [hrt] at hrw
        obtain ⟨hF1, hB1⟩ := hrw pt a' l r ⟨0, fs, d, vr, i', lt, q, hd', by simp [hvr], rfl, hf2, hpt2, hfs3⟩
          hr ha hra Z hZ z hz' hza hzl hzi j lh lz h1 h2
        have hsame' : ∀ n, n ∈ slotSet (writeSlots inv (getH st1 p.root).slots cs) lh ↔
            n ∈ (getH st1 p.root).set lh := by
          intro n
          cases lh with
          | static => simp [slotSet, Holder.set]
          | v jj => simp only [slotSet, holder_set]; exact writeSlots_inv (hlh jj rfl) n
        exact ⟨hF1.mono (fun n hn => (hsame' n).mp hn) (fun _ h => h),
          fun jj hjj hinvz => (hB1 jj hjj hinvz).mono (fun _ h => h) fun n hn => (hsame' n).mpr hn⟩
    · intro l r' h1 h2
      rw [hlo3, hM2] at h1
      obtain ⟨h0, hov⟩ := revoke_owner_active h1 h2
      refine ⟨fun he => ?_, r', h0, h2, rfl⟩
      rw [he] at hov; simp [Addr.overlap, ovlF, Frame.addr] at hov
    · intro b hb
      rw [hM3', cellAt_other hb, hM2, cellAt_revoke]
    · rw [hM3']; exact cellAt_local (by simp; rfl)
  have hB : InvB (⟨env, ext, after, killThrough env
      (setH st1 p.root { init := (getH st1 p.root).init, slots := writeSlots inv (getH st1 p.root).slots cs })
      p.root p.pf, fr⟩ :: stk) M3 := by
    have hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI1.outer F hF).mem.la_len
    -- a `&mut` leaf of the new record at the written field is the written value's
    have hfield : ∀ i' lt q', vr.fields[i']? = some (.ref .mut lt q') → i' = i → pi.ty = .leaf (.ref .mut (lt.subst args) (q'.subst args)) := by
      intro i' lt q' hf2 hij
      subst hij
      have hf2' : vr.fields[i'] = .ref .mut lt q' := by
        rw [List.getElem?_eq_some_iff.mpr ⟨hi1, rfl⟩] at hf2; simpa using hf2
      rw [hpty, hfg, ← hgi, hf2']; rfl
    have hanc : ∀ q ∈ (Val.lf x).loans, MutL m1 q → NoEdge m1 (fun l => l ∈ (Val.lf x).loans ∨
        ∃ H ∈ (⟨env, ext, lunion (lunion after [p.root]) o.uses, st1, fr⟩ :: stk : List SFrame), ∃ y, y < H.env.N ∧
          y ∈ H.live ∧ (getH H.st y).init = .yes ∧ ∃ u, cellAt m1 (H.fr.addr y none) = some u ∧ l ∈ u.loans) q := by
      intro q hqv hqm l hlC e he re hre hpe
      have hqM : q ∈ mutLoans m1 [.lf x] := mem_mutLoans_one.mpr ⟨hqv, hqm⟩
      rcases hlC with hl | ⟨H, hH, y, hy, hyl, hyi, u, hu, hlu⟩
      · exact hun.self q hqM l (by simpa using hl) e he re hre hpe
      · rcases List.mem_cons.mp hH with rfl | hH
        · exact hun.held q hqM l ⟨y, hyl, hy, hyi, u, hu, Or.inl hlu⟩ e he re hre hpe
        · exact hun.outer H hH q hqM l ⟨y, hyl, hy, hyi, u, hu, Or.inl hlu⟩ e he re hre hpe
    rw [hinit1]
    refine (InvB.update (L' := after) (v := .con 0 (fs.set i x)) (v0 := .con 0 fs) (w := .lf x) hI1.b ?_ hp
      (by rw [hwf1.len]; exact hp) hm1.la_len hI1.las hmF (fun y hy _ => by simp [hy]) hrl hinit1 (cellAt_local hal)
      (fun l r' h1 h2 => by rw [hlo3, hM2] at h1; exact ⟨r', (revoke_owner_active h1 h2).1, h2, rfl⟩)
      (fun b hb => by rw [hM3', cellAt_other hb, hM2, cellAt_revoke])
      (by rw [hM3']; exact cellAt_local (by simp; rfl))
      (fun l _ _ => (chainOf_congr (m := revoke m1 none (fr.addr p.root p.pf) true) (by rw [hlo3, hM2]) l).trans
        (by rw [chainOf_revoke'])) hm1.loans
      (fun lt n hn => setSub_writeSlots _ _ _ lt n (by rwa [holder_set] at hn)) ?_ hanc).killThrough hp p.pf
      hm1.la_len hI1.las hI1.sground hmF
    · -- the new record's `ValB`, in the frames before the write
      have hrb := hI1.b _ List.mem_cons_self p.root hp hrl hinit1 _ (cellAt_local hal)
      intro b as a' l r hmut hr ha hra G hG z hzN hzl hzi wz hwz pt' a2 q rq hmq hrq haq hraq hq hql
      have hmut0 := hmut
      rw [hrt] at hmut hmut0
      obtain ⟨tag', fs', d', vr', i', lt, q', hd2', hvr2, hv2, hf2, hpt2, hfs2⟩ := hmut
      rw [hd'] at hd2'; cases hd2'
      simp only [Val.con.injEq] at hv2; obtain ⟨rfl, rfl⟩ := hv2
      rw [hvr] at hvr2; simp at hvr2; subst hvr2
      by_cases hij : i' = i
      · have hdty := hfield i' lt q' hf2 hij
        subst hij
        have hxv : x = .ref a' l := by simpa [List.getElem?_set, hil] using hfs2
        subst hxv
        have hw2 := written_okB (inv := inv) (slots := (getH st1 p.root).slots) hcs hfw (v := .lf (.ref a' l)) ?_ hvb
        · rw [hdty] at hw2
          exact hw2 b as a' l r ⟨hpt2, rfl⟩ hr ha hra G hG z hzN hzl hzi wz hwz pt' a2 q rq hmq hrq haq hraq hq hql
        · intro pt0 a0 l0 i0 j0 hm0 hi0
          rw [hdty] at hm0
          obtain ⟨rfl, -⟩ := hm0
          rw [← hinvE, hrt]; exact MutAt_slotInv hmut0 (hpt2 ▸ hi0)
      · have hfs3 : fs[i']? = some (.ref a' l) := by
          rw [List.getElem?_set_ne (Ne.symm hij)] at hfs2; exact hfs2
        rw [hrt] at hrb
        obtain ⟨as2, h1, h2⟩ := hrb b as a' l r ⟨0, fs, d, vr, i', lt, q', hd', by simp [hvr], rfl, hf2, hpt2, hfs3⟩
          hr ha hra G hG z hzN hzl hzi wz hwz pt' a2 q rq hmq hrq haq hraq hq hql
        refine ⟨as2, h1, fun μ => (h2 μ).mono (fun n hn => ?_) (fun _ h => h)⟩
        rcases MutAt_subst_slot hmut0 μ with h0 | ⟨jj, h0, hinv⟩
        · rw [h0] at hn; simp [slotSet] at hn
        · rw [h0] at hn ⊢
          rw [← hrt, hinvE] at hinv
          simp only [slotSet, holder_set] at hn ⊢
          exact (writeSlots_inv hinv n).mp hn
    · -- the record's `&mut` leaves: the old record's, or the written value's
      intro pt a' q hm
      rw [hrt] at hm
      obtain ⟨tag', fs', d', vr', i', lt, q', hd2', hvr2, hv2, hf2, hpt2, hfs2⟩ := hm
      rw [hd'] at hd2'; cases hd2'
      simp only [Val.con.injEq] at hv2; obtain ⟨rfl, rfl⟩ := hv2
      rw [hvr] at hvr2; simp at hvr2; subst hvr2
      by_cases hij : i' = i
      · have hdty := hfield i' lt q' hf2 hij
        subst hij
        have hxv : x = .ref a' q := by simpa [List.getElem?_set, hil] using hfs2
        subst hxv
        have hm' : MutAt env.adts pi.ty (.lf (.ref a' q)) pt a' q := by rw [hdty]; exact ⟨hpt2, rfl⟩
        obtain ⟨_, hm'', -, -⟩ := MutAt_transfer (ts := av.ty) hm' (by rw [hpty]; exact hera)
        exact Or.inr ⟨by simp [Val.loans], MutAt_mutL hm'' hv⟩
      · have hfs3 : fs[i']? = some (.ref a' q) := by
          rw [List.getElem?_set_ne (Ne.symm hij)] at hfs2; exact hfs2
        refine Or.inl ?_
        rw [hrt]
        exact ⟨0, fs, d, vr, i', lt, q', hd', by simp [hvr], rfl, hf2, hpt2, hfs3⟩
  have hltsW : ∀ lt ∈ pi.ty.lts, ∀ k, lt = .v k → k < (getH st1 p.root).slots.length := by
    have htyok := henv _ hp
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
  refine hI1.lift ⟨?_, ?_, ?_, ?_⟩ hz ?_ htok hrefs hhi hW hB
  · rw [hM3']
    refine hm2.update hp ?_
    intro l r hl hact hroot haid
    have hz : p.root < fr.la.length := by rw [hm2.la_len]; exact hp
    obtain ⟨pi2, pt2, w2, hidx, hpi2, hpt2, hw2, hpw2⟩ :=
      hm2.targets l r hl hact hroot p.root hz (by rw [haid, addr_aid hz])
    refine ⟨pi2, pt2, w2, hidx, hpi2, hpt2, ?_, hpw2⟩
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
            fun l' h => by subst h; exact ⟨y, hyl', hy, hyi, w, hw, Or.inl hl⟩) hwok
  · intro y hy hyl hyi w hw
    have hys : y <
        (setH st1 p.root { init := (getH st1 p.root).init, slots := writeSlots inv (getH st1 p.root).slots cs }).length := by
      simp [hwf1.len]; exact hy
    rw [getH_killThrough hys] at hyi ⊢
    have hyl' : y ∈ lunion (lunion after [p.root]) o.uses := by simp [hyl]
    intro b as a l0 r hleaf hr hact hra
    subst hra
    obtain ⟨h0, hcm⟩ := hcell3 l0 r hr hact
    by_cases hxy : y = p.root
    · subst hxy
      rw [getH_setH_same (by rw [hwf1.len]; exact hp)] at hyi ⊢
      have hw0 : cellAt M3 (fr.addr p.root none) = some (.con 0 (fs.set i x)) := by
        rw [hM3']; exact cellAt_local (by simp; rfl)
      rw [hw0, Option.some.injEq] at hw; subst hw
      rw [hrt] at hleaf
      obtain ⟨tag', fs', d', vr', i', k', lt, q, hd2', hvr2, hv2, hf2, hpt2, hfs2⟩ := hleaf
      rw [hd'] at hd2'; cases hd2'
      simp only [Val.con.injEq] at hv2; obtain ⟨rfl, rfl⟩ := hv2
      rw [hvr] at hvr2; simp at hvr2; subst hvr2
      -- the target, typed in the root's written slots, with no edge out of the written `&mut` loans
      obtain ⟨hD, hno⟩ : DeepOK env fr ext M3 (slotSet (writeSlots inv (getH st1 p.root).slots cs)) b as r.addr ∧
          ∀ l, LoanBelow env.adts M3 b as r.addr l → ∀ q ∈ (Val.lf x).loans, MutL m1 q → NoEdge m1 (· = l) q := by
        by_cases hij : i' = i
        · subst hij
          have hxv : x = .ref r.addr l0 := by simpa [List.getElem?_set, hil] using hfs2
          subst hxv
          have hdty : pi.ty = .leaf (vr.fields[i'].subst args) := by rw [hpty, hfg, ← hgi]
          have hf2' : vr.fields[i'] = .ref k' lt q := by
            rw [List.getElem?_eq_some_iff.mpr ⟨hi1, rfl⟩] at hf2; simpa using hf2
          have ht2 := written_tgt (inv := inv) (slots := (getH st1 p.root).slots) hcs hfw hltsW htv3
          rw [hdty, hf2'] at ht2
          refine ⟨ht2 b as r.addr l0 r ⟨hpt2, rfl⟩ hr hact rfl, fun l hl q' hq hmq => ?_⟩
          exact (hvE q' (mem_mutLoans_one.mpr ⟨hq, hmq⟩)).mono fun l' h => by
            subst h
            obtain ⟨as2, hrl2, -⟩ := RefLeaf_transfer (td := pi.ty) (ts := av.ty)
              (by rw [hdty, hf2']; exact ⟨hpt2, rfl⟩) (contribs_mem hcs).1
            exact ⟨b, as2, r.addr, l0, r, hrl2, h0, hact, rfl,
              (LoanBelow.back (m' := M3) (by rw [hlo3]; exact hd2) (fun l r h1 h2 => (hcell3 l r h1 h2).2) hcm hl).args as2⟩
        · have hfs3 : fs[i']? = some (.ref r.addr l0) := by
            rw [List.getElem?_set_ne (Ne.symm hij)] at hfs2; exact hfs2
          have hleaf0 : RefLeaf env.adts (env.local p.root).ty (.con 0 fs) (.adt b as) r.addr l0 := by
            rw [hrt]; exact ⟨0, fs, d, vr, i', k', lt, q, hd', by simp [hvr], rfl, hf2, hpt2, hfs3⟩
          have hno : ∀ l, LoanBelow env.adts m1 b as r.addr l → ∀ q ∈ (Val.lf x).loans, MutL m1 q → NoEdge m1 (· = l) q :=
            fun l hl q' hq hmq => (hun.held q' (mem_mutLoans_one.mpr ⟨hq, hmq⟩)).mono fun l' h => by
              subst h
              exact ⟨p.root, hrl, hp, hinit1, _, cellAt_local hal, Or.inr ⟨b, as, r.addr, l0, r, hleaf0, h0, hact, rfl, hl⟩⟩
          refine ⟨DeepOK.stepWith hcell3 hcm (fun b1 as1 a1 w hb hw hok => ?_)
            (hI1.tgt p.root hp hrl hinit1 _ (cellAt_local hal) b as r.addr l0 r hleaf0 h0 hact rfl),
            fun l hl => hno l (LoanBelow.back (m' := M3) (by rw [hlo3]; exact hd2) (fun l r h1 h2 => (hcell3 l r h1 h2).2) hcm hl)⟩
          have := TgtVal.of_val rfl (fun t u hu hv => hkeepG _ _ _ (sitesIn_holder hrl)
            (fun l hl => hno l ⟨_, _, _, w, hb, hw, hu l hl⟩) hv) hok
          simp only [holder_set] at this
          exact TgtVal_mono (setSub_writeSlots _ _ _) this
      refine DeepOK.stepWith (fun l r h1 h2 => ⟨h1, rfl⟩) rfl (fun b1 as1 a1 w hb hw hok => ?_) hD
      refine TgtVal.of_val rfl (fun t u hu hv => ValOK_mono_w (setSubW_killThrough _ _ _)
        (fun l hl => pinsKept_store hd2 hlo3 hRA
        (hdead _) fun q hq hmq => hno l ⟨_, _, _, w, hb, hw, hu l hl⟩ q hq hmq) hv) ?_
      simpa only [holder_set] using hok
    · rw [getH_setH_other hxy] at hyi ⊢
      have hz : p.root < fr.la.length := by rw [hm1.la_len]; exact hp
      have hy' : y < fr.la.length := by rw [hm1.la_len]; exact hy
      have hne : (fr.addr y none).aid ≠ (fr.addr p.root none).aid := by
        rw [addr_aid hy', addr_aid hz]
        intro h; exact hxy ((List.Nodup.getElem_inj hm1.la_nodup).mp h)
      rw [hM3', cellAt_other hne, hM2, cellAt_revoke] at hw
      refine DeepOK.stepWith hcell3 hcm (fun b1 as1 a1 w2 hb hw2 hok => ?_)
        (hI1.tgt y hy hyl' hyi w hw b as r.addr l0 r hleaf h0 hact rfl)
      exact TgtVal.of_val rfl (fun t u hu hv => store_keep hm1 hk2 hd2 hlo3 htk3 hRA (sitesIn_holder hyl') (setSubW_killThrough _ _ _)
          (hdead _) (fun l hl q hq hmq => (hun.held q (mem_mutLoans_one.mpr ⟨hq, hmq⟩)).mono
            fun l' h => by subst h; exact ⟨y, hyl', hy, hyi, w, hw, Or.inr ⟨b, as, r.addr, l0, r, hleaf, h0, hact, rfl, _, _, _, w2, hb, hw2, hu _ hl⟩⟩) hv) hok
  · intro F hF q hq
    simp only [false_or] at hq
    exact hun.outer F hF q (mem_mutLoans_one.mpr ⟨hq.1, MutL.of_deact hd2 hq.2⟩)

end Borrowck.Proof
