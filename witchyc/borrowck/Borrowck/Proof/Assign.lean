import Borrowck.Proof.Store

/-! Assignments: `x := rv` for a use, a borrow of a place of a local, or a record. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-- Every local's declared type is in the fragment. -/
def EnvOK (env : Env) : Prop :=
  ∀ x, x < env.N → tyOK env.adts (env.local x).nslots (env.local x).ty = true

theorem ltOK_getD {ns : Nat} {args : List Lt} (h : ∀ lt ∈ args, ltOK ns lt = true) (i : Nat) :
    ltOK ns (args.getD i .static) = true := by
  rw [List.getD_eq_getElem?_getD]
  cases hi : args[i]? with
  | none => rfl
  | some lt => exact h lt (List.mem_of_getElem? hi)

theorem tyOK_lts {adts ns} {t : Ty} (h : tyOK adts ns t = true) : ∀ lt ∈ t.lts, ltOK ns lt = true := by
  cases t with
  | leaf l =>
    cases l with
    | base b => simp [Ty.lts, Leaf.lts]
    | ref k l p =>
      simp only [tyOK, leafOK, Bool.and_eq_true] at h
      simp [Ty.lts, Leaf.lts, ptOK_lts h.2, h.1]
  | adt a as =>
    simp only [tyOK, Bool.and_eq_true, List.all_eq_true] at h
    exact h.1

theorem fieldTy_lts {adts ns np} {f : Leaf} {args : List Lt} (hf : leafOK adts np f = true)
    (ha : ∀ lt ∈ args, ltOK ns lt = true) : ∀ lt ∈ (Ty.leaf (f.subst args)).lts, ltOK ns lt = true := by
  cases f with
  | base b => simp [Leaf.subst, Ty.lts, Leaf.lts]
  | ref k l p =>
    simp only [leafOK, Bool.and_eq_true] at hf
    have hp : (p.subst args).lts = [] := by
      cases p with
      | base b => rfl
      | adt a as =>
        simp only [ptOK, Bool.and_eq_true, List.isEmpty_iff] at hf
        simp [Pointee.subst, Pointee.lts, hf.2.1]
    simp only [Leaf.subst, Ty.lts, Leaf.lts, hp, List.mem_singleton]
    rintro lt rfl
    cases l with
    | static => rfl
    | v i => exact ltOK_getD ha i

/-- The destination of a successful build has every part's type equal up to lifetimes. -/
theorem buildSlots_erase {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) :
    ∀ dty av, (dty, av) ∈ parts → dty.erase = av.ty.erase := by
  intro dty av hp
  unfold buildSlots at hb
  split at hb
  · simp at hb
  · rename_i css hcss
    obtain ⟨cs, hcs, -⟩ := mapM_some_mem hcss _ hp
    simp only [contribs] at hcs
    cases ht : transfer dty av.ty with
    | none => simp [ht] at hcs
    | some pairs =>
      unfold transfer at ht
      split at ht
      · assumption
      · simp at ht

theorem buildSlots_len {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) : slots.length = nslots := by
  unfold buildSlots at hb
  split at hb
  · simp at hb
  · dsimp only at hb
    split at hb
    · simp only [ex_pure_ok] at hb; subst hb; exact slotsOf_length _ _
    · split at hb <;> simp at hb

/-! Several operands. -/

theorem evalOperands_sound {stk live} :
    ∀ {os : List Operand} {L st avs st1 m}, Inv env ext stk L st fr m → (∀ y ∈ live, y ∈ L) →
    (∀ o ∈ os, ∀ y ∈ o.uses, y ∈ live) → (∀ o ∈ os, opOK env.N o = true) →
    evalOperands env live st os = .ok (avs, st1) →
    Safe (Sem.evalOperands fr m os) fun r =>
      Inv env ext stk live st1 fr r.1 ∧
      All2 (fun (av : AV) v => ValOK env fr ext r.1 av.set av.ty v) avs r.2 ∧
      (∀ av ∈ avs, SitesIn av.set (Covd st live)) ∧ SameSlots st st1 ∧
      KeepFor env fr (Covd st live) m.loans r.1.loans ∧ r.1.toks = m.toks ∧
      TokMove (allLa fr stk) m r.1 (r.2.flatMap Val.toks)
  | [], L, st, avs, st1, m, hI, hl, hu, hok, hc => by
    simp only [evalOperands, ex_pure_ok, Prod.mk.injEq] at hc
    obtain ⟨rfl, rfl⟩ := hc
    exact ⟨hI.anti hl, .nil, by simp, SameSlots.refl _, KeepFor.refl, rfl, TokMove.nil⟩
  | o :: os, L, st, avs, st1, m, hI, hl, hu, hok, hc => by
    simp only [evalOperands] at hc
    exsimp at hc
    obtain ⟨⟨av, st2⟩, h1, ⟨avs', st3⟩, h2, rfl, rfl⟩ := hc
    simp only [Sem.evalOperands]
    refine Safe.bind (evalOperand_sound hI hl (hu o (by simp)) (hok o (by simp)) h1) ?_
    rintro ⟨m1, v⟩ ⟨hI1, hv1, hs1, hsame1, hk1, ht1, hmv1⟩
    refine Safe.bind (evalOperands_sound hI1 (fun y hy => hy) (fun o' ho' => hu o' (by simp [ho']))
      (fun o' ho' => hok o' (by simp [ho'])) h2) ?_
    rintro ⟨m2, vs⟩ ⟨hI2, hvs, hs2, hsame2, hk2, ht2, hmv2⟩
    refine ⟨hI2, .cons ?_ hvs, ?_, hsame1.trans hsame2, ?_, ht2.trans ht1, ?_⟩
    · exact ValOK_keep hk2 (fun lt n hn => (hs1 lt n hn).same hsame1) hv1 (TokKeep.of_eq ht2)
    · intro av' hav'
      rcases List.mem_cons.mp hav' with rfl | hav'
      · exact hs1
      · intro lt n hn
        have := hs2 av' hav' lt n hn
        obtain ⟨y, hy, s, hsl, hn'⟩ := this
        exact ⟨y, hy, s, by rw [← hsame1]; exact hsl, hn'⟩
    · refine ⟨fun l r n pt hl0 ha hp hc hw => hk2.1 l r n pt (hk1.1 l r n pt hl0 ha hp hc hw) ha hp (hc.same hsame1) hw,
        fun l r hl0 ha hp hn => hk2.2 l r (hk1.2 l r hl0 ha hp hn) ha hp hn⟩
    · simp only [List.flatMap_cons]; exact hmv1.append hmv2


theorem All2_iff {α β} {R : α → β → Prop} :
    ∀ {as : List α} {bs : List β}, All2 R as bs ↔
      ∃ h : as.length = bs.length, ∀ i (hi : i < as.length), R as[i] bs[i]
  | [], [] => by simp [All2.nil]
  | [], _ :: _ => ⟨(fun h => nomatch h), (fun ⟨h, _⟩ => by simp at h)⟩
  | _ :: _, [] => ⟨(fun h => nomatch h), (fun ⟨h, _⟩ => by simp at h)⟩
  | a :: as, b :: bs => by
    constructor
    · rintro (_ | ⟨hr, hs⟩)
      obtain ⟨hl, hall⟩ := All2_iff.mp hs
      refine ⟨by simp [hl], fun i hi => ?_⟩
      cases i with
      | zero => exact hr
      | succ i => exact hall i (by simpa using hi)
    · rintro ⟨hl, hall⟩
      exact .cons (hall 0 (by simp)) (All2_iff.mpr ⟨by simpa using hl, fun i hi => hall (i + 1) (by simpa using hi)⟩)

theorem mem_opsUses {y : Nat} : ∀ {os : List Operand}, y ∈ opsUses os ↔ ∃ o ∈ os, y ∈ o.uses
  | [] => by simp [opsUses]
  | o :: os => by simp [opsUses, mem_opsUses]

theorem evalOperands_len {live} : ∀ {os : List Operand} {st avs st1},
    evalOperands env live st os = .ok (avs, st1) → avs.length = os.length
  | [], st, avs, st1, h => by
    simp only [evalOperands, ex_pure_ok, Prod.mk.injEq] at h; obtain ⟨rfl, -⟩ := h; rfl
  | o :: os, st, avs, st1, h => by
    simp only [evalOperands] at h
    exsimp at h
    obtain ⟨⟨av, st2⟩, -, ⟨avs', st3⟩, h2, rfl, -⟩ := h
    simp [evalOperands_len h2]

theorem mapM_asLeaf {α} {Q : α → LV → Prop} :
    ∀ {ts : List α} {vs : List Val}, All2 (fun t v => ∃ lv, v = .lf lv ∧ Q t lv) ts vs →
      ∃ lvs, vs.mapM asLeaf = .ok lvs ∧ All2 Q ts lvs
  | [], [], .nil => ⟨[], rfl, .nil⟩
  | t :: ts, v :: vs, .cons ⟨lv, hv, hq⟩ hs => by
    obtain ⟨lvs, h1, h2⟩ := mapM_asLeaf hs
    subst hv
    refine ⟨lv :: lvs, ?_, .cons hq h2⟩
    rw [List.mapM_cons, h1]; rfl

theorem newLoan_fst (m : Mem) (k : RK) (a : Addr) (p : Option Nat) :
    (Sem.newLoan m k a p).1 =
      { m with
        loans := upd m.loans m.nextL (some ({ kind := k, addr := a, parent := p, active := true } : LoanR))
        nextL := m.nextL + 1 } := rfl
theorem newLoan_snd (m : Mem) (k : RK) (a : Addr) (p : Option Nat) : (Sem.newLoan m k a p).2 = m.nextL := rfl

/-- After a revocation for an access of kind `w`, an active loan on an overlapping place is
shared, and `w` was a read. -/
theorem revoke_then_disj {m : Mem} {a : Addr} {w : Bool} {i r}
    (h : (revoke m none a w).loans i = some r) (hact : r.active = true) (hov : r.addr.overlap a = true) :
    w = false ∧ r.kind = .shr := by
  rw [revoke_loans] at h
  cases h0 : m.loans i with
  | none => simp [h0] at h
  | some r0 =>
    simp only [h0, Option.map_some, Option.some.injEq] at h
    split at h
    · subst h; simp at hact
    · rename_i hrv
      subst h
      simp only [revokes, hact, hov, Bool.true_and, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq,
        Bool.not_eq_true', List.contains_nil, Bool.not_false, and_true] at hrv
      constructor
      · cases w <;> simp_all
      · cases hk : r0.kind <;> simp_all

theorem validLoan_active {m : Mem} {l r} (h : m.loans l = some r) (hv : validLoan m l = true) :
    r.active = true := by
  have := List.all_eq_true.mp hv l (mem_chainOf_self m l)
  simpa [loanActive, h] using this

section newLoan
variable {m : Mem} {k : RK} {a : Addr} {p : Option Nat}

theorem newLoan_old (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none) {l : Nat} (hl : l < m.nextL) :
    (Sem.newLoan m k a p).1.loans l = m.loans l := by
  simp only [newLoan_fst]; exact upd_other _ _ (by omega)

theorem newLoan_none (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none) {l : Nat} (hl : m.nextL < l) :
    (Sem.newLoan m k a p).1.loans l = none := by
  simp only [newLoan_fst]; rw [upd_other _ _ (by omega)]; exact hfresh l (by omega)

theorem newLoan_lt (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none) {l r}
    (h : m.loans l = some r) : l < m.nextL := by
  false_or_by_contra
  rw [hfresh l (by omega)] at h; cases h

theorem chain_newLoan (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none) :
    ∀ n l, l < m.nextL → chain (Sem.newLoan m k a p).1 n l = chain m n l
  | 0, _, _ => rfl
  | n + 1, l, hl => by
    simp only [chain, newLoan_old hfresh hl]
    cases h : m.loans l with
    | none => rfl
    | some r =>
      cases hq : r.parent with
      | none => simp [hq]
      | some q =>
        have := ht.parentLt l r q h hq
        simp only [hq, chain_newLoan ht hfresh n q (by omega)]

theorem chainOf_newLoan (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none) {l : Nat}
    (hl : l < m.nextL) : chainOf (Sem.newLoan m k a p).1 l = chainOf m l :=
  chain_newLoan ht hfresh _ _ hl

theorem validLoan_newLoan (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none) {l : Nat}
    (hl : l < m.nextL) : validLoan (Sem.newLoan m k a p).1 l = validLoan m l := by
  simp only [validLoan, chainOf_newLoan ht hfresh hl]
  have : ∀ x ∈ chainOf m l, loanActive (Sem.newLoan m k a p).1 x = loanActive m x := by
    intro x hx
    have := chain_le ht.parentLt _ _ x hx
    simp only [loanActive, newLoan_old hfresh (show x < m.nextL by omega)]
  rw [Bool.eq_iff_iff, List.all_eq_true, List.all_eq_true]
  exact ⟨fun h x hx => (this x hx) ▸ h x hx, fun h x hx => (this x hx).symm ▸ h x hx⟩

theorem chainOf_newLoan_self (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    (hp : ∀ q, p = some q → q < m.nextL) :
    chainOf (Sem.newLoan m k a p).1 m.nextL =
      m.nextL :: ancOf m p := by
  show chain _ (m.nextL + 1) m.nextL = _
  rw [chain, show (Sem.newLoan m k a p).1.loans m.nextL = some { kind := k, addr := a, parent := p, active := true }
    by simp [newLoan_fst]]
  cases p with
  | none => rfl
  | some q =>
    have hq := hp q rfl
    simp only [List.cons.injEq, true_and]
    rw [chain_newLoan ht hfresh _ _ hq, chain_fuel ht.parentLt _ _ hq]; rfl

/-- A new loan whose access revoked every valid conflicting loan off its parent's chain keeps
the loan table a forest. -/
theorem LoanTree.newLoan (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    (haid : a.aid < m.nextA)
    (hpar : ParentOK m m.nextL { kind := k, addr := a, parent := p, active := true })
    (hconf : ∀ j r, m.loans j = some r → validLoan m j = true → r.addr.overlap a = true →
      (k = .mut ∨ r.kind = .mut) → j ∈ ancOf m p) :
    LoanTree (Sem.newLoan m k a p).1 where
  wf := by
    intro l r h
    rcases Nat.lt_trichotomy l m.nextL with hl | rfl | hl
    · rw [newLoan_old hfresh hl] at h
      obtain ⟨h1, h2⟩ := ht.wf l r h
      refine ⟨h1, fun q hq => ?_⟩
      obtain ⟨hlt, rq, hrq, hk, hw⟩ := h2 q hq
      exact ⟨hlt, rq, by rw [newLoan_old hfresh (by omega)]; exact hrq, hk, hw⟩
    · simp only [newLoan_fst, upd_same, Option.some.injEq] at h; subst h
      refine ⟨haid, fun q hq => ?_⟩
      obtain ⟨hlt, rq, hrq, hk, hw⟩ := hpar q hq
      exact ⟨hlt, rq, by rw [newLoan_old hfresh hlt]; exact hrq, hk, hw⟩
    · rw [newLoan_none hfresh hl] at h; cases h
  tree := by
    have hp : ∀ q, p = some q → q < m.nextL := fun q hq => (hpar q hq).1
    have hlt : ∀ l r, (Sem.newLoan m k a p).1.loans l = some r → l ≤ m.nextL := by
      intro l r h
      false_or_by_contra
      rw [newLoan_none hfresh (by omega)] at h; cases h
    have hnew : (Sem.newLoan m k a p).1.loans m.nextL =
        some { kind := k, addr := a, parent := p, active := true } := by simp [newLoan_fst]
    intro i j ri rj hij hi hj vi vj hov hk
    have hi' := hlt i ri hi
    have hj' := hlt j rj hj
    rcases Nat.lt_or_eq_of_le hi' with hi'' | rfl
    · rcases Nat.lt_or_eq_of_le hj' with hj'' | rfl
      · rw [newLoan_old hfresh hi''] at hi
        rw [newLoan_old hfresh hj''] at hj
        rw [validLoan_newLoan ht hfresh hi''] at vi
        rw [validLoan_newLoan ht hfresh hj''] at vj
        rw [chainOf_newLoan ht hfresh hi'', chainOf_newLoan ht hfresh hj'']
        exact ht.tree i j ri rj hij hi hj vi vj hov hk
      · rw [hnew] at hj; cases hj
        rw [newLoan_old hfresh hi''] at hi
        rw [validLoan_newLoan ht hfresh hi''] at vi
        left
        rw [chainOf_newLoan_self ht hfresh hp]
        exact List.mem_cons_of_mem _ (hconf i ri hi vi hov (hk.symm))
    · rw [hnew] at hi; cases hi
      rcases Nat.lt_or_eq_of_le hj' with hj'' | rfl
      · rw [newLoan_old hfresh hj''] at hj
        rw [validLoan_newLoan ht hfresh hj''] at vj
        right
        rw [chainOf_newLoan_self ht hfresh hp]
        exact List.mem_cons_of_mem _ (hconf j rj hj vj (by rw [overlap_comm]; exact hov) hk)
      · exact absurd rfl hij

end newLoan

/-- A new loan, after the revocation its access made, keeps the memory facts. -/
theorem MemOK.newLoan {m : Mem} (hm : MemOK env fr m) {k : RK} {a : Addr}
    (hdisj : ∀ i r, m.loans i = some r → r.active = true → r.addr.overlap a = true →
      k = .shr ∧ r.kind = .shr)
    (haid : a.aid < m.nextA)
    (htgt : ∀ z (hz : z < fr.la.length), a.aid = fr.la[z] → ∃ pi pt v, a.idx = 0 ∧
      placeInfo env.adts env.locals { root := z, pf := a.fld } = some pi ∧
      pi.ty.toPointee = some pt ∧ ptOK env.adts pt = true ∧ cellAt m a = some v ∧ PtVal env.adts pt v) :
    MemOK env fr (Sem.newLoan m k a none).1 where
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
    refine hm.loans.newLoan hm.loans_fresh haid (fun q hq => by cases hq) ?_
    intro j r hj vj hov hk
    obtain ⟨h1, h2⟩ := hdisj j r hj (validLoan_active hj vj) hov
    rw [h1, h2] at hk; simp at hk
  targets := by
    intro l r h hact hroot z hz hza
    simp only [newLoan_fst] at h
    by_cases hl : l = m.nextL
    · subst hl; simp at h; subst h
      exact htgt z hz hza
    · rw [upd_other _ _ hl] at h
      exact hm.targets l r h hact hroot z hz hza

theorem newLoan_keep {m : Mem} (hm : MemOK env fr m) {k a l r} (hl : m.loans l = some r) :
    (Sem.newLoan m k a none).1.loans l = some r := by
  simp only [newLoan_fst]
  have : l ≠ m.nextL := by
    intro h; subst h; rw [hm.loans_fresh _ (Nat.le_refl _)] at hl; cases hl
  rw [upd_other _ _ this]; exact hl

theorem Frozen.newLoan {stk : List SFrame} {m : Mem} (hlas : (allLa fr stk).Nodup) (hm : MemOK env fr m)
    {k a} (ha : a.aid ∈ fr.la) : Frozen (keepLa stk) m (Sem.newLoan m k a none).1 := by
  refine Frozen.local hlas (Nat.le_refl _) (fun _ _ => rfl) (fun l r h _ _ _ => newLoan_keep hm h) ?_
    (fun t r h ha => ⟨r, h, ha, rfl⟩)
  intro l r h hact _ hn
  simp only [newLoan_fst] at h
  by_cases hl : l = m.nextL
  · subst hl; simp at h; subst h; exact absurd ha hn
  · rw [upd_other _ _ hl] at h; exact h

theorem keepFor_newLoan {C : Nat → Prop} {m : Mem} (hm : MemOK env fr m) {k a} :
    KeepFor env fr C m.loans (Sem.newLoan m k a none).1.loans :=
  ⟨fun l r n pt hl _ _ _ _ => newLoan_keep hm hl, fun l r hl _ _ _ => newLoan_keep hm hl⟩

end Borrowck.Proof
