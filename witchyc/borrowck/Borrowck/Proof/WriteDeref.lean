import Borrowck.Proof.Write

/-! Writes through a `&mut`. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}


theorem toPointee_toTy {t : Ty} {pt : Pointee} (h : t.toPointee = some pt) : t = pt.toTy := by
  cases t with
  | leaf l => cases l <;> simp [Ty.toPointee] at h; subst h; rfl
  | adt a as => simp [Ty.toPointee] at h; subst h; rfl

theorem toTy_toPointee (pt : Pointee) : pt.toTy.toPointee = some pt := by
  cases pt <;> rfl

theorem Ty.hasRef_erase {t t' : Ty} (he : t.erase = t'.erase) : t.hasRef env.adts = t'.hasRef env.adts := by
  cases t with
  | leaf l =>
    cases t' with
    | leaf l' => cases l <;> cases l' <;> simp_all [Ty.erase, Leaf.erase, Ty.hasRef, Leaf.isRef]
    | adt a as => simp [Ty.erase] at he
  | adt a as =>
    cases t' with
    | leaf l' => simp [Ty.erase] at he
    | adt a' as' => simp only [Ty.erase, Ty.adt.injEq] at he; rw [he.1]; rfl

/-- A value of a type equal up to lifetimes to a pointee type has the pointee's shape. -/
theorem PtVal_of_erase {m S} (hS : ∀ L, L ∉ S .static) {t : Ty} {pt : Pointee}
    (he : pt.toTy.erase = t.erase) {v} (hv : ValOK env fr ext m S t v) : PtVal env.adts pt v := by
  cases pt with
  | base b =>
    cases t with
    | leaf l =>
      cases l with
      | base c =>
        simp only [Pointee.toTy, Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.base.injEq] at he
        subst he; exact PtVal_of_ValOK rfl hv
      | ref k l p => simp [Pointee.toTy, Ty.erase, Leaf.erase] at he
    | adt a as => simp [Pointee.toTy, Ty.erase] at he
  | adt a as =>
    cases t with
    | leaf l => simp [Pointee.toTy, Ty.erase] at he
    | adt a' as' =>
      simp only [Pointee.toTy, Ty.erase, Ty.adt.injEq] at he
      obtain ⟨rfl, -⟩ := he
      exact (PtVal_of_ValOK (pt := .adt a as') rfl hv :)

/-- A number field of a pointee is one of every pointee equal to it up to lifetimes. -/
theorem field_base_erase {adts : List AdtDecl} {p q : Pointee} {j : Nat} {b : Base} (he : q.erase = p.erase)
    (hf : p.toTy.field adts j = some (.base b)) : q.toTy.field adts j = some (.base b) := by
  cases p with
  | base c => simp [Pointee.toTy, Ty.field] at hf
  | adt a as =>
    cases q with
    | base c => simp [Pointee.erase] at he
    | adt a' as' =>
      simp only [Pointee.erase, Pointee.adt.injEq] at he
      obtain ⟨rfl, -⟩ := he
      obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
      have hgb : g = .base b := by cases g <;> simp_all [Leaf.subst]
      subst hgb
      obtain ⟨nm, np, vs⟩ := d; simp only at hvr; subst hvr
      simp [Pointee.toTy, Ty.field, fieldLeaf, recordFields, hd, hg, Leaf.subst]

theorem Within.eq_of_fld {a b : Addr} (h : Within a b) (hf : a.fld = b.fld) : a = b := by
  obtain ⟨h1, h2, -⟩ := h
  cases a; cases b; simp only at h1 h2 hf; subst h1 h2 hf; rfl

theorem Within.whole_of_ne {a b : Addr} (h : Within a b) (hf : a.fld ≠ b.fld) : b.fld = none := by
  rcases h.2.2 with h | h
  · exact h
  · exact absurd h hf

theorem Within.whole_of_ne' {a b : Addr} (h : Within a b) (ha : a.fld = none) : b.fld = none := by
  rcases h.2.2 with h | h
  · exact h
  · rw [← h, ha]

/-- A write that stores a value without references adds no reference to any cell. -/
theorem RefAt_setCell_noref {m m' : Mem} {t : Addr} {v : Val} (hs : setCell m t v = some m')
    (hv : v.loans = []) {pos p} (h : RefAt m' pos p) : RefAt m pos p := by
  rcases RefAt_setCell hs h with ⟨h, -⟩ | ⟨-, -, hin⟩
  · exact h
  · have := hin.mem; rw [hv] at this; cases this

/-- The end of a write through a `&mut` loan to `a`, a place of local `z` inside the target of
the active `&mut` root loan `ρ` of the loan's chain: the target's cells change, nothing else. -/
theorem deref_finish {L st M2 M3 ρ rρ z nv} {a t : Addr} (hI : FInv env ext L st fr M2)
    (hρ : M2.loans ρ = some rρ) (haρ : rρ.active = true) (hpρ : rρ.parent = none) (hkρ : rρ.kind = .mut)
    (hwi : Within a rρ.addr) (hz : z < env.N)
    (ht : ∀ b, t.overlap b = true → a.overlap b = true)
    (hM3 : M3 = { M2 with allocs := upd M2.allocs (fr.addr z none).aid (some { live := true, cells := [nv] }) })
    (hpos : ∀ l, HeldIn env L st fr M2 l → NoNew M2 M3 l)
    (hother : ∀ b, t.overlap b = false → cellAt M3 b = cellAt M2 b)
    (hnew : ∀ pi pt w, placeInfo env.adts env.locals { root := z, pf := rρ.addr.fld } = some pi →
      pi.ty.toPointee = some pt → cellAt M2 rρ.addr = some w →
      PtVal env.adts pt w → ∃ w', cellAt M3 rρ.addr = some w' ∧ PtVal env.adts pt w')
    (hval : z ∈ L → (getH st z).init = .yes → ∀ vz, cellAt M2 (fr.addr z none) = some vz →
      ValOK env fr ext M2 (getH st z).set (env.local z).ty vz → ValOK env fr ext M3 (getH st z).set (env.local z).ty nv)
    (htz : z ∈ L → (getH st z).init = .yes → TgtOK env fr ext M3 (getH st z).set (env.local z).ty nv)
    (hsh : ∀ l r, M2.loans l = some r → r.active = true → r.kind = .shr → ∀ w, cellAt M2 r.addr = some w →
      (∃ t fs, w = .con t fs) → cellAt M3 r.addr = some w)
    (htc : ∀ y, y ≠ z → y < env.N → y ∈ L → (getH st y).init = .yes → ∀ v, cellAt M2 (fr.addr y none) = some v →
      ∀ b as a l r, RefLeaf env.adts (env.local y).ty v (.adt b as) a l → M2.loans l = some r →
      r.active = true → r.addr = a → a.aid = (fr.addr z none).aid → DeepOK env fr ext M3 (getH st y).set b as a) :
    FInv env ext L st fr M3 := by
  have hm := hI.mem
  have hz' : z < fr.la.length := by rw [hm.la_len]; exact hz
  have hlo : M3.loans = M2.loans := by rw [hM3]
  have htk : M3.toks = M2.toks := by rw [hM3]
  refine ⟨?_, hI.wf, ?_, ?_⟩
  rotate_right
  · intro y hy hyl hyi v hv b as a' l r hrl hlr hact hra
    have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
    by_cases hyz : y = z
    · subst hyz
      have : cellAt M3 (fr.addr y none) = some nv := by rw [hM3]; exact cellAt_local (by simp; rfl)
      rw [this] at hv; cases hv
      exact htz hyl hyi b as a' l r hrl hlr hact hra
    · have hne : (fr.addr y none).aid ≠ (fr.addr z none).aid := by
        rw [addr_aid hy', addr_aid hz']
        intro h; exact hyz ((List.Nodup.getElem_inj hm.la_nodup).mp h)
      have hcy : cellAt M3 (fr.addr y none) = cellAt M2 (fr.addr y none) := by rw [hM3, cellAt_other hne]
      rw [hcy] at hv
      rw [hlo] at hlr
      by_cases hza : a'.aid = (fr.addr z none).aid
      · exact htc y hyz hy hyl hyi v hv b as a' l r hrl hlr hact hra hza
      · have heq : cellAt M3 a' = cellAt M2 a' := by rw [hM3, cellAt_other hza]
        exact DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
          (fun l r r0 _ h1 h2 _ h3 => by rw [hlo, h3] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
          (fun l r _ _ h1 h2 hk _ w hw hc => hsh l r (by rw [← hlo]; exact h1) h2 hk w hw hc)
          (fun w hw _ => by rw [heq]; exact hw)
          (fun _ _ _ _ _ h hb hw hv' => h ▸ TgtVal_tokmap' hlo (fun l1 hl1 => hpos l1
            ⟨y, hyl, hy, hyi, v, hv, Or.inr ⟨b, as, a', l, r, hrl, hlr, hact, hra, _, _, _, _, hb, hw, hl1⟩⟩) hv') rfl
          (hI.tgt y hy hyl hyi v hv b as a' l r hrl hlr hact hra)
  · rw [hM3]
    refine hm.update hz ?_
    intro l r hl hact hroot haid
    by_cases hll : l = ρ
    · subst hll
      rw [hρ] at hl; cases hl
      obtain ⟨pi, pt, w, hidx, hpi, hpt, hw, hpw⟩ :=
        hm.targets l rρ hρ hact hroot z hz' (by rw [haid, addr_aid hz'])
      obtain ⟨w', hw', hpw'⟩ := hnew pi pt w hpi hpt hw hpw
      exact ⟨pi, pt, w', hidx, hpi, hpt, by rw [← hM3]; exact hw', hpw'⟩
    · have hov : t.overlap r.addr = false := by
        cases h : t.overlap r.addr
        · rfl
        · have h1 := hwi.overlap (ht _ h)
          have := (hm.disj_root ρ l rρ r (Ne.symm hll) hρ hl hpρ hroot haρ hact h1).1
          rw [hkρ] at this; cases this
      obtain ⟨pi2, pt2, w2, hidx, hpi2, hpt2, hw2, hpw2⟩ :=
        hm.targets l r hl hact hroot z hz' (by rw [haid, addr_aid hz'])
      refine ⟨pi2, pt2, w2, hidx, hpi2, hpt2, ?_, hpw2⟩
      rw [← hM3, hother _ hov]; exact hw2
  · intro y hy hyl hyi
    obtain ⟨w, hw, hwok⟩ := hI.held y hy hyl hyi
    have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
    by_cases hyz : y = z
    · subst hyz
      refine ⟨nv, ?_, hval hyl hyi _ hw hwok⟩
      rw [hM3]; exact cellAt_local (by simp; rfl)
    · have hne : (fr.addr y none).aid ≠ (fr.addr z none).aid := by
        rw [addr_aid hy', addr_aid hz']
        intro h; exact hyz ((List.Nodup.getElem_inj hm.la_nodup).mp h)
      refine ⟨w, ?_, ValOK_tokmap' hlo (fun l hl => hpos l ⟨y, hyl, hy, hyi, w, hw, Or.inl hl⟩)
        (fun x _ r h ha => TokKeep.of_eq htk x r h ha) hwok⟩
      rw [hM3, cellAt_other hne]; exact hw

/-! A write that changes one allocation and nothing else. -/

def OnlyAt (aid : Nat) (M2 M3 : Mem) : Prop :=
  (∀ b, b ≠ aid → M3.allocs b = M2.allocs b) ∧ M3.loans = M2.loans ∧ M3.nextA = M2.nextA ∧
    M3.nextL = M2.nextL ∧ M3.toks = M2.toks

/-- A step that changes only one allocation, outside every frame's storage. -/
theorem InvB.onlyAt_off {Fs : List SFrame} {M2 M3 : Mem} {aid : Nat} (h : InvB Fs M2) (hon : OnlyAt aid M2 M3)
    (hoff : ∀ F ∈ Fs, ∀ x, x < F.env.N → (F.fr.addr x none).aid ≠ aid) : InvB Fs M3 :=
  h.step (FramesLE.refl _) (by rw [ActLE, hon.2.1]; exact ActLE.refl _) (fun l _ _ => chainOf_congr hon.2.1 l)
    fun F hF x hx _ _ => by simp only [cellAt, hon.1 _ (hoff F hF x hx)]

theorem Inv.addr_off {stk L st m} (hI : Inv env ext stk L st fr m) {aid : Nat} (hnK : aid ∉ allLa fr stk) :
    ∀ F ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∀ x, x < F.env.N → (F.fr.addr x none).aid ≠ aid := by
  intro F hF x hx he
  apply hnK
  rcases List.mem_cons.mp hF with rfl | hF
  · have hx' : x < fr.la.length := by rw [hI.mem.la_len]; exact hx
    rw [← he, addr_aid hx']; exact List.mem_append_left _ (List.getElem_mem hx')
  · have hx' : x < F.fr.la.length := by rw [(hI.outer F hF).mem.la_len]; exact hx
    rw [← he, addr_aid hx']
    exact List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, List.getElem_mem hx'⟩)

/-- A frame none of whose storage a step changes keeps its invariant. -/
theorem FInv.untouched {L st m m'} (hF : FInv env ext L st fr m)
    (ha : ∀ x (h : x < fr.la.length), m'.allocs fr.la[x] = m.allocs fr.la[x])
    (hlo : m'.loans = m.loans) (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL)
    (htk : m'.toks = m.toks) (hpos : ∀ l, HeldIn env L st fr m l → NoNew m m' l)
    (hfresh : ∀ aid, m'.nextA ≤ aid → m'.allocs aid = none)
    (hsh : ∀ l r, m.loans l = some r → r.active = true → r.kind = .shr → ∀ w, cellAt m r.addr = some w →
      (∃ t fs, w = .con t fs) → cellAt m' r.addr = some w)
    (htc : ∀ x, x < env.N → x ∈ L → (getH st x).init = .yes → ∀ v, cellAt m (fr.addr x none) = some v →
      ∀ b as a l r, RefLeaf env.adts (env.local x).ty v (.adt b as) a l → m.loans l = some r →
      r.active = true → r.addr = a → cellAt m' a = cellAt m a ∨ DeepOK env fr ext m' (getH st x).set b as a) :
    FInv env ext L st fr m' where
  mem := by
    have hm := hF.mem
    refine ⟨hm.la_len, hm.la_nodup, fun x hx => by rw [ha x hx]; exact hm.la_alloc x hx,
      fun x hx => by rw [hA]; exact hm.la_lt x hx, hfresh, fun l hl => by rw [hlo]; exact hm.loans_fresh l (hL ▸ hl),
      hm.loans.congr hlo (by rw [hA]; exact Nat.le_refl _), hm.haid.congr hlo, ?_⟩
    intro l r h hact hroot z hz hza
    rw [hlo] at h
    obtain ⟨pi, pt, v, h1, h2, h3, h5, h6⟩ := hm.targets l r h hact hroot z hz hza
    refine ⟨pi, pt, v, h1, h2, h3, ?_, h6⟩
    rw [← h5]; simp only [cellAt, hza, ha z hz]
  wf := hF.wf
  held := by
    intro x hx hxl hy
    obtain ⟨v, hv, hok⟩ := hF.held x hx hxl hy
    have hx' : x < fr.la.length := by rw [hF.mem.la_len]; exact hx
    refine ⟨v, ?_, ValOK_tokmap' hlo (fun l hl => hpos l ⟨x, hxl, hx, hy, v, hv, Or.inl hl⟩)
      (fun x _ r h ha => TokKeep.of_eq htk x r h ha) hok⟩
    rw [← hv]; simp only [cellAt, Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx',
      Option.getD_some, ha x hx']
  tgt := by
    intro x hx hxl hy v hv b as a l r hrl hlr hact hra
    have hx' : x < fr.la.length := by rw [hF.mem.la_len]; exact hx
    have hc : cellAt m' (fr.addr x none) = cellAt m (fr.addr x none) := by
      simp only [cellAt, Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx',
        Option.getD_some, ha x hx']
    rw [hc] at hv
    rw [hlo] at hlr
    rcases htc x hx hxl hy v hv b as a l r hrl hlr hact hra with heq | h
    · exact DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
        (fun l r r0 _ h1 h2 _ h3 => by rw [hlo, h3] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
        (fun l r _ _ h1 h2 hk _ w hw hc => hsh l r (by rw [← hlo]; exact h1) h2 hk w hw hc)
        (fun w hw _ => by rw [heq]; exact hw)
        (fun _ _ _ _ _ h hb hw hv' => h ▸ TgtVal_tokmap' hlo (fun l1 hl1 => hpos l1
          ⟨x, hxl, hx, hy, v, hv, Or.inr ⟨b, as, a, l, r, hrl, hlr, hact, hra, _, _, _, _, hb, hw, hl1⟩⟩) hv') rfl
        (hF.tgt x hx hxl hy v hv b as a l r hrl hlr hact hra)
    · exact h

theorem flatten_nodup_unique {α β} {f : α → List β} :
    ∀ {l : List α}, (l.map f).flatten.Nodup → ∀ {F G}, F ∈ l → G ∈ l → ∀ {x}, x ∈ f F → x ∈ f G → F = G
  | [], _, _, _, hF, _, _, _, _ => by simp at hF
  | H :: l, hn, F, G, hF, hG, x, hxF, hxG => by
    simp only [List.map_cons, List.flatten_cons] at hn
    have hd := List.nodup_append.mp hn
    have hin : ∀ K ∈ l, x ∈ f K → x ∉ f H := by
      intro K hK hxK hxH
      exact hd.2.2 x hxH x (List.mem_flatten.mpr ⟨f K, List.mem_map.mpr ⟨K, hK, rfl⟩, hxK⟩) rfl
    rcases List.mem_cons.mp hF with hF1 | hF1 <;> rcases List.mem_cons.mp hG with hG1 | hG1
    · rw [hF1, hG1]
    · subst hF1; exact absurd hxF (hin G hG1 hxG)
    · subst hG1; exact absurd hxG (hin F hF1 hxF)
    · exact flatten_nodup_unique hd.2.1 hF1 hG1 hxF hxG

/-- A record is read out of a whole cell. -/
theorem cellAt_con_fld {m : Mem} {b : Addr} {t : Nat} {fs : List LV} (hc : cellAt m b = some (.con t fs)) :
    b.fld = none := by
  obtain ⟨aid, idx, fld⟩ := b
  cases fld with
  | none => rfl
  | some i =>
    simp only [cellAt, Option.bind_eq_bind] at hc
    cases hal : m.allocs aid with
    | none => simp [hal] at hc
    | some al =>
      cases hv : al.cells[idx]? with
      | none => simp [hal, hv] at hc
      | some w => cases w <;> simp [hal, hv] at hc

/-- What a live, initialized local of a frame of `Fs` points at in allocation `aid` is, after a
step, typed in the local's sets. -/
def TgtAt (Fs : List SFrame) (aid : Nat) (M2 M3 : Mem) : Prop :=
  ∀ F ∈ Fs, ∀ y, y < F.env.N → y ∈ F.live → (getH F.st y).init = .yes → ∀ v,
    cellAt M2 (F.fr.addr y none) = some v → ∀ b as a l r, RefLeaf F.env.adts (F.env.local y).ty v (.adt b as) a l →
    M2.loans l = some r → r.active = true → r.addr = a → a.aid = aid →
    DeepOK F.env F.fr F.ext M3 (getH F.st y).set b as a

/-- A whole heap cell holds a number, a node or nothing. -/
theorem HeapCells.cell {K : List Nat} {m : Mem} (h : HeapCells K m) {b : Addr} (hK : b.aid ∉ K)
    (hl : isLive m b.aid = true) (hf : b.fld = none) {v : Val} (hc : cellAt m b = some v) :
    v = .uninit ∨ (∃ n, v = .lf (.int n)) ∨ NodeIn m.toks b.aid v := by
  simp only [cellAt, Option.bind_eq_bind, hf] at hc
  cases hal : m.allocs b.aid with
  | none => simp [hal] at hc
  | some al =>
    cases hv : al.cells[b.idx]? with
    | none => simp [hal, hv] at hc
    | some w =>
      simp [hal, hv] at hc
      subst hc
      exact h b.aid hK hl al hal w (List.mem_of_getElem? hv)

/-- After a write to allocation `aid` that the frames owning it keep their invariant across,
the whole invariant holds. -/
theorem finish_all {stk L st M2 M3} {aid : Nat} (hI : Inv env ext stk L st fr M2)
    (haid : aid < M2.nextA) (hon : OnlyAt aid M2 M3) (htok : TokInv (allLa fr stk) M3)
    (hrefs : RefInv M3)
    (hpos : ∀ F ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∀ l, HeldIn F.env F.live F.st F.fr M2 l → NoNew M2 M3 l)
    (hlv : aid ∉ allLa fr stk → isLive M2 aid = true)
    (htgt : aid ∈ allLa fr stk → TgtAt (⟨env, ext, L, st, fr⟩ :: stk) aid M2 M3)
    (htop : aid ∈ fr.la → FInv env ext L st fr M3)
    (hout : ∀ F ∈ stk, aid ∈ F.fr.la → FInv F.env F.ext F.live F.st F.fr M3) (hhi : HeapInv M3)
    (hw : InvW (⟨env, ext, L, st, fr⟩ :: stk) M3) (hb : InvB (⟨env, ext, L, st, fr⟩ :: stk) M3)
    (hsh : ∀ l r, M2.loans l = some r → r.active = true → r.kind = .shr → ∀ w, cellAt M2 r.addr = some w →
      (∃ t fs, w = .con t fs) → cellAt M3 r.addr = some w) :
    Inv env ext stk L st fr M3 := by
  obtain ⟨ha, hlo, hA, hL, htk⟩ := hon
  have hfresh : ∀ b, M3.nextA ≤ b → M3.allocs b = none := by
    intro b hb
    rw [hA] at hb
    rw [ha b (by omega)]; exact hI.mem.allocs_fresh b hb
  have hun : ∀ (la : List Nat), aid ∉ la → ∀ x (h : x < la.length), M3.allocs la[x] = M2.allocs la[x] :=
    fun la hn x h => ha _ (fun he => hn (he ▸ List.getElem_mem h))
  have htc : ∀ F ∈ (⟨env, ext, L, st, fr⟩ :: stk), ∀ y, y < F.env.N → y ∈ F.live → (getH F.st y).init = .yes →
      ∀ v, cellAt M2 (F.fr.addr y none) = some v → ∀ b as a l r,
      RefLeaf F.env.adts (F.env.local y).ty v (.adt b as) a l → M2.loans l = some r → r.active = true →
      r.addr = a → cellAt M3 a = cellAt M2 a ∨ DeepOK F.env F.fr F.ext M3 (getH F.st y).set b as a := by
    intro F hF y hy hyl hyi v hv b as a l r hrl hlr hact hra
    by_cases h : a.aid = aid
    · by_cases hK : aid ∈ allLa fr stk
      · exact Or.inr (htgt hK F hF y hy hyl hyi v hv b as a l r hrl hlr hact hra h)
      · -- a heap cell holds no record
        exfalso
        have hFI : FInv F.env F.ext F.live F.st F.fr M2 := by
          rcases List.mem_cons.mp hF with rfl | hF
          · exact hI.toFInv
          · exact hI.outer F hF
        obtain ⟨w, hw, hok⟩ := (hFI.tgt y hy hyl hyi v hv b as a l r hrl hlr hact hra).here
        obtain ⟨tg, fs, _, _, _, _, rfl, _⟩ := hok
        rcases hI.tok.heap.cell (h ▸ hK) (h ▸ hlv hK) (cellAt_con_fld hw) hw with h1 | ⟨_, h1⟩ | ⟨⟨_, _, h1, -⟩, -⟩ <;> cases h1
    · exact Or.inl (by simp [cellAt, ha _ h])
  refine Inv.mk ?_ ?_ hI.las hI.ground hI.sground hI.adts htok
    hrefs hhi hw hb hI.outl
  · by_cases h : aid ∈ fr.la
    · exact htop h
    · exact hI.toFInv.untouched (hun _ h) hlo hA hL htk (hpos _ List.mem_cons_self) hfresh hsh
        (htc _ List.mem_cons_self)
  · intro F hF
    by_cases h : aid ∈ F.fr.la
    · exact hout F hF h
    · exact (hI.outer F hF).untouched (hun _ h) hlo hA hL htk (hpos F (List.mem_cons_of_mem _ hF)) hfresh hsh
        (htc F (List.mem_cons_of_mem _ hF))

theorem OnlyAt.of_upd {M2 M3 : Mem} {aid : Nat} {al : Alloc}
    (h : M3 = { M2 with allocs := upd M2.allocs aid (some al) }) : OnlyAt aid M2 M3 := by
  subst h
  exact ⟨fun b hb => by simp [upd, hb], rfl, rfl, rfl, rfl⟩

theorem OnlyAt.cell {M2 M3 : Mem} {aid : Nat} (h : OnlyAt aid M2 M3) {b : Addr} (hb : b.aid ≠ aid) :
    cellAt M3 b = cellAt M2 b := by
  simp [cellAt, h.1 _ hb]

/-- A write to one allocation whose new whole cells hold no `&mut` leaf the old ones did not. -/
theorem InvW.onlyAt {Fs : List SFrame} {M2 M3 : Mem} {aid : Nat} (h : InvW Fs M2) (hon : OnlyAt aid M2 M3)
    (hnew : ∀ b : Addr, b.aid = aid → b.idx = 0 → b.fld = none → ∀ v', cellAt M3 b = some v' →
      ∃ v, cellAt M2 b = some v ∧ ∀ adts X pt a l, MutAt adts X v' pt a l → MutAt adts X v pt a l) :
    InvW Fs M3 := by
  intro H hH x hx hxl hxi v' hv'
  obtain ⟨v, hv, hm⟩ : ∃ v, cellAt M2 (H.fr.addr x none) = some v ∧
      ∀ adts X pt a l, MutAt adts X v' pt a l → MutAt adts X v pt a l := by
    by_cases hb : (H.fr.addr x none).aid = aid
    · exact hnew _ hb rfl rfl v' hv'
    · exact ⟨v', by rw [← hon.cell hb]; exact hv', fun _ _ _ _ _ h => h⟩
  have h1 := (h H hH x hx hxl hxi v hv).step (FramesLE.refl _)
    (fun l r h ha => ⟨r, by rw [← hon.2.1]; exact h, ha, rfl⟩)
  exact fun pt a l r hmut => h1 pt a l r (hm _ _ _ _ _ hmut)

theorem MutAt_set_noref {adts : List AdtDecl} {X : Ty} {t : Nat} {fs : List LV} {j : Nat} {x : LV}
    (hx : ∀ a l, x ≠ .ref a l) {pt : Pointee} {a : Addr} {l : Nat} (h : MutAt adts X (.con t (fs.set j x)) pt a l) :
    MutAt adts X (.con t fs) pt a l := by
  cases X with
  | leaf lf =>
    cases lf with
    | base b => exact h.elim
    | ref kk lt p =>
      cases kk
      · exact h.elim
      · obtain ⟨-, h⟩ := h; cases h
  | adt b as =>
    obtain ⟨tag, fs', d, vr, i, lt, p, hd, hvr, hv, hf, hpt, hfs⟩ := h
    simp only [Val.con.injEq] at hv; obtain ⟨h1, h2⟩ := hv
    subst h2
    refine ⟨tag, fs, d, vr, i, lt, p, hd, hvr, by rw [h1], hf, hpt, ?_⟩
    by_cases hij : j = i
    · subst hij
      simp [List.getElem?_set] at hfs
      exact absurd hfs.2 (hx a l)
    · rwa [List.getElem?_set_ne hij] at hfs

theorem addr_eq {a b : Addr} (h1 : b.aid = a.aid) (h2 : b.idx = a.idx) (h3 : b.fld = a.fld) : b = a := by
  cases a; cases b; simp_all

/-- The frame that owns a reference's target: the running one or a suspended one. -/
theorem target_frame {stk L st m} (hI : Inv env ext stk L st fr m) {a : Addr} {pt : Pointee}
    (hloc : TopLoc env fr a pt ∨ ∃ F ∈ stk, TopLoc F.env F.fr a pt ∧ a.aid ∉ fr.la ∧ F.env.adts = env.adts) :
    ∃ (env' : Env) (ext' : Ext) (L' : List Nat) (st'' : AState) (fr' : Frame),
      TopLoc env' fr' a pt ∧ env'.adts = env.adts ∧ a.aid ∈ allLa fr stk ∧
      ((env' = env ∧ ext' = ext ∧ L' = L ∧ st'' = st ∧ fr' = fr) ∨ (⟨env', ext', L', st'', fr'⟩ : SFrame) ∈ stk) ∧
      (∀ H ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∀ h, h < H.env.N → (H.fr.addr h none).aid = a.aid →
        H.env = env' ∧ H.fr = fr') ∧
      (∀ M, Inv env ext stk L st fr M → FInv env' ext' L' st'' fr' M) ∧
      (∀ M2 M3, Inv env ext stk L st fr M2 → a.aid < M2.nextA → OnlyAt a.aid M2 M3 →
        TokInv (allLa fr stk) M3 → RefInv M3 →
        (∀ F ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∀ l, HeldIn F.env F.live F.st F.fr M2 l → NoNew M2 M3 l) →
        TgtAt (⟨env, ext, L, st, fr⟩ :: stk) a.aid M2 M3 →
        FInv env' ext' L' st'' fr' M3 → HeapInv M3 →
        InvW (⟨env, ext, L, st, fr⟩ :: stk) M3 → InvB (⟨env, ext, L, st, fr⟩ :: stk) M3 →
        (∀ l r, M2.loans l = some r → r.active = true → r.kind = .shr → cellAt M3 r.addr = cellAt M2 r.addr) →
        Inv env ext stk L st fr M3) := by
  rcases hloc with hT | ⟨F, hF, hT, hn, hadts⟩
  · have hmem0 : a.aid ∈ fr.la := by
      obtain ⟨z, -, -, hz, hza, -⟩ := hT
      have hz' : z < fr.la.length := by rw [hI.mem.la_len]; exact hz
      rw [hza, addr_aid hz']; exact List.getElem_mem hz'
    refine ⟨env, ext, L, st, fr, hT, rfl, List.mem_append_left _ hmem0,
      Or.inl ⟨rfl, rfl, rfl, rfl, rfl⟩, ?_, fun M h => h.toFInv, ?_⟩
    · intro H hH h hh he
      rcases List.mem_cons.mp hH with rfl | hH
      · exact ⟨rfl, rfl⟩
      · exfalso
        have hh' : h < H.fr.la.length := by rw [(hI.outer H hH).mem.la_len]; exact hh
        rw [addr_aid hh'] at he
        exact nodup_append_disj hI.las hmem0 (mem_keepLa.mpr ⟨H, hH, he ▸ List.getElem_mem hh'⟩)
    intro M2 M3 hI2 hlt hon htok hrefs hpos htg hF3 hhi hw3 hb3 hsh
    refine finish_all hI2 hlt hon htok hrefs hpos (fun h => absurd (List.mem_append_left _ hmem0) h) (fun _ => htg)
      (fun _ => hF3) ?_ hhi hw3 hb3 (fun l r h1 h2 hk w hw _ => by rw [hsh l r h1 h2 hk]; exact hw)
    intro F hF hin
    exfalso
    obtain ⟨z, -, -, hz, hza, -⟩ := hT
    have hz' : z < fr.la.length := by rw [hI.mem.la_len]; exact hz
    have hmem : a.aid ∈ fr.la := by rw [hza, addr_aid hz']; exact List.getElem_mem hz'
    exact nodup_append_disj hI.las hmem (mem_keepLa.mpr ⟨F, hF, hin⟩)
  · have hmem0 : a.aid ∈ F.fr.la := by
      obtain ⟨z, -, -, hz, hza, -⟩ := hT
      have hz' : z < F.fr.la.length := by rw [(hI.outer F hF).mem.la_len]; exact hz
      rw [hza, addr_aid hz']; exact List.getElem_mem hz'
    refine ⟨F.env, F.ext, F.live, F.st, F.fr, hT, hadts,
      List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, hmem0⟩), Or.inr hF, ?_, fun M h => h.outer F hF, ?_⟩
    · intro H hH h hh he
      rcases List.mem_cons.mp hH with rfl | hH
      · exfalso
        have hh' : h < fr.la.length := by rw [hI.mem.la_len]; exact hh
        rw [addr_aid hh'] at he
        exact hn (he ▸ List.getElem_mem hh')
      · have hh' : h < H.fr.la.length := by rw [(hI.outer H hH).mem.la_len]; exact hh
        rw [addr_aid hh'] at he
        have hnd : ((stk.map fun F => F.fr.la).flatten).Nodup := (List.nodup_append.mp hI.las).2.1
        have := flatten_nodup_unique hnd hH hF (he ▸ List.getElem_mem hh') hmem0
        subst this; exact ⟨rfl, rfl⟩
    intro M2 M3 hI2 hlt hon htok hrefs hpos htg hF3 hhi hw3 hb3 hsh
    refine finish_all hI2 hlt hon htok hrefs hpos (fun h => absurd (List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, hmem0⟩)) h)
      (fun _ => htg) (fun h => absurd h hn) ?_ hhi hw3 hb3 (fun l r h1 h2 hk w hw _ => by rw [hsh l r h1 h2 hk]; exact hw)
    intro G hG hin
    obtain ⟨z, -, -, hz, hza, -⟩ := hT
    have hz' : z < F.fr.la.length := by rw [(hI.outer F hF).mem.la_len]; exact hz
    have hmem : a.aid ∈ F.fr.la := by rw [hza, addr_aid hz']; exact List.getElem_mem hz'
    have hnd : ((stk.map fun F => F.fr.la).flatten).Nodup := (List.nodup_append.mp hI.las).2.1
    have := flatten_nodup_unique hnd hG hF hin hmem
    subst this; exact hF3


theorem ValOK_set_base {m S} {ty : Ty} {i : Nat} {b : Base} {t : Nat} {fs : List LV} {x : LV}
    (hb : b.isToken = false) (hx : BShape b x) (hf : ty.field env.adts i = some (.base b))
    (hv : ValOK env fr ext m S ty (.con t fs)) :
    ValOK env fr ext m S ty (.con t (fs.set i x)) := by
  cases ty with
  | leaf l => simp [Ty.field] at hf
  | adt a args =>
    obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
    obtain ⟨tag, fs', d', vr', h1, h2, h3, h4, h5⟩ := hv
    simp only [Val.con.injEq] at h3
    obtain ⟨rfl, rfl⟩ := h3
    refine ⟨_, fs.set i x, d', vr', h1, h2, rfl, by simp [h4], fun j hj1 hj2 => ?_⟩
    have hj2' : j < fs.length := by simpa using hj2
    by_cases hij : i = j
    · subst hij
      simp only [List.getElem_set_self]
      rw [hd] at h1; cases h1
      rw [hvr] at h2
      have htag : t = 0 := by
        cases t with
        | zero => rfl
        | succ n => simp at h2
      subst htag
      simp at h2; subst h2
      obtain ⟨_, hgi⟩ := List.getElem?_eq_some_iff.mp hg
      rw [hgi, ← hfg]
      exact BaseVal_of_shape hx hb
    · simp only [List.getElem_set_ne hij]
      exact h5 j hj1 hj2'

theorem toPointee_base {f : Leaf} {pt : Pointee} (h : (Ty.leaf f).toPointee = some pt) :
    ∃ b, f = .base b ∧ pt = .base b := by
  cases f with
  | base b => simp [Ty.toPointee] at h; exact ⟨b, rfl, h.symm⟩
  | ref => simp [Ty.toPointee] at h


theorem overlap_false_ovlF {t b : Addr} (h : t.overlap b = false) :
    b.aid = t.aid → b.idx = t.idx → ovlF b.fld t.fld = false := by
  intro h1 h2
  simp only [Addr.overlap, h1, h2, beq_self_eq_true, Bool.true_and] at h
  rw [ovlF_comm]; exact h

theorem cellAt_within_lf {m : Mem} {a b : Addr} {x : LV} {w : Val} (hwi : Within a b)
    (hb : cellAt m b = some (.lf x)) (ha : cellAt m a = some w) : w = .lf x := by
  obtain ⟨e1, e2, e3⟩ := hwi
  rcases e3 with e3 | e3
  · cases hf : a.fld with
    | none =>
      have : a = b := by cases a; cases b; simp_all
      subst this; rw [hb] at ha; exact (Option.some.inj ha).symm
    | some j =>
      exfalso
      simp only [cellAt, Option.bind_eq_bind, e1, e2, e3, hf] at hb ha
      cases hal : m.allocs b.aid <;> simp [hal] at hb ha
      rename_i al
      cases hv : al.cells[b.idx]? <;> simp [hv] at hb ha
      subst hb; simp at ha
  · have : a = b := by cases a; cases b; simp_all
    subst this; rw [hb] at ha; exact (Option.some.inj ha).symm

/-- A place holding a value of a pointee other than `PointsTo` lies inside no token's cell. -/
theorem within_tok {m : Mem} {a b : Addr} {t : Nat} {w : Val} {pt : Pointee} (hwi : Within a b)
    (hb : cellAt m b = some (.lf (.tok t))) (ha : cellAt m a = some w) (hpw : PtVal env.adts pt w)
    (hnpt : ∀ c, pt = .base c → c.isToken = false) : False := by
  have := cellAt_within_lf hwi hb ha
  subst this
  cases pt with
  | base c =>
    obtain ⟨lv, e, h⟩ := hpw; cases e
    rcases BShape.noTok h (hnpt c rfl) with ⟨n, hn⟩ | ⟨n, hn⟩ <;> cases hn
  | adt _ _ => obtain ⟨_, _, _, _, _, _, h3, _⟩ := hpw; cases h3

theorem Pointee.toTy_erase {p q : Pointee} (he : q.erase = p.erase) : q.toTy.erase = p.toTy.erase := by
  cases p <;> cases q <;> simp_all [Pointee.erase, Pointee.toTy, Ty.erase, Leaf.erase]

theorem eq_base_of_erase {p : Pointee} {b : Base} (h : (Pointee.base b).erase = p.erase) : p = .base b := by
  cases p with
  | base c => simp only [Pointee.erase, Pointee.base.injEq] at h; rw [h]
  | adt c cs => simp [Pointee.erase] at h

theorem noTok_erase {p q : Pointee} (he : q.erase = p.erase) :
    q.toTy.hasTok env.adts = p.toTy.hasTok env.adts := by
  cases p <;> cases q <;> simp_all [Pointee.erase, Pointee.toTy, Ty.hasTok]

/-- The pointee of a whole local has a number field where a borrowable place of the field is. -/
theorem field_of_places {adts : List AdtDecl} {locals : List Local} {z i : Nat} {pi' piz : PlaceInfo}
    {pt' q : Pointee} (hpi : placeInfo adts locals { root := z, pf := none } = some pi')
    (hpt' : pi'.ty.toPointee = some pt') (hpz : placeInfo adts locals { root := z, pf := some i } = some piz)
    (hq : piz.ty.toPointee = some q) : ∃ b, pt'.toTy.field adts i = some (.base b) ∧ q = .base b := by
  obtain ⟨loc, hloc, h1⟩ := placeInfo_local hpi
  obtain ⟨loc', hloc', h2⟩ := placeInfo_local hpz
  rw [hloc] at hloc'; cases hloc'
  obtain ⟨-, hty⟩ := h1.resolve_right (by rintro ⟨_, _, h0, _⟩; cases h0)
  obtain ⟨i', f, hi, hfi, hty'⟩ := h2.resolve_left (by rintro ⟨h0, _⟩; cases h0)
  cases hi
  rw [hty'] at hq
  obtain ⟨b, rfl, rfl⟩ := toPointee_base hq
  exact ⟨b, by rw [Ty.toPointee_toTy hpt', hty]; exact hfi, rfl⟩

/-! Writing references through a `&mut`: the written value holds only shared loans, typed in the
holder's sets and moved into the target local's by the holder's `ValW`. -/

theorem WInc.nil {env' : Env} {fr' : Frame} {ext' : Ext} {S' : LSet} : WInc env fr ext [] env' fr' ext' S' :=
  ⟨fun L hL => by simp at hL, fun L hL => by simp at hL⟩

theorem Pointee.erase_subst (p : Pointee) (as1 as2 : List Lt) : (p.subst as2).erase = (p.subst as1).erase := by
  cases p <;> simp [Pointee.subst, Pointee.erase]

/-- A leaf of a record moved to another view and other arguments: each lifetime's witnesses and pins
carried over. -/
theorem LVOK_conv {env2 : Env} {fr2 : Frame} {ext2 : Ext} {m S1 S2} (hadts : env.adts = env2.adts)
    {as1 as2 : List Lt}
    (hmap : ∀ lt : Lt, WInc env fr ext (S1 (lt.subst as1)) env2 fr2 ext2 (S2 (lt.subst as2)))
    {g : Leaf} {v} (hv : LVOK env fr ext m S1 (g.subst as1) v) : LVOK env2 fr2 ext2 m S2 (g.subst as2) v := by
  cases g with
  | base b => exact hv
  | ref k lt p =>
    simp only [Leaf.subst] at hv ⊢
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, htop⟩ := hv
    have hw := hmap lt
    refine ⟨a, l, r, h1, h2, h3, h4, h5, fun d hd => ?_, ?_⟩
    · obtain ⟨rd, hrd, ha, hcov, hpin⟩ := h6 d hd
      refine ⟨rd, hrd, ha, hcov.imp_left fun ⟨L1, k1, a1, pt1, hL1, hw1, hwi, hk1⟩ =>
        let ⟨L1', hL1', hw1'⟩ := hw.1 L1 hL1 k1 a1 pt1 hw1; ⟨L1', k1, a1, pt1, hL1', hw1', hwi, hk1⟩,
        fun q rq hq hrq hmk pos hr => ?_⟩
      obtain ⟨L2, hL2, hpw⟩ := hpin q rq hq hrq hmk pos hr
      exact hw.2 L2 hL2 rq rd pos hpw
    · rcases htop with ⟨L, k', a', pt', hL, hwt, hkk, hsub⟩ | hh
      · obtain ⟨L', hL', hw'⟩ := hw.1 L hL k' a' pt' hwt
        exact Or.inl ⟨L', k', a', pt', hL', hw', hkk, hadts ▸ hsub.erase (Pointee.erase_subst p as1 as2)⟩
      · exact Or.inr (hh.erase (Pointee.erase_subst p as1 as2))

theorem ValOK_conv {env2 : Env} {fr2 : Frame} {ext2 : Ext} {m S1 S2} (hadts : env.adts = env2.adts)
    {b : Nat} {as1 as2 : List Lt}
    (hmap : ∀ lt : Lt, WInc env fr ext (S1 (lt.subst as1)) env2 fr2 ext2 (S2 (lt.subst as2)))
    {v} (hv : ValOK env fr ext m S1 (.adt b as1) v) : ValOK env2 fr2 ext2 m S2 (.adt b as2) v := by
  obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
  exact ⟨tag, fs, d, vr, hadts ▸ h1, h2, h3, h4, fun i hi1 hi2 => LVOK_conv hadts hmap (h5 i hi1 hi2)⟩

theorem PtLV_subst {g : Leaf} {as : List Lt} {x : LV} : PtLV (g.subst as) x ↔ PtLV g x := by
  cases g <;> rfl

theorem PtVal_set {pt : Pointee} {t : Nat} {fs : List LV} {j : Nat} {x : LV} {f : Leaf}
    (hf : pt.toTy.field env.adts j = some f) (hx : PtLV f x)
    (h : PtVal env.adts pt (.con t fs)) : PtVal env.adts pt (.con t (fs.set j x)) := by
  cases pt with
  | base b => obtain ⟨_, e, -⟩ := h; cases e
  | adt a as =>
    obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
    obtain ⟨tag, fs', d', vr', h1, h2, h3, h4, h5⟩ := h
    simp only [Val.con.injEq] at h3
    obtain ⟨rfl, rfl⟩ := h3
    refine ⟨_, fs.set j x, d', vr', h1, h2, rfl, by simp [h4], fun i hi1 hi2 => ?_⟩
    have hi2' : i < fs.length := by simpa using hi2
    by_cases hij : j = i
    · subst hij
      simp only [List.getElem_set_self]
      rw [hd] at h1; cases h1
      rw [hvr] at h2
      have htag : t = 0 := by
        cases t with
        | zero => rfl
        | succ n => simp at h2
      subst htag
      simp at h2; subst h2
      obtain ⟨_, hgi⟩ := List.getElem?_eq_some_iff.mp hg
      rw [hgi]
      subst hfg
      exact PtLV_subst.mp hx
    · simp only [List.getElem_set_ne hij]
      exact h5 i hi1 hi2'

theorem LVOK_ptlv {m S} {f : Leaf} {x : LV} (h : LVOK env fr ext m S f x) : PtLV f x := by
  cases f with
  | base b => exact BaseVal.shape h
  | ref k lt p => obtain ⟨a, l, r, rfl, -⟩ := h; exact ⟨a, l, rfl⟩

theorem ValOK_set_field {m S} {b : Nat} {as : List Lt} {t : Nat} {fs : List LV} {j : Nat} {x : LV}
    (hv : ValOK env fr ext m S (.adt b as) (.con t fs))
    (hx : ∀ d vr g, env.adts[b]? = some d → d.variants[t]? = some vr → vr.fields[j]? = some g →
      LVOK env fr ext m S (g.subst as) x) :
    ValOK env fr ext m S (.adt b as) (.con t (fs.set j x)) := by
  obtain ⟨tag, fs', d, vr, h1, h2, h3, h4, h5⟩ := hv
  simp only [Val.con.injEq] at h3
  obtain ⟨rfl, rfl⟩ := h3
  refine ⟨_, fs.set j x, d, vr, h1, h2, rfl, by simp [h4], fun i hi1 hi2 => ?_⟩
  have hi2' : i < fs.length := by simpa using hi2
  by_cases hij : j = i
  · subst hij
    simp only [List.getElem_set_self]
    exact hx d vr _ h1 h2 (List.getElem?_eq_getElem hi1)
  · simp only [List.getElem_set_ne hij]
    exact h5 i hi1 hi2'

/-- A `&mut` leaf of a record with one field replaced: an old leaf or the new field. -/
theorem MutAt_set {adts : List AdtDecl} {b : Nat} {as : List Lt} {t : Nat} {fs : List LV} {j : Nat} {x : LV}
    {pt : Pointee} {a : Addr} {l : Nat} (h : MutAt adts (.adt b as) (.con t (fs.set j x)) pt a l) :
    MutAt adts (.adt b as) (.con t fs) pt a l ∨
      (x = .ref a l ∧ ∃ d vr lt p, adts[b]? = some d ∧ d.variants[t]? = some vr ∧
        vr.fields[j]? = some (Leaf.ref .mut lt p) ∧ pt = p.subst as) := by
  obtain ⟨tag, fs', d, vr, i, lt, p, hd, hvr, hv, hf, hpt, hfs⟩ := h
  simp only [Val.con.injEq] at hv; obtain ⟨rfl, rfl⟩ := hv
  by_cases hij : j = i
  · subst hij
    rw [List.getElem?_set] at hfs
    simp only [ite_true] at hfs
    split at hfs
    · cases hfs; exact Or.inr ⟨rfl, d, vr, lt, p, hd, hvr, hf, hpt⟩
    · cases hfs
  · rw [List.getElem?_set_ne hij] at hfs
    exact Or.inl ⟨_, fs, d, vr, i, lt, p, hd, hvr, rfl, hf, hpt, hfs⟩

/-- A record's loans after one field is replaced: old ones or the new field's. -/
theorem loans_set {t : Nat} {fs : List LV} {i : Nat} {x : LV} {l : Nat} (h : l ∈ (Val.con t (fs.set i x)).loans) :
    l ∈ (Val.con t fs).loans ∨ l ∈ (Val.lf x).loans := by
  rw [loans_con] at h ⊢
  obtain ⟨y, hy, hyr⟩ := List.mem_filterMap.mp h
  rcases List.mem_or_eq_of_mem_set hy with hy | rfl
  · exact Or.inl (List.mem_filterMap.mpr ⟨y, hy, hyr⟩)
  · exact Or.inr (by rw [loans_lf]; simp [hyr])

/-! A `&mut` leaf on its own, and a write that puts `&mut` leaves into a local. -/

/-- The type of a `&mut` leaf of pointee `pt`; the reference's own lifetime plays no part. -/
def mutTy (pt : Pointee) : Ty := .leaf (.ref .mut .static pt)

theorem ValW.leaf {Fs m S ty v pt a l} (h : ValW Fs m env fr ext S ty v) (hm : MutAt env.adts ty v pt a l) :
    ValW Fs m env fr ext S (mutTy pt) (.lf (.ref a l)) := by
  rintro pt' a' l' r ⟨rfl, e⟩
  cases e; exact h _ _ _ r hm

theorem ValB.leaf {Fs m S ty v pt a l} (h : ValB Fs m env fr ext S ty v) (hm : MutAt env.adts ty v pt a l) :
    ValB Fs m env fr ext S (mutTy pt) (.lf (.ref a l)) := by
  rintro b as a' l' r ⟨rfl, e⟩
  cases e; exact h _ _ _ _ r hm

/-- What a write to allocation `aid` leaves in the local `x` of `H`: each `&mut` leaf of the new
value is an old one or satisfies `N`. -/
def NewLeaves (Fs : List SFrame) (aid : Nat) (M2 M3 : Mem)
    (N : SFrame → Nat → Pointee → Addr → Nat → Prop) : Prop :=
  ∀ H ∈ Fs, ∀ x, x < H.env.N → x ∈ H.live → (getH H.st x).init = .yes → (H.fr.addr x none).aid = aid →
    ∀ v', cellAt M3 (H.fr.addr x none) = some v' → ∃ v, cellAt M2 (H.fr.addr x none) = some v ∧
      ∀ pt a l, MutAt H.env.adts (H.env.local x).ty v' pt a l →
        MutAt H.env.adts (H.env.local x).ty v pt a l ∨ N H x pt a l

theorem NewLeaves.all {Fs : List SFrame} {M2 M3 : Mem} {aid : Nat} {N} (h : NewLeaves Fs aid M2 M3 N)
    (hon : OnlyAt aid M2 M3) {H} (hH : H ∈ Fs) {x} (hx : x < H.env.N) (hxl : x ∈ H.live)
    (hxi : (getH H.st x).init = .yes) {v'} (hv' : cellAt M3 (H.fr.addr x none) = some v') :
    ∃ v, cellAt M2 (H.fr.addr x none) = some v ∧
      ∀ pt a l, MutAt H.env.adts (H.env.local x).ty v' pt a l →
        MutAt H.env.adts (H.env.local x).ty v pt a l ∨ N H x pt a l := by
  by_cases hb : (H.fr.addr x none).aid = aid
  · exact h H hH x hx hxl hxi hb v' hv'
  · exact ⟨v', by rw [← hon.cell hb]; exact hv', fun _ _ _ h => Or.inl h⟩

theorem InvW.put {Fs : List SFrame} {M2 M3 : Mem} {aid : Nat} (h : InvW Fs M2) (hon : OnlyAt aid M2 M3) {N}
    (hnew : NewLeaves Fs aid M2 M3 N)
    (hN : ∀ H ∈ Fs, ∀ x, x ∈ H.live → (getH H.st x).init = .yes → ∀ pt a l, N H x pt a l →
      ValW Fs M2 H.env H.fr H.ext (getH H.st x).set (mutTy pt) (.lf (.ref a l))) : InvW Fs M3 := by
  intro H hH x hx hxl hxi v' hv' pt a l r hmut hr
  obtain ⟨v, hv, hm⟩ := hnew.all hon hH hx hxl hxi hv'
  rw [hon.2.1] at hr
  rcases hm pt a l hmut with h1 | h1
  · exact h H hH x hx hxl hxi v hv pt a l r h1 hr
  · exact hN H hH x hxl hxi pt a l h1 pt a l r ⟨rfl, rfl⟩ hr

/-- `hfree`: no loan a live local or the new leaves hold was taken through a new leaf's loan. -/
theorem InvB.put {Fs : List SFrame} {M2 M3 : Mem} {aid : Nat} (h : InvB Fs M2) (hon : OnlyAt aid M2 M3) {N}
    (hnew : NewLeaves Fs aid M2 M3 N)
    (hN : ∀ H ∈ Fs, ∀ x, x ∈ H.live → (getH H.st x).init = .yes → ∀ pt a l, N H x pt a l →
      ValB Fs M2 H.env H.fr H.ext (getH H.st x).set (mutTy pt) (.lf (.ref a l)))
    (hfree : ∀ G x pt a q, N G x pt a q → ∀ l, q ∈ chainOf M2 l → q ≠ l →
      ((∃ H ∈ Fs, ∃ y, y < H.env.N ∧ y ∈ H.live ∧ (getH H.st y).init = .yes ∧
        ∃ u, cellAt M2 (H.fr.addr y none) = some u ∧ l ∈ u.loans) ∨ ∃ H y pt a, N H y pt a l) → False) :
    InvB Fs M3 := by
  intro H hH x hx hxl hxi v' hv' b as a l r hmut hr ha hra G hG y hy hyl hyi vy' hvy' pt' a' q rq hmq hrq haq
    hraq hq hql
  obtain ⟨v, hv, hm⟩ := hnew.all hon hH hx hxl hxi hv'
  obtain ⟨vy, hvy, hmy⟩ := hnew.all hon hG hy hyl hyi hvy'
  rw [hon.2.1] at hr hrq
  rw [chainOf_congr hon.2.1] at hq
  rcases hmy _ _ _ hmq with hmq | hNq
  · rcases hm _ _ _ hmut with hmut | hNl
    · exact h H hH x hx hxl hxi v hv b as a l r hmut hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq
        hmq hrq haq hraq hq hql
    · exact hN H hH x hxl hxi _ a l hNl b as a l r ⟨rfl, rfl⟩ hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq
        hmq hrq haq hraq hq hql
  · refine (hfree G y _ _ q hNq l hq hql ?_).elim
    rcases hm _ _ _ hmut with hmut | hNl
    · exact Or.inl ⟨H, hH, x, hx, hxl, hxi, v, hv, MutAt_loans hmut⟩
    · exact Or.inr ⟨H, x, _, _, hNl⟩

/-- A `&mut` leaf read in the sets of the local it is written to: the writer's sets for the record's
arguments `as` are in the local's for `zs`, and at the local's invariant slots the other way. -/
theorem leaf_conv {Fs : List SFrame} {m : Mem} {S S' : Lt → LSet} {e2 : Env} {f2 : Frame} {x2 : Ext}
    {as zs : List Lt} {p : Pointee} {a : Addr} {l : Nat} {td : Ty} {w : Val} (hadts : e2.adts = env.adts)
    (hst : ∀ n, n ∉ S' .static)
    (hf : ∀ μ : Lt, WInc env fr ext (S (μ.subst as)) e2 f2 x2 (S' (μ.subst zs)))
    (hb : ∀ i j, zs[i]? = some (.v j) → td.slotInv e2.adts j = true →
      WInc e2 f2 x2 (S' (.v j)) env fr ext (S ((Lt.v i).subst as)))
    (hm : MutAt e2.adts td w (p.subst zs) a l) :
    (ValW Fs m env fr ext S (mutTy (p.subst as)) (.lf (.ref a l)) →
      ValW Fs m e2 f2 x2 S' (mutTy (p.subst zs)) (.lf (.ref a l))) ∧
    (ValB Fs m env fr ext S (mutTy (p.subst as)) (.lf (.ref a l)) →
      ValB Fs m e2 f2 x2 S' (mutTy (p.subst zs)) (.lf (.ref a l))) := by
  have hnil : ∀ T : LSet, WInc e2 f2 x2 (S' .static) env fr ext T := fun T =>
    ⟨fun L hL => absurd hL (hst L), fun L hL => absurd hL (hst L)⟩
  have he : (mutTy (p.subst zs)).erase = (mutTy (p.subst as)).erase := by
    cases p <;> simp [mutTy, Ty.erase, Leaf.erase, Pointee.subst, Pointee.erase]
  have key : ∀ (k : Nat) dl sl, (mutTy (p.subst zs)).lts[k]? = some dl → (mutTy (p.subst as)).lts[k]? = some sl →
      ((mutTy (p.subst zs)).occ e2.adts)[k]? = some (dl, true) →
      WInc e2 f2 x2 (S' dl) env fr ext (S sl) ∧ WInc env fr ext (S sl) e2 f2 x2 (S' dl) := by
    intro k dl sl h1 h2 h3
    cases k with
    | zero => simp [mutTy, Ty.occ] at h3
    | succ i =>
      cases p with
      | base b => simp [mutTy, Pointee.subst, Ty.lts, Leaf.lts, Pointee.lts] at h1
      | adt c ps =>
        simp only [mutTy, Pointee.subst, Ty.lts, Leaf.lts, Pointee.lts, List.getElem?_cons_succ,
          List.getElem?_map] at h1 h2
        cases hμ : ps[i]? with
        | none => simp [hμ] at h1
        | some μ =>
          simp only [hμ, Option.map_some, Option.some.injEq] at h1 h2
          subst h1 h2
          refine ⟨?_, hf μ⟩
          cases μ with
          | static => exact hnil _
          | v n =>
            cases hz : zs[n]? with
            | none =>
              have : (Lt.v n).subst zs = .static := by simp [Lt.subst, List.getD_eq_getElem?_getD, hz]
              rw [this]; exact hnil _
            | some lz =>
              have hlz : (Lt.v n).subst zs = lz := by simp [Lt.subst, List.getD_eq_getElem?_getD, hz]
              rw [hlz]
              cases lz with
              | static => exact hnil _
              | v j =>
                refine hb n j hz (MutAt_slotInv hm (i := i) ?_)
                simp [Pointee.subst, Pointee.lts, hμ, hlz]
  refine ⟨fun h => h.conv (fun _ => True) hadts he (fun _ _ _ _ _ _ _ _ _ _ => trivial)
      (fun k dl sl h1 h2 h3 => ⟨(key k dl sl h1 h2 h3).1, (key k dl sl h1 h2 h3).2.on _⟩) ⟨hnil _, ?_⟩,
    fun h => h.conv hadts he (fun k dl sl h1 h2 h3 => (key k dl sl h1 h2 h3).1) (hnil _)⟩
  exact (hf .static).on _

/-- A `&mut` holder's whole value holds the reference as a `&mut` leaf. -/
theorem holder_mut {m : Mem} {x : Nat} {pf : Option Nat} {l pt} {M S} {v : Val} {a l0}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v] })
    (hv : ValOK env fr ext M S (env.local x).ty v)
    (hty : (pf = none ∧ (env.local x).ty = .leaf (.ref .mut l pt)) ∨
      (∃ i, pf = some i ∧ (env.local x).ty.field env.adts i = some (.ref .mut l pt)))
    (hc : cellAt m (fr.addr x pf) = some (.lf (.ref a l0))) :
    MutAt env.adts (env.local x).ty v pt a l0 := by
  rcases hty with ⟨rfl, hty⟩ | ⟨i, rfl, hf⟩
  · rw [cellAt_local hal, Option.some.injEq] at hc
    subst hc
    rw [hty]; exact ⟨rfl, rfl⟩
  · cases hlt : (env.local x).ty with
    | leaf t => rw [hlt] at hf; simp [Ty.field] at hf
    | adt b args =>
      rw [hlt] at hf hv
      obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
      obtain ⟨tag, fs, d', vr', h1, h2, h3, h4, h5⟩ := hv
      rw [hd] at h1; cases h1
      rw [hvr] at h2
      have htag : tag = 0 := by
        cases tag with
        | zero => rfl
        | succ n => simp at h2
      subst htag
      simp at h2; subst h2; subst h3
      obtain ⟨hi, hgi⟩ := List.getElem?_eq_some_iff.mp hg
      have hif : i < fs.length := h4 ▸ hi
      rw [cellAt_local_fld hal hif, Option.some.injEq, Val.lf.injEq] at hc
      cases g with
      | base bb => simp [Leaf.subst] at hfg
      | ref k' lt' p' =>
        simp only [Leaf.subst, Leaf.ref.injEq] at hfg
        obtain ⟨rfl, -, rfl⟩ := hfg
        exact ⟨0, fs, d, vr, i, lt', p', hd, by simp [hvr], rfl, hg, rfl, by simp [hif, hc]⟩

/-- Every loan on the chain of a `&mut` loan is a `&mut` loan. -/
theorem chain_mut {m : Mem} (ht : LoanTree m) :
    ∀ n l r, m.loans l = some r → r.kind = .mut → ∀ d ∈ chain m n l, ∀ rd, m.loans d = some rd → rd.kind = .mut
  | 0, _, _, _, _, d, hd, _, _ => by simp [chain] at hd
  | n + 1, l, r, hl, hk, d, hd, rd, hrd => by
    simp only [chain, hl] at hd
    rcases List.mem_cons.mp hd with rfl | hd
    · rw [hl] at hrd; cases hrd; exact hk
    · cases hp : r.parent with
      | none => simp [hp] at hd
      | some p =>
        simp only [hp] at hd
        obtain ⟨-, rp, hrp, hkp, -⟩ := (ht.wf l r hl).2 p hp
        exact chain_mut ht n p rp hrp (hkp hk) d hd rd hrd

/-- A loan a write through `l0` leaves active on the written place is on `l0`'s chain. -/
theorem revoke_ovl_chain {m : Mem} {l0 t l r} (h : (revoke m (some l0) t true).loans l = some r)
    (ha : r.active = true) (ho : r.addr.overlap t = true) : l ∈ chainOf m l0 ∧ m.loans l = some r := by
  have hl := revoke_active h ha
  rw [revoke_loans, hl] at h
  simp only [Option.map_some, Option.some.injEq] at h
  split at h
  · rw [← h] at ha; simp at ha
  · rename_i hn
    simp only [revokes, ha, ho, Bool.true_and, Bool.true_or, Bool.not_eq_true',
      List.contains_eq_mem, decide_eq_false_iff_not, Bool.and_eq_false_imp, forall_const] at hn
    exact ⟨Classical.not_not.mp hn, hl⟩

/-- A loan a write through the `&mut` loan `l0` leaves active on the written place is a `&mut`
loan: the write ends every other loan on the place. -/
theorem revoke_ovl_mut {m : Mem} (ht : LoanTree m) {l0 r0 t l r} (h0 : m.loans l0 = some r0)
    (hk0 : r0.kind = .mut) (h : (revoke m (some l0) t true).loans l = some r) (ha : r.active = true)
    (ho : r.addr.overlap t = true) : r.kind = .mut :=
  let ⟨hc, hl⟩ := revoke_ovl_chain h ha ho
  chain_mut ht (l0 + 1) l0 r0 h0 hk0 l hc r hl

/-- `DeepOK` moves to a memory with the same loans, where every active shared loan and the top
keep their cells. -/
theorem DeepOK.move {m m' S} {b : Nat} {as : List Lt} {a : Addr} (hlo : m'.loans = m.loans)
    (hpos : ∀ l, LoanBelow env.adts m b as a l → NoNew m m' l)
    (hsh : ∀ l r, m.loans l = some r → r.active = true → r.kind = .shr → cellAt m' r.addr = cellAt m r.addr)
    (h0 : cellAt m' a = cellAt m a) (h : DeepOK env fr ext m S b as a) : DeepOK env fr ext m' S b as a :=
  DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
    (fun l r r0 _ h1 h2 _ h3 => by rw [hlo, h3] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
    (fun l r _ _ h1 h2 hk _ w hw _ => by rw [hlo] at h1; rw [hsh l r h1 h2 hk]; exact hw)
    (fun w hw _ => by rw [h0]; exact hw)
    (fun _ _ _ _ _ h hb hw hv => h ▸ TgtVal_tokmap' hlo (fun l1 hl1 => hpos l1 ⟨_, _, _, _, hb, hw, hl1⟩) hv) rfl h

/-- `DeepOK` where the top cell changes to a value whose references the old one held. -/
theorem DeepOK.retop {m m' S} {b : Nat} {as : List Lt} {a : Addr} {w' : Val} (hlo : m'.loans = m.loans)
    (hpos : ∀ l, LoanBelow env.adts m b as a l → NoNew m m' l)
    (hsh : ∀ l r, m.loans l = some r → r.active = true → r.kind = .shr → cellAt m' r.addr = cellAt m r.addr)
    (hw' : cellAt m' a = some w') (hv' : TgtVal env fr ext m' S b as w')
    (hsub : ∀ pt a2 l2, RefLeaf env.adts (.adt b as) w' pt a2 l2 →
      (∃ w, cellAt m a = some w ∧ RefLeaf env.adts (.adt b as) w pt a2 l2) ∨
      ∀ b1 as1 r, pt = .adt b1 as1 → m'.loans l2 = some r → r.active = true → r.addr = a2 →
        DeepOK env fr ext m' S b1 as1 a2)
    (h : DeepOK env fr ext m S b as a) : DeepOK env fr ext m' S b as a :=
  DeepOK.intro hw' hv' fun _ _ _ ⟨l, r, hrl, hr, hact, hra, hk⟩ => by
    rcases hsub _ _ _ hrl with ⟨w, hw, hrl0⟩ | hn
    · rw [hlo] at hr
      exact DeepOK.move hlo (fun l1 ⟨b2, as2, a2, w2, hb, hw2, hl1⟩ => hpos l1
          ⟨b2, as2, a2, w2, (Below.hop .refl hw ⟨l, r, hrl0, hr, hact, hra, hk⟩).trans hb, hw2, hl1⟩) hsh
        (by rw [← hra]; exact hsh l r hr hact hk) (h.next hw ⟨l, r, hrl0, hr, hact, hra, hk⟩)
    · exact hn _ _ r rfl hr hact hra

/-- A value's target typing moves to a memory with the same loans and the targets' cells,
where every active shared loan keeps its cell. -/
theorem TgtOK.move {m m' S} {ty : Ty} {v : Val} (h : TgtOK env fr ext m S ty v) (hlo : m'.loans = m.loans)
    (hpos : ∀ l, TgtLoan env.adts m ty v l → NoNew m m' l)
    (hsh : ∀ l r, m.loans l = some r → r.active = true → r.kind = .shr → cellAt m' r.addr = cellAt m r.addr)
    (hc : ∀ b as a l r, RefLeaf env.adts ty v (.adt b as) a l → m.loans l = some r → r.active = true →
      r.addr = a → cellAt m' a = cellAt m a) : TgtOK env fr ext m' S ty v := by
  intro b as a l r hrl hlr hact hra
  rw [hlo] at hlr
  exact DeepOK.move hlo (fun l1 hl1 => hpos l1 ⟨b, as, a, l, r, hrl, hlr, hact, hra, hl1⟩) hsh
    (hc b as a l r hrl hlr hact hra) (h b as a l r hrl hlr hact hra)

/-- `DeepOK` read in other sets, through an inclusion of every lifetime's sets. -/
theorem DeepOK_conv {env2 : Env} {fr2 : Frame} {ext2 : Ext} {m S1 S2} (hadts : env.adts = env2.adts)
    {as1 as2 : List Lt}
    (hmap : ∀ lt : Lt, WInc env fr ext (S1 (lt.subst as1)) env2 fr2 ext2 (S2 (lt.subst as2)))
    {b : Nat} {ps : List Lt} {a : Addr} (h : DeepOK env fr ext m S1 b (ps.map (Lt.subst as1)) a) :
    DeepOK env2 fr2 ext2 m S2 b (ps.map (Lt.subst as2)) a := by
  refine DeepOK.imp (fun das sas => ∃ qs : List Lt, das = qs.map (Lt.subst as2) ∧ sas = qs.map (Lt.subst as1))
    (fun das sas qs ⟨q0, h1, h2⟩ => ⟨qs.map (Lt.subst q0), by
      subst h1; simp only [List.map_map]; congr 1; funext x; simp [Function.comp, Lt.subst_subst], by
      subst h2; simp only [List.map_map]; congr 1; funext x; simp [Function.comp, Lt.subst_subst]⟩)
    hadts.symm (fun l r r0 _ h1 h2 _ h3 => by rw [h3] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
    (fun _ _ _ _ _ _ _ _ _ hw _ => hw) (fun _ hw _ => hw)
    (fun _ das sas _ _ ⟨qs, hd, hs⟩ _ _ hv => ?_) ⟨ps, rfl, rfl⟩ h
  subst hd hs
  refine TgtVal.imp hadts.symm (fun f lv _ h => LVOK_conv hadts (fun μ => ?_) h) hv
  rw [← Lt.subst_subst, ← Lt.subst_subst]; exact hmap _

/-- `ValOK_conv` for what the references of a record point at. -/
theorem TgtOK_conv {env2 : Env} {fr2 : Frame} {ext2 : Ext} {m S1 S2} (hadts : env.adts = env2.adts)
    {c : Nat} {as1 as2 : List Lt}
    (hmap : ∀ lt : Lt, WInc env fr ext (S1 (lt.subst as1)) env2 fr2 ext2 (S2 (lt.subst as2)))
    {v} (h : TgtOK env fr ext m S1 (.adt c as1) v) : TgtOK env2 fr2 ext2 m S2 (.adt c as2) v := by
  intro b as a l r hrl hlr hact hra
  obtain ⟨tag, fs, d, vr, i, k, lt, p, hd, hvr, hv, hfi, hpt, hfs⟩ := hrl
  cases p with
  | base _ => simp [Pointee.subst] at hpt
  | adt b' ps =>
    simp only [Pointee.subst, Pointee.adt.injEq] at hpt
    obtain ⟨rfl, rfl⟩ := hpt
    exact DeepOK_conv hadts hmap (h b (ps.map (Lt.subst as1)) a l r
      ⟨tag, fs, d, vr, i, k, lt, .adt b ps, by rw [hadts]; exact hd, hvr, hv, hfi, rfl, hfs⟩ hlr hact hra)

/-- Two leaves of one base type that is not a token: numbers alike or addresses alike. -/
def NumLV (y x : LV) : Prop := (∃ n k, y = .int n ∧ x = .int k) ∨ (∃ a a', y = .raw a ∧ x = .raw a')

theorem BShape.numLV {c : Base} {x y : LV} (hc : c.isToken = false) (hy : BShape c y) (hx : BShape c x) :
    NumLV y x := by
  cases c <;> simp [Base.isToken] at hc
  · obtain ⟨n, rfl⟩ := hy; obtain ⟨k, rfl⟩ := hx; exact Or.inl ⟨n, k, rfl, rfl⟩
  · obtain ⟨n, rfl⟩ := hy; obtain ⟨k, rfl⟩ := hx; exact Or.inr ⟨n, k, rfl, rfl⟩

theorem LVOK_numLV {m S} {g : Leaf} {x y : LV} (h : LVOK env fr ext m S g y) (hn : NumLV y x) :
    LVOK env fr ext m S g x := by
  rcases hn with ⟨n, k, rfl, rfl⟩ | ⟨a, a', rfl, rfl⟩ <;>
  cases g with
  | base bb => cases bb <;> simp_all [LVOK, BaseVal, TokVal]
  | ref => simp [LVOK] at h

/-- Setting a number or address field that held one of its kind keeps a record's typing. -/
theorem ValOK_set_num {m S} {b : Nat} {as : List Lt} {t : Nat} {fs : List LV} {i : Nat} {y x : LV}
    (hv : ValOK env fr ext m S (.adt b as) (.con t fs)) (hi : fs[i]? = some y) (hn : NumLV y x) :
    ValOK env fr ext m S (.adt b as) (.con t (fs.set i x)) := by
  refine ValOK_set_field hv fun d vr g hd hvr hg => ?_
  obtain ⟨tag, fs', d', vr', h1, h2, h3, h4, h5⟩ := hv
  simp only [Val.con.injEq] at h3
  obtain ⟨rfl, rfl⟩ := h3
  rw [hd] at h1; cases h1
  rw [hvr] at h2; cases h2
  obtain ⟨hi1, hgi⟩ := List.getElem?_eq_some_iff.mp hg
  obtain ⟨hi2, hfi⟩ := List.getElem?_eq_some_iff.mp hi
  have := h5 i hi1 hi2
  rw [hgi, hfi] at this
  exact LVOK_numLV this hn

theorem TgtVal_set_field {m S} {b : Nat} {as : List Lt} {t : Nat} {fs : List LV} {j : Nat} {x : LV}
    (hv : TgtVal env fr ext m S b as (.con t fs))
    (hx : ∀ d vr g, env.adts[b]? = some d → d.variants[t]? = some vr → vr.fields[j]? = some g →
      (g.hasTok = true ∧ ∃ tk, x = .tok tk) ∨ LVOK env fr ext m S (g.subst as) x) :
    TgtVal env fr ext m S b as (.con t (fs.set j x)) := by
  obtain ⟨tag, fs', d, vr, h1, h2, h3, h4, h5⟩ := hv
  simp only [Val.con.injEq] at h3
  obtain ⟨rfl, rfl⟩ := h3
  refine ⟨_, fs.set j x, d, vr, h1, h2, rfl, by simp [h4], fun i hi1 hi2 => ?_⟩
  have hi2' : i < fs.length := by simpa using hi2
  by_cases hij : j = i
  · subst hij
    simp only [List.getElem_set_self]
    exact hx d vr _ h1 h2 (List.getElem?_eq_getElem hi1)
  · simp only [List.getElem_set_ne hij]
    exact h5 i hi1 hi2'

theorem TgtVal_set_num {m S} {b : Nat} {as : List Lt} {t : Nat} {fs : List LV} {i : Nat} {y x : LV}
    (hv : TgtVal env fr ext m S b as (.con t fs)) (hi : fs[i]? = some y) (hn : NumLV y x) :
    TgtVal env fr ext m S b as (.con t (fs.set i x)) := by
  refine TgtVal_set_field hv fun d vr g hd hvr hg => ?_
  obtain ⟨tag, fs', d', vr', h1, h2, h3, h4, h5⟩ := hv
  simp only [Val.con.injEq] at h3
  obtain ⟨rfl, rfl⟩ := h3
  rw [hd] at h1; cases h1
  rw [hvr] at h2; cases h2
  obtain ⟨hi1, hgi⟩ := List.getElem?_eq_some_iff.mp hg
  obtain ⟨hi2, hfi⟩ := List.getElem?_eq_some_iff.mp hi
  rcases h5 i hi1 hi2 with ⟨-, tk, e⟩ | this
  · rw [hfi] at e; subst e
    rcases hn with ⟨_, _, e, -⟩ | ⟨_, _, e, -⟩ <;> cases e
  · rw [hgi, hfi] at this
    exact Or.inr (LVOK_numLV this hn)

/-- A reference leaf of a record with one field replaced: the new field or an old leaf. -/
theorem RefLeaf_set {adts : List AdtDecl} {c : Nat} {as : List Lt} {t j : Nat} {fs : List LV} {x : LV}
    {pt : Pointee} {a : Addr} {l : Nat} (h : RefLeaf adts (.adt c as) (.con t (fs.set j x)) pt a l) :
    RefLeaf adts (.adt c as) (.con t fs) pt a l ∨
      (x = .ref a l ∧ ∃ d vr k lt p, adts[c]? = some d ∧ d.variants[t]? = some vr ∧
        vr.fields[j]? = some (Leaf.ref k lt p) ∧ pt = p.subst as) := by
  obtain ⟨tag, fs', d, vr, i, k, lt, p, hd, hvr, hv, hfi, hpt, hfs⟩ := h
  simp only [Val.con.injEq] at hv
  obtain ⟨rfl, rfl⟩ := hv
  by_cases hij : j = i
  · subst hij
    rw [List.getElem?_set] at hfs
    simp only [ite_true] at hfs
    split at hfs
    · cases hfs; exact Or.inr ⟨rfl, d, vr, k, lt, p, hd, hvr, hfi, hpt⟩
    · cases hfs
  · rw [List.getElem?_set_ne hij] at hfs
    exact Or.inl ⟨_, fs, d, vr, i, k, lt, p, hd, hvr, rfl, hfi, hpt, hfs⟩

/-- A record read out of a one-cell allocation is the whole cell. -/
theorem cellAt_whole {m : Mem} {b : Addr} {live : Bool} {u w : Val} {tag : Nat} {fs : List LV}
    (hal : m.allocs b.aid = some { live, cells := [u] }) (hw : cellAt m b = some w) (hc : w = .con tag fs) :
    b = { aid := b.aid, idx := 0, fld := none } ∧ w = u := by
  obtain ⟨aid, idx, fld⟩ := b
  simp only at hal
  cases idx with
  | succ n => simp [cellAt, hal] at hw
  | zero =>
    cases fld with
    | none => simp [cellAt, hal] at hw; exact ⟨rfl, hw.symm⟩
    | some i => subst hc; cases u <;> simp [cellAt, hal] at hw

/-- A reference leaf of a typed value under a `&mut` loan is a `&mut` leaf. -/
theorem RefLeaf_mut {m S} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat} {r : LoanR}
    (h : RefLeaf env.adts ty v pt a l) (hv : ValOK env fr ext m S ty v) (hl : m.loans l = some r)
    (hk : r.kind = .mut) : MutAt env.adts ty v pt a l := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h.elim
    | ref k lt p =>
      obtain ⟨rfl, rfl⟩ := h
      obtain ⟨lv, hlv, a1, l1, r1, h1, h2, -, h3, -⟩ := hv
      cases hlv; cases h1
      rw [hl] at h2; cases h2
      rw [hk] at h3; subst h3
      exact ⟨rfl, rfl⟩
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, k, lt, p, hd, hvr, rfl, hf, rfl, hfs⟩ := h
    obtain ⟨tag', fs', d', vr', h1, h2, h3, h4, h5⟩ := hv
    cases h3
    rw [hd] at h1; cases h1
    rw [hvr] at h2; cases h2
    obtain ⟨hi, hfi⟩ := List.getElem?_eq_some_iff.mp hf
    obtain ⟨hi', hfi'⟩ := List.getElem?_eq_some_iff.mp hfs
    have hlv := h5 i hi hi'
    rw [hfi, hfi'] at hlv
    obtain ⟨a1, l1, r1, e1, e2, -, e3, -⟩ := hlv
    cases e1
    rw [hl] at e2; cases e2
    rw [hk] at e3; subst e3
    exact ⟨tag, fs, d, vr, i, lt, p, hd, hvr, rfl, hf, rfl, hfs⟩

/-- Two leaves of a local's value under one `&mut` loan are one leaf. -/
theorem RefLeaf_MutAt_eq {m : Mem} (hr : RefInv m) {x : Nat} {v : Val} {adts : List AdtDecl} {ty : Ty}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v] }) {pt pt' : Pointee} {a a' : Addr}
    {l : Nat} (hml : MutL m l) (h1 : RefLeaf adts ty v pt' a' l) (h2 : MutAt adts ty v pt a l) : pt' = pt := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h1.elim
    | ref k lt p =>
      cases k
      · exact h2.elim
      · obtain ⟨rfl, -⟩ := h1; obtain ⟨rfl, -⟩ := h2; rfl
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, k, lt, p, hd, hvr, rfl, hf, rfl, hfs⟩ := h1
    obtain ⟨tag', fs', d', vr', j, lt', p', hd', hvr', h3, hf', rfl, hfs'⟩ := h2
    cases h3
    rw [hd] at hd'; cases hd'
    rw [hvr] at hvr'; cases hvr'
    have hra : ∀ k (hk : k < fs.length) c, fs[k] = .ref c l → RefAt m (fr.addr x (some k)) l :=
      fun k hk c hfk => ⟨by rw [addr_aid_pf (pf' := none)]; simp [isLive, hal], c,
        by rw [cellAt_local_fld hal hk, hfk]⟩
    obtain ⟨hi, hfi⟩ := List.getElem?_eq_some_iff.mp hfs
    obtain ⟨hj, hfj⟩ := List.getElem?_eq_some_iff.mp hfs'
    have hij := hr.uniq _ _ l (hra i hi _ hfi) (hra j hj _ hfj) hml
    have hij' : i = j := by simpa [Frame.addr] using hij
    subst hij'
    rw [hf] at hf'; cases hf'; rfl

/-- A write through a `&mut`. -/
theorem write_deref_sound {P n after st st' m p o}
    (hI : Inv env ext stk (lunion (lunion after [p.root]) o.uses) st fr m) (hp : p.root < env.N)
    (hok : opOK env.N o = true)
    (hd : p.deref = true) (hc : checkWrite env st after p o = .ok st') :
    Safe (exec P (n + 1) fr m (.write p o)) fun r => r.2.2 = .normal ∧ Inv env ext stk after st' r.1 r.2.1 := by
  obtain ⟨hinit, pi, hpi, av, he, ⟨cs, hcs, hsubc, hsupc⟩, hinit1, hdk, hacc, hnt⟩ := checkWrite_deref hc hd
  clear hc
  rw [exec_write]
  refine Safe.bind (evalOperand_sound hI (fun y hy => hy) (fun y hy => by simp [hy]) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, hS, hsame, hk1, htk1, -, hun, -, hvw, htv, hvE, -, -, hvb, -⟩
  simp only at hI1 hv hk1 hun hvw htv hvE hvb ⊢
  obtain ⟨hera, -⟩ := contribs_mem hcs
  obtain ⟨loc, k, l, pt, hloc, hty, hdk', hdl, hqf⟩ := placeInfo_deref hpi hd
  rw [hdk] at hdk'; cases hdk'
  rw [← local_eq hloc] at hty
  have hm1 := hI1.mem
  have hrl : p.root ∈ lunion (lunion after [p.root]) o.uses := by simp
  obtain ⟨v0, hv0, hv0ok⟩ := hI1.held p.root hp hrl hinit1
  obtain ⟨v1, hal⟩ := local_alloc hm1 hp
  rw [cellAt_local hal, Option.some.injEq] at hv0
  subst hv0
  obtain ⟨a, l0, hcell, hlv⟩ := holder_cell hal hv0ok hty
  have hSr := sitesIn_holder (st := st') hrl
  have hkh := keep_holder (ext := ext) hm1 hd hp hacc
  obtain ⟨M1, hM1def⟩ : ∃ M1, M1 = revoke m1 none (fr.addr p.root p.pf) false := ⟨_, rfl⟩
  rw [← hM1def] at hkh
  have hI2 : Inv env ext stk (lunion (lunion after [p.root]) o.uses) st' fr M1 :=
    hI1.access (fun x hx => hx) (by rw [hM1def]; rfl) (by rw [hM1def]; rfl) (by rw [hM1def]; rfl)
      (by rw [hM1def]; exact deact_revoke _ _ _ _) hkh
      (by rw [hM1def]; exact frozen_owner hI1.las hm1 hp p.pf false) (by rw [hM1def]; rfl)
  have hlv1 := LVOK_keep hm1.loans hkh hSr hlv (TokKeep.of_eq (by rw [hM1def]; rfl))
  obtain ⟨r0, w, h0, ha0, hk0, hadr, hch0, hw, hpw, hlive0, hloc⟩ := ref_target hI2 hlv1
  have hM1 := hI2.mem
  have hafter : ∀ y ∈ after, y ∈ lunion (lunion after [p.root]) o.uses := by
    intro y hy; simp [hy]
  have hread1 : readCell M1 (fr.addr p.root p.pf) = .ok (.lf (.ref a l0)) :=
    readCell_ok (by rw [hM1def, cellAt_revoke]; exact hcell) (by simp)
  have hhold : holderRef fr m1 p = .ok (M1, a, l0) := by
    simp only [holderRef, ← hM1def, hread1, res_bind_ok]
  have huse : useRef M1 a l0 = .ok () := useRef_ok hch0.valid hlive0
  have hpos : RefAt M1 (fr.addr p.root p.pf) l0 :=
    ⟨by rw [hM1def, isLive_revoke, addr_aid_pf (pf' := none)]; simp [isLive, hal], a,
      by rw [hM1def, cellAt_revoke]; exact hcell⟩
  simp only [writePlace, hd, ite_true, hhold, res_bind_ok, huse, h0, hk0]
  have htgt : ∀ (t : Addr), (t = a ∨ ∃ j, a.fld = none ∧ t = { a with fld := some j }) →
      ∀ b, t.overlap b = true → a.overlap b = true := by
    intro t ht b hb
    rcases ht with rfl | ⟨j, hf, rfl⟩
    · exact hb
    · simp only [Addr.overlap, Bool.and_eq_true] at hb ⊢
      exact ⟨hb.1, by simp [ovlF, hf]⟩
  simp only [show (RK.mut == RK.shr) = false from rfl, Bool.false_eq_true, ite_false]
  have hPv : ∀ pt', pt'.toTy.erase = pi.ty.erase → PtVal env.adts pt' v :=
    fun pt' he' => PtVal_of_erase (by simp [AV.set]) (he'.trans hera) hv
  -- the value written, typed in the holder's sets
  have hvH : ValOK env fr ext m1 (getH st' p.root).set pi.ty v := by
    refine ValOK_transfer (by simp [AV.set]) hera ?_ hv
    intro dl sl hds L hL
    have := List.all_eq_true.mp hsubc _ ((contribs_mem hcs).2 dl sl hds)
    exact LSet.sub_iff.mp this L hL
  have hvH1 : ValOK env fr ext M1 (getH st' p.root).set pi.ty v := ValOK_keep hm1.loans hkh hSr hvH (TokKeep.of_eq (by rw [hM1def]; rfl))
  have hvH2 : ∀ t, refTarget r0.addr p.qf = .ok t →
      ValOK env fr ext (revoke M1 (some l0) t true) (getH st' p.root).set pi.ty v := fun t hrt =>
    ValOK_keep hM1.loans (keep_deref (ext := ext) (t := t) (w := true) hM1 hd hp (by simp) hacc h0 hch0.valid
      (fun _ => hk0) hpos hrt) hSr hvH1
  have htvH2 : ∀ t, refTarget r0.addr p.qf = .ok t →
      TgtOK env fr ext (revoke M1 (some l0) t true) (getH st' p.root).set pi.ty v := by
    intro t hrt
    have htvH : TgtOK env fr ext m1 (getH st' p.root).set pi.ty v := by
      refine TgtOK_transfer (by simp [AV.set]) hera ?_ htv
      intro dl sl hds L hL
      have := List.all_eq_true.mp hsubc _ ((contribs_mem hcs).2 dl sl hds)
      exact LSet.sub_iff.mp this L hL
    have h1 : TgtOK env fr ext M1 (getH st' p.root).set pi.ty v :=
      htvH.keep hm1.loans (by rw [hM1def]; exact deact_revoke _ _ _ _) hkh hSr
        (fun _ _ _ _ => by rw [hM1def, cellAt_revoke]) (TokKeep.of_eq (by rw [hM1def]; rfl))
    exact h1.keep hM1.loans (deact_revoke _ _ _ _)
      (keep_deref (ext := ext) (t := t) (w := true) hM1 hd hp (by simp) hacc h0 hch0.valid
        (fun _ => hk0) hpos hrt) hSr (fun _ _ _ _ => cellAt_revoke _ _ _ _ _) (TokKeep.of_eq rfl)
  -- `Cl l`: no loan of `l`'s chain was taken through a `&mut` loan of the value written
  let Cl : Nat → Prop := fun l => ∀ q ∈ mutLoans m1 [v], NoEdge m1 (· = l) q
  have hClv : ∀ l ∈ v.loans, Cl l := fun l hl q hq => (hun.self q hq).mono fun l' h => by
    subst h; simpa using hl
  have hClH : ∀ l, HeldIn env (lunion (lunion after [p.root]) o.uses) st' fr m1 l → Cl l :=
    fun l hl q hq => (hun.held q hq).mono fun l' h => by subst h; exact hl
  have hd12 : Deact m1.loans M1.loans := by rw [hM1def]; exact deact_revoke _ _ _ _
  have hd13 : ∀ t, Deact m1.loans (revoke M1 (some l0) t true).loans := fun t => hd12.trans (deact_revoke _ _ _ _)
  have hcell13 : ∀ t b, cellAt (revoke M1 (some l0) t true) b = cellAt m1 b := fun t b => by
    rw [cellAt_revoke, hM1def, cellAt_revoke]
  have hClF : ∀ t, ∀ F ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame), ∀ l,
      HeldIn F.env F.live F.st F.fr (revoke M1 (some l0) t true) l → Cl l := by
    intro t F hF l hl
    have hl1 := HeldIn.of_cells (hcell13 t) (hd13 t) hl
    rcases List.mem_cons.mp hF with rfl | hF
    · obtain ⟨y, hy, h⟩ := hl1
      exact hClH l ⟨y, hafter y hy, h⟩
    · exact fun q hq => (hun.outer F hF q hq).mono fun l' h => by subst h; exact hl1
  have hClT : ∀ t l, TgtLoan env.adts (revoke M1 (some l0) t true) pi.ty v l → Cl l := by
    intro t l hl q hq
    have hl1 := hl.back (hd13 t) fun _ _ _ _ => hcell13 t _
    obtain ⟨b, as, a1, l1, r1, hrl1, h1, h2, h3, h4⟩ := hl1
    obtain ⟨as2, hrl2, -⟩ := RefLeaf_transfer hrl1 hera
    exact (hvE q hq).mono fun l' h => by subst h; exact ⟨b, as2, a1, l1, r1, hrl2, h1, h2, h3, h4.args as2⟩
  have hClc : ∀ t l q, Cl l → q ∈ mutLoans m1 [v] → q ∈ chainOf (revoke M1 (some l0) t true) l → q ≠ l → False := by
    intro t l q hl hq hqc hql
    rw [chainOf_deact (hd13 t)] at hqc
    obtain ⟨e, he, re, hre, hpe⟩ := chainOf_edge hm1.loans l q hqc (Ne.symm hql)
    exact hl q hq l rfl e he re hre hpe
  have hmutv : ∀ t q, q ∈ v.loans → MutL (revoke M1 (some l0) t true) q → q ∈ mutLoans m1 [v] := fun t q hq hm =>
    mem_mutLoans_one.mpr ⟨hq, MutL.of_deact (hd13 t) hm⟩
  -- a write of the value gives no `&mut` parent of such a chain a new holder
  have hNN : ∀ (t : Addr) {M3 : Mem}, setCell (revoke M1 (some l0) t true) t v = some M3 → ∀ l, Cl l →
      NoNew (revoke M1 (some l0) t true) M3 l := by
    intro t M3 hs l hl e he re q hre hpe hmq pos hr
    rcases RefAt_setCell hs hr with ⟨h, -⟩ | ⟨-, -, hin⟩
    · exact h
    · exfalso
      rw [chainOf_deact (hd13 t)] at he
      obtain ⟨r1, h1, -, -, hp1, -⟩ := (hd13 t).1 e re hre
      exact hl q (hmutv t q hin.mem hmq) l rfl e he r1 h1 (hp1 ▸ hpe)
  have hrefs3 : ∀ (t : Addr) {M3 : Mem}, setCell (revoke M1 (some l0) t true) t v = some M3 → RefInv M3 := by
    intro t M3 hs
    have h2 : RefInv (revoke M1 (some l0) t true) := hI2.refs.revoke
    refine h2.setCell hs ?_ ?_ ?_ ?_
    · intro q hq
      obtain ⟨lt, hc⟩ := hv.chain hq
      obtain ⟨rd, hrd, -⟩ := hc q (mem_chainOf_self m1 q)
      exact (hd13 t).2 q rd hrd
    · intro q hq hmq pos hr
      refine hun.free q (hmutv t q hq hmq) pos ?_
      have := RefAt_revoke.mp hr
      rw [hM1def] at this; exact RefAt_revoke.mp this
    · have := hun.nodup
      rw [isMutB_revoke, hM1def, isMutB_revoke]
      simpa [mutLoans] using this
    · intro q hq hmq hk
      exact hun.heap q (hmutv t q hq hmq) (hk.deact (hd13 t))
  -- a loan of the value written that a write leaves active is off the written place
  have hoffv : ∀ t, refTarget r0.addr p.qf = .ok t → ∀ l r, l ∈ v.loans →
      (revoke M1 (some l0) t true).loans l = some r → r.active = true → r.addr.overlap t = false := by
    intro t hrt l r hl hr ha
    cases ho : r.addr.overlap t
    · rfl
    · exfalso
      have hkm := revoke_ovl_mut hM1.loans h0 hk0 hr ha ho
      have hlm := hmutv t l hl ⟨r, hr, hkm⟩
      have hlc := (revoke_ovl_chain hr ha ho).1
      by_cases hl0 : l = l0
      · subst hl0
        refine hun.free l hlm (fr.addr p.root p.pf) ?_
        rw [hM1def] at hpos; exact RefAt_revoke.mp hpos
      · refine hClc t l0 l (hClH l0 ⟨p.root, hrl, hp, hinit1, _, cellAt_local hal, Or.inl ?_⟩) hlm
          (by rw [chainOf_revoke]; exact hlc) hl0
        exact MutAt_loans (holder_mut hal hv0ok hty hcell)
  -- a write at `t` leaves every cell an active shared loan points at
  have hshK : ∀ (t : Addr) {M3 : Mem} (w : Val), setCell (revoke M1 (some l0) t true) t w = some M3 →
      ∀ l r, (revoke M1 (some l0) t true).loans l = some r → r.active = true → r.kind = .shr →
        cellAt M3 r.addr = cellAt (revoke M1 (some l0) t true) r.addr := by
    intro t M3 w hs l r hr ha hk
    cases ho : r.addr.overlap t
    · exact cellAt_setCell_other hs (overlap_false_ovlF (by rw [overlap_comm]; exact ho))
    · rw [revoke_ovl_mut hM1.loans h0 hk0 hr ha ho] at hk; cases hk
  have hcellR : cellAt M1 (fr.addr p.root none) = some v1 := by
    rw [hM1def, cellAt_revoke]; exact cellAt_local hal
  have hmutH : MutAt env.adts (env.local p.root).ty v1 pt a l0 := holder_mut hal hv0ok hty hcell
  have hVW := hI2.w _ (List.mem_cons_self ..) p.root hp hrl hinit1 v1 hcellR
  -- the value's `&mut` leaves, in the holder's sets
  have hsets : ∀ dl sl, (dl, sl) ∈ pi.ty.lts.zip av.ty.lts → (dl = .static ∨ ∃ j, dl = .v j ∧
      ∃ (pt : Pointee) (a : Addr) (l i : Nat), MutAt env.adts pi.ty v pt a l ∧ pt.lts[i]? = some (Lt.v j)) →
      ∀ n, n ∈ (getH st' p.root).set dl ↔ n ∈ av.set sl := by
    intro dl sl hds hdl n
    have hmem := (contribs_mem hcs).2 dl sl hds
    have h1 := LSet.sub_iff.mp (List.all_eq_true.mp hsubc _ hmem)
    refine ⟨fun hn => ?_, fun hn => h1 n hn⟩
    rcases hdl with rfl | ⟨j, rfl, pt1, a1, l1, i, hm, hi⟩
    · simp [Holder.set] at hn
    · exact LSet.sub_iff.mp (hsupc _ hmem j rfl (MutAt_slotInv hm hi)) n hn
  have hFle : FramesLE (⟨env, ext, after, st', fr⟩ :: stk) (⟨env, ext, lunion (lunion after [p.root]) o.uses, st', fr⟩ :: stk) :=
    FramesLE.cons_live hafter
  have hvW2 : ∀ t, ValW (⟨env, ext, after, st', fr⟩ :: stk) (revoke M1 (some l0) t true) env fr ext
      (getH st' p.root).set pi.ty v := fun t =>
    (ValW.transfer hera (by simp [AV.set]) (by simp [Holder.set]) hsets hvw).step hFle (ActLE.of_deact (hd13 t))
  have hvB2 : ∀ t, ValB (⟨env, ext, after, st', fr⟩ :: stk) (revoke M1 (some l0) t true) env fr ext
      (getH st' p.root).set pi.ty v := fun t =>
    (ValB.transfer hera (by simp [AV.set]) (by simp [Holder.set]) hsets hvb).step hFle (ActLE.of_deact (hd13 t))
      (fun _ _ _ => by rw [chainOf_deact (hd13 t)]) fun _ _ _ _ _ _ => hcell13 t _
  have hfin0 : ∀ t, (t = a ∨ ∃ j, a.fld = none ∧ t = { a with fld := some j }) →
      refTarget r0.addr p.qf = .ok t → Inv env ext stk after st' fr (revoke M1 (some l0) t true) := by
    intro t ht hrt
    have hk2 := keep_deref (ext := ext) (t := t) (w := true) hM1 hd hp (by simp) hacc h0 hch0.valid
      (fun _ => hk0) hpos hrt
    have hz2 := frozen_via (w := true) hI2.las hM1 hp h0 hch0.valid (fun _ => hk0)
      (by rw [hadr]; exact htgt t ht) hpos
    exact (hI2.access (m' := revoke M1 (some l0) t true) (fun x hx => hx) rfl rfl rfl (deact_revoke _ _ _ _) hk2 hz2 rfl).anti hafter
  by_cases hheap : pt = .base .int ∧ a.fld = none ∧ a.aid ∉ allLa fr stk
  · -- a heap cell holding a number: no frame's storage changes
    obtain ⟨rfl, hfa, hnK⟩ := hheap
    rcases hqf with ⟨hq, hpty⟩ | ⟨j, f, hq, hf, -⟩
    rotate_left
    · simp [Pointee.toTy, Ty.field] at hf
    simp only [refTarget, hq, res_bind_ok]
    have hI3 := hfin0 a (Or.inl rfl) (by rw [hadr]; simp [refTarget, hq])
    have hread2 : readCell (revoke M1 (some l0) a true) a = .ok w :=
      readCell_ok (by rw [cellAt_revoke]; exact hw) (PtVal_ne_uninit hpw)
    simp only [hread2, res_bind_ok]
    cases hs : setCell (revoke M1 (some l0) a true) a v with
    | none => exact Safe.stuck
    | some M3 =>
      simp only [res_bind_ok]
      refine ⟨rfl, ?_⟩
      have hPv' := hPv (.base .int) (by rw [hpty])
      obtain ⟨_, rfl, n, rfl⟩ := hPv'
      have hlt : a.aid < (revoke M1 (some l0) a true).nextA :=
        Nat.lt_of_not_le fun h => by
          have := hM1.allocs_fresh _ h; simp [isLive, this] at hlive0
      have htok : TokInv (allLa fr stk) M3 := hI3.tok.setCell_heap hnK hfa hs (Or.inr ⟨n, rfl⟩)
        (fun t r hl hk => hadr ▸ mut_uncounted hI2 h0 hk0 hch0 (by rw [hadr]; exact hnK) t r hl hk)
      have hhi : HeapInv M3 :=
        hI2.hinv.write_int (deact_revoke _ _ _ _) rfl rfl hI2.tok.heap hnK hfa hs
      obtain ⟨al, old, nv, hal3, hold, hM3, -⟩ := setCell_some hs
      have hW : InvW (⟨env, ext, after, st', fr⟩ :: stk) M3 := by
        refine hI3.w.onlyAt (OnlyAt.of_upd hM3) fun b hb hbi hbf v' hv' => ?_
        by_cases hidx : b.idx = a.idx
        · have hba : b = a := addr_eq hb hidx (hbf.trans hfa.symm)
          subst hba
          rw [cellAt_setCell_self hs] at hv'; cases hv'
          exact ⟨w, by rw [cellAt_revoke]; exact hw, fun _ _ _ _ _ hm => by
            have := MutAt_loans hm; simp [Val.loans] at this⟩
        · exact ⟨v', by rw [← cellAt_setCell_other hs (fun _ h => absurd h hidx)]; exact hv',
            fun _ _ _ _ _ h => h⟩
      exact finish_all hI3 hlt (OnlyAt.of_upd hM3) htok (hrefs3 a hs)
        (fun F hF l hl => hNN a hs l (hClF a F hF l hl))
        (fun _ => by rw [isLive_revoke]; exact hlive0) (fun h => absurd h hnK)
        (fun h => absurd (List.mem_append_left _ h) hnK)
        (fun F hF h => absurd (List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, h⟩)) hnK) hhi hW
        (hI3.b.onlyAt_off (OnlyAt.of_upd hM3) (hI3.addr_off hnK))
        (fun l r h1 h2 hk w hw _ => by rw [hshK a _ hs l r h1 h2 hk]; exact hw)
  have hloc' : TopLoc env fr a pt ∨ ∃ F ∈ stk, TopLoc F.env F.fr a pt ∧ a.aid ∉ fr.la ∧ F.env.adts = env.adts := by
    rcases hloc with h | h | h
    · exact Or.inl h
    · exact Or.inr h
    · exact absurd h hheap
  have hKa : a.aid ∈ allLa fr stk := by
    rw [allLa_eq]
    rcases hloc' with hT | ⟨F, hF, hT, -⟩
    · exact List.mem_append_left _ (hT.aid_mem hM1)
    · exact List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, hT.aid_mem (hI2.outer F hF).mem⟩)
  -- the root of the loan's chain: an active `&mut` loan whose target holds `a`
  obtain ⟨ρ, hρc, rρ, hρ, hanc, hwiρ, hkρ', hpure⟩ := chain_anchor hM1.loans l0 r0 h0
  have hpρ : rρ.parent = none := by
    rcases hanc with h | ⟨q, rq, hq, hrq, hwq⟩
    · exact h
    · exact absurd (by rw [← hwiρ.aid, hadr]; exact hKa) (hI2.haidAll ρ rρ q rq hρ hq hrq hwq)
  obtain ⟨rρ', hρ', haρ, -⟩ := hch0 ρ hρc
  rw [hρ] at hρ'; cases hρ'
  have hkρ := hkρ' hk0
  have hwi : Within a rρ.addr := by rw [← hadr]; exact hwiρ
  have hnpt0 : ∀ c, pt = .base c → c.isToken = false := by
    rintro c rfl
    rcases hqf with ⟨-, hpty⟩ | ⟨j, f, -, hf, -⟩
    · have := hpty ▸ hnt; simpa [Pointee.toTy, Ty.hasTok, Leaf.hasTok] using this
    · simp [Pointee.toTy, Ty.field] at hf
  have hnotok : ∀ q ∈ chainOf M1 l0, ∀ rq, M1.loans q = some rq → ∀ tk,
      cellAt M1 rq.addr ≠ some (.lf (.tok tk)) := by
    intro q hq rq hrq tk hc
    have hwq : Within a rq.addr := by rw [← hadr]; exact (chain_within hM1.loans (hpure hpρ) h0 hq hrq).1
    exact within_tok hwq hc hw hpw hnpt0
  obtain ⟨env', ext', L', st'', fr', hT, hadts, hmemK, hZ, huniq, hproj, hinj⟩ := target_frame (hI2.anti hafter) hloc'
  obtain ⟨z, piz, ptz, hz, hza, hidx, hpiz, hptz, hptze⟩ := hT
  have hFM1 := hproj M1 (hI2.anti hafter)
  obtain ⟨vz, halz⟩ := local_alloc hFM1.mem hz
  have halza : M1.allocs a.aid = some { live := true, cells := [vz] } := by rw [hza]; exact halz
  -- the holder's sets are witnessed by the target local's
  have hZW : a.fld = none → z ∈ L' → (getH st'' z).init = .yes → ∀ (i : Nat) lh lz, pt.lts[i]? = some lh →
      (env'.local z).ty.lts[i]? = some lz →
      WInc env fr ext ((getH st' p.root).set lh) env' fr' ext' ((getH st'' z).set lz) := by
    intro hfa hzl hzi i lh lz h1 h2
    have hzlen : z < fr'.la.length := by rw [hFM1.mem.la_len]; exact hz
    have haz : a = fr'.addr z none := by rw [hfa] at hza; exact hza
    rcases hZ with ⟨rfl, rfl, rfl, rfl, rfl⟩ | hZs
    · exact (hVW pt a l0 r0 hmutH h0 ha0 hadr ⟨env', ext', lunion (lunion L' [p.root]) o.uses, st'', fr'⟩
        (List.mem_cons_self ..) z hzlen haz (hafter z hzl) hzi i lh lz h1 h2).1
    · exact (hVW pt a l0 r0 hmutH h0 ha0 hadr _ (List.mem_cons_of_mem _ hZs) z hzlen haz hzl hzi i lh lz
        h1 h2).1
  have hmapZ : ∀ {a' : Nat} {as' zs : List Lt}, pt = .adt a' as' → (env'.local z).ty = .adt a' zs →
      zs.length = as'.length → a.fld = none → z ∈ L' → (getH st'' z).init = .yes → ∀ lt : Lt,
      WInc env fr ext ((getH st' p.root).set (lt.subst as')) env' fr' ext' ((getH st'' z).set (lt.subst zs)) := by
    intro a' as' zs hpt hzt hlen hfa hzl hzi lt
    cases lt with
    | static => exact WInc.nil
    | v j =>
      by_cases hj : j < as'.length
      · refine hZW hfa hzl hzi j _ _ ?_ ?_
        · rw [hpt]; simp [Pointee.lts, Lt.subst, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hj]
        · rw [hzt]; simp [Ty.lts, Lt.subst, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem (hlen ▸ hj : j < zs.length)]
      · simp only [Lt.subst, List.getD_eq_getElem?_getD, List.getElem?_eq_none (by omega : as'.length ≤ j),
          List.getElem?_eq_none (by omega : zs.length ≤ j), Option.getD_none]
        exact WInc.nil
  have haidz : (fr'.addr z none).aid = a.aid := by rw [hza]; rfl
  -- and, at the target local's invariant slots, the other way
  have hZW2 : ∀ {a' : Nat} {as' zs : List Lt}, pt = .adt a' as' → (env'.local z).ty = .adt a' zs →
      zs.length = as'.length → a.fld = none → z ∈ L' → (getH st'' z).init = .yes → ∀ i j,
      zs[i]? = some (.v j) → (env'.local z).ty.slotInv env'.adts j = true →
      WInc env' fr' ext' ((getH st'' z).set (.v j)) env fr ext ((getH st' p.root).set ((Lt.v i).subst as')) := by
    intro a' as' zs hpt hzt hlen hfa hzl hzi i j hi hinv
    have hzlen : z < fr'.la.length := by rw [hFM1.mem.la_len]; exact hz
    have haz : a = fr'.addr z none := by rw [hfa] at hza; exact hza
    have hil : i < as'.length := hlen ▸ (List.getElem?_eq_some_iff.mp hi).1
    have h1 : pt.lts[i]? = some ((Lt.v i).subst as') := by
      rw [hpt]; simp [Pointee.lts, Lt.subst, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hil]
    have h2 : (env'.local z).ty.lts[i]? = some (.v j) := by rw [hzt]; simpa [Ty.lts] using hi
    rcases hZ with ⟨rfl, rfl, rfl, rfl, rfl⟩ | hZs
    · exact (hVW pt a l0 r0 hmutH h0 ha0 hadr ⟨env', ext', lunion (lunion L' [p.root]) o.uses, st'', fr'⟩
        (List.mem_cons_self ..) z hzlen haz (hafter z hzl) hzi i _ _ h1 h2).2 j rfl hinv
    · exact (hVW pt a l0 r0 hmutH h0 ha0 hadr _ (List.mem_cons_of_mem _ hZs) z hzlen haz hzl hzi i _ _
        h1 h2).2 j rfl hinv
  -- `InvW` and `InvB` after the store: each new `&mut` leaf of the target local is one of the value's
  have hWB : ∀ t {M3 : Mem} {nv : Val}, OnlyAt a.aid (revoke M1 (some l0) t true) M3 →
      InvW (⟨env, ext, after, st', fr⟩ :: stk) (revoke M1 (some l0) t true) →
      InvB (⟨env, ext, after, st', fr⟩ :: stk) (revoke M1 (some l0) t true) →
      cellAt M3 (fr'.addr z none) = some nv →
      (∀ pt2 a2 l2, MutAt env'.adts (env'.local z).ty nv pt2 a2 l2 →
        MutAt env'.adts (env'.local z).ty vz pt2 a2 l2 ∨
        ∃ (a' : Nat) (as' zs : List Lt) (q : Pointee), pt = .adt a' as' ∧ (env'.local z).ty = .adt a' zs ∧ zs.length = as'.length ∧ a.fld = none ∧
          pt2 = q.subst zs ∧ MutAt env.adts pi.ty v (q.subst as') a2 l2) →
      InvW (⟨env, ext, after, st', fr⟩ :: stk) M3 ∧ InvB (⟨env, ext, after, st', fr⟩ :: stk) M3 := by
    intro t M3 nv hon hw2 hb2 hnvc hleaves
    let N : SFrame → Nat → Pointee → Addr → Nat → Prop := fun H x pt2 a2 l2 =>
      H.env = env' ∧ H.fr = fr' ∧ x = z ∧ MutAt env'.adts (env'.local z).ty nv pt2 a2 l2 ∧
        ∃ (a' : Nat) (as' zs : List Lt) (q : Pointee), pt = .adt a' as' ∧ (env'.local z).ty = .adt a' zs ∧ zs.length = as'.length ∧ a.fld = none ∧
          pt2 = q.subst zs ∧ MutAt env.adts pi.ty v (q.subst as') a2 l2
    have hnew : NewLeaves (⟨env, ext, after, st', fr⟩ :: stk) a.aid (revoke M1 (some l0) t true) M3 N := by
      intro H hH x hx hxl hxi hb v' hv'
      obtain ⟨hHe, hHf⟩ := huniq H hH x hx hb
      have hxz : x = z := by
        have hx' : x < fr'.la.length := by rw [hFM1.mem.la_len, ← hHe]; exact hx
        have hz' : z < fr'.la.length := by rw [hFM1.mem.la_len]; exact hz
        rw [hHf, addr_aid hx', ← haidz, addr_aid hz'] at hb
        exact (List.Nodup.getElem_inj hFM1.mem.la_nodup).mp hb
      subst hxz
      rw [hHf, hnvc] at hv'; cases hv'
      refine ⟨vz, by rw [hHf, cellAt_revoke]; exact cellAt_local halz, fun pt2 a2 l2 hm => ?_⟩
      rw [hHe] at hm ⊢
      exact (hleaves pt2 a2 l2 hm).imp_right fun h => ⟨hHe, hHf, rfl, hm, h⟩
    -- the frame of `H` is the target's, so its sets are the target's
    have hsame : ∀ H ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame), H.env = env' → H.fr = fr' →
        H = ⟨env', ext', L', st'', fr'⟩ := by
      intro H hH he hf
      have hZm : (⟨env', ext', L', st'', fr'⟩ : SFrame) ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame) := by
        rcases hZ with ⟨rfl, rfl, rfl, rfl, rfl⟩ | h
        · exact List.mem_cons_self
        · exact List.mem_cons_of_mem _ h
      have hnd : (((⟨env, ext, after, st', fr⟩ :: stk : List SFrame).map fun F => F.fr.la).flatten).Nodup := by
        have := hI2.las; simpa [allLa] using this
      have hz' : z < fr'.la.length := by rw [hFM1.mem.la_len]; exact hz
      exact flatten_nodup_unique hnd hH hZm (x := fr'.la[z]) (by rw [hf]; exact List.getElem_mem hz')
        (List.getElem_mem hz')
    have hconv : ∀ H ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame), ∀ x, x ∈ H.live →
        (getH H.st x).init = .yes → ∀ pt2 a2 l2, N H x pt2 a2 l2 →
        ValW (⟨env, ext, after, st', fr⟩ :: stk) (revoke M1 (some l0) t true) H.env H.fr H.ext (getH H.st x).set
          (mutTy pt2) (.lf (.ref a2 l2)) ∧
        ValB (⟨env, ext, after, st', fr⟩ :: stk) (revoke M1 (some l0) t true) H.env H.fr H.ext (getH H.st x).set
          (mutTy pt2) (.lf (.ref a2 l2)) := by
      rintro H hH x hxl hxi pt2 a2 l2 ⟨hHe, hHf, rfl, hm, a', as', zs, q, hpt, hzt, hlen, hfa, rfl, hmv⟩
      have := hsame H hH hHe hHf
      subst this
      have hc := leaf_conv (Fs := ⟨env, ext, after, st', fr⟩ :: stk) (m := revoke M1 (some l0) t true)
        (S := (getH st' p.root).set) (S' := (getH st'' x).set) (p := q) hadts (by simp [Holder.set])
        (hmapZ hpt hzt hlen hfa hxl hxi) (hZW2 hpt hzt hlen hfa hxl hxi) hm
      exact ⟨hc.1 ((hvW2 t).leaf hmv), hc.2 ((hvB2 t).leaf hmv)⟩
    refine ⟨hw2.put hon hnew fun H hH x hxl hxi pt2 a2 l2 h => (hconv H hH x hxl hxi pt2 a2 l2 h).1,
      hb2.put hon hnew (fun H hH x hxl hxi pt2 a2 l2 h => (hconv H hH x hxl hxi pt2 a2 l2 h).2) ?_⟩
    rintro G x pt2 a2 q ⟨-, -, -, -, _, _, _, _, -, -, -, -, -, hmq⟩ l hqc hql hl
    have hq : q ∈ mutLoans m1 [v] := mem_mutLoans_one.mpr ⟨MutAt_loans hmq, MutAt_mutL hmq hvH⟩
    refine hClc t l q ?_ hq hqc hql
    rcases hl with ⟨H, hH, y, hy, hyl, hyi, u, hu, hlu⟩ | ⟨_, _, _, _, -, -, -, -, _, _, _, _, -, -, -, -, -, hml⟩
    · exact hClF t H hH l ⟨y, hyl, hy, hyi, u, hu, Or.inl hlu⟩
    · exact hClv l (MutAt_loans hml)
  -- the state after the write's revocation, before the store
  have hfin : ∀ t, (t = a ∨ ∃ j, a.fld = none ∧ t = { a with fld := some j }) →
      refTarget r0.addr p.qf = .ok t →
      Inv env ext stk after st' fr (revoke M1 (some l0) t true) ∧
      (revoke M1 (some l0) t true).loans ρ = some rρ ∧
      (revoke M1 (some l0) t true).allocs a.aid = some { live := true, cells := [vz] } := by
    intro t ht hrt
    have hk2 := keep_deref (ext := ext) (t := t) (w := true) hM1 hd hp (by simp) hacc h0 hch0.valid
      (fun _ => hk0) hpos hrt
    have hz2 := frozen_via (w := true) hI2.las hM1 hp h0 hch0.valid (fun _ => hk0)
      (by rw [hadr]; exact htgt t ht) hpos
    exact ⟨hfin0 t ht hrt, revoke_keep hρ (by simp [revokes, hρc]), by rw [revoke_allocs]; exact halza⟩
  have hM3form : ∀ t M3 nv, t.aid = a.aid → t.idx = 0 →
      M3 = { (revoke M1 (some l0) t true) with
        allocs := upd (revoke M1 (some l0) t true).allocs t.aid (some { live := true, cells := [vz].set t.idx nv }) } →
      M3 = { (revoke M1 (some l0) t true) with
        allocs := upd (revoke M1 (some l0) t true).allocs (fr'.addr z none).aid (some { live := true, cells := [nv] }) } := by
    intro t M3 nv h1 h2 h3
    rw [h3, h1, h2, hza]; rfl
  have hlt : ∀ M2, M2.loans ρ = some rρ → MemOK env fr M2 → a.aid < M2.nextA := by
    intro M2 h hm; rw [hwi.1]; exact hm.aid_lt ρ rρ h
  -- the root's target is the local's whole cell when it is not `a` itself
  have hρz : a.fld ≠ rρ.addr.fld → rρ.addr = fr'.addr z none := by
    intro hf
    have h1 := hwi.whole_of_ne hf
    have h2 := hwi.1.symm.trans haidz.symm
    have h3 : rρ.addr.idx = 0 := hwi.2.1.symm.trans hidx
    revert h1 h2 h3; generalize rρ.addr = b; intro h1 h2 h3
    cases b; simp only at h1 h2 h3; subst h1 h2 h3; rfl
  /- (B): a holder of a reference to the written record whose loan the write
  keeps (the writer, or a `&mut` it was reborrowed from) records in its sets what the writer's
  sets witness. -/
  have hB : ∀ a' as', pt = .adt a' as' → ∀ F ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame), ∀ y,
      y < F.env.N → y ∈ F.live → (getH F.st y).init = .yes → ∀ vy, cellAt M1 (F.fr.addr y none) = some vy →
      ∀ b as a2 q rq, RefLeaf F.env.adts (F.env.local y).ty vy (.adt b as) a2 q → M1.loans q = some rq →
      rq.active = true → rq.addr = a2 → q ∈ chainOf M1 l0 →
      b = a' ∧ ∀ μ : Lt, WInc env fr ext ((getH st' p.root).set (μ.subst as')) F.env F.fr F.ext
        ((getH F.st y).set (μ.subst as)) := by
    intro a' as' hpt F hF y hy hyl hyi vy hvy b as a2 q rq hrlq hq hqa hqaddr hqc
    have hFI : FInv F.env F.ext F.live F.st F.fr M1 ∧ (y ∈ F.live → ∃ w, cellAt M1 (F.fr.addr y none) = some w ∧
        ValOK F.env F.fr F.ext M1 (getH F.st y).set (F.env.local y).ty w) := by
      rcases List.mem_cons.mp hF with rfl | hF
      · exact ⟨(hI2.anti hafter).toFInv, fun h => hI2.held y hy (hafter y h) hyi⟩
      · exact ⟨hI2.outer F hF, fun h => (hI2.outer F hF).held y hy h hyi⟩
    obtain ⟨w, hw', hwok⟩ := hFI.2 hyl
    rw [hvy] at hw'; cases hw'
    have hkq : rq.kind = .mut := chain_mut hM1.loans _ l0 r0 h0 hk0 q hqc rq hq
    have hadF : F.env.adts = env.adts := by
      rcases List.mem_cons.mp hF with rfl | hF
      · rfl
      · exact hI2.adts F hF
    have hmy : MutAt F.env.adts (F.env.local y).ty vy (.adt b as) a2 q := RefLeaf_mut hrlq hwok hq hkq
    by_cases hql : q = l0
    · subst hql
      obtain ⟨vy', haly⟩ := local_alloc hFI.1.mem hy
      rw [cellAt_local haly, Option.some.injEq] at hvy; subst hvy
      obtain ⟨pf, hra⟩ := refAt_local haly (MutAt_loans hmy)
      have he := hI2.refs.uniq _ _ q hra hpos ⟨r0, h0, hk0⟩
      have hyl' : y < F.fr.la.length := by rw [hFI.1.mem.la_len]; exact hy
      have hpl : p.root < fr.la.length := by rw [hM1.la_len]; exact hp
      have hae : F.fr.la[y] = fr.la[p.root] := by
        rw [← addr_aid (pf := pf) hyl', ← addr_aid (pf := p.pf) hpl, he]
      rcases List.mem_cons.mp hF with rfl | hF
      · have hyr : y = p.root := (List.Nodup.getElem_inj hM1.la_nodup).mp hae
        subst hyr
        dsimp only at haly ⊢
        have hal1 : M1.allocs (fr.addr p.root none).aid = some { live := true, cells := [v1] } := by
          rw [hM1def, revoke_allocs]; exact hal
        rw [hal1, Option.some.injEq] at haly; cases haly
        have := RefLeaf_MutAt_eq hI2.refs hal1 ⟨r0, h0, hk0⟩ hrlq (hpt ▸ hmutH)
        cases this
        exact ⟨rfl, fun μ => WInc.refl _⟩
      · exact absurd (keepLa_frame hF y hyl') (hae ▸ nodup_append_disj hI2.las (List.getElem_mem hpl))
    · have hVB := hI2.b _ List.mem_cons_self p.root hp hrl hinit1 v1 hcellR
      have hF2 : F ∈ (⟨env, ext, lunion (lunion after [p.root]) o.uses, st', fr⟩ :: stk : List SFrame) ∨
          F = ⟨env, ext, after, st', fr⟩ := by
        rcases List.mem_cons.mp hF with rfl | hF
        · exact Or.inr rfl
        · exact Or.inl (List.mem_cons_of_mem _ hF)
      rcases hF2 with hF2 | rfl
      · obtain ⟨as2, h1, h2⟩ := hVB a' as' a l0 r0 (hpt ▸ hmutH) h0 ha0 hadr F hF2 y hy hyl hyi vy hvy _ a2 q rq
          hmy hq hqa hqaddr hqc hql
        cases h1
        exact ⟨rfl, h2⟩
      · obtain ⟨as2, h1, h2⟩ := hVB a' as' a l0 r0 (hpt ▸ hmutH) h0 ha0 hadr _ List.mem_cons_self y hy (hafter y hyl)
          hyi vy hvy _ a2 q rq hmy hq hqa hqaddr hqc hql
        cases h1
        exact ⟨rfl, h2⟩
  have hFad : ∀ F ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame), env.adts = F.env.adts := by
    intro F hF
    rcases List.mem_cons.mp hF with rfl | hF
    · rfl
    · exact (hI2.adts F hF).symm
  rcases hqf with ⟨hq, hpty⟩ | ⟨j, f, hq, hf, hpty⟩
  · -- the whole target
    simp only [refTarget, hq, res_bind_ok]
    obtain ⟨hI3, h0', halr⟩ := hfin a (Or.inl rfl) (by rw [hadr]; simp [refTarget, hq])
    have hread2 : readCell (revoke M1 (some l0) a true) a = .ok w :=
      readCell_ok (by rw [cellAt_revoke]; exact hw) (PtVal_ne_uninit hpw)
    simp only [hread2, res_bind_ok]
    cases hs : setCell (revoke M1 (some l0) a true) a v with
    | none => exact Safe.stuck
    | some M3 =>
      simp only [res_bind_ok]
      refine ⟨rfl, ?_⟩
      have hPv' := hPv pt (by rw [hpty])
      rw [← hadts] at hPv'
      have hnpt : pt.toTy.hasTok env'.adts = false := by rw [hadts]; exact hpty ▸ hnt
      have hrtA : refTarget r0.addr p.qf = .ok a := by rw [hadr]; simp [refTarget, hq]
      have hposF : ∀ F ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame), ∀ l,
          HeldIn F.env F.live F.st F.fr (revoke M1 (some l0) a true) l →
          NoNew (revoke M1 (some l0) a true) M3 l := fun F hF l hl => hNN a hs l (hClF a F hF l hl)
      have hposV : ∀ l ∈ v.loans, NoNew (revoke M1 (some l0) a true) M3 l := fun l hl => hNN a hs l (hClv l hl)
      have hposT : ∀ l, TgtLoan env.adts (revoke M1 (some l0) a true) pi.ty v l →
          NoNew (revoke M1 (some l0) a true) M3 l := fun l hl => hNN a hs l (hClT a l hl)
      have hZmem : (⟨env', ext', L', st'', fr'⟩ : SFrame) ∈ (⟨env, ext, after, st', fr⟩ :: stk) := by
        rcases hZ with ⟨rfl, rfl, rfl, rfl, rfl⟩ | h
        · exact List.mem_cons_self
        · exact List.mem_cons_of_mem _ h
      obtain ⟨al, old, nv, hal3, hold, hM3, hnv⟩ := setCell_some hs
      rw [halr] at hal3; cases hal3
      have hM3' := hM3form a M3 nv rfl hidx (by rw [hM3])
      have hself := cellAt_setCell_self hs
      have htok : TokInv (allLa fr stk) M3 :=
        hI3.tok.setCell hmemK hs (fun _ => HomeOK_nil (PtVal_toks hPv' hnpt)) (fun _ => PtVal_toks hPv' hnpt)
      have hold0 : old = vz := by
        rw [hidx] at hold; simpa using hold.symm
      -- a field of the local is a number: the value written holds no loan
      have hfld : ∀ i, a.fld = some i → v.loans = [] := by
        intro i hfi
        obtain ⟨locz, hlocz, hcase⟩ := placeInfo_local hpiz
        rcases hcase with ⟨hfa, -⟩ | ⟨i', fz, hfa, hfz, hpt1⟩
        · rw [hfa] at hfi; cases hfi
        · rw [hpt1] at hptz
          obtain ⟨b, -, rfl⟩ := toPointee_base hptz
          rw [eq_base_of_erase hptze] at hPv'
          exact PtVal_loans hPv' rfl
      -- the target local's type, when the target is the whole local
      have hzT : a.fld = none → (env'.local z).ty = ptz.toTy := by
        intro hfa
        obtain ⟨locz, hlocz, hcase⟩ := placeInfo_local hpiz
        rcases hcase with ⟨-, hpt1⟩ | ⟨i', fz, hfa', -, -⟩
        · rw [hpt1, ← local_eq hlocz] at hptz; exact toPointee_toTy hptz
        · rw [hfa] at hfa'; cases hfa'
      have hnewc : cellAt M3 (fr'.addr z none) = some nv := by rw [hM3']; exact cellAt_local (by simp; rfl)
      have hW : InvW (⟨env, ext, after, st', fr⟩ :: stk) M3 ∧ InvB (⟨env, ext, after, st', fr⟩ :: stk) M3 := by
        refine hWB a (OnlyAt.of_upd (haidz ▸ hM3')) hI3.w hI3.b hnewc fun pt2 a2 l2 hm => ?_
        rcases hnv with ⟨hfa, rfl⟩ | ⟨i, t2, fs2, x', hfi, hold', rfl, -, rfl⟩
        · right
          rw [hzT hfa] at hm
          cases pt with
          | base b =>
            cases ptz with
            | adt _ _ => simp [Pointee.erase] at hptze
            | base _ => exact hm.elim
          | adt a' as' =>
            cases ptz with
            | base b => simp [Pointee.erase] at hptze
            | adt c zs =>
              simp only [Pointee.erase, Pointee.adt.injEq] at hptze
              obtain ⟨rfl, hzs⟩ := hptze
              obtain ⟨tag, fs, d, vr, i, lt, q, hd1, hvr1, hv1, hf1, hpt1, hfs1⟩ := hm
              refine ⟨_, as', zs, q, rfl, hzT hfa, by simpa using congrArg List.length hzs, hfa, hpt1, ?_⟩
              rw [hpty]
              exact ⟨tag, fs, d, vr, i, lt, q, hadts ▸ hd1, hvr1, hv1, hf1, rfl, hfs1⟩
        · left
          rw [hold0] at hold'; subst hold'
          refine MutAt_set_noref (fun a' l' he => ?_) hm
          have hvl := hfld i hfi
          subst he; simp [Val.loans] at hvl
      have hint : ∀ i t2 fs2 x', a.fld = some i → vz = .con t2 fs2 → v = .lf x' →
          ∃ y, fs2[i]? = some y ∧ NumLV y x' := by
        intro i t2 fs2 x' hfi hvzc hvx
        subst hvx
        obtain ⟨c, rfl⟩ : ∃ c, pt = .base c := by
          cases pt with
          | base c => exact ⟨c, rfl⟩
          | adt _ _ => obtain ⟨_, _, _, _, _, _, h3, _⟩ := hPv'; cases h3
        have hc : c.isToken = false := by simpa [Pointee.toTy, Ty.hasTok, Leaf.hasTok] using hnpt
        obtain ⟨_, e, hx'⟩ := hPv'; cases e
        have hca : cellAt M1 a = (fs2[i]?).map Val.lf := by
          obtain ⟨aid, idx, fld⟩ := a
          simp only at hidx hfi halza
          subst hidx hfi
          simp [cellAt, halza, hvzc]
        rw [hw] at hca
        cases hfs : fs2[i]? with
        | none => rw [hfs] at hca; cases hca
        | some y =>
          rw [hfs] at hca; cases hca
          obtain ⟨_, e, hy⟩ := hpw; cases e
          exact ⟨y, rfl, BShape.numLV hc hy hx'⟩
      -- what the written local's references point at, in its own sets
      have htz : z ∈ L' → (getH st'' z).init = .yes →
          TgtOK env' fr' ext' M3 (getH st'' z).set (env'.local z).ty nv := by
        intro hzl hzi
        have hlo3 : M3.loans = (revoke M1 (some l0) a true).loans := by rw [hM3']
        have htk3 : M3.toks = (revoke M1 (some l0) a true).toks := by rw [hM3']
        rcases hnv with ⟨hfa, rfl⟩ | ⟨i, t2, fs2, x', hfi, hold', rfl, hil, rfl⟩
        · -- the whole local: the value written, whose loans the write leaves off it
          rw [hzT hfa]
          cases pt with
          | base b =>
            cases ptz with
            | adt _ _ => simp [Pointee.erase] at hptze
            | base _ => intro _ _ _ _ _ h; simp [Pointee.toTy, RefLeaf] at h
          | adt a' as' =>
            cases ptz with
            | base b => simp [Pointee.erase] at hptze
            | adt c zs =>
              simp only [Pointee.erase, Pointee.adt.injEq] at hptze
              obtain ⟨rfl, hzs⟩ := hptze
              have hlen : zs.length = as'.length := by simpa using congrArg List.length hzs
              have ht2 := htvH2 a hrtA
              rw [hpty] at ht2
              refine TgtOK_conv hadts.symm (hmapZ rfl (hzT hfa) hlen hfa hzl hzi) (ht2.move hlo3 (fun l hl => hposT l (by rw [hpty]; exact hl)) (hshK a _ hs) ?_)
              intro b as a2 l r hrl hlr hact hra
              rw [← hra]
              exact cellAt_setCell_other hs (overlap_false_ovlF (by
                rw [overlap_comm]; exact hoffv a hrtA l r (RefLeaf_loans hrl) hlr hact))
        · -- a number field of the local: the old references, whose targets keep their typing
          have hvl := hfld i hfi
          have hvzc : vz = .con t2 fs2 := hold0.symm.trans hold'
          obtain ⟨y0, hy0, hn0⟩ := hint i t2 fs2 x' hfi hvzc rfl
          have hcz : cellAt (revoke M1 (some l0) a true) (fr'.addr z none) = some vz := by
            rw [cellAt_revoke]; exact cellAt_local halz
          intro b as a2 l r hrl hlr hact hra
          rw [hlo3] at hlr
          cases hzt : (env'.local z).ty with
          | leaf f =>
            rw [hzt] at hrl
            cases f with
            | base _ => exact hrl.elim
            | ref _ _ _ => cases hrl.2
          | adt c zs =>
          rw [hzt] at hrl
          rcases RefLeaf_set hrl with hrl0 | ⟨hx, -⟩
          rotate_left
          · rcases hn0 with ⟨_, _, -, rfl⟩ | ⟨_, _, -, rfl⟩ <;> cases hx
          rw [← hvzc, ← hzt] at hrl0
          have hD := (hproj _ hI3).tgt z hz hzl hzi vz hcz b as a2 l r hrl0 hlr hact hra
          have hposD : ∀ l1, LoanBelow env'.adts (revoke M1 (some l0) a true) b as a2 l1 →
              NoNew (revoke M1 (some l0) a true) M3 l1 := fun l1 hl1 => hposF _ hZmem l1
            ⟨z, hzl, hz, hzi, vz, hcz, Or.inr ⟨b, as, a2, l, r, hrl0, hlr, hact, hra, hl1⟩⟩
          obtain ⟨w2, hw2, hok2⟩ := hD.here
          by_cases haz : a2.aid = a.aid
          · obtain ⟨tg, fsw, hwc⟩ : ∃ tg fsw, w2 = .con tg fsw := by
              obtain ⟨tg, fsw, _, _, _, _, h3, _⟩ := hok2; exact ⟨tg, fsw, h3⟩
            obtain ⟨ha2, rfl⟩ := cellAt_whole (by rw [revoke_allocs, haz]; exact halza) hw2 hwc
            have ha2' : a2 = fr'.addr z none := by rw [ha2, haz, ← haidz]; rfl
            rw [hvzc] at hok2 hw2
            refine DeepOK.retop hlo3 hposD (hshK a _ hs)
              (by rw [ha2', hM3']; exact cellAt_local (live := true) (by simp))
              (TgtVal_tokmap' hlo3 (fun l1 hl1 => (loans_set hl1).elim
                (fun h => hposD l1 ⟨b, as, a2, _, .refl, hw2, h⟩) (hposV l1)) (TgtVal_set_num hok2 hy0 hn0))
              (fun pt3 a3 l3 h3 => ?_) hD
            rcases RefLeaf_set h3 with h4 | ⟨hx, -⟩
            · exact Or.inl ⟨_, hw2, h4⟩
            · rcases hn0 with ⟨_, _, -, rfl⟩ | ⟨_, _, -, rfl⟩ <;> cases hx
          · exact DeepOK.move hlo3 hposD (hshK a _ hs) (by rw [hM3', haidz, cellAt_other haz]) hD
      -- what the holders' references into the written local point at
      have hcont : TgtAt (⟨env, ext, after, st', fr⟩ :: stk) a.aid (revoke M1 (some l0) a true) M3 := by
        intro F hF y hy hyl hyi vy hvy b as a2 l r hrl hlr hact hra haz
        have hF0 := hF
        have hFI : FInv F.env F.ext F.live F.st F.fr (revoke M1 (some l0) a true) := by
          rcases List.mem_cons.mp hF with rfl | hF
          · exact hI3.toFInv
          · exact hI3.outer F hF
        obtain ⟨w2, hw2, hok2⟩ := (hFI.tgt y hy hyl hyi vy hvy b as a2 l r hrl hlr hact hra).here
        have hposD : ∀ l1, LoanBelow F.env.adts (revoke M1 (some l0) a true) b as a2 l1 →
            NoNew (revoke M1 (some l0) a true) M3 l1 := fun l1 hl1 => hposF _ hF0 l1
          ⟨y, hyl, hy, hyi, vy, hvy, Or.inr ⟨b, as, a2, l, r, hrl, hlr, hact, hra, hl1⟩⟩
        obtain ⟨tg, fsw, hwc⟩ : ∃ tg fsw, w2 = .con tg fsw := by
          obtain ⟨tg, fsw, _, _, _, _, h3, _⟩ := hok2; exact ⟨tg, fsw, h3⟩
        obtain ⟨ha2, hwv⟩ := cellAt_whole (by rw [revoke_allocs, haz]; exact halza) hw2 hwc
        rw [hwv] at hwc hok2
        have ha2' : a2 = fr'.addr z none := by rw [ha2, haz, ← haidz]; rfl
        have hov : r.addr.overlap a = true := by rw [hra, ha2]; simp [Addr.overlap, ovlF, haz, hidx]
        have hlo3 : M3.loans = (revoke M1 (some l0) a true).loans := by rw [hM3']
        have htk3 : M3.toks = (revoke M1 (some l0) a true).toks := by rw [hM3']
        have hc3 : cellAt M3 a2 = some nv := by rw [ha2', hM3']; exact cellAt_local (live := true) (by simp)
        rcases hnv with ⟨hfa, rfl⟩ | ⟨i, t2, fs2, x', hfi, hold', rfl, hil, rfl⟩
        · -- the whole record: the value written, in the holder's sets by (B)
          cases pt with
          | base bb =>
            exfalso
            have hca : cellAt M1 a = some vz := by
              obtain ⟨aid, idx, fld⟩ := a
              simp only at hidx hfa halza
              subst hidx hfa
              simp [cellAt, halza]
            rw [hw, Option.some.injEq] at hca
            rw [hca, hwc] at hpw
            obtain ⟨_, h, -⟩ := hpw; cases h
          | adt a' as' =>
            obtain ⟨hch, hl1⟩ := revoke_ovl_chain hlr hact hov
            obtain ⟨rfl, hwi'⟩ := hB a' as' rfl F hF y hy hyl hyi vy (by rw [← hvy, cellAt_revoke]) b as a2 l r
              hrl hl1 hact hra hch
            have hv2 := hvH2 a hrtA
            rw [hpty] at hv2
            have ht2 := htvH2 a hrtA
            rw [hpty] at ht2
            have hT3 := TgtOK_conv (hFad F hF) hwi' (ht2.move hlo3 (fun l hl => hposT l (by rw [hpty]; exact hl)) (hshK a _ hs)
              fun _ _ a3 l3 r3 hrl3 hlr3 hact3 hra3 => by
                rw [← hra3]
                exact cellAt_setCell_other hs (overlap_false_ovlF (by
                  rw [overlap_comm]; exact hoffv a hrtA l3 r3 (RefLeaf_loans hrl3) hlr3 hact3)))
            exact DeepOK.intro hc3 (TgtVal_tokmap' hlo3 hposV (ValOK_conv (hFad F hF) hwi' hv2).tgt)
              fun b1 as1 a1 ⟨l1, r1, hrl1, hr1, hact1, hra1, _⟩ => hT3 b1 as1 a1 l1 r1 hrl1 hr1 hact1 hra1
        · -- a number field: the old record with a number for a number
          have hvzc : vz = .con t2 fs2 := hold0.symm.trans hold'
          obtain ⟨y0, hy0, hn0⟩ := hint i t2 fs2 x' hfi hvzc rfl
          have hok2' := hok2
          rw [hvzc] at hok2'
          rw [hwv, hvzc] at hw2
          refine DeepOK.retop hlo3 hposD (hshK a _ hs) hc3 (TgtVal_tokmap' hlo3 (fun l1 hl1 => (loans_set hl1).elim
              (fun h => hposD l1 ⟨b, as, a2, _, .refl, hw2, h⟩) (hposV l1)) (TgtVal_set_num hok2' hy0 hn0))
            (fun pt3 a3 l3 h3 => ?_) (hFI.tgt y hy hyl hyi vy hvy b as a2 l r hrl hlr hact hra)
          rcases RefLeaf_set h3 with h4 | ⟨hx, -⟩
          · exact Or.inl ⟨_, hw2, h4⟩
          · rcases hn0 with ⟨_, _, -, rfl⟩ | ⟨_, _, -, rfl⟩ <;> cases hx
      refine hinj _ _ hI3 (hlt _ h0' hI3.mem) (OnlyAt.of_upd (haidz ▸ hM3')) htok (hrefs3 a hs) hposF hcont ?_
        (hI2.hinv.deref_write hM1.loans hmemK hI2.haidAll hnotok hs) hW.1 hW.2 (hshK a _ hs)
      refine deref_finish (hproj _ hI3) h0' haρ hpρ hkρ hwi hz (htgt a (Or.inl rfl)) hM3'
        (hposF _ hZmem)
        (fun b hb => cellAt_setCell_other hs (overlap_false_ovlF hb)) ?_ ?_ htz
        (fun l r h1 h2 hk w hw _ => by rw [hshK a _ hs l r h1 h2 hk]; exact hw)
        (fun y _ hy hyl hyi v hv b as a2 l r hrl hlr hact hra haz =>
          hcont _ hZmem y hy hyl hyi v hv b as a2 l r hrl hlr hact hra (haz.trans haidz))
      · intro pi' pt' w' hpi' hpt' hw' hpw'
        by_cases hfe : a.fld = rρ.addr.fld
        · have he := hwi.eq_of_fld hfe
          rw [← he] at hpi' ⊢
          rw [hpiz] at hpi'; cases hpi'
          rw [hptz] at hpt'; cases hpt'
          exact ⟨v, hself, PtVal_erase hptze hPv'⟩
        · rw [hρz hfe] at hw' ⊢
          rcases hnv with ⟨hfa', -⟩ | ⟨i', t2, fs2, x, hfa', hold', hvx, hil, rfl⟩
          · rw [hwi.whole_of_ne hfe] at hfe; exact absurd hfa' hfe
          subst hvx
          rw [cellAt_revoke, cellAt_local halz, Option.some.injEq] at hw'
          rw [← hw', ← hold0, hold'] at hpw'
          have hrf : rρ.addr.fld = none := hwi.whole_of_ne hfe
          rw [hrf] at hpi'
          rw [hfa'] at hpiz
          obtain ⟨bb, hbb, rfl⟩ := field_of_places hpi' hpt' hpiz hptz
          rw [eq_base_of_erase hptze] at hPv'
          obtain ⟨_, e, hx⟩ := hPv'; cases e
          refine ⟨.con t2 (fs2.set i' x), ?_, PtVal_set hbb hx hpw'⟩
          rw [hM3']; exact cellAt_local (live := true) (by simp)
      intro hzl hzi vz' hvz' hvzok
      refine ValOK_tokmap' (m := revoke M1 (some l0) a true) (by rw [hM3']) (fun l hl => ?_)
        (fun x _ r h ha => TokKeep.of_eq (by rw [hM3']) x r h ha) ?_
      · rcases hnv with ⟨-, rfl⟩ | ⟨i, t2, fs2, x', hfi, hold', rfl, hil, rfl⟩
        · exact hposV l hl
        · rcases loans_set hl with h | h
          · refine hposF _ hZmem l ⟨z, hzl, hz, hzi, vz, by rw [cellAt_revoke]; exact cellAt_local halz, Or.inl ?_⟩
            rw [← hold0, hold']; exact h
          · exact hposV l h
      obtain ⟨locz, hlocz, hcase⟩ := placeInfo_local hpiz
      have hlz := local_eq hlocz
      rcases hcase with ⟨hfa, hpt1⟩ | ⟨i, fz, hfa, hfz, hpt1⟩
      · -- the target is a whole local
        rcases hnv with ⟨-, rfl⟩ | ⟨i, _, _, _, hfa', -⟩
        · rw [hzT hfa]
          cases pt with
          | base b =>
            refine ValOK_of_PtVal (by rw [noTok_erase hptze]; exact hnpt) ?_
              (PtVal_erase hptze hPv')
            rw [Ty.hasRef_erase (Pointee.toTy_erase hptze)]; rfl
          | adt a' as' =>
            cases ptz with
            | base b => simp [Pointee.erase] at hptze
            | adt c zs =>
              simp only [Pointee.erase, Pointee.adt.injEq] at hptze
              obtain ⟨rfl, hzs⟩ := hptze
              have hlen : zs.length = as'.length := by simpa using congrArg List.length hzs
              have hv2 := hvH2 a hrtA
              rw [hpty] at hv2
              exact ValOK_conv hadts.symm (hmapZ rfl (hzT hfa) hlen hfa hzl hzi) hv2
        · rw [hfa] at hfa'; cases hfa'
      · -- the target is a field of a local
        rcases hnv with ⟨hfa', -⟩ | ⟨i', t2, fs2, x, hfa', hold', hvx, hil, rfl⟩
        · rw [hfa] at hfa'; cases hfa'
        rw [hfa] at hfa'; cases hfa'
        rw [hpt1] at hptz
        obtain ⟨b, rfl, rfl⟩ := toPointee_base hptz
        have hptb : pt = .base b := eq_base_of_erase hptze
        subst hptb
        subst hvx
        obtain ⟨_, e, hx⟩ := hPv'; cases e
        have hvz2 : vz' = vz := by
          rw [cellAt_revoke, cellAt_local halz] at hvz'
          cases hvz'; rfl
        rw [hvz2, ← hold0, hold'] at hvzok
        rw [hlz] at hvzok ⊢
        have hb : b.isToken = false := by simpa [Pointee.toTy, Ty.hasTok, Leaf.hasTok] using hnpt
        exact ValOK_set_base hb hx hfz hvzok
  · -- a field of a whole target
    simp only [refTarget, hq]
    cases hfa : a.fld with
    | some _ => simp [hfa]; exact Safe.stuck
    | none =>
    simp only [hfa, Option.isNone_none, ite_true, res_bind_ok]
    have hrtJ : refTarget r0.addr p.qf = .ok { a with fld := some j } := by
      rw [hadr]; simp [refTarget, hq, hfa]
    obtain ⟨hI3, h0', halr⟩ := hfin { a with fld := some j } (Or.inr ⟨j, hfa, rfl⟩) hrtJ
    have hρa : rρ.addr = a := (hwi.eq_of_fld (by rw [hfa, hwi.whole_of_ne' hfa])).symm
    cases pt with
    | base b => simp [Pointee.toTy, Ty.field] at hf
    | adt a' as' =>
    obtain ⟨d, vr, g, hd', hvr, hg, hfg⟩ := field_some hf
    have hpw' := hpw
    obtain ⟨tag, fs, d2, vr2, h1, h2, rfl, h4, h5⟩ := hpw
    rw [hd'] at h1; cases h1
    rw [hvr] at h2
    have htag : tag = 0 := by
      cases tag with
      | zero => rfl
      | succ n => simp at h2
    subst htag
    simp at h2; subst h2
    -- the field is a number or a reference, and the value written is one of its kind
    have hntf : f.hasTok = false := by rw [hpty] at hnt; exact hnt
    have hgk : (∃ c, g = .base c ∧ c.isToken = false) ∨ g.isRef = true := by
      subst hfg
      cases g with
      | base c => exact Or.inl ⟨c, rfl, hntf⟩
      | ref => exact Or.inr rfl
    have hvf : ValOK env fr ext m1 (getH st' p.root).set (.leaf f) v := hpty ▸ hvH
    obtain ⟨x, rfl, hxl⟩ := hvf
    have hptlv : PtLV f x := LVOK_ptlv hxl
    have hvt : (Val.lf x).toks = [] := by rw [toks_lf, LVOK_notok hxl hntf]; rfl
    have hct := cellAt_field_of_whole (j := j) hfa hw
    cases hj : fs[j]? with
    | none =>
      simp only [readCell, cellAt_revoke, hct, hj, Option.map_none, res_bind_ok]
      exact Safe.stuck
    | some x0 =>
    have hread2 : readCell (revoke M1 (some l0) { a with fld := some j } true) { a with fld := some j } =
        .ok (.lf x0) :=
      readCell_ok (by rw [cellAt_revoke]; simp [hct, hj]) (by simp)
    simp only [hread2, res_bind_ok]
    cases hs : setCell (revoke M1 (some l0) { a with fld := some j } true) { a with fld := some j } (.lf x) with
    | none => exact Safe.stuck
    | some M3 =>
    simp only [res_bind_ok]
    refine ⟨rfl, ?_⟩
    have htok : TokInv (allLa fr stk) M3 :=
      hI3.tok.setCell (a := { a with fld := some j }) hmemK hs (fun _ => HomeOK_nil hvt) (fun _ => hvt)
    have hposF : ∀ F ∈ (⟨env, ext, after, st', fr⟩ :: stk : List SFrame), ∀ l,
        HeldIn F.env F.live F.st F.fr (revoke M1 (some l0) { a with fld := some j } true) l →
        NoNew (revoke M1 (some l0) { a with fld := some j } true) M3 l := fun F hF l hl => hNN { a with fld := some j } hs l (hClF { a with fld := some j } F hF l hl)
    have hposV : ∀ l ∈ (Val.lf x).loans, NoNew (revoke M1 (some l0) { a with fld := some j } true) M3 l := fun l hl => hNN { a with fld := some j } hs l (hClv l hl)
    have hposT : ∀ l, TgtLoan env.adts (revoke M1 (some l0) { a with fld := some j } true) pi.ty (.lf x) l →
        NoNew (revoke M1 (some l0) { a with fld := some j } true) M3 l := fun l hl => hNN { a with fld := some j } hs l (hClT { a with fld := some j } l hl)
    have hZmem : (⟨env', ext', L', st'', fr'⟩ : SFrame) ∈ (⟨env, ext, after, st', fr⟩ :: stk) := by
      rcases hZ with ⟨rfl, rfl, rfl, rfl, rfl⟩ | h
      · exact List.mem_cons_self
      · exact List.mem_cons_of_mem _ h
    obtain ⟨al, old, nv, hal3, hold, hM3, hnv⟩ := setCell_some hs
    rw [halr] at hal3; cases hal3
    have hM3' := hM3form { a with fld := some j } M3 nv rfl hidx (by rw [hM3])
    rcases hnv with ⟨hfa', -⟩ | ⟨i', t2, fs2, x2, hfa', hold', hvx, hil, rfl⟩
    · simp at hfa'
    simp at hfa'; subst hfa'
    simp only [Val.lf.injEq] at hvx; subst hvx
    have hvzw : vz = .con 0 fs := by
      have : cellAt M1 a = some vz := by
        simp [cellAt, halza, hidx, hfa]
      rw [hw] at this; cases this; rfl
    rw [hidx] at hold
    simp only [List.getElem?_cons_zero, Option.some.injEq] at hold
    rw [← hold, hvzw] at hold'
    simp only [Val.con.injEq] at hold'
    obtain ⟨rfl, rfl⟩ := hold'
    have hae : a = fr'.addr z none := by have := hza; rw [hfa] at this; exact this
    have hnewc : cellAt M3 a = some (.con 0 (fs.set j x)) := by
      rw [hM3', hae]
      exact cellAt_local (live := true) (by simp)
    rw [← hadts] at hpw'
    have hf' : (Pointee.adt a' as').toTy.field env'.adts j = some f := by rw [hadts]; exact hf
    -- the target local's type
    obtain ⟨zs, hzty, hlen⟩ : ∃ zs, (env'.local z).ty = .adt a' zs ∧ zs.length = as'.length := by
      obtain ⟨locz, hlocz, hcase⟩ := placeInfo_local hpiz
      rcases hcase with ⟨-, hpt1⟩ | ⟨i, fz, hfa2, -, -⟩
      · rw [hpt1, ← local_eq hlocz] at hptz
        cases ptz with
        | base b => simp [Pointee.erase] at hptze
        | adt c cs =>
          simp only [Pointee.erase, Pointee.adt.injEq] at hptze
          obtain ⟨rfl, hcs⟩ := hptze
          exact ⟨cs, toPointee_toTy hptz, by simpa using congrArg List.length hcs⟩
      · rw [hfa] at hfa2; cases hfa2
    have hW : InvW (⟨env, ext, after, st', fr⟩ :: stk) M3 ∧ InvB (⟨env, ext, after, st', fr⟩ :: stk) M3 := by
      refine hWB _ (OnlyAt.of_upd (haidz ▸ hM3')) hI3.w hI3.b (hae ▸ hnewc) fun pt2 a2 l2 hm => ?_
      rw [hzty] at hm ⊢
      rcases MutAt_set hm with h | ⟨rfl, d0, vr0, lt0, q, hd0, hvr0, hf0, hpt2⟩
      · exact Or.inl (hvzw ▸ h)
      · right
        rw [hadts, hd'] at hd0; cases hd0
        rw [hvr] at hvr0; simp at hvr0; subst hvr0
        rw [hg] at hf0; cases hf0
        refine ⟨a', as', zs, q, rfl, rfl, hlen, hfa, hpt2, ?_⟩
        rw [hpty, hfg]
        exact ⟨rfl, rfl⟩
    -- what the holders' references into the written local point at
    have hcont : TgtAt (⟨env, ext, after, st', fr⟩ :: stk) a.aid
        (revoke M1 (some l0) { a with fld := some j } true) M3 := by
      intro F hF y hy hyl hyi vy hvy b as a2 l r hrl hlr hact hra haz
      have hF0 := hF
      have hFI : FInv F.env F.ext F.live F.st F.fr (revoke M1 (some l0) { a with fld := some j } true) := by
        rcases List.mem_cons.mp hF with rfl | hF
        · exact hI3.toFInv
        · exact hI3.outer F hF
      have hD := hFI.tgt y hy hyl hyi vy hvy b as a2 l r hrl hlr hact hra
      obtain ⟨w2, hw2, hok2⟩ := hD.here
      obtain ⟨tg, fsw, hwc⟩ : ∃ tg fsw, w2 = .con tg fsw := by
        obtain ⟨tg, fsw, _, _, _, _, h3, _⟩ := hok2; exact ⟨tg, fsw, h3⟩
      obtain ⟨ha2, hwv⟩ := cellAt_whole (by rw [revoke_allocs, haz]; exact halza) hw2 hwc
      rw [hwv, hvzw] at hok2
      rw [hwv, hvzw] at hw2
      have ha2' : a2 = fr'.addr z none := by rw [ha2, haz, ← haidz]; rfl
      have hov : r.addr.overlap { a with fld := some j } = true := by
        rw [hra, ha2]; simp [Addr.overlap, ovlF, haz, hidx]
      have hlo3 : M3.loans = (revoke M1 (some l0) { a with fld := some j } true).loans := by rw [hM3']
      have htk3 : M3.toks = (revoke M1 (some l0) { a with fld := some j } true).toks := by rw [hM3']
      have hposD : ∀ l1, LoanBelow F.env.adts (revoke M1 (some l0) { a with fld := some j } true) b as a2 l1 →
          NoNew (revoke M1 (some l0) { a with fld := some j } true) M3 l1 := fun l1 hl1 => hposF _ hF0 l1
        ⟨y, hyl, hy, hyi, vy, hvy, Or.inr ⟨b, as, a2, l, r, hrl, hlr, hact, hra, hl1⟩⟩
      have hposS : ∀ l1 ∈ (Val.con 0 (fs.set j x)).loans,
          NoNew (revoke M1 (some l0) { a with fld := some j } true) M3 l1 := fun l1 hl1 => (loans_set hl1).elim
        (fun h => hposD l1 ⟨b, as, a2, _, .refl, hw2, h⟩) (hposV l1)
      have hc3 : cellAt M3 a2 = some (Val.con 0 (fs.set j x)) := by
        rw [ha2', hM3']; exact cellAt_local (live := true) (by simp)
      rcases hgk with ⟨c, hgi, hc⟩ | hgr
      · -- a number for a number, an address for an address
        have hj := (List.getElem?_eq_some_iff.mp hg)
        have h5j := h5 j hj.1 hil
        rw [hj.2, hgi] at h5j
        have hptlv' := hptlv
        rw [hfg, hgi] at hptlv'
        refine DeepOK.retop hlo3 hposD (hshK _ _ hs) hc3 (TgtVal_tokmap' hlo3 hposS
          (TgtVal_set_num hok2 (List.getElem?_eq_getElem hil) (BShape.numLV hc h5j hptlv')))
          (fun pt3 a3 l3 h3 => ?_) hD
        rcases RefLeaf_set h3 with h4 | ⟨hx, -⟩
        · exact Or.inl ⟨_, hw2, h4⟩
        · rcases BShape.numLV hc h5j hptlv' with ⟨_, _, -, rfl⟩ | ⟨_, _, -, rfl⟩ <;> cases hx
      · -- a reference: in the holder's sets by (B)
        obtain ⟨hch, hl1⟩ := revoke_ovl_chain hlr hact hov
        obtain ⟨rfl, hwi'⟩ := hB a' as' rfl F hF y hy hyl hyi vy (by rw [← hvy, cellAt_revoke]) b as a2 l r
          hrl hl1 hact hra hch
        have hx2 : LVOK env fr ext (revoke M1 (some l0) { a with fld := some j } true) (getH st' p.root).set
            (g.subst as') x := by
          have := hvH2 _ hrtJ
          rw [hpty, hfg] at this
          obtain ⟨x', hx', hl⟩ := this; cases hx'; exact hl
        refine DeepOK.retop hlo3 hposD (hshK _ _ hs) hc3 (TgtVal_tokmap' hlo3 hposS
          (TgtVal_set_field hok2 fun d0 vr0 g0 hd0 hvr0 hg0 => Or.inr ?_)) (fun pt3 a3 l3 h3 => ?_) hD
        · rw [← hFad F hF, hd'] at hd0; cases hd0
          rw [hvr] at hvr0; simp at hvr0; subst hvr0
          rw [hg] at hg0; cases hg0
          exact LVOK_conv (hFad F hF) hwi' hx2
        rcases RefLeaf_set h3 with h4 | ⟨rfl, d0, vr0, k0, lt0, p0, hd0, hvr0, hf0, hpt0⟩
        · exact Or.inl ⟨_, hw2, h4⟩
        refine Or.inr fun b1 as1 r1 hp1 hr1 hact1 hra1 => ?_
        subst hp1
        rw [← hFad F hF, hd'] at hd0; cases hd0
        rw [hvr] at hvr0; simp at hvr0; subst hvr0
        rw [hg] at hf0; cases hf0
        cases p0 with
        | base _ => simp [Pointee.subst] at hpt0
        | adt b0 ps =>
        simp only [Pointee.subst, Pointee.adt.injEq] at hpt0
        obtain ⟨rfl, rfl⟩ := hpt0
        have ht2 := htvH2 _ hrtJ
        rw [hpty, hfg] at ht2
        rw [hlo3] at hr1
        exact DeepOK_conv (hFad F hF) hwi' (DeepOK.move hlo3 (fun l1 hl1 => hposT l1 (by
            rw [hpty, hfg]; exact ⟨b1, ps.map (Lt.subst as'), a3, l3, r1, ⟨rfl, rfl⟩, hr1, hact1, hra1, hl1⟩))
          (hshK _ _ hs) (by
            rw [← hra1, cellAt_setCell_other hs (overlap_false_ovlF (by
              rw [overlap_comm]; exact hoffv _ hrtJ l3 r1 (by simp [Val.loans]) hr1 hact1))])
          (ht2 b1 (ps.map (Lt.subst as')) a3 l3 r1 ⟨rfl, rfl⟩ hr1 hact1 hra1))
    -- what the written local's references point at, in its own sets
    have htz : z ∈ L' → (getH st'' z).init = .yes →
        TgtOK env' fr' ext' M3 (getH st'' z).set (env'.local z).ty (.con 0 (fs.set j x)) := by
      intro hzl hzi b as a2 l r hrl hlr hact hra
      have hlo3 : M3.loans = (revoke M1 (some l0) { a with fld := some j } true).loans := by rw [hM3']
      have htk3 : M3.toks = (revoke M1 (some l0) { a with fld := some j } true).toks := by rw [hM3']
      rw [hlo3] at hlr
      rw [hzty] at hrl
      rcases RefLeaf_set hrl with hrl0 | ⟨rfl, d0, vr0, k0, lt0, p0, hd0, hvr0, hf0, hpt0⟩
      · -- an old reference of the local
        have hcz : cellAt (revoke M1 (some l0) { a with fld := some j } true) (fr'.addr z none) = some vz := by
          rw [cellAt_revoke]; exact cellAt_local halz
        rw [← hvzw, ← hzty] at hrl0
        by_cases haz : a2.aid = a.aid
        · -- a reference of the local to itself
          exact hcont _ hZmem z hz hzl hzi vz hcz b as a2 l r hrl0 hlr hact hra haz
        · exact DeepOK.move hlo3 (fun l1 hl1 => hposF _ hZmem l1 ⟨z, hzl, hz, hzi, vz, hcz,
              Or.inr ⟨b, as, a2, l, r, hrl0, hlr, hact, hra, hl1⟩⟩) (hshK _ _ hs) (by rw [hM3', haidz, cellAt_other haz])
            ((hproj _ hI3).tgt z hz hzl hzi vz hcz b as a2 l r hrl0 hlr hact hra)
      · -- the reference written: its target is off the place, typed in the writer's sets
        rw [hadts, hd'] at hd0; cases hd0
        rw [hvr] at hvr0; simp at hvr0; subst hvr0
        rw [hg] at hf0; cases hf0
        cases p0 with
        | base _ => simp [Pointee.subst] at hpt0
        | adt b0 ps =>
        simp only [Pointee.subst, Pointee.adt.injEq] at hpt0
        obtain ⟨rfl, rfl⟩ := hpt0
        have ht2 := htvH2 _ hrtJ
        rw [hpty, hfg] at ht2
        refine DeepOK_conv hadts.symm (fun μ => hmapZ rfl hzty hlen hfa hzl hzi μ)
          (DeepOK.move hlo3 (fun l1 hl1 => hposT l1 (by
            rw [hpty, hfg]; exact ⟨b, ps.map (Lt.subst as'), a2, l, r, ⟨rfl, rfl⟩, hlr, hact, hra, hl1⟩))
          (hshK _ _ hs) (by
            rw [← hra, cellAt_setCell_other hs (overlap_false_ovlF (by
              rw [overlap_comm]; exact hoffv _ hrtJ l r (by simp [Val.loans]) hlr hact))])
            (ht2 b (ps.map (Lt.subst as')) a2 l r ⟨rfl, rfl⟩ hlr hact hra))
    refine hinj _ _ hI3 (hlt _ h0' hI3.mem) (OnlyAt.of_upd (haidz ▸ hM3')) htok (hrefs3 _ hs) hposF hcont ?_
      (hI2.hinv.deref_write (t := { a with fld := some j }) hM1.loans hmemK hI2.haidAll hnotok hs) hW.1 hW.2
      (hshK _ _ hs)
    refine deref_finish (hproj _ hI3) h0' haρ hpρ hkρ hwi hz (htgt _ (Or.inr ⟨j, hfa, rfl⟩)) hM3'
      (hposF _ hZmem)
      (fun b hb => cellAt_setCell_other hs (overlap_false_ovlF hb)) ?_ ?_ htz
      (fun l r h1 h2 hk w hw _ => by rw [hshK _ _ hs l r h1 h2 hk]; exact hw)
      (fun y _ hy hyl hyi v hv b as a2 l r hrl hlr hact hra haz =>
        hcont _ hZmem y hy hyl hyi v hv b as a2 l r hrl hlr hact hra (haz.trans haidz))
    · intro pi' pt' w' hpi' hpt' hw' hpw2
      rw [hρa] at hpi' ⊢
      rw [hpiz] at hpi'; cases hpi'
      rw [hptz] at hpt'; cases hpt'
      exact ⟨_, hnewc, PtVal_erase hptze (PtVal_set hf' hptlv hpw')⟩
    intro hzl hzi vz' hvz' hvzok
    refine ValOK_tokmap' (m := revoke M1 (some l0) { a with fld := some j } true) (by rw [hM3']) (fun l hl => ?_)
      (fun x _ r h ha => TokKeep.of_eq (by rw [hM3']) x r h ha) ?_
    · rcases loans_set hl with h | h
      · exact hposF _ hZmem l ⟨z, hzl, hz, hzi, vz, by rw [cellAt_revoke]; exact cellAt_local halz, Or.inl (hvzw ▸ h)⟩
      · exact hposV l h
    have hvz2 : vz' = .con 0 fs := by
      rw [cellAt_revoke, cellAt_local halz] at hvz'; cases hvz'; exact hvzw
    rw [hvz2, hzty] at hvzok
    rw [hzty]
    refine ValOK_set_field hvzok fun d0 vr0 g0 hd0 hvr0 hg0 => ?_
    rw [hadts, hd'] at hd0; cases hd0
    rw [hvr] at hvr0; simp at hvr0; subst hvr0
    rw [hg] at hg0; cases hg0
    have hx2 : LVOK env fr ext (revoke M1 (some l0) { a with fld := some j } true) (getH st' p.root).set
        (g.subst as') x := by
      have := hvH2 _ hrtJ
      rw [hpty, hfg] at this
      obtain ⟨x', hx', hl⟩ := this; cases hx'; exact hl
    exact LVOK_conv hadts.symm (hmapZ rfl hzty hlen hfa hzl hzi) hx2

end Borrowck.Proof
