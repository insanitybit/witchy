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

/-- What a store of `v` into local `x` does to memory: loans only end, only `v`'s references
are new, and only `x`'s cell changes, to `v`. -/
def StoreMem (fr : Frame) (x : Nat) (v : Val) (m m' : Mem) : Prop :=
  Deact m.loans m'.loans ∧ (∀ pos p, RefAt m' pos p → RefAt m pos p ∨ p ∈ v.loans) ∧
    (∀ b : Addr, b.aid ≠ (fr.addr x none).aid → cellAt m' b = cellAt m b) ∧
    cellAt m' (fr.addr x none) = some v

/-- Storing a whole local. `extra` are the loan sets of values still in flight, which the
store must spare. -/
theorem storeLocal_sound {stk L live st slots st' m v x} {extra : List LSet} (hI : Inv env ext stk L st fr m)
    (hx : x < env.N)
    (hslen : (env.local x).nslots ≤ slots.length)
    (ha : assignLocal env st live x slots = .ok st')
    (hex : (extra.all fun s => s.all (loanOK env { root := x } .shallow)) = true)
    (hv : ValOK env fr ext m (slotSet slots) (env.local x).ty v)
    (hfl : Flight (allLa fr stk) m v.toks) (hU : Unpinned env stk fr L st m [v]) :
    Safe (storeLocal fr m x v) fun m' =>
      (∀ L', (∀ y ∈ L', y ≠ x → y ∈ L ∧ y ∈ live) → Inv env ext stk L' st' fr m') ∧
      KeepN env fr ext (fun n => Covd st (lerase live x) n ∨ ∃ s ∈ extra, Loan.site n ∈ s)
        (fun p => p ∈ v.loans ∧ MutL m p) m m' ∧
      (∀ t r, m.toks t = some r → r.alive = true →
        ∃ r', m'.toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind) ∧
      (∀ t, InCells (allLa fr stk) m' t → InCells (allLa fr stk) m t ∨ t ∈ v.toks) ∧
      StoreMem fr x v m m' := by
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
    have hsm : StoreMem fr x v m (setHomes m2 v (fr.addr x none).aid) := by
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
    have hhi : HeapInv (setHomes m2 v (fr.addr x none).aid) :=
      (hI.hinv.owner_write hm.loans (hm.haid_local hx none) hs).setHomes _ _
    refine ⟨fun L' hL' => hI.lift ⟨hm2'.congr rfl rfl rfl rfl, ?_, ?_⟩ hz ?_ htok hrefs hhi, hkeepN,
      fun t r h ha => htk t r h ha, hback, hsm⟩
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
              fun l' hl' => by subst hl'; exact ⟨y, hyL, hy, hyi, w, hw, hl⟩) hwok
    · intro F hF p hp
      simp only [false_or, or_false] at hp
      exact hU.outer F hF p (mem_mutLoans_one.mpr ⟨hp.1, hp.2.of_revoke⟩)

end Borrowck.Proof
