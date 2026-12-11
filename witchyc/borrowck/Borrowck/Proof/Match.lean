import Borrowck.Proof.Kill

/-! `match x arms`: moving the matched value and binding its fields. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem Unpinned.anti {stk L L' st m vs} (h : Unpinned env stk fr L st m vs) (hl : ∀ y ∈ L', y ∈ L) :
    Unpinned env stk fr L' st m vs :=
  ⟨h.nodup, h.free, h.self, fun p hp => (h.held p hp).mono fun _ ⟨y, hy, r⟩ => ⟨y, hl y hy, r⟩, h.outer, h.heap⟩

theorem Unpinned.head {stk L st m v vs} (h : Unpinned env stk fr L st m (v :: vs)) :
    Unpinned env stk fr L st m [v] := by
  have hsub : ∀ p, p ∈ mutLoans m [v] → p ∈ mutLoans m (v :: vs) :=
    fun p hp => mem_mutLoans_cons.mpr (Or.inl hp)
  refine ⟨?_, fun p hp => h.free p (hsub p hp), fun p hp => (h.self p (hsub p hp)).mono ?_,
    fun p hp => h.held p (hsub p hp), fun F hF p hp => h.outer F hF p (hsub p hp), fun p hp => h.heap p (hsub p hp)⟩
  · have hnd := h.nodup
    simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil, List.filter_append] at hnd ⊢
    exact (List.nodup_append.mp hnd).1
  · intro l hl; simp only [List.flatMap_cons, List.flatMap_nil, List.append_nil, List.mem_append] at hl ⊢
    exact Or.inl hl

/-- After a store of `v` into local `x`, the values still in flight beside it stay unpinned. -/
theorem Unpinned.store {stk L L' st st' m m' x v vs} (hI : Inv env ext stk L st fr m)
    (h : Unpinned env stk fr L st m (v :: vs)) (hsm : StoreMem fr x v m m') (hx : x < env.N)
    (hL : ∀ y ∈ L', y < env.N → (getH st' y).init = .yes → y ≠ x → y ∈ L ∧ (getH st y).init = .yes)
    (hvT : ∀ p ∈ mutLoans m vs, NoEdge m (TgtLoan env.adts m (env.local x).ty v) p) :
    Unpinned env stk fr L' st' m' vs := by
  obtain ⟨⟨hd, hRA, hcell, hxc⟩, hcb⟩ := hsm
  have hm := hI.mem
  have hml : mutLoans m' vs = mutLoans m vs := mutLoans_deact hd vs
  have hsub : ∀ p, p ∈ mutLoans m vs → p ∈ mutLoans m (v :: vs) :=
    fun p hp => mem_mutLoans_cons.mpr (Or.inr hp)
  have hsubl : ∀ l ∈ vs.flatMap Val.loans, l ∈ (v :: vs).flatMap Val.loans := by
    intro l hl; simp only [List.flatMap_cons, List.mem_append]; exact Or.inr hl
  have hvl : ∀ l ∈ v.loans, l ∈ (v :: vs).flatMap Val.loans := by
    intro l hl; simp only [List.flatMap_cons, List.mem_append]; exact Or.inl hl
  have hnd := h.nodup
  simp only [mutLoans, List.flatMap_cons, List.filter_append] at hnd
  have hnv : ∀ p ∈ mutLoans m vs, p ∉ v.loans := by
    intro p hp hpv
    have hp1 : p ∈ v.loans.filter (isMutB m) := List.mem_filter.mpr ⟨hpv, (List.mem_filter.mp hp).2⟩
    exact (List.nodup_append.mp hnd).2.2 p hp1 p hp rfl
  have hxm := local_mem hm hx none
  refine ⟨?_, ?_, ?_, ?_, ?_, fun p hp hk => h.heap p (hsub p (by rw [← hml]; exact hp)) (hk.deact hd)⟩
  · rw [hml]; exact (List.nodup_append.mp hnd).2.1
  · intro p hp pos hr
    rw [hml] at hp
    rcases hRA pos p hr with h1 | h1
    · exact h.free p (hsub p hp) pos h1
    · exact hnv p hp h1
  · intro p hp
    rw [hml] at hp
    exact ((h.self p (hsub p hp)).mono fun l hl => hsubl l hl).deact hd
  · intro p hp
    rw [hml] at hp
    refine NoEdge.deact (fun l hl => ?_) hd
    obtain ⟨y, hyL, hy, hyi, w, hw, hlw⟩ := hl
    by_cases hyx : y = x
    · subst hyx
      rw [hxc] at hw; cases hw
      rcases hlw with hlw | hlw
      · exact h.self p (hsub p hp) l (hvl l hlw)
      · exact hvT p hp l (hlw.back hd hcb)
    · obtain ⟨hyL0, hyi0⟩ := hL y hyL hy hyi hyx
      have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
        have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
        have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
        rw [addr_aid hy', addr_aid hx']
        intro h; exact hyx ((List.Nodup.getElem_inj hm.la_nodup).mp h)
      rw [hcell _ hne] at hw
      exact h.held p (hsub p hp) l ⟨y, hyL0, hy, hyi0, w, hw, hlw.imp_right fun t => t.back hd hcb⟩
  · intro F hF p hp
    have hp' : p ∈ mutLoans m vs := by rw [← hml]; exact hp
    refine NoEdge.deact (fun l hl => ?_) hd
    obtain ⟨y, hyL, hy, hyi, w, hw, hlw⟩ := hl
    have hne : (F.fr.addr y none).aid ≠ (fr.addr x none).aid := by
      have hy' : y < F.fr.la.length := by rw [(hI.outer F hF).mem.la_len]; exact hy
      rw [addr_aid hy']
      intro he
      exact nodup_append_disj hI.las hxm (mem_keepLa.mpr ⟨F, hF, he ▸ List.getElem_mem hy'⟩)
    rw [hcell _ hne] at hw
    exact h.outer F hF p (hsub p hp') l ⟨y, hyL, hy, hyi, w, hw, hlw.imp_right fun t => t.back hd hcb⟩

theorem slotSet_map_filter (src : List LSet) (g : Loan → Bool) (lt : Lt) :
    slotSet (src.map fun s => s.filter g) lt = (slotSet src lt).filter g := by
  cases lt with
  | static => rfl
  | v j =>
    simp only [slotSet, List.getD_eq_getElem?_getD, List.getElem?_map]
    cases src[j]? <;> simp

/-- Binding the fields of a matched value, from field `k` on. The fields not yet bound are in
flight: their loans are spared by each store, and their sets lose the loans each store kills. -/
theorem bindAll_sound (henv : EnvOK env) {fields : List Leaf} {args : List Lt} {live : List Nat} :
    ∀ (src : List LSet) (bs : List Nat) (k : Nat) {st st' m} (fs : List LV),
      Inv env ext stk (live.filter fun y => !bs.contains y) st fr m → (∀ b ∈ bs, b < env.N) →
      bindFields env fields args src live st (bs.zip (List.range' k bs.length)) = .ok st' →
      bs.length ≤ fs.length →
      (∀ i (h : i < fs.length), ∃ f, fields[k + i]? = some f ∧
        LVOK env fr ext m (slotSet src) (f.subst args) fs[i] ∧
        ValW (⟨env, ext, live.filter fun y => !bs.contains y, st, fr⟩ :: stk) m env fr ext (slotSet src)
          (.leaf (f.subst args)) (.lf fs[i]) ∧
        ValB (⟨env, ext, live.filter fun y => !bs.contains y, st, fr⟩ :: stk) m env fr ext (slotSet src)
          (.leaf (f.subst args)) (.lf fs[i]) ∧
        TgtOK env fr ext m (slotSet src) (.leaf (f.subst args)) (.lf fs[i]) ∧
        ∀ p ∈ mutLoans m (fs.map .lf), NoEdge m (TgtLoan env.adts m (.leaf (f.subst args)) (.lf fs[i])) p) →
      Flight (allLa fr stk) m (fs.filterMap tokOf) →
      Unpinned env stk fr (live.filter fun y => !bs.contains y) st m (fs.map .lf) →
      Safe (bindAll fr m (bs.zip fs)) fun m' => Inv env ext stk live st' fr m'
  | src, [], k, st, st', m, fs, hI, hbs, hb, hlen, hfs, hfl, hU => by
    simp only [List.zip_nil_left, List.length_nil, List.range'_zero] at hb ⊢
    simp only [bindFields, ex_pure_ok] at hb; subst hb
    simp only [bindAll]
    exact hI.anti (fun y hy => by simp [hy])
  | src, b :: bs, k, st, st', m, fs, hI, hbs, hb, hlen, hfs, hfl, hU => by
    cases fs with
    | nil => simp at hlen
    | cons v fs =>
    simp only [List.length_cons, List.range'_succ, List.zip_cons_cons] at hb ⊢
    obtain ⟨f, hf, hlv, hlw, hlb, hlt, hle⟩ := hfs 0 (by simp)
    simp only [Nat.add_zero, List.getElem_cons_zero] at hf hlv hlw hlb hlt hle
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
    have hval : ValOK env fr ext m (slotSet slots) (env.local b).ty (.lf v) :=
      buildSlots_part hsl (List.mem_singleton_self _) (tyOK_lts (henv b hb0))
        (by exact ⟨v, rfl, hlv⟩)
    have hvw : ValW (⟨env, ext, live.filter fun y => !(b :: bs).contains y, st, fr⟩ :: stk) m env fr ext
        (slotSet slots) (env.local b).ty (.lf v) :=
      buildSlots_partW hsl (List.mem_singleton_self _) (tyOK_lts (henv b hb0))
        (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) (by exact hlw)
    have hvb : ValB (⟨env, ext, live.filter fun y => !(b :: bs).contains y, st, fr⟩ :: stk) m env fr ext
        (slotSet slots) (env.local b).ty (.lf v) :=
      buildSlots_partB hsl (List.mem_singleton_self _) (tyOK_lts (henv b hb0))
        (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) (by exact hlb)
    simp only [bindAll]
    have hmhead : ∀ p ∈ mutLoans m [.lf v], p ∈ mutLoans m ((v :: fs).map .lf) :=
      fun p hp => mem_mutLoans_cons.mpr (Or.inl hp)
    have hmtail : ∀ p ∈ mutLoans m (fs.map .lf), p ∈ mutLoans m ((v :: fs).map .lf) :=
      fun p hp => mem_mutLoans_cons.mpr (Or.inr hp)
    refine Safe.bind (storeLocal_sound (extra := src) hI hb0 (by rw [buildSlots_len hsl]; exact Nat.le_refl _) ha
      (by simpa using hsrc) hval hvw hvb (by rw [filterMap_tokOf_cons] at hfl; exact hfl.head) hU.head
      (buildSlots_tgt hsl (List.mem_singleton_self _) (tyOK_lts (henv b hb0)) (by exact hlt))
      (buildSlots_tgtEdge hsl (List.mem_singleton_self _) (fun p hp => by exact hle p (hmhead p hp)))) ?_
    rintro m1 ⟨hI1, hk1, htk1, hback, hsm, hflt, hact⟩
    have hLL : ∀ y ∈ live.filter (fun y => !bs.contains y), y ≠ b →
        y ∈ live.filter (fun y => !(b :: bs).contains y) := by
      intro y hy hyb
      simp only [List.mem_filter, Bool.not_eq_eq_eq_not, Bool.not_true, List.contains_eq_any_beq,
        List.any_eq_false, beq_iff_eq, List.contains_cons] at hy ⊢
      refine ⟨hy.1, ?_⟩
      intro z hz
      rcases List.mem_cons.mp hz with rfl | hz
      · exact hyb
      · exact hy.2 z hz
    obtain ⟨-, -, hst1⟩ := assignLocal_ok ha
    have hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI.outer F hF).mem.la_len
    have hS : ∀ lt n, Loan.site n ∈ slotSet src lt → ∃ s ∈ src, Loan.site n ∈ s := by
      intro lt n hn
      cases lt with
      | static => simp [slotSet] at hn
      | v j =>
        simp only [slotSet, List.getD_eq_getElem?_getD] at hn
        cases hj : src[j]? with
        | none => simp [hj] at hn
        | some s => simp only [hj, Option.getD_some] at hn; exact ⟨s, List.mem_of_getElem? hj, hn⟩
    have hsf : (fun lt => (slotSet src lt).filter fun l => !deadThrough env b none l) =
        slotSet (src.map fun s => s.filter fun l => !deadThrough env b none l) :=
      funext fun lt => (slotSet_map_filter src _ lt).symm
    refine bindAll_sound henv _ bs (k + 1) fs (hI1 _ ?_) (fun b' hb' => hbs b' (by simp [hb'])) hb
      (by simpa using hlen) ?_ (by rw [filterMap_tokOf_cons] at hfl; exact hfl.tail hback)
      (hU.store hI hsm hb0 (fun y hy hyN hyi hyb => by
        have hys : y < (setH st b { init := .yes, slots }).length := by simp [hI.wf.len]; exact hyN
        rw [hst1, getH_killThrough hys, getH_setH_other hyb] at hyi
        exact ⟨hLL y hy hyb, hyi⟩) (fun p hp => (hle p (hmtail p hp)).mono fun l hl =>
          TgtLoan_transfer hl (buildSlots_erase hsl _ _ (List.mem_singleton_self _))))
    · intro y hy hyb
      simp only [List.mem_filter, Bool.not_eq_eq_eq_not, Bool.not_true, List.contains_eq_any_beq,
        List.any_eq_false, beq_iff_eq, List.contains_cons] at hy ⊢
      refine ⟨⟨hy.1, ?_⟩, hy.1⟩
      intro z hz
      rcases List.mem_cons.mp hz with rfl | hz
      · exact hyb
      · exact hy.2 z hz
    · intro i hi
      obtain ⟨f', hf', hlv', hlw', hlb', hlt', hle'⟩ := hfs (i + 1) (by simp; omega)
      simp only [List.getElem_cons_succ] at hlt' hle'
      refine ⟨f', by rw [show k + 1 + i = k + (i + 1) by omega]; exact hf', ?_, ?_, ?_, ?_, ?_⟩
      rotate_right 2
      · intro b' as a l r hleaf hr hact' hra
        obtain ⟨r0, h0, -, ha0, -, hact0⟩ := hsm.1.1.1 l r hr
        refine DeepOK.keepBelow hsm.1.1 hsm.2 (by rw [← hra, hsm.2 l r hr hact'])
          (fun b1 as1 a1 w hb hw hok => ?_) (hlt' b' as a l r0 hleaf h0 (hact0 hact') (ha0 ▸ hra))
        have h1 := TgtVal.of_val rfl (fun t u hu hv => hflt (slotSet src) _ u hS (fun l' hl' p hp hmp =>
          (hle' p (hmhead p (mem_mutLoans_one.mpr ⟨hp, hmp⟩))).mono fun l'' h => by
            subst h; exact ⟨b', as, a, l, r0, hleaf, h0, hact0 hact', ha0 ▸ hra, _, _, _, w, hb, hw, hu _ hl'⟩) hv) hok
        rw [hsf] at h1; exact h1
      · intro p hp
        have hp' : p ∈ mutLoans m (fs.map .lf) := by rwa [mutLoans_deact hsm.1.1] at hp
        exact ((hle' p (hmtail p hp')).deact hsm.1.1).mono fun l hl => hl.back hsm.1.1 hsm.2
      · simp only [List.getElem_cons_succ] at hlv'
        have hno : ∀ l ∈ (Val.lf fs[i]).loans, ∀ p ∈ (Val.lf v).loans, MutL m p → NoEdge m (· = l) p := by
          intro l hl p hp hmp
          refine (hU.self p (mem_mutLoans_cons.mpr (Or.inl (mem_mutLoans_one.mpr ⟨hp, hmp⟩)))).mono ?_
          intro l' hl'; subst hl'
          simp only [List.map_cons, List.flatMap_cons, List.mem_append, List.mem_flatMap, List.mem_map]
          exact Or.inr ⟨.lf fs[i], ⟨fs[i], List.getElem_mem _, rfl⟩, hl⟩
        have h1 := hflt (slotSet src) (.leaf (f'.subst args)) (.lf fs[i]) hS hno ⟨_, rfl, hlv'⟩
        rw [hsf] at h1
        obtain ⟨lv, he, h2⟩ := h1
        cases he; exact h2
      · simp only [List.getElem_cons_succ] at hlw'
        have h1 := ValW.storeKill (L' := live.filter fun y => !bs.contains y) (slots := slots) hlw' hb0
          hI.mem.la_len hI.las hI.sground hmF (fun y hy hyb => hLL y hy hyb) hact
        rw [hsf, ← hst1] at h1
        exact h1
      · simp only [List.getElem_cons_succ] at hlb'
        have hanc : ∀ q ∈ (Val.lf v).loans, MutL m q → NoEdge m (· ∈ (Val.lf fs[i]).loans) q := by
          intro q hq hmq
          refine (hU.self q (mem_mutLoans_cons.mpr (Or.inl (mem_mutLoans_one.mpr ⟨hq, hmq⟩)))).mono ?_
          intro l' hl'
          simp only [List.map_cons, List.flatMap_cons, List.mem_append, List.mem_flatMap, List.mem_map]
          exact Or.inr ⟨.lf fs[i], ⟨fs[i], List.getElem_mem _, rfl⟩, hl'⟩
        have h1 := ValB.storeKill (L' := live.filter fun y => !bs.contains y) (slots := slots) hlb' hb0
          hI.mem.la_len hI.las hI.sground hmF (fun y hy hyb => hLL y hy hyb) hact hsm.1.2.2.1 hsm.1.2.2.2
          (fun l _ _ => by rw [chainOf_deact hsm.1.1]) hI.mem.loans (fun _ _ _ hmv => MutAt_mutL hmv hval) hanc
        rw [hsf, ← hst1] at h1
        exact h1

end Borrowck.Proof
