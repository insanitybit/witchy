import Borrowck.Proof.Operand

/-! Evaluating operands is safe and gives values of the checker's abstract values. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-- Values in flight carry `&mut` loans no cell holds, each once, and no chain of the values
themselves, of a live local or of a suspended frame was taken through them. -/
structure Unpinned (env : Env) (stk : List SFrame) (fr : Frame) (live : List Nat) (st : AState)
    (m : Mem) (vs : List Val) : Prop where
  nodup : (mutLoans m vs).Nodup
  free : ∀ p ∈ mutLoans m vs, ∀ pos, ¬ RefAt m pos p
  self : ∀ p ∈ mutLoans m vs, NoEdge m (· ∈ vs.flatMap Val.loans) p
  held : ∀ p ∈ mutLoans m vs, NoEdge m (HeldIn env live st fr m) p
  outer : OuterFree stk m (· ∈ mutLoans m vs)
  heap : ∀ p ∈ mutLoans m vs, ¬ HeapKid m p

theorem Unpinned.nil {stk live st m} {vs : List Val} (h : mutLoans m vs = []) :
    Unpinned env stk fr live st m vs :=
  ⟨by rw [h]; exact List.nodup_nil, by simp [h], by simp [h], by simp [h],
    fun _ _ _ hp => by simp [h] at hp, by simp [h]⟩

theorem chainOf_deact {m m' : Mem} (hd : Deact m.loans m'.loans) : chainOf m' = chainOf m := by
  funext l
  refine chain_eq_of_loans (fun d => ?_) (fun d r r' h h' => ?_) _ _
  · cases h : m.loans d with
    | none =>
      cases h' : m'.loans d with
      | none => rfl
      | some r' => obtain ⟨r, hr, -⟩ := hd.1 d r' h'; rw [h] at hr; cases hr
    | some r => obtain ⟨r', h'⟩ := hd.2 d r h; rw [h']; rfl
  · obtain ⟨r0, h0, -, -, hp, -⟩ := hd.1 d r' h'
    rw [h] at h0; cases h0; exact hp

theorem NoEdge.deact {m m' : Mem} {C : Nat → Prop} {p} (h : NoEdge m C p) (hd : Deact m.loans m'.loans) :
    NoEdge m' C p := by
  intro l hl e he re hre
  rw [chainOf_deact hd] at he
  obtain ⟨r, hr, -, -, hp, -⟩ := hd.1 e re hre
  rw [hp]; exact h l hl e he r hr

theorem MutL.of_deact {m m' : Mem} (hd : Deact m.loans m'.loans) {p} (h : MutL m' p) : MutL m p := by
  obtain ⟨r, h1, h2⟩ := h
  obtain ⟨r0, h0, hk, -⟩ := hd.1 p r h1
  exact ⟨r0, h0, hk ▸ h2⟩

/-- Facts about values in flight that sequencing needs: loans only lose activity; the values'
loans were held by live locals; no new holder appears; their `&mut` loans were in cells, and no
chain in force for the live sets was taken through them. -/
structure OpMore (env : Env) (ext : Ext) (stk : List SFrame) (fr : Frame) (st : AState) (live : List Nat)
    (m : Mem) (st1 : AState) (m1 : Mem) (vs : List Val) : Prop where
  deact : Deact m.loans m1.loans
  orig : ∀ l ∈ vs.flatMap Val.loans, HeldIn env live st fr m l
  back : ∀ l, HeldIn env live st1 fr m1 l → HeldIn env live st fr m l
  oback : ∀ F ∈ stk, ∀ l, HeldIn F.env F.live F.st F.fr m1 l → HeldIn F.env F.live F.st F.fr m l
  src : ∀ p ∈ mutLoans m1 vs, ∃ pos, RefAt m pos p
  pins : ∀ p ∈ mutLoans m1 vs, ∀ (W : Loan → Prop) l, (∀ n, W (.site n) → Covd st live n) →
    ChainOK env fr ext m W l → NoEdge m (· = l) p

/-- What evaluating an operand gives: the invariant for the live set, a value of the
abstract value whose loans are protected by the live set and that no chain was taken through,
and the chains the live set protects kept. -/
def OpPost (env : Env) (ext : Ext) (stk : List SFrame) (fr : Frame) (st : AState) (live : List Nat)
    (m : Mem) (av : AV) (st1 : AState) (m1 : Mem) (v : Val) : Prop :=
  Inv env ext stk live st1 fr m1 ∧ ValOK env fr ext m1 av.set av.ty v ∧
    SitesIn av.set (Covd st live) ∧ SameSlots st st1 ∧ KeepFor env fr ext (Covd st live) m m1 ∧
    m1.toks = m.toks ∧ TokMove (allLa fr stk) m m1 v.toks ∧ Unpinned env stk fr live st1 m1 [v] ∧
    OpMore env ext stk fr st live m st1 m1 [v] ∧
    ValW (⟨env, ext, live, st1, fr⟩ :: stk) m1 env fr ext av.set av.ty v

theorem MutAt_copy {adts : List AdtDecl} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (hc : ty.isCopy adts = true) : ¬ MutAt adts ty v pt a l := by
  intro h
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h
    | ref k lt p =>
      cases k
      · exact h
      · simp [Ty.isCopy, Leaf.isCopy] at hc
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, lt, p, hd, hvr, -, hf, -⟩ := h
    simp only [Ty.isCopy, List.all_eq_true] at hc
    have := hc _ (mem_adtFields hd (List.mem_of_getElem? hvr) (List.mem_of_getElem? hf))
    simp [Leaf.isCopy] at this

theorem ValW.of_none {Fs m S ty v} (h : ∀ pt a l, ¬ MutAt env.adts ty v pt a l) :
    ValW Fs m env fr ext S ty v :=
  fun pt a l _ hm => absurd hm (h pt a l)

theorem ValW.of_copy {Fs m S ty v} (h : ty.isCopy env.adts = true) : ValW Fs m env fr ext S ty v :=
  ValW.of_none fun _ _ _ => MutAt_copy h

theorem Frozen.setCell {stk : List SFrame} {m m2 : Mem} {t : Addr} {v : Val}
    (hlas : (allLa fr stk).Nodup) (ht : t.aid ∈ fr.la) (hs : setCell m t v = some m2) :
    Frozen (keepLa stk) (fun p => p ∈ v.loans ∧ MutL m p) m m2 := by
  obtain ⟨al, old, nv, hal, hold, hm2, -⟩ := setCell_some hs
  have hlo : m2.loans = m.loans := by rw [hm2]
  refine ⟨by rw [hm2]; exact Nat.le_refl _, fun aid hn => ?_, fun l r h _ _ _ => by rw [hlo] at h; exact h,
    fun l _ _ d _ => by rw [hlo], fun pos p hm hr => ?_, fun p ⟨r, h1, h2⟩ => ⟨r, by rw [hlo]; exact h1, h2⟩,
    fun h => h.congr hlo, fun t r h ha => ⟨r, by rw [hm2]; exact h, ha, rfl⟩⟩
  · have : aid ≠ t.aid := fun h => nodup_append_disj hlas ht (h ▸ hn)
    rw [hm2]; simp [upd, this]
  · rcases RefAt_setCell hs hr with ⟨h, -⟩ | ⟨-, -, hin⟩
    · exact Or.inl h
    · exact Or.inr ⟨hin.mem, hm⟩

theorem Frozen.setHomes (K : List Nat) (m : Mem) (v : Val) (aid : Nat) :
    Frozen K (fun _ => False) m (setHomes m v aid) where
  nextA := Nat.le_refl _
  allocs := fun _ _ => rfl
  loansNew := fun _ _ h _ _ _ => h
  chains := fun _ _ _ _ _ => rfl
  pos := fun _ _ _ h => Or.inl h
  kinds := fun _ h => h
  haid := id
  toks := by
    intro t r h ha
    simp only [Sem.setHomes, h]
    split
    · exact ⟨_, rfl, ha, rfl⟩
    · exact ⟨r, rfl, ha, rfl⟩

theorem local_mem {m : Mem} (hm : MemOK env fr m) {x : Nat} (hx : x < env.N) (pf : Option Nat) :
    (fr.addr x pf).aid ∈ fr.la := by
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  rw [addr_aid hx']; exact List.getElem_mem hx'

theorem cellAt_local {m : Mem} {x : Nat} {live : Bool} {v : Val}
    (hal : m.allocs (fr.addr x none).aid = some { live, cells := [v] }) :
    cellAt m (fr.addr x none) = some v := cellAt_one_none hal

theorem useRef_ok {m : Mem} {a : Addr} {l : Nat} (hv : validLoan m l = true) (hl : isLive m a.aid = true) :
    useRef m a l = .ok () := by
  simp [useRef, Res.ofBool, hv, hl]

/-! Moving a value out of a local: its `&mut` loans become unpinned. -/

/-- A store of a value with no `&mut` loan keeps every chain. -/
theorem KeepFor.setCell {C : Nat → Prop} {m m' : Mem} {t : Addr} {v : Val} (hs : setCell m t v = some m')
    (hv : ∀ p ∈ v.loans, ¬ MutL m p) : KeepFor env fr ext C m m' := by
  have hlo : m'.loans = m.loans := by obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs; rw [h]
  refine ⟨fun _ _ _ _ d _ => by rw [hlo], fun pos p hm hr => ?_,
    fun p ⟨r, h1, h2⟩ => ⟨r, by rw [hlo]; exact h1, h2⟩⟩
  rcases RefAt_setCell hs hr with ⟨h, -⟩ | ⟨-, -, hin⟩
  · exact h
  · exact absurd hm (hv p hin.mem)

theorem LVOK.chain {m S t a l} (h : LVOK env fr ext m S t (.ref a l)) :
    ∃ lt, ChainOK env fr ext m (· ∈ S lt) l := by
  cases t with
  | base b => cases b <;> simp [LVOK, BaseVal, TokVal] at h
  | ref k lt pt =>
    obtain ⟨a', l', r, he, -, -, -, -, hc, -⟩ := h
    cases he; exact ⟨lt, hc⟩

/-- Every loan a typed value holds has its chain in force for one of the value's sets. -/
theorem ValOK.chain {m S t v l} (hv : ValOK env fr ext m S t v) (hl : l ∈ v.loans) :
    ∃ lt, ChainOK env fr ext m (· ∈ S lt) l := by
  cases t with
  | leaf t =>
    obtain ⟨lv, rfl, h⟩ := hv
    cases lv with
    | ref a l' =>
      simp only [refOf_lf, List.mem_singleton] at hl; subst hl
      exact h.chain
    | _ => simp [loans_lf, refOf] at hl
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := hv
    rw [loans_con] at hl
    obtain ⟨y, hy, hyr⟩ := List.mem_filterMap.mp hl
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hy
    have hy' := h5 i (by omega) hi
    cases hfi : fs[i] with
    | ref a l' =>
      rw [hfi] at hyr hy'; simp only [refOf, Option.some.injEq] at hyr; subst hyr
      exact hy'.chain
    | _ => rw [hfi] at hyr; simp [refOf] at hyr

/-- A chain in force for `W` has no edge out of a `&mut` loan held at `pos` when no member of
`W` pins there. -/
theorem noEdge_of_pins {E : Env} {F : Frame} {X : Ext} {m : Mem} {C : Nat → Prop} {p : Nat} {pos : Addr}
    (hch : ∀ l, C l → ∃ W, ChainOK E F X m W l ∧ ∀ L rp rd, W L → ¬ PinW E F X L rp rd pos)
    (hr : RefAt m pos p) (hmut : MutL m p) : NoEdge m C p := by
  intro l hl e he re hre hpe
  obtain ⟨W, hc, hW⟩ := hch l hl
  obtain ⟨rd, hrd, -, -, hpin⟩ := hc e he
  rw [hre] at hrd; cases hrd
  obtain ⟨rp, hrp, hk⟩ := hmut
  obtain ⟨L, hL, hpw⟩ := hpin p rp hpe hrp hk pos hr
  exact hW L rp re hL hpw

theorem NoEdge.congr {m m' : Mem} {C : Nat → Prop} {p} (h : NoEdge m C p) (hlo : m'.loans = m.loans) :
    NoEdge m' C p := h.of_spare fun _ _ _ _ => by rw [hlo]

/-- A move of local `x` conflicts with every reborrow through `x` a live local holds, so no
member of a live local's set pins at `x`. -/
theorem no_local_pin {m : Mem} (hm : MemOK env fr m) {st live} {W : Loan → Prop}
    (hW : ∀ n, W (.site n) → Covd st live n) {x : Nat} (hx : x < env.N)
    (hacc : accessOK env st live { root := x } .move = true) (pf : Option Nat) :
    ∀ L rp rd, W L → ¬ PinW env fr ext L rp rd (fr.addr x pf) := by
  intro L rp rd hL hpw
  cases L with
  | sym i => exact hpw.2 (local_mem hm hx pf)
  | site n =>
    obtain ⟨si, hsi, hd, hr, hpos, -, -⟩ := hpw
    have hrx : si.place.root = x := by
      have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
      have hr' : si.place.root < fr.la.length := by rw [hm.la_len]; exact hr
      have := congrArg Addr.aid hpos
      rw [addr_aid hx', addr_aid hr'] at this
      exact ((List.Nodup.getElem_inj hm.la_nodup).mp this).symm
    have := accessOK_covd hacc (hW n hL)
    simp [loanOK, hsi, conflicts, hd, hrx, ovl] at this

theorem cellAt_local_fld {m : Mem} {x tg i : Nat} {fs : List LV}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [.con tg fs] }) (hi : i < fs.length) :
    cellAt m (fr.addr x (some i)) = some (.lf fs[i]) := by
  have h : m.allocs (fr.la.getD x 0) = some { live := true, cells := [.con tg fs] } := hal
  unfold cellAt; simp only [Frame.addr]; rw [h]; simp [hi]

theorem refAt_local {m : Mem} {x : Nat} {v : Val}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v] }) {p} (hp : p ∈ v.loans) :
    ∃ pf, RefAt m (fr.addr x pf) p := by
  have hlv : ∀ pf, isLive m (fr.addr x pf).aid = true := fun pf => by
    rw [addr_aid_pf (pf' := none)]; simp [isLive, hal]
  cases v with
  | lf lv =>
    cases lv with
    | ref a l =>
      simp only [refOf_lf, List.mem_singleton] at hp; subst hp
      exact ⟨none, hlv none, a, cellAt_local hal⟩
    | _ => simp [loans_lf, refOf] at hp
  | con tg fs =>
    rw [loans_con] at hp
    obtain ⟨y, hy, hyr⟩ := List.mem_filterMap.mp hp
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hy
    cases hfi : fs[i] with
    | ref a l =>
      rw [hfi] at hyr; simp only [refOf, Option.some.injEq] at hyr; subst hyr
      exact ⟨some i, hlv _, a, by rw [cellAt_local_fld hal hi, hfi]⟩
    | _ => rw [hfi] at hyr; simp [refOf] at hyr
  | uninit => simp [Val.loans] at hp

theorem nodup_filterMap_filter {α} {g : α → Option Nat} {P : Nat → Bool} :
    ∀ {l : List α}, (∀ i j p (hi : i < l.length) (hj : j < l.length), g l[i] = some p → g l[j] = some p →
      P p = true → i = j) → ((l.filterMap g).filter P).Nodup
  | [], _ => by simp
  | x :: l, h => by
    have tl := nodup_filterMap_filter (l := l) (fun i j p hi hj gi gj hp => by
      have := h (i+1) (j+1) p (by simp; omega) (by simp; omega) (by simpa using gi) (by simpa using gj) hp
      omega)
    cases gx : g x with
    | none => simpa [List.filterMap_cons, gx] using tl
    | some q =>
      simp only [List.filterMap_cons, gx, List.filter_cons]
      split
      · refine List.nodup_cons.mpr ⟨fun hq => ?_, tl⟩
        obtain ⟨hq1, hq2⟩ := List.mem_filter.mp hq
        obtain ⟨y, hy, gy⟩ := List.mem_filterMap.mp hq1
        obtain ⟨k, hk, rfl⟩ := List.mem_iff_getElem.mp hy
        have := h 0 (k+1) q (by simp) (by simp; omega) (by simpa using gx) (by simpa using gy) (by assumption)
        omega
      · exact tl

/-- The `&mut` loans of a local's value are distinct: each is held at one cell. -/
theorem local_mut_nodup {m : Mem} (hr : RefInv m) {x : Nat} {v : Val}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v] }) :
    (v.loans.filter (isMutB m)).Nodup := by
  cases v with
  | lf lv => cases lv <;> exact List.Nodup.sublist (List.filter_sublist) (by simp [loans_lf, refOf])
  | uninit => simp [Val.loans]
  | con tg fs =>
    rw [loans_con]
    refine nodup_filterMap_filter fun i j p hi hj gi gj hp => ?_
    have hra : ∀ k (hk : k < fs.length), refOf fs[k] = some p → RefAt m (fr.addr x (some k)) p := by
      intro k hk gk
      cases hfk : fs[k] with
      | ref a l =>
        rw [hfk] at gk; simp only [refOf, Option.some.injEq] at gk; subst gk
        exact ⟨by rw [addr_aid_pf (pf' := none)]; simp [isLive, hal], a, by rw [cellAt_local_fld hal hk, hfk]⟩
      | _ => rw [hfk] at gk; simp [refOf] at gk
    have := hr.uniq _ _ p (hra i hi gi) (hra j hj gj) (isMutB_iff.mp hp)
    simpa [Frame.addr] using this

theorem ChainOK.valid {m W l} (h : ChainOK env fr ext m W l) : validLoan m l = true := by
  apply List.all_eq_true.mpr
  intro d hd
  obtain ⟨rd, hrd, ha, -⟩ := h d hd
  simp [loanActive, hrd, ha]

theorem LVOK_copy_shr {m S t a l} (h : LVOK env fr ext m S t (.ref a l)) (hc : t.isCopy = true) :
    ¬ MutL m l := by
  cases t with
  | base b => cases b <;> simp [LVOK, BaseVal, TokVal] at h
  | ref k lt pt =>
    obtain ⟨a', l', r, he, h1, -, h3, -⟩ := h
    cases he
    rintro ⟨r', h1', hk⟩
    rw [h1] at h1'; cases h1'
    cases k <;> simp_all [Leaf.isCopy]

/-- A value of a copyable type holds no `&mut` loan. -/
theorem ValOK_copy_shr {m S t v} (h : ValOK env fr ext m S t v) (hc : t.isCopy env.adts = true) :
    ∀ p ∈ v.loans, ¬ MutL m p := by
  intro p hp
  cases t with
  | leaf l =>
    obtain ⟨lv, rfl, hlv⟩ := h
    cases lv with
    | ref a l' => simp only [refOf_lf, List.mem_singleton] at hp; subst hp; exact LVOK_copy_shr hlv hc
    | _ => simp [loans_lf, refOf] at hp
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := h
    rw [loans_con] at hp
    obtain ⟨y, hy, hyr⟩ := List.mem_filterMap.mp hp
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hy
    have hi' : i < vr.fields.length := h4 ▸ hi
    cases hfi : fs[i] with
    | ref a l' =>
      rw [hfi] at hyr; simp only [refOf, Option.some.injEq] at hyr; subst hyr
      have := h5 i hi' hi; rw [hfi] at this
      refine LVOK_copy_shr this ?_
      rw [Leaf.isCopy_subst]
      simp only [Ty.isCopy, List.all_eq_true] at hc
      exact hc _ (mem_adtFields h1 (List.mem_of_getElem? h2) (List.getElem_mem hi'))
    | _ => rw [hfi] at hyr; simp [refOf] at hyr

theorem mutLoans_nil {m : Mem} {v : Val} (h : ∀ p ∈ v.loans, ¬ MutL m p) : mutLoans m [v] = [] := by
  simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil]
  exact List.filter_eq_nil_iff.mpr fun p hp hm => h p hp (isMutB_iff.mp hm)

theorem PtVal_loans {adts : List AdtDecl} {pt : Pointee} {v : Val} (h : PtVal adts pt v)
    (hnr : pt.toTy.hasRef adts = false) : v.loans = [] := by
  cases pt with
  | base b => rcases PtVal_base.mp h with ⟨-, n, rfl⟩ | ⟨-, n, rfl⟩ <;> rfl
  | adt a as =>
    obtain ⟨tag, fs, rfl, h5⟩ := PtVal_flat h hnr
    rw [loans_con, List.filterMap_eq_nil_iff]
    intro x hx
    obtain ⟨n, rfl⟩ := h5 x hx; rfl

/-- A value read from a cell of a local holds loans of the local's value. -/
theorem loans_of_cell {m : Mem} {x : Nat} {v0 w : Val} {pf : Option Nat}
    (hal : m.allocs (fr.addr x none).aid = some { live := true, cells := [v0] })
    (hw : cellAt m (fr.addr x pf) = some w) : ∀ l ∈ w.loans, l ∈ v0.loans := by
  have h : m.allocs (fr.la.getD x 0) = some { live := true, cells := [v0] } := hal
  intro l hl
  cases pf with
  | none => rw [cellAt_local hal] at hw; cases hw; exact hl
  | some i =>
    unfold cellAt at hw; simp only [Frame.addr] at hw; rw [h] at hw
    cases v0 with
    | lf _ => simp at hw
    | uninit => simp at hw; subst hw; simp [Val.loans] at hl
    | con tg fs =>
      cases hfi : fs[i]? with
      | none => simp [hfi] at hw
      | some y =>
        simp [hfi] at hw; subst hw
        cases y with
        | ref a l' =>
          simp only [refOf_lf, List.mem_singleton] at hl; subst hl
          obtain ⟨hi, he⟩ := List.getElem?_eq_some_iff.mp hfi
          exact refOf_mem_loans hi he
        | _ => simp [loans_lf, refOf] at hl

theorem OpMore.none {stk st live m st1 m1} {vs : List Val} (hd : Deact m.loans m1.loans)
    (hl : vs.flatMap Val.loans = [])
    (hb : ∀ l, HeldIn env live st1 fr m1 l → HeldIn env live st fr m l)
    (ho : ∀ F ∈ stk, ∀ l, HeldIn F.env F.live F.st F.fr m1 l → HeldIn F.env F.live F.st F.fr m l) :
    OpMore env ext stk fr st live m st1 m1 vs :=
  ⟨hd, by simp [hl], hb, ho, by simp [mutLoans, hl], by simp [mutLoans, hl]⟩

theorem HeldIn.of_cells {E : Env} {F : Frame} {L st m m'} (h : ∀ a, cellAt m' a = cellAt m a) {l}
    (hh : HeldIn E L st F m' l) : HeldIn E L st F m l := by
  obtain ⟨y, a, b, c, w, hw, hl⟩ := hh
  exact ⟨y, a, b, c, w, by rw [← h]; exact hw, hl⟩

theorem evalOperand_sound {stk L st live o av st1 m} (hI : Inv env ext stk L st fr m)
    (hlive : ∀ y ∈ live, y ∈ L) (huses : ∀ y ∈ o.uses, y ∈ live) (hok : opOK env.adts env.locals env.N o = true)
    (hc : Borrowck.evalOperand env st live o = .ok (av, st1)) :
    Safe (Sem.evalOperand fr m o) fun r => OpPost env ext stk fr st live m av st1 r.1 r.2 := by
  cases o with
  | const n =>
    obtain ⟨rfl, rfl⟩ := evalOperand_const hc
    refine ⟨hI.anti hlive, ⟨.int n, rfl, n, rfl⟩, ?_, SameSlots.refl _, KeepFor.refl, rfl, TokMove.nil,
      Unpinned.nil (by simp [mutLoans, Val.loans]), OpMore.none (Deact.refl _) (by simp [Val.loans])
        (fun _ h => h) (fun _ _ _ h => h), ValW.of_copy rfl⟩
    intro lt n h; cases lt <;> simp [AV.set] at h
  | move x =>
    obtain ⟨hinit, hacc, rfl, rfl⟩ := evalOperand_move hc
    have hx : x < env.N := by simpa [opOK] using hok
    have hxl : x ∈ live := huses x (by simp [Operand.uses])
    have hm := hI.mem
    obtain ⟨v, hv, hvok⟩ := hI.held x hx (hlive x hxl) hinit
    have hk : KeepFor env fr ext (Covd st live) m (revoke m none (fr.addr x none) true) :=
      keep_owner (p := { root := x }) hm rfl hx (by simp) hacc
    have hI1 := hI.access (m' := revoke m none (fr.addr x none) true) hlive rfl rfl rfl
      (deact_revoke _ _ _ _) hk (frozen_owner hI.las hm hx none true) rfl
    obtain ⟨v0, hal⟩ := local_alloc hm hx
    rw [cellAt_local hal, Option.some.injEq] at hv
    rw [← hv] at hvok
    have hread : readCell (revoke m none (fr.addr x none) true) (fr.addr x none) = .ok v0 :=
      readCell_ok (by rw [cellAt_revoke]; exact cellAt_local hal) (ValOK_ne_uninit hvok)
    simp only [Sem.evalOperand, hread, res_bind_ok]
    cases hs : setCell (revoke m none (fr.addr x none) true) (fr.addr x none) .uninit with
    | none => exact Safe.stuck
    | some m2 =>
      have hKx : (fr.addr x none).aid ∈ allLa fr stk := List.mem_append_left _ (local_mem hm hx none)
      have htok : TokInv (allLa fr stk) m2 :=
        (hI.tok.congr (m' := revoke m none (fr.addr x none) true) rfl rfl rfl rfl).setCell hKx hs
          (fun _ => HomeOK_nil (v := .uninit) rfl) (fun h => absurd rfl h)
      have hmove : TokMove (allLa fr stk) m m2 v0.toks := by
        have := TokMove.take (m := revoke m none (fr.addr x none) true)
          (hI.tok.congr (m' := revoke m none (fr.addr x none) true) rfl rfl rfl rfl) hKx hal rfl hs
        exact this
      have hk2 : ∀ C, KeepFor env fr ext C (revoke m none (fr.addr x none) true) m2 :=
        fun _ => KeepFor.setCell hs (by simp [Val.loans])
      have hz := Frozen.setCell hI.las (local_mem hm hx none) hs
      have hrefs : RefInv m2 :=
        hI1.refs.setCell hs (by simp [Val.loans]) (by simp [Val.loans]) (by simp [Val.loans]) (by simp [Val.loans])
      have hlo2 : m2.loans = (revoke m none (fr.addr x none) true).loans := by
        obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs; rw [h]
      have hmem : ∀ p, p ∈ mutLoans m2 [v0] → p ∈ v0.loans ∧ MutL m p := by
        intro p hp
        simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil, List.mem_filter] at hp
        obtain ⟨r, h1, h2⟩ := isMutB_iff.mp hp.2
        rw [hlo2] at h1
        obtain ⟨r0, h0, hk0, -⟩ := revoke_loans_some h1
        exact ⟨hp.1, r0, h0, hk0 ▸ h2⟩
      have hRA2 : ∀ pos p, RefAt m2 pos p → RefAt m pos p ∧
          ¬ (pos.aid = (fr.addr x none).aid ∧ pos.idx = (fr.addr x none).idx ∧
            ovlF pos.fld (fr.addr x none).fld = true) := by
        intro pos p hr
        rcases RefAt_setCell hs hr with ⟨h, hn⟩ | ⟨-, -, hin⟩
        · exact ⟨RefAt_revoke.mp h, hn⟩
        · have := hin.mem; simp [Val.loans] at this
      have hmF : ∀ G ∈ stk, G.fr.la.length = G.env.N := fun G hG => (hI.outer G hG).mem.la_len
      have hxK : (fr.addr x none).aid ∉ keepLa stk := nodup_append_disj hI.las (local_mem hm hx none)
      -- edges out of a moved `&mut` loan, stated in the memory before the move
      have hedge : ∀ p, p ∈ mutLoans m2 [v0] → ∀ C : Nat → Prop,
          (∀ l, C l → ∃ E F X W, ChainOK E F X m W l ∧ ∀ pf L rp rd, W L → ¬ PinW E F X L rp rd (fr.addr x pf)) →
          NoEdge m2 C p := by
        intro p hp C hC
        obtain ⟨hpl, hpm⟩ := hmem p hp
        obtain ⟨pf, hra⟩ := refAt_local hal hpl
        refine ((NoEdge.revoke ?_).congr hlo2 : NoEdge m2 C p)
        exact (show ∀ l, C l → ∀ e ∈ chainOf m l, ∀ re, m.loans e = some re → re.parent ≠ some p from by
          intro l hl e he re hre hpe
          obtain ⟨E, F, X, W, hc, hW⟩ := hC l hl
          exact noEdge_of_pins (C := (· = l)) (fun l' hl' => ⟨W, hl' ▸ hc, fun L rp rd => hW pf L rp rd⟩)
            hra hpm l rfl e he re hre hpe)
      have hback' : ∀ l, HeldIn env live (setH st x { getH st x with init := .no }) fr m2 l →
          HeldIn env live st fr m l := by
        rintro l ⟨y, hyl, hy, hyi, w, hw, hlw⟩
        have hxy : y ≠ x := by
          intro h; subst h
          rw [getH_setH_same (by rw [hI.wf.len]; exact hy)] at hyi; cases hyi
        rw [getH_setH_other hxy] at hyi
        have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
          have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
          have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
          rw [addr_aid hy', addr_aid hx']
          intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
        obtain ⟨al, old, nv, -, -, hm2, -⟩ := setCell_some hs
        subst hm2
        rw [cellAt_other hne, cellAt_revoke] at hw
        exact ⟨y, hyl, hy, hyi, w, hw, hlw⟩
      have hoback : ∀ F ∈ stk, ∀ l, HeldIn F.env F.live F.st F.fr m2 l → HeldIn F.env F.live F.st F.fr m l := by
        rintro F hF l ⟨y, hyl, hy, hyi, w, hw, hlw⟩
        have hFm := (hI.outer F hF).mem
        have hy' : y < F.fr.la.length := by rw [hFm.la_len]; exact hy
        have hne : (F.fr.addr y none).aid ≠ (fr.addr x none).aid := by
          intro h; apply hxK; rw [← h, addr_aid hy']; exact keepLa_frame hF y hy'
        obtain ⟨al, old, nv, -, -, hm2, -⟩ := setCell_some hs
        subst hm2
        rw [cellAt_other hne, cellAt_revoke] at hw
        exact ⟨y, hyl, hy, hyi, w, hw, hlw⟩
      have hmore : OpMore env ext stk fr st live m (setH st x { getH st x with init := .no }) m2 [v0] := by
        refine ⟨by rw [hlo2]; exact deact_revoke _ _ _ _, fun l hl => ⟨x, hxl, hx, hinit, v0, cellAt_local hal,
          by simpa using hl⟩, hback', hoback, fun p hp => ⟨_, (refAt_local hal (hmem p hp).1).choose_spec⟩, ?_⟩
        intro p hp W l hW hc
        obtain ⟨hpl, hpm⟩ := hmem p hp
        obtain ⟨pf, hra⟩ := refAt_local hal hpl
        exact noEdge_of_pins (fun l' hl' => ⟨W, hl' ▸ hc, fun L rp rd hL => no_local_pin hm hW hx hacc pf L rp rd hL⟩)
          hra hpm
      have hunp : Unpinned env stk fr live (setH st x { getH st x with init := .no }) m2 [v0] := by
        refine ⟨?_, ?_, fun p hp => hedge p hp _ ?_, fun p hp => hedge p hp _ ?_, fun F hF p hp => hedge p hp _ ?_,
          fun p hp hk => ?_⟩
        · have := local_mut_nodup hI.refs hal
          simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil]
          have he : ∀ q, isMutB m2 q = isMutB m q := by
            intro q; unfold isMutB; rw [hlo2, revoke_loans]
            cases m.loans q <;> simp; split <;> rfl
          rw [show isMutB m2 = isMutB m from funext he]; exact this
        · intro p hp pos hr
          obtain ⟨hpl, hpm⟩ := hmem p hp
          obtain ⟨pf, hra⟩ := refAt_local hal hpl
          obtain ⟨hr0, hn⟩ := hRA2 pos p hr
          have := hI.refs.uniq _ _ p hr0 hra hpm
          subst this
          exact hn ⟨rfl, rfl, by cases pf <;> rfl⟩
        · intro l hl
          simp only [List.flatMap_cons, List.flatMap_nil, List.append_nil] at hl
          obtain ⟨lt, hc⟩ := hvok.chain hl
          exact ⟨env, fr, ext, _, hc, fun pf => no_local_pin hm (fun n hn => sitesIn_holder hxl lt n hn) hx hacc pf⟩
        · rintro l ⟨y, hyl, hy, hyi, w, hw, hlw⟩
          have hxy : y ≠ x := by
            intro h; subst h
            rw [getH_setH_same (by rw [hI.wf.len]; exact hy)] at hyi; cases hyi
          rw [getH_setH_other hxy] at hyi
          have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
            have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
            have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
            rw [addr_aid hy', addr_aid hx']
            intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
          obtain ⟨al, old, nv, -, -, hm2, -⟩ := setCell_some hs
          subst hm2
          rw [cellAt_other hne, cellAt_revoke] at hw
          obtain ⟨w', hw', hwok⟩ := hI.held y hy (hlive y hyl) hyi
          rw [hw, Option.some.injEq] at hw'; subst hw'
          obtain ⟨lt, hc⟩ := hwok.chain hlw
          exact ⟨env, fr, ext, _, hc, fun pf => no_local_pin hm (fun n hn => sitesIn_holder hyl lt n hn) hx hacc pf⟩
        · rintro l ⟨y, hyl, hy, hyi, w, hw, hlw⟩
          have hFm := (hI.outer F hF).mem
          have hy' : y < F.fr.la.length := by rw [hFm.la_len]; exact hy
          have hne : (F.fr.addr y none).aid ≠ (fr.addr x none).aid := by
            intro h; apply hxK; rw [← h, addr_aid hy']; exact keepLa_frame hF y hy'
          obtain ⟨al, old, nv, -, -, hm2, -⟩ := setCell_some hs
          subst hm2
          rw [cellAt_other hne, cellAt_revoke] at hw
          obtain ⟨w', hw', hwok⟩ := (hI.outer F hF).held y hy hyl hyi
          rw [hw, Option.some.injEq] at hw'; subst hw'
          obtain ⟨lt, hc⟩ := hwok.chain hlw
          exact ⟨F.env, F.fr, F.ext, _, hc, fun pf L rp rd _ hpw =>
            hxK (by rw [addr_aid_pf (pf' := pf)]; exact stack_pin hI.sground hmF F hF L rp rd _ hpw)⟩
        · obtain ⟨hpl, hpm⟩ := hmem p hp
          obtain ⟨pf, hra⟩ := refAt_local hal hpl
          exact hI.refs.heap _ p hra hpm (hk.deact (by rw [hlo2]; exact deact_revoke _ _ _ _))
      have hvok2 : ValOK env fr ext m2 (getH st x).set (env.local x).ty v0 :=
        ValOK_keep hm.loans (hk.trans hm.loans (hk2 _)) (sitesIn_holder hxl) hvok
          (TokKeep.of_eq (by obtain ⟨_, _, _, _, _, h, -⟩ := setCell_some hs; rw [h]; rfl))
      have hhi := hI.hinv.owner_write hm.loans (hm.haid_local hx none) hs
      obtain ⟨al, old, nv, hal', hold, rfl, hnv⟩ := setCell_some hs
      rw [revoke_allocs, hal] at hal'
      cases hal'
      have hnv' : nv = .uninit := by
        rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
        · exact h
        · simp [Frame.addr] at h
      subst hnv'
      have hfld : (fr.addr x none).idx = 0 := rfl
      simp only [hfld, List.set_cons_zero, List.set_nil] at hunp hvok2 hrefs htok hmove hz hk2 hhi ⊢
      have hM1 := hI1.mem
      have hno := no_active_after_overwrite hm hx
      have hFle : FramesLE (⟨env, ext, live, setH st x { getH st x with init := .no }, fr⟩ :: stk)
          (⟨env, ext, live, st, fr⟩ :: stk) := by
        refine FramesLE.cons (fun _ h => h) sameSlots_setInit fun y hy => ?_
        by_cases hxy : y = x
        · subst hxy; rw [getH_setH_same (by rw [hI.wf.len]; exact hx)] at hy; cases hy
        · rwa [getH_setH_other hxy] at hy
      refine ⟨hI1.lift ⟨hM1.store_whole hx hno, hI.wf.same (by simp) sameSlots_setInit, ?_⟩
        hz (fun F _ p hp => absurd hp.1 (by simp [Val.loans])) htok hrefs hhi ?_, hvok2, sitesIn_holder hxl,
        sameSlots_setInit, hk.trans hm.loans (hk2 _), rfl, hmove, hunp, hmore, ?_⟩
      intro y hy hyl hyi
      have hxy : y ≠ x := by
        intro h; subst h
        rw [getH_setH_same (by rw [hI.wf.len]; exact hy)] at hyi; cases hyi
      rw [getH_setH_other hxy] at hyi ⊢
      obtain ⟨w, hw, hwok⟩ := hI1.held y hy hyl hyi
      refine ⟨w, ?_, ValOK_keep hM1.loans (hk2 (Covd st live)) (sitesIn_holder hyl) hwok⟩
      have hne : (fr.addr y none).aid ≠ (fr.addr x none).aid := by
        have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
        have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
        rw [addr_aid hy', addr_aid hx']
        intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
      rw [cellAt_other hne]; exact hw
      · refine hI1.w.step hFle (ActLE.refl _) fun F hF y hy hyl hyi => ?_
        have hne : (F.fr.addr y none).aid ≠ (fr.addr x none).aid := by
          rcases List.mem_cons.mp hF with rfl | hF
          · have hxy : y ≠ x := by
              intro h; subst h
              rw [getH_setH_same (by rw [hI.wf.len]; exact hy)] at hyi; cases hyi
            have hy' : y < fr.la.length := by rw [hm.la_len]; exact hy
            have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
            rw [addr_aid hy', addr_aid hx']
            intro h; exact hxy ((List.Nodup.getElem_inj hm.la_nodup).mp h)
          · have hy' : y < F.fr.la.length := by rw [(hI.outer F hF).mem.la_len]; exact hy
            intro h
            exact nodup_append_disj hI.las (local_mem hm hx none) (h ▸ by rw [addr_aid hy']; exact keepLa_frame hF y hy')
        exact cellAt_other hne
      · have hw0 := hI.w _ List.mem_cons_self x hx (hlive x hxl) hinit v0 (cellAt_local hal)
        exact (hw0.step (FramesLE.cons hlive sameSlots_setInit fun y hy => by
          by_cases hxy : y = x
          · subst hxy; rw [getH_setH_same (by rw [hI.wf.len]; exact hx)] at hy; cases hy
          · rwa [getH_setH_other hxy] at hy) (ActLE.of_deact (deact_revoke m none (fr.addr x none) true)))
  | copy p =>
    obtain ⟨hinit, pi, hpi, hcopy, hacc, rfl, hst⟩ := evalOperand_copy hc
    subst st1
    have hroot : p.root < env.N := by
      simp only [opOK, Bool.and_eq_true, decide_eq_true_eq] at hok; exact hok.1
    have hflat : flatOK env.adts env.locals p = true := by
      simp only [opOK, Bool.and_eq_true] at hok; exact hok.2
    have hrl : p.root ∈ live := huses p.root (by simp [Operand.uses])
    have hm := hI.mem
    obtain ⟨v, hv, hvok⟩ := hI.held p.root hroot (hlive _ hrl) hinit
    obtain ⟨v0, hal⟩ := local_alloc hm hroot
    rw [cellAt_local hal, Option.some.injEq] at hv
    rw [← hv] at hvok
    have hS := sitesIn_holder (st := st) hrl
    simp only [Sem.evalOperand, readPlace]
    cases hd : p.deref with
    | false =>
      have hq := placeInfo_qf hpi hd
      have hk := keep_owner (ext := ext) (w := false) hm hd hroot (by simp) hacc
      have hI1 := hI.access (m' := revoke m none (fr.addr p.root p.pf) false) hlive rfl rfl rfl
        (deact_revoke _ _ _ _) hk (frozen_owner hI.las hm hroot p.pf false) rfl
      have hpi' : placeInfo env.adts env.locals { root := p.root, pf := p.pf } = some pi := by
        rw [← place_eq_local hd hq]; exact hpi
      obtain ⟨w, hw, hwok⟩ := place_value hal hvok hpi'
      have hread : readCell (revoke m none (fr.addr p.root p.pf) false) (fr.addr p.root p.pf) = .ok w :=
        readCell_ok (by rw [cellAt_revoke]; exact hw) (ValOK_ne_uninit hwok)
      simp only [Bool.false_eq_true, ite_false, hread, res_bind_ok]
      have hw1 := ValOK_keep hm.loans hk hS (by simpa using hwok)
      exact ⟨hI1, hw1, by simpa using hS, SameSlots.refl _, hk, rfl,
        by rw [ValOK_copy_toks hwok hcopy]; exact TokMove.congr rfl,
        Unpinned.nil (mutLoans_nil (ValOK_copy_shr hw1 hcopy)),
        ⟨deact_revoke _ _ _ _, fun l hl => ⟨p.root, hrl, hroot, hinit, v0, cellAt_local hal,
          loans_of_cell hal hw l (by simpa using hl)⟩, fun _ h => h.of_cells fun _ => rfl,
          fun _ _ _ h => h.of_cells fun _ => rfl, by rw [mutLoans_nil (ValOK_copy_shr hw1 hcopy)]; simp,
          by rw [mutLoans_nil (ValOK_copy_shr hw1 hcopy)]; simp⟩, ValW.of_copy hcopy⟩
    | true =>
      obtain ⟨loc, k, l, pt, hloc, hty, hdk, hdl, hqf⟩ := placeInfo_deref hpi hd
      rw [← local_eq hloc] at hty
      obtain ⟨a, l0, hcell, hlv⟩ := holder_cell hal hvok hty
      have hk := keep_holder (ext := ext) hm hd hroot hacc
      obtain ⟨M1, hM1def⟩ : ∃ M1, M1 = revoke m none (fr.addr p.root p.pf) false := ⟨_, rfl⟩
      rw [← hM1def] at hk
      have hI1 : Inv env ext stk live st fr M1 :=
        hI.access hlive (by rw [hM1def]; rfl) (by rw [hM1def]; rfl) (by rw [hM1def]; rfl)
          (by rw [hM1def]; exact deact_revoke _ _ _ _) hk
          (by rw [hM1def]; exact frozen_owner hI.las hm hroot p.pf false) (by rw [hM1def]; rfl)
      have hlv1 := LVOK_keep hm.loans hk hS hlv (TokKeep.of_eq (by rw [hM1def]; rfl))
      obtain ⟨r0, w, h0, ha0, hk0, hadr, hch0, hw, hpw, hpok, hlive0, -⟩ :=
        ref_target hI1 hlv1
      have hread1 : readCell M1 (fr.addr p.root p.pf) = .ok (.lf (.ref a l0)) :=
        readCell_ok (by rw [hM1def, cellAt_revoke]; exact hcell) (by simp)
      have hhold : holderRef fr m p = .ok (M1, a, l0) := by
        simp only [holderRef, ← hM1def, hread1, res_bind_ok]
      have huse : useRef M1 a l0 = .ok () :=
        useRef_ok hch0.valid hlive0
      have hpos : RefAt M1 (fr.addr p.root p.pf) l0 :=
        ⟨by rw [hM1def, isLive_revoke, addr_aid_pf (pf' := none)]; simp [isLive, hal], a,
          by rw [hM1def, cellAt_revoke]; exact hcell⟩
      have hM1 := hI1.mem
      simp only [ite_true, hhold, res_bind_ok, huse]
      have htgt : ∀ (t : Addr), (t = a ∨ ∃ j, a.fld = none ∧ t = { a with fld := some j }) →
          ∀ b, t.overlap b = true → r0.addr.overlap b = true := by
        intro t ht b hb
        rw [hadr]
        rcases ht with rfl | ⟨j, hf, rfl⟩
        · exact hb
        · simp only [Addr.overlap, Bool.and_eq_true] at hb ⊢
          exact ⟨hb.1, by simp [ovlF, hf]⟩
      have hnr : pi.ty.hasRef env.adts = false := by
        simpa [flatOK, hd, hpi] using hflat
      rcases hqf with ⟨hq, hpty⟩ | ⟨j, f, hq, hf, hpty⟩
      · simp only [refTarget, hq, res_bind_ok]
        have hk2' := keep_deref (ext := ext) (t := a) (w := false) hM1 hd hroot (by simp) hacc h0 hch0.valid (fun h => by cases h)
          hpos (by rw [hadr]; simp [refTarget, hq])
        have hz2 := frozen_via (w := false) hI.las hM1 hroot h0 hch0.valid (fun h => by cases h)
          (htgt a (Or.inl rfl)) hpos
        have hread2 : readCell (revoke M1 (some l0) a false) a = .ok w :=
          readCell_ok (by rw [cellAt_revoke]; exact hw) (PtVal_ne_uninit hpw)
        simp only [hread2, res_bind_ok]
        have hw1 : ValOK env fr ext (revoke M1 (some l0) a false) (AV.set { ty := pi.ty, env := (getH st p.root).slots }) pi.ty w := by
          rw [hpty]; exact ValOK_of_PtVal hpok (ne_pt_of_copy (hpty ▸ hcopy)) (hpty ▸ hnr) hpw
        refine ⟨hI1.access (fun x hx => hx) rfl rfl rfl (deact_revoke _ _ _ _) hk2' hz2 rfl, hw1, by simpa using hS,
          SameSlots.refl _, hk.trans hm.loans hk2', by rw [hM1def]; rfl,
          by rw [PtVal_toks hpw (ne_pt_of_copy (hpty ▸ hcopy))]; exact TokMove.congr (by rw [hM1def]; rfl),
          Unpinned.nil (mutLoans_nil (ValOK_copy_shr hw1 hcopy)),
          OpMore.none (by rw [hM1def]; exact (deact_revoke _ _ _ _).trans (deact_revoke _ _ _ _))
            (by simp [PtVal_loans hpw (hpty ▸ hnr)]) (fun _ h => h.of_cells fun _ => by rw [hM1def]; rfl)
            (fun _ _ _ h => h.of_cells fun _ => by rw [hM1def]; rfl), ValW.of_copy hcopy⟩
      · simp only [refTarget, hq]
        cases hfa : a.fld with
        | some _ => simp [hfa]; exact Safe.stuck
        | none =>
          simp only [hfa, Option.isNone_none, ite_true, res_bind_ok]
          have hk2' := keep_deref (ext := ext) (t := { a with fld := some j }) (w := false) hM1 hd hroot (by simp) hacc h0 hch0.valid (fun h => by cases h)
            hpos (by rw [hadr]; simp [refTarget, hq, hfa])
          have hz2 := frozen_via (w := false) hI.las hM1 hroot h0 hch0.valid (fun h => by cases h)
            (htgt { a with fld := some j } (Or.inr ⟨j, hfa, rfl⟩)) hpos
          -- the pointee is a record; the copied field holds no reference, so it is a number
          cases pt with
          | base b => simp [Pointee.toTy, Ty.field] at hf
          | adt a' as' =>
            obtain ⟨d, vr, g, hd', hvr, hg, hfg⟩ := field_some hf
            have hgb : ∃ b, g = .base b := by
              rw [hpty] at hnr
              cases g with
              | base b => exact ⟨b, rfl⟩
              | ref k l q => subst hfg; simp [Ty.hasRef, Leaf.subst, Leaf.isRef] at hnr
            obtain ⟨gb, rfl⟩ := hgb
            obtain ⟨tag, fs, d2, vr2, h1, h2, rfl, h4, h5⟩ := hpw
            rw [hd'] at h1; cases h1
            rw [hvr] at h2
            have htag : tag = 0 := by
              cases tag with
              | zero => rfl
              | succ n => simp at h2
            subst htag
            simp at h2; subst h2
            have hct := cellAt_field_of_whole (j := j) hfa hw
            cases hj : fs[j]? with
            | none =>
              simp only [readCell, cellAt_revoke, hct, hj, Option.map_none, res_bind_ok]
              exact Safe.stuck
            | some x =>
              obtain ⟨hj1, hxe⟩ := List.getElem?_eq_some_iff.mp hj
              have hgj := List.getElem?_eq_some_iff.mp hg
              have h5j := h5 j hgj.1 hj1
              simp only [hgj.2] at h5j
              obtain ⟨n, hn⟩ := h5j
              obtain rfl : x = .int n := hxe.symm.trans hn
              have hread2 : readCell (revoke M1 (some l0) { a with fld := some j } false) { a with fld := some j } = .ok (.lf (.int n)) :=
                readCell_ok (by rw [cellAt_revoke]; simp [hct, hj]) (by simp)
              simp only [hread2, res_bind_ok]
              have hw1 : ValOK env fr ext (revoke M1 (some l0) { a with fld := some j } false) (AV.set { ty := pi.ty, env := (getH st p.root).slots }) pi.ty
                  (.lf (.int n)) := by
                rw [hpty]
                -- the field is a number
                simp only [ptOK, hd', List.all_eq_true] at hpok
                have hgi : gb = .int := by
                  have := hpok vr (by simp [hvr]) _ (List.mem_of_getElem? hg)
                  simpa [Leaf.isRef] using this
                subst hgi
                rw [hfg]
                exact ⟨.int n, rfl, n, rfl⟩
              refine ⟨hI1.access (fun x hx => hx) rfl rfl rfl (deact_revoke _ _ _ _) hk2' hz2 rfl, hw1,
                by simpa using hS, SameSlots.refl _, hk.trans hm.loans hk2', by rw [hM1def]; rfl,
                TokMove.congr (by rw [hM1def]; rfl), Unpinned.nil (by simp [mutLoans, Val.loans]),
                OpMore.none (by rw [hM1def]; exact (deact_revoke _ _ _ _).trans (deact_revoke _ _ _ _))
                  (by simp [Val.loans]) (fun _ h => h.of_cells fun _ => by rw [hM1def]; rfl)
                  (fun _ _ _ h => h.of_cells fun _ => by rw [hM1def]; rfl), ValW.of_copy hcopy⟩

end Borrowck.Proof
