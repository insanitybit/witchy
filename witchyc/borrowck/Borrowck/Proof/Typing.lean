import Borrowck.Proof.Chain

/-! Typing of values: monotonicity, loans that survive, places, and transfer between types. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-! Monotonicity in the loan sets. -/

def SetSub (S S' : Lt → LSet) : Prop := ∀ lt L, L ∈ S lt → L ∈ S' lt

theorem LVOK_mono {m S S'} (h : SetSub S S') {t v} (hv : LVOK env fr ext m S t v) :
    LVOK env fr ext m S' t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, L, hn, hw⟩ := hv
    exact ⟨a, l, r, h1, h2, h3, h4, h5, h6, L, h _ _ hn, hw⟩

theorem ValOK_mono {m S S'} (h : SetSub S S') {t v} (hv : ValOK env fr ext m S t v) :
    ValOK env fr ext m S' t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_mono h h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_mono h (h5 i h1 h2)⟩

/-! Loans that survive. -/

/-- Every active root loan witnessed by a site satisfying `C` keeps its record, and so does
every active root loan on storage that is not this frame's. -/
def KeepFor (env : Env) (fr : Frame) (C : Nat → Prop) (lo lo' : Loans) : Prop :=
  (∀ l r n pt, lo l = some r → r.active = true → r.parent = none → C n →
    SiteWit env fr n r.kind r.addr pt → lo' l = some r) ∧
  (∀ l r, lo l = some r → r.active = true → r.parent = none → r.addr.aid ∉ fr.la → lo' l = some r)

def SitesIn (S : Lt → LSet) (C : Nat → Prop) : Prop := ∀ lt n, Loan.site n ∈ S lt → C n

/-- Tokens stay alive, with their kinds. -/
def TokKeep (m m' : Mem) : Prop :=
  ∀ x r, m.toks x = some r → r.alive = true → ∃ r', m'.toks x = some r' ∧ r'.alive = true ∧ r'.kind = r.kind

theorem TokKeep.of_eq {m m' : Mem} (h : m'.toks = m.toks) : TokKeep m m' :=
  fun x r hr ha => ⟨r, by rw [h]; exact hr, ha, rfl⟩

theorem TokKeep.refl (m : Mem) : TokKeep m m := TokKeep.of_eq rfl

theorem TokKeep.trans {a b c : Mem} (h1 : TokKeep a b) (h2 : TokKeep b c) : TokKeep a c := by
  intro x r h ha
  obtain ⟨r1, h1', a1, k1⟩ := h1 x r h ha
  obtain ⟨r2, h2', a2, k2⟩ := h2 x r1 h1' a1
  exact ⟨r2, h2', a2, k2.trans k1⟩

theorem BaseVal_keep {m m' : Mem} (htk : TokKeep m m') {b v} (hv : BaseVal m.toks b v) :
    BaseVal m'.toks b v := by
  cases b <;> simp only [BaseVal, TokVal] at hv ⊢
  all_goals first
    | exact hv
    | (obtain ⟨x, r, rfl, h1, h2, h3⟩ := hv
       obtain ⟨r', h1', h2', h3'⟩ := htk x r h1 h2
       exact ⟨x, r', rfl, h1', h2', h3'.trans h3⟩)

theorem LVOK_keep {m m' S C} (hk : KeepFor env fr C m.loans m'.loans) (hS : SitesIn S C) {t v}
    (hv : LVOK env fr ext m S t v) (htk : TokKeep m m' := by exact TokKeep.of_eq (by first | rfl | simp)) :
    LVOK env fr ext m' S t v := by
  cases t with
  | base b => exact BaseVal_keep htk hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, L, hn, hw⟩ := hv
    refine ⟨a, l, r, h1, ?_, h3, h4, h5, h6, L, hn, hw⟩
    cases L with
    | site n => exact hk.1 l r n pt h2 h3 h6 (hS _ _ hn) (by subst h4 h5; exact hw)
    | sym i => exact hk.2 l r h2 h3 h6 (by rw [h5]; exact hw.2.1)

theorem ValOK_keep {m m' S C} (hk : KeepFor env fr C m.loans m'.loans) (hS : SitesIn S C) {t v}
    (hv : ValOK env fr ext m S t v) (htk : TokKeep m m' := by exact TokKeep.of_eq (by first | rfl | simp)) :
    ValOK env fr ext m' S t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_keep hk hS h2 htk⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_keep hk hS (h5 i h1 h2) htk⟩

theorem KeepFor.trans {C lo lo' lo''} (h1 : KeepFor env fr C lo lo') (h2 : KeepFor env fr C lo' lo'') :
    KeepFor env fr C lo lo'' :=
  ⟨fun l r n pt hl ha hp hc hw => h2.1 l r n pt (h1.1 l r n pt hl ha hp hc hw) ha hp hc hw,
   fun l r hl ha hp hn => h2.2 l r (h1.2 l r hl ha hp hn) ha hp hn⟩

theorem KeepFor.weaken {C C' lo lo'} (h : KeepFor env fr C lo lo') (hc : ∀ n, C' n → C n) :
    KeepFor env fr C' lo lo' :=
  ⟨fun l r n pt hl ha hp hc' hw => h.1 l r n pt hl ha hp (hc n hc') hw, h.2⟩

theorem KeepFor.refl {C lo} : KeepFor env fr C lo lo :=
  ⟨fun l r n pt hl _ _ _ _ => hl, fun l r hl _ _ _ => hl⟩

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

theorem slotSet_static (slots : List LSet) (L : Loan) : L ∉ slotSet slots .static := by
  simp [slotSet]

theorem LVOK_transfer {m S S'} (hS : ∀ L, L ∉ S .static) {td ts : Leaf}
    (he : td.erase = ts.erase)
    (hmap : ∀ k ld pd ls ps, td = .ref k ld pd → ts = .ref k ls ps →
      ∀ L, L ∈ S ls → L ∈ S' ld)
    {v} (hv : LVOK env fr ext m S ts v) : LVOK env fr ext m S' td v := by
  cases ts with
  | base b =>
    cases td with
    | base c => simp only [Leaf.erase, Leaf.base.injEq] at he; subst he; exact hv
    | ref k l p => simp [Leaf.erase] at he
  | ref k l p =>
    cases td with
    | base c => simp [Leaf.erase] at he
    | ref k' l' p' =>
      simp only [Leaf.erase, Leaf.ref.injEq, true_and] at he
      obtain ⟨rfl, he⟩ := he
      obtain ⟨a, ln, r, h1, h2, h3, h4, h5, h6, n, hn, hw⟩ := hv
      have hp : p' = p := by
        have hok : ptOK env.adts p = true := by
          cases n with
          | site n => obtain ⟨_, _, _, _, _, _, _, _, hok, _⟩ := hw; exact hok
          | sym i => exact hw.2.2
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

theorem ValOK_transfer {m S S'} (hS : ∀ L, L ∉ S .static) {td ts : Ty}
    (he : td.erase = ts.erase)
    (hmap : ∀ dl sl, (dl, sl) ∈ td.lts.zip ts.lts → ∀ L, L ∈ S sl → L ∈ S' dl)
    {v} (hv : ValOK env fr ext m S ts v) : ValOK env fr ext m S' td v := by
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
    (hp : (dty, av) ∈ parts) (hlts : ∀ lt ∈ dty.lts, ltOK nslots lt = true) {m v}
    (hv : ValOK env fr ext m av.set av.ty v) : ValOK env fr ext m (slotSet slots) dty v := by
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

/-! Tokens in typed values. -/

theorem LVOK_tok {m S} {t : Leaf} {x : Nat} (h : LVOK env fr ext m S t (.tok x)) :
    ∃ r, m.toks x = some r ∧ r.alive = true := by
  cases t with
  | ref k lt pt => obtain ⟨a, l, r, h1, -⟩ := h; cases h1
  | base b =>
    cases b <;> simp only [LVOK, BaseVal, TokVal] at h
    all_goals first
      | (obtain ⟨t, r, ht, h1, h2, -⟩ := h; cases ht; exact ⟨r, h1, h2⟩)
      | (obtain ⟨n, hn⟩ := h; cases hn; done)

theorem ValOK_toks_alive {m S} {t : Ty} {v : Val} (h : ValOK env fr ext m S t v) :
    ∀ x ∈ v.toks, ∃ r, m.toks x = some r ∧ r.alive = true := by
  intro x hx
  cases t with
  | leaf l =>
    obtain ⟨lv, rfl, hlv⟩ := h
    cases lv with
    | tok y => simp [Val.toks] at hx; subst hx; exact LVOK_tok hlv
    | _ => simp [Val.toks] at hx
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := h
    simp only [Val.toks, List.mem_filterMap] at hx
    obtain ⟨lv, hlv, hlx⟩ := hx
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hlv
    cases hfi : fs[i] with
    | tok y =>
      rw [hfi] at hlx; simp at hlx; subst hlx
      have := h5 i (h4 ▸ hi) hi
      rw [hfi] at this
      exact LVOK_tok this
    | _ => rw [hfi] at hlx; simp at hlx

theorem LVOK_tokmap {m m' S} (hlo : m'.loans = m.loans) {t : Leaf} {lv : LV}
    (h : ∀ x, lv = .tok x → ∀ r, m.toks x = some r → r.alive = true →
      ∃ r', m'.toks x = some r' ∧ r'.alive = true ∧ r'.kind = r.kind)
    (hv : LVOK env fr ext m S t lv) : LVOK env fr ext m' S t lv := by
  cases t with
  | ref k lt pt => simp only [LVOK, hlo]; exact hv
  | base b =>
    cases b <;> simp only [LVOK, BaseVal, TokVal] at hv ⊢
    all_goals first
      | exact hv
      | (obtain ⟨x, r, rfl, h1, h2, h3⟩ := hv
         obtain ⟨r', h1', h2', h3'⟩ := h x rfl r h1 h2
         exact ⟨x, r', rfl, h1', h2', h3'.trans h3⟩)

theorem ValOK_tokmap {m m' S} (hlo : m'.loans = m.loans) {t : Ty} {v : Val}
    (h : ∀ x ∈ v.toks, ∀ r, m.toks x = some r → r.alive = true →
      ∃ r', m'.toks x = some r' ∧ r'.alive = true ∧ r'.kind = r.kind)
    (hv : ValOK env fr ext m S t v) : ValOK env fr ext m' S t v := by
  cases t with
  | leaf l =>
    obtain ⟨lv, rfl, hlv⟩ := hv
    refine ⟨lv, rfl, LVOK_tokmap hlo (fun x hx => h x (by subst hx; simp [Val.toks])) hlv⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := hv
    refine ⟨tag, fs, d, vr, h1, h2, rfl, h4, fun i hi1 hi2 => LVOK_tokmap hlo ?_ (h5 i hi1 hi2)⟩
    intro x hx
    apply h x
    simp only [Val.toks, List.mem_filterMap]
    exact ⟨fs[i], List.getElem_mem hi2, by rw [hx]⟩

/-- The type of a value depends only on the loan and token tables. -/
theorem ValOK_congr {m m' S} (hlo : m'.loans = m.loans) (htk : m'.toks = m.toks) {t : Ty} {v : Val}
    (hv : ValOK env fr ext m S t v) : ValOK env fr ext m' S t v :=
  ValOK_tokmap hlo (fun x _ r h ha => TokKeep.of_eq htk x r h ha) hv

/-- Every active root loan on storage in `K` survives, and every witness is on `K`. -/
theorem LVOK_keepK {m m' S} {K : List Nat}
    (hlo : ∀ l r, m.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∈ K →
      m'.loans l = some r)
    (htk : TokKeep m m')
    (hW : ∀ L k a pt, Wit env fr ext L k a pt → a.aid ∈ K) {t v}
    (hv : LVOK env fr ext m S t v) : LVOK env fr ext m' S t v := by
  cases t with
  | base b => exact BaseVal_keep htk hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, L, hn, hw⟩ := hv
    exact ⟨a, l, r, h1, hlo l r h2 h3 h6 (by rw [h5]; exact hW L k a pt hw), h3, h4, h5, h6, L, hn, hw⟩

theorem ValOK_keepK {m m' S} {K : List Nat}
    (hlo : ∀ l r, m.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∈ K →
      m'.loans l = some r)
    (htk : TokKeep m m')
    (hW : ∀ L k a pt, Wit env fr ext L k a pt → a.aid ∈ K) {t v}
    (hv : ValOK env fr ext m S t v) : ValOK env fr ext m' S t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_keepK hlo htk hW h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_keepK hlo htk hW (h5 i h1 h2)⟩

end Borrowck.Proof
