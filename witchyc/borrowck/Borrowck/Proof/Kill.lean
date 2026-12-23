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
    obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, haddr⟩ := h
    exact ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, by rw [killFrame_addr (hS n si rfl hsi hd)]; exact haddr⟩
  | sym i =>
    obtain ⟨he, hn'⟩ := h
    refine ⟨he, fun hin => ?_⟩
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

/-- A member of a loan set witnesses and pins the same in two frames. -/
def SameW (env : Env) (fr fr' : Frame) (ext : Ext) (L : Loan) : Prop :=
  (∀ k a pt, Wit env fr ext L k a pt ↔ Wit env fr' ext L k a pt) ∧
  ∀ rp rd pos, PinW env fr ext L rp rd pos ↔ PinW env fr' ext L rp rd pos

theorem SameW.refl (L : Loan) : SameW env fr fr ext L :=
  ⟨fun _ _ _ => Iff.rfl, fun _ _ _ => Iff.rfl⟩

theorem WInc.reframe2 {e2 : Env} {f1 f1' f2 f2' : Frame} {x1 x2 : Ext} {S S' : LSet}
    (h : WInc env f1 x1 S e2 f2 x2 S') (h1 : ∀ L ∈ S, SameW env f1 f1' x1 L)
    (h2 : ∀ L ∈ S', SameW e2 f2 f2' x2 L) : WInc env f1' x1 S e2 f2' x2 S' :=
  ⟨fun L hL k a pt hw =>
    let ⟨L', hL', hw'⟩ := h.1 L hL k a pt (((h1 L hL).1 k a pt).mpr hw)
    ⟨L', hL', ((h2 L' hL').1 k a pt).mp hw'⟩,
   fun L hL rp rd pos hp =>
    let ⟨L', hL', hp'⟩ := h.2 L hL rp rd pos (((h1 L hL).2 rp rd pos).mpr hp)
    ⟨L', hL', ((h2 L' hL').2 rp rd pos).mp hp'⟩⟩

/-- A member not rooted at `x` means the same after `x` moves to `A`, when the caller's
witnesses and pins are off this frame's storage and off `A`. -/
theorem kill_same {x A : Nat} {L : Loan}
    (hW : ∀ i k a pt, ext.wit i k a pt → a.aid ∉ fr.la ∧ a.aid ≠ A)
    (hP : ∀ i rp rd pos, ext.pin i rp rd pos → pos.aid ∉ fr.la ∧ pos.aid ≠ A)
    (hNR : ∀ n si, L = .site n → env.site n = some si → si.place.root ≠ x) :
    SameW env fr (killFrame fr x A) ext L := by
  cases L with
  | site n =>
    refine ⟨fun k a pt => ⟨fun h => ?_, fun h => ?_⟩, fun rp rd pos => ⟨fun h => ?_, fun h => ?_⟩⟩
    · obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, haddr⟩ := h
      exact ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, by rw [killFrame_addr (hNR n si rfl hsi)]; exact haddr⟩
    · obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, haddr⟩ := h
      exact ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, by rw [← killFrame_addr (hNR n si rfl hsi)]; exact haddr⟩
    · obtain ⟨si, hsi, hd, hroot, hpos, hk, ht⟩ := h
      exact ⟨si, hsi, hd, hroot, by rw [killFrame_addr (hNR n si rfl hsi)]; exact hpos, hk, ht⟩
    · obtain ⟨si, hsi, hd, hroot, hpos, hk, ht⟩ := h
      exact ⟨si, hsi, hd, hroot, by rw [← killFrame_addr (hNR n si rfl hsi)]; exact hpos, hk, ht⟩
  | sym i =>
    refine ⟨fun k a pt => ⟨fun h => ?_, fun h => ?_⟩, fun rp rd pos => ⟨fun h => ?_, fun h => ?_⟩⟩
    · obtain ⟨he, -⟩ := h
      refine ⟨he, fun hin => ?_⟩
      rcases List.mem_or_eq_of_mem_set hin with h | h
      · exact (hW i k a pt he).1 h
      · exact (hW i k a pt he).2 h
    · exact ⟨h.1, (hW i k a pt h.1).1⟩
    · obtain ⟨he, -⟩ := h
      refine ⟨he, fun hin => ?_⟩
      rcases List.mem_or_eq_of_mem_set hin with h | h
      · exact (hP i rp rd pos he).1 h
      · exact (hP i rp rd pos he).2 h
    · exact ⟨h.1, (hP i rp rd pos h.1).1⟩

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
        obtain ⟨pi, pt, v, h1, h2, h3, h5, h6⟩ := hm.targets l r h hact hroot z hz hza
        refine ⟨pi, pt, v, h1, h2, h3, ?_, h6⟩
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
    refine ⟨⟨?_, ht.fresh, ?_, ?_, ht.uniq⟩, ht.ivl, ht.heap.of (TokMap.refl _) fun b hb hl => ?_,
      ht.counts.of (fun t r hl => ⟨r, hl, TokEqv.refl r⟩) fun t r hl _ => by
        obtain ⟨ha, hn⟩ := ht.aid t r hl.1 hl.2
        rw [hal]; simp [show r.aid ≠ m.nextA by omega, show r.aid ≠ fr.la[x] from fun he => hn (he ▸ hxK)]⟩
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
      · have hK0 : Holds (allLa fr stk) m aid := by
          rcases hK with hK | hl
          · exact Or.inl ((hK' aid hK).resolve_left h1)
          · right
            by_cases h2 : aid = fr.la[x]
            · simp only [isLive, hal, h1, h2, ite_true, ite_false] at hl
              cases hm0 : m.allocs fr.la[x] <;> simp_all
            · simpa [isLive, hal, h1, h2] using hl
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
    · intro d rd q rq t h1 h2 h3 hw hv hl' hl hct hfd _
      have hq1 : rq.addr.aid ≠ m.nextA := by have := hm.aid_lt q rq h3; omega
      have hq2 : rq.addr.aid ≠ fr.la[x] := fun h2 => by
        simp only [isLive, hal, hq1, h2, hxn, ite_false, ite_true] at hl'
        cases hmx : m.allocs fr.la[x] <;> simp [hmx] at hl'
      have hd1 : rd.addr.aid ≠ m.nextA := by have := hm.aid_lt d rd h1; omega
      have hd2 : rd.addr.aid ≠ fr.la[x] := fun h =>
        hm.haid d rd q rq h1 h2 h3 hw (by rw [h]; exact List.getElem_mem hx')
      exact ⟨hcell _ hq1 hq2, Or.inl (hcell _ hd1 hd2)⟩
  have hWB : InvW (⟨env, ext, after, killThrough env (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }) x none,
        killFrame fr x m.nextA⟩ :: stk) (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 ∧
      InvB (⟨env, ext, after, killThrough env (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }) x none,
        killFrame fr x m.nextA⟩ :: stk) (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 := by
    have hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI.outer F hF).mem.la_len
    have hW1 := InvW.killThrough hI.w hx none hm.la_len hI.las hI.sground hmF
    have hgs : ∀ y, y ≠ x → getH (killThrough env (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }) x none) y =
        getH (killThrough env st x none) y := by
      intro y hy; rw [getH_killThrough', getH_killThrough', getH_setH_other hy]
    have hxi : ∀ y, (getH (killThrough env (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }) x none) y).init = .yes → y ≠ x := by
      intro y hyi h; subst h
      rw [getH_killThrough', getH_setH_same (by rw [hI.wf.len]; exact hx)] at hyi; cases hyi
    have hsame : ∀ y ∈ after, ∀ lt, ∀ L ∈ (getH (killThrough env st x none) y).set lt,
        SameW env fr (killFrame fr x m.nextA) ext L := by
      intro y hyl lt L hL
      rw [getH_killThrough', set_killH] at hL
      obtain ⟨hL, hg⟩ := List.mem_filter.mp hL
      refine kill_same (fun i k a pt he => ?_) (fun i rp rd pos he => ?_) fun n si hn hsi => ?_
      · have hk := hI.ground.aid_mem hmF he
        exact ⟨fun hin => nodup_append_disj hI.las hin hk, by have := hKlt _ hk; omega⟩
      · have hk := hI.ground.pin_mem hmF he
        exact ⟨fun hin => nodup_append_disj hI.las hin hk, by have := hKlt _ hk; omega⟩
      · subst hn
        cases hd : si.place.deref
        · have hka := List.all_eq_true.mp hk y hyl
          cases lt with
          | static => simp [Holder.set] at hL
          | v j =>
            simp only [Holder.set, List.getD_eq_getElem?_getD] at hL
            cases hs : (getH st y).slots[j]? with
            | none => simp [hs] at hL
            | some s =>
              simp only [hs, Option.getD_some] at hL
              have := List.all_eq_true.mp (List.all_eq_true.mp hka s (List.mem_of_getElem? hs)) _ hL
              simp only [hsi, hd, Bool.not_false, Bool.and_true, Bool.not_eq_true', beq_eq_false_iff_ne] at this
              exact this
        · intro hr
          simp [deadThrough, hsi, hd, hr] at hg
    have hlx : ∀ y ∈ after, y ≠ x → y ∈ lerase after x := by
      intro y hyl hyx; simp [hyl, hyx]
    have hB1 := InvB.killThrough hI.b hx none hm.la_len hI.las hI.sground hmF
    refine ⟨?_, ?_⟩
    · intro H hH y hy hyl hyi v hv
      rcases List.mem_cons.mp hH with rfl | hH
      · dsimp only at hy hyl hyi hv ⊢
        have hyx := hxi y hyi
        rw [hgs y hyx] at hyi ⊢
        have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
        rw [killFrame_addr hyx, hcell _ (by rw [addr_aid hy']; have := hm.la_lt y hy'; omega)
          (by rw [addr_aid hy']; exact hne y hy' hyx)] at hv
        have hv0 := hW1 _ List.mem_cons_self y hy (hlx y hyl hyx) hyi v hv
        intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
        rcases List.mem_cons.mp hZ with rfl | hZ
        · dsimp only at hz hza hzl hzi h2 ⊢
          have hzx := hxi z hzi
          rw [hgs z hzx] at hzi ⊢
          rw [killFrame_addr hzx] at hza
          rw [hlen] at hz
          obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra _ List.mem_cons_self z hz hza (hlx z hzl hzx) hzi i lh lz h1 h2
          exact ⟨hf.reframe2 (hsame y hyl _) (hsame z hzl _),
            fun j hj hinv => (hb j hj hinv).reframe2 (hsame z hzl _) (hsame y hyl _)⟩
        · obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra Z (List.mem_cons_of_mem _ hZ) z hz hza hzl hzi i lh lz h1 h2
          exact ⟨hf.reframe2 (hsame y hyl _) fun L _ => SameW.refl L,
            fun j hj hinv => (hb j hj hinv).reframe2 (fun L _ => SameW.refl L) (hsame y hyl _)⟩
      · have hy' : y < H.fr.la.length := by rw [hmF H hH]; exact hy
        have hk := keepLa_frame hH y hy'
        rw [hcell _ (by rw [addr_aid hy']; have := hKlt _ hk; omega)
          (by rw [addr_aid hy']; intro he; rw [he] at hk; exact nodup_append_disj hI.las (List.getElem_mem hx') hk)] at hv
        have hv0 := hW1 H (List.mem_cons_of_mem _ hH) y hy hyl hyi v hv
        intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
        rcases List.mem_cons.mp hZ with rfl | hZ
        · dsimp only at hz hza hzl hzi h2 ⊢
          have hzx := hxi z hzi
          rw [hgs z hzx] at hzi ⊢
          rw [killFrame_addr hzx] at hza
          rw [hlen] at hz
          obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra _ List.mem_cons_self z hz hza (hlx z hzl hzx) hzi i lh lz h1 h2
          exact ⟨hf.reframe2 (fun L _ => SameW.refl L) (hsame z hzl _),
            fun j hj hinv => (hb j hj hinv).reframe2 (hsame z hzl _) fun L _ => SameW.refl L⟩
        · exact hv0 pt a l r hmut hr ha hra Z (List.mem_cons_of_mem _ hZ) z hz hza hzl hzi i lh lz h1 h2

    · intro H hH y hy hyl hyi v hv b as a l r hmut hr ha hra G hG z hz hzl hzi wz hwz pt' a' q rq hmq hrq haq hraq hq hql
      rw [chainOf_congr (m := m) (by rfl)] at hq
      have hcur : ∀ y, y < env.N → y ∈ after → (getH (killThrough env (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }) x none) y).init = .yes →
          ∀ v, cellAt (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 ((killFrame fr x m.nextA).addr y none) = some v →
          y ≠ x ∧ (getH (killThrough env st x none) y).init = .yes ∧ y ∈ lerase after x ∧
            cellAt m (fr.addr y none) = some v := by
        intro y hy hyl hyi v hv
        have hyx := hxi y hyi
        rw [hgs y hyx] at hyi
        have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
        rw [killFrame_addr hyx, hcell _ (by rw [addr_aid hy']; have := hm.la_lt y hy'; omega)
          (by rw [addr_aid hy']; exact hne y hy' hyx)] at hv
        exact ⟨hyx, hyi, hlx y hyl hyx, hv⟩
      have hout : ∀ H ∈ stk, ∀ y, y < H.env.N → ∀ v,
          cellAt (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 (H.fr.addr y none) = some v →
          cellAt m (H.fr.addr y none) = some v := by
        intro H hH y hy v hv
        have hy' : y < H.fr.la.length := by rw [hmF H hH]; exact hy
        have hk := keepLa_frame hH y hy'
        rwa [hcell _ (by rw [addr_aid hy']; have := hKlt _ hk; omega)
          (by rw [addr_aid hy']; intro he; rw [he] at hk; exact nodup_append_disj hI.las (List.getElem_mem hx') hk)] at hv
      rcases List.mem_cons.mp hH with rfl | hH
      · dsimp only at hy hyl hyi hv hmut ⊢
        obtain ⟨hyx, hyi0, hyl0, hv0⟩ := hcur y hy hyl hyi v hv
        rw [hgs y hyx]
        have hb0 := hB1 _ List.mem_cons_self y hy hyl0 hyi0 v hv0
        rcases List.mem_cons.mp hG with rfl | hG
        · dsimp only at hz hzl hzi hwz hmq ⊢
          obtain ⟨hzx, hzi0, hzl0, hwz0⟩ := hcur z hz hzl hzi wz hwz
          rw [hgs z hzx]
          obtain ⟨as', h1, h2⟩ := hb0 b as a l r hmut hr ha hra _ List.mem_cons_self z hz hzl0 hzi0 wz hwz0 pt' a' q rq
            hmq hrq haq hraq hq hql
          exact ⟨as', h1, fun μ => (h2 μ).reframe2 (hsame y hyl _) (hsame z hzl _)⟩
        · obtain ⟨as', h1, h2⟩ := hb0 b as a l r hmut hr ha hra G (List.mem_cons_of_mem _ hG) z hz hzl hzi wz
            (hout G hG z hz wz hwz) pt' a' q rq hmq hrq haq hraq hq hql
          exact ⟨as', h1, fun μ => (h2 μ).reframe2 (hsame y hyl _) fun L _ => SameW.refl L⟩
      · have hb0 := hB1 H (List.mem_cons_of_mem _ hH) y hy hyl hyi v (hout H hH y hy v hv)
        rcases List.mem_cons.mp hG with rfl | hG
        · dsimp only at hz hzl hzi hwz hmq ⊢
          obtain ⟨hzx, hzi0, hzl0, hwz0⟩ := hcur z hz hzl hzi wz hwz
          rw [hgs z hzx]
          obtain ⟨as', h1, h2⟩ := hb0 b as a l r hmut hr ha hra _ List.mem_cons_self z hz hzl0 hzi0 wz hwz0 pt' a' q rq
            hmq hrq haq hraq hq hql
          exact ⟨as', h1, fun μ => (h2 μ).reframe2 (fun L _ => SameW.refl L) (hsame z hzl _)⟩
        · exact hb0 b as a l r hmut hr ha hra G (List.mem_cons_of_mem _ hG) z hz hzl hzi wz (hout G hG z hz wz hwz) pt' a'
            q rq hmq hrq haq hraq hq hql
  refine Inv.mk ⟨hM, ?_, ?_, ?_⟩ (outer_frozen hI.outer hI.sground hz (OuterFree.none _ _) hM.global) ?_ hI.ground
    hI.sground hI.adts htok (hI.refs.congr (fun pos l h => (hRA pos l h).1) (fun l r h => ⟨r, h, rfl⟩) fun _ h => h.congr (by rfl)) hhi hWB.1 hWB.2 hI.outl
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
        ValOK_tokmap (m := m) (m' := (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1) rfl (fun pos p _ h => (hRA pos p h).1) (fun x _ r h ha => ⟨r, h, ha, rfl⟩) hwok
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
  · intro y hy hyl hyi w hw
    have hys : y < (setH st x { init := .no, slots := List.replicate (env.local x).nslots [] }).length := by
      simp [hI.wf.len]; exact hy
    rw [getH_killThrough hys] at hyi ⊢
    have hyx : y ≠ x := by
      intro h; subst h
      rw [getH_setH_same (by rw [hI.wf.len]; exact hy)] at hyi; cases hyi
    rw [getH_setH_other hyx] at hyi ⊢
    have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
    rw [killFrame_addr hyx, hcell] at hw
    rotate_left
    · rw [addr_aid hy']; have := hm.la_lt y hy'; omega
    · rw [addr_aid hy']; exact hne y hy' hyx
    intro b as a l0 r hleaf hr hact hra
    have hceq : ∀ l r, m.loans l = some r → ∀ w', cellAt m r.addr = some w' →
        cellAt (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 r.addr = some w' := by
      intro l r hr a2 hw2
      have hlt : r.addr.aid < m.nextA := hm.aid_lt l r hr
      have hne' : r.addr.aid ≠ m.nextA := by omega
      rw [← hw2]
      simp only [cellAt, hal, hne', ite_false]
      by_cases hax : r.addr.aid = fr.la[x]
      · simp only [hax, ite_true]
        cases m.allocs fr.la[x] <;> rfl
      · simp only [hax, ite_false]
    refine DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
      (fun l r r0 _ h1 h2 _ h3 => by
        change m.loans l = some r at h1; rw [h3] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
      (fun l r _ _ h1 h2 _ _ w hw _ => hceq l r h1 w hw)
      (fun w hw _ => by rw [← hra] at hw ⊢; exact hceq l0 r hr w hw)
      (fun b1 _ as1 a1 w2 he _ _ hok => he ▸ ?_) rfl
      (hI.tgt y hy (by simp [hyl, hyx]) hyi w hw b as a l0 r hleaf hr hact hra)
    · have hw1 : TgtVal env fr ext (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1 (getH st y).set b1 as1 w2 :=
        TgtVal_tokmap (m := m) (m' := (newAlloc (freeAlloc m fr.la[x]) [.uninit]).1) rfl (fun pos p _ h => (hRA pos p h).1) hok
      refine TgtVal.of_val rfl (fun t u _ hu => ValOK_mono_w (setSubW_killThrough _ _ _) (fun l _ => ?_) (ValOK_frame ?_
        (fun l r h => by have := hm.aid_lt l r h; omega)
        (fun pos p h => ⟨by rw [addr_aid hx']; exact (hRA pos p h).2.1, (hRA pos p h).2.2⟩) hu)) hw1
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
