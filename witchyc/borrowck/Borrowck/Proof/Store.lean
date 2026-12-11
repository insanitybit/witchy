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

theorem SetSubW.wit {S S'} (h : SetSubW env S S') {lt L k a pt} (hL : L ∈ S lt)
    (hw : Wit env fr ext L k a pt) : L ∈ S' lt := by
  cases L with
  | site n => obtain ⟨si, pi, hsi, -, hd, -⟩ := hw; exact h.1 _ _ _ hL hsi hd
  | sym i => exact h.2 _ _ hL

/-- Every pin a chain of `l` uses for the sets `S` is still in `S'`. -/
def PinsKept (env : Env) (fr : Frame) (ext : Ext) (m : Mem) (S S' : Lt → LSet) (l : Nat) : Prop :=
  ∀ lt, ∀ e ∈ chainOf m l, ∀ re p rp, m.loans e = some re → re.parent = some p → m.loans p = some rp →
    rp.kind = .mut → ∀ pos L, RefAt m pos p → L ∈ S lt → PinW env fr ext L rp re pos → L ∈ S' lt

theorem ChainOK.drop {m S S'} (h : SetSubW env S S') {lt l} (hk : PinsKept env fr ext m S S' l)
    (hc : ChainOK env fr ext m (· ∈ S lt) l) : ChainOK env fr ext m (· ∈ S' lt) l := by
  intro d hd
  obtain ⟨rd, hrd, ha, hcov, hpin⟩ := hc d hd
  refine ⟨rd, hrd, ha, hcov.imp_left fun ⟨L, k, a, pt, hL, hw, hwi, hkk⟩ => ⟨L, k, a, pt, h.wit hL hw, hw, hwi, hkk⟩,
    fun p rp hp hrp hmk pos hr => ?_⟩
  obtain ⟨L', hL', hpw⟩ := hpin p rp hp hrp hmk pos hr
  exact ⟨L', hk lt d hd rd p rp hrd hp hrp hmk pos L' hr hL' hpw, hpw⟩

theorem LVOK_mono_w {m S S'} (h : SetSubW env S S') {t lv}
    (hk : ∀ a l, lv = .ref a l → PinsKept env fr ext m S S' l) (hv : LVOK env fr ext m S t lv) :
    LVOK env fr ext m S' t lv := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, htop⟩ := hv
    exact ⟨a, l, r, h1, h2, h3, h4, h5, h6.drop h (hk a l h1), htop.imp_left
      fun ⟨L, k', a', pt', hL, hw, hkk, hsub⟩ => ⟨L, k', a', pt', h.wit hL hw, hw, hkk, hsub⟩⟩

theorem ValOK_mono_w {m S S'} (h : SetSubW env S S') {t v}
    (hk : ∀ l ∈ v.loans, PinsKept env fr ext m S S' l) (hv : ValOK env fr ext m S t v) :
    ValOK env fr ext m S' t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_mono_w h (fun a l he => hk l (by subst h1 he; simp [Val.loans])) h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i h1 h2 =>
      LVOK_mono_w h (fun a l he => hk l (by subst h3; exact refOf_mem_loans h2 he)) (h5 i h1 h2)⟩

/-- Sets that keep every member: every pin is kept. -/
theorem PinsKept.of_sub {m S S'} (h : SetSub S S') (l : Nat) : PinsKept env fr ext m S S' l :=
  fun lt _ _ _ _ _ _ _ _ _ _ L _ hL _ => h lt L hL

/-! Dropping the loans taken through a reference. -/

theorem killThrough_length (st : AState) (x : Nat) (pf : Option Nat) :
    (killThrough env st x pf).length = st.length := by
  simp [killThrough]

theorem getH_killThrough {st : AState} {x y : Nat} {pf : Option Nat} (hy : y < st.length) :
    getH (killThrough env st x pf) y =
      { getH st y with slots := (getH st y).slots.map fun s => s.filter fun l => !deadThrough env x pf l } := by
  simp [killThrough, getH, List.getD_eq_getElem?_getD, hy]

theorem setSubW_filter (S : Lt → LSet) (x : Nat) (pf : Option Nat) :
    SetSubW env S (fun lt => (S lt).filter fun l => !deadThrough env x pf l) := by
  refine ⟨fun lt n si hn hsi hd => List.mem_filter.mpr ⟨hn, ?_⟩, fun lt i hn => List.mem_filter.mpr ⟨hn, by simp [deadThrough]⟩⟩
  simp [deadThrough, hsi, hd]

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


theorem MutL.of_revoke {m : Mem} {p via a w} (h : MutL (Sem.revoke m via a w) p) : MutL m p := by
  obtain ⟨r, h1, h2⟩ := h
  obtain ⟨r0, h0, hk, -⟩ := revoke_loans_some h1
  exact ⟨r0, h0, hk ▸ h2⟩

theorem isMutB_revoke (m : Mem) via a w : isMutB (Sem.revoke m via a w) = isMutB m := by
  funext q
  apply Bool.eq_iff_iff.mpr
  rw [isMutB_iff, isMutB_iff]
  exact ⟨MutL.of_revoke, MutL.revoke⟩

theorem mem_mutLoans_one {m : Mem} {v : Val} {p : Nat} : p ∈ mutLoans m [v] ↔ p ∈ v.loans ∧ MutL m p := by
  simp [mutLoans, isMutB_iff]

/-- The sets a kill keeps drop only reborrows through `x`. -/
theorem dead_of_filtered {h : Holder} {x : Nat} {pf : Option Nat} {lt L} (hL : L ∈ h.set lt)
    (hL' : L ∉ ({ h with slots := h.slots.map fun s => s.filter fun l => !deadThrough env x pf l } : Holder).set lt) :
    ∃ n si, L = .site n ∧ env.site n = some si ∧ si.place.root = x ∧ si.place.deref = true ∧
      (pf = none ∨ si.place.pf = pf) := by
  cases lt with
  | static => simp [Holder.set] at hL
  | v j =>
    simp only [Holder.set, List.getD_eq_getElem?_getD, List.getElem?_map] at hL hL'
    cases hs : h.slots[j]? with
    | none => simp [hs] at hL
    | some s =>
      simp only [hs, Option.getD_some, Option.map_some] at hL hL'
      have hd : deadThrough env x pf L = true := by
        cases hdd : deadThrough env x pf L
        · exact absurd (List.mem_filter.mpr ⟨hL, by simp [hdd]⟩) hL'
        · rfl
      cases L with
      | sym i => simp [deadThrough] at hd
      | site n =>
        cases hsi : env.site n with
        | none => simp [deadThrough, hsi] at hd
        | some si =>
          simp [deadThrough, hsi] at hd
          exact ⟨n, si, rfl, hsi, hd.1.1, hd.1.2, by
            rcases hd.2 with h | h
            · exact Or.inl h
            · exact Or.inr h⟩

/-- A pin a kill drops was at the holder written. -/
theorem pin_dead {h : Holder} {x : Nat} {pf : Option Nat} {lt L rp rd pos} (hL : L ∈ h.set lt)
    (hL' : L ∉ ({ h with slots := h.slots.map fun s => s.filter fun l => !deadThrough env x pf l } : Holder).set lt)
    (hpw : PinW env fr ext L rp rd pos) : ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) := by
  obtain ⟨n, si, rfl, hsi, hroot, -, hpf⟩ := dead_of_filtered hL hL'
  obtain ⟨si', hsi', -, -, hpos, -, -⟩ := hpw
  rw [hsi] at hsi'; cases hsi'
  exact ⟨si.place.pf, by rw [hpos, hroot], hpf⟩

/-- After a store of `v`, a chain without an edge out of `v`'s `&mut` loans keeps every pin
the store does not drop, and the dropped ones held none of its parents. -/
theorem pinsKept_store {m M m' : Mem} {Dead : Addr → Prop} {v : Val} {S S' : Lt → LSet} {l : Nat}
    (hd : Deact m.loans M.loans) (hlo : m'.loans = M.loans)
    (hRA : ∀ pos p, RefAt m' pos p → (RefAt m pos p ∧ ¬ Dead pos) ∨ p ∈ v.loans)
    (hdead : ∀ lt L, L ∈ S lt → L ∉ S' lt → ∀ rp rd pos, PinW env fr ext L rp rd pos → Dead pos)
    (hno : ∀ p ∈ v.loans, MutL m p → NoEdge m (· = l) p) : PinsKept env fr ext m' S S' l := by
  intro lt e he re p rp hre hp hrp hk' pos L hr hL hpw
  by_cases hL' : L ∈ S' lt
  · exact hL'
  have hD := hdead lt L hL hL' rp re pos hpw
  rcases hRA _ p hr with ⟨-, hne⟩ | hpv
  · exact (hne hD).elim
  · exfalso
    rw [chainOf_congr hlo, chainOf_deact hd] at he
    rw [hlo] at hre hrp
    obtain ⟨r0, h0, -, -, hpar, -⟩ := hd.1 e re hre
    obtain ⟨rp0, hp0, hkp, -⟩ := hd.1 p rp hrp
    exact hno p hpv ⟨rp0, hp0, hkp ▸ hk'⟩ l rfl e he r0 h0 (hpar ▸ hp)

/-- A value held across the store of `v` into local `x`: its chains keep their records, gain no
holder of a parent, and lose only pins at `x`, which hold no parent of theirs. -/
theorem store_keep {m M m' : Mem} {Dead : Addr → Prop} {v w : Val} {S S' : Lt → LSet} {t : Ty}
    {C : Nat → Prop} (hm : MemOK env fr m) (hk : KeepFor env fr ext C m M) (hd : Deact m.loans M.loans)
    (hlo : m'.loans = M.loans) (htk : TokKeep m m')
    (hRA : ∀ pos p, RefAt m' pos p → (RefAt m pos p ∧ ¬ Dead pos) ∨ p ∈ v.loans)
    (hS : SitesIn S C) (hsub : SetSubW env S S')
    (hdead : ∀ lt L, L ∈ S lt → L ∉ S' lt → ∀ rp rd pos, PinW env fr ext L rp rd pos → Dead pos)
    (hno : ∀ l ∈ w.loans, ∀ p ∈ v.loans, MutL m p → NoEdge m (· = l) p)
    (hw : ValOK env fr ext m S t w) : ValOK env fr ext m' S' t w := by
  have h1 : ValOK env fr ext m' S t w := by
    refine ValOK_keep' hm.loans (fun l hl lt hc =>
      ⟨fun d hd => by rw [hlo]; exact hk.1 _ (fun n hn => hS lt n hn) l hc d hd, ?_⟩) hw htk
    intro e he re p hre hp hmp pos hr
    rcases hRA pos p hr with ⟨h, -⟩ | hpv
    · exact h
    · exact absurd hp (hno l hl p hpv hmp l rfl e he re hre)
  exact ValOK_mono_w hsub (fun l hl => pinsKept_store hd hlo hRA hdead (fun p hp hmp => hno l hl p hp hmp)) h1

/-- A step keeps the chains for sets whose sites satisfy `C`, and only loans of `N` gain a
holder. -/
def KeepN (env : Env) (fr : Frame) (ext : Ext) (C N : Nat → Prop) (m m' : Mem) : Prop :=
  (∀ W : Loan → Prop, (∀ n, W (.site n) → C n) → ∀ l, ChainOK env fr ext m W l →
    ∀ d ∈ chainOf m l, m'.loans d = m.loans d) ∧
  (∀ pos p, MutL m p → RefAt m' pos p → RefAt m pos p ∨ N p) ∧ (∀ p, MutL m p → MutL m' p)

theorem KeepN.keeps {C N m m' S} (hk : KeepN env fr ext C N m m') (hS : SitesIn S C) {l : Nat}
    (hno : ∀ p, N p → NoEdge m (· = l) p) : Keeps env fr ext S m m' l :=
  fun lt hc => ⟨hk.1 _ (fun n hn => hS lt n hn) l hc, fun e he re p hre hp hm pos hr =>
    (hk.2.1 pos p hm hr).elim id fun hn => absurd hp (hno p hn l rfl e he re hre)⟩

theorem MemOK.congr {m m'} (hm : MemOK env fr m) (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA)
    (hl : m'.loans = m.loans) (hL : m'.nextL = m.nextL) : MemOK env fr m' :=
  hm.deact ha hA hL (by rw [hl]; exact Deact.refl _)

theorem setHomes_toks (m : Mem) (v : Val) (aid : Nat) :
    ∀ t r, m.toks t = some r → r.alive = true →
      ∃ r', (setHomes m v aid).toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind :=
  (Frozen.setHomes [] m v aid).toks

/-! `InvW` across the loan-set filter of an overwrite (`killThrough`) and across a store. -/

theorem WInc.filter {env' : Env} {fr' : Frame} {ext' : Ext} {S S' : LSet} {g g' : Loan → Bool}
    {D : Addr → Prop} (h : WInc env fr ext S env' fr' ext' S')
    (hA : ∀ L' ∈ S', g' L' = false → (∀ k a pt, ¬ Wit env' fr' ext' L' k a pt) ∧
      ∀ rp rd pos, PinW env' fr' ext' L' rp rd pos → D pos)
    (hB : ∀ L ∈ S, g L = true → ∀ rp rd pos, PinW env fr ext L rp rd pos → ¬ D pos) :
    WInc env fr ext (S.filter g) env' fr' ext' (S'.filter g') := by
  refine ⟨fun L hL k a pt hw => ?_, fun L hL rp rd pos hp => ?_⟩
  · obtain ⟨hL, hg⟩ := List.mem_filter.mp hL
    obtain ⟨L', hL', hw'⟩ := h.1 L hL k a pt hw
    refine ⟨L', List.mem_filter.mpr ⟨hL', ?_⟩, hw'⟩
    cases hg' : g' L'
    · exact absurd hw' ((hA L' hL' hg').1 k a pt)
    · rfl
  · obtain ⟨hL, hg⟩ := List.mem_filter.mp hL
    obtain ⟨L', hL', hp'⟩ := h.2 L hL rp rd pos hp
    refine ⟨L', List.mem_filter.mpr ⟨hL', ?_⟩, hp'⟩
    cases hg' : g' L'
    · exact absurd ((hA L' hL' hg').2 rp rd pos hp') (hB L hL hg rp rd pos hp)
    · rfl

theorem WInc.filter_right {env' : Env} {fr' : Frame} {ext' : Ext} {S S' : LSet} {g' : Loan → Bool}
    {D : Addr → Prop} (h : WInc env fr ext S env' fr' ext' S')
    (hA : ∀ L' ∈ S', g' L' = false → (∀ k a pt, ¬ Wit env' fr' ext' L' k a pt) ∧
      ∀ rp rd pos, PinW env' fr' ext' L' rp rd pos → D pos)
    (hB : ∀ L ∈ S, ∀ rp rd pos, PinW env fr ext L rp rd pos → ¬ D pos) :
    WInc env fr ext S env' fr' ext' (S'.filter g') := by
  have := h.filter (g := fun _ => true) hA fun L hL _ => hB L hL
  have he : S.filter (fun _ => true) = S := List.filter_eq_self.mpr fun _ _ => rfl
  rwa [he] at this

theorem WInc.filter_left {env' : Env} {fr' : Frame} {ext' : Ext} {S S' : LSet} {g : Loan → Bool}
    (h : WInc env fr ext S env' fr' ext' S') : WInc env fr ext (S.filter g) env' fr' ext' S' :=
  h.mono (fun _ hn => (List.mem_filter.mp hn).1) fun _ hn => hn

theorem set_killH (h : Holder) (x : Nat) (pf : Option Nat) (lt : Lt) :
    ({ h with slots := h.slots.map fun s => s.filter fun l => !deadThrough env x pf l } : Holder).set lt =
      (h.set lt).filter fun l => !deadThrough env x pf l := by
  cases lt with
  | static => simp [Holder.set]
  | v j =>
    simp only [Holder.set, List.getD_eq_getElem?_getD, List.getElem?_map]
    cases h.slots[j]? <;> simp

theorem getH_killThrough' (st : AState) (x y : Nat) (pf : Option Nat) :
    getH (killThrough env st x pf) y =
      { getH st y with slots := (getH st y).slots.map fun s => s.filter fun l => !deadThrough env x pf l } := by
  by_cases hy : y < st.length
  · exact getH_killThrough hy
  · have h1 : getH st y = default := by
      simp [getH, List.getD_eq_getElem?_getD, List.getElem?_eq_none (Nat.le_of_not_lt hy)]
    have h2 : getH (killThrough env st x pf) y = default := by
      simp [getH, killThrough, List.getD_eq_getElem?_getD, List.getElem?_eq_none (Nat.le_of_not_lt hy)]
    rw [h1, h2]; rfl

theorem addr_inj {x y : Nat} {pf pf' : Option Nat} (hn : fr.la.Nodup) (hx : x < fr.la.length)
    (hy : y < fr.la.length) (h : fr.addr y pf' = fr.addr x pf) : y = x ∧ pf' = pf := by
  have h1 := congrArg Addr.aid h
  have h2 := congrArg Addr.fld h
  rw [addr_aid hy, addr_aid hx] at h1
  exact ⟨(List.Nodup.getElem_inj hn).mp h1, h2⟩

/-- What a filtered-out member witnesses: nothing, and it pins only at the overwritten place. -/
theorem dead_facts {x : Nat} {pf : Option Nat} {L : Loan} (hd : (!deadThrough env x pf L) = false) :
    (∀ k a pt, ¬ Wit env fr ext L k a pt) ∧
    ∀ rp rd pos, PinW env fr ext L rp rd pos → ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) := by
  simp only [Bool.not_eq_false'] at hd
  cases L with
  | sym i => simp [deadThrough] at hd
  | site n =>
    cases hsi : env.site n with
    | none => simp [deadThrough, hsi] at hd
    | some si =>
      simp only [deadThrough, hsi, Bool.and_eq_true, beq_iff_eq, Bool.or_eq_true, Option.isNone_iff_eq_none] at hd
      refine ⟨fun k a pt hw => ?_, fun rp rd pos hp => ?_⟩
      · obtain ⟨si', pi, hsi', -, hdr, -⟩ := hw
        rw [hsi] at hsi'; cases hsi'
        rw [hd.1.2] at hdr; cases hdr
      · obtain ⟨si', hsi', -, -, hpos, -, -⟩ := hp
        rw [hsi] at hsi'; cases hsi'
        exact ⟨si.place.pf, by rw [hpos, hd.1.1], hd.2.imp id fun h => h⟩

/-- A member the filter keeps does not pin at the overwritten place. -/
theorem kept_nopin {x : Nat} {pf : Option Nat} {L : Loan} (hx : x < env.N) (hla : fr.la.length = env.N)
    (hn : fr.la.Nodup) (hd : (!deadThrough env x pf L) = true) {rp rd pos}
    (hp : PinW env fr ext L rp rd pos) : ¬ ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) := by
  rintro ⟨pf', rfl, hpf⟩
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  cases L with
  | sym i =>
    exact hp.2 (by rw [addr_aid hx']; exact List.getElem_mem hx')
  | site n =>
    obtain ⟨si, hsi, hdr, hr, hpos, -, -⟩ := hp
    have hr' : si.place.root < fr.la.length := by rw [hla]; exact hr
    obtain ⟨h1, h2⟩ := addr_inj hn hx' hr' hpos.symm
    simp only [deadThrough, hsi, h1, hdr, beq_self_eq_true, Bool.true_and, Bool.not_eq_true',
      Bool.or_eq_false_iff, Option.isNone_iff_eq_none] at hd
    rcases hpf with rfl | rfl
    · simp at hd
    · simp [h2] at hd

theorem stack_nopin {stk : List SFrame} (hlas : (allLa fr stk).Nodup) (hsg : StackGround stk)
    (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) {x : Nat} (hx : x < fr.la.length) {pf : Option Nat}
    {F : SFrame} (hF : F ∈ stk) {L rp rd pos} (hp : PinW F.env F.fr F.ext L rp rd pos) :
    ¬ ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) := by
  rintro ⟨pf', rfl, -⟩
  have := stack_pin hsg hmF F hF L rp rd _ hp
  rw [addr_aid hx] at this
  exact nodup_append_disj hlas (List.getElem_mem hx) this

theorem InvW.killThrough {stk L st m} (h : InvW (⟨env, ext, L, st, fr⟩ :: stk) m) {x : Nat}
    (hx : x < env.N) (pf : Option Nat) (hla : fr.la.length = env.N) (hlas : (allLa fr stk).Nodup)
    (hsg : StackGround stk) (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) :
    InvW (⟨env, ext, L, killThrough env st x pf, fr⟩ :: stk) m := by
  have hn : fr.la.Nodup := (List.nodup_append.mp hlas).1
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  have hA : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x pf L') = false →
      (∀ k a pt, ¬ Wit env fr ext L' k a pt) ∧
      ∀ rp rd pos, PinW env fr ext L' rp rd pos → ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) :=
    fun _ _ _ hd => dead_facts hd
  have hB : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x pf L') = true → ∀ rp rd pos,
      PinW env fr ext L' rp rd pos → ¬ ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) :=
    fun _ _ _ hd _ _ _ hp => kept_nopin hx hla hn hd hp
  intro H hH y hy hyl hyi v hv
  rcases List.mem_cons.mp hH with rfl | hH
  · simp only [getH_killThrough'] at hyi
    have hv0 := h _ List.mem_cons_self y hy hyl hyi v hv
    intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
    simp only [getH_killThrough', set_killH]
    rcases List.mem_cons.mp hZ with rfl | hZ
    · simp only [getH_killThrough'] at hzi
      obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra _ List.mem_cons_self z hz hza hzl hzi i lh lz h1 h2
      simp only [getH_killThrough', set_killH]
      exact ⟨hf.filter (hA _) (hB _), fun j hj hinv => (hb j hj hinv).filter (hA _) (hB _)⟩
    · obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra Z (List.mem_cons_of_mem _ hZ) z hz hza hzl hzi i lh lz h1 h2
      exact ⟨hf.filter_left, fun j hj hinv => (hb j hj hinv).filter_right (hA _)
        fun _ _ _ _ _ hp => stack_nopin hlas hsg hmF hx' hZ hp⟩
  · have hv0 := h H (List.mem_cons_of_mem _ hH) y hy hyl hyi v hv
    intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
    rcases List.mem_cons.mp hZ with rfl | hZ
    · simp only [getH_killThrough'] at hzi
      obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra _ List.mem_cons_self z hz hza hzl hzi i lh lz h1 h2
      simp only [getH_killThrough', set_killH]
      exact ⟨hf.filter_right (hA _) fun _ _ _ _ _ hp => stack_nopin hlas hsg hmF hx' hH hp,
        fun j hj hinv => (hb j hj hinv).filter_left⟩
    · exact hv0 pt a l r hmut hr ha hra Z (List.mem_cons_of_mem _ hZ) z hz hza hzl hzi i lh lz h1 h2

/-- After the owner replaces `x`'s value `v0` by `v`, whose `&mut` leaves are `v0`'s or those of a
value `w` in flight, with sets no smaller than `x`'s: `ValB` of `v` in the old frames gives the
pairs below `x`, and `x`'s old pairs keep the leaves of `v0`. -/
theorem InvB.update {stk L L' st m m'} {v v0 w : Val} {x slots}
    (h : InvB (⟨env, ext, L, st, fr⟩ :: stk) m)
    (hvb : ValB (⟨env, ext, L, st, fr⟩ :: stk) m env fr ext (slotSet slots) (env.local x).ty v)
    (hx : x < env.N) (hxs : x < st.length) (hla : fr.la.length = env.N) (hlas : (allLa fr stk).Nodup)
    (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) (hL' : ∀ y ∈ L', y ≠ x → y ∈ L)
    (hxL : x ∈ L) (hxi : (getH st x).init = .yes) (hv0 : cellAt m (fr.addr x none) = some v0)
    (hl : ∀ l r', m'.loans l = some r' → r'.active = true →
      ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr)
    (hc : ∀ b : Addr, b.aid ≠ (fr.addr x none).aid → cellAt m' b = cellAt m b)
    (hcx : cellAt m' (fr.addr x none) = some v)
    (hch : ∀ l r, m.loans l = some r → chainOf m' l = chainOf m l) (ht : LoanTree m)
    (hS : ∀ lt n, n ∈ (getH st x).set lt → n ∈ slotSet slots lt)
    (hsplit : ∀ pt a q, MutAt env.adts (env.local x).ty v pt a q →
      MutAt env.adts (env.local x).ty v0 pt a q ∨ (q ∈ w.loans ∧ MutL m q))
    (hanc : ∀ q ∈ w.loans, MutL m q → NoEdge m (fun l => l ∈ w.loans ∨
      ∃ H ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∃ y, y < H.env.N ∧ y ∈ H.live ∧
        (getH H.st y).init = .yes ∧ ∃ u, cellAt m (H.fr.addr y none) = some u ∧ l ∈ u.loans) q) :
    InvB (⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ :: stk) m' := by
  have hn : fr.la.Nodup := (List.nodup_append.mp hlas).1
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  have hF : ∀ G' ∈ (⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ :: stk : List SFrame), ∀ z,
      z < G'.env.N → z ∈ G'.live → (getH G'.st z).init = .yes → ∀ wz, cellAt m' (G'.fr.addr z none) = some wz →
      (G' = ⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ ∧ z = x ∧ wz = v) ∨
      ∃ G ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), G.env = G'.env ∧ G.ext = G'.ext ∧ G.fr = G'.fr ∧
        z ∈ G.live ∧ (getH G.st z).init = .yes ∧ (getH G'.st z).set = (getH G.st z).set ∧
        cellAt m (G.fr.addr z none) = some wz := by
    intro G' hG' z hz hzl hzi wz hwz
    rcases List.mem_cons.mp hG' with rfl | hG'
    · by_cases hzx : z = x
      · subst hzx; rw [hcx, Option.some.injEq] at hwz; exact Or.inl ⟨rfl, rfl, hwz.symm⟩
      · have hz' : z < fr.la.length := by rw [hla]; exact hz
        have hne : (fr.addr z none).aid ≠ (fr.addr x none).aid := by
          rw [addr_aid hz', addr_aid hx']
          intro h; exact hzx ((List.Nodup.getElem_inj hn).mp h)
        dsimp only at hzi hwz hzl ⊢
        simp only [getH_setH_other hzx] at hzi ⊢
        rw [hc _ hne] at hwz
        exact Or.inr ⟨_, List.mem_cons_self, rfl, rfl, rfl, hL' z hzl hzx, hzi, rfl, hwz⟩
    · have hz' : z < G'.fr.la.length := by rw [hmF G' hG']; exact hz
      have hne : (G'.fr.addr z none).aid ≠ (fr.addr x none).aid := by
        rw [addr_aid hz', addr_aid hx']
        intro h
        exact nodup_append_disj hlas (List.getElem_mem hx') (h ▸ keepLa_frame hG' z hz')
      rw [hc _ hne] at hwz
      exact Or.inr ⟨G', List.mem_cons_of_mem _ hG', rfl, rfl, rfl, hzl, hzi, rfl, hwz⟩
  intro H hH y hy hyl hyi u hu b as a l r' hmut hr' ha' hra' G hG z hz hzl hzi wz hwz pt' a' q rq' hmq hrq'
    haq' hraq hq hql
  obtain ⟨r, hr, ha, hra⟩ := hl l r' hr' ha'
  obtain ⟨rq, hrq, haq, hraq0⟩ := hl q rq' hrq' haq'
  rw [hch l r hr] at hq
  -- the descendant's loan is held in the old frames or in flight
  have hdesc : l ∈ w.loans ∨ ∃ H ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∃ y, y < H.env.N ∧ y ∈ H.live ∧
      (getH H.st y).init = .yes ∧ ∃ u, cellAt m (H.fr.addr y none) = some u ∧ l ∈ u.loans := by
    rcases hF H hH y hy hyl hyi u hu with ⟨rfl, rfl, rfl⟩ | ⟨H0, hH0, he, -, hf, hyl0, hyi0, -, hw0⟩
    · rcases hsplit _ _ _ hmut with hm0 | ⟨hlw, -⟩
      · exact Or.inr ⟨_, List.mem_cons_self, y, hy, hxL, hxi, v0, hv0, MutAt_loans hm0⟩
      · exact Or.inl hlw
    · exact Or.inr ⟨H0, hH0, y, he ▸ hy, hyl0, hyi0, u, hf ▸ hw0, MutAt_loans hmut⟩
  -- the ancestor in the old frames
  obtain ⟨G0, hG0, he, hex, hf, hzl0, hzi0, hset, hwz0⟩ : ∃ G0 ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame),
      G0.env = G.env ∧ G0.ext = G.ext ∧ G0.fr = G.fr ∧ z ∈ G0.live ∧ (getH G0.st z).init = .yes ∧
      (∀ lt n, n ∈ (getH G0.st z).set lt → n ∈ (getH G.st z).set lt) ∧ ∃ wz0, cellAt m (G0.fr.addr z none) = some wz0 ∧
      MutAt G0.env.adts (G0.env.local z).ty wz0 pt' a' q := by
    rcases hF G hG z hz hzl hzi wz hwz with ⟨rfl, rfl, rfl⟩ | ⟨G0, hG0, he, hex, hf, hzl0, hzi0, hset, hwz0⟩
    · rcases hsplit _ _ _ hmq with hm0 | ⟨hqw, hqm⟩
      · refine ⟨_, List.mem_cons_self, rfl, rfl, rfl, hxL, hxi, fun lt n hn => ?_, v0, hv0, hm0⟩
        dsimp only; rw [getH_setH_same hxs, holder_set]; exact hS lt n hn
      · exfalso
        obtain ⟨e, he, re, hre, hpe⟩ := chainOf_edge ht l q hq (Ne.symm hql)
        exact hanc q hqw hqm l hdesc e he re hre hpe
    · exact ⟨G0, hG0, he, hex, hf, hzl0, hzi0, fun lt n hn => by rw [hset]; exact hn, wz, hwz0, he ▸ hmq⟩
  have hz0 : z < G0.env.N := by rw [he]; exact hz
  rcases hF H hH y hy hyl hyi u hu with ⟨rfl, rfl, rfl⟩ | ⟨H0, hH0, he', hex', hf', hyl0, hyi0, hset', hu0⟩
  · obtain ⟨as2, h1, h2⟩ := hvb b as a l r hmut hr ha (hra.trans hra') G0 hG0 z hz0 hzl0 hzi0 hwz0.choose
      hwz0.choose_spec.1 pt' a' q rq hwz0.choose_spec.2 hrq haq (hraq0.trans hraq) hq hql
    refine ⟨as2, h1, fun μ => ?_⟩
    dsimp only
    rw [getH_setH_same hxs, holder_set, ← he, ← hex, ← hf]
    exact (h2 μ).mono (fun n hn => hn) (hset _)
  · have hmut0 : MutAt H0.env.adts (H0.env.local y).ty u (.adt b as) a l := by rw [he']; exact hmut
    have hy0 : y < H0.env.N := by rw [he']; exact hy
    obtain ⟨as2, h1, h2⟩ := h H0 hH0 y hy0 hyl0 hyi0 u hu0 b as a l r hmut0 hr ha (hra.trans hra') G0 hG0 z hz0
      hzl0 hzi0 hwz0.choose hwz0.choose_spec.1 pt' a' q rq hwz0.choose_spec.2 hrq haq (hraq0.trans hraq) hq hql
    refine ⟨as2, h1, fun μ => ?_⟩
    rw [hset', ← he, ← hex, ← hf, ← he', ← hex', ← hf']
    exact (h2 μ).mono (fun n hn => hn) (hset _)

theorem InvB.killThrough {stk L st m} (h : InvB (⟨env, ext, L, st, fr⟩ :: stk) m) {x : Nat}
    (hx : x < env.N) (pf : Option Nat) (hla : fr.la.length = env.N) (hlas : (allLa fr stk).Nodup)
    (hsg : StackGround stk) (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) :
    InvB (⟨env, ext, L, killThrough env st x pf, fr⟩ :: stk) m := by
  have hn : fr.la.Nodup := (List.nodup_append.mp hlas).1
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  have hA : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x pf L') = false →
      (∀ k a pt, ¬ Wit env fr ext L' k a pt) ∧
      ∀ rp rd pos, PinW env fr ext L' rp rd pos → ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) :=
    fun _ _ _ hd => dead_facts hd
  have hB : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x pf L') = true → ∀ rp rd pos,
      PinW env fr ext L' rp rd pos → ¬ ∃ pf', pos = fr.addr x pf' ∧ (pf = none ∨ pf' = pf) :=
    fun _ _ _ hd _ _ _ hp => kept_nopin hx hla hn hd hp
  intro H hH y hy hyl hyi v hv b as a l r hmut hr ha hra G hG z hz hzl hzi wz hwz pt' a' q rq hmq hrq haq hraq hq hql
  rcases List.mem_cons.mp hH with rfl | hH
  · simp only [getH_killThrough'] at hyi
    have hv0 := h _ List.mem_cons_self y hy hyl hyi v hv
    simp only [getH_killThrough', set_killH]
    rcases List.mem_cons.mp hG with rfl | hG
    · simp only [getH_killThrough'] at hzi
      obtain ⟨as', h1, h2⟩ := hv0 b as a l r hmut hr ha hra _ List.mem_cons_self z hz hzl hzi wz hwz pt' a' q rq hmq hrq
        haq hraq hq hql
      simp only [getH_killThrough', set_killH]
      exact ⟨as', h1, fun μ => (h2 μ).filter (hA _) (hB _)⟩
    · obtain ⟨as', h1, h2⟩ := hv0 b as a l r hmut hr ha hra G (List.mem_cons_of_mem _ hG) z hz hzl hzi wz hwz pt' a' q
        rq hmq hrq haq hraq hq hql
      exact ⟨as', h1, fun μ => (h2 μ).filter_left⟩
  · have hv0 := h H (List.mem_cons_of_mem _ hH) y hy hyl hyi v hv
    rcases List.mem_cons.mp hG with rfl | hG
    · simp only [getH_killThrough'] at hzi
      obtain ⟨as', h1, h2⟩ := hv0 b as a l r hmut hr ha hra _ List.mem_cons_self z hz hzl hzi wz hwz pt' a' q rq hmq hrq
        haq hraq hq hql
      simp only [getH_killThrough', set_killH]
      exact ⟨as', h1, fun μ => (h2 μ).filter_right (hA _) fun _ _ _ _ _ hp => stack_nopin hlas hsg hmF hx' hH hp⟩
    · exact hv0 b as a l r hmut hr ha hra G (List.mem_cons_of_mem _ hG) z hz hzl hzi wz hwz pt' a' q rq hmq hrq haq hraq
        hq hql

/-- A value in flight across the store into `x` and the kill of the loans taken through `x`'s
old value, its own sets losing those loans too. -/
theorem ValW.storeKill {stk L L' st m m' x slots S ty w}
    (h : ValW (⟨env, ext, L, st, fr⟩ :: stk) m env fr ext S ty w)
    (hx : x < env.N) (hla : fr.la.length = env.N) (hlas : (allLa fr stk).Nodup)
    (hsg : StackGround stk) (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) (hL' : ∀ y ∈ L', y ≠ x → y ∈ L)
    (hl : ∀ l r', m'.loans l = some r' → r'.active = true →
      r'.addr ≠ fr.addr x none ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr) :
    ValW (⟨env, ext, L', killThrough env (setH st x { init := .yes, slots }) x none, fr⟩ :: stk) m' env fr ext
      (fun lt => (S lt).filter fun l => !deadThrough env x none l) ty w := by
  have hn : fr.la.Nodup := (List.nodup_append.mp hlas).1
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  have hA : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x none L') = false →
      (∀ k a pt, ¬ Wit env fr ext L' k a pt) ∧
      ∀ rp rd pos, PinW env fr ext L' rp rd pos → ∃ pf', pos = fr.addr x pf' ∧ ((none : Option Nat) = none ∨ pf' = none) :=
    fun _ _ _ hd => dead_facts hd
  have hB : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x none L') = true → ∀ rp rd pos,
      PinW env fr ext L' rp rd pos → ¬ ∃ pf', pos = fr.addr x pf' ∧ ((none : Option Nat) = none ∨ pf' = none) :=
    fun _ _ _ hd _ _ _ hp => kept_nopin hx hla hn hd hp
  intro pt a l r' hmut hr' ha' hra' Z hZ z hz hza hzl hzi i lh lz h1 h2
  obtain ⟨hne, r, hr, ha, hra⟩ := hl l r' hr' ha'
  rcases List.mem_cons.mp hZ with rfl | hZ
  · dsimp only at hz hza hzl hzi h2 ⊢
    have hzx : z ≠ x := fun e => hne (by rw [hra', hza, e])
    simp only [getH_killThrough', getH_setH_other hzx] at hzi ⊢
    obtain ⟨hf, hb⟩ := h pt a l r hmut hr ha (hra.trans hra') _ List.mem_cons_self z hz hza (hL' z hzl hzx) hzi
      i lh lz h1 h2
    simp only [set_killH]
    exact ⟨hf.filter (hA _) (hB _), fun j hj hinv => (hb j hj hinv).filter (hA _) (hB _)⟩
  · obtain ⟨hf, hb⟩ := h pt a l r hmut hr ha (hra.trans hra') Z (List.mem_cons_of_mem _ hZ) z hz hza hzl hzi
      i lh lz h1 h2
    exact ⟨hf.filter_left, fun j hj hinv => (hb j hj hinv).filter_right (hA _)
      fun _ _ _ _ _ hp => stack_nopin hlas hsg hmF hx' hZ hp⟩

/-- `ValB` of a value in flight across the store of `v` into `x` and the kill of the loans taken
through `x`'s old value: `v`'s `&mut` leaves are no ancestor of the value's. -/
theorem ValB.storeKill {stk L L' st m m' x slots S ty w v}
    (h : ValB (⟨env, ext, L, st, fr⟩ :: stk) m env fr ext S ty w)
    (hx : x < env.N) (hla : fr.la.length = env.N) (hlas : (allLa fr stk).Nodup)
    (hsg : StackGround stk) (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) (hL' : ∀ y ∈ L', y ≠ x → y ∈ L)
    (hl : ∀ l r', m'.loans l = some r' → r'.active = true →
      r'.addr ≠ fr.addr x none ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr)
    (hc : ∀ b : Addr, b.aid ≠ (fr.addr x none).aid → cellAt m' b = cellAt m b)
    (hcx : cellAt m' (fr.addr x none) = some v)
    (hch : ∀ l r, m.loans l = some r → chainOf m' l = chainOf m l) (ht : LoanTree m)
    (hmutv : ∀ pt a q, MutAt env.adts (env.local x).ty v pt a q → MutL m q)
    (hanc : ∀ q ∈ v.loans, MutL m q → NoEdge m (· ∈ w.loans) q) :
    ValB (⟨env, ext, L', killThrough env (setH st x { init := .yes, slots }) x none, fr⟩ :: stk) m' env fr ext
      (fun lt => (S lt).filter fun l => !deadThrough env x none l) ty w := by
  have hn : fr.la.Nodup := (List.nodup_append.mp hlas).1
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  have hA : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x none L') = false →
      (∀ k a pt, ¬ Wit env fr ext L' k a pt) ∧
      ∀ rp rd pos, PinW env fr ext L' rp rd pos → ∃ pf', pos = fr.addr x pf' ∧ ((none : Option Nat) = none ∨ pf' = none) :=
    fun _ _ _ hd => dead_facts hd
  have hB : ∀ (S : LSet), ∀ L' ∈ S, (!deadThrough env x none L') = true → ∀ rp rd pos,
      PinW env fr ext L' rp rd pos → ¬ ∃ pf', pos = fr.addr x pf' ∧ ((none : Option Nat) = none ∨ pf' = none) :=
    fun _ _ _ hd _ _ _ hp => kept_nopin hx hla hn hd hp
  intro b as a l r' hmut hr' ha' hra' G hG y hy hyl hyi vy hvy pt' a' q rq' hmq hrq' haq' hraq hq hql
  obtain ⟨-, r, hr, ha, hra⟩ := hl l r' hr' ha'
  obtain ⟨-, rq, hrq, haq, hraq0⟩ := hl q rq' hrq' haq'
  rw [hch l r hr] at hq
  rcases List.mem_cons.mp hG with rfl | hG
  · dsimp only at hy hyl hyi hvy hmq ⊢
    by_cases hyx : y = x
    · subst hyx
      rw [hcx, Option.some.injEq] at hvy; subst hvy
      exfalso
      obtain ⟨e, he, re, hre, hpe⟩ := chainOf_edge ht l q hq (Ne.symm hql)
      exact hanc q (MutAt_loans hmq) (hmutv _ _ _ hmq) l (MutAt_loans hmut) e he re hre hpe
    · have hy' : y < fr.la.length := by rw [hla]; exact hy
      have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
        rw [addr_aid hy', addr_aid hx']
        intro h; exact hyx ((List.Nodup.getElem_inj hn).mp h)
      rw [hc _ hne] at hvy
      simp only [getH_killThrough', getH_setH_other hyx] at hyi ⊢
      obtain ⟨as', h1, h2⟩ := h b as a l r hmut hr ha (hra.trans hra') _ List.mem_cons_self y hy (hL' y hyl hyx)
        hyi vy hvy pt' a' q rq hmq hrq haq (hraq0.trans hraq) hq hql
      simp only [set_killH]
      exact ⟨as', h1, fun μ => (h2 μ).filter (hA _) (hB _)⟩
  · have hy' : y < G.fr.la.length := by rw [hmF G hG]; exact hy
    have hne : (G.fr.addr y none).aid ≠ (fr.addr x none).aid := by
      rw [addr_aid hy', addr_aid hx']
      intro h
      exact nodup_append_disj hlas (List.getElem_mem hx') (h ▸ keepLa_frame hG y hy')
    rw [hc _ hne] at hvy
    obtain ⟨as', h1, h2⟩ := h b as a l r hmut hr ha (hra.trans hra') G (List.mem_cons_of_mem _ hG) y hy hyl hyi vy
      hvy pt' a' q rq hmq hrq haq (hraq0.trans hraq) hq hql
    exact ⟨as', h1, fun μ => (h2 μ).filter_left⟩

/-- After the owner stores `v` into `x` (every loan on `x` ended), with sets `slots` for `x`. -/
theorem InvW.store {stk L L' st m m' v x slots}
    (h : InvW (⟨env, ext, L, st, fr⟩ :: stk) m)
    (hvw : ValW (⟨env, ext, L, st, fr⟩ :: stk) m env fr ext (slotSet slots) (env.local x).ty v)
    (hx : x < env.N) (hxs : x < st.length) (hla : fr.la.length = env.N) (hlas : (allLa fr stk).Nodup)
    (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) (hL' : ∀ y ∈ L', y ≠ x → y ∈ L)
    (hl : ∀ l r', m'.loans l = some r' → r'.active = true →
      r'.addr ≠ fr.addr x none ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr)
    (hc : ∀ b : Addr, b.aid ≠ (fr.addr x none).aid → cellAt m' b = cellAt m b)
    (hcx : cellAt m' (fr.addr x none) = some v) :
    InvW (⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ :: stk) m' := by
  have hn : fr.la.Nodup := (List.nodup_append.mp hlas).1
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  have hF : ∀ Z' ∈ (⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ :: stk), ∀ z,
      z < Z'.fr.la.length → z ∈ Z'.live → (getH Z'.st z).init = .yes →
      ¬ (Z'.fr.addr z none = fr.addr x none) → ∃ Z ∈ (⟨env, ext, L, st, fr⟩ :: stk), Z'.env = Z.env ∧
        Z'.ext = Z.ext ∧ Z'.fr = Z.fr ∧ z ∈ Z.live ∧ (getH Z.st z).init = .yes ∧
        (getH Z'.st z).slots = (getH Z.st z).slots := by
    intro Z' hZ' z hz hzl hzi hne
    rcases List.mem_cons.mp hZ' with rfl | hZ'
    · have hzx : z ≠ x := fun e => hne (by rw [e])
      simp only [getH_setH_other hzx] at hzi ⊢
      exact ⟨_, List.mem_cons_self, rfl, rfl, rfl, hL' z hzl hzx, hzi, rfl⟩
    · exact ⟨Z', List.mem_cons_of_mem _ hZ', rfl, rfl, rfl, hzl, hzi, rfl⟩
  have hl' : ∀ (w : Val), ∀ l ∈ w.loans, ∀ r', m'.loans l = some r' → r'.active = true →
      ¬ (r'.addr = fr.addr x none) ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr :=
    fun _ l _ r' h1 h2 => hl l r' h1 h2
  intro H hH y hy hyl hyi w hw
  rcases List.mem_cons.mp hH with rfl | hH
  · by_cases hyx : y = x
    · subst hyx
      rw [hcx, Option.some.injEq] at hw
      rw [← hw]
      simp only [getH_setH_same hxs, holder_set]
      exact hvw.reframe (Ex := fun a => a = fr.addr y none) hF (hl' _)
    · have hy' : y < fr.la.length := by rw [hla]; exact hy
      have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
        rw [addr_aid hy', addr_aid hx']
        intro h; exact hyx ((List.Nodup.getElem_inj hn).mp h)
      simp only [getH_setH_other hyx] at hyi ⊢
      rw [hc _ hne] at hw
      exact (h _ List.mem_cons_self y hy (hL' y hyl hyx) hyi w hw).reframe (Ex := fun a => a = fr.addr x none) hF (hl' _)
  · have hy' : y < H.fr.la.length := by rw [hmF H hH]; exact hy
    have hne : (H.fr.addr y none).aid ≠ (fr.addr x none).aid := by
      rw [addr_aid hy', addr_aid hx']
      intro h
      exact nodup_append_disj hlas (List.getElem_mem hx') (h ▸ keepLa_frame hH y hy')
    rw [hc _ hne] at hw
    exact (h H (List.mem_cons_of_mem _ hH) y hy hyl hyi w hw).reframe (Ex := fun a => a = fr.addr x none) hF (hl' _)

/-- A `&mut` leaf of a typed value is under a `&mut` loan. -/
theorem MutAt_mutL {m S} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (h : MutAt env.adts ty v pt a l) (hv : ValOK env fr ext m S ty v) : MutL m l := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h.elim
    | ref k lt p =>
      cases k
      · exact h.elim
      · obtain ⟨-, rfl⟩ := h
        obtain ⟨lv, hlv, a1, l1, r1, h1, h2, -, h3, -⟩ := hv
        cases hlv; cases h1
        exact ⟨r1, h2, h3⟩
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, lt, p, hd, hvr, rfl, hf, rfl, hfs⟩ := h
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
    exact ⟨r1, e2, e3⟩

/-- After the owner stores `v` into `x`: `v`'s `&mut` leaves are no ancestor of any held loan,
and a local other than `x` keeps its value and sets. -/
theorem InvB.store {stk L L' st m m' v x slots}
    (h : InvB (⟨env, ext, L, st, fr⟩ :: stk) m)
    (hvb : ValB (⟨env, ext, L, st, fr⟩ :: stk) m env fr ext (slotSet slots) (env.local x).ty v)
    (hx : x < env.N) (hxs : x < st.length) (hla : fr.la.length = env.N) (hlas : (allLa fr stk).Nodup)
    (hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N) (hL' : ∀ y ∈ L', y ≠ x → y ∈ L)
    (hl : ∀ l r', m'.loans l = some r' → r'.active = true →
      r'.addr ≠ fr.addr x none ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr)
    (hc : ∀ b : Addr, b.aid ≠ (fr.addr x none).aid → cellAt m' b = cellAt m b)
    (hcx : cellAt m' (fr.addr x none) = some v)
    (hch : ∀ l r, m.loans l = some r → chainOf m' l = chainOf m l) (ht : LoanTree m)
    (hmutv : ∀ pt a q, MutAt env.adts (env.local x).ty v pt a q → MutL m q)
    (hanc : ∀ q ∈ v.loans, MutL m q → NoEdge m (fun l => l ∈ v.loans ∨
      ∃ H ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∃ y, y < H.env.N ∧ y ∈ H.live ∧
        (getH H.st y).init = .yes ∧ ∃ w, cellAt m (H.fr.addr y none) = some w ∧ l ∈ w.loans) q) :
    InvB (⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ :: stk) m' := by
  have hn : fr.la.Nodup := (List.nodup_append.mp hlas).1
  have hx' : x < fr.la.length := by rw [hla]; exact hx
  have hF : ∀ G' ∈ (⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ :: stk : List SFrame), ∀ z,
      z < G'.env.N → z ∈ G'.live → (getH G'.st z).init = .yes → ∀ wz, cellAt m' (G'.fr.addr z none) = some wz →
      (G' = ⟨env, ext, L', setH st x { init := .yes, slots }, fr⟩ ∧ z = x ∧ wz = v) ∨
      ∃ G ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), G.env = G'.env ∧ G.ext = G'.ext ∧ G.fr = G'.fr ∧
        z ∈ G.live ∧ (getH G.st z).init = .yes ∧ (getH G'.st z).set = (getH G.st z).set ∧
        cellAt m (G.fr.addr z none) = some wz := by
    intro G' hG' z hz hzl hzi wz hwz
    rcases List.mem_cons.mp hG' with rfl | hG'
    · by_cases hzx : z = x
      · subst hzx; rw [hcx, Option.some.injEq] at hwz; exact Or.inl ⟨rfl, rfl, hwz.symm⟩
      · have hz' : z < fr.la.length := by rw [hla]; exact hz
        have hne : (fr.addr z none).aid ≠ (fr.addr x none).aid := by
          rw [addr_aid hz', addr_aid hx']
          intro h; exact hzx ((List.Nodup.getElem_inj hn).mp h)
        dsimp only at hzi hwz hzl ⊢
        simp only [getH_setH_other hzx] at hzi ⊢
        rw [hc _ hne] at hwz
        exact Or.inr ⟨_, List.mem_cons_self, rfl, rfl, rfl, hL' z hzl hzx, hzi, rfl, hwz⟩
    · have hz' : z < G'.fr.la.length := by rw [hmF G' hG']; exact hz
      have hne : (G'.fr.addr z none).aid ≠ (fr.addr x none).aid := by
        rw [addr_aid hz', addr_aid hx']
        intro h
        exact nodup_append_disj hlas (List.getElem_mem hx') (h ▸ keepLa_frame hG' z hz')
      rw [hc _ hne] at hwz
      exact Or.inr ⟨G', List.mem_cons_of_mem _ hG', rfl, rfl, rfl, hzl, hzi, rfl, hwz⟩
  intro H hH y hy hyl hyi w hw b as a l r' hmut hr' ha' hra' G hG z hz hzl hzi wz hwz pt' a' q rq' hmq hrq'
    haq' hraq hq hql
  obtain ⟨-, r, hr, ha, hra⟩ := hl l r' hr' ha'
  obtain ⟨-, rq, hrq, haq, hraq0⟩ := hl q rq' hrq' haq'
  rw [hch l r hr] at hq
  have hdesc : l ∈ v.loans ∨ ∃ H ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∃ y, y < H.env.N ∧ y ∈ H.live ∧
      (getH H.st y).init = .yes ∧ ∃ w, cellAt m (H.fr.addr y none) = some w ∧ l ∈ w.loans := by
    rcases hF H hH y hy hyl hyi w hw with ⟨-, -, rfl⟩ | ⟨H0, hH0, he, -, hf, hyl0, hyi0, -, hw0⟩
    · exact Or.inl (MutAt_loans hmut)
    · exact Or.inr ⟨H0, hH0, y, he ▸ hy, hyl0, hyi0, w, hf ▸ hw0, MutAt_loans hmut⟩
  rcases hF G hG z hz hzl hzi wz hwz with ⟨rfl, rfl, rfl⟩ | ⟨G0, hG0, he, hex, hf, hzl0, hzi0, hset, hwz0⟩
  · exfalso
    obtain ⟨e, he, re, hre, hpe⟩ := chainOf_edge ht l q hq (Ne.symm hql)
    exact hanc q (MutAt_loans hmq) (hmutv _ _ _ hmq) l hdesc e he re hre hpe
  · have hmq0 : MutAt G0.env.adts (G0.env.local z).ty wz pt' a' q := by rw [he]; exact hmq
    have hz0 : z < G0.env.N := by rw [he]; exact hz
    rw [hset]
    obtain ⟨e', x', l', s', f'⟩ := G
    dsimp only at he hex hf ⊢
    subst he hex hf
    rcases hF H hH y hy hyl hyi w hw with ⟨rfl, rfl, rfl⟩ | ⟨H0, hH0, he, hex, hf, hyl0, hyi0, hset', hw0⟩
    · dsimp only
      simp only [getH_setH_same hxs, holder_set]
      exact hvb b as a l r hmut hr ha (hra.trans hra') G0 hG0 z hz0 hzl0 hzi0 wz hwz0 pt' a' q rq hmq0 hrq haq
        (hraq0.trans hraq) hq hql
    · rw [hset']
      obtain ⟨e2, x2, l2, s2, f2⟩ := H
      dsimp only at he hex hf hy hw0 hmut ⊢
      subst he hex hf
      exact h H0 hH0 y hy hyl0 hyi0 w hw0 b as a l r hmut hr ha (hra.trans hra') G0 hG0 z hz0 hzl0 hzi0 wz hwz0 pt'
        a' q rq hmq0 hrq haq (hraq0.trans hraq) hq hql

/-! `ValW` along a transfer between types equal up to lifetimes. -/

theorem zip_mem_getElem {α β} {l1 : List α} {l2 : List β} {i : Nat} (h1 : i < l1.length) (h2 : i < l2.length) :
    (l1[i], l2[i]) ∈ l1.zip l2 := by
  rw [List.mem_iff_getElem]
  exact ⟨i, by simp [h1, h2]; omega, by simp⟩

theorem lt_subst_pair {das sas : List Lt} (hl : das.length = sas.length) (lt0 : Lt) :
    (lt0.subst das, lt0.subst sas) ∈ das.zip sas ∨ (lt0.subst das = .static ∧ lt0.subst sas = .static) := by
  cases lt0 with
  | static => exact Or.inr ⟨rfl, rfl⟩
  | v j =>
    simp only [Lt.subst, List.getD_eq_getElem?_getD]
    by_cases hj : j < das.length
    · left
      rw [List.getElem?_eq_getElem hj, List.getElem?_eq_getElem (hl ▸ hj)]
      exact zip_mem_getElem hj (hl ▸ hj)
    · right
      rw [List.getElem?_eq_none (Nat.le_of_not_lt hj), List.getElem?_eq_none (hl ▸ Nat.le_of_not_lt hj)]
      exact ⟨rfl, rfl⟩

/-- A `&mut` leaf of a value at a type equal up to lifetimes to another: the same leaf there, its
pointee lifetimes at the same positions of the two types. -/
theorem MutAt_transfer {adts : List AdtDecl} {td ts : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (hm : MutAt adts td v pt a l) (he : td.erase = ts.erase) :
    ∃ pt' : Pointee, MutAt adts ts v pt' a l ∧ (∀ (i : Nat) dl, pt.lts[i]? = some dl → ∃ sl, pt'.lts[i]? = some sl ∧
      ((dl, sl) ∈ td.lts.zip ts.lts ∨ (dl = .static ∧ sl = .static))) ∧ pt'.erase = pt.erase := by
  cases td with
  | leaf t =>
    cases ts with
    | adt _ _ => simp [Ty.erase] at he
    | leaf t' =>
      cases t with
      | base b => exact hm.elim
      | ref k ld pd =>
        cases k
        · exact hm.elim
        · obtain ⟨rfl, rfl⟩ := hm
          cases t' with
          | base b => simp [Ty.erase, Leaf.erase] at he
          | ref k' ls ps =>
            simp only [Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.ref.injEq, true_and] at he
            obtain ⟨rfl, hpe⟩ := he
            refine ⟨ps, ⟨rfl, rfl⟩, fun i dl hi => ?_, hpe.symm⟩
            cases pt with
            | base b => simp [Pointee.lts] at hi
            | adt a1 as1 =>
              cases ps with
              | base b => simp [Pointee.erase] at hpe
              | adt a2 as2 =>
                simp only [Pointee.erase, Pointee.adt.injEq] at hpe
                have hlen : as1.length = as2.length := by simpa using congrArg List.length hpe.2
                simp only [Pointee.lts] at hi ⊢
                obtain ⟨hi1, rfl⟩ := List.getElem?_eq_some_iff.mp hi
                refine ⟨as2[i], List.getElem?_eq_getElem (hlen ▸ hi1), Or.inl ?_⟩
                simp only [Ty.lts, Leaf.lts, Pointee.lts, List.zip_cons_cons]
                exact List.mem_cons_of_mem _ (zip_mem_getElem hi1 (hlen ▸ hi1))
  | adt b das =>
    cases ts with
    | leaf _ => simp [Ty.erase] at he
    | adt b' sas =>
      simp only [Ty.erase, Ty.adt.injEq] at he
      obtain ⟨rfl, hle⟩ := he
      have hlen : das.length = sas.length := by simpa using congrArg List.length hle
      obtain ⟨tag, fs, d, vr, i', lt, p, hd, hvr, hv, hf, rfl, hfs⟩ := hm
      refine ⟨p.subst sas, ⟨tag, fs, d, vr, i', lt, p, hd, hvr, hv, hf, rfl, hfs⟩, fun i dl hi => ?_,
        by cases p <;> simp [Pointee.subst, Pointee.erase]⟩
      cases p with
      | base bb => simp [Pointee.subst, Pointee.lts] at hi
      | adt a' as' =>
        simp only [Pointee.subst, Pointee.lts, List.getElem?_map] at hi ⊢
        cases h0 : as'[i]? with
        | none => simp [h0] at hi
        | some lt0 =>
          simp only [h0, Option.map_some, Option.some.injEq] at hi ⊢
          subst hi
          exact ⟨_, rfl, lt_subst_pair hlen lt0⟩

/-- A reference leaf to a record of a value at a type equal up to lifetimes to another: the same
leaf there, to the same record, its lifetime arguments at the same positions of the two types. -/
theorem RefLeaf_transfer {adts : List AdtDecl} {td ts : Ty} {v : Val} {b : Nat} {as : List Lt} {a : Addr} {l : Nat}
    (hm : RefLeaf adts td v (.adt b as) a l) (he : td.erase = ts.erase) :
    ∃ as2 : List Lt, RefLeaf adts ts v (.adt b as2) a l ∧ as.length = as2.length ∧
      ∀ (i : Nat) dl, as[i]? = some dl → ∃ sl, as2[i]? = some sl ∧
        ((dl, sl) ∈ td.lts.zip ts.lts ∨ (dl = .static ∧ sl = .static)) := by
  cases td with
  | leaf t =>
    cases ts with
    | adt _ _ => simp [Ty.erase] at he
    | leaf t' =>
      cases t with
      | base bb => exact hm.elim
      | ref k ld pd =>
        obtain ⟨rfl, rfl⟩ := hm
        cases t' with
        | base bb => simp [Ty.erase, Leaf.erase] at he
        | ref k' ls ps =>
          simp only [Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.ref.injEq, true_and] at he
          obtain ⟨rfl, hpe⟩ := he
          cases ps with
          | base bb => simp [Pointee.erase] at hpe
          | adt a2 as2 =>
            simp only [Pointee.erase, Pointee.adt.injEq] at hpe
            obtain ⟨rfl, hle⟩ := hpe
            have hlen : as.length = as2.length := by simpa using congrArg List.length hle
            refine ⟨as2, ⟨rfl, rfl⟩, hlen, fun i dl hi => ?_⟩
            obtain ⟨hi1, rfl⟩ := List.getElem?_eq_some_iff.mp hi
            refine ⟨as2[i], List.getElem?_eq_getElem (hlen ▸ hi1), Or.inl ?_⟩
            simp only [Ty.lts, Leaf.lts, Pointee.lts, List.zip_cons_cons]
            exact List.mem_cons_of_mem _ (zip_mem_getElem hi1 (hlen ▸ hi1))
  | adt b0 das =>
    cases ts with
    | leaf _ => simp [Ty.erase] at he
    | adt b' sas =>
      simp only [Ty.erase, Ty.adt.injEq] at he
      obtain ⟨rfl, hle⟩ := he
      have hlen : das.length = sas.length := by simpa using congrArg List.length hle
      obtain ⟨tag, fs, d, vr, i', k, lt, p, hd, hvr, hv, hf, hpt, hfs⟩ := hm
      cases p with
      | base bb => simp [Pointee.subst] at hpt
      | adt a' as' =>
        simp only [Pointee.subst, Pointee.adt.injEq] at hpt
        obtain ⟨rfl, rfl⟩ := hpt
        refine ⟨as'.map (Lt.subst sas), ⟨tag, fs, d, vr, i', k, lt, .adt b as', hd, hvr, hv, hf, rfl, hfs⟩,
          by simp, fun i dl hi => ?_⟩
        simp only [List.getElem?_map] at hi ⊢
        cases h0 : as'[i]? with
        | none => simp [h0] at hi
        | some lt0 =>
          simp only [h0, Option.map_some, Option.some.injEq] at hi ⊢
          subst hi
          exact ⟨_, rfl, lt_subst_pair hlen lt0⟩

theorem TgtLoan_transfer {adts : List AdtDecl} {m : Mem} {td ts : Ty} {v : Val} {l : Nat}
    (h : TgtLoan adts m td v l) (he : td.erase = ts.erase) : TgtLoan adts m ts v l := by
  obtain ⟨b, as, a, l0, r, w, hrl, h1, h2, h3, h4, h5⟩ := h
  obtain ⟨as2, hrl2, -⟩ := RefLeaf_transfer hrl he
  exact ⟨b, as2, a, l0, r, w, hrl2, h1, h2, h3, h4, h5⟩

theorem TgtOK_transfer {m S S'} (hS : ∀ L, L ∉ S .static) {td ts : Ty} (he : td.erase = ts.erase)
    (hmap : ∀ dl sl, (dl, sl) ∈ td.lts.zip ts.lts → ∀ L, L ∈ S sl → L ∈ S' dl) {v}
    (hv : TgtOK env fr ext m S ts v) : TgtOK env fr ext m S' td v := by
  intro b as a l r hrl hr ha hra
  obtain ⟨as2, hrl2, hlen, hidx⟩ := RefLeaf_transfer hrl he
  obtain ⟨w, hw, hok⟩ := hv b as2 a l r hrl2 hr ha hra
  refine ⟨w, hw, TgtVal_transfer hS (by simpa using hlen) ?_ hok⟩
  · intro dl sl hds L hL
    obtain ⟨i, hi, heq⟩ := List.mem_iff_getElem.mp hds
    simp only [List.getElem_zip, Prod.mk.injEq] at heq
    obtain ⟨h1, h2⟩ := heq
    have hi1 : i < as.length := by simp at hi; omega
    obtain ⟨sl', hsl', hpair⟩ := hidx i dl (by rw [List.getElem?_eq_getElem hi1, h1])
    have : sl' = sl := by rw [List.getElem?_eq_getElem (hlen ▸ hi1), h2] at hsl'; exact (Option.some.inj hsl').symm
    subst this
    rcases hpair with hp | ⟨-, rfl⟩
    · exact hmap _ _ hp L hL
    · exact absurd hL (hS L)

theorem ValW.transfer {Fs m S S'} {td ts : Ty} {v : Val} (he : td.erase = ts.erase)
    (hS : ∀ n, n ∉ S .static) (hS' : ∀ n, n ∉ S' .static)
    (hmap : ∀ dl sl, (dl, sl) ∈ td.lts.zip ts.lts → (dl = .static ∨ ∃ j, dl = .v j ∧
      ∃ (pt : Pointee) (a : Addr) (l i : Nat), MutAt env.adts td v pt a l ∧ pt.lts[i]? = some (Lt.v j)) →
      ∀ n, n ∈ S' dl ↔ n ∈ S sl)
    (h : ValW Fs m env fr ext S ts v) : ValW Fs m env fr ext S' td v := by
  intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
  obtain ⟨pt', hmut', hidx, -⟩ := MutAt_transfer hmut he
  obtain ⟨sl, hsl, hpair⟩ := hidx i lh h1
  obtain ⟨hf, hb⟩ := h pt' a l r hmut' hr ha hra Z hZ z hz hza hzl hzi i sl lz hsl h2
  rcases hpair with hp | ⟨rfl, rfl⟩
  · have hiff := hmap lh sl hp (by
      cases lh with
      | static => exact Or.inl rfl
      | v j => exact Or.inr ⟨j, rfl, pt, a, l, i, hmut, h1⟩)
    exact ⟨hf.mono (fun n hn => (hiff n).mp hn) (fun _ hn => hn),
      fun j hj hinv => (hb j hj hinv).mono (fun _ hn => hn) fun n hn => (hiff n).mpr hn⟩
  · exact ⟨hf.mono (fun n hn => absurd hn (hS' n)) (fun _ hn => hn),
      fun j hj hinv => (hb j hj hinv).mono (fun _ hn => hn) fun n hn => absurd hn (hS n)⟩

/-- `ValB` along a transfer between types equal up to lifetimes. -/
theorem ValB.transfer {Fs m S S'} {td ts : Ty} {v : Val} (he : td.erase = ts.erase)
    (hS : ∀ n, n ∉ S .static) (hS' : ∀ n, n ∉ S' .static)
    (hmap : ∀ dl sl, (dl, sl) ∈ td.lts.zip ts.lts → (dl = .static ∨ ∃ j, dl = .v j ∧
      ∃ (pt : Pointee) (a : Addr) (l i : Nat), MutAt env.adts td v pt a l ∧ pt.lts[i]? = some (Lt.v j)) →
      ∀ n, n ∈ S' dl ↔ n ∈ S sl)
    (h : ValB Fs m env fr ext S ts v) : ValB Fs m env fr ext S' td v := by
  intro b as a l r hmut hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  obtain ⟨pt0, hmut', hidx, hpe⟩ := MutAt_transfer hmut he
  obtain ⟨as0, rfl⟩ : ∃ as0, pt0 = .adt b as0 := by
    cases pt0 with
    | base bb => simp [Pointee.erase] at hpe
    | adt b' as0 => simp only [Pointee.erase, Pointee.adt.injEq] at hpe; exact ⟨as0, by rw [hpe.1]⟩
  obtain ⟨as2, h1, h2⟩ := h b as0 a l r hmut' hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  refine ⟨as2, h1, fun μ => (h2 μ).mono (fun n hn => ?_) (fun _ hn => hn)⟩
  cases μ with
  | static => exact absurd hn (hS' n)
  | v i =>
    cases hi : as[i]? with
    | none =>
      simp only [Lt.subst, List.getD_eq_getElem?_getD, hi, Option.getD_none] at hn
      exact absurd hn (hS' n)
    | some dl =>
      obtain ⟨sl, hsl, hpair⟩ := hidx i dl (by simpa [Pointee.lts] using hi)
      simp only [Pointee.lts] at hsl
      simp only [Lt.subst, List.getD_eq_getElem?_getD, hi, Option.getD_some] at hn
      simp only [Lt.subst, List.getD_eq_getElem?_getD, hsl, Option.getD_some]
      rcases hpair with hp | ⟨rfl, rfl⟩
      · refine (hmap dl sl hp ?_ n).mp hn
        cases dl with
        | static => exact Or.inl rfl
        | v j => exact Or.inr ⟨j, rfl, .adt b as, a, l, i, hmut, by simpa [Pointee.lts] using hi⟩
      · exact absurd hn (hS' n)

/-- At an invariant slot (or `'static`), the built set is each contribution's set. -/
theorem buildSlots_map {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) {dty av}
    (hp : (dty, av) ∈ parts) (hlts : ∀ lt ∈ dty.lts, ltOK nslots lt = true)
    {v : Val} (hinv : ∀ (pt : Pointee) (a : Addr) (l i j : Nat), MutAt env.adts dty v pt a l → pt.lts[i]? = some (Lt.v j) →
      dst.slotInv env.adts j = true)
    : dty.erase = av.ty.erase ∧ ∀ dl sl, (dl, sl) ∈ dty.lts.zip av.ty.lts → (dl = .static ∨ ∃ j, dl = .v j ∧
      ∃ (pt : Pointee) (a : Addr) (l i : Nat), MutAt env.adts dty v pt a l ∧ pt.lts[i]? = some (Lt.v j)) →
      ∀ n, n ∈ slotSet slots dl ↔ n ∈ av.set sl := by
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
          refine ⟨he, ?_⟩
          intro dl sl hds hdl n
          have hc : ({ dl, set := av.set sl } : Contrib) ∈ css.flatten :=
            List.mem_flatten.mpr ⟨_, hmem, List.mem_map.mpr ⟨(dl, sl), hds, rfl⟩⟩
          have hok' := List.all_eq_true.mp hok _ hc
          cases dl with
          | static =>
            simp at hok'
            have h0 : av.set sl = [] := by rw [av_set]; exact hok'
            rw [h0]; simp [slotSet]
          | v j =>
            have hj : j < nslots := by
              have := hlts (.v j) (List.of_mem_zip hds).1
              simpa [ltOK] using this
            have hinvj : dst.slotInv env.adts j = true := by
              rcases hdl with h | ⟨j', h, pt, a, l, i, hm, hi⟩
              · cases h
              · cases h; exact hinv pt a l i _ hm hi
            simp only [hinvj, Bool.not_true, Bool.false_or, List.all_eq_true] at hok'
            simp only [slotSet]
            constructor
            · intro hn
              obtain ⟨-, c, hc', hcd, hn'⟩ := mem_slotsOf.mp hn
              have := hok' c hc'
              simp only [hcd, bne_self_eq_false, Bool.false_or, LSet.eqv_iff] at this
              exact this.1 n hn'
            · intro hn
              exact mem_slotsOf.mpr ⟨hj, _, hc, rfl, by simpa using hn⟩
        · simp at ht
    · split at hb <;> simp at hb

theorem buildSlots_partW {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) {dty av}
    (hp : (dty, av) ∈ parts) (hlts : ∀ lt ∈ dty.lts, ltOK nslots lt = true)
    {v : Val} (hinv : ∀ (pt : Pointee) (a : Addr) (l i j : Nat), MutAt env.adts dty v pt a l → pt.lts[i]? = some (Lt.v j) →
      dst.slotInv env.adts j = true)
    {Fs m} (hv : ValW Fs m env fr ext av.set av.ty v) : ValW Fs m env fr ext (slotSet slots) dty v := by
  obtain ⟨he, hmap⟩ := buildSlots_map hb hp hlts hinv
  exact ValW.transfer he (fun n h => by simp [AV.set] at h) (fun n h => by simp [slotSet] at h) hmap hv

theorem buildSlots_partB {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) {dty av}
    (hp : (dty, av) ∈ parts) (hlts : ∀ lt ∈ dty.lts, ltOK nslots lt = true)
    {v : Val} (hinv : ∀ (pt : Pointee) (a : Addr) (l i j : Nat), MutAt env.adts dty v pt a l → pt.lts[i]? = some (Lt.v j) →
      dst.slotInv env.adts j = true)
    {Fs m} (hv : ValB Fs m env fr ext av.set av.ty v) : ValB Fs m env fr ext (slotSet slots) dty v := by
  obtain ⟨he, hmap⟩ := buildSlots_map hb hp hlts hinv
  exact ValB.transfer he (fun n h => by simp [AV.set] at h) (fun n h => by simp [slotSet] at h) hmap hv

theorem buildSlots_tgt {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) {dty av}
    (hp : (dty, av) ∈ parts) (hlts : ∀ lt ∈ dty.lts, ltOK nslots lt = true) {m v}
    (hv : TgtOK env fr ext m av.set av.ty v) : TgtOK env fr ext m (slotSet slots) dty v := by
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
          refine TgtOK_transfer (fun n h => by simp [AV.set] at h) he ?_ hv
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

/-- What a store of `v` into local `x` does to memory: loans only end, only `v`'s references
are new, and only `x`'s cell changes, to `v`. -/
def StoreMem0 (fr : Frame) (x : Nat) (v : Val) (m m' : Mem) : Prop :=
  Deact m.loans m'.loans ∧ (∀ pos p, RefAt m' pos p → RefAt m pos p ∨ p ∈ v.loans) ∧
    (∀ b : Addr, b.aid ≠ (fr.addr x none).aid → cellAt m' b = cellAt m b) ∧
    cellAt m' (fr.addr x none) = some v

/-- ... and the targets of the loans still active keep their contents. -/
def StoreMem (fr : Frame) (x : Nat) (v : Val) (m m' : Mem) : Prop :=
  StoreMem0 fr x v m m' ∧ ∀ l r, m'.loans l = some r → r.active = true → cellAt m' r.addr = cellAt m r.addr

/-- Storing a whole local. `extra` are the loan sets of values still in flight, which the
store must spare. -/
theorem storeLocal_sound {stk L live st slots st' m v x} {extra : List LSet} (hI : Inv env ext stk L st fr m)
    (hx : x < env.N)
    (hslen : (env.local x).nslots ≤ slots.length)
    (ha : assignLocal env st live x slots = .ok st')
    (hex : (extra.all fun s => s.all (loanOK env { root := x } .shallow)) = true)
    (hv : ValOK env fr ext m (slotSet slots) (env.local x).ty v)
    (hvw : ValW (⟨env, ext, L, st, fr⟩ :: stk) m env fr ext (slotSet slots) (env.local x).ty v)
    (hvb : ValB (⟨env, ext, L, st, fr⟩ :: stk) m env fr ext (slotSet slots) (env.local x).ty v)
    (hfl : Flight (allLa fr stk) m v.toks) (hU : Unpinned env stk fr L st m [v])
    (hvt : TgtOK env fr ext m (slotSet slots) (env.local x).ty v)
    (hUt : ∀ p ∈ mutLoans m [v], NoEdge m (TgtLoan env.adts m (env.local x).ty v) p) :
    Safe (storeLocal fr m x v) fun m' =>
      (∀ L', (∀ y ∈ L', y ≠ x → y ∈ L ∧ y ∈ live) → Inv env ext stk L' st' fr m') ∧
      KeepN env fr ext (fun n => Covd st (lerase live x) n ∨ ∃ s ∈ extra, Loan.site n ∈ s)
        (fun p => p ∈ v.loans ∧ MutL m p) m m' ∧
      (∀ t r, m.toks t = some r → r.alive = true →
        ∃ r', m'.toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind) ∧
      (∀ t, InCells (allLa fr stk) m' t → InCells (allLa fr stk) m t ∨ t ∈ v.toks) ∧
      StoreMem fr x v m m' ∧
      (∀ (S : Lt → LSet) t w, (∀ lt n, Loan.site n ∈ S lt → ∃ s ∈ extra, Loan.site n ∈ s) →
        (∀ l ∈ w.loans, ∀ p ∈ v.loans, MutL m p → NoEdge m (· = l) p) → ValOK env fr ext m S t w →
        ValOK env fr ext m' (fun lt => (S lt).filter fun l => !deadThrough env x none l) t w) ∧
      (∀ l r', m'.loans l = some r' → r'.active = true →
        r'.addr ≠ fr.addr x none ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr) := by
  obtain ⟨hacc, hall, rfl⟩ := assignLocal_ok ha
  have hm := hI.mem
  have hlen := hI.wf.len
  have hxs : x < st.length := by rw [hlen]; exact hx
  let C : Nat → Prop := fun n => Covd st (lerase live x) n ∨ (∃ s ∈ slots, Loan.site n ∈ s) ∨
    ∃ s ∈ extra, Loan.site n ∈ s
  have hk : KeepFor env fr ext C m (revoke m none (fr.addr x none) true) := by
    refine keep_owner' (p := { root := x }) (ak := .shallow) hm rfl hx (by simp) ?_
    rintro n (hc | ⟨s, hs, hn⟩ | ⟨s, hs, hn⟩)
    · exact accessOK_covd hacc hc
    · have := List.all_eq_true.mp hall s hs
      exact List.all_eq_true.mp this _ hn
    · have := List.all_eq_true.mp hex s hs
      exact List.all_eq_true.mp this _ hn
  have hm1 : MemOK env fr (revoke m none (fr.addr x none) true) :=
    hm.deact rfl rfl rfl (deact_revoke _ _ _ _)
  obtain ⟨v0, hal⟩ := local_alloc hm hx
  simp only [storeLocal]
  cases hs : setCell (revoke m none (fr.addr x none) true) (fr.addr x none) v with
  | none => exact Safe.stuck
  | some m2 =>
    have hm2' : MemOK env fr m2 := by
      obtain ⟨al, old, nv, hal', hold, rfl, hnv⟩ := setCell_some hs
      rw [revoke_allocs, hal] at hal'
      cases hal'
      have hnv' : nv = v := by
        rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
        · exact h
        · simp [Frame.addr] at h
      subst hnv'
      exact hm1.store_whole (v := nv) hx (no_active_after_overwrite hm hx)
    have hlo2 : m2.loans = (revoke m none (fr.addr x none) true).loans := by
      obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs; rw [h]
    have hz : Frozen (keepLa stk) (fun p => (False ∨ p ∈ v.loans ∧ MutL (revoke m none (fr.addr x none) true) p) ∨ False)
        m (setHomes m2 v (fr.addr x none).aid) :=
      ((frozen_owner hI.las hm hx none true).trans hm.loans
        (Frozen.setCell hI.las (local_mem hm hx none) hs)).trans hm.loans (Frozen.setHomes _ _ _ _)
    have hKx : (fr.addr x none).aid ∈ allLa fr stk := List.mem_append_left _ (local_mem hm hx none)
    have htok : TokInv (allLa fr stk) (setHomes m2 v (fr.addr x none).aid) :=
      (hI.tok.congr (m' := revoke m none (fr.addr x none) true) rfl rfl rfl rfl).store hKx rfl hs hfl
        (fun t ht => by obtain ⟨r, hr, ha⟩ := ValOK_toks_alive hv t ht; exact ⟨r, hr, ha⟩)
    have hback : ∀ t, InCells (allLa fr stk) (setHomes m2 v (fr.addr x none).aid) t →
        InCells (allLa fr stk) m t ∨ t ∈ v.toks := fun t ht => InCells_setCell hs ht
    have hrefs : RefInv (setHomes m2 v (fr.addr x none).aid) := by
      refine (hI.refs.revoke.setCell hs ?_ ?_ ?_ ?_).congr (fun _ _ h => h) (fun l r h => ⟨r, h, rfl⟩)
        fun _ h => h.congr (setHomes_loans _ _ _)
      · intro p hp
        obtain ⟨lt, hc⟩ := hv.chain hp
        obtain ⟨rd, hrd, -⟩ := hc p (mem_chainOf_self m p)
        exact (deact_revoke m none _ true).2 p rd hrd
      · intro p hp hmp pos hr
        exact hU.free p (mem_mutLoans_one.mpr ⟨hp, hmp.of_revoke⟩) pos (RefAt_revoke.mp hr)
      · have := hU.nodup
        simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil] at this
        rw [isMutB_revoke]; exact this
      · intro p hp hmp hk
        exact hU.heap p (mem_mutLoans_one.mpr ⟨hp, hmp.of_revoke⟩) (hk.deact (deact_revoke _ _ _ _))
    have hRA : ∀ pos p, RefAt (setHomes m2 v (fr.addr x none).aid) pos p →
        (RefAt m pos p ∧ ¬ ∃ pf', pos = fr.addr x pf' ∧ ((none : Option Nat) = none ∨ pf' = none)) ∨ p ∈ v.loans := by
      intro pos p hr
      rcases RefAt_setCell hs hr with ⟨h, hn⟩ | ⟨-, -, hin⟩
      · refine Or.inl ⟨RefAt_revoke.mp h, ?_⟩
        rintro ⟨pf', h1, -⟩
        subst h1
        exact hn ⟨rfl, rfl, by cases pf' <;> rfl⟩
      · exact Or.inr hin.mem
    have htk : TokKeep m (setHomes m2 v (fr.addr x none).aid) := by
      obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs
      intro t r hr ha
      exact setHomes_toks _ _ _ t r (by rw [h]; exact hr) ha
    have hkeepN : KeepN env fr ext (fun n => Covd st (lerase live x) n ∨ ∃ s ∈ extra, Loan.site n ∈ s)
        (fun p => p ∈ v.loans ∧ MutL m p) m (setHomes m2 v (fr.addr x none).aid) := by
      refine ⟨fun W hW l hc d hd => ?_, fun pos p hmp hr => ?_, fun p hmp => ?_⟩
      · rw [setHomes_loans, hlo2]
        exact hk.1 W (fun n hn => (hW n hn).elim Or.inl fun h => Or.inr (Or.inr h)) l hc d hd
      · rcases hRA pos p hr with ⟨h, -⟩ | h
        · exact Or.inl h
        · exact Or.inr ⟨h, hmp⟩
      · rw [MutL, setHomes_loans, hlo2]; exact hmp.revoke
    have hkp : ∀ (S S' : Lt → LSet) t w, SitesIn S C → SetSubW env S S' →
        (∀ lt L, L ∈ S lt → L ∉ S' lt → ∀ rp rd pos, PinW env fr ext L rp rd pos →
          ∃ pf', pos = fr.addr x pf' ∧ ((none : Option Nat) = none ∨ pf' = none)) →
        (∀ l ∈ w.loans, ∀ p ∈ v.loans, MutL m p → NoEdge m (· = l) p) →
        ValOK env fr ext m S t w → ValOK env fr ext (setHomes m2 v (fr.addr x none).aid) S' t w :=
      fun S S' t w hS hsub hdead hno hw =>
        store_keep hm hk (deact_revoke _ _ _ _) (by rw [setHomes_loans, hlo2]) htk hRA hS hsub hdead hno hw
    have hsm : StoreMem0 fr x v m (setHomes m2 v (fr.addr x none).aid) := by
      obtain ⟨al, old, nv, hal', hold, h, hnv⟩ := setCell_some hs
      rw [revoke_allocs, hal] at hal'
      cases hal'
      have hnv' : nv = v := by
        rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
        · exact h
        · simp [Frame.addr] at h
      subst hnv' h
      refine ⟨deact_revoke m none (fr.addr x none) true,
        fun pos p hr => (hRA pos p hr).elim (fun h => Or.inl h.1) Or.inr, fun b hb => ?_, ?_⟩
      · have := cellAt_other (m := revoke m none (fr.addr x none) true)
          (al := { live := true, cells := [v0].set (fr.addr x none).idx nv }) (b := b) hb
        rw [cellAt_revoke] at this
        rw [← this]; rfl
      · show cellAt _ (fr.addr x none) = some nv
        simp [cellAt, setHomes_allocs, Frame.addr]
    have hkc : ∀ l r', (setHomes m2 v (fr.addr x none).aid).loans l = some r' → r'.active = true →
        m.loans l = some r' ∧ ∀ w, cellAt m r'.addr = some w →
          cellAt (setHomes m2 v (fr.addr x none).aid) r'.addr = some w := by
      intro l r' h1 h2
      rw [setHomes_loans, hlo2] at h1
      obtain ⟨h0, hov⟩ := revoke_owner_active h1 h2
      refine ⟨h0, fun w hw => ?_⟩
      by_cases haid : r'.addr.aid = (fr.addr x none).aid
      · exfalso
        have hidx : r'.addr.idx ≠ 0 := by
          intro h0'
          have : ovlF r'.addr.fld none = true := by cases r'.addr.fld <;> rfl
          simp [Addr.overlap, haid, h0', Frame.addr, this] at hov
        obtain ⟨n, hn⟩ := Nat.exists_eq_succ_of_ne_zero hidx
        simp [cellAt, haid, hal, hn] at hw
      · rw [hsm.2.2.1 _ haid]; exact hw
    have hc5 : ∀ l r', (setHomes m2 v (fr.addr x none).aid).loans l = some r' → r'.active = true →
        cellAt (setHomes m2 v (fr.addr x none).aid) r'.addr = cellAt m r'.addr := by
      intro l r' h1 h2
      have h1' := h1
      rw [setHomes_loans, hlo2] at h1'
      obtain ⟨h0, hov⟩ := revoke_owner_active h1' h2
      by_cases haid : r'.addr.aid = (fr.addr x none).aid
      · have hidx : r'.addr.idx ≠ 0 := by
          intro h0'
          have : ovlF r'.addr.fld none = true := by cases r'.addr.fld <;> rfl
          simp [Addr.overlap, haid, h0', Frame.addr, this] at hov
        obtain ⟨n, hn⟩ := Nat.exists_eq_succ_of_ne_zero hidx
        have hm0 : cellAt m r'.addr = none := by simp [cellAt, haid, hal, hn]
        rw [hm0]
        obtain ⟨al, old, nv, hal', hold, h, hnv⟩ := setCell_some hs
        rw [revoke_allocs, hal] at hal'
        cases hal'
        subst h
        simp [cellAt, haid, hn, upd, Frame.addr]
      · exact hsm.2.2.1 _ haid
    have hhi : HeapInv (setHomes m2 v (fr.addr x none).aid) :=
      (hI.hinv.owner_write hm.loans (hm.haid_local hx none) hs).setHomes _ _
    have hact : ∀ l r', (setHomes m2 v (fr.addr x none).aid).loans l = some r' → r'.active = true →
        r'.addr ≠ fr.addr x none ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr := by
      intro l r' h1 h2
      rw [setHomes_loans, hlo2] at h1
      obtain ⟨h0, hov⟩ := revoke_owner_active h1 h2
      refine ⟨fun he => ?_, r', h0, h2, rfl⟩
      rw [he] at hov; simp [Addr.overlap, ovlF, Frame.addr] at hov
    have hW : ∀ L', (∀ y ∈ L', y ≠ x → y ∈ L ∧ y ∈ live) →
        InvW (⟨env, ext, L', killThrough env (setH st x { init := .yes, slots }) x none, fr⟩ :: stk)
          (setHomes m2 v (fr.addr x none).aid) := by
      intro L' hL'
      have hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI.outer F hF).mem.la_len
      exact (InvW.store hI.w hvw hx hxs hm.la_len hI.las hmF (fun y hy hyx => (hL' y hy hyx).1) hact
        hsm.2.2.1 hsm.2.2.2).killThrough hx none hm.la_len hI.las hI.sground hmF
    have hB : ∀ L', (∀ y ∈ L', y ≠ x → y ∈ L ∧ y ∈ live) →
        InvB (⟨env, ext, L', killThrough env (setH st x { init := .yes, slots }) x none, fr⟩ :: stk)
          (setHomes m2 v (fr.addr x none).aid) := by
      intro L' hL'
      have hmF : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI.outer F hF).mem.la_len
      have hanc : ∀ q ∈ v.loans, MutL m q → NoEdge m (fun l => l ∈ v.loans ∨
          ∃ H ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∃ y, y < H.env.N ∧ y ∈ H.live ∧
            (getH H.st y).init = .yes ∧ ∃ w, cellAt m (H.fr.addr y none) = some w ∧ l ∈ w.loans) q := by
        intro q hqv hqm l hlC e he re hre hpe
        have hqM : q ∈ mutLoans m [v] := by
          simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil, List.mem_filter]
          exact ⟨hqv, isMutB_iff.mpr hqm⟩
        rcases hlC with hl | ⟨H, hH, y, hy, hyl, hyi, w, hw, hlw⟩
        · exact hU.self q hqM l (by simpa using hl) e he re hre hpe
        · rcases List.mem_cons.mp hH with rfl | hH
          · exact hU.held q hqM l ⟨y, hyl, hy, hyi, w, hw, Or.inl hlw⟩ e he re hre hpe
          · exact hU.outer H hH q hqM l ⟨y, hyl, hy, hyi, w, hw, Or.inl hlw⟩ e he re hre hpe
      exact (InvB.store hI.b hvb hx hxs hm.la_len hI.las hmF (fun y hy hyx => (hL' y hy hyx).1) hact
        hsm.2.2.1 hsm.2.2.2 (fun l _ _ => (chainOf_congr (m := revoke m none (fr.addr x none) true)
          (by rw [setHomes_loans, hlo2]) l).trans (by rw [chainOf_revoke']))
        hm.loans (fun _ _ _ hmv => MutAt_mutL hmv hv) hanc).killThrough hx none hm.la_len hI.las hI.sground hmF
    refine ⟨fun L' hL' => hI.lift ⟨hm2'.congr rfl rfl rfl rfl, ?_, ?_, ?_⟩ hz ?_ htok hrefs hhi (hW L' hL') (hB L' hL'), hkeepN,
      fun t r h ha => htk t r h ha, hback, ⟨hsm, hc5⟩, fun S t w hS hno hw => ?_, hact⟩
    rotate_right
    · refine hkp _ _ _ _ (fun lt n hn => Or.inr (Or.inr (hS lt n hn))) (setSubW_filter S x none)
        (fun lt L hL hL' rp rd pos hpw => ?_) hno hw
      have hd : (!deadThrough env x none L) = false := by
        cases hg : (!deadThrough env x none L)
        · rfl
        · exact absurd (List.mem_filter.mpr ⟨hL, hg⟩) hL'
      exact (dead_facts (fr := fr) (ext := ext) hd).2 rp rd pos hpw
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
        refine ⟨v, ?_, ?_⟩
        · obtain ⟨al, old, nv, hal', hold, h, hnv⟩ := setCell_some hs
          rw [revoke_allocs, hal] at hal'
          cases hal'
          have hnv' : nv = v := by
            rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
            · exact h
            · simp [Frame.addr] at h
          subst hnv' h
          show cellAt _ (fr.addr y none) = some nv
          simp [cellAt, setHomes_allocs, Frame.addr]
        · have hSS : slotSet slots = ({ init := .yes, slots } : Holder).set := by
            funext lt; cases lt <;> rfl
          rw [hSS] at hv
          refine hkp _ _ _ _ (fun lt n hn => ?_) (setSubW_killThrough _ y none)
            (fun lt L hL hL' _ _ _ hpw => pin_dead hL hL' hpw)
            (fun l hl p hp hmp => (hU.self p (mem_mutLoans_one.mpr ⟨hp, hmp⟩)).mono
              fun l' hl' => by subst hl'; simpa using hl) hv
          rw [← hSS] at hn
          refine Or.inr (Or.inl ?_)
          cases lt with
          | static => simp [slotSet] at hn
          | v j =>
            simp only [slotSet, List.getD_eq_getElem?_getD] at hn
            cases hj : slots[j]? with
            | none => simp [hj] at hn
            | some s => simp only [hj, Option.getD_some] at hn; exact ⟨s, List.mem_of_getElem? hj, hn⟩
      · rw [getH_setH_other hxy] at hyi ⊢
        have hyl' : y ∈ live := (hL' y hyl hxy).2
        have hyL : y ∈ L := (hL' y hyl hxy).1
        obtain ⟨w, hw, hwok⟩ := hI.held y hy hyL hyi
        have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
          have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
          have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
          rw [addr_aid hy', addr_aid hx']
          intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
        refine ⟨w, ?_, ?_⟩
        · obtain ⟨al, _, nv, _, _, h, -⟩ := setCell_some hs
          subst h
          have := cellAt_other (m := revoke m none (fr.addr x none) true)
            (al := { al with cells := al.cells.set (fr.addr x none).idx nv }) hne
          rw [cellAt_revoke] at this
          rw [← hw, ← this]; rfl
        · refine hkp _ _ _ _ (fun lt n hn => Or.inl (sitesIn_holder (by simp [hyl', hxy]) lt n hn))
            (setSubW_killThrough _ x none) (fun lt L hL hL' _ _ _ hpw => pin_dead hL hL' hpw)
            (fun l hl p hp hmp => (hU.held p (mem_mutLoans_one.mpr ⟨hp, hmp⟩)).mono
              fun l' hl' => by subst hl'; exact ⟨y, hyL, hy, hyi, w, hw, Or.inl hl⟩) hwok
    · intro y hy hyl hyi w hw
      have hys : y < (setH st x { init := .yes, slots }).length := by simp; omega
      rw [getH_killThrough hys] at hyi ⊢
      by_cases hxy : y = x
      · subst hxy
        rw [getH_setH_same hxs]
        rw [hsm.2.2.2] at hw; cases hw
        have hSS : slotSet slots = ({ init := .yes, slots } : Holder).set := by
          funext lt; cases lt <;> rfl
        intro b as a l0 r' hrl hr' ha' hra'
        subst hra'
        obtain ⟨h0, hcm⟩ := hkc l0 r' hr' ha'
        obtain ⟨w, hcw, hwok⟩ := hvt b as _ l0 r' hrl h0 ha' rfl
        refine ⟨w, hcm w hcw, ?_⟩
        rw [hSS] at hwok
        refine TgtVal.of_val rfl (fun t u hu hu' => hkp _ _ _ _ (fun lt n hn => ?_) (setSubW_killThrough _ y none)
          (fun lt L hL hL' _ _ _ hpw => pin_dead hL hL' hpw)
          (fun l hl p hp hmp => (hUt p (mem_mutLoans_one.mpr ⟨hp, hmp⟩)).mono
            fun l' hl' => by subst hl'; exact ⟨b, as, _, l0, r', w, hrl, h0, ha', rfl, hcw, hu _ hl⟩) hu') hwok
        rw [← hSS] at hn
        refine Or.inr (Or.inl ?_)
        cases lt with
        | static => simp [slotSet] at hn
        | v j =>
          simp only [slotSet, List.getD_eq_getElem?_getD] at hn
          cases hj : slots[j]? with
          | none => simp [hj] at hn
          | some s => simp only [hj, Option.getD_some] at hn; exact ⟨s, List.mem_of_getElem? hj, hn⟩
      · rw [getH_setH_other hxy] at hyi ⊢
        have hyl' : y ∈ live := (hL' y hyl hxy).2
        have hyL : y ∈ L := (hL' y hyl hxy).1
        have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
          have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
          have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
          rw [addr_aid hy', addr_aid hx']
          intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
        rw [hsm.2.2.1 _ hne] at hw
        intro b as a l0 r' hrl hr' ha' hra'
        subst hra'
        obtain ⟨h0, hcm⟩ := hkc l0 r' hr' ha'
        obtain ⟨w2, hcw, hwok⟩ := hI.tgt y hy hyL hyi w hw b as _ l0 r' hrl h0 ha' rfl
        refine ⟨w2, hcm w2 hcw, ?_⟩
        exact TgtVal.of_val rfl (fun t u hu hu' => hkp _ _ _ _ (fun lt n hn => Or.inl (sitesIn_holder (by simp [hyl', hxy]) lt n hn))
          (setSubW_killThrough _ x none) (fun lt L hL hL' _ _ _ hpw => pin_dead hL hL' hpw)
          (fun l hl p hp hmp => (hU.held p (mem_mutLoans_one.mpr ⟨hp, hmp⟩)).mono
            fun l' hl' => by subst hl'; exact ⟨y, hyL, hy, hyi, w, hw, Or.inr ⟨b, as, _, l0, r', w2, hrl, h0, ha', rfl, hcw, hu _ hl⟩⟩) hu') hwok
    · intro F hF p hp
      simp only [false_or, or_false] at hp
      exact hU.outer F hF p (mem_mutLoans_one.mpr ⟨hp.1, hp.2.of_revoke⟩)

end Borrowck.Proof
