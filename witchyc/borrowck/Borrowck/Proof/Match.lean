import Borrowck.Proof.Kill

/-! `match x arms`: moving the matched value and binding its fields. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-- Binding the fields of a matched value, from field `k` on. The fields not yet bound are in
flight: their loans are spared by each store. -/
theorem bindAll_sound (henv : EnvOK env) {fields : List Leaf} {args : List Lt} {src : List LSet}
    {live : List Nat} :
    ∀ (bs : List Nat) (k : Nat) {st st' m} (fs : List LV),
      Inv env ext stk (live.filter fun y => !bs.contains y) st fr m → (∀ b ∈ bs, b < env.N) →
      bindFields env fields args src live st (bs.zip (List.range' k bs.length)) = .ok st' →
      bs.length ≤ fs.length →
      (∀ i (h : i < fs.length), ∃ f, fields[k + i]? = some f ∧
        LVOK env fr ext m.loans m.toks (slotSet src) (f.subst args) fs[i]) →
      Flight (allLa fr stk) m (fs.filterMap tokOf) →
      Safe (bindAll fr m (bs.zip fs)) fun m' => Inv env ext stk live st' fr m'
  | [], k, st, st', m, fs, hI, hbs, hb, hlen, hfs, hfl => by
    simp only [List.zip_nil_left, List.length_nil, List.range'_zero] at hb ⊢
    simp only [bindFields, ex_pure_ok] at hb; subst hb
    simp only [bindAll]
    exact hI.anti (fun y hy => by simp [hy])
  | b :: bs, k, st, st', m, fs, hI, hbs, hb, hlen, hfs, hfl => by
    cases fs with
    | nil => simp at hlen
    | cons v fs =>
    simp only [List.length_cons, List.range'_succ, List.zip_cons_cons] at hb ⊢
    obtain ⟨f, hf, hlv⟩ := hfs 0 (by simp)
    simp only [Nat.add_zero, List.getElem_cons_zero] at hf hlv
    simp only [bindFields, hf] at hb
    simp only [bind, Except.bind] at hb
    split at hb
    · simp at hb
    rename_i slots hsl
    split at hb
    · simp [throw, throwThe, MonadExceptOf.throw] at hb
    rename_i hsrc
    split at hb
    · simp at hb
    rename_i st1 ha
    simp only [Bool.not_eq_true', Bool.not_eq_false'] at hsrc
    have hb0 : b < env.N := hbs b (by simp)
    have hval : ValOK env fr ext m.loans m.toks (slotSet slots) (env.local b).ty (.lf v) :=
      buildSlots_part hsl (List.mem_singleton_self _) (tyOK_lts (henv b hb0))
        (by exact ⟨v, rfl, hlv⟩)
    simp only [bindAll]
    refine Safe.bind (storeLocal_sound (extra := src) hI hb0 (by rw [buildSlots_len hsl]; exact Nat.le_refl _) ha
      (by simpa using hsrc) hval (by rw [filterMap_tokOf_cons] at hfl; exact hfl.head)) ?_
    rintro m1 ⟨hI1, hk1, htk1, hback⟩
    refine bindAll_sound henv bs (k + 1) fs (hI1 _ ?_) (fun b' hb' => hbs b' (by simp [hb'])) hb
      (by simpa using hlen) ?_ (by rw [filterMap_tokOf_cons] at hfl; exact hfl.tail hback)
    · intro y hy hyb
      simp only [List.mem_filter, Bool.not_eq_eq_eq_not, Bool.not_true, List.contains_eq_any_beq,
        List.any_eq_false, beq_iff_eq, List.contains_cons] at hy ⊢
      refine ⟨⟨hy.1, ?_⟩, hy.1⟩
      intro z hz
      rcases List.mem_cons.mp hz with rfl | hz
      · exact hyb
      · exact hy.2 z hz
    · intro i hi
      obtain ⟨f', hf', hlv'⟩ := hfs (i + 1) (by simp; omega)
      refine ⟨f', by rw [show k + 1 + i = k + (i + 1) by omega]; exact hf', ?_⟩
      simp only [List.getElem_cons_succ] at hlv'
      refine LVOK_keep hk1 ?_ (LVOK_tokmap (fun t _ r h ha => htk1 t r h ha) hlv')
      intro lt n hn
      refine Or.inr ?_
      cases lt with
      | static => simp [slotSet] at hn
      | v j =>
        simp only [slotSet, List.getD_eq_getElem?_getD] at hn
        cases hj : src[j]? with
        | none => simp [hj] at hn
        | some s => simp only [hj, Option.getD_some] at hn; exact ⟨s, List.mem_of_getElem? hj, hn⟩

end Borrowck.Proof
