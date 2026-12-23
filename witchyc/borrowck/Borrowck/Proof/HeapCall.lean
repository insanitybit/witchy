import Borrowck.Proof.HeapOps

/-!
The token operations that reach a heap cell, run: `init` and `take` write the cell, `borrow` and
`borrow_mut` take a heap edge to it. Each first uses its reference argument (`permCell`), then
makes the two accesses `Inv.heapop` keeps the invariant across.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-! `InvW` across heap steps. -/

theorem ValW.of_int {Fs m S ty} {k : Int} : ValW Fs m env fr ext S ty (.lf (.int k)) :=
  ValW.of_none fun pt a l h => by
    cases ty with
    | leaf t =>
      cases t with
      | base b => exact h
      | ref k' lt p =>
        cases k'
        · exact h
        · cases h.2
    | adt b as =>
      obtain ⟨_, _, _, _, _, _, _, _, _, hv, _⟩ := h
      cases hv

theorem ValW.of_basePt {Fs m S} {k : RK} {lt : Lt} {b : Base} {v : Val} :
    ValW Fs m env fr ext S (.leaf (.ref k lt (.base b))) v := by
  intro pt a l r hmut _ _ _ Z _ z _ _ _ _ i lh lz h1
  cases k
  · exact hmut.elim
  · obtain ⟨rfl, -⟩ := hmut
    simp [Pointee.lts] at h1

theorem ValB.of_basePt {Fs m S} {k : RK} {lt : Lt} {b : Base} {v : Val} :
    ValB Fs m env fr ext S (.leaf (.ref k lt (.base b))) v := by
  intro b' as a l r hmut
  cases k
  · exact hmut.elim
  · obtain ⟨h, -⟩ := hmut; cases h

/-- A step that changes only one allocation, outside every frame's storage. -/
theorem InvW.onlyAt_off {Fs : List SFrame} {M2 M3 : Mem} {aid : Nat} (h : InvW Fs M2) (hon : OnlyAt aid M2 M3)
    (hoff : ∀ F ∈ Fs, ∀ x, x < F.env.N → (F.fr.addr x none).aid ≠ aid) : InvW Fs M3 :=
  h.step (FramesLE.refl _) (by rw [ActLE, hon.2.1]; exact ActLE.refl _) fun F hF x hx _ _ => by
    simp only [cellAt, hon.1 _ (hoff F hF x hx)]

/-! The arguments. -/

theorem calleeSig_builtin {b : Builtin} {fname : String} {sig : Sig}
    (h : calleeSig env (.builtin b) = .ok (fname, sig)) : sig = builtinSig b := by
  simp only [calleeSig, pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
  exact h.2.symm

/-- An argument of a reference-to-token parameter, whatever its lifetime. -/
theorem ValOK_ref_pt {m S} {b0 : Base} {ty : Ty} {k : RK} {lt0 : Lt} {v : Val}
    (he : (Ty.leaf (.ref k lt0 (.base b0))).erase = ty.erase) (hv : ValOK env fr ext m S ty v) :
    ∃ lt a l0, ty = .leaf (.ref k lt (.base b0)) ∧ v = .lf (.ref a l0) ∧
      LVOK env fr ext m S (.ref k lt (.base b0)) (.ref a l0) := by
  cases ty with
  | adt a as => simp [Ty.erase] at he
  | leaf l =>
    cases l with
    | base b => simp [Ty.erase, Leaf.erase] at he
    | ref k' lt p =>
      simp only [Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.ref.injEq] at he
      obtain ⟨rfl, -, hp⟩ := he
      cases p with
      | adt => simp [Pointee.erase] at hp
      | base b =>
        simp only [Pointee.erase, Pointee.base.injEq] at hp
        subst hp
        obtain ⟨lv, rfl, hlv⟩ := hv
        rcases hlv with ⟨a, l0, r, rfl, rest⟩
        exact ⟨lt, a, l0, rfl, rfl, a, l0, r, rfl, rest⟩

/-- The reference argument of a heap operation: a valid loan on a frame cell holding a live
token. -/
theorem heap_ref {b0 : Base} (hb0 : b0 = .pt ∨ b0 = .counted ∨ b0 = .node) {stk L st m S k lt a l0} (hI : Inv env ext stk L st fr m)
    (h : LVOK env fr ext m S (.ref k lt (.base b0)) (.ref a l0)) :
    ∃ r0 t, m.loans l0 = some r0 ∧ r0.active = true ∧ r0.kind = k ∧ r0.addr = a ∧
      ChainOK env fr ext m (· ∈ S lt) l0 ∧ validLoan m l0 = true ∧ isLive m a.aid = true ∧
      cellAt m a = some (.lf (.tok t)) ∧ a.aid ∈ allLa fr stk ∧
      ∃ tr, m.toks t = some tr ∧ tr.alive = true := by
  obtain ⟨r0, w, h0, ha0, hk0, hadr, hch, hw, hpw, hlive, hloc⟩ := ref_target hI h
  obtain ⟨t, rfl⟩ : ∃ t, w = .lf (.tok t) := by
    obtain ⟨_, rfl, h⟩ := hpw
    rcases hb0 with rfl | rfl | rfl <;> (obtain ⟨t, rfl⟩ := h; exact ⟨t, rfl⟩)
  have hK : a.aid ∈ allLa fr stk := by
    rw [allLa_eq]
    rcases hloc with hloc | ⟨F, hF, hloc, -⟩ | ⟨hb, -⟩
    · exact List.mem_append_left _ (hloc.aid_mem hI.mem)
    · exact List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, hloc.aid_mem (hI.outer F hF).mem⟩)
    · cases hb; rcases hb0 with h | h | h <;> cases h
  obtain ⟨tr, htr, -, hal⟩ := cell_tok_home hI.tok.toTokBase hK hw
  exact ⟨r0, t, h0, ha0, hk0, hadr, hch, hch.valid, hlive, hw, hK, tr, htr, hal⟩

/-- Using the reference: the heap cell its token names. -/
theorem permCell_safe {m : Mem} {a : Addr} {l0 : Nat} {r0 : LoanR} {t ra : Nat} {nm : Bool}
    (h0 : m.loans l0 = some r0) (hv : validLoan m l0 = true) (hl : isLive m a.aid = true)
    (hc : cellAt m a = some (.lf (.tok t))) (hal : ∀ tr, m.toks t = some tr → tr.alive = true)
    (hlh : ∀ tr, m.toks t = some tr → tr.kind = .pt → isLive m tr.aid = true)
    (hnm : nm = true → r0.kind = .mut) :
    Safe (permCell m (.lf (.ref a l0)) (.lf (.raw ra)) nm) fun r =>
      r = (a, l0, tokCell r.2.2.2, r.2.2.2) ∧ Live m.toks t r.2.2.2 ∧ r.2.2.2.kind = .pt := by
  have hns : (nm && r0.kind == .shr) = false := by
    cases nm
    · rfl
    · rw [hnm rfl]; rfl
  have hrd : readCell m a = .ok (.lf (.tok t)) := readCell_ok hc (by simp)
  simp only [permCell, useRef_ok hv hl, res_bind_ok, h0, hns, Bool.false_eq_true, ite_false, hrd,
    asTok, asRaw]
  cases htr : m.toks t with
  | none => simp [getTok, htr]; exact Safe.stuck
  | some tr =>
    by_cases hk : tr.kind = .pt
    · have ha := hal tr htr
      simp only [getTok, htr, hk, ha, bne_self_eq_false, Bool.false_eq_true, ite_false, ite_true,
        res_bind_ok]
      by_cases hra : ra = tr.aid
      · simp only [hra, bne_self_eq_false, Bool.false_eq_true, ite_false]
        simp only [Res.ofBool, hlh tr htr hk, ite_true, res_bind_ok]
        exact ⟨rfl, ⟨htr, ha⟩, hk⟩
      · simp only [show (ra != tr.aid) = true by simpa using hra, ite_true]; exact Safe.contract
    · simp only [getTok, htr, show (tr.kind != TK.pt) = true by simpa using hk, ite_true, res_bind_ok]
      exact Safe.stuck

/-- A value of a base type, whatever lifetimes its type was written with. -/
theorem ValOK_base {m S} {t : Ty} {b : Base} {v : Val} (ht : t.erase = tBase b)
    (hv : ValOK env fr ext m S t v) : ArgOK m.toks (tBase b) v := by
  cases t with
  | adt a as => simp [Ty.erase, tBase] at ht
  | leaf l =>
    cases l with
    | base b' =>
      simp only [Ty.erase, Leaf.erase, tBase, Ty.leaf.injEq, Leaf.base.injEq] at ht
      subst ht
      exact hv
    | ref k l p => simp [Ty.erase, Leaf.erase, tBase] at ht

theorem ArgOK_raw {tk : Toks} {v : Val} (h : ArgOK tk (tBase .raw) v) : ∃ a, v = .lf (.raw a) := by
  obtain ⟨lv, rfl, a, rfl⟩ := h; exact ⟨a, rfl⟩

theorem ArgOK_int {tk : Toks} {v : Val} (h : ArgOK tk tInt v) : ∃ n, v = .lf (.int n) := by
  obtain ⟨lv, rfl, n, rfl⟩ := h; exact ⟨n, rfl⟩

/-! The heap cell. -/

/-- A loan of a pure chain lies inside each loan of its chain. -/
theorem Pure.within {m : Mem} (ht : LoanTree m) {l rl} (hl : m.loans l = some rl) (hp : Pure m l)
    {d rd} (hd : d ∈ chainOf m l) (hrd : m.loans d = some rd) : Within rl.addr rd.addr := by
  rcases (chain_within' ht l rl d rd hl hd hrd).1 with h | ⟨x, rx, y, ry, hx, hrx, hpy, hry, hne, -⟩
  · exact h
  · exact absurd (hp x hx rx y ry hrx hpy hry).1 hne

/-- A write to a whole heap cell no valid heap edge targets. -/
theorem HeapInv.write_off {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (h : HeapInv m)
    (hc : HeapCells K m) (hK : a.aid ∉ K) (hs : setCell m a v = some m2)
    (hno : ∀ d rd p rp, m.loans d = some rd → rd.parent = some p → m.loans p = some rp →
      ¬ Within rd.addr rp.addr → validLoan m d = true → isLive m rp.addr.aid = true →
      rd.addr.overlap a = true → False) :
    HeapInv m2 := by
  have hlv := isLive_setCell hs
  have hlo : m2.loans = m.loans := by obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  have htk : m2.toks = m.toks := by obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs; rfl
  refine h.of_cells (hlo ▸ Deact.refl _) (htk ▸ TokEqv.rfl') (fun _ _ _ hb => by rw [hlv] at hb; exact hb) ?_
  intro d rd p rp t h1 h2 h3 hw hv _ hl hct hfd htn
  have hpK := hc.tok_in hl hct htn
  refine ⟨cellAt_setCell_other hs (fun e => absurd (e ▸ hpK) hK), Or.inl ?_⟩
  refine cellAt_setCell_other hs fun e1 e2 => ?_
  rw [hlo] at h1 h3
  cases ho : ovlF rd.addr.fld a.fld
  · rfl
  · exact (hno d rd p rp h1 h2 h3 hw (by rw [← validLoan_congr hlo]; exact hv) hl (by simp [Addr.overlap, e1, e2, ho])).elim

/-- After both accesses, no valid heap edge targets the token's cell: the second access ended
those off `l0`'s chain, and `l0`'s chain is pure, on the token's frame cell. -/
theorem heap_cell_free {K : List Nat} {m : Mem} (ht : LoanTree m) (hh : HeapAid K m) (hT : TokBase K m)
    {l0 r0 t tr} (h0 : m.loans l0 = some r0) (ha : r0.addr.aid ∈ K) (htr : Live m.toks t tr)
    {m2 : Mem} (hm2 : m2 = revoke (revoke m (some l0) r0.addr true) (some l0) (tokCell tr) true) :
    ∀ d rd, m2.loans d = some rd → validLoan m2 d = true → rd.addr.overlap (tokCell tr) = true → False := by
  intro d rd h1 hv hov
  have hp : Pure m l0 := Classical.byContradiction fun hn => hh.of_impure ht h0 hn ha
  have hd := revoke_conf (m := revoke m (some l0) r0.addr true) (by rw [← hm2]; exact h1)
    (by rw [← hm2]; exact hv) hov (Or.inl rfl)
  rw [chainOf_revoke', chainOf_revoke'] at hd
  have hd2 : Deact m.loans m2.loans := by rw [hm2]; exact (deact_revoke _ _ _ _).trans (deact_revoke _ _ _ _)
  obtain ⟨rd0, hrd0, -, hda, -⟩ := hd2.1 d rd h1
  have hwi := hp.within ht h0 hd hrd0
  have e1 : rd.addr.aid = tr.aid := by simp [Addr.overlap, tokCell] at hov; exact hov.1.1
  rw [hda] at e1
  exact (hT.aid t tr htr.1 htr.2).2 (e1 ▸ hwi.1 ▸ ha)


/-! The new heap edge of `borrow` and `borrow_mut`. -/

theorem chainOf_antisymm {m : Mem} (ht : LoanTree m) {i j : Nat} (h1 : i ∈ chainOf m j)
    (h2 : j ∈ chainOf m i) : i = j := by
  have a := chain_le ht.parentLt _ _ _ h1
  have b := chain_le ht.parentLt _ _ _ h2
  omega

/-- A new loan under another parent gives `q` no heap edge. -/
theorem HeapKid.of_newLoan_ne {m : Mem} (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    {k a p q} (hne : p ≠ some q) (h : HeapKid (Sem.newLoan m k a p).1 q) : HeapKid m q := by
  obtain ⟨d, rd, rq, h1, h2, h3, hw, hv⟩ := h
  have hlt : ∀ l r, (Sem.newLoan m k a p).1.loans l = some r → l ≤ m.nextL := by
    intro l r h
    false_or_by_contra
    rw [newLoan_none hfresh (by omega)] at h; cases h
  rcases Nat.lt_or_eq_of_le (hlt d rd h1) with hd | rfl
  · rw [newLoan_old hfresh hd] at h1
    have hq : q < m.nextL := Nat.lt_trans (ht.parentLt d rd q h1 h2) hd
    rw [newLoan_old hfresh hq] at h3
    rw [validLoan_newLoan ht hfresh hd] at hv
    exact ⟨d, rd, rq, h1, h2, h3, hw, hv⟩
  · simp only [newLoan_fst, upd_same, Option.some.injEq] at h1; subst h1
    exact absurd h2 hne

/-- A heap edge from `l0`, whose chain is pure, to a cell on another allocation off the frame's
storage. -/
theorem MemOK.newLoan_heap {m : Mem} (hm : MemOK env fr m) {k : RK} {a : Addr} {l0 : Nat} {r0 : LoanR}
    (h0 : m.loans l0 = some r0) (hk : k = .mut → r0.kind = .mut) (hne : a.aid ≠ r0.addr.aid)
    (hp : Pure m l0) (haid : a.aid < m.nextA) (hK : a.aid ∉ fr.la)
    (hconf : ∀ j r, m.loans j = some r → validLoan m j = true → r.addr.overlap a = true →
      (k = .mut ∨ r.kind = .mut) → j ∈ chainOf m l0)
    (hnew : r0.kind = .mut → ∀ j rj, m.loans j = some rj → validLoan m j = true → l0 ∈ chainOf m j →
      j ≠ l0 → rj.addr.overlap r0.addr = false) :
    MemOK env fr (Sem.newLoan m k a (some l0)).1 where
  la_len := hm.la_len
  la_nodup := hm.la_nodup
  la_alloc := hm.la_alloc
  la_lt := hm.la_lt
  allocs_fresh := hm.allocs_fresh
  loans_fresh := by
    intro l hl
    simp only [newLoan_fst] at hl ⊢
    rw [upd_other _ _ (by omega)]
    exact hm.loans_fresh l (by omega)
  loans := by
    refine hm.loans.newLoan hm.loans_fresh haid ?_ hconf ?_ ?_
    · intro q hq
      simp only [Option.some.injEq] at hq; subst hq
      exact ⟨newLoan_lt hm.loans_fresh h0, r0, h0, hk, Or.inr ⟨hne, hp⟩⟩
    · intro q rq hq hrq _ hwi
      simp only [Option.some.injEq] at hq; subst hq; rw [h0] at hrq; cases hrq; exact absurd hwi.1 hne
    · intro q rq hq hrq hmu _
      simp only [Option.some.injEq] at hq; subst hq; rw [h0] at hrq; cases hrq; exact hnew hmu
  haid := hm.haid.newLoan hm.loans hm.loans_fresh fun _ _ _ _ _ => hK
  targets := by
    intro l r h hact hroot z hz hza
    simp only [newLoan_fst] at h
    by_cases hl : l = m.nextL
    · subst hl; simp at h; subst h; simp at hroot
    · rw [upd_other _ _ hl] at h
      exact hm.targets l r h hact hroot z hz hza

/-- A new loan with a parent, off the storage `K`, leaves `K` alone. -/
theorem Frozen.newLoan_heap {K : List Nat} {m : Mem} (hm : MemOK env fr m) {k a l0} (hK : a.aid ∉ K) :
    Frozen K (fun _ => False) m (Sem.newLoan m k a (some l0)).1 where
  nextA := Nat.le_refl _
  allocs := fun _ _ => rfl
  loansNew := by
    intro l r h hact hp _
    simp only [newLoan_fst] at h
    by_cases hl : l = m.nextL
    · subst hl; simp at h; subst h; simp at hp
    · rw [upd_other _ _ hl] at h; exact h
  chains := fun l hK _ d hd => by obtain ⟨rd, hrd, -⟩ := hK d hd; rw [newLoan_keep hm hrd, hrd]
  pos := fun _ _ _ h => Or.inl h
  kinds := fun _ ⟨r, h1, h2⟩ => ⟨r, newLoan_keep hm h1, h2⟩
  haid := fun h => h.newLoan hm.loans hm.loans_fresh fun _ _ _ _ _ => hK
  toks := fun t r h ha => ⟨r, h, ha, rfl⟩

/-- The new heap edge: its parent's cell holds a live token naming the edge's cell,
which holds a number. -/
theorem HeapInv.newLoan_heap {m : Mem} {k : RK} {l0 : Nat} {r0 : LoanR} {t : Nat} {tr : TokR}
    (h : HeapInv m) (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    (h0 : m.loans l0 = some r0) (hc : cellAt m r0.addr = some (.lf (.tok t))) (htr : Live m.toks t tr)
    (hk : EdgeTok tr.kind k) {n : Int} (hn : cellAt m (tokCell tr) = some (.lf (.int n))) :
    HeapInv (Sem.newLoan m k (tokCell tr) (some l0)).1 := by
  intro d rd q rq h1 h2 h3 hw hv hl
  rcases Nat.lt_trichotomy d m.nextL with hd | rfl | hd
  · rw [newLoan_old hfresh hd] at h1
    obtain ⟨hlt, -⟩ := (ht.wf d rd h1).2 q h2
    rw [newLoan_old hfresh (by omega)] at h3
    rw [validLoan_newLoan ht hfresh hd] at hv
    exact h d rd q rq h1 h2 h3 hw hv hl
  · simp only [newLoan_fst, upd_same, Option.some.injEq] at h1; subst h1
    simp only [Option.some.injEq] at h2; subst h2
    rw [newLoan_old hfresh (newLoan_lt hfresh h0), h0] at h3; cases h3
    exact ⟨t, tr, hc, htr, hk, rfl, n, hn⟩
  · rw [newLoan_none hfresh hd] at h1; cases h1

/-- A new loan whose `&mut` parent no cell holds keeps the reference facts. -/
theorem RefInv.newLoan_heap {m : Mem} (h : RefInv m) (hm : MemOK env fr m) {k a l0}
    (hfree : MutL m l0 → ∀ pos, ¬ RefAt m pos l0) : RefInv (Sem.newLoan m k a (some l0)).1 := by
  have hback : ∀ pos l, RefAt m pos l → MutL (Sem.newLoan m k a (some l0)).1 l → MutL m l := by
    intro pos l hr ⟨r', h1, h2⟩
    obtain ⟨r, hr0⟩ := h.ex pos l hr
    rw [newLoan_keep hm hr0, Option.some.injEq] at h1; subst h1
    exact ⟨_, hr0, h2⟩
  refine ⟨fun pos l hr => ?_, fun pos pos' l h1 h2 hmu => ?_, fun pos p hr hmu hkid => ?_⟩
  · obtain ⟨r, hr0⟩ := h.ex pos l (RefAt_newLoan.mp hr)
    exact ⟨r, newLoan_keep hm hr0⟩
  · exact h.uniq pos pos' l (RefAt_newLoan.mp h1) (RefAt_newLoan.mp h2) (hback pos l (RefAt_newLoan.mp h1) hmu)
  · have hr' := RefAt_newLoan.mp hr
    have hmu' := hback pos p hr' hmu
    by_cases hp : p = l0
    · subst hp; exact hfree hmu' pos hr'
    · exact h.heap pos p hr' hmu' (hkid.of_newLoan_ne hm.loans hm.loans_fresh (fun e => hp (Option.some.inj e).symm))

/-! Using the reference, for every heap operation. -/

/-- The use of the reference and both accesses keep the invariant. -/
theorem heap_access {stk live st m vs S k lt a l0 ra} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs) (hlv : LVOK env fr ext m S (.ref k lt (.base .pt)) (.ref a l0))
    (hin : Val.lf (.ref a l0) ∈ vs) :
    Safe (permCell m (.lf (.ref a l0)) (.lf (.raw ra)) (k == .mut)) fun x =>
      x = (a, l0, tokCell x.2.2.2, x.2.2.2) ∧ ∃ r0 t, m.loans l0 = some r0 ∧ r0.kind = k ∧ r0.addr = a ∧
        validLoan m l0 = true ∧ ChainOK env fr ext m (· ∈ S lt) l0 ∧ a.aid ∈ allLa fr stk ∧
        cellAt m a = some (.lf (.tok t)) ∧ Live m.toks t x.2.2.2 ∧ x.2.2.2.kind = .pt ∧
        x.2.2.2.aid ∉ allLa fr stk ∧ x.2.2.2.aid < m.nextA ∧ isLive m x.2.2.2.aid = true ∧
        Inv env ext stk live st fr
          (revoke (revoke m (some l0) a (k == .mut)) (some l0) (tokCell x.2.2.2) (k == .mut)) := by
  obtain ⟨r0, t, h0, ha0, hk0, hadr, hch, hv0, hlive, hc, hK, tr0, htr0, hal0⟩ := heap_ref (Or.inl rfl) hI hlv
  refine Safe.mono (permCell_safe h0 hv0 hlive hc (fun tr h => by rw [htr0] at h; cases h; exact hal0)
    (fun tr h hk => hI.tok.part_live ⟨h, by rw [htr0] at h; cases h; exact hal0⟩
      (by rw [hk]; exact part_pt) (hI.tok.ivl.pt t tr ⟨h, by rw [htr0] at h; cases h; exact hal0⟩ hk))
    (fun h => by rw [hk0]; cases k <;> simp_all)) ?_
  rintro ⟨a', l', h, tr⟩ ⟨he, htr, htk⟩
  refine ⟨he, ?_⟩
  simp only [Prod.mk.injEq] at he
  obtain ⟨e1, e2, e3, -⟩ := he
  subst e1 e2 e3
  have hmut : r0.kind = .mut → l' ∈ mutLoans m vs := fun hm => by
    simp only [mutLoans, List.mem_filter, isMutB_iff]
    exact ⟨List.mem_flatMap.mpr ⟨_, hin, by simp [Val.loans]⟩, r0, h0, hm⟩
  have hI2 := hI.heapop (w := k == .mut) hU h0 hv0 (fun h => by rw [hk0]; cases k <;> simp_all) hmut
    (by rw [hadr]; exact hK) (by rw [hadr]; exact hc) htr (Or.inl htk)
  have hTa := hI.tok.aid t tr htr.1 htr.2
  rw [hadr] at hI2
  exact ⟨r0, t, h0, hk0, hadr, hv0, hch, hK, hc, htr, htk, hTa.2, hTa.1,
    hI.tok.part_live htr (by rw [htk]; exact part_pt) (hI.tok.ivl.pt t tr htr htk), hI2⟩

/-! `init` and `take`. -/

/-- A value without references written to a heap cell. -/
theorem Inv.heap_write {stk live st} {M2 : Mem} {h : Addr} {nv : Val} {M3 : Mem}
    (hI2 : Inv env ext stk live st fr M2) (hnK : h.aid ∉ allLa fr stk)
    (hlv : isLive M2 h.aid = true) (hlt : h.aid < M2.nextA) (hf : h.fld = none)
    (hnv : nv.loans = []) (hs : setCell M2 h nv = some M3)
    (htok : TokInv (allLa fr stk) M3) (hhi : HeapInv M3) : Inv env ext stk live st fr M3 := by
  have hposM : ∀ pos q, RefAt M3 pos q → RefAt M2 pos q := fun _ _ hr =>
    RefAt_setCell_noref hs hnv hr
  obtain ⟨al, old, nv', hal3, hold, hM3, -⟩ := setCell_some hs
  exact finish_all hI2 hlt (OnlyAt.of_upd hM3) htok
    (hI2.refs.congr hposM (fun l r h => ⟨r, by rw [hM3]; exact h, rfl⟩) fun p hk => hk.congr (by rw [hM3]))
    (fun F _ l _ => NoNew.of_pos (fun pos q _ h => hposM pos q h) l)
    (fun _ => hlv) (fun h' => absurd h' hnK) (fun h' => absurd (List.mem_append_left _ h') hnK)
    (fun F hF h' => absurd (List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, h'⟩)) hnK) hhi
    (hI2.w.onlyAt_off (OnlyAt.of_upd hM3) (hI2.addr_off hnK))
    (hI2.b.onlyAt_off (OnlyAt.of_upd hM3) (hI2.addr_off hnK))
    fun l r _ _ _ w hw hc => by
      -- a heap cell holds no record
      by_cases ha : r.addr.aid = h.aid
      · exfalso
        obtain ⟨t, fs, rfl⟩ := hc
        rcases hI2.tok.heap.cell (ha ▸ hnK) (ha ▸ hlv) (cellAt_con_fld hw) hw with h1 | ⟨_, h1⟩ | ⟨⟨_, _, h1, -⟩, -⟩ <;> cases h1
      · rw [cellAt_setCell_other hs (fun h1 => absurd h1 ha)]; exact hw

/-- The common start of a heap operation: the arguments' facts and the use of the reference. -/
theorem heapop_write {stk live st m vs avs cs} {b : Builtin} (hb : b = .init ∨ b = .take)
    (hI : Inv env ext stk live st fr m) (hU : Unpinned env stk fr live st m vs)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig b).params.length)
    (hcs : argContribs env.adts (builtinSig b) avs = some cs) :
    Safe (builtinStep m b vs) fun r => Inv env ext stk live st fr r.1 ∧ ∃ n, r.2 = .lf (.int n) := by
  -- the raw address and the reference
  have hraw : ∀ (av : AV) v, ValOK env fr ext m av.set av.ty v → (tBase .raw).erase = av.ty.erase →
      ∃ a, v = .lf (.raw a) := fun av v hv he => ArgOK_raw (ValOK_base (by rw [← he]; rfl) hv)
  have href : ∀ (av : AV) v, ValOK env fr ext m av.set av.ty v →
      (Ty.leaf (.ref .mut (.v 0) (.base .pt))).erase = av.ty.erase →
      ∃ lt a l0, v = .lf (.ref a l0) ∧ LVOK env fr ext m av.set (.ref .mut lt (.base .pt)) (.ref a l0) :=
    fun av v hv he => let ⟨lt, a, l0, _, h1, h2⟩ := ValOK_ref_pt he hv; ⟨lt, a, l0, h1, h2⟩
  -- the step after the arguments
  have main : ∀ ra a l0 lt S (rest : List Val),
      LVOK env fr ext m S (.ref .mut lt (.base .pt)) (.ref a l0) →
      vs = .lf (.raw ra) :: .lf (.ref a l0) :: rest →
      Safe (permCell m (.lf (.ref a l0)) (.lf (.raw ra)) true) fun x =>
        Inv env ext stk live st fr (revoke (revoke m (some x.2.1) x.1 true) (some x.2.1) x.2.2.1 true) ∧
        x.2.2.1.aid ∉ allLa fr stk ∧ x.2.2.1.aid < m.nextA ∧ x.2.2.1.fld = none ∧
        isLive m x.2.2.1.aid = true ∧
        (∀ t r, Live m.toks t r → Handle r.kind → r.aid ≠ x.2.2.1.aid) ∧
        (∀ v, ¬ NodeIn m.toks x.2.2.1.aid v) ∧
        (∀ d rd, (revoke (revoke m (some x.2.1) x.1 true) (some x.2.1) x.2.2.1 true).loans d = some rd →
          validLoan (revoke (revoke m (some x.2.1) x.1 true) (some x.2.1) x.2.2.1 true) d = true →
          rd.addr.overlap x.2.2.1 = true → False) := by
    intro ra a l0 lt S rest hlv hvs'
    refine Safe.mono (heap_access (k := .mut) hI hU hlv (by rw [hvs']; simp)) ?_
    rintro ⟨a', l', h, tr⟩ ⟨hx, r0, t, h0, hk0, hadr, hv0, hch, hK, hc, htr, htk, hnK, hlt, hlh, hI2⟩
    simp only [Prod.mk.injEq] at hx
    obtain ⟨e1, e2, e3, -⟩ := hx
    subst e1 e2 e3
    exact ⟨hI2, hnK, hlt, rfl, hlh, hI.tok.counts.ne htr (by rw [htk]; simp),
      (fun v hv => by have := hv.2 t tr htr rfl; rw [htk] at this; cases this),
      heap_cell_free hI.mem.loans hI.haidAll hI.tok.toTokBase h0 (by rw [hadr]; exact hK) htr (by rw [hadr])⟩
  rcases hb with rfl | rfl
  · obtain ⟨a0, a1, a2, rfl⟩ : ∃ a0 a1 a2, avs = [a0, a1, a2] := by
      match avs, hl with
      | [a0, a1, a2], _ => exact ⟨a0, a1, a2, rfl⟩
    obtain ⟨rv, pv, xv, rfl, h0, h1, h2⟩ := All2_three hvs
    have e0 : (tBase .raw).erase = a0.ty.erase :=
      (argContribs_mem hcs (i := 0) (by simp [builtinSig]) (by simp)).1
    have e1 : (Ty.leaf (.ref .mut (.v 0) (.base .pt))).erase = a1.ty.erase :=
      (argContribs_mem hcs (i := 1) (by simp [builtinSig]) (by simp)).1
    have e2 : tInt.erase = a2.ty.erase := (argContribs_mem hcs (i := 2) (by simp [builtinSig]) (by simp)).1
    obtain ⟨ra, rfl⟩ := hraw a0 rv h0 e0
    obtain ⟨lt, a, l0, rfl, hlv⟩ := href a1 pv h1 e1
    obtain ⟨x, rfl⟩ := ArgOK_int (ValOK_base (b := .int) (by rw [← e2]; rfl) h2)
    simp only [builtinStep, asInt, res_bind_ok]
    refine Safe.bind (main ra a l0 lt _ _ hlv rfl) ?_
    rintro ⟨a', l', h, tr⟩ ⟨hI2, hnK, hlt, hf, hlv2, hnc, hnn, hno⟩
    cases hs : setCell (revoke (revoke m (some l') a' true) (some l') h true) h (.lf (.int x)) with
    | none => exact Safe.stuck
    | some M3 =>
      exact ⟨hI2.heap_write hnK hlv2 hlt hf rfl hs
        (hI2.tok.setCell_heap hnK hf hs (Or.inr ⟨x, rfl⟩) hnc)
        (hI2.hinv.write_int (Deact.refl _) rfl rfl hI2.tok.heap hnK hf hs), 0, rfl⟩
  · obtain ⟨a0, a1, rfl⟩ : ∃ a0 a1, avs = [a0, a1] := by
      match avs, hl with
      | [a0, a1], _ => exact ⟨a0, a1, rfl⟩
    obtain ⟨rv, pv, rfl, h0, h1⟩ := All2_two hvs
    have e0 : (tBase .raw).erase = a0.ty.erase :=
      (argContribs_mem hcs (i := 0) (by simp [builtinSig]) (by simp)).1
    have e1 : (Ty.leaf (.ref .mut (.v 0) (.base .pt))).erase = a1.ty.erase :=
      (argContribs_mem hcs (i := 1) (by simp [builtinSig]) (by simp)).1
    obtain ⟨ra, rfl⟩ := hraw a0 rv h0 e0
    obtain ⟨lt, a, l0, rfl, hlv⟩ := href a1 pv h1 e1
    simp only [builtinStep]
    refine Safe.bind (main ra a l0 lt _ _ hlv rfl) ?_
    rintro ⟨a', l', h, tr⟩ ⟨hI2, hnK, hlt, hf, hlv2, hnc, hnn, hno⟩
    cases hc : cellAt (revoke (revoke m (some l') a' true) (some l') h true) h with
    | none => simp only [readPerm, hc]; exact Safe.stuck
    | some v =>
      rcases hI2.tok.heap.cell hnK hlv2 hf hc with rfl | ⟨n, rfl⟩ | hn
      rotate_right
      · exact absurd hn (hnn v)
      · simp only [readPerm, hc]; exact Safe.contract
      · simp only [readPerm, hc, res_bind_ok]
        cases hs : setCell (revoke (revoke m (some l') a' true) (some l') h true) h .uninit with
        | none => exact Safe.stuck
        | some M3 =>
          exact ⟨hI2.heap_write hnK hlv2 hlt hf rfl hs
            (hI2.tok.setCell_heap hnK hf hs (Or.inl rfl) hnc)
            (hI2.hinv.write_off hI2.tok.heap hnK hs fun d rd _ _ h1 _ _ _ hv _ hov => hno d rd h1 hv hov),
            n, rfl⟩

/-- `x := init(raw, p, n)` and `x := take(raw, p)`. -/
theorem assign_heapwrite_sound (henv : EnvOK env) {x : Nat} {b : Builtin} (hb : b = .init ∨ b = .take)
    {os : List Operand} {st'}
    (hI : Inv env ext stk (lunion (lerase after x) (opsUses os)) st fr m) (hx : x < env.N)
    (hok : ∀ o ∈ os, opOK env.N o = true)
    (hc : checkAssign env st after x (.call (.builtin b) os) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.call (.builtin b) os))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨fname, sig, avs, st1, inst, slots, hcal, he, hinst, hb', ha⟩ := checkAssign_call hc
  obtain rfl := calleeSig_builtin hcal
  obtain ⟨hl, cs, hcs, hokc, rfl⟩ := instantiate_ok hinst
  rw [exec_assign]
  simp only [evalRv, bind_assoc]
  refine Safe.bind (evalOperands_sound hI (fun y hy => hy)
    (fun o ho y hy => by simp only [mem_lunion, mem_opsUses]; exact Or.inr ⟨o, ho, hy⟩) hok he) ?_
  rintro ⟨m1, vs⟩ ⟨hI1, hvs, -, -, -, -, -, hU, -⟩
  refine Safe.bind (heapop_write hb hI1 hU hvs hl hcs) ?_
  rintro ⟨m3, v⟩ ⟨hI3, k, rfl⟩
  have hv : ValOK env fr ext m3 (slotSet slots) (env.local x).ty (.lf (.int k)) :=
    buildSlots_part hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (by rcases hb with rfl | rfl <;> exact ⟨_, rfl, k, rfl⟩)
  refine Safe.bind (storeLocal_sound hI3 hx (by rw [buildSlots_len hb']; exact Nat.le_refl _) ha (extra := []) rfl hv
    ValW.of_int (ValB.of_none fun pt a l h => by
      cases (Ty.leaf (Leaf.base Base.int) : Ty) <;> exact absurd (MutAt_loans h) (by simp [Val.loans]))
    ⟨List.nodup_nil, by simp [Val.toks]⟩ (Unpinned.nil (by simp [mutLoans, Val.loans]))
    (TgtOK.of_nil rfl) (fun p hp => by simp [mutLoans, Val.loans] at hp)) ?_
  rintro m4 ⟨hI4, -⟩
  exact ⟨rfl, rfl, hI4 after (fun y hy hxy => by simp [hy, hxy])⟩

/-! `borrow` and `borrow_mut`. -/

/-- After the accesses, the heap cell is read and a loan on it is taken through `l0`: a heap
edge, whose reference has `l0`'s chain below its own loan. -/
theorem borrow_finish {stk live st m vs k l0 r0 t tr} {a : Addr} {S : Loan → Prop}
    (hI : Inv env ext stk live st fr m) (hU : Unpinned env stk fr live st m vs)
    (h0 : m.loans l0 = some r0) (hk0 : r0.kind = k) (hadr : r0.addr = a)
    (hch : ChainOK env fr ext m S l0) (hK : a.aid ∈ allLa fr stk) (hc : cellAt m a = some (.lf (.tok t)))
    (htr : Live m.toks t tr) (htk : EdgeTok tr.kind k) (hnK : tr.aid ∉ allLa fr stk) (hlt : tr.aid < m.nextA)
    (hlh : isLive m tr.aid = true)
    (hI2 : Inv env ext stk live st fr (revoke (revoke m (some l0) a (k == .mut)) (some l0) (tokCell tr) (k == .mut)))
    (hmut : r0.kind = .mut → l0 ∈ mutLoans m vs) {Sf : Lt → LSet} (hsub : ∀ L, S L → L ∈ Sf (.v 0)) :
    Safe (readPerm (revoke (revoke m (some l0) a (k == .mut)) (some l0) (tokCell tr) (k == .mut)) (tokCell tr) >>=
      fun _ => Res.ok
        ((newLoan (revoke (revoke m (some l0) a (k == .mut)) (some l0) (tokCell tr) (k == .mut)) k (tokCell tr)
          (some l0)).1,
         Val.lf (.ref (tokCell tr)
          (newLoan (revoke (revoke m (some l0) a (k == .mut)) (some l0) (tokCell tr) (k == .mut)) k (tokCell tr)
            (some l0)).2)))
      fun r => Inv env ext stk live st fr r.1 ∧ ValOK env fr ext r.1 Sf (.leaf (.ref k (.v 0) (.base .int))) r.2 ∧
        Unpinned env stk fr live st r.1 [r.2] ∧ r.2.toks = [] := by
  obtain ⟨M2, hM2⟩ : ∃ M2, M2 = revoke (revoke m (some l0) a (k == .mut)) (some l0) (tokCell tr) (k == .mut) :=
    ⟨_, rfl⟩
  rw [← hM2] at hI2 ⊢
  have ht := hI.mem.loans
  have hp : Pure m l0 := Classical.byContradiction fun hn => hI.haidAll.of_impure ht h0 hn (hadr ▸ hK)
  have hdA : Deact (revoke m (some l0) a (k == .mut)).loans M2.loans := by rw [hM2]; exact deact_revoke _ _ _ _
  have hd2 : Deact m.loans M2.loans := (deact_revoke _ _ _ _).trans hdA
  have hs2 : ∀ d ∈ chainOf m l0, M2.loans d = m.loans d := by
    intro d hd
    obtain ⟨rd, hrd, -⟩ := hch d hd
    have h1 : (revoke m (some l0) a (k == .mut)).loans d = some rd := revoke_keep hrd (by simp [revokes, hd])
    rw [hM2, revoke_keep h1 (by simp [revokes, chainOf_revoke', hd]), hrd]
  have hcM : ∀ b, cellAt M2 b = cellAt m b := fun b => by rw [hM2, cellAt_revoke, cellAt_revoke]
  have hposM : ∀ pos q, RefAt M2 pos q → RefAt m pos q := fun pos q h => by
    rw [hM2] at h; exact RefAt_revoke.mp (RefAt_revoke.mp h)
  have h0' : M2.loans l0 = some r0 := by rw [hs2 l0 (mem_chainOf_self _ _)]; exact h0
  have hch2 : ChainOK env fr ext M2 S l0 :=
    hch.keep ht hs2 (fun e _ re q _ _ _ pos hr => hposM pos q hr)
  have hhc : ∀ v, cellAt m (tokCell tr) = some v → v = .uninit ∨ ∃ n, v = .lf (.int n) :=
    fun v hv => (hI.tok.heap.cell hnK hlh rfl hv).imp id fun h => h.resolve_right fun hn => by
      have := hn.2 t tr htr rfl
      rcases htk with h | ⟨h, -⟩ <;> rw [h] at this <;> cases this
  cases hcv : cellAt m (tokCell tr) with
  | none => simp only [readPerm, hcM, hcv]; exact Safe.stuck
  | some v =>
  rcases hhc v hcv with rfl | ⟨n, rfl⟩
  · simp only [readPerm, hcM, hcv]; exact Safe.contract
  simp only [readPerm, hcM, hcv, res_bind_ok]
  have hm2 := hI2.mem
  have hpure2 : Pure M2 l0 := Pure.deact hd2 hp
  have hne : (tokCell tr).aid ≠ r0.addr.aid := fun e => hnK (by
    have : tr.aid = r0.addr.aid := e
    rw [this, hadr]; exact hK)
  have hA2 : M2.nextA = m.nextA := by rw [hM2]; rfl
  have hfree : MutL M2 l0 → ∀ pos, ¬ RefAt M2 pos l0 := by
    rintro ⟨r', h1, h2⟩ pos hr
    rw [h0'] at h1; cases h1
    exact hU.free l0 (hmut h2) pos (hposM pos l0 hr)
  have hconf : ∀ j r, M2.loans j = some r → validLoan M2 j = true → r.addr.overlap (tokCell tr) = true →
      (k = .mut ∨ r.kind = .mut) → j ∈ chainOf M2 l0 := by
    intro j r hj hv hov hk
    rw [hM2] at hj hv ⊢
    exact revoke_conf hj hv hov (hk.elim (fun h => Or.inl (by simp [h])) Or.inr)
  have hnew : r0.kind = .mut → ∀ j rj, M2.loans j = some rj → validLoan M2 j = true → l0 ∈ chainOf M2 j →
      j ≠ l0 → rj.addr.overlap r0.addr = false := by
    intro hmu j rj hj hv hl0 hne'
    cases hov : rj.addr.overlap r0.addr
    · rfl
    exfalso
    obtain ⟨rj0, hj0, -, hda, -⟩ := hdA.1 j rj hj
    have hvA := (validLoan_deact hdA hv).2
    have hw : (k == .mut) = true := by rw [← hk0, hmu]; rfl
    have hc1 := revoke_conf (m := m) (t := a) hj0 hvA (by rw [← hda, ← hadr]; exact hov) (Or.inl hw)
    rw [chainOf_revoke'] at hc1
    rw [hM2, chainOf_revoke', chainOf_revoke'] at hl0
    exact hne' (chainOf_antisymm ht hc1 hl0)
  have hm3 : MemOK env fr (Sem.newLoan M2 k (tokCell tr) (some l0)).1 :=
    hm2.newLoan_heap h0' (fun h => hk0.trans h) hne hpure2 (by rw [hA2]; exact hlt)
      (fun h => hnK (List.mem_append_left _ h)) hconf hnew
  have hnK' : (tokCell tr).aid ∉ keepLa stk := fun h => hnK (by rw [allLa_eq]; exact List.mem_append_right _ h)
  have hI3 : Inv env ext stk live st fr (Sem.newLoan M2 k (tokCell tr) (some l0)).1 :=
    hI2.lift ⟨hm3, hI2.wf, fun y hy hyl hyi => by
        obtain ⟨u, hu, huok⟩ := hI2.held y hy hyl hyi
        exact ⟨u, hu, ValOK_keep hm2.loans (keepFor_newLoan hm2) (sitesIn_holder hyl) huok⟩,
        fun y hy hyl hyi u hu => (hI2.tgt y hy hyl hyi u hu).newLoan hm2
          (hI2.held_lt _ List.mem_cons_self y hy hyl hyi u hu)⟩
      (Frozen.newLoan_heap hm2 hnK') (OuterFree.none _ _) (hI2.tok.congr rfl rfl rfl rfl)
      (hI2.refs.newLoan_heap hm2 hfree)
      (hI2.hinv.newLoan_heap hm2.loans hm2.loans_fresh h0' (by rw [hcM, hadr]; exact hc)
        (by rw [hM2]; exact htr) htk (by rw [hcM]; exact hcv)) (InvW.newLoan hI2) (InvB.newLoan hI2)
  have hl2lt : l0 < M2.nextL := newLoan_lt hm2.loans_fresh h0'
  have hnew3 : (Sem.newLoan M2 k (tokCell tr) (some l0)).1.loans M2.nextL =
      some { kind := k, addr := tokCell tr, parent := some l0, active := true } := by
    simp [newLoan_fst]
  have hnp : ¬ Pure (Sem.newLoan M2 k (tokCell tr) (some l0)).1 M2.nextL := fun hp' =>
    hne (hp' M2.nextL (mem_chainOf_self _ _) _ l0 r0 hnew3 rfl (newLoan_keep hm2 h0')).1
  refine ⟨hI3, ⟨_, rfl, tokCell tr, _, _, rfl, hnew3, rfl, rfl, rfl, ?_, Or.inr ⟨rfl, rfl, hnp⟩⟩,
    by rw [newLoan_snd]; exact unpinned_newLoan hm2 hI2.refs (fun q hq => by cases hq; exact hl2lt), rfl⟩
  intro d hd
  rw [newLoan_snd, chainOf_newLoan_self hm2.loans hm2.loans_fresh (fun q hq => by cases hq; exact hl2lt)]
    at hd
  rcases List.mem_cons.mp hd with rfl | hd
  · refine ⟨_, hnew3, rfl, Or.inr hnp, ?_⟩
    intro q rq hq hrq hkq pos hr
    simp only [Option.some.injEq] at hq; subst hq
    rw [newLoan_keep hm2 h0', Option.some.injEq] at hrq; subst hrq
    exact absurd (RefAt_newLoan.mp hr) (hfree ⟨_, h0', hkq⟩ pos)
  · have hch3 : ChainOK env fr ext (Sem.newLoan M2 k (tokCell tr) (some l0)).1 S l0 :=
      hch2.keep hm2.loans (fun d hd => by obtain ⟨rd, hrd, -⟩ := hch2 d hd; rw [newLoan_keep hm2 hrd, hrd])
        (fun e _ re q _ _ _ pos hr => RefAt_newLoan.mp hr)
    exact hch3.mono hsub d (by rw [chainOf_newLoan hm2.loans hm2.loans_fresh hl2lt]; exact hd)

theorem heapop_borrow {stk live st m vs avs cs} {b : Builtin} (hb : b = .borrow ∨ b = .borrowMut)
    (hI : Inv env ext stk live st fr m) (hU : Unpinned env stk fr live st m vs)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig b).params.length)
    (hcs : argContribs env.adts (builtinSig b) avs = some cs) (hokc : instOK (builtinSig b) cs = true) :
    Safe (builtinStep m b vs) fun r => Inv env ext stk live st fr r.1 ∧
      ValOK env fr ext r.1 ({ ty := (builtinSig b).result, env := instOf (builtinSig b) cs } : AV).set
        (builtinSig b).result r.2 ∧
      Unpinned env stk fr live st r.1 [r.2] ∧ r.2.toks = [] := by
  rcases hb with rfl | rfl
  all_goals
    obtain ⟨a0, a1, rfl⟩ : ∃ a0 a1, avs = [a0, a1] := by
      match avs, hl with
      | [a0, a1], _ => exact ⟨a0, a1, rfl⟩
    obtain ⟨rv, pv, rfl, h0, h1⟩ := All2_two hvs
    have e0 := (argContribs_mem hcs (i := 0) (by simp [builtinSig]) (by simp)).1
    have e1 := (argContribs_mem hcs (i := 1) (by simp [builtinSig]) (by simp)).1
    simp only [builtinSig, List.getElem_cons_succ, List.getElem_cons_zero] at e0 e1
    obtain ⟨ra, rfl⟩ := ArgOK_raw (ValOK_base (by rw [← e0]; rfl) h0)
    obtain ⟨lt, a, l0, hty, rfl, hlv⟩ := ValOK_ref_pt e1 h1
    obtain ⟨inv, hin⟩ := (argContribs_mem hcs (i := 1) (by simp [builtinSig]) (by simp)).2 (.v 0) lt
      (by simp only [List.getElem_cons_succ, List.getElem_cons_zero, hty]; simp [builtinSig, Ty.lts, Leaf.lts, Pointee.lts])
    have hsub := fun L (hL : L ∈ a1.set lt) => baseSet_sub_inst hokc (a := 0) (by simp [builtinSig]) (by decide) L
        (contrib_sub_baseSet hokc hin (by simp [builtinSig]) L hL)
    simp only [builtinStep]
    refine Safe.bind (heap_access hI hU hlv (by simp)) ?_
    rintro ⟨a', l', h, tr⟩ ⟨hx, r0, t, h0, hk0, hadr, hv0, hch, hK, hc, htr, htk, hnK, hlt, hlh, hI2⟩
    simp only [Prod.mk.injEq] at hx
    obtain ⟨e1, e2, e3, -⟩ := hx
    subst e1 e2 e3
    have hmut : r0.kind = .mut → l' ∈ mutLoans m [.lf (.raw ra), .lf (.ref a' l')] := fun hm => by
      simp only [mutLoans, List.mem_filter, isMutB_iff]
      exact ⟨by simp [Val.loans], r0, h0, hm⟩
    exact borrow_finish hI hU h0 hk0 hadr hch hK hc htr (Or.inl htk) hnK hlt hlh hI2 hmut hsub

/-- `x := borrow(raw, p)` and `x := borrow_mut(raw, p)`. -/
theorem assign_heapborrow_sound (henv : EnvOK env) {x : Nat} {b : Builtin} (hb : b = .borrow ∨ b = .borrowMut)
    {os : List Operand} {st'}
    (hI : Inv env ext stk (lunion (lerase after x) (opsUses os)) st fr m) (hx : x < env.N)
    (hok : ∀ o ∈ os, opOK env.N o = true)
    (hc : checkAssign env st after x (.call (.builtin b) os) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.call (.builtin b) os))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨fname, sig, avs, st1, inst, slots, hcal, he, hinst, hb', ha⟩ := checkAssign_call hc
  obtain rfl := calleeSig_builtin hcal
  obtain ⟨hl, cs, hcs, hokc, rfl⟩ := instantiate_ok hinst
  rw [exec_assign]
  simp only [evalRv, bind_assoc]
  refine Safe.bind (evalOperands_sound hI (fun y hy => hy)
    (fun o ho y hy => by simp only [mem_lunion, mem_opsUses]; exact Or.inr ⟨o, ho, hy⟩) hok he) ?_
  rintro ⟨m1, vs⟩ ⟨hI1, hvs, -, -, -, -, -, hU, -⟩
  refine Safe.bind (heapop_borrow hb hI1 hU hvs hl hcs hokc) ?_
  rintro ⟨m3, v⟩ ⟨hI3, hv, hU3, htoks⟩
  have hv' := buildSlots_part hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hv
  refine Safe.bind (storeLocal_sound hI3 hx (by rw [buildSlots_len hb']; exact Nat.le_refl _) ha (extra := []) rfl hv'
    (buildSlots_partW hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi)
      (av := ({ ty := (builtinSig b).result, env := instOf (builtinSig b) cs } : AV))
      (by rcases hb with rfl | rfl <;> exact ValW.of_basePt))
    (buildSlots_partB hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi)
      (av := ({ ty := (builtinSig b).result, env := instOf (builtinSig b) cs } : AV))
      (by rcases hb with rfl | rfl <;> exact ValB.of_basePt))
    (by simp only at htoks ⊢; rw [htoks]; exact Flight.nil) hU3
    (buildSlots_tgt hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (av := ({ ty := (builtinSig b).result, env := instOf (builtinSig b) cs } : AV))
      fun _ _ _ _ _ hrl => by rcases hb with rfl | rfl <;> simp [builtinSig, RefLeaf] at hrl)
    (buildSlots_tgtEdge hb' (List.mem_singleton_self _)
      (av := ({ ty := (builtinSig b).result, env := instOf (builtinSig b) cs } : AV))
      fun _ _ _ hl => by
        obtain ⟨_, _, _, _, _, hrl, -⟩ := hl
        rcases hb with rfl | rfl <;> simp [builtinSig, RefLeaf] at hrl)) ?_
  rintro m4 ⟨hI4, -⟩
  exact ⟨rfl, rfl, hI4 after (fun y hy hxy => by simp [hy, hxy])⟩

end Borrowck.Proof

