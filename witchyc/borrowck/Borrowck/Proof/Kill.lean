import Borrowck.Proof.Wf

/-! `kill x`: the local's storage ends and it gets fresh, uninitialized storage. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem nodup_set {l : List Nat} {x a : Nat} (hl : l.Nodup) (ha : a ∉ l) : (l.set x a).Nodup := by
  unfold List.Nodup at hl ⊢
  rw [List.pairwise_iff_getElem] at hl ⊢
  intro i j hi hj hij
  simp only [List.length_set] at hi hj
  rw [List.getElem_set, List.getElem_set]
  by_cases h1 : x = i
  · subst h1
    have : x ≠ j := by omega
    simp only [this, ite_false, ite_true]
    intro h; exact ha (h ▸ List.getElem_mem hj)
  · by_cases h2 : x = j
    · subst h2
      simp only [h1, ite_false, ite_true]
      intro h; exact ha (h ▸ List.getElem_mem hi)
    · simp only [h1, h2, ite_false]
      exact hl i j hi hj hij

/-- The frame after `kill x`, with fresh storage `a` for `x`. -/
def killFrame (fr : Frame) (x a : Nat) : Frame := { fr with la := fr.la.set x a }

theorem killFrame_addr {x a y : Nat} (hy : y ≠ x) (pf : Option Nat) :
    (killFrame fr x a).addr y pf = fr.addr y pf := by
  simp only [killFrame, Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_set_ne (Ne.symm hy)]

theorem Wit_frame {x a L k b pt}
    (hS : ∀ n si, L = .site n → env.site n = some si → si.place.deref = false → si.place.root ≠ x)
    (hb : b.aid ≠ a) (h : Wit env fr ext L k b pt) : Wit env (killFrame fr x a) ext L k b pt := by
  cases L with
  | site n =>
    obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, hok, haddr⟩ := h
    exact ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, hok, by rw [killFrame_addr (hS n si rfl hsi hd)]; exact haddr⟩
  | sym i =>
    obtain ⟨he, hn', hok⟩ := h
    refine ⟨he, fun hin => ?_, hok⟩
    rcases List.mem_or_eq_of_mem_set hin with h | h
    · exact hn' h
    · exact hb h

theorem PinW_frame {x a L rp rd pos} (hp1 : pos.aid ≠ (fr.addr x none).aid) (hp2 : pos.aid ≠ a)
    (h : PinW env fr ext L rp rd pos) : PinW env (killFrame fr x a) ext L rp rd pos := by
  cases L with
  | site n =>
    obtain ⟨si, hsi, hd, hroot, hpos, hk, ht⟩ := h
    have hne : si.place.root ≠ x := by
      intro he; apply hp1; rw [hpos, he]; rfl
    exact ⟨si, hsi, hd, hroot, by rw [killFrame_addr hne]; exact hpos, hk, ht⟩
  | sym i =>
    obtain ⟨he, hn⟩ := h
    refine ⟨he, fun hin => ?_⟩
    rcases List.mem_or_eq_of_mem_set hin with h | h
    · exact hn h
    · exact hp2 h

theorem ChainOK_frame {m x a} {W : Loan → Prop} {l}
    (hS : ∀ n si, W (.site n) → env.site n = some si → si.place.deref = false → si.place.root ≠ x)
    (hfr : ∀ l r, m.loans l = some r → r.addr.aid ≠ a)
    (hpos : ∀ pos p, RefAt m pos p → pos.aid ≠ (fr.addr x none).aid ∧ pos.aid ≠ a)
    (h : ChainOK env fr ext m W l) : ChainOK env (killFrame fr x a) ext m W l := by
  intro d hd
  obtain ⟨rd, hrd, ha, hcov, hpin⟩ := h d hd
  refine ⟨rd, hrd, ha, hcov.imp_left fun ⟨L, k, b, pt, hL, hw, hwi, hk⟩ =>
    ⟨L, k, b, pt, hL, Wit_frame (fun n si he => hS n si (he ▸ hL)) (by rw [← hwi.1]; exact hfr d rd hrd) hw, hwi, hk⟩,
    fun p rp hp hrp hmk pos hr => ?_⟩
  · obtain ⟨L', hL', hpw⟩ := hpin p rp hp hrp hmk pos hr
    exact ⟨L', hL', PinW_frame (hpos pos p hr).1 (hpos pos p hr).2 hpw⟩

theorem LVOK_frame {m S x a} (hS : ∀ lt n si, Loan.site n ∈ S lt → env.site n = some si →
    si.place.deref = false → si.place.root ≠ x) (hfr : ∀ l r, m.loans l = some r → r.addr.aid ≠ a)
    (hpos : ∀ pos p, RefAt m pos p → pos.aid ≠ (fr.addr x none).aid ∧ pos.aid ≠ a)
    {t v} (hv : LVOK env fr ext m S t v) :
    LVOK env (killFrame fr x a) ext m S t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a', l, r, h1, h2, h3, h4, h5, h6, htop⟩ := hv
    refine ⟨a', l, r, h1, h2, h3, h4, h5, ChainOK_frame (fun n si hn => hS lt n si hn) hfr hpos h6,
      htop.imp_left fun ⟨L, k', b, pt', hL, hw, hkk, hsub⟩ => ?_⟩
    have hb : b.aid = a'.aid := by
      rcases hsub with ⟨he, -⟩ | ⟨-, j, f, he, -⟩ <;> rw [he]
    exact ⟨L, k', b, pt', hL, Wit_frame (fun n si he => hS lt n si (he ▸ hL)) (by rw [hb, ← h5]; exact hfr l r h2) hw,
      hkk, hsub⟩

theorem ValOK_frame {m S x a} (hS : ∀ lt n si, Loan.site n ∈ S lt → env.site n = some si →
    si.place.deref = false → si.place.root ≠ x) (hfr : ∀ l r, m.loans l = some r → r.addr.aid ≠ a)
    (hpos : ∀ pos p, RefAt m pos p → pos.aid ≠ (fr.addr x none).aid ∧ pos.aid ≠ a)
    {t v} (hv : ValOK env fr ext m S t v) :
    ValOK env (killFrame fr x a) ext m S t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_frame hS hfr hpos h2⟩
  | adt a' args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_frame hS hfr hpos (h5 i h1 h2)⟩

theorem exec_kill (P : Program) (n : Nat) (fr : Frame) (m : Mem) (x : Nat) :
    exec P (n + 1) fr m (.kill x) =
      .ok (killFrame fr x (freeAlloc m (fr.la.getD x 0)).nextA,
        (newAlloc (freeAlloc m (fr.la.getD x 0)) [.uninit]).1, .normal) := by
  rw [exec]; rfl

theorem kill_sound {after st m x} (hI : Inv env ext stk (lerase after x) st fr m) (hx : x < env.N)
    (hk : killOK env st after x = true) :
    Inv env ext stk after (killThrough env (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }) x none)
      (killFrame fr x (freeAlloc m (fr.la.getD x 0)).nextA)
      (newAlloc (freeAlloc m (fr.la.getD x 0)) [.uninit]).1 := by
  have hm := hI.mem
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  have hold : fr.la.getD x 0 = fr.la[x] := by
    rw [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx']; rfl
  rw [hold]
  have hA : (freeAlloc m fr.la[x]).nextA = m.nextA := rfl
  rw [hA]
  have hnot : m.nextA ∉ fr.la := by
    intro h
    obtain ⟨i, hi, hie⟩ := List.getElem_of_mem h
    have := hm.la_lt i hi
    omega
  -- the allocations after the kill
  have hal : ∀ aid, (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1.allocs aid =
      if aid = m.nextA then some { live := true, cells := [.uninit] }
      else if aid = fr.la[x] then (m.allocs aid).map fun a => { a with live := false }
      else m.allocs aid := by
    intro aid
    simp only [newAlloc, freeAlloc, upd]
  have hcell : ∀ b : Addr, b.aid ≠ m.nextA → b.aid ≠ fr.la[x] →
      cellAt (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 b = cellAt m b := by
    intro b h1 h2
    simp only [cellAt, hal, h1, h2, ite_false]
  have hRA : ∀ pos p, RefAt (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 pos p →
      RefAt m pos p ∧ pos.aid ≠ fr.la[x] ∧ pos.aid ≠ m.nextA := by
    intro pos p h
    have h0 := RefAt_freeAlloc (RefAt_newAlloc_uninit h)
    refine ⟨h0, fun he => ?_, fun he => ?_⟩
    · have hl := h.1
      have hxn : fr.la[x] ≠ m.nextA := by have := hm.la_lt x hx'; omega
      simp only [isLive, hal, he, hxn, ite_false, ite_true] at hl
      cases hmx : m.allocs fr.la[x] <;> simp [hmx] at hl
    · have hl := h0.1
      simp only [isLive, he, hm.allocs_fresh m.nextA (Nat.le_refl _)] at hl
      cases hl
  have hne : ∀ y (hy : y < fr.la.length), y ≠ x → fr.la[y] ≠ fr.la[x] := by
    intro y hy hyx h
    exact hyx ((List.Nodup.getElem_inj hm.la_nodup).mp h)
  have hlen : (killFrame fr x m.nextA).la.length = fr.la.length := by simp [killFrame]
  have hget : ∀ y (hy : y < fr.la.length), y ≠ x → (killFrame fr x m.nextA).la[y]'(by rw [hlen]; exact hy) = fr.la[y] := by
    intro y hy hyx
    simp only [killFrame]
    rw [List.getElem_set_ne (Ne.symm hyx)]
  have hgetx : (killFrame fr x m.nextA).la[x]'(by rw [hlen]; exact hx') = m.nextA := by
    simp [killFrame]
  have hM : MemOK env (killFrame fr x m.nextA) (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 := by
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    · rw [hlen]; exact hm.la_len
    · exact nodup_set hm.la_nodup hnot
    · intro y hy
      rw [hlen] at hy
      by_cases hyx : y = x
      · subst hyx
        refine ⟨.uninit, ?_⟩
        rw [hgetx, hal]; simp
      · rw [hget y hy hyx, hal]
        have h1 : fr.la[y] ≠ m.nextA := by have := hm.la_lt y hy; omega
        simp only [h1, hne y hy hyx, ite_false]
        exact hm.la_alloc y hy
    · intro y hy
      rw [hlen] at hy
      show _ < m.nextA + 1
      by_cases hyx : y = x
      · subst hyx; rw [hgetx]; omega
      · rw [hget y hy hyx]; have := hm.la_lt y hy; omega
    · intro aid h
      show (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1.allocs aid = none
      rw [hal]
      have h1 : aid ≠ m.nextA := by
        have : m.nextA + 1 ≤ aid := h
        omega
      have h2 : aid ≠ fr.la[x] := by have := hm.la_lt x hx'; have : m.nextA + 1 ≤ aid := h; omega
      simp only [h1, h2, ite_false]
      exact hm.allocs_fresh aid (by have : m.nextA + 1 ≤ aid := h; omega)
    · exact hm.loans_fresh
    · exact hm.loans.congr rfl (by show m.nextA ≤ m.nextA + 1; omega)
    · intro d rd q rq h1 h2 h3 hw hin
      rcases List.mem_or_eq_of_mem_set hin with hin | hin
      · exact hm.haid d rd q rq h1 h2 h3 hw hin
      · have := hm.aid_lt d rd h1; omega
    · intro l r h hact hroot z hz hza
      rw [hlen] at hz
      have hlt := hm.aid_lt l r h
      by_cases hzx : z = x
      · subst hzx; rw [hgetx] at hza; omega
      · rw [hget z hz hzx] at hza
        obtain ⟨pi, pt, v, h1, h2, h3, h4, h5, h6⟩ := hm.targets l r h hact hroot z hz hza
        refine ⟨pi, pt, v, h1, h2, h3, h4, ?_, h6⟩
        rw [hcell _ (by omega) (by rw [hza]; exact hne z hz hzx)]
        exact h5
  have hKlt : ∀ b ∈ keepLa stk, b < m.nextA := by
    intro b hb
    obtain ⟨F, hF, hbF⟩ := mem_keepLa.mp hb
    obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hbF
    exact (hI.outer F hF).mem.la_lt i hi
  have hz : Frozen (keepLa stk) (fun _ => False) m (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 := by
    refine ⟨by show m.nextA ≤ m.nextA + 1; omega, ?_, fun _ _ h _ _ _ => h, fun _ _ _ _ _ => rfl,
      fun pos p _ h => Or.inl (hRA pos p h).1, fun _ h => h, fun h => h.congr rfl, fun t r h ha => ⟨r, h, ha, rfl⟩⟩
    intro aid hK
    rw [hal]
    have h1 : aid ≠ m.nextA := by have := hKlt aid hK; omega
    have h2 : aid ≠ fr.la[x] := fun h => nodup_append_disj hI.las (h ▸ List.getElem_mem hx') hK
    simp only [h1, h2, ite_false]
  -- the token invariant: the old storage leaves the frames, the new one is empty and fresh
  have hK' : ∀ b ∈ allLa (killFrame fr x m.nextA) stk, b = m.nextA ∨ b ∈ allLa fr stk := by
    intro b hb
    rw [allLa_eq] at hb ⊢
    rcases List.mem_append.mp hb with hb | hb
    · rcases List.mem_or_eq_of_mem_set hb with hb | hb
      · exact Or.inr (List.mem_append_left _ hb)
      · exact Or.inl hb
    · exact Or.inr (List.mem_append_right _ hb)
  have hxK : fr.la[x] ∈ allLa fr stk := List.mem_append_left _ (List.getElem_mem hx')
  have htok : TokInv (allLa (killFrame fr x m.nextA) stk) (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 := by
    have ht := hI.tok
    refine ⟨⟨?_, ht.fresh, ?_, ?_, ht.uniq⟩, ht.ivl, ht.heap.of fun b hb hl => ?_⟩
    rotate_right
    · have hxl : x < fr.la.length := hx'
      have h1 : b ≠ m.nextA := fun he => hb (by
        rw [he, allLa_eq]; refine List.mem_append_left _ ?_
        show m.nextA ∈ fr.la.set x m.nextA
        have := List.getElem_mem (l := fr.la.set x m.nextA) (by simp; omega) (n := x)
        simpa using this)
      have h2 : b ≠ fr.la[x] := fun he => by
        subst he; simp only [isLive, hal, h1, ite_true, ite_false] at hl
        cases hm0 : m.allocs fr.la[x] <;> simp [hm0] at hl
      refine ⟨fun hin => hb ?_, by rw [hal]; simp [h1, h2]⟩
      rw [allLa_eq] at hin ⊢
      rcases List.mem_append.mp hin with h' | h'
      · obtain ⟨i, hi, he⟩ := List.getElem_of_mem h'
        have hix : i ≠ x := fun hix => h2 (by subst hix; exact he.symm)
        refine List.mem_append_left _ ?_
        show b ∈ fr.la.set x m.nextA
        have := List.getElem_mem (l := fr.la.set x m.nextA) (n := i) (by simp; omega)
        rw [List.getElem_set_ne (Ne.symm hix)] at this; rw [← he]; exact this
      · exact List.mem_append_right _ h'
    · intro aid hK al hal' w hw
      rw [hal] at hal'
      by_cases h1 : aid = m.nextA
      · simp only [h1, ite_true, Option.some.injEq] at hal'
        subst hal'; simp at hw; subst hw; exact HomeOK_nil rfl
      · rcases hK' aid hK with h | hK0
        · exact absurd h h1
        simp only [h1, ite_false] at hal'
        split at hal'
        · cases hm0 : m.allocs aid with
          | none => rw [hm0] at hal'; cases hal'
          | some al0 =>
            rw [hm0] at hal'; simp only [Option.map_some, Option.some.injEq] at hal'
            subst hal'
            exact ht.homes aid hK0 al0 hm0 w hw
        · exact ht.homes aid hK0 al hal' w hw
    · intro t r h1 h2
      obtain ⟨ha, hn⟩ := ht.aid t r h1 h2
      refine ⟨by show _ < m.nextA + 1; omega, fun hin => ?_⟩
      rcases hK' _ hin with h | h
      · omega
      · exact hn h
    · intro t r h1 h2 h3
      obtain ⟨ha, hn⟩ := ht.aid t r h1 h2
      have hl := ht.live t r h1 h2 h3
      have e1 : r.aid ≠ m.nextA := by omega
      have e2 : r.aid ≠ fr.la[x] := fun h => hn (h ▸ hxK)
      simp only [isLive] at hl ⊢
      rw [hal]; simp only [e1, e2, ite_false]; exact hl
  have hhi : HeapInv (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 := by
    have hxn : fr.la[x] ≠ m.nextA := by have := hm.la_lt x hx'; omega
    refine hI.hinv.of_cells (Deact.refl _) TokEqv.rfl' (fun q rq hq hl => ?_) ?_
    · have h1 : rq.addr.aid ≠ m.nextA := by have := hm.aid_lt q rq hq; omega
      by_cases h2 : rq.addr.aid = fr.la[x]
      · simp only [isLive, hal, h1, h2, hxn, ite_false, ite_true] at hl
        cases hmx : m.allocs fr.la[x] <;> simp [hmx] at hl
      · simpa [isLive, hal, h1, h2] using hl
    · intro d rd q rq t h1 h2 h3 hw hv hl' hl hct hfd
      have hq1 : rq.addr.aid ≠ m.nextA := by have := hm.aid_lt q rq h3; omega
      have hq2 : rq.addr.aid ≠ fr.la[x] := fun h2 => by
        simp only [isLive, hal, hq1, h2, hxn, ite_false, ite_true] at hl'
        cases hmx : m.allocs fr.la[x] <;> simp [hmx] at hl'
      have hd1 : rd.addr.aid ≠ m.nextA := by have := hm.aid_lt d rd h1; omega
      have hd2 : rd.addr.aid ≠ fr.la[x] := fun h =>
        hm.haid d rd q rq h1 h2 h3 hw (by rw [h]; exact List.getElem_mem hx')
      exact ⟨hcell _ hq1 hq2, Or.inl (hcell _ hd1 hd2)⟩
  refine Inv.mk ⟨hM, ?_, ?_⟩ (outer_frozen hI.outer hI.sground hz (OuterFree.none _ _) hM.global) ?_ hI.ground
    hI.sground hI.adts htok (hI.refs.congr (fun pos l h => (hRA pos l h).1) (fun l r h => ⟨r, h, rfl⟩) fun _ h => h.congr (by rfl)) hhi
  · exact (hI.wf.set (by simp)).killThrough _ _
  · intro y hy hyl hyi
    have hys : y < (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }).length := by
      simp [hI.wf.len]; exact hy
    rw [getH_killThrough hys] at hyi ⊢
    have hyx : y ≠ x := by
      intro h; subst h
      rw [getH_setH_same (by rw [hI.wf.len]; exact hy)] at hyi; cases hyi
    rw [getH_setH_other hyx] at hyi ⊢
    obtain ⟨w, hw, hwok⟩ := hI.held y hy (by simp [hyl, hyx]) hyi
    have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
    refine ⟨w, ?_, ?_⟩
    · rw [killFrame_addr hyx, hcell]
      · exact hw
      · rw [addr_aid hy']; have := hm.la_lt y hy'; omega
      · rw [addr_aid hy']; exact hne y hy' hyx
    · have hw1 : ValOK env fr ext (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 (getH st y).set
          (env.local y).ty w :=
        ValOK_tokmap (m := m) (m' := (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1) rfl (fun pos p h => (hRA pos p h).1) (fun x _ r h ha => ⟨r, h, ha, rfl⟩) hwok
      refine ValOK_mono_w (setSubW_killThrough _ _ _) (fun l _ => ?_) (ValOK_frame ?_
        (fun l r h => by have := hm.aid_lt l r h; omega)
        (fun pos p h => ⟨by rw [addr_aid hx']; exact (hRA pos p h).2.1, (hRA pos p h).2.2⟩) hw1)
      · intro lt e he re p rp hre hp hrp hk' pos L hr hL hpw
        refine Classical.byContradiction fun hL' => ?_
        obtain ⟨pf', rfl, -⟩ := pin_dead hL hL' hpw
        apply (hRA _ _ hr).2.2
        rw [addr_aid (by rw [hlen]; exact hx'), hgetx]
      intro lt n si hn hsi hd
      have hka := List.all_eq_true.mp hk y hyl
      cases lt with
      | static => simp [Holder.set] at hn
      | v j =>
        simp only [Holder.set, List.getD_eq_getElem?_getD] at hn
        cases hs : (getH st y).slots[j]? with
        | none => simp [hs] at hn
        | some s =>
          simp only [hs, Option.getD_some] at hn
          have := List.all_eq_true.mp (List.all_eq_true.mp hka s (List.mem_of_getElem? hs)) _ hn
          simp only [hsi, hd, Bool.not_false, Bool.and_true, Bool.not_eq_true', beq_eq_false_iff_ne] at this
          exact this

  · rw [allLa_eq]
    refine List.nodup_append.mpr ⟨nodup_set hm.la_nodup hnot, (List.nodup_append.mp hI.las).2.1, ?_⟩
    intro b hb c hc hbc
    subst hbc
    rcases List.mem_or_eq_of_mem_set hb with h | h
    · exact nodup_append_disj hI.las h hc
    · subst h; have := hKlt _ hc; omega

end Borrowck.Proof
