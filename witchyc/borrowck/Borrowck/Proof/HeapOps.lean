import Borrowck.Proof.Builtin

/-!
The token operations that reach a heap cell through a reference to a `PointsTo` token:
`borrow`, `borrow_mut`, `init` and `take`.

Each uses the reference (an access through its loan `l0` to the token's cell) and then the
heap cell the token names. The access to the heap cell ends only loans below a heap edge
taken through `l0`: a valid loan on the cell sits below a heap edge whose parent holds the
same token, so that parent overlaps `l0`'s target, and the loan tree puts it on `l0`'s chain.
`LoanTree.heap` rules out the one case the tree allows, a `&mut` parent strictly above `l0`.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

/-! Tokens in frame storage. -/

/-- A token in a cell of `K` is alive and homed there. -/
theorem cell_tok_home {K : List Nat} {m : Mem} (hT : TokBase K m) {b : Addr} {t : Nat} (hb : b.aid ∈ K)
    (hc : cellAt m b = some (.lf (.tok t))) : ∃ r, m.toks t = some r ∧ r.home = b.aid ∧ r.alive = true := by
  simp only [cellAt, Option.bind_eq_bind] at hc
  cases hal : m.allocs b.aid with
  | none => simp [hal] at hc
  | some al =>
    cases hv : al.cells[b.idx]? with
    | none => simp [hal, hv] at hc
    | some v =>
      refine (hT.homes b.aid (Or.inl hb) al hal v (List.mem_of_getElem? hv)).2 t ?_
      cases hf : b.fld with
      | none => simp [hal, hv, hf] at hc; subst hc; simp [Val.toks]
      | some i =>
        cases v with
        | con tg fs =>
          simp [hal, hv, hf] at hc
          simp only [Val.toks, List.mem_filterMap]
          exact ⟨_, List.mem_of_getElem? hc, rfl⟩
        | _ => simp [hal, hv, hf] at hc

/-- Two places of one-cell allocations of `K` holding the same token overlap. -/
theorem cell_tok_overlap {K : List Nat} {m : Mem} (hT : TokBase K m)
    (hone : ∀ b ∈ K, ∃ lv v, m.allocs b = some { live := lv, cells := [v] })
    {b c : Addr} {t : Nat} (hb : b.aid ∈ K) (hc : c.aid ∈ K)
    (h1 : cellAt m b = some (.lf (.tok t))) (h2 : cellAt m c = some (.lf (.tok t))) :
    b.overlap c = true := by
  obtain ⟨r1, e1, o1, -⟩ := cell_tok_home hT hb h1
  obtain ⟨r2, e2, o2, -⟩ := cell_tok_home hT hc h2
  rw [e1] at e2; cases e2
  have haid : b.aid = c.aid := o1.symm.trans o2
  obtain ⟨lv, v, hal⟩ := hone b.aid hb
  have hal' : m.allocs c.aid = some { live := lv, cells := [v] } := haid ▸ hal
  have hidx : ∀ d : Addr, m.allocs d.aid = some { live := lv, cells := [v] } →
      cellAt m d = some (.lf (.tok t)) → d.idx = 0 := by
    intro d hd hcd
    simp only [cellAt, Option.bind_eq_bind, hd] at hcd
    cases hi : d.idx with
    | zero => rfl
    | succ k => simp [hi] at hcd
  have i1 := hidx b hal h1
  have i2 := hidx c hal' h2
  simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq]
  refine ⟨⟨haid, by rw [i1, i2]⟩, ?_⟩
  simp only [cellAt, Option.bind_eq_bind, hal, hal', i1, i2] at h1 h2
  cases hf1 : b.fld <;> cases hf2 : c.fld <;> simp only [hf1, hf2] at h1 h2 ⊢
  · rfl
  · simp at h1; subst h1; simp at h2
  · simp at h2; subst h2; simp at h1
  · rename_i f g
    cases v with
    | con tg fs =>
      simp at h1 h2
      have hnd := (hT.homes b.aid (Or.inl hb) _ hal _ (List.mem_singleton_self _)).1
      rw [toks_con] at hnd
      have hf : f < fs.length := (List.getElem?_eq_some_iff.mp h1).1
      have hg : g < fs.length := (List.getElem?_eq_some_iff.mp h2).1
      have := filterMap_filter_unique (g := tokOf) (P := fun _ => true) (by rw [List.filter_eq_self.mpr (fun _ _ => rfl)]; exact hnd) hf hg
        (p := t) (by rw [(List.getElem?_eq_some_iff.mp h1).2]; rfl)
        (by rw [(List.getElem?_eq_some_iff.mp h2).2]; rfl) rfl
      simp [ovlF, this]
    | _ => simp at h1

/-! The access to the heap cell. -/

/-- A token an access to a heap cell goes through: a `PointsTo`, or a handle for a read. -/
def HeapTok (tr : TokR) (w : Bool) : Prop := tr.kind = .pt ∨ (Handle tr.kind ∧ w = false)

/-- The heap cell a `PointsTo` token or a counted handle names. -/
def tokCell (tr : TokR) : Addr := { aid := tr.aid, idx := tr.lo, fld := none }

/-- The access through `l0` to the cell of the token `l0`'s target holds spares every valid
chain whose loans are on `K'` or below a heap edge and that has no edge into `l0` when `l0` is
`&mut`. -/
theorem spare_heap {K K' : List Nat} {m : Mem} (ht : LoanTree m) (hh : HeapInv m) (hT : TokInv K m)
    (hK' : ∀ b ∈ K', b ∈ K) (hlv : ∀ b ∈ K', isLive m b = true)
    (hone : ∀ b ∈ K, ∃ lv v, m.allocs b = some { live := lv, cells := [v] })
    {l0 r0 t tr w} (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true)
    (hw : w = true → r0.kind = .mut) (ha : r0.addr.aid ∈ K)
    (hc : cellAt m r0.addr = some (.lf (.tok t))) (htr : Live m.toks t tr) (hk : HeapTok tr w)
    {l} (hl : KChain K' m l)
    (hN : r0.kind = .mut → ∀ e ∈ chainOf m l, ∀ re, m.loans e = some re → re.parent ≠ some l0) :
    ∀ j ∈ chainOf m l, ∀ rj, m.loans j = some rj → revokes m (some l0) (tokCell tr) w j rj = false := by
  intro j hj rj hrj
  cases hrv : revokes m (some l0) (tokCell tr) w j rj
  · rfl
  exfalso
  simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq, Bool.not_eq_true'] at hrv
  obtain ⟨⟨⟨-, hov⟩, hwk⟩, hnc⟩ := hrv
  have hnc' : j ∉ chainOf m l0 := fun hm => by rw [List.contains_iff_mem.mpr hm] at hnc; cases hnc
  have hvl := hl.valid
  simp only [Addr.overlap, tokCell, Bool.and_eq_true, beq_iff_eq] at hov
  obtain ⟨⟨hjaid, hjidx⟩, -⟩ := hov
  have htK : tr.aid ∉ K := (hT.aid t tr htr.1 htr.2).2
  -- `j` is off `K`, so below a heap edge `x → y`
  obtain ⟨rd, hrd, -, hKd, -⟩ := hl j hj
  rw [hrj] at hrd; cases hrd
  have himp : ¬ Pure m j := hKd.resolve_left fun h => htK (hjaid ▸ hK' _ h)
  obtain ⟨x, hx, rx, hrx, hanc, hwi, hkx, hpure⟩ := chain_anchor ht j rj hrj
  rcases hanc with hroot | ⟨y, ry, hy, hry, hwy⟩
  · exact himp (hpure hroot)
  have hxl : x ∈ chainOf m l := chainOf_trans ht l j hj x hx
  have hyl : y ∈ chainOf m l := chainOf_trans' ht hxl hrx hy
  have hyj : y ∈ chainOf m j := chainOf_trans' ht hx hrx hy
  have hvx := validLoan_of_mem ht hvl hxl
  have hvy := validLoan_of_mem ht hvl hyl
  have hpy : Pure m y := (LoanTree.heap_edge ht hrx hy hry hwy).2
  obtain ⟨ry', hry', -, hKy, -⟩ := hl y hyl
  rw [hry] at hry'; cases hry'
  have hyK : ry.addr.aid ∈ K' := hKy.resolve_right (fun hn => hn hpy)
  obtain ⟨t', tr', c1, c2, c3, c4, -⟩ := hh x rx y ry hrx hy hry hwy hvx (hlv _ hyK)
  -- the parent's cell holds the same token
  have e1 : tr'.aid = tr.aid := by rw [← hjaid, hwi.1, c4]
  have e2 : tr'.lo = tr.lo := by rw [← hjidx, hwi.2.1, c4]
  -- both are `PointsTo` tokens: a counted allocation has only shared edges, which a read keeps
  have hkk : tr.kind = .pt ∧ tr'.kind = .pt := by
    rcases hk with hk | ⟨hk, hwf⟩ <;> rcases c3 with c3 | ⟨c3, hrx'⟩
    · exact ⟨hk, c3⟩
    · exact absurd e1 (hT.counts.ne htr (by rw [hk]; simp) t' tr' c2 (Or.inl c3))
    · exact absurd e1.symm (hT.counts.ne c2 (by rw [c3]; simp) t tr htr hk)
    · subst hwf
      have hjm : rj.kind = .mut := by simpa using hwk
      rw [hkx hjm] at hrx'; cases hrx'
  have hlt := hT.ivl.pt t tr htr hkk.1
  have hlt' := hT.ivl.pt t' tr' c2 hkk.2
  have htt : t' = t := hT.ivl.unique_at c2 htr (by rw [hkk.2]; exact part_pt)
    (by rw [hkk.1]; exact part_pt) e1 (c := tr.lo) (by omega) (by omega) (Nat.le_refl _) hlt
  subst htt
  have hovy : ry.addr.overlap r0.addr = true := cell_tok_overlap hT.toTokBase hone (hK' _ hyK) ha c1 hc
  -- one of `y`, `l0` is mutable
  have hymut : ry.kind = .mut ∨ r0.kind = .mut := by
    cases w with
    | true => exact Or.inr (hw rfl)
    | false =>
      have hjm : rj.kind = .mut := by simpa using hwk
      obtain ⟨-, rq, hrq, hkq, -⟩ := (ht.wf x rx hrx).2 y hy
      rw [hry] at hrq; cases hrq
      exact Or.inl (hkq (hkx hjm))
  by_cases hyl0 : y = l0
  · subst hyl0
    rw [h0] at hry; cases hry
    exact hN (hymut.elim id id) x hxl rx hrx hy
  rcases ht.tree y l0 ry r0 hyl0 hry h0 hvy hv0 hovy hymut with h | h
  · -- `y` is strictly above `l0`: excluded by `LoanTree.heap`
    have hrym : ry.kind = .mut :=
      hymut.elim id fun hr => (chain_within' ht l0 r0 y ry h0 h hry).2 hr
    have := ht.heap y ry hry hrym ⟨x, rx, ry, hrx, hy, hry, hwy, hvx⟩ l0 r0 h0 hv0 h (Ne.symm hyl0)
    rw [overlap_comm, hovy] at this; cases this
  · -- `l0` is above `y`, so the chain has an edge into `l0`
    have hl0j : l0 ∈ chainOf m j := chainOf_trans ht j y hyj l0 h
    obtain ⟨e, he, re, hre, hpe⟩ := chainOf_edge ht j l0 hl0j fun e => hnc' (e ▸ mem_chainOf_self m l0)
    have hel : e ∈ chainOf m l := chainOf_trans ht l j hj e he
    by_cases hr0 : r0.kind = .mut
    · exact hN hr0 e hel re hre hpe
    · exact hr0 (hymut.elim (fun hm => (chain_within' ht y ry l0 r0 hry h h0).2 hm) id)

/-- Both accesses of a heap operation: to `l0`'s target, then to the token's cell. -/
theorem spare_heapop {K K' : List Nat} {m : Mem} (ht : LoanTree m) (hh : HeapInv m) (hT : TokInv K m)
    (hK' : ∀ b ∈ K', b ∈ K) (hlv : ∀ b ∈ K', isLive m b = true)
    (hone : ∀ b ∈ K, ∃ lv v, m.allocs b = some { live := lv, cells := [v] })
    {l0 r0 t tr w} (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true)
    (hw : w = true → r0.kind = .mut) (ha : r0.addr.aid ∈ K)
    (hc : cellAt m r0.addr = some (.lf (.tok t))) (htr : Live m.toks t tr) (hk : HeapTok tr w)
    {l} (hl : KChain K' m l)
    (hN : r0.kind = .mut → ∀ e ∈ chainOf m l, ∀ re, m.loans e = some re → re.parent ≠ some l0) :
    ∀ d ∈ chainOf m l,
      (revoke (revoke m (some l0) r0.addr w) (some l0) (tokCell tr) w).loans d = m.loans d := by
  have h1 : ∀ d ∈ chainOf m l, (revoke m (some l0) r0.addr w).loans d = m.loans d := by
    apply spare_of_revokes
    intro j hj rj hrj
    cases hrv : revokes m (some l0) r0.addr w j rj
    · rfl
    · exfalso
      obtain ⟨e, re, he, hre, hpe, hk0, -⟩ :=
        revokes_via_edge ht h0 hv0 hw (fun b hb => hb) hl.valid hj hrj hrv
      exact hN hk0 e he re hre hpe
  intro d hd
  have hd' : d ∈ chainOf (revoke m (some l0) r0.addr w) l := by rw [chainOf_revoke']; exact hd
  rw [← h1 d hd]
  refine spare_of_revokes (m := revoke m (some l0) r0.addr w) (fun j hj rj hrj => ?_) d hd'
  rw [chainOf_revoke'] at hj
  rw [h1 j hj] at hrj
  have := spare_heap ht hh hT hK' hlv hone h0 hv0 hw ha hc htr hk hl hN j hj rj hrj
  simp only [revokes, chainOf_revoke'] at this ⊢
  exact this

/-- The two accesses leave the storage `K'` alone. -/
theorem Frozen.heapop {K K' : List Nat} {m : Mem} (ht : LoanTree m) (hh : HeapInv m) (hT : TokInv K m)
    (hK' : ∀ b ∈ K', b ∈ K) (hlv : ∀ b ∈ K', isLive m b = true)
    (hone : ∀ b ∈ K, ∃ lv v, m.allocs b = some { live := lv, cells := [v] })
    {l0 r0 t tr w} (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true)
    (hw : w = true → r0.kind = .mut) (ha : r0.addr.aid ∈ K)
    (hc : cellAt m r0.addr = some (.lf (.tok t))) (htr : Live m.toks t tr) (hk : HeapTok tr w) :
    Frozen K' (fun p => p = l0 ∧ r0.kind = .mut) m
      (Sem.revoke (Sem.revoke m (some l0) r0.addr w) (some l0) (tokCell tr) w) where
  nextA := Nat.le_refl _
  allocs := fun _ _ => rfl
  loansNew := fun l r h hac _ _ => revoke_active (revoke_active h hac) hac
  chains := fun l hK hN => spare_heapop ht hh hT hK' hlv hone h0 hv0 hw ha hc htr hk hK
    fun hm e he re hre hpe => hN e he re l0 hre hpe ⟨r0, h0, hm⟩ ⟨rfl, hm⟩
  pos := fun pos p _ h => Or.inl (RefAt_revoke.mp (RefAt_revoke.mp h))
  kinds := fun _ h => MutL.revoke (MutL.revoke h)
  haid := fun h => (h.deact (deact_revoke _ _ _ _)).deact (deact_revoke _ _ _ _)
  toks := fun t r h hac => ⟨r, h, hac, rfl⟩

/-- Every allocation of the frames' storage is a live single cell. -/
theorem Inv.one {env ext stk L st fr m} (hI : Inv env ext stk L st fr m) :
    ∀ b ∈ allLa fr stk, ∃ v, m.allocs b = some { live := true, cells := [v] } := by
  intro b hb
  rw [allLa_eq] at hb
  rcases List.mem_append.mp hb with h | h
  · obtain ⟨x, hx, rfl⟩ := List.getElem_of_mem h
    exact hI.mem.la_alloc x hx
  · obtain ⟨F, hF, h⟩ := mem_keepLa.mp h
    obtain ⟨x, hx, rfl⟩ := List.getElem_of_mem h
    exact (hI.outer F hF).mem.la_alloc x hx

/-- The two accesses of a heap operation through the loan `l0` of an argument in flight keep the
invariant. -/
theorem Inv.heapop {env ext stk L st fr m vs} (hI : Inv env ext stk L st fr m)
    (hU : Unpinned env stk fr L st m vs)
    {l0 r0 t tr w} (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true)
    (hw : w = true → r0.kind = .mut) (hmut : r0.kind = .mut → l0 ∈ mutLoans m vs)
    (ha : r0.addr.aid ∈ allLa fr stk) (hc : cellAt m r0.addr = some (.lf (.tok t)))
    (htr : Live m.toks t tr) (hk : HeapTok tr w) :
    Inv env ext stk L st fr (revoke (revoke m (some l0) r0.addr w) (some l0) (tokCell tr) w) := by
  have hone : ∀ b ∈ allLa fr stk, ∃ lv v, m.allocs b = some { live := lv, cells := [v] } :=
    fun b hb => let ⟨v, h⟩ := hI.one b hb; ⟨true, v, h⟩
  have hlv : ∀ b ∈ allLa fr stk, isLive m b = true := fun b hb => by
    obtain ⟨v, h⟩ := hI.one b hb; simp [isLive, h]
  have hd : Deact m.loans (revoke (revoke m (some l0) r0.addr w) (some l0) (tokCell tr) w).loans :=
    (deact_revoke _ _ _ _).trans (deact_revoke _ _ _ _)
  have hm' := hI.mem.deact (m' := revoke (revoke m (some l0) r0.addr w) (some l0) (tokCell tr) w) rfl rfl rfl hd
  let F0 : SFrame := ⟨env, ext, L, st, fr⟩
  have hsg : StackGround (F0 :: stk) := ⟨hI.ground, hI.sground⟩
  have hlen : ∀ F ∈ F0 :: stk, F.fr.la.length = F.env.N := by
    intro F hF
    rcases List.mem_cons.mp hF with rfl | hF
    · exact hI.mem.la_len
    · exact (hI.outer F hF).mem.la_len
  have hKe : keepLa (F0 :: stk) = allLa fr stk := by rw [keepLa_cons]; rfl
  have hz := Frozen.heapop (K' := allLa fr stk) hI.mem.loans hI.hinv hI.tok (fun b h => h) hlv hone
    h0 hv0 hw ha hc htr hk
  have hF := hI.toFInv.frozen (K := allLa fr stk)
    (fun x hx => List.mem_append_left _ (List.getElem_mem hx))
    (fun Lo k a pt hw' => hKe ▸ stack_wit hsg hlen F0 List.mem_cons_self Lo k a pt hw')
    (fun Lo rp rd pos hp => hKe ▸ stack_pin hsg hlen F0 List.mem_cons_self Lo rp rd pos hp)
    hz (fun p hpm => hpm.1 ▸ hU.held l0 (hmut hpm.2)) hm'.global (hI.haidAll.deact hd)
  have hzo := Frozen.heapop (K' := keepLa stk) hI.mem.loans hI.hinv hI.tok
    (fun b h => List.mem_append_right _ h) (fun b h => hlv b (List.mem_append_right _ h)) hone
    h0 hv0 hw ha hc htr hk
  exact hI.lift hF hzo (fun F hF p (hpm : p = l0 ∧ r0.kind = .mut) => hpm.1 ▸ hU.outer F hF l0 (hmut hpm.2))
    (hI.tok.congr rfl rfl rfl rfl) (RefInv.revoke (RefInv.revoke hI.refs)) (hI.hinv.deact rfl rfl hd)
    (hI.w.step (FramesLE.refl _) (ActLE.of_deact hd) fun _ _ _ _ _ _ => rfl)
    (hI.b.step (FramesLE.refl _) (ActLE.of_deact hd) (fun _ _ _ => by rw [chainOf_deact hd])
      fun _ _ _ _ _ _ => rfl)

end Borrowck.Proof
