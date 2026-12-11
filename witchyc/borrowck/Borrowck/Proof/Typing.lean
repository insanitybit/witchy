import Borrowck.Proof.Mem

/-! Typing of values: monotonicity, loans that survive, places, and transfer between types. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame}

/-! Monotonicity in the loan sets. -/

def SetSub (S S' : Lt → LSet) : Prop := ∀ lt n, Loan.site n ∈ S lt → Loan.site n ∈ S' lt

theorem LVOK_mono {lo S S'} (h : SetSub S S') {t v} (hv : LVOK env fr lo S t v) :
    LVOK env fr lo S' t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, n, hn, hw⟩ := hv
    exact ⟨a, l, r, h1, h2, h3, h4, h5, h6, n, h _ _ hn, hw⟩

theorem ValOK_mono {lo S S'} (h : SetSub S S') {t v} (hv : ValOK env fr lo S t v) :
    ValOK env fr lo S' t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_mono h h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_mono h (h5 i h1 h2)⟩

/-! Loans that survive. -/

/-- Every active root loan witnessed by a site satisfying `C` keeps its record. -/
def KeepFor (env : Env) (fr : Frame) (C : Nat → Prop) (lo lo' : Loans) : Prop :=
  ∀ l r n pt, lo l = some r → r.active = true → r.parent = none → C n →
    SiteWit env fr n r.kind r.addr pt → lo' l = some r

def SitesIn (S : Lt → LSet) (C : Nat → Prop) : Prop := ∀ lt n, Loan.site n ∈ S lt → C n

theorem LVOK_keep {lo lo' S C} (hk : KeepFor env fr C lo lo') (hS : SitesIn S C) {t v}
    (hv : LVOK env fr lo S t v) : LVOK env fr lo' S t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, n, hn, hw⟩ := hv
    refine ⟨a, l, r, h1, hk l r n pt h2 h3 h6 (hS _ _ hn) (by subst h4 h5; exact hw), h3, h4, h5,
      h6, n, hn, hw⟩

theorem ValOK_keep {lo lo' S C} (hk : KeepFor env fr C lo lo') (hS : SitesIn S C) {t v}
    (hv : ValOK env fr lo S t v) : ValOK env fr lo' S t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_keep hk hS h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_keep hk hS (h5 i h1 h2)⟩

theorem KeepFor.trans {C lo lo' lo''} (h1 : KeepFor env fr C lo lo') (h2 : KeepFor env fr C lo' lo'') :
    KeepFor env fr C lo lo'' := by
  intro l r n pt hl ha hp hc hw
  exact h2 l r n pt (h1 l r n pt hl ha hp hc hw) ha hp hc hw

theorem KeepFor.weaken {C C' lo lo'} (h : KeepFor env fr C lo lo') (hc : ∀ n, C' n → C n) :
    KeepFor env fr C' lo lo' := by
  intro l r n pt hl ha hp hc' hw
  exact h l r n pt hl ha hp (hc n hc') hw

theorem KeepFor.refl {C lo} : KeepFor env fr C lo lo := by
  intro l r n pt hl _ _ _ _; exact hl

/-! Pointees. -/

theorem ptOK_erase {adts : List AdtDecl} {p q : Pointee} (h : ptOK adts p = true)
    (he : q.erase = p.erase) : q = p := by
  cases p with
  | base b =>
    cases q with
    | base c => simp [Pointee.erase] at he; rw [he]
    | adt a as => simp [Pointee.erase] at he
  | adt a as =>
    have has : as = [] := by
      simp only [ptOK, Bool.and_eq_true, List.isEmpty_iff] at h; exact h.1
    subst has
    cases q with
    | base c => simp [Pointee.erase] at he
    | adt b bs =>
      simp only [Pointee.erase, List.map_nil, Pointee.adt.injEq, List.map_eq_nil_iff] at he
      rw [he.1, he.2]

theorem ptOK_subst {adts : List AdtDecl} {p : Pointee} {a1 a2 : List Lt}
    (h : ptOK adts (p.subst a1) = true) : p.subst a2 = p.subst a1 := by
  cases p with
  | base b => rfl
  | adt a as =>
    simp only [Pointee.subst, ptOK, Bool.and_eq_true, List.isEmpty_iff, List.map_eq_nil_iff] at h
    simp [Pointee.subst, h.1]

theorem ptOK_lts {adts : List AdtDecl} {p : Pointee} (h : ptOK adts p = true) : p.lts = [] := by
  cases p with
  | base b => rfl
  | adt a as =>
    simp only [ptOK, Bool.and_eq_true, List.isEmpty_iff] at h
    simp [Pointee.lts, h.1]


/-! Transfer of a value from one type to another equal up to lifetimes. -/

def slotSet (slots : List LSet) : Lt → LSet
  | .v i => slots.getD i []
  | .static => []

@[simp] theorem holder_set (h : Holder) : h.set = slotSet h.slots := by
  funext lt; cases lt <;> rfl

@[simp] theorem av_set (av : AV) : av.set = slotSet av.env := by
  funext lt; cases lt <;> rfl

theorem slotSet_static (slots : List LSet) (n : Nat) : Loan.site n ∉ slotSet slots .static := by
  simp [slotSet]

theorem LVOK_transfer {lo S S'} (hS : ∀ n, Loan.site n ∉ S .static) {td ts : Leaf}
    (he : td.erase = ts.erase)
    (hmap : ∀ k ld pd ls ps, td = .ref k ld pd → ts = .ref k ls ps →
      ∀ n, Loan.site n ∈ S ls → Loan.site n ∈ S' ld)
    {v} (hv : LVOK env fr lo S ts v) : LVOK env fr lo S' td v := by
  cases ts with
  | base b =>
    cases td with
    | base c => exact hv
    | ref k l p => simp [Leaf.erase] at he
  | ref k l p =>
    cases td with
    | base c => simp [Leaf.erase] at he
    | ref k' l' p' =>
      simp only [Leaf.erase, Leaf.ref.injEq, true_and] at he
      obtain ⟨rfl, he⟩ := he
      obtain ⟨a, ln, r, h1, h2, h3, h4, h5, h6, n, hn, hw⟩ := hv
      have hp : p' = p := by
        obtain ⟨_, _, _, _, _, _, _, _, hok, _⟩ := hw
        exact ptOK_erase hok he
      subst hp
      exact ⟨a, ln, r, h1, h2, h3, h4, h5, h6, n, hmap _ l' p' l p' rfl rfl n hn, hw⟩

theorem getD_mem_zip {α β} {l1 : List α} {l2 : List β} {j : Nat} {d1 : α} {d2 : β}
    (hl : l1.length = l2.length) (hj : j < l2.length) :
    (l1.getD j d1, l2.getD j d2) ∈ l1.zip l2 := by
  rw [List.mem_iff_getElem]
  refine ⟨j, by simp [hl, hj], ?_⟩
  simp [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hj,
    List.getElem?_eq_getElem (hl ▸ hj : j < l1.length)]

theorem ValOK_transfer {lo S S'} (hS : ∀ n, Loan.site n ∉ S .static) {td ts : Ty}
    (he : td.erase = ts.erase)
    (hmap : ∀ dl sl, (dl, sl) ∈ td.lts.zip ts.lts → ∀ n, Loan.site n ∈ S sl → Loan.site n ∈ S' dl)
    {v} (hv : ValOK env fr lo S ts v) : ValOK env fr lo S' td v := by
  cases ts with
  | leaf t =>
    cases td with
    | adt a as => simp [Ty.erase] at he
    | leaf t' =>
      simp only [Ty.erase, Ty.leaf.injEq] at he
      obtain ⟨lv, h1, h2⟩ := hv
      refine ⟨lv, h1, LVOK_transfer hS he ?_ h2⟩
      intro k ld pd ls ps hd hs n hn
      subst hd hs
      exact hmap ld ls (by simp [Ty.lts, Leaf.lts]) n hn
  | adt a sargs =>
    cases td with
    | leaf t => simp [Ty.erase] at he
    | adt a' dargs =>
      simp only [Ty.erase, Ty.adt.injEq] at he
      obtain ⟨rfl, he⟩ := he
      have hlen : dargs.length = sargs.length := by
        simpa using congrArg List.length he
      obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
      refine ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i hi1 hi2 => ?_⟩
      have hf := h5 i hi1 hi2
      refine LVOK_transfer hS ?_ ?_ hf
      · cases vr.fields[i] with
        | base b => rfl
        | ref k l p =>
          cases p <;> simp [Leaf.subst, Leaf.erase, Pointee.subst, Pointee.erase]
      · intro k ld pd ls ps hd hs n hn
        cases hfi : vr.fields[i] with
        | base b => rw [hfi] at hd; simp [Leaf.subst] at hd
        | ref k0 l0 p0 =>
          rw [hfi] at hd hs
          simp only [Leaf.subst, Leaf.ref.injEq] at hd hs
          obtain ⟨-, rfl, -⟩ := hd
          obtain ⟨-, rfl, -⟩ := hs
          cases l0 with
          | static => exact absurd hn (hS n)
          | v j =>
            simp only [Lt.subst] at hn ⊢
            by_cases hj : j < sargs.length
            · exact hmap _ _ (getD_mem_zip hlen hj) n hn
            · rw [List.getD_eq_getElem?_getD, List.getElem?_eq_none (by omega)] at hn
              exact absurd hn (hS n)

/-! Slots built from contributions. -/

theorem mapM_some_mem {α β} {f : α → Option β} :
    ∀ {l : List α} {r : List β}, l.mapM f = some r → ∀ x ∈ l, ∃ y, f x = some y ∧ y ∈ r
  | [], r, h, x, hx => by simp at hx
  | a :: l, r, h, x, hx => by
    simp only [List.mapM_cons] at h
    cases ha : f a with
    | none => simp [ha] at h
    | some b =>
      cases hl : l.mapM f with
      | none => simp [ha, hl] at h
      | some bs =>
        simp [ha, hl] at h
        subst h
        rcases List.mem_cons.mp hx with rfl | hx
        · exact ⟨b, ha, by simp⟩
        · obtain ⟨y, hy, hm⟩ := mapM_some_mem hl x hx
          exact ⟨y, hy, by simp [hm]⟩

theorem mem_foldl_union (j : Nat) (x : Loan) :
    ∀ (cs : List Contrib) (acc : LSet),
      x ∈ cs.foldl (fun acc c => if c.dl == .v j then acc.union c.set else acc) acc ↔
        x ∈ acc ∨ ∃ c ∈ cs, c.dl = .v j ∧ x ∈ c.set
  | [], acc => by simp
  | c :: cs, acc => by
    simp only [List.foldl_cons]
    rw [mem_foldl_union j x cs]
    rw [show (∃ c' ∈ c :: cs, c'.dl = .v j ∧ x ∈ c'.set) ↔
        (c.dl = .v j ∧ x ∈ c.set) ∨ ∃ c' ∈ cs, c'.dl = .v j ∧ x ∈ c'.set from by simp]
    by_cases hc : c.dl = .v j
    · have : (c.dl == .v j) = true := by simp [hc]
      simp only [hc, beq_self_eq_true, ite_true, LSet.mem_union, true_and, or_assoc]
    · have : (c.dl == .v j) = false := by simpa using hc
      simp [this, hc]

theorem mem_slotsOf {nslots : Nat} {cs : List Contrib} {j : Nat} {x : Loan} :
    x ∈ (slotsOf nslots cs).getD j [] ↔ j < nslots ∧ ∃ c ∈ cs, c.dl = .v j ∧ x ∈ c.set := by
  unfold slotsOf
  rw [List.getD_eq_getElem?_getD]
  by_cases hj : j < nslots
  · rw [List.getElem?_map, List.getElem?_range hj]
    simp only [Option.map_some, Option.getD_some]
    rw [mem_foldl_union]
    simp [hj]
  · simp [hj]

theorem slotsOf_length (nslots : Nat) (cs : List Contrib) : (slotsOf nslots cs).length = nslots := by
  simp [slotsOf]

/-- A value at one part of a built destination has the built slots. -/
theorem buildSlots_part {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) {dty av}
    (hp : (dty, av) ∈ parts) (hlts : ∀ lt ∈ dty.lts, ltOK nslots lt = true) {lo v}
    (hv : ValOK env fr lo av.set av.ty v) : ValOK env fr lo (slotSet slots) dty v := by
  unfold buildSlots at hb
  split at hb
  · simp at hb
  · rename_i css hcss
    dsimp only at hb
    split at hb
    · simp only [ex_pure_ok] at hb
      rename_i hok
      subst hb
      obtain ⟨cs, hcs, hmem⟩ := mapM_some_mem hcss _ hp
      simp only [contribs] at hcs
      cases ht : transfer dty av.ty with
      | none => simp [ht] at hcs
      | some pairs =>
        simp only [ht, Option.map_some, Option.some.injEq] at hcs
        unfold transfer at ht
        split at ht
        · rename_i he
          simp only [Option.some.injEq] at ht
          subst ht hcs
          refine ValOK_transfer (fun n h => by simp [AV.set] at h) he ?_ hv
          intro dl sl hds n hn
          have hc : ({ dl, set := av.set sl } : Contrib) ∈ css.flatten :=
            List.mem_flatten.mpr ⟨_, hmem, List.mem_map.mpr ⟨(dl, sl), hds, rfl⟩⟩
          have hok' := List.all_eq_true.mp hok _ hc
          cases dl with
          | static =>
            simp at hok'
            simp [hok'] at hn
          | v j =>
            have hj : j < nslots := by
              have := hlts (.v j) (List.of_mem_zip hds).1
              simpa [ltOK] using this
            simp only [slotSet]
            exact mem_slotsOf.mpr ⟨hj, _, hc, rfl, by simpa using hn⟩
        · simp at ht
    · split at hb <;> simp at hb
