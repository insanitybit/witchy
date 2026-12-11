import Borrowck.Proof.CheckLemmas

/-! Storing a whole local: the semantics' `storeLocal` against the checker's `assignLocal`. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-- Monotonicity in the sets, needing only the sites that can witness a loan. -/
def SetSubW (env : Env) (S S' : Lt → LSet) : Prop :=
  (∀ lt n si, Loan.site n ∈ S lt → env.site n = some si → si.place.deref = false →
    Loan.site n ∈ S' lt) ∧ ∀ lt i, Loan.sym i ∈ S lt → Loan.sym i ∈ S' lt

theorem LVOK_mono_w {lo tk S S'} (h : SetSubW env S S') {t v} (hv : LVOK env fr ext lo tk S t v) :
    LVOK env fr ext lo tk S' t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, L, hn, hw⟩ := hv
    cases L with
    | site n =>
      obtain ⟨si, pi, hsi, -, hd, -⟩ := id hw
      exact ⟨a, l, r, h1, h2, h3, h4, h5, h6, _, h.1 _ _ _ hn hsi hd, hw⟩
    | sym i => exact ⟨a, l, r, h1, h2, h3, h4, h5, h6, _, h.2 _ _ hn, hw⟩

theorem ValOK_mono_w {lo tk S S'} (h : SetSubW env S S') {t v} (hv : ValOK env fr ext lo tk S t v) :
    ValOK env fr ext lo tk S' t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_mono_w h h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_mono_w h (h5 i h1 h2)⟩

/-! Dropping the loans taken through a reference. -/

theorem killThrough_length (st : AState) (x : Nat) (pf : Option Nat) :
    (killThrough env st x pf).length = st.length := by
  simp [killThrough]

theorem getH_killThrough {st : AState} {x y : Nat} {pf : Option Nat} (hy : y < st.length) :
    getH (killThrough env st x pf) y =
      { getH st y with slots := (getH st y).slots.map fun s => s.filter fun l => !deadThrough env x pf l } := by
  simp [killThrough, getH, List.getD_eq_getElem?_getD, hy]

theorem setSubW_killThrough (h : Holder) (x : Nat) (pf : Option Nat) :
    SetSubW env h.set ({ h with slots := h.slots.map fun s => s.filter fun l => !deadThrough env x pf l } : Holder).set := by
  have hsym : ∀ lt i, Loan.sym i ∈ h.set lt → Loan.sym i ∈
      ({ h with slots := h.slots.map fun s => s.filter fun l => !deadThrough env x pf l } : Holder).set lt := by
    intro lt i hn
    cases lt with
    | static => simp [Holder.set] at hn
    | v j =>
      simp only [Holder.set, List.getD_eq_getElem?_getD, List.getElem?_map] at hn ⊢
      cases hs : h.slots[j]? with
      | none => simp [hs] at hn
      | some s =>
        simp only [hs, Option.getD_some, Option.map_some] at hn ⊢
        simp [hn, deadThrough]
  refine ⟨?_, hsym⟩
  intro lt n si hn hsi hd
  cases lt with
  | static => simp [Holder.set] at hn
  | v j =>
    simp only [Holder.set, List.getD_eq_getElem?_getD, List.getElem?_map] at hn ⊢
    cases hs : h.slots[j]? with
    | none => simp [hs] at hn
    | some s =>
      simp only [hs, Option.getD_some, Option.map_some] at hn ⊢
      simp [hn, deadThrough, hsi, hd]

theorem killThrough_slen {st : AState} {x y : Nat} {pf : Option Nat} (hy : y < st.length) :
    (getH (killThrough env st x pf) y).slots.length = (getH st y).slots.length := by
  rw [getH_killThrough hy]; simp


theorem MemOK.congr {m m'} (hm : MemOK env fr m) (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA)
    (hl : m'.loans = m.loans) (hL : m'.nextL = m.nextL) : MemOK env fr m' :=
  hm.deact ha hA hL (by rw [hl]; exact Deact.refl _)

/-- Storing a whole local. `extra` are the loan sets of values still in flight, which the
store must spare. -/
theorem setHomes_toks (m : Mem) (v : Val) (aid : Nat) :
    ∀ t r, m.toks t = some r → r.alive = true →
      ∃ r', (setHomes m v aid).toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind :=
  (Frozen.setHomes [] m v aid).toks

theorem storeLocal_sound {stk L live st slots st' m v x} {extra : List LSet} (hI : Inv env ext stk L st fr m)
    (hx : x < env.N)
    (hslen : (env.local x).nslots ≤ slots.length)
    (ha : assignLocal env st live x slots = .ok st')
    (hex : (extra.all fun s => s.all (loanOK env { root := x } .shallow)) = true)
    (hv : ValOK env fr ext m.loans m.toks (slotSet slots) (env.local x).ty v)
    (hfl : Flight (allLa fr stk) m v.toks) :
    Safe (storeLocal fr m x v) fun m' =>
      (∀ L', (∀ y ∈ L', y ≠ x → y ∈ L ∧ y ∈ live) → Inv env ext stk L' st' fr m') ∧
      KeepFor env fr (fun n => Covd st (lerase live x) n ∨ ∃ s ∈ extra, Loan.site n ∈ s) m.loans m'.loans ∧
      (∀ t r, m.toks t = some r → r.alive = true →
        ∃ r', m'.toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind) ∧
      (∀ t, InCells (allLa fr stk) m' t → InCells (allLa fr stk) m t ∨ t ∈ v.toks) := by
  obtain ⟨hacc, hall, rfl⟩ := assignLocal_ok ha
  have hm := hI.mem
  have hlen := hI.wf.len
  have hxs : x < st.length := by rw [hlen]; exact hx
  let C : Nat → Prop := fun n => Covd st (lerase live x) n ∨ (∃ s ∈ slots, Loan.site n ∈ s) ∨
    ∃ s ∈ extra, Loan.site n ∈ s
  have hk : KeepFor env fr C m.loans (revoke m none (fr.addr x none) true).loans := by
    refine keep_owner' (p := { root := x }) (ak := .shallow) hm rfl hx (by simp) ?_
    rintro n (hc | ⟨s, hs, hn⟩ | ⟨s, hs, hn⟩)
    · exact accessOK_covd hacc hc
    · have := List.all_eq_true.mp hall s hs
      exact List.all_eq_true.mp this _ hn
    · have := List.all_eq_true.mp hex s hs
      exact List.all_eq_true.mp this _ hn
  have hkC : KeepFor env fr (Covd st (lerase live x)) m.loans (revoke m none (fr.addr x none) true).loans :=
    hk.weaken fun n h => Or.inl h
  have hkE : KeepFor env fr (fun n => Covd st (lerase live x) n ∨ ∃ s ∈ extra, Loan.site n ∈ s) m.loans
      (revoke m none (fr.addr x none) true).loans :=
    hk.weaken fun n h => by rcases h with h | h; exact Or.inl h; exact Or.inr (Or.inr h)
  have hm1 : MemOK env fr (revoke m none (fr.addr x none) true) :=
    hm.deact rfl rfl rfl (deact_revoke _ _ _ _)
  obtain ⟨v0, hal⟩ := local_alloc hm hx
  simp only [storeLocal]
  cases hs : setCell (revoke m none (fr.addr x none) true) (fr.addr x none) v with
  | none => exact Safe.stuck
  | some m2 =>
    have hz : Frozen (keepLa stk) m (setHomes m2 v (fr.addr x none).aid) :=
      ((Frozen.of_deact (m := m) (m' := revoke m none (fr.addr x none) true) hI.las rfl rfl (deact_revoke _ _ _ _)
        (fun l r h _ hn => keep_other (p := { root := x }) hm hx h hn) rfl).trans
        (Frozen.setCell hI.las (local_mem hm hx none) hs)).trans (Frozen.setHomes _ _ _ _)
    have hKx : (fr.addr x none).aid ∈ allLa fr stk := List.mem_append_left _ (local_mem hm hx none)
    have htok : TokInv (allLa fr stk) (setHomes m2 v (fr.addr x none).aid) :=
      (hI.tok.congr (m' := revoke m none (fr.addr x none) true) rfl rfl rfl rfl).store hKx rfl hs hfl
        (fun t ht => by obtain ⟨r, hr, -⟩ := ValOK_toks_alive hv t ht; exact ⟨r, hr⟩)
    have hback : ∀ t, InCells (allLa fr stk) (setHomes m2 v (fr.addr x none).aid) t →
        InCells (allLa fr stk) m t ∨ t ∈ v.toks := fun t ht => InCells_setCell hs ht
    obtain ⟨al, old, nv, hal', hold, rfl, hnv⟩ := setCell_some hs
    rw [revoke_allocs, hal] at hal'
    cases hal'
    have hnv' : nv = v := by
      rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
      · exact h
      · simp [Frame.addr] at h
    subst hnv'
    have hfld : (fr.addr x none).idx = 0 := rfl
    simp only [hfld, List.set_cons_zero, List.set_nil]
    have hm2 := hm1.store_whole (v := nv) hx (no_active_after_overwrite hm hx)
    refine ⟨fun L' hL' => hI.lift ⟨hm2.congr rfl rfl rfl rfl, ?_, ?_⟩ hz htok, hkE, hz.toks, hback⟩
    · -- the abstract state stays well formed
      refine ⟨by rw [killThrough_length]; simp [hlen], fun y hy => ?_⟩
      have hys : y < (setH st x { init := .yes, slots }).length := by simp; omega
      rw [killThrough_slen hys]
      by_cases hxy : y = x
      · subst hxy; rw [getH_setH_same hxs]; exact hslen
      · rw [getH_setH_other hxy]; exact hI.wf.slen y hy
    · intro y hy hyl hyi
      have hys : y < (setH st x { init := .yes, slots }).length := by simp; omega
      rw [getH_killThrough hys] at hyi ⊢
      by_cases hxy : y = x
      · subst hxy
        rw [getH_setH_same hxs]
        refine ⟨nv, ?_, ?_⟩
        · show cellAt _ (fr.addr y none) = some nv
          simp [cellAt, setHomes_allocs, Frame.addr]
        · have hv1 := ValOK_keep hk (fun lt n hn => by
            refine Or.inr (Or.inl ?_)
            cases lt with
            | static => simp [slotSet] at hn
            | v j =>
              simp only [slotSet, List.getD_eq_getElem?_getD] at hn
              cases hj : slots[j]? with
              | none => simp [hj] at hn
              | some s => simp only [hj, Option.getD_some] at hn; exact ⟨s, List.mem_of_getElem? hj, hn⟩) hv
          have := setSubW_killThrough (env := env) { init := .yes, slots } y none
          exact ValOK_tokmap (fun t _ r h ha => setHomes_toks _ _ _ t r h ha)
            (ValOK_mono_w (by simpa using this) hv1)
      · rw [getH_setH_other hxy] at hyi ⊢
        have hyl' : y ∈ live := (hL' y hyl hxy).2
        obtain ⟨w, hw, hwok⟩ := hI.held y hy (hL' y hyl hxy).1 hyi
        have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
          have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
          have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
          rw [addr_aid hy', addr_aid hx']
          intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
        refine ⟨w, ?_, ?_⟩
        · have := cellAt_other (m := revoke m none (fr.addr x none) true)
            (al := { live := true, cells := [nv] }) hne
          rw [cellAt_revoke] at this
          rw [← hw, ← this]; rfl
        · have hw1 := ValOK_keep hkC (sitesIn_holder (by simp [hyl', hxy])) hwok
          exact ValOK_tokmap (fun t _ r h ha => setHomes_toks _ _ _ t r h ha)
            (ValOK_mono_w (setSubW_killThrough _ x none) hw1)

end Borrowck.Proof
