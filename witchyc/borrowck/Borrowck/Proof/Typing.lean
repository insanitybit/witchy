import Borrowck.Proof.Chain

/-! Typing of values: monotonicity, loans that survive, places, and transfer between types. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-! Monotonicity in the loan sets. -/

def SetSub (S S' : Lt → LSet) : Prop := ∀ lt L, L ∈ S lt → L ∈ S' lt

theorem CovW.mono {W W' : Loan → Prop} (h : ∀ L, W L → W' L) {rd} (hc : CovW env fr ext W rd) :
    CovW env fr ext W' rd := by
  obtain ⟨L, k, a, pt, hL, hw, hwi, hk⟩ := hc; exact ⟨L, k, a, pt, h L hL, hw, hwi, hk⟩

theorem PinOK.mono {m} {W W' : Loan → Prop} (h : ∀ L, W L → W' L) {rd} (hp : PinOK env fr ext m W rd) :
    PinOK env fr ext m W' rd := by
  intro p rp h1 h2 h3 pos hr
  obtain ⟨L, hL, hw⟩ := hp p rp h1 h2 h3 pos hr
  exact ⟨L, h L hL, hw⟩

theorem ChainOK.mono {m} {W W' : Loan → Prop} (h : ∀ L, W L → W' L) {l} (hc : ChainOK env fr ext m W l) :
    ChainOK env fr ext m W' l := by
  intro d hd
  obtain ⟨rd, h1, h2, h3, h4⟩ := hc d hd
  exact ⟨rd, h1, h2, h3.imp_left (·.mono h), h4.mono h⟩

theorem TopWit.mono {W W' : Loan → Prop} (h : ∀ L, W L → W' L) {k a pt} (hc : TopWit env fr ext W k a pt) :
    TopWit env fr ext W' k a pt := by
  obtain ⟨L, k', a', pt', hL, hw, hk, hs⟩ := hc; exact ⟨L, k', a', pt', h L hL, hw, hk, hs⟩

theorem LVOK_mono {m S S'} (h : SetSub S S') {t v} (hv : LVOK env fr ext m S t v) :
    LVOK env fr ext m S' t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, hw⟩ := hv
    exact ⟨a, l, r, h1, h2, h3, h4, h5, h6.mono (h lt), hw.imp_left (·.mono (h lt))⟩

theorem ValOK_mono {m S S'} (h : SetSub S S') {t v} (hv : ValOK env fr ext m S t v) :
    ValOK env fr ext m S' t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_mono h h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 => LVOK_mono h (h5 i h1 h2)⟩

theorem field_some {adts : List AdtDecl} {a : Nat} {args : List Lt} {i : Nat} {f : Leaf}
    (h : (Ty.adt a args).field adts i = some f) :
    ∃ d vr g, adts[a]? = some d ∧ d.variants = [vr] ∧ vr.fields[i]? = some g ∧ f = g.subst args := by
  simp only [Ty.field, fieldLeaf, recordFields] at h
  cases hd : adts[a]? with
  | none => simp [hd] at h
  | some d =>
    obtain ⟨name, np, vs⟩ := d
    match vs, h with
    | [vr], h =>
      simp only [hd] at h
      cases hg : vr.fields[i]? with
      | none => simp [hg] at h
      | some g =>
        simp [hg] at h
        exact ⟨_, vr, g, rfl, rfl, hg, h.symm⟩
    | [], h => simp [hd] at h
    | _ :: _ :: _, h => simp [hd] at h

theorem SubAt.erase {adts : List AdtDecl} {a' a : Addr} {pt' pt q : Pointee} (h : SubAt adts a' pt' a pt)
    (he : q.erase = pt.erase) : SubAt adts a' pt' a q := by
  rcases h with ⟨h1, h2⟩ | ⟨h1, j, f, h2, hf, hpt⟩
  · exact Or.inl ⟨h1, he.trans h2⟩
  · refine Or.inr ⟨h1, j, f, h2, hf, ?_⟩
    rw [hpt]
    cases f with
    | ref k l p => simp [Ty.toPointee] at hpt
    | base b =>
      simp [Ty.toPointee] at hpt; subst hpt
      cases q <;> simp_all [Pointee.erase]

theorem TopWit.erase {W k a pt q} (h : TopWit env fr ext W k a pt) (he : q.erase = pt.erase) :
    TopWit env fr ext W k a q := by
  obtain ⟨L, k', a', pt', hL, hw, hk, hsub⟩ := h
  exact ⟨L, k', a', pt', hL, hw, hk, hsub.erase he⟩

theorem HeapTop.erase {m l a pt q} (h : HeapTop m l a pt) (he : q.erase = pt.erase) : HeapTop m l a q := by
  obtain ⟨rfl, h2, h3⟩ := h
  refine ⟨?_, h2, h3⟩
  cases q <;> simp_all [Pointee.erase]

theorem Pure.of_spare {m m' : Mem} (ht : LoanTree m) {l : Nat} (hs : ∀ d ∈ chainOf m l, m'.loans d = m.loans d)
    (h : Pure m' l) : Pure m l := by
  intro e he re q rq hre hq hrq
  have hqc := chainOf_trans' ht he hre hq
  exact h e (by rw [chainOf_spare hs]; exact he) re q rq (by rw [hs e he]; exact hre) hq
    (by rw [hs q hqc]; exact hrq)

theorem HeapTop.keep {m m' : Mem} (ht : LoanTree m) {l a pt} (hs : ∀ d ∈ chainOf m l, m'.loans d = m.loans d)
    (h : HeapTop m l a pt) : HeapTop m' l a pt :=
  ⟨h.1, h.2.1, fun hp => h.2.2 (Pure.of_spare ht hs hp)⟩

theorem HeapTop.congr {m m' : Mem} (hlo : m'.loans = m.loans) {l a pt} (h : HeapTop m l a pt) :
    HeapTop m' l a pt :=
  ⟨h.1, h.2.1, fun hp => h.2.2 (Pure.congr hlo.symm hp)⟩

/-! Loans that survive. -/

/-- A step keeps a chain: its loans keep their records, and its `&mut` parents gain no holder. -/
theorem ChainOK.keep {m m' W l} (ht : LoanTree m) (hc : ChainOK env fr ext m W l)
    (hs : ∀ d ∈ chainOf m l, m'.loans d = m.loans d)
    (hpos : ∀ e ∈ chainOf m l, ∀ re p, m.loans e = some re → re.parent = some p → MutL m p →
      ∀ pos, RefAt m' pos p → RefAt m pos p) :
    ChainOK env fr ext m' W l := by
  intro d hd
  rw [chainOf_spare hs] at hd
  obtain ⟨rd, hrd, ha, hcov, hpin⟩ := hc d hd
  refine ⟨rd, by rw [hs d hd]; exact hrd, ha,
    hcov.imp_right (impure_keep ht fun x hx => hs x (chainOf_trans ht l d hd x hx)), ?_⟩
  intro p rp hp hrp hk pos hr
  have hpc := chainOf_trans' ht hd hrd hp
  rw [hs p hpc] at hrp
  exact hpin p rp hp hrp hk pos (hpos d hd rd p hrd hp ⟨rp, hrp, hk⟩ pos hr)

/-- No `&mut` parent on `l`'s chain gains a holder from `m` to `m'`. -/
def NoNew (m m' : Mem) (l : Nat) : Prop :=
  ∀ e ∈ chainOf m l, ∀ re p, m.loans e = some re → re.parent = some p → MutL m p →
    ∀ pos, RefAt m' pos p → RefAt m pos p

theorem NoNew.of_pos {m m' : Mem} (h : ∀ pos p, MutL m p → RefAt m' pos p → RefAt m pos p) (l : Nat) :
    NoNew m m' l := fun _ _ _ p _ _ hm pos hr => h pos p hm hr

/-- The same loan table, and no new holder of a `&mut` parent on the chain. -/
theorem ChainOK.congr' {m m' W l} (hlo : m'.loans = m.loans)
    (hpos : NoNew m m' l) (hc : ChainOK env fr ext m W l) :
    ChainOK env fr ext m' W l := by
  intro d hd
  rw [chainOf_congr hlo] at hd
  obtain ⟨rd, hrd, ha, hcov, hpin⟩ := hc d hd
  refine ⟨rd, by rw [hlo]; exact hrd, ha, hcov.imp_right fun h hp => h (Pure.congr hlo.symm hp),
    fun p rp hp hrp hk pos hr => ?_⟩
  rw [hlo] at hrp
  exact hpin p rp hp hrp hk pos (hpos d hd rd p hrd hp ⟨rp, hrp, hk⟩ pos hr)

/-- The same loan table, and no new holder. -/
theorem ChainOK.congr {m m' W l} (hlo : m'.loans = m.loans)
    (hpos : ∀ pos p, MutL m p → RefAt m' pos p → RefAt m pos p) (hc : ChainOK env fr ext m W l) :
    ChainOK env fr ext m' W l := hc.congr' hlo (NoNew.of_pos hpos l)

/-- Every chain in force for sets whose sites satisfy `C` keeps its records, and no cell gains a
reference. -/
def KeepFor (env : Env) (fr : Frame) (ext : Ext) (C : Nat → Prop) (m m' : Mem) : Prop :=
  (∀ W : Loan → Prop, (∀ n, W (.site n) → C n) → ∀ l, ChainOK env fr ext m W l →
    ∀ d ∈ chainOf m l, m'.loans d = m.loans d) ∧
  (∀ pos p, MutL m p → RefAt m' pos p → RefAt m pos p) ∧ (∀ p, MutL m p → MutL m' p)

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

/-- A step keeps the chain of `l` for the sets `S`. -/
def Keeps (env : Env) (fr : Frame) (ext : Ext) (S : Lt → LSet) (m m' : Mem) (l : Nat) : Prop :=
  ∀ lt, ChainOK env fr ext m (· ∈ S lt) l → (∀ d ∈ chainOf m l, m'.loans d = m.loans d) ∧
    ∀ e ∈ chainOf m l, ∀ re p, m.loans e = some re → re.parent = some p → MutL m p →
      ∀ pos, RefAt m' pos p → RefAt m pos p

theorem refOf_mem_loans {fs : List LV} {i : Nat} (hi : i < fs.length) {tg a l}
    (h : fs[i] = .ref a l) : l ∈ (Val.con tg fs).loans := by
  rw [loans_con]; exact List.mem_filterMap.mpr ⟨fs[i], List.getElem_mem hi, by rw [h]; rfl⟩

/-- A value whose chains a step keeps. -/
theorem LVOK_keep' {m m' S} (ht : LoanTree m) {t lv}
    (hk : ∀ a l, lv = .ref a l → Keeps env fr ext S m m' l)
    (hv : LVOK env fr ext m S t lv) (htk : TokKeep m m') :
    LVOK env fr ext m' S t lv := by
  cases t with
  | base b => exact BaseVal_keep htk hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, hw⟩ := hv
    obtain ⟨hs, hpos⟩ := hk a l h1 lt h6
    refine ⟨a, l, r, h1, ?_, h3, h4, h5, h6.keep ht hs hpos, hw.imp_right (·.keep ht hs)⟩
    rw [hs l (mem_chainOf_self m l)]; exact h2

theorem ValOK_keep' {m m' S} (ht : LoanTree m) {t v}
    (hk : ∀ l ∈ v.loans, Keeps env fr ext S m m' l)
    (hv : ValOK env fr ext m S t v) (htk : TokKeep m m') :
    ValOK env fr ext m' S t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_keep' ht (fun a l he => hk l (by subst h1 he; simp [Val.loans])) h2 htk⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 =>
      LVOK_keep' ht (fun a l he => hk l (by subst h3; exact refOf_mem_loans h2 he)) (h5 i h1 h2) htk⟩

theorem KeepFor.keeps {C m m' S} (hk : KeepFor env fr ext C m m') (hS : SitesIn S C) (l : Nat) :
    Keeps env fr ext S m m' l :=
  fun lt hc => ⟨hk.1 _ (fun n hn => hS lt n hn) l hc, fun _ _ _ p _ _ hm pos hr => hk.2.1 pos p hm hr⟩

theorem LVOK_keep {m m' S C} (ht : LoanTree m) (hk : KeepFor env fr ext C m m') (hS : SitesIn S C) {t v}
    (hv : LVOK env fr ext m S t v) (htk : TokKeep m m' := by exact TokKeep.of_eq (by first | rfl | simp)) :
    LVOK env fr ext m' S t v :=
  LVOK_keep' ht (fun _ l _ => hk.keeps hS l) hv htk

theorem ValOK_keep {m m' S C} (ht : LoanTree m) (hk : KeepFor env fr ext C m m') (hS : SitesIn S C) {t v}
    (hv : ValOK env fr ext m S t v) (htk : TokKeep m m' := by exact TokKeep.of_eq (by first | rfl | simp)) :
    ValOK env fr ext m' S t v :=
  ValOK_keep' ht (fun l _ => hk.keeps hS l) hv htk

theorem KeepFor.trans {C m m1 m2} (ht : LoanTree m) (h1 : KeepFor env fr ext C m m1)
    (h2 : KeepFor env fr ext C m1 m2) : KeepFor env fr ext C m m2 := by
  refine ⟨fun W hW l hc d hd => ?_, fun pos p hm h => h1.2.1 pos p hm (h2.2.1 pos p (h1.2.2 p hm) h),
    fun p hm => h2.2.2 p (h1.2.2 p hm)⟩
  have hs1 := h1.1 W hW l hc
  have hc1 := hc.keep ht hs1 (fun _ _ _ p _ _ hm pos hr => h1.2.1 pos p hm hr)
  have hs2 := h2.1 W hW l hc1
  rw [← chainOf_spare hs1] at hd
  rw [hs2 d hd, hs1 d (by rwa [chainOf_spare hs1] at hd)]

theorem KeepFor.weaken {C C' m m'} (h : KeepFor env fr ext C m m') (hc : ∀ n, C' n → C n) :
    KeepFor env fr ext C' m m' :=
  ⟨fun W hW l hl => h.1 W (fun n hn => hc n (hW n hn)) l hl, h.2⟩

theorem KeepFor.refl {C m} : KeepFor env fr ext C m m :=
  ⟨fun _ _ _ _ _ _ => rfl, fun _ _ _ h => h, fun _ h => h⟩

/-! What a reference to a record points at, typed except at token fields. -/

theorem Leaf.hasTok_subst (f : Leaf) (as : List Lt) : (f.subst as).hasTok = f.hasTok := by
  cases f <;> rfl

theorem TgtVal.imp {env' : Env} {fr' : Frame} {ext' : Ext} {m m' S S'} {b : Nat} {as as' : List Lt} {w : Val}
    (hadts : env'.adts = env.adts)
    (h : ∀ (f : Leaf) lv, (∀ a l, lv = .ref a l → l ∈ w.loans) →
      LVOK env fr ext m S (f.subst as) lv → LVOK env' fr' ext' m' S' (f.subst as') lv)
    (hv : TgtVal env fr ext m S b as w) : TgtVal env' fr' ext' m' S' b as' w := by
  obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
  refine ⟨tag, fs, d, vr, by rw [hadts]; exact h1, h2, h3, h4, fun i hi1 hi2 => ?_⟩
  exact (h5 i hi1 hi2).imp_right
    (h _ _ (fun a l he => by subst h3; exact refOf_mem_loans hi2 he))

theorem ValOK.tgt {m S} {b : Nat} {as : List Lt} {w : Val} (h : ValOK env fr ext m S (.adt b as) w) :
    TgtVal env fr ext m S b as w := by
  obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := h
  exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i hi1 hi2 => Or.inr (h5 i hi1 hi2)⟩

theorem TgtVal.valOK {m S} {b : Nat} {as : List Lt} {w : Val} (h : TgtVal env fr ext m S b as w)
    (hn : (Pointee.adt b as).toTy.hasTok env.adts = false) : ValOK env fr ext m S (.adt b as) w := by
  obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := h
  refine ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i hi1 hi2 => (h5 i hi1 hi2).resolve_left ?_⟩
  have hm := mem_adtFields h1 (List.mem_of_getElem? h2) (List.getElem_mem hi1)
  simp only [Pointee.toTy, Ty.hasTok, List.any_eq_false] at hn
  rintro ⟨e, -⟩; exact hn _ hm e

/-- A field of a target that is not a token is typed. -/
theorem TgtVal.field {m S} {b : Nat} {as : List Lt} {tag : Nat} {fs : List LV} {d : AdtDecl} {vr : Variant}
    {j : Nat} {g : Leaf} {x : LV} (h : TgtVal env fr ext m S b as (.con tag fs))
    (hd : env.adts[b]? = some d) (hvr : d.variants[tag]? = some vr) (hg : vr.fields[j]? = some g)
    (hx : fs[j]? = some x) (hnt : ∀ t, x ≠ .tok t) : LVOK env fr ext m S (g.subst as) x := by
  obtain ⟨tag', fs', d', vr', h1, h2, h3, h4, h5⟩ := h
  simp only [Val.con.injEq] at h3; obtain ⟨rfl, rfl⟩ := h3
  rw [hd] at h1; cases h1
  rw [hvr] at h2; cases h2
  obtain ⟨hj1, rfl⟩ := List.getElem?_eq_some_iff.mp hg
  obtain ⟨hj2, rfl⟩ := List.getElem?_eq_some_iff.mp hx
  exact (h5 j hj1 hj2).resolve_left fun ⟨_, t, e⟩ => hnt t e

/-- A step that keeps the typing of every value holding only loans of `w` keeps `w`'s. -/
theorem TgtVal.of_val {env' : Env} {fr' : Frame} {ext' : Ext} {m m' S S'} {b : Nat} {as : List Lt} {w : Val}
    (hadts : env'.adts = env.adts)
    (h : ∀ (t : Ty) (u : Val), (∀ l ∈ u.loans, l ∈ w.loans) → ValOK env fr ext m S t u →
      ValOK env' fr' ext' m' S' t u)
    (hv : TgtVal env fr ext m S b as w) : TgtVal env' fr' ext' m' S' b as w := by
  refine TgtVal.imp hadts (fun f lv hl hf => ?_) hv
  have := h (.leaf (f.subst as)) (.lf lv) (fun l hl' => by
    cases lv with
    | ref a l0 => rw [refOf_lf, List.mem_singleton] at hl'; subst hl'; exact hl a _ rfl
    | _ => simp [Val.loans] at hl') ⟨lv, rfl, hf⟩
  obtain ⟨lv', e, h'⟩ := this
  cases e; exact h'

theorem TgtVal_keep' {m m' S} (ht : LoanTree m) {b as w}
    (hk : ∀ l ∈ w.loans, Keeps env fr ext S m m' l)
    (hv : TgtVal env fr ext m S b as w) (htk : TokKeep m m') : TgtVal env fr ext m' S b as w :=
  TgtVal.imp rfl (fun _ _ hl h => LVOK_keep' ht (fun a l he => hk l (hl a l he)) h htk) hv

theorem TgtVal_keep {m m' S C} (ht : LoanTree m) (hk : KeepFor env fr ext C m m') (hS : SitesIn S C) {b as w}
    (hv : TgtVal env fr ext m S b as w) (htk : TokKeep m m' := by exact TokKeep.of_eq (by first | rfl | simp)) :
    TgtVal env fr ext m' S b as w :=
  TgtVal_keep' ht (fun l _ => hk.keeps hS l) hv htk

theorem TgtVal_mono {m S S'} (h : SetSub S S') {b as w} (hv : TgtVal env fr ext m S b as w) :
    TgtVal env fr ext m S' b as w :=
  TgtVal.imp rfl (fun _ _ _ h' => LVOK_mono h h') hv

/-! Pointees. -/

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
      obtain ⟨a, ln, r, h1, h2, h3, h4, h5, h6, hw⟩ := hv
      exact ⟨a, ln, r, h1, h2, h3, h4, h5, h6.mono (hmap _ l' p' l p rfl rfl),
        (hw.imp (·.erase he) (·.erase he)).imp_left (·.mono (hmap _ l' p' l p rfl rfl))⟩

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

theorem TgtVal_transfer {m S S'} (hS : ∀ L, L ∉ S .static) {b : Nat} {dargs sargs : List Lt}
    (hlen : dargs.length = sargs.length)
    (hmap : ∀ dl sl, (dl, sl) ∈ dargs.zip sargs → ∀ L, L ∈ S sl → L ∈ S' dl)
    {v} (hv : TgtVal env fr ext m S b sargs v) : TgtVal env fr ext m S' b dargs v := by
  refine TgtVal.imp rfl (fun f lv _ hf => ?_) hv
  refine LVOK_transfer hS ?_ ?_ hf
  · cases f with
    | base b => rfl
    | ref k l p =>
      cases p <;> simp [Leaf.subst, Leaf.erase, Pointee.subst, Pointee.erase]
  · intro k ld pd ls ps hd hs n hn
    cases f with
    | base b => simp [Leaf.subst] at hd
    | ref k0 l0 p0 =>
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

theorem LVOK_tokmap' {m m' S} (hlo : m'.loans = m.loans)
    {t : Leaf} {lv : LV} (hpos : ∀ a l, lv = .ref a l → NoNew m m' l)
    (h : ∀ x, lv = .tok x → ∀ r, m.toks x = some r → r.alive = true →
      ∃ r', m'.toks x = some r' ∧ r'.alive = true ∧ r'.kind = r.kind)
    (hv : LVOK env fr ext m S t lv) : LVOK env fr ext m' S t lv := by
  cases t with
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, hw⟩ := hv
    exact ⟨a, l, r, h1, by rw [hlo]; exact h2, h3, h4, h5, h6.congr' hlo (hpos a l h1), hw.imp_right (·.congr hlo)⟩
  | base b =>
    cases b <;> simp only [LVOK, BaseVal, TokVal] at hv ⊢
    all_goals first
      | exact hv
      | (obtain ⟨x, r, rfl, h1, h2, h3⟩ := hv
         obtain ⟨r', h1', h2', h3'⟩ := h x rfl r h1 h2
         exact ⟨x, r', rfl, h1', h2', h3'.trans h3⟩)

theorem ValOK_tokmap' {m m' S} (hlo : m'.loans = m.loans)
    {t : Ty} {v : Val} (hpos : ∀ l ∈ v.loans, NoNew m m' l)
    (h : ∀ x ∈ v.toks, ∀ r, m.toks x = some r → r.alive = true →
      ∃ r', m'.toks x = some r' ∧ r'.alive = true ∧ r'.kind = r.kind)
    (hv : ValOK env fr ext m S t v) : ValOK env fr ext m' S t v := by
  cases t with
  | leaf l =>
    obtain ⟨lv, rfl, hlv⟩ := hv
    refine ⟨lv, rfl, LVOK_tokmap' hlo (fun a l e => hpos l (by subst e; simp [Val.loans]))
      (fun x hx => h x (by subst hx; simp [Val.toks])) hlv⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := hv
    refine ⟨tag, fs, d, vr, h1, h2, rfl, h4, fun i hi1 hi2 => LVOK_tokmap' hlo
      (fun a l e => hpos l (refOf_mem_loans hi2 e)) ?_ (h5 i hi1 hi2)⟩
    intro x hx
    apply h x
    simp only [Val.toks, List.mem_filterMap]
    exact ⟨fs[i], List.getElem_mem hi2, by rw [hx]⟩

theorem ValOK_tokmap {m m' S} (hlo : m'.loans = m.loans) (hpos : ∀ pos p, MutL m p → RefAt m' pos p → RefAt m pos p)
    {t : Ty} {v : Val}
    (h : ∀ x ∈ v.toks, ∀ r, m.toks x = some r → r.alive = true →
      ∃ r', m'.toks x = some r' ∧ r'.alive = true ∧ r'.kind = r.kind)
    (hv : ValOK env fr ext m S t v) : ValOK env fr ext m' S t v :=
  ValOK_tokmap' hlo (fun l _ => NoNew.of_pos hpos l) h hv

/-- The type of a value depends only on the loan and token tables and the cells. -/
theorem ValOK_congr {m m' S} (hlo : m'.loans = m.loans) (htk : m'.toks = m.toks)
    (ha : m'.allocs = m.allocs) {t : Ty} {v : Val}
    (hv : ValOK env fr ext m S t v) : ValOK env fr ext m' S t v :=
  ValOK_tokmap hlo (fun pos p _ h => (RefAt.loans_congr ha).mp h) (fun x _ r h ha => TokKeep.of_eq htk x r h ha) hv

end Borrowck.Proof
