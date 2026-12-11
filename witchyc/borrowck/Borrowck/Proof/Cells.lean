import Borrowck.Proof.Access

/-! Cells: writes, the typing of a place's cell, new loans and allocations. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem setCell_some {m : Mem} {a : Addr} {v : Val} {m' : Mem} (h : setCell m a v = some m') :
    ∃ al old nv, m.allocs a.aid = some al ∧ al.cells[a.idx]? = some old ∧
      m' = { m with allocs := upd m.allocs a.aid (some { al with cells := al.cells.set a.idx nv }) } ∧
      ((a.fld = none ∧ nv = v) ∨
       (∃ i t fs x, a.fld = some i ∧ old = .con t fs ∧ v = .lf x ∧ i < fs.length ∧
          nv = .con t (fs.set i x))) := by
  unfold setCell at h
  cases hal : m.allocs a.aid with
  | none => simp [hal] at h
  | some al =>
    cases hold : al.cells[a.idx]? with
    | none => simp [hal, hold] at h
    | some old =>
      refine ⟨al, old, ?_⟩
      simp only [hal, hold, Option.bind_eq_bind, Option.bind_some] at h
      cases hf : a.fld with
      | none =>
        simp only [hf, Option.some.injEq] at h
        exact ⟨v, rfl, hold, h.symm, Or.inl ⟨rfl, rfl⟩⟩
      | some i =>
        simp only [hf] at h
        cases old with
        | con t fs =>
          cases v with
          | lf x =>
            simp only at h
            split at h
            · rename_i hi
              simp only [Option.some.injEq] at h
              exact ⟨_, rfl, hold, h.symm, Or.inr ⟨i, t, fs, x, rfl, rfl, rfl, hi, rfl⟩⟩
            · simp at h
          | _ => simp at h
        | _ => simp at h

@[simp] theorem upd_same {α} (f : Nat → α) k v : upd f k v k = v := by simp [upd]
theorem upd_other {α} (f : Nat → α) {k k'} v (h : k' ≠ k) : upd f k v k' = f k' := by simp [upd, h]

theorem cellAt_other {m : Mem} {aid : Nat} {al : Alloc} {b : Addr} (h : b.aid ≠ aid) :
    cellAt { m with allocs := upd m.allocs aid (some al) } b = cellAt m b := by
  simp [cellAt, upd_other _ _ h]

/-- A write leaves the cells it does not overlap alone. -/
theorem cellAt_setCell_other {m m' : Mem} {t b : Addr} {v : Val} (h : setCell m t v = some m')
    (hb : b.aid = t.aid → b.idx = t.idx → ovlF b.fld t.fld = false) : cellAt m' b = cellAt m b := by
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some h
  by_cases ha : b.aid = t.aid
  · simp only [cellAt, Option.bind_eq_bind, ha, upd_same, hal, Option.bind_some]
    by_cases hi : b.idx = t.idx
    · have hf := hb ha hi
      rw [hi, List.getElem?_set_self ((List.getElem?_eq_some_iff.mp hold).1), hold]
      simp only [Option.bind_some]
      rcases hnv with ⟨hn, -⟩ | ⟨i, tg, fs, x, hti, rfl, rfl, hlt, rfl⟩
      · simp [ovlF, hn] at hf
      · cases hbf : b.fld with
        | none => simp [ovlF, hbf] at hf
        | some j =>
          simp only [ovlF, hbf, hti, Option.isNone_some, Bool.false_or, beq_eq_false_iff_ne, ne_eq,
            Option.some.injEq, Bool.or_eq_false_iff, Bool.false_eq_true, false_and] at hf
          simp only
          rw [List.getElem?_set_ne (Ne.symm (by simpa using hf))]
    · rw [List.getElem?_set_ne (Ne.symm hi)]
  · rw [cellAt_other ha]

theorem cellAt_setCell_self {m m' : Mem} {t : Addr} {v : Val} (h : setCell m t v = some m') :
    cellAt m' t = some v := by
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some h
  have hlt : t.idx < al.cells.length := (List.getElem?_eq_some_iff.mp hold).1
  simp only [cellAt, Option.bind_eq_bind, upd_same, Option.bind_some, List.getElem?_set_self hlt]
  rcases hnv with ⟨hn, rfl⟩ | ⟨i, tg, fs, x, hti, rfl, rfl, hl, rfl⟩
  · simp [hn]
  · simp [hti, List.getElem?_set_self hl]


theorem isLive_setCell {m m' : Mem} {t : Addr} {v : Val} (h : setCell m t v = some m') (b : Nat) :
    isLive m' b = isLive m b := by
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some h
  by_cases hb : b = t.aid
  · subst hb; simp [isLive, hal]
  · simp [isLive, upd_other _ _ hb]

theorem parent_active_of_valid {m : Mem} (ht : ParentLt m) {d rd p rp} (h1 : m.loans d = some rd)
    (h2 : rd.parent = some p) (h3 : m.loans p = some rp) (hv : validLoan m d = true) : rp.active = true := by
  have := loanActive_of_valid hv (by rw [chainOf_parent ht h1 h2]; exact List.mem_cons_of_mem _ (mem_chainOf_self m p))
  simpa [loanActive, h3] using this

theorem revoke_owner_survive {m : Mem} {a : Addr} {p r} (h : (revoke m none a true).loans p = some r)
    (ha : r.active = true) : r.addr.overlap a = false := by
  rw [revoke_loans] at h
  cases h0 : m.loans p with
  | none => simp [h0] at h
  | some r0 =>
    simp only [h0, Option.map_some, Option.some.injEq] at h
    split at h
    · subst h; simp at ha
    · rename_i hrv; subst h
      cases hov : r0.addr.overlap a
      · rfl
      · exfalso; apply hrv; simp [revokes, ha, hov]

/-- A step that ends loans, keeps the live tokens and allocations, and leaves the cell of every
valid heap edge's parent, and the child's cell or puts a number there, keeps the heap edges'
facts. -/
theorem HeapInv.of_cells {m m' : Mem} (h : HeapInv m) (hd : Deact m.loans m'.loans)
    (htk : ∀ t tr, Live m.toks t tr → ∃ tr', Live m'.toks t tr' ∧ TokEqv tr tr')
    (hlv : ∀ p rp, m'.loans p = some rp → isLive m' rp.addr.aid = true → isLive m rp.addr.aid = true)
    (hc : ∀ d rd p rp t, m'.loans d = some rd → rd.parent = some p → m'.loans p = some rp →
      ¬ Within rd.addr rp.addr → validLoan m' d = true → isLive m' rp.addr.aid = true →
      isLive m rp.addr.aid = true →
      cellAt m rp.addr = some (.lf (.tok t)) → rd.addr.fld = none →
      cellAt m' rp.addr = cellAt m rp.addr ∧
        (cellAt m' rd.addr = cellAt m rd.addr ∨ ∃ n, cellAt m' rd.addr = some (.lf (.int n)))) :
    HeapInv m' := by
  intro d rd p rp h1 h2 h3 hw hv hl
  obtain ⟨r0, h0, -, hda, hp, -⟩ := hd.1 d rd h1
  obtain ⟨rp0, hp0, -, hpa, -, -⟩ := hd.1 p rp h3
  have hl0 := hlv p rp h3 hl
  rw [hpa] at hl0
  obtain ⟨t, tr, c1, c2, c3, c4, n, c5⟩ := h d r0 p rp0 h0 (hp ▸ h2) hp0 (by rw [← hda, ← hpa]; exact hw)
    (validLoan_deact hd hv).2 hl0
  obtain ⟨c1', c5'⟩ := hc d rd p rp t h1 h2 h3 hw hv hl (by rw [hpa]; exact hl0) (by rw [hpa]; exact c1)
    (by rw [hda, c4])
  obtain ⟨tr', hl', k, a, lo, -⟩ := htk t tr c2
  refine ⟨t, tr', by rw [c1', hpa]; exact c1, hl', k.trans c3, by rw [hda, c4, a, lo], ?_⟩
  rcases c5' with c5' | c5'
  · exact ⟨n, by rw [c5', hda]; exact c5⟩
  · exact c5'

theorem TokEqv.rfl' {tk : Toks} : ∀ t tr, Live tk t tr → ∃ tr', Live tk t tr' ∧ TokEqv tr tr' :=
  fun _ tr h => ⟨tr, h, rfl, rfl, rfl, rfl⟩

/-- An owner's write to a cell off every heap edge's child. -/
theorem HeapInv.owner_write {m m2 : Mem} {a : Addr} {v : Val} (h : HeapInv m) (ht : LoanTree m)
    (hh : HeapAid [a.aid] m) (hs : setCell (revoke m none a true) a v = some m2) : HeapInv m2 := by
  have hlo : m2.loans = (revoke m none a true).loans := by
    obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  have htk : m2.toks = m.toks := by
    obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  have hpl : ParentLt m2 := by
    rw [ParentLt, hlo]; exact (ht.deact (deact_revoke m none a true) (Nat.le_refl _)).parentLt
  refine h.of_cells (by rw [hlo]; exact deact_revoke m none a true) (by rw [htk]; exact TokEqv.rfl')
    (fun _ _ _ hb => by rw [isLive_setCell hs, isLive_revoke] at hb; exact hb) ?_
  intro d rd p rp _ h1 h2 h3 hw hv _ _ _ _
  have hpa := parent_active_of_valid hpl h1 h2 h3 hv
  rw [hlo] at h1 h3
  have hov := revoke_owner_survive h3 hpa
  have e : ∀ b : Addr, (b.aid = a.aid → b.idx = a.idx → ovlF b.fld a.fld = false) → cellAt m2 b = cellAt m b :=
    fun b hb => by rw [cellAt_setCell_other hs hb, cellAt_revoke]
  refine ⟨e _ ?_, Or.inl (e _ ?_)⟩
  · intro e1 e2; simpa [Addr.overlap, e1, e2] using hov
  · intro e1; exfalso
    obtain ⟨r0, h0, -, hda, hp, -⟩ := revoke_loans_some h1
    obtain ⟨rp0, hp0, -, hpa', -, -⟩ := revoke_loans_some h3
    exact hh d r0 p rp0 h0 (hp ▸ h2) hp0 (by rw [← hda, ← hpa']; exact hw) (by rw [← hda, e1]; simp)

theorem revoke_via_survive {m : Mem} {l0 : Nat} {t : Addr} {p r}
    (h : (revoke m (some l0) t true).loans p = some r) (ha : r.active = true) (hov : r.addr.overlap t = true) :
    p ∈ chainOf m l0 := by
  rw [revoke_loans] at h
  cases h0 : m.loans p with
  | none => simp [h0] at h
  | some r0 =>
    simp only [h0, Option.map_some, Option.some.injEq] at h
    split at h
    · subst h; simp at ha
    · rename_i hrv; subst h
      refine Classical.byContradiction fun hn => ?_
      apply hrv; simp [revokes, ha, hov, hn]

/-- A live cell holding a token is frame storage. -/
theorem HeapCells.tok_in {K : List Nat} {m : Mem} (h : HeapCells K m) {b : Addr} {t : Nat}
    (hl : isLive m b.aid = true) (hc : cellAt m b = some (.lf (.tok t))) : b.aid ∈ K := by
  refine Classical.byContradiction fun hn => ?_
  simp only [cellAt, Option.bind_eq_bind] at hc
  cases hal : m.allocs b.aid with
  | none => simp [hal] at hc
  | some al =>
    cases hv : al.cells[b.idx]? with
    | none => simp [hal, hv] at hc
    | some v =>
      rcases h b.aid hn hl al hal v (List.mem_of_getElem? hv) with rfl | ⟨n, rfl⟩ <;>
        cases hf : b.fld <;> simp [hal, hv, hf] at hc

/-- A number written to a whole heap cell. -/
theorem HeapInv.write_int {K : List Nat} {m m' m2 : Mem} {a : Addr} {n : Int} (h : HeapInv m)
    (hd : Deact m.loans m'.loans) (hal : m'.allocs = m.allocs) (htk : m'.toks = m.toks)
    (hc : HeapCells K m) (hK : a.aid ∉ K) (hfa : a.fld = none)
    (hs : setCell m' a (.lf (.int n)) = some m2) : HeapInv m2 := by
  have hlo : m2.loans = m'.loans := by obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  have htk2 : m2.toks = m.toks := by
    rw [← htk]; obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  have hce : ∀ b, cellAt m' b = cellAt m b := fun b => by simp [cellAt, hal]
  refine h.of_cells (by rw [hlo]; exact hd) (by rw [htk2]; exact TokEqv.rfl')
    (fun _ _ _ hb => by rw [isLive_setCell hs] at hb; simpa [isLive, hal] using hb) ?_
  intro d rd p rp t h1 h2 h3 hw hv _ hl hct hfd
  have hpK := hc.tok_in hl hct
  refine ⟨by rw [cellAt_setCell_other hs (fun e => absurd (e ▸ hpK) hK), hce], ?_⟩
  by_cases he : rd.addr.aid = a.aid ∧ rd.addr.idx = a.idx
  · have : rd.addr = a := by
      obtain ⟨e1, e2⟩ := he
      revert e1 e2 hfd hfa; generalize rd.addr = b; intro e1 e2 hfd hfa
      cases a; cases b; simp_all
    rw [this]; exact Or.inr ⟨n, cellAt_setCell_self hs⟩
  · left; rw [cellAt_setCell_other hs (fun e1 e2 => absurd ⟨e1, e2⟩ he), hce]

/-- A write through the reference of loan `l0` to a cell of `K`, when no loan of `l0`'s chain is
on a token's cell. -/
theorem HeapInv.deref_write {K : List Nat} {m m3 : Mem} {l0 : Nat} {t : Addr} {v : Val} (h : HeapInv m)
    (ht : LoanTree m) (hK : t.aid ∈ K) (hh : HeapAid K m)
    (hnt : ∀ p ∈ chainOf m l0, ∀ rp, m.loans p = some rp → ∀ tk, cellAt m rp.addr ≠ some (.lf (.tok tk)))
    (hs : setCell (revoke m (some l0) t true) t v = some m3) : HeapInv m3 := by
  have hlo : m3.loans = (revoke m (some l0) t true).loans := by
    obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  have htk : m3.toks = m.toks := by
    obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  have hpl : ParentLt m3 := by
    rw [ParentLt, hlo]; exact (ht.deact (deact_revoke m (some l0) t true) (Nat.le_refl _)).parentLt
  refine h.of_cells (by rw [hlo]; exact deact_revoke m (some l0) t true) (by rw [htk]; exact TokEqv.rfl')
    (fun _ _ _ hb => by rw [isLive_setCell hs, isLive_revoke] at hb; exact hb) ?_
  intro d rd p rp tk h1 h2 h3 hw hv _ hl hct hfd
  have hpa := parent_active_of_valid hpl h1 h2 h3 hv
  rw [hlo] at h1 h3
  obtain ⟨rp0, hp0, -, hpa', -, -⟩ := revoke_loans_some h3
  have e : ∀ b : Addr, (b.aid = t.aid → b.idx = t.idx → ovlF b.fld t.fld = false) → cellAt m3 b = cellAt m b :=
    fun b hb => by rw [cellAt_setCell_other hs hb, cellAt_revoke]
  refine ⟨e _ fun e1 e2 => ?_, Or.inl (e _ fun e1 => ?_)⟩
  · cases hov : ovlF rp.addr.fld t.fld
    · rfl
    · exfalso
      have hin := revoke_via_survive h3 hpa (by simp [Addr.overlap, e1, e2, hov])
      exact hnt p hin rp0 hp0 tk (by rw [← hpa']; exact hct)
  · exfalso
    obtain ⟨r0, h0, -, hda, hp, -⟩ := revoke_loans_some h1
    exact hh d r0 p rp0 h0 (hp ▸ h2) hp0 (by rw [← hda, ← hpa']; exact hw) (by rw [← hda, e1]; exact hK)

theorem MemOK.haid_local {m : Mem} (hm : MemOK env fr m) {x : Nat} (hx : x < env.N) (pf : Option Nat) :
    HeapAid [(fr.addr x pf).aid] m := by
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  exact hm.haid.sub fun b hb => by rw [List.mem_singleton.mp hb, addr_aid hx']; exact List.getElem_mem hx'

/-- The cell of a one-cell allocation. -/
theorem cellAt_one_none {m : Mem} {aid : Nat} {live : Bool} {v : Val}
    (h : m.allocs aid = some { live, cells := [v] }) : cellAt m { aid, idx := 0, fld := none } = some v := by
  simp [cellAt, h]

theorem cellAt_one_con {m : Mem} {aid : Nat} {live : Bool} {t : Nat} {fs : List LV} {i : Nat}
    (h : m.allocs aid = some { live, cells := [.con t fs] }) :
    cellAt m { aid, idx := 0, fld := some i } = (fs[i]?).map Val.lf := by
  simp [cellAt, h]

theorem cellAt_one_uninit {m : Mem} {aid : Nat} {live : Bool} {fld : Option Nat}
    (h : m.allocs aid = some { live, cells := [.uninit] }) :
    cellAt m { aid, idx := 0, fld } = some .uninit := by
  cases fld <;> simp [cellAt, h]

/-! The type of a place of a local. -/

theorem placeInfo_local {adts : List AdtDecl} {locals : List Local} {x : Nat} {pf : Option Nat}
    {pi : PlaceInfo} (h : placeInfo adts locals { root := x, pf } = some pi) :
    ∃ loc, locals[x]? = some loc ∧
      ((pf = none ∧ pi.ty = loc.ty) ∨
       (∃ i f, pf = some i ∧ loc.ty.field adts i = some f ∧ pi.ty = .leaf f)) := by
  simp only [placeInfo, Option.bind_eq_bind] at h
  cases hl : locals[x]? with
  | none => simp [hl] at h
  | some loc =>
    refine ⟨loc, rfl, ?_⟩
    simp only [hl, Option.bind_some] at h
    cases pf with
    | none =>
      simp at h; subst h; exact Or.inl ⟨rfl, rfl⟩
    | some i =>
      cases hf : loc.ty.field adts i with
      | none => simp [hf] at h
      | some f =>
        simp [hf] at h; subst h; exact Or.inr ⟨i, f, rfl, hf, rfl⟩

theorem local_eq {env : Env} {x : Nat} {loc : Local} (h : env.locals[x]? = some loc) :
    env.local x = loc := by
  simp [Env.local, Env.locals] at h ⊢
  simp [h]


theorem PtVal_of_ValOK {m S} {t : Ty} {pt : Pointee} {v : Val} (ht : t.toPointee = some pt)
    (hok : ptOK env.adts pt = true) (hv : ValOK env fr ext m S t v) : PtVal env.adts pt v := by
  cases t with
  | leaf l =>
    cases l with
    | base b =>
      simp [Ty.toPointee] at ht; subst ht
      simp only [ptOK, Bool.or_eq_true, beq_iff_eq] at hok
      rcases hok with rfl | rfl
      · obtain ⟨lv, rfl, n, rfl⟩ := hv
        exact ⟨n, rfl⟩
      · obtain ⟨lv, rfl, t, r, rfl, -⟩ := hv
        exact ⟨t, rfl⟩
    | ref k l p => simp [Ty.toPointee] at ht
  | adt a args =>
    simp [Ty.toPointee] at ht; subst ht
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    refine ⟨tag, fs, d, vr, h1, h2, h3, h4, ?_⟩
    intro i hi1 hi2
    have hf := h5 i hi1 hi2
    simp only [ptOK, h1, List.all_eq_true] at hok
    have hfi := hok vr (List.mem_of_getElem? h2) _ (List.getElem_mem hi1)
    cases hg : vr.fields[i] with
    | base b =>
      rw [hg] at hfi hf
      simp only [Bool.or_eq_true, beq_iff_eq, Leaf.base.injEq, Leaf.isRef] at hfi
      simp only [hfi.resolve_right (by simp)] at hf
      obtain ⟨n, hn⟩ := hf
      exact ⟨n, hn⟩
    | ref k l p =>
      rw [hg] at hf
      obtain ⟨a, l', r, hn, -⟩ := hf
      exact ⟨a, l', hn⟩

/-- The cell of a borrowable place of a local holding a well-typed value has the place's
pointee type. -/
theorem place_cell {m : Mem} {x : Nat} {pf : Option Nat} {pi : PlaceInfo} {pt : Pointee} {M S}
    {live : Bool} {v : Val} (hal : m.allocs (fr.addr x pf).aid = some { live, cells := [v] })
    (hv : ValOK env fr ext M S (env.local x).ty v)
    (hpi : placeInfo env.adts env.locals { root := x, pf } = some pi)
    (hpt : pi.ty.toPointee = some pt) (hok : ptOK env.adts pt = true) :
    ∃ w, cellAt m (fr.addr x pf) = some w ∧ PtVal env.adts pt w := by
  obtain ⟨loc, hloc, hcase⟩ := placeInfo_local hpi
  rw [local_eq hloc] at hv
  simp only [Frame.addr] at hal ⊢
  rcases hcase with ⟨rfl, hty⟩ | ⟨i, f, rfl, hf, hty⟩
  · rw [hty] at hpt
    exact ⟨v, cellAt_one_none hal, PtVal_of_ValOK hpt hok hv⟩
  · rw [hty] at hpt
    cases f with
    | ref k l p => simp [Ty.toPointee] at hpt
    | base b =>
      simp [Ty.toPointee] at hpt; subst hpt
      simp only [ptOK, Bool.or_eq_true, beq_iff_eq] at hok
      cases hlt : loc.ty with
      | leaf t => rw [hlt] at hf; simp [Ty.field] at hf
      | adt a args =>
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
        simp at h2; subst h2
        obtain ⟨hi, rfl⟩ := List.getElem?_eq_some_iff.mp hg
        have hf' := h5 i hi (h4 ▸ hi)
        rw [← hfg] at hf'
        rw [h3] at hal
        rw [cellAt_one_con hal]
        simp only [List.getElem?_eq_getElem (h4 ▸ hi : i < fs.length), Option.map_some, Option.some.injEq,
          exists_eq_left']
        rcases hok with rfl | rfl
        · obtain ⟨n, hn⟩ : ∃ n, fs[i] = .int n := hf'
          simp [PtVal, hn]
        · obtain ⟨t, r, hn, -⟩ : TokVal _ .pt fs[i] := hf'
          simp [PtVal, hn]

end Borrowck.Proof
