import Borrowck.Proof.Eval

/-! The abstract order, joins and the loop's stability test. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem Weaker.refl (st : AState) : Weaker env st st := fun x _ => ⟨id, fun _ _ h => h⟩

theorem Weaker.trans {a b c : AState} (h1 : Weaker env a b) (h2 : Weaker env b c) : Weaker env a c :=
  fun x hx => ⟨fun h => (h1 x hx).1 ((h2 x hx).1 h),
    fun lt n h => (h2 x hx).2 lt n ((h1 x hx).2 lt n h)⟩

/-- A weaker state keeps the invariant. -/
theorem FInv.weaker {L st st' m} (hI : FInv env ext L st fr m) (hw : Weaker env st st')
    (hwf : StWF env st') : FInv env ext L st' fr m where
  mem := hI.mem
  wf := hwf
  held := by
    intro x hx hxl hy
    obtain ⟨v, h1, h2⟩ := hI.held x hx hxl ((hw x hx).1 hy)
    exact ⟨v, h1, ValOK_mono (fun lt n h => (hw x hx).2 lt n h) h2⟩

theorem Inv.weaker {stk L st st' m} (hI : Inv env ext stk L st fr m) (hw : Weaker env st st')
    (hwf : StWF env st') : Inv env ext stk L st' fr m :=
  { hI with toFInv := hI.toFInv.weaker hw hwf }

theorem getElem?_enumL_map {α β} (a : List α) (f : Nat × α → β) (x : Nat) :
    ((enumL a).map f)[x]? = if h : x < a.length then some (f (x, a[x])) else none := by
  unfold enumL
  by_cases h : x < a.length
  · simp [h, List.getElem?_zip_eq_some, List.getElem?_range h]
  · simp [h]

theorem getH_enumL_map (a : AState) (f : Nat × Holder → Holder) (x : Nat) (hx : x < a.length) :
    getH ((enumL a).map f) x = f (x, a[x]) := by
  rw [getH, List.getD_eq_getElem?_getD, getElem?_enumL_map]
  simp [hx]

theorem getH_eq {a : AState} {x : Nat} (hx : x < a.length) : getH a x = a[x] := by
  simp [getH, List.getD_eq_getElem?_getD, hx]

theorem Init.join_yes {i j : Init} (h : i.join j = .yes) : i = .yes ∧ j = .yes := by
  cases i <;> cases j <;> simp_all [Init.join]

theorem slots_getD_joinHolder (a b : Holder) (j : Nat) :
    ∀ n, (n ∈ a.slots.getD j [] ∨ n ∈ b.slots.getD j []) →
      n ∈ (joinHolder a b).slots.getD j [] := by
  intro n h
  simp only [joinHolder, List.getD_eq_getElem?_getD]
  by_cases hj : j < max a.slots.length b.slots.length
  · rw [List.getElem?_map, List.getElem?_range hj]
    simp only [Option.map_some, Option.getD_some, LSet.mem_union]
    simpa [List.getD_eq_getElem?_getD] using h
  · exfalso
    rcases h with h | h <;> rw [List.getD_eq_getElem?_getD, List.getElem?_eq_none (by omega)] at h <;>
      simp at h

theorem weaker_joinHolder_left (a b : Holder) :
    ((joinHolder a b).init = .yes → a.init = .yes) ∧
      ∀ lt n, n ∈ a.set lt → n ∈ (joinHolder a b).set lt := by
  refine ⟨fun h => (Init.join_yes h).1, fun lt n h => ?_⟩
  cases lt with
  | static => simp [Holder.set] at h
  | v j => exact slots_getD_joinHolder a b j n (Or.inl h)

theorem weaker_joinHolder_right (a b : Holder) :
    ((joinHolder a b).init = .yes → b.init = .yes) ∧
      ∀ lt n, n ∈ b.set lt → n ∈ (joinHolder a b).set lt := by
  refine ⟨fun h => (Init.join_yes h).2, fun lt n h => ?_⟩
  cases lt with
  | static => simp [Holder.set] at h
  | v j => exact slots_getD_joinHolder a b j n (Or.inr h)

theorem joinStates_ok {live a b c} (h : joinStates env live a b = .ok c) :
    c = (enumL a).map fun (x, ha) => joinHolder ha (b.getD x ha) := by
  unfold joinStates at h
  dsimp only at h
  split at h
  · exact (ex_pure_ok.mp h).symm
  · split at h <;> simp at h

theorem joinStates_len {live a b c} (h : joinStates env live a b = .ok c) : c.length = a.length := by
  rw [joinStates_ok h]; simp [enumL]

theorem joinStates_weaker {live a b c} (h : joinStates env live a b = .ok c) (ha : a.length = env.N)
    (hb : b.length = env.N) : Weaker env a c ∧ Weaker env b c := by
  rw [joinStates_ok h]
  constructor
  · intro x hx
    have hxa : x < a.length := by omega
    rw [getH_enumL_map _ _ _ hxa, getH_eq hxa]
    exact weaker_joinHolder_left _ _
  · intro x hx
    have hxa : x < a.length := by omega
    have hxb : x < b.length := by omega
    rw [getH_enumL_map _ _ _ hxa, getH_eq hxb]
    simp only [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hxb, Option.getD_some]
    exact weaker_joinHolder_right _ _

theorem joinHolder_slen (a b : Holder) : a.slots.length ≤ (joinHolder a b).slots.length := by
  simp [joinHolder]; omega

theorem joinStates_wf {live a b c} (h : joinStates env live a b = .ok c) (ha : StWF env a) :
    StWF env c where
  len := (joinStates_len h).trans ha.len
  slen := by
    intro x hx
    have hxa : x < a.length := by rw [ha.len]; exact hx
    rw [joinStates_ok h, getH_enumL_map _ _ _ hxa]
    exact Nat.le_trans (ha.slen x hx) (by rw [← getH_eq hxa]; exact joinHolder_slen _ _)

theorem joinOpt_ok {live a b c} (h : joinOpt env live a b = .ok c) (hwa : ∀ s, a = some s → StWF env s)
    (hwb : ∀ s, b = some s → StWF env s) :
    (∀ s, a = some s → ∃ t, c = some t ∧ Weaker env s t) ∧
    (∀ s, b = some s → ∃ t, c = some t ∧ Weaker env s t) ∧
    (∀ t, c = some t → StWF env t) := by
  cases a with
  | none =>
    simp only [joinOpt, ex_pure_ok] at h; subst h
    exact ⟨by simp, fun s hs => ⟨s, hs, Weaker.refl s⟩, hwb⟩
  | some sa =>
    cases b with
    | none =>
      simp only [joinOpt, ex_pure_ok] at h; subst h
      exact ⟨fun s hs => ⟨s, hs, Weaker.refl s⟩, by simp, hwa⟩
    | some sb =>
      simp only [joinOpt] at h
      obtain ⟨sc, hsc, rfl⟩ := ex_map_ok.mp h
      have wa := hwa sa rfl
      have wb := hwb sb rfl
      obtain ⟨h1, h2⟩ := joinStates_weaker hsc wa.len wb.len
      refine ⟨fun s hs => ?_, fun s hs => ?_, fun t ht => ?_⟩
      · cases hs; exact ⟨sc, rfl, h1⟩
      · cases hs; exact ⟨sc, rfl, h2⟩
      · cases ht; exact joinStates_wf hsc wa

theorem stateEqv_weaker {a b : AState} (h : stateEqv a b = true) : Weaker env a b := by
  simp only [stateEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at h
  obtain ⟨hl, hall⟩ := h
  intro x hx
  by_cases hxa : x < a.length
  · have hxb : x < b.length := by omega
    have hz : (a[x], b[x]) ∈ a.zip b := by
      rw [List.mem_iff_getElem]; exact ⟨x, by simp; omega, by simp⟩
    have he := hall _ hz
    simp only [holderEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at he
    obtain ⟨⟨hi, hsl⟩, hs⟩ := he
    rw [getH_eq hxa, getH_eq hxb]
    refine ⟨fun h => hi ▸ h, fun lt n hn => ?_⟩
    cases lt with
    | static => simp [Holder.set] at hn
    | v j =>
      simp only [Holder.set, List.getD_eq_getElem?_getD] at hn ⊢
      by_cases hj : j < a[x].slots.length
      · have hj' : j < b[x].slots.length := by omega
        rw [List.getElem?_eq_getElem hj] at hn
        rw [List.getElem?_eq_getElem hj']
        have hz2 : (a[x].slots[j], b[x].slots[j]) ∈ a[x].slots.zip b[x].slots := by
          rw [List.mem_iff_getElem]; exact ⟨j, by simp; omega, by simp⟩
        have := hs _ hz2
        simp only [LSet.eqv_iff] at this
        exact this.1 _ hn
      · rw [List.getElem?_eq_none (by omega)] at hn; simp at hn
  · have hxb : ¬ x < b.length := by omega
    simp only [getH, List.getD_eq_getElem?_getD, List.getElem?_eq_none (Nat.le_of_not_lt hxa),
      List.getElem?_eq_none (Nat.le_of_not_lt hxb)]
    exact ⟨id, fun _ _ h => h⟩

theorem stateEqv_symm {a b : AState} (h : stateEqv a b = true) : stateEqv b a = true := by
  simp only [stateEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at h ⊢
  obtain ⟨hl, hall⟩ := h
  refine ⟨hl.symm, fun p hp => ?_⟩
  obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hp
  have hia : i < a.length := by simp at hi; omega
  have hib : i < b.length := by simp at hi; omega
  have := hall (a[i], b[i]) (by rw [List.mem_iff_getElem]; exact ⟨i, by simp; omega, by simp⟩)
  simp only [List.getElem_zip]
  simp only [holderEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at this ⊢
  obtain ⟨⟨h1, h2⟩, h3⟩ := this
  refine ⟨⟨h1.symm, h2.symm⟩, fun q hq => ?_⟩
  obtain ⟨j, hj, rfl⟩ := List.mem_iff_getElem.mp hq
  have hja : j < a[i].slots.length := by simp at hj; omega
  have hjb : j < b[i].slots.length := by simp at hj; omega
  have := h3 (a[i].slots[j], b[i].slots[j])
    (by rw [List.mem_iff_getElem]; exact ⟨j, by simp; omega, by simp⟩)
  simp only [List.getElem_zip]
  simp only [LSet.eqv_iff] at this ⊢
  exact ⟨this.2, this.1⟩

end Borrowck.Proof
