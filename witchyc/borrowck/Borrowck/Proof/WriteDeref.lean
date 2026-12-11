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
    (hok : ptOK env.adts pt = true)
    (he : pt.toTy.erase = t.erase) {v} (hv : ValOK env fr ext m S t v) : PtVal env.adts pt v := by
  cases pt with
  | base b =>
    cases t with
    | leaf l =>
      cases l with
      | base c =>
        simp only [Pointee.toTy, Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.base.injEq] at he
        subst he; exact PtVal_of_ValOK rfl hok hv
      | ref k l p => simp [Pointee.toTy, Ty.erase, Leaf.erase] at he
    | adt a as => simp [Pointee.toTy, Ty.erase] at he
  | adt a as =>
    cases t with
    | leaf l => simp [Pointee.toTy, Ty.erase] at he
    | adt a' as' =>
      simp only [Pointee.toTy, Ty.erase, Ty.adt.injEq] at he
      obtain ⟨rfl, -⟩ := he
      exact (PtVal_of_ValOK (pt := .adt a as') rfl (by rw [← hok]; rfl) hv :)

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
    (hpos : ∀ pos p, RefAt M3 pos p → RefAt M2 pos p)
    (hother : ∀ b, t.overlap b = false → cellAt M3 b = cellAt M2 b)
    (hnew : ∀ pi pt w, placeInfo env.adts env.locals { root := z, pf := rρ.addr.fld } = some pi →
      pi.ty.toPointee = some pt → ptOK env.adts pt = true → cellAt M2 rρ.addr = some w →
      PtVal env.adts pt w → ∃ w', cellAt M3 rρ.addr = some w' ∧ PtVal env.adts pt w')
    (hval : ∀ S vz, cellAt M2 (fr.addr z none) = some vz → ValOK env fr ext M2 S (env.local z).ty vz →
      ValOK env fr ext M2 S (env.local z).ty nv) :
    FInv env ext L st fr M3 := by
  have hm := hI.mem
  have hz' : z < fr.la.length := by rw [hm.la_len]; exact hz
  have hlo : M3.loans = M2.loans := by rw [hM3]
  have htk : M3.toks = M2.toks := by rw [hM3]
  refine ⟨?_, hI.wf, ?_⟩
  · rw [hM3]
    refine hm.update hz ?_
    intro l r hl hact hroot haid
    by_cases hll : l = ρ
    · subst hll
      rw [hρ] at hl; cases hl
      obtain ⟨pi, pt, w, hidx, hpi, hpt, hok, hw, hpw⟩ :=
        hm.targets l rρ hρ hact hroot z hz' (by rw [haid, addr_aid hz'])
      obtain ⟨w', hw', hpw'⟩ := hnew pi pt w hpi hpt hok hw hpw
      exact ⟨pi, pt, w', hidx, hpi, hpt, hok, by rw [← hM3]; exact hw', hpw'⟩
    · have hov : t.overlap r.addr = false := by
        cases h : t.overlap r.addr
        · rfl
        · have h1 := hwi.overlap (ht _ h)
          have := (hm.disj_root ρ l rρ r (Ne.symm hll) hρ hl hpρ hroot haρ hact h1).1
          rw [hkρ] at this; cases this
      obtain ⟨pi2, pt2, w2, hidx, hpi2, hpt2, hok2, hw2, hpw2⟩ :=
        hm.targets l r hl hact hroot z hz' (by rw [haid, addr_aid hz'])
      refine ⟨pi2, pt2, w2, hidx, hpi2, hpt2, hok2, ?_, hpw2⟩
      rw [← hM3, hother _ hov]; exact hw2
  · intro y hy hyl hyi
    obtain ⟨w, hw, hwok⟩ := hI.held y hy hyl hyi
    have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
    have htm : ∀ {T : Ty} {u : Val}, ValOK env fr ext M2 (getH st y).set T u →
        ValOK env fr ext M3 (getH st y).set T u :=
      fun h => ValOK_tokmap hlo hpos (fun x _ r h ha => TokKeep.of_eq htk x r h ha) h
    by_cases hyz : y = z
    · subst hyz
      refine ⟨nv, ?_, htm (hval _ _ hw hwok)⟩
      rw [hM3]; exact cellAt_local (by simp; rfl)
    · have hne : (fr.addr y none).aid ≠ (fr.addr z none).aid := by
        rw [addr_aid hy', addr_aid hz']
        intro h; exact hyz ((List.Nodup.getElem_inj hm.la_nodup).mp h)
      refine ⟨w, ?_, htm hwok⟩
      rw [hM3, cellAt_other hne]; exact hw

/-! A write that changes one allocation and nothing else. -/

def OnlyAt (aid : Nat) (M2 M3 : Mem) : Prop :=
  (∀ b, b ≠ aid → M3.allocs b = M2.allocs b) ∧ M3.loans = M2.loans ∧ M3.nextA = M2.nextA ∧
    M3.nextL = M2.nextL ∧ M3.toks = M2.toks ∧ ∀ pos p, RefAt M3 pos p → RefAt M2 pos p

/-- A frame none of whose storage a step changes keeps its invariant. -/
theorem FInv.untouched {L st m m'} (hF : FInv env ext L st fr m)
    (ha : ∀ x (h : x < fr.la.length), m'.allocs fr.la[x] = m.allocs fr.la[x])
    (hlo : m'.loans = m.loans) (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL)
    (htk : m'.toks = m.toks) (hpos : ∀ pos p, RefAt m' pos p → RefAt m pos p)
    (hfresh : ∀ aid, m'.nextA ≤ aid → m'.allocs aid = none) :
    FInv env ext L st fr m' where
  mem := by
    have hm := hF.mem
    refine ⟨hm.la_len, hm.la_nodup, fun x hx => by rw [ha x hx]; exact hm.la_alloc x hx,
      fun x hx => by rw [hA]; exact hm.la_lt x hx, hfresh, fun l hl => by rw [hlo]; exact hm.loans_fresh l (hL ▸ hl),
      hm.loans.congr hlo (by rw [hA]; exact Nat.le_refl _), hm.haid.congr hlo, ?_⟩
    intro l r h hact hroot z hz hza
    rw [hlo] at h
    obtain ⟨pi, pt, v, h1, h2, h3, h4, h5, h6⟩ := hm.targets l r h hact hroot z hz hza
    refine ⟨pi, pt, v, h1, h2, h3, h4, ?_, h6⟩
    rw [← h5]; simp only [cellAt, hza, ha z hz]
  wf := hF.wf
  held := by
    intro x hx hxl hy
    obtain ⟨v, hv, hok⟩ := hF.held x hx hxl hy
    have hx' : x < fr.la.length := by rw [hF.mem.la_len]; exact hx
    refine ⟨v, ?_, ValOK_tokmap hlo hpos (fun x _ r h ha => TokKeep.of_eq htk x r h ha) hok⟩
    rw [← hv]; simp only [cellAt, Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx',
      Option.getD_some, ha x hx']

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

/-- After a write to allocation `aid` that the frames owning it keep their invariant across,
the whole invariant holds. -/
theorem finish_all {stk L st M2 M3} {aid : Nat} (hI : Inv env ext stk L st fr M2)
    (haid : aid < M2.nextA) (hon : OnlyAt aid M2 M3) (htok : TokInv (allLa fr stk) M3)
    (htop : aid ∈ fr.la → FInv env ext L st fr M3)
    (hout : ∀ F ∈ stk, aid ∈ F.fr.la → FInv F.env F.ext F.live F.st F.fr M3) (hhi : HeapInv M3)
    (hw : InvW (⟨env, ext, L, st, fr⟩ :: stk) M3) :
    Inv env ext stk L st fr M3 := by
  obtain ⟨ha, hlo, hA, hL, htk, hpos⟩ := hon
  have hfresh : ∀ b, M3.nextA ≤ b → M3.allocs b = none := by
    intro b hb
    rw [hA] at hb
    rw [ha b (by omega)]; exact hI.mem.allocs_fresh b hb
  have hun : ∀ (la : List Nat), aid ∉ la → ∀ x (h : x < la.length), M3.allocs la[x] = M2.allocs la[x] :=
    fun la hn x h => ha _ (fun he => hn (he ▸ List.getElem_mem h))
  refine Inv.mk ?_ ?_ hI.las hI.ground hI.sground hI.adts htok
    (hI.refs.congr hpos (fun l r h => ⟨r, by rw [hlo]; exact h, rfl⟩) fun _ h => h.congr hlo) hhi hw
  · by_cases h : aid ∈ fr.la
    · exact htop h
    · exact hI.toFInv.untouched (hun _ h) hlo hA hL htk hpos hfresh
  · intro F hF
    by_cases h : aid ∈ F.fr.la
    · exact hout F hF h
    · exact (hI.outer F hF).untouched (hun _ h) hlo hA hL htk hpos hfresh

theorem OnlyAt.of_upd {M2 M3 : Mem} {aid : Nat} {al : Alloc}
    (h : M3 = { M2 with allocs := upd M2.allocs aid (some al) })
    (hpos : ∀ pos p, RefAt M3 pos p → RefAt M2 pos p) : OnlyAt aid M2 M3 := by
  subst h
  exact ⟨fun b hb => by simp [upd, hb], rfl, rfl, rfl, rfl, hpos⟩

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
      (∀ M, Inv env ext stk L st fr M → FInv env' ext' L' st'' fr' M) ∧
      (∀ M2 M3, Inv env ext stk L st fr M2 → a.aid < M2.nextA → OnlyAt a.aid M2 M3 →
        TokInv (allLa fr stk) M3 → FInv env' ext' L' st'' fr' M3 → HeapInv M3 →
        InvW (⟨env, ext, L, st, fr⟩ :: stk) M3 → Inv env ext stk L st fr M3) := by
  rcases hloc with hT | ⟨F, hF, hT, hn, hadts⟩
  · have hmem0 : a.aid ∈ fr.la := by
      obtain ⟨z, -, -, hz, hza, -⟩ := hT
      have hz' : z < fr.la.length := by rw [hI.mem.la_len]; exact hz
      rw [hza, addr_aid hz']; exact List.getElem_mem hz'
    refine ⟨env, ext, L, st, fr, hT, rfl, List.mem_append_left _ hmem0, fun M h => h.toFInv, ?_⟩
    intro M2 M3 hI2 hlt hon htok hF3 hhi hw3
    refine finish_all hI2 hlt hon htok (fun _ => hF3) ?_ hhi hw3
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
      List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, hmem0⟩), fun M h => h.outer F hF, ?_⟩
    intro M2 M3 hI2 hlt hon htok hF3 hhi hw3
    refine finish_all hI2 hlt hon htok (fun h => absurd h hn) ?_ hhi hw3
    intro G hG hin
    obtain ⟨z, -, -, hz, hza, -⟩ := hT
    have hz' : z < F.fr.la.length := by rw [(hI.outer F hF).mem.la_len]; exact hz
    have hmem : a.aid ∈ F.fr.la := by rw [hza, addr_aid hz']; exact List.getElem_mem hz'
    have hnd : ((stk.map fun F => F.fr.la).flatten).Nodup := (List.nodup_append.mp hI.las).2.1
    have := flatten_nodup_unique hnd hG hF hin hmem
    subst this; exact hF3


theorem PtVal_set_int {pt : Pointee} {t : Nat} {fs : List LV} {j : Nat} {k : Int} {b : Base}
    (hf : pt.toTy.field env.adts j = some (.base b))
    (h : PtVal env.adts pt (.con t fs)) : PtVal env.adts pt (.con t (fs.set j (.int k))) := by
  cases pt with
  | base b => rcases PtVal_base.mp h with ⟨-, n, hn⟩ | ⟨-, n, hn⟩ <;> cases hn
  | adt a as =>
    obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
    obtain ⟨tag, fs', d', vr', h1, h2, h3, h4, h5⟩ := h
    simp only [Val.con.injEq] at h3
    obtain ⟨rfl, rfl⟩ := h3
    refine ⟨_, fs.set j (.int k), d', vr', h1, h2, rfl, by simp [h4], fun i hi1 hi2 => ?_⟩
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
      cases g with
      | base c => exact ⟨k, rfl⟩
      | ref k' l' q' => simp [Leaf.subst] at hfg
    · simp only [List.getElem_set_ne hij]
      exact h5 i hi1 hi2'

theorem ValOK_set_int {m S} {ty : Ty} {i : Nat} {b : Base} {t : Nat} {fs : List LV} {k : Int}
    (hb : b = .int) (hf : ty.field env.adts i = some (.base b)) (hv : ValOK env fr ext m S ty (.con t fs)) :
    ValOK env fr ext m S ty (.con t (fs.set i (.int k))) := by
  cases ty with
  | leaf l => simp [Ty.field] at hf
  | adt a args =>
    obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
    obtain ⟨tag, fs', d', vr', h1, h2, h3, h4, h5⟩ := hv
    simp only [Val.con.injEq] at h3
    obtain ⟨rfl, rfl⟩ := h3
    refine ⟨_, fs.set i (.int k), d', vr', h1, h2, rfl, by simp [h4], fun j hj1 hj2 => ?_⟩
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
      rw [hgi, ← hfg, hb]
      exact ⟨k, rfl⟩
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
    (hnpt : pt ≠ .base .pt) : False := by
  have := cellAt_within_lf hwi hb ha
  subst this
  cases pt with
  | base b =>
    rcases PtVal_base.mp hpw with ⟨rfl, -⟩ | ⟨-, n, hn⟩
    · exact hnpt rfl
    · cases hn
  | adt _ _ => obtain ⟨_, _, _, _, _, _, h3, _⟩ := hpw; cases h3

theorem Pointee.toTy_erase {p q : Pointee} (he : q.erase = p.erase) : q.toTy.erase = p.toTy.erase := by
  cases p <;> cases q <;> simp_all [Pointee.erase, Pointee.toTy, Ty.erase, Leaf.erase]

theorem eq_base_of_erase {p : Pointee} {b : Base} (h : (Pointee.base b).erase = p.erase) : p = .base b := by
  cases p with
  | base c => simp only [Pointee.erase, Pointee.base.injEq] at h; rw [h]
  | adt c cs => simp [Pointee.erase] at h

theorem ne_pt_erase {p q : Pointee} (he : q.erase = p.erase) (hn : p ≠ .base .pt) : q ≠ .base .pt := by
  rintro rfl; cases p <;> simp_all [Pointee.erase]

/-- The pointee of a whole local has a number field where a borrowable place of the field is. -/
theorem field_of_places {adts : List AdtDecl} {locals : List Local} {z i : Nat} {pi' piz : PlaceInfo}
    {pt' q : Pointee} (hpi : placeInfo adts locals { root := z, pf := none } = some pi')
    (hpt' : pi'.ty.toPointee = some pt') (hpz : placeInfo adts locals { root := z, pf := some i } = some piz)
    (hq : piz.ty.toPointee = some q) : ∃ b, pt'.toTy.field adts i = some (.base b) := by
  obtain ⟨loc, hloc, h1⟩ := placeInfo_local hpi
  obtain ⟨loc', hloc', h2⟩ := placeInfo_local hpz
  rw [hloc] at hloc'; cases hloc'
  obtain ⟨-, hty⟩ := h1.resolve_right (by rintro ⟨_, _, h0, _⟩; cases h0)
  obtain ⟨i', f, hi, hfi, hty'⟩ := h2.resolve_left (by rintro ⟨h0, _⟩; cases h0)
  cases hi
  rw [hty'] at hq
  obtain ⟨b, rfl, -⟩ := toPointee_base hq
  exact ⟨b, by rw [Ty.toPointee_toTy hpt', hty]; exact hfi⟩

/-- A write through a `&mut`. -/
theorem write_deref_sound {P n after st st' m p o}
    (hI : Inv env ext stk (lunion (lunion after [p.root]) o.uses) st fr m) (hp : p.root < env.N)
    (hok : opOK env.adts env.locals env.N o = true) (hflat : flatOK env.adts env.locals p = true)
    (hd : p.deref = true) (hc : checkWrite env st after p o = .ok st') :
    Safe (exec P (n + 1) fr m (.write p o)) fun r => r.2.2 = .normal ∧ Inv env ext stk after st' r.1 r.2.1 := by
  obtain ⟨hinit, pi, hpi, av, he, ⟨cs, hcs⟩, hinit1, hdk, hacc, hnt⟩ := checkWrite_deref hc hd
  clear hc
  have hnr : pi.ty.hasRef env.adts = false := by simpa [flatOK, hd, hpi] using hflat
  rw [exec_write]
  refine Safe.bind (evalOperand_sound hI (fun y hy => hy) (fun y hy => by simp [hy]) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, hS, hsame, hk1, htk1, -⟩
  simp only at hI1 hv hk1 ⊢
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
  obtain ⟨r0, w, h0, ha0, hk0, hadr, hch0, hw, hpw, hpok, hlive0, hloc⟩ := ref_target hI2 hlv1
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
  have hPv : ∀ pt', ptOK env.adts pt' = true → pt'.toTy.erase = pi.ty.erase → PtVal env.adts pt' v :=
    fun pt' hok' he' => PtVal_of_erase (by simp [AV.set]) hok' (he'.trans hera) hv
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
      have hPv' := hPv (.base .int) rfl (by rw [hpty])
      obtain ⟨n, rfl⟩ := hPv'
      have hlt : a.aid < (revoke M1 (some l0) a true).nextA :=
        Nat.lt_of_not_le fun h => by
          have := hM1.allocs_fresh _ h; simp [isLive, this] at hlive0
      have hposM : ∀ pos q, RefAt M3 pos q → RefAt (revoke M1 (some l0) a true) pos q :=
        fun _ _ h => RefAt_setCell_noref hs rfl h
      have htok : TokInv (allLa fr stk) M3 := hI3.tok.setCell_heap hnK hfa hs (Or.inr ⟨n, rfl⟩)
      have hhi : HeapInv M3 :=
        hI2.hinv.write_int (deact_revoke _ _ _ _) rfl rfl hI2.tok.heap hnK hfa hs
      obtain ⟨al, old, nv, hal3, hold, hM3, -⟩ := setCell_some hs
      have hW : InvW (⟨env, ext, after, st', fr⟩ :: stk) M3 := by
        refine hI3.w.onlyAt (OnlyAt.of_upd hM3 hposM) fun b hb hbi hbf v' hv' => ?_
        by_cases hidx : b.idx = a.idx
        · have hba : b = a := addr_eq hb hidx (hbf.trans hfa.symm)
          subst hba
          rw [cellAt_setCell_self hs] at hv'; cases hv'
          exact ⟨w, by rw [cellAt_revoke]; exact hw, fun _ _ _ _ _ hm => by
            have := MutAt_loans hm; simp [Val.loans] at this⟩
        · exact ⟨v', by rw [← cellAt_setCell_other hs (fun _ h => absurd h hidx)]; exact hv',
            fun _ _ _ _ _ h => h⟩
      exact finish_all hI3 hlt (OnlyAt.of_upd hM3 hposM) htok
        (fun h => absurd (List.mem_append_left _ h) hnK)
        (fun F hF h => absurd (List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, h⟩)) hnK) hhi hW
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
  have hnpt0 : pt ≠ .base .pt := by
    rcases hqf with ⟨-, hpty⟩ | ⟨j, f, -, hf, -⟩
    · exact ne_pt_of_noTok (hpty ▸ hnt)
    · rintro rfl; simp [Pointee.toTy, Ty.field] at hf
  have hnotok : ∀ q ∈ chainOf M1 l0, ∀ rq, M1.loans q = some rq → ∀ tk,
      cellAt M1 rq.addr ≠ some (.lf (.tok tk)) := by
    intro q hq rq hrq tk hc
    have hwq : Within a rq.addr := by rw [← hadr]; exact (chain_within hM1.loans (hpure hpρ) h0 hq hrq).1
    exact within_tok hwq hc hw hpw hnpt0
  obtain ⟨env', ext', L', st'', fr', hT, hadts, hmemK, hproj, hinj⟩ := target_frame (hI2.anti hafter) hloc'
  obtain ⟨z, piz, ptz, hz, hza, hidx, hpiz, hptz, hptze⟩ := hT
  have hpok' : ptOK env'.adts pt = true := by rw [hadts]; exact hpok
  have hFM1 := hproj M1 (hI2.anti hafter)
  obtain ⟨vz, halz⟩ := local_alloc hFM1.mem hz
  have halza : M1.allocs a.aid = some { live := true, cells := [vz] } := by rw [hza]; exact halz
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
  have haidz : (fr'.addr z none).aid = a.aid := by rw [hza]; rfl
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
      have hPv' := hPv pt hpok (by rw [hpty])
      rw [← hadts] at hPv'
      have hnpt : pt ≠ .base .pt := ne_pt_of_noTok (hpty ▸ hnt)
      have hnrpt : pt.toTy.hasRef env'.adts = false := by rw [hadts, ← hpty]; exact hnr
      have hposM : ∀ pos q, RefAt M3 pos q → RefAt (revoke M1 (some l0) a true) pos q :=
        fun _ _ h => RefAt_setCell_noref hs (PtVal_loans hPv' hnrpt) h
      obtain ⟨al, old, nv, hal3, hold, hM3, hnv⟩ := setCell_some hs
      rw [halr] at hal3; cases hal3
      have hM3' := hM3form a M3 nv rfl hidx (by rw [hM3])
      have hself := cellAt_setCell_self hs
      have htok : TokInv (allLa fr stk) M3 :=
        hI3.tok.setCell hmemK hs (fun _ => HomeOK_nil (PtVal_toks hPv' hnpt)) (fun _ => PtVal_toks hPv' hnpt)
      have hold0 : old = vz := by
        rw [hidx] at hold; simpa using hold.symm
      have hW : InvW (⟨env, ext, after, st', fr⟩ :: stk) M3 := by
        refine hI3.w.onlyAt (OnlyAt.of_upd (haidz ▸ hM3') hposM) fun b hb hbi hbf v' hv' => ?_
        have hbz : b = fr'.addr z none := addr_eq (hb.trans haidz.symm) hbi hbf
        subst hbz
        have hnew : cellAt M3 (fr'.addr z none) = some nv := by rw [hM3']; exact cellAt_local (by simp; rfl)
        rw [hnew] at hv'; cases hv'
        refine ⟨vz, by rw [cellAt_revoke]; exact cellAt_local halz, fun _ _ _ _ _ hm => ?_⟩
        have hvl := PtVal_loans hPv' hnrpt
        rcases hnv with ⟨-, rfl⟩ | ⟨i, t2, fs2, x, -, hold', rfl, -, rfl⟩
        · have := MutAt_loans hm; rw [hvl] at this; cases this
        · rw [hold0] at hold'; subst hold'
          refine MutAt_set_noref (fun a' l' he => ?_) hm
          subst he; simp [Val.loans] at hvl
      refine hinj _ _ hI3 (hlt _ h0' hI3.mem) (OnlyAt.of_upd (haidz ▸ hM3') hposM) htok ?_
        (hI2.hinv.deref_write hM1.loans hmemK hI2.haidAll hnotok hs) hW
      refine deref_finish (hproj _ hI3) h0' haρ hpρ hkρ hwi hz (htgt a (Or.inl rfl)) hM3' hposM
        (fun b hb => cellAt_setCell_other hs (overlap_false_ovlF hb)) ?_ ?_
      · intro pi' pt' w' hpi' hpt' hok' hw' hpw'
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
          have hx : ∃ kk : Int, x = .int kk := by
            cases pt with
            | base b =>
              rcases PtVal_base.mp hPv' with ⟨rfl, -⟩ | ⟨-, n, hn⟩
              · exact absurd rfl hnpt
              · cases hn; exact ⟨n, rfl⟩
            | adt _ _ => obtain ⟨_, _, _, _, _, _, h3, _⟩ := hPv'; cases h3
          obtain ⟨kk, rfl⟩ := hx
          rw [cellAt_revoke, cellAt_local halz, Option.some.injEq] at hw'
          rw [← hw', ← hold0, hold'] at hpw'
          have hrf : rρ.addr.fld = none := hwi.whole_of_ne hfe
          rw [hrf] at hpi'
          rw [hfa'] at hpiz
          obtain ⟨bb, hbb⟩ := field_of_places hpi' hpt' hpiz hptz
          refine ⟨.con t2 (fs2.set i' (.int kk)), ?_, PtVal_set_int hbb hpw'⟩
          rw [hM3']; exact cellAt_local (live := true) (by simp)
      intro S vz' hvz' hvzok
      obtain ⟨locz, hlocz, hcase⟩ := placeInfo_local hpiz
      have hlz := local_eq hlocz
      rcases hcase with ⟨hfa, hpt1⟩ | ⟨i, fz, hfa, hfz, hpt1⟩
      · -- the target is a whole local
        rcases hnv with ⟨-, rfl⟩ | ⟨i, _, _, _, hfa', -⟩
        · rw [hpt1, ← hlz] at hptz
          rw [toPointee_toTy hptz]
          refine ValOK_of_PtVal (by rw [ptOK_of_erase hptze]; exact hpok') (ne_pt_erase hptze hnpt) ?_
            (PtVal_erase hptze hPv')
          rw [Ty.hasRef_erase (Pointee.toTy_erase hptze)]; exact hnrpt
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
        obtain ⟨kk, hkk⟩ : ∃ n, Val.lf x = .lf (.int n) := by
          rcases PtVal_base.mp hPv' with ⟨rfl, -⟩ | ⟨-, h⟩
          · exact absurd rfl hnpt
          · exact h
        simp only [Val.lf.injEq] at hkk; subst hkk
        have hvz2 : vz' = vz := by
          rw [cellAt_revoke, cellAt_local halz] at hvz'
          cases hvz'; rfl
        rw [hvz2, ← hold0, hold'] at hvzok
        rw [hlz] at hvzok ⊢
        have hb : b = .int := (by simpa [ptOK] using hpok' : b = .int ∨ b = .pt).resolve_right fun e => hnpt (e ▸ rfl)
        exact ValOK_set_int hb hfz hvzok
  · -- a field of a whole target
    simp only [refTarget, hq]
    cases hfa : a.fld with
    | some _ => simp [hfa]; exact Safe.stuck
    | none =>
    simp only [hfa, Option.isNone_none, ite_true, res_bind_ok]
    obtain ⟨hI3, h0', halr⟩ := hfin { a with fld := some j } (Or.inr ⟨j, hfa, rfl⟩)
      (by rw [hadr]; simp [refTarget, hq, hfa])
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
    -- the field is a number, and so is the value written
    have hgi : g = .base .int := by
      have hgb : ∃ gb, g = .base gb := by
        rw [hpty] at hnr
        cases g with
        | base gb => exact ⟨gb, rfl⟩
        | ref k l q => subst hfg; simp [Ty.hasRef, Leaf.subst, Leaf.isRef] at hnr
      obtain ⟨gb, rfl⟩ := hgb
      have hpok2 := hpok
      simp only [ptOK, hd', List.all_eq_true] at hpok2
      have := hpok2 vr (by simp [hvr]) _ (List.mem_of_getElem? hg)
      simp [Leaf.isRef] at this; rw [this]
    subst hgi
    have hct := cellAt_field_of_whole (j := j) hfa hw
    cases hj : fs[j]? with
    | none =>
      simp only [readCell, cellAt_revoke, hct, hj, Option.map_none, res_bind_ok]
      exact Safe.stuck
    | some x0 =>
    obtain ⟨n0, rfl⟩ : ∃ n0, x0 = .int n0 := by
      obtain ⟨hj1, hxe⟩ := List.getElem?_eq_some_iff.mp hj
      have hgj := List.getElem?_eq_some_iff.mp hg
      have h5j := h5 j hgj.1 hj1
      simp only [hgj.2] at h5j
      obtain ⟨n, hn⟩ := h5j
      exact ⟨n, hxe.symm.trans hn⟩
    have hread2 : readCell (revoke M1 (some l0) { a with fld := some j } true) { a with fld := some j } =
        .ok (.lf (.int n0)) :=
      readCell_ok (by rw [cellAt_revoke]; simp [hct, hj]) (by simp)
    simp only [hread2, res_bind_ok]
    cases hs : setCell (revoke M1 (some l0) { a with fld := some j } true) { a with fld := some j } v with
    | none => exact Safe.stuck
    | some M3 =>
    simp only [res_bind_ok]
    refine ⟨rfl, ?_⟩
    have hfint : f = .base .int := by rw [hfg]; rfl
    subst hfint
    have hPv' := hPv (.base .int) rfl (by rw [hpty]; rfl)
    obtain ⟨kk, rfl⟩ := hPv'
    have htok : TokInv (allLa fr stk) M3 :=
      hI3.tok.setCell (a := { a with fld := some j }) hmemK hs (fun _ => HomeOK_nil (v := .lf (.int kk)) rfl)
        (fun _ => rfl)
    have hposM : ∀ pos q, RefAt M3 pos q → RefAt (revoke M1 (some l0) { a with fld := some j } true) pos q :=
      fun _ _ h => RefAt_setCell_noref hs rfl h
    obtain ⟨al, old, nv, hal3, hold, hM3, hnv⟩ := setCell_some hs
    rw [halr] at hal3; cases hal3
    have hM3' := hM3form { a with fld := some j } M3 nv rfl hidx (by rw [hM3])
    rcases hnv with ⟨hfa', -⟩ | ⟨i', t2, fs2, x, hfa', hold', hvx, hil, rfl⟩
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
    have hnewc : cellAt M3 a = some (.con 0 (fs.set j (.int kk))) := by
      have hae : a = fr'.addr z none := by have := hza; rw [hfa] at this; exact this
      rw [hM3', hae]
      exact cellAt_local (live := true) (by simp)
    rw [← hadts] at hpw'
    have hf' : (Pointee.adt a' as').toTy.field env'.adts j = some (.base .int) := by rw [hadts]; exact hf
    have hW : InvW (⟨env, ext, after, st', fr⟩ :: stk) M3 := by
      refine hI3.w.onlyAt (OnlyAt.of_upd (haidz ▸ hM3') hposM) fun b hb hbi hbf v' hv' => ?_
      have hba : b = a := addr_eq hb (hbi.trans hidx.symm) (hbf.trans hfa.symm)
      subst hba
      rw [hnewc] at hv'; cases hv'
      exact ⟨_, by rw [cellAt_revoke]; exact hw, fun _ _ _ _ _ hm => MutAt_set_noref (fun _ _ h => by cases h) hm⟩
    refine hinj _ _ hI3 (hlt _ h0' hI3.mem) (OnlyAt.of_upd (haidz ▸ hM3') hposM) htok ?_
      (hI2.hinv.deref_write (t := { a with fld := some j }) hM1.loans hmemK hI2.haidAll hnotok hs) hW
    refine deref_finish (hproj _ hI3) h0' haρ hpρ hkρ hwi hz (htgt _ (Or.inr ⟨j, hfa, rfl⟩)) hM3' hposM
      (fun b hb => cellAt_setCell_other hs (overlap_false_ovlF hb)) ?_ ?_
    · intro pi' pt' w' hpi' hpt' hok' hw' hpw2
      rw [hρa] at hpi' ⊢
      rw [hpiz] at hpi'; cases hpi'
      rw [hptz] at hpt'; cases hpt'
      exact ⟨_, hnewc, PtVal_erase hptze (PtVal_set_int hf' hpw')⟩
    intro S vz' hvz' hvzok
    obtain ⟨locz, hlocz, hcase⟩ := placeInfo_local hpiz
    have hlz := local_eq hlocz
    rcases hcase with ⟨hfa2, hpt1⟩ | ⟨i, fz, hfa2, hfz, hpt1⟩
    · rw [hpt1, ← hlz] at hptz
      have hvz2 : vz' = .con 0 fs := by
        rw [cellAt_revoke, cellAt_local halz] at hvz'; cases hvz'; exact hvzw
      rw [hvz2] at hvzok
      rw [toPointee_toTy hptz] at hvzok ⊢
      exact ValOK_set_int rfl (field_base_erase hptze hf') hvzok
    · rw [hfa] at hfa2; cases hfa2

end Borrowck.Proof
