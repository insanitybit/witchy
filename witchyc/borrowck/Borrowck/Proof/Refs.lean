import Borrowck.Proof.Cells

/-! The cells that hold references, across writes. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

/-- Where a value written at a cell with field `tf` holds loan `p`: at field `pf` of that cell. -/
def LoanIn (v : Val) (tf pf : Option Nat) (p : Nat) : Prop :=
  (pf = tf ∧ ∃ a, v = .lf (.ref a p)) ∨
    (tf = none ∧ ∃ tg fs i a, v = .con tg fs ∧ pf = some i ∧ fs[i]? = some (.ref a p))

theorem LoanIn.mem {v : Val} {tf pf p} (h : LoanIn v tf pf p) : p ∈ v.loans := by
  rcases h with ⟨-, a, rfl⟩ | ⟨-, tg, fs, i, a, rfl, -, hi⟩
  · simp [Val.loans]
  · rw [loans_con]; exact List.mem_filterMap.mpr ⟨_, List.mem_of_getElem? hi, rfl⟩

/-- The cells after a write: an old reference the write left alone, or one of the written
value's. -/
theorem RefAt_setCell {m m' : Mem} {t : Addr} {v : Val} (hs : setCell m t v = some m') {pos p}
    (h : RefAt m' pos p) :
    (RefAt m pos p ∧ ¬ (pos.aid = t.aid ∧ pos.idx = t.idx ∧ ovlF pos.fld t.fld = true)) ∨
      (pos.aid = t.aid ∧ pos.idx = t.idx ∧ LoanIn v t.fld pos.fld p) := by
  obtain ⟨hl, a0, hc⟩ := h
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some hs
  have hlt : t.idx < al.cells.length := (List.getElem?_eq_some_iff.mp hold).1
  by_cases hsame : pos.aid = t.aid ∧ pos.idx = t.idx
  · obtain ⟨ea, ei⟩ := hsame
    simp only [cellAt, ea, ei, upd_same, Option.bind_eq_bind, Option.bind_some,
      List.getElem?_set_self hlt] at hc
    rcases hnv with ⟨hf, rfl⟩ | ⟨f, tg, fs, x, hf, rfl, rfl, hfl, rfl⟩
    · right
      refine ⟨ea, ei, ?_⟩
      cases hpf : pos.fld with
      | none => simp [hpf] at hc; exact Or.inl ⟨hf.symm, a0, hc⟩
      | some i =>
        simp only [hpf] at hc
        cases nv with
        | con tg fs =>
          cases hfi : fs[i]? with
          | none => simp [hfi] at hc
          | some x =>
            simp [hfi] at hc; subst hc
            exact Or.inr ⟨hf, tg, fs, i, a0, rfl, rfl, hfi⟩
        | _ => simp at hc
    · cases hpf : pos.fld with
      | none => simp [hpf] at hc
      | some i =>
        simp only [hpf] at hc
        by_cases hif : i = f
        · subst hif
          rw [List.getElem?_set_self hfl] at hc
          simp at hc; subst hc
          exact Or.inr ⟨ea, ei, Or.inl ⟨by rw [hf], a0, rfl⟩⟩
        · rw [List.getElem?_set_ne (Ne.symm hif)] at hc
          left
          refine ⟨⟨by simpa [isLive, ea, hal] using hl, a0, ?_⟩, ?_⟩
          · simp [cellAt, ea, ei, hal, hold, hpf, hc]
          · simp [ovlF, hpf, hf, hif]
  · left
    have hun : cellAt { m with allocs := upd m.allocs t.aid (some { al with cells := al.cells.set t.idx nv }) } pos
        = cellAt m pos ∧ isLive { m with allocs := upd m.allocs t.aid (some { al with cells := al.cells.set t.idx nv }) } pos.aid
        = isLive m pos.aid := by
      by_cases ea : pos.aid = t.aid
      · have ei : pos.idx ≠ t.idx := fun h => hsame ⟨ea, h⟩
        simp [cellAt, isLive, ea, hal, List.getElem?_set_ne (Ne.symm ei)]
      · simp [cellAt, isLive, upd_other _ _ ea]
    exact ⟨⟨by rw [← hun.2]; exact hl, a0, by rw [← hun.1]; exact hc⟩, fun h => hsame ⟨h.1, h.2.1⟩⟩

theorem LoanIn.unique {m : Mem} {v : Val} {tf pf1 pf2 : Option Nat} {p : Nat}
    (hn : (v.loans.filter (isMutB m)).Nodup) (hp : MutL m p)
    (h1 : LoanIn v tf pf1 p) (h2 : LoanIn v tf pf2 p) : pf1 = pf2 := by
  rcases h1 with ⟨e1, a1, rfl⟩ | ⟨e1, tg, fs, i, a1, rfl, hp1, hi1⟩
  · rcases h2 with ⟨e2, a2, h⟩ | ⟨-, tg, fs, i, a2, h, -, -⟩
    · rw [e1, e2]
    · cases h
  · rcases h2 with ⟨-, a2, h⟩ | ⟨-, tg', fs', i', a2, h, hp2, hi2⟩
    · cases h
    · simp only [Val.con.injEq] at h; obtain ⟨rfl, rfl⟩ := h
      rw [hp1, hp2]
      rw [loans_con] at hn
      obtain ⟨hi1l, hi1e⟩ := List.getElem?_eq_some_iff.mp hi1
      obtain ⟨hi2l, hi2e⟩ := List.getElem?_eq_some_iff.mp hi2
      have := filterMap_filter_unique hn hi1l hi2l (by rw [hi1e]; rfl) (by rw [hi2e]; rfl)
        (isMutB_iff.mpr hp)
      rw [this]

/-- Storing a value whose loans exist, whose `&mut` loans no cell holds, and that holds each
`&mut` loan once. -/
theorem RefInv.setCell {m m' : Mem} {t : Addr} {v : Val} (h : RefInv m) (hs : setCell m t v = some m')
    (hex : ∀ p ∈ v.loans, ∃ r, m.loans p = some r)
    (hfree : ∀ p ∈ v.loans, MutL m p → ∀ pos, ¬ RefAt m pos p)
    (hnd : (v.loans.filter (isMutB m)).Nodup) : RefInv m' := by
  have hlo : m'.loans = m.loans := by
    obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  constructor
  · intro pos l hr
    rcases RefAt_setCell hs hr with ⟨hr0, -⟩ | ⟨-, -, hin⟩
    · rw [hlo]; exact h.ex pos l hr0
    · rw [hlo]; exact hex l hin.mem
  · intro pos pos' l h1 h2 hmut
    have hmut' : MutL m l := by unfold MutL at hmut ⊢; rw [← hlo]; exact hmut
    rcases RefAt_setCell hs h1 with ⟨a1, -⟩ | ⟨ea1, ei1, i1⟩ <;>
      rcases RefAt_setCell hs h2 with ⟨a2, -⟩ | ⟨ea2, ei2, i2⟩
    · exact h.uniq pos pos' l a1 a2 hmut'
    · exact absurd a1 (hfree l i2.mem hmut' pos)
    · exact absurd a2 (hfree l i1.mem hmut' pos')
    · have := LoanIn.unique hnd hmut' i1 i2
      rcases pos with ⟨pa, pi, pf⟩
      rcases pos' with ⟨qa, qi, qf⟩
      simp only at ea1 ei1 ea2 ei2 this
      simp only [Addr.mk.injEq]
      exact ⟨ea1.trans ea2.symm, ei1.trans ei2.symm, this⟩

/-- A step that adds no holder and keeps every loan with its kind. -/
theorem RefInv.congr {m m' : Mem} (h : RefInv m) (hc : ∀ pos l, RefAt m' pos l → RefAt m pos l)
    (hl : ∀ l r, m.loans l = some r → ∃ r', m'.loans l = some r' ∧ r'.kind = r.kind) : RefInv m' where
  ex := fun pos l hr => by
    obtain ⟨r, hr0⟩ := h.ex pos l (hc pos l hr)
    obtain ⟨r', h', -⟩ := hl l r hr0
    exact ⟨r', h'⟩
  uniq := by
    intro pos pos' l h1 h2 hm
    obtain ⟨r', hr', hk⟩ := hm
    obtain ⟨r, hr0⟩ := h.ex pos l (hc pos l h1)
    obtain ⟨r'', h'', hk'⟩ := hl l r hr0
    rw [hr'] at h''; cases h''
    exact h.uniq pos pos' l (hc _ _ h1) (hc _ _ h2) ⟨r, hr0, hk'.symm.trans hk⟩

theorem RefAt_freeAlloc {m : Mem} {aid pos p} (h : RefAt (freeAlloc m aid) pos p) : RefAt m pos p := by
  obtain ⟨hl, a, hc⟩ := h
  by_cases he : pos.aid = aid
  · exfalso
    simp only [isLive, freeAlloc, he, ite_true] at hl
    cases hm : m.allocs aid <;> simp [hm] at hl
  · refine ⟨?_, a, ?_⟩
    · simpa [isLive, freeAlloc, he] using hl
    · simpa [cellAt, freeAlloc, he] using hc

theorem RefAt_newAlloc_uninit {m : Mem} {pos p} (h : RefAt (newAlloc m [.uninit]).1 pos p) :
    RefAt m pos p := by
  obtain ⟨hl, a, hc⟩ := h
  by_cases he : pos.aid = m.nextA
  · exfalso
    simp only [cellAt, newAlloc, he, upd_same, Option.bind_eq_bind, Option.bind_some] at hc
    cases hi : pos.idx with
    | zero =>
      rw [hi] at hc
      cases hf : pos.fld <;> simp [hf] at hc
    | succ i => rw [hi] at hc; simp at hc
  · refine ⟨?_, a, ?_⟩
    · simpa [isLive, newAlloc, upd_other _ _ he] using hl
    · simpa [cellAt, newAlloc, upd_other _ _ he] using hc

end Borrowck.Proof
