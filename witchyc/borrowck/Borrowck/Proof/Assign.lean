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
      simp only [tyOK, leafOK, Bool.and_eq_true, List.all_eq_true] at h
      simp only [Ty.lts, Leaf.lts, List.mem_cons]
      rintro lt (rfl | hlt)
      · exact h.1.1
      · exact h.1.2 lt hlt
  | adt a as =>
    simp only [tyOK, Bool.and_eq_true, List.all_eq_true] at h
    exact h.1

theorem fieldTy_lts {adts ns np} {f : Leaf} {args : List Lt} (hf : leafOK adts np f = true)
    (ha : ∀ lt ∈ args, ltOK ns lt = true) : ∀ lt ∈ (Ty.leaf (f.subst args)).lts, ltOK ns lt = true := by
  cases f with
  | base b => simp [Leaf.subst, Ty.lts, Leaf.lts]
  | ref k l p =>
    have hsub : ∀ l : Lt, ltOK ns (l.subst args) = true := fun l => by
      cases l with
      | static => rfl
      | v i => exact ltOK_getD ha i
    simp only [Leaf.subst, Ty.lts, Leaf.lts, List.mem_cons]
    rintro lt (rfl | hlt)
    · exact hsub l
    · cases p with
      | base b => simp [Pointee.subst, Pointee.lts] at hlt
      | adt a as =>
        simp only [Pointee.subst, Pointee.lts, List.mem_map] at hlt
        obtain ⟨l', -, rfl⟩ := hlt
        exact hsub l'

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

/-- The target loans of a value stored at a type equal up to lifetimes to its own. -/
theorem buildSlots_tgtEdge {what dst nslots parts slots}
    (hb : buildSlots env what dst nslots parts = .ok slots) {dty av}
    (hp : (dty, av) ∈ parts) {m : Mem} {v : Val} {vs : List Val}
    (h : ∀ p ∈ mutLoans m vs, NoEdge m (TgtLoan env.adts m av.ty v) p) :
    ∀ p ∈ mutLoans m vs, NoEdge m (TgtLoan env.adts m dty v) p :=
  fun p hp' => (h p hp').mono fun _ hl => TgtLoan_transfer hl (buildSlots_erase hb _ _ hp)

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

theorem MutL.deact {m m' : Mem} (hd : Deact m.loans m'.loans) {p} (h : MutL m p) : MutL m' p := by
  obtain ⟨r, h1, h2⟩ := h
  obtain ⟨r', h', hk⟩ := hd.kind h1
  exact ⟨r', h', hk.trans h2⟩

theorem mutLoans_deact {m m' : Mem} (hd : Deact m.loans m'.loans) (vs : List Val) :
    mutLoans m' vs = mutLoans m vs := by
  have : isMutB m' = isMutB m := by
    funext q; apply Bool.eq_iff_iff.mpr; rw [isMutB_iff, isMutB_iff]
    exact ⟨MutL.of_deact hd, MutL.deact hd⟩
  simp only [mutLoans, this]

theorem mem_mutLoans_cons {m : Mem} {v : Val} {vs : List Val} {p : Nat} :
    p ∈ mutLoans m (v :: vs) ↔ p ∈ mutLoans m [v] ∨ p ∈ mutLoans m vs := by
  simp [mutLoans, List.mem_filter, or_and_right]

theorem NoEdge.undeact {m m' : Mem} {C : Nat → Prop} {p} (h : NoEdge m' C p) (hd : Deact m.loans m'.loans) :
    NoEdge m C p := by
  intro l hl e he re hre
  rw [← chainOf_deact hd] at he
  obtain ⟨re', h'⟩ := hd.2 e re hre
  obtain ⟨r0, h0, -, -, hp, -⟩ := hd.1 e re' h'
  rw [hre] at h0; cases h0
  rw [← hp]; exact h l hl e he re' h'

/-- Sequencing two evaluations: the first value stays unpinned across the second. -/
theorem Unpinned.cons {stk live st2 st3 m1 m2 v1 vs}
    (U1 : Unpinned env stk fr live st2 m1 [v1]) (U2 : Unpinned env stk fr live st3 m2 vs)
    (M2 : OpMore env ext stk fr st2 live m1 st3 m2 vs)
    (hk2 : ∀ pos p, MutL m1 p → RefAt m2 pos p → RefAt m1 pos p)
    (hc1 : ∀ l ∈ v1.loans, ∃ W : Loan → Prop, (∀ n, W (.site n) → Covd st2 live n) ∧ ChainOK env fr ext m1 W l) :
    Unpinned env stk fr live st3 m2 (v1 :: vs) := by
  have ht := mutLoans_deact M2.deact [v1]
  have h1 : ∀ p, p ∈ mutLoans m2 [v1] → p ∈ mutLoans m1 [v1] := fun p hp => by rwa [ht] at hp
  have hcons : ∀ l, l ∈ (v1 :: vs).flatMap Val.loans ↔ l ∈ v1.loans ∨ l ∈ vs.flatMap Val.loans := by
    intro l; simp
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · have : mutLoans m2 (v1 :: vs) = mutLoans m2 [v1] ++ mutLoans m2 vs := by
      simp [mutLoans, List.filter_append]
    rw [this, List.nodup_append]
    refine ⟨by rw [ht]; exact U1.nodup, U2.nodup, fun p hp q hq hpq => ?_⟩
    subst hpq
    obtain ⟨pos, hr⟩ := M2.src p hq
    exact U1.free p (h1 p hp) pos hr
  · intro p hp pos hr
    rcases mem_mutLoans_cons.mp hp with hp | hp
    · have hp1 := h1 p hp
      have hm : MutL m1 p := isMutB_iff.mp (List.mem_filter.mp hp1).2
      exact U1.free p hp1 pos (hk2 pos p hm hr)
    · exact U2.free p hp pos hr
  · intro p hp l hl
    rcases mem_mutLoans_cons.mp hp with hp | hp
    · rcases (hcons l).mp hl with hl | hl
      · exact (U1.self p (h1 p hp)).deact M2.deact l (by simpa using hl)
      · exact (U1.held p (h1 p hp)).deact M2.deact l (M2.orig l hl)
    · rcases (hcons l).mp hl with hl | hl
      · obtain ⟨W, hW, hc⟩ := hc1 l hl
        exact (M2.pins p hp W l hW hc).deact M2.deact l rfl
      · exact U2.self p hp l hl
  · intro p hp l hl
    rcases mem_mutLoans_cons.mp hp with hp | hp
    · exact (U1.held p (h1 p hp)).deact M2.deact l (M2.back l hl)
    · exact U2.held p hp l hl
  · intro F hF p hp l hl
    rcases mem_mutLoans_cons.mp hp with hp | hp
    · exact (U1.outer F hF p (h1 p hp)).deact M2.deact l (M2.oback F hF l hl)
    · exact U2.outer F hF p hp l hl
  · intro p hp hk
    rcases mem_mutLoans_cons.mp hp with hp | hp
    · exact U1.heap p (h1 p hp) (hk.deact M2.deact)
    · exact U2.heap p hp hk

theorem OpMore.cons {stk live st st2 st3 m m1 m2 v1 vs}
    (M1 : OpMore env ext stk fr st live m st2 m1 [v1]) (M2 : OpMore env ext stk fr st2 live m1 st3 m2 vs)
    (hm : LoanTree m) (hk1 : KeepFor env fr ext (Covd st live) m m1) (hsame : SameSlots st st2) :
    OpMore env ext stk fr st live m st3 m2 (v1 :: vs) := by
  have ht := mutLoans_deact M2.deact [v1]
  refine ⟨M1.deact.trans M2.deact, fun l hl => ?_, fun l h => M1.back l (M2.back l h),
    fun F hF l h => M1.oback F hF l (M2.oback F hF l h), fun p hp => ?_, fun p hp W l hW hc => ?_⟩
  · simp only [List.flatMap_cons, List.mem_append] at hl
    rcases hl with hl | hl
    · exact M1.orig l (by simpa using hl)
    · exact M1.back l (M2.orig l hl)
  · rcases mem_mutLoans_cons.mp hp with hp | hp
    · exact M1.src p (by rwa [ht] at hp)
    · obtain ⟨pos, hr⟩ := M2.src p hp
      have hm1 : MutL m1 p := MutL.of_deact M2.deact (isMutB_iff.mp (List.mem_filter.mp hp).2)
      have hm0 : MutL m p := MutL.of_deact M1.deact hm1
      exact ⟨pos, hk1.2.1 pos p hm0 hr⟩
  · rcases mem_mutLoans_cons.mp hp with hp | hp
    · exact M1.pins p (by rwa [ht] at hp) W l hW hc
    · have hc1 : ChainOK env fr ext m1 W l :=
        hc.keep hm (hk1.1 W hW l hc) fun _ _ _ p _ _ hmp pos hr => hk1.2.1 pos p hmp hr
      exact (M2.pins p hp W l (fun n hn => (hW n hn).same hsame) hc1).undeact M1.deact

theorem evalOperand_init {st live o av st1} (h : Borrowck.evalOperand env st live o = .ok (av, st1)) :
    ∀ y, (getH st1 y).init = .yes → (getH st y).init = .yes := by
  cases o with
  | const n => obtain ⟨-, rfl⟩ := evalOperand_const h; exact fun _ h => h
  | copy p => obtain ⟨-, -, -, -, -, -, rfl⟩ := evalOperand_copy h; exact fun _ h => h
  | move x =>
    obtain ⟨-, -, -, rfl⟩ := evalOperand_move h
    intro y hy
    by_cases hyx : y = x
    · subst hyx
      by_cases hxs : y < st.length
      · rw [getH_setH_same hxs] at hy; cases hy
      · rw [show setH st y { getH st y with init := .no } = st from
          List.set_eq_of_length_le (Nat.le_of_not_lt hxs)] at hy
        exact hy
    · rwa [getH_setH_other hyx] at hy

theorem evalOperands_sound {stk live} :
    ∀ {os : List Operand} {L st avs st1 m}, Inv env ext stk L st fr m → (∀ y ∈ live, y ∈ L) →
    (∀ o ∈ os, ∀ y ∈ o.uses, y ∈ live) → (∀ o ∈ os, opOK env.adts env.locals env.N o = true) →
    evalOperands env live st os = .ok (avs, st1) →
    Safe (Sem.evalOperands fr m os) fun r =>
      Inv env ext stk live st1 fr r.1 ∧
      All2 (fun (av : AV) v => ValOK env fr ext r.1 av.set av.ty v) avs r.2 ∧
      (∀ av ∈ avs, SitesIn av.set (Covd st live)) ∧ SameSlots st st1 ∧
      KeepFor env fr ext (Covd st live) m r.1 ∧ r.1.toks = m.toks ∧
      TokMove (allLa fr stk) m r.1 (r.2.flatMap Val.toks) ∧ Unpinned env stk fr live st1 r.1 r.2 ∧
      OpMore env ext stk fr st live m st1 r.1 r.2 ∧
      (∀ y, (getH st1 y).init = .yes → (getH st y).init = .yes) ∧
      All2 (fun (av : AV) v => ValW (⟨env, ext, live, st1, fr⟩ :: stk) r.1 env fr ext av.set av.ty v) avs r.2 ∧
      All2 (fun (av : AV) v => TgtOK env fr ext r.1 av.set av.ty v) avs r.2 ∧
      (∀ p ∈ mutLoans r.1 r.2, All2 (fun (av : AV) v => NoEdge r.1 (TgtLoan env.adts r.1 av.ty v) p) avs r.2) ∧
      All2 (fun (av : AV) v => ∀ l, TgtLoan env.adts r.1 av.ty v l → HeldIn env live st fr m l) avs r.2 ∧
      (∀ l r', r.1.loans l = some r' → r'.active = true → cellAt r.1 r'.addr = cellAt m r'.addr) ∧
      All2 (fun (av : AV) v => ValB (⟨env, ext, live, st1, fr⟩ :: stk) r.1 env fr ext av.set av.ty v) avs r.2 ∧
      (∀ F ∈ (⟨env, ext, live, st1, fr⟩ :: stk : List SFrame), ∀ y, y < F.env.N → y ∈ F.live →
        (getH F.st y).init = .yes → cellAt r.1 (F.fr.addr y none) = cellAt m (F.fr.addr y none))
  | [], L, st, avs, st1, m, hI, hl, hu, hok, hc => by
    simp only [evalOperands, ex_pure_ok, Prod.mk.injEq] at hc
    obtain ⟨rfl, rfl⟩ := hc
    exact ⟨hI.anti hl, .nil, by simp, SameSlots.refl _, KeepFor.refl, rfl, TokMove.nil,
      Unpinned.nil (by simp [mutLoans]), OpMore.none (Deact.refl _) (by simp) (fun _ h => h)
        (fun _ _ _ h => h), fun _ h => h, .nil, .nil, fun _ _ => .nil, .nil, fun _ _ _ _ => rfl, .nil,
        fun _ _ _ _ _ _ => rfl⟩
  | o :: os, L, st, avs, st1, m, hI, hl, hu, hok, hc => by
    simp only [evalOperands] at hc
    exsimp at hc
    obtain ⟨⟨av, st2⟩, h1, ⟨avs', st3⟩, h2, rfl, rfl⟩ := hc
    simp only [Sem.evalOperands]
    refine Safe.bind (evalOperand_sound hI hl (hu o (by simp)) (hok o (by simp)) h1) ?_
    rintro ⟨m1, v⟩ ⟨hI1, hv1, hs1, hsame1, hk1, ht1, hmv1, hun1, hmo1, hw1, hT1, hE1, hH1, hC1, hB1, hcl1⟩
    refine Safe.bind (evalOperands_sound hI1 (fun y hy => hy) (fun o' ho' => hu o' (by simp [ho']))
      (fun o' ho' => hok o' (by simp [ho'])) h2) ?_
    rintro ⟨m2, vs⟩ ⟨hI2, hvs, hs2, hsame2, hk2, ht2, hmv2, hun2, hmo2, hin2, hws, hTs, hEs, hHs, hCs, hBs, hcls⟩
    have hTb : ∀ ty l, TgtLoan env.adts m2 ty v l → TgtLoan env.adts m1 ty v l :=
      fun _ _ h => h.back hmo2.deact hCs
    have hS1 : SitesIn av.set (Covd st2 live) := fun lt n hn => (hs1 lt n hn).same hsame1
    refine ⟨hI2, .cons ?_ hvs, ?_, hsame1.trans hsame2,
      hk1.trans hI.mem.loans (hk2.weaken fun n h => h.same hsame1), ht2.trans ht1, ?_,
      hun1.cons hun2 hmo2 hk2.2.1 (fun l hl => ?_), hmo1.cons hmo2 hI.mem.loans hk1 hsame1,
      fun y hy => evalOperand_init h1 y (hin2 y hy),
      .cons (hw1.step (FramesLE.cons (fun _ h => h) hsame2 hin2) (ActLE.of_deact hmo2.deact)) hws,
      .cons (hT1.keep hI1.mem.loans hmo2.deact hk2 hS1 hCs (TokKeep.of_eq ht2)) hTs, fun p hp => by
        rcases mem_mutLoans_cons.mp hp with hp | hp
        · have hp1 : p ∈ mutLoans m1 [v] := by rwa [mutLoans_deact hmo2.deact] at hp
          refine .cons (((hE1 p hp1).deact hmo2.deact).mono fun l hl => hTb _ l hl) ?_
          exact hHs.imp fun _ _ h => ((hun1.held p hp1).deact hmo2.deact).mono fun l hl => h l hl
        · refine .cons (fun l hl => ?_) (hEs p hp)
          obtain ⟨b, as, a, l0, r, w, hleaf, hr, hact, hra, hw, hlw⟩ := hTb _ l hl
          obtain ⟨w', hw', hwok⟩ := hT1 b as a l0 r hleaf hr hact hra
          rw [hw, Option.some.injEq] at hw'; subst hw'
          obtain ⟨lt, hc⟩ := hwok.chain hlw
          exact (hmo2.pins p hp _ l (fun n hn => hS1 lt n hn) hc).deact hmo2.deact l rfl,
      .cons (fun l hl => hH1 l (hTb _ l hl)) (hHs.imp fun _ _ h l hl => hmo1.back l (h l hl)), fun l r' h1 h2 => by
        obtain ⟨r0, h0, -, ha0, -, hact0⟩ := hmo2.deact.1 l r' h1
        rw [hCs l r' h1 h2, ha0]; exact hC1 l r0 h0 (hact0 h2),
      .cons (hB1.step (FramesLE.cons (fun _ h => h) hsame2 hin2) (ActLE.of_deact hmo2.deact)
        (fun l _ _ => by rw [chainOf_deact hmo2.deact]) hcls) hBs,
      fun F hF y hy hyl hyi => (hcls F hF y hy hyl hyi).trans (by
        rcases List.mem_cons.mp hF with rfl | hF
        · exact hcl1 _ List.mem_cons_self y hy hyl (hin2 y hyi)
        · exact hcl1 F (List.mem_cons_of_mem _ hF) y hy hyl hyi)⟩
    · exact ValOK_keep hI1.mem.loans hk2 (fun lt n hn => (hs1 lt n hn).same hsame1) hv1 (TokKeep.of_eq ht2)
    · intro av' hav'
      rcases List.mem_cons.mp hav' with rfl | hav'
      · exact hs1
      · intro lt n hn
        have := hs2 av' hav' lt n hn
        obtain ⟨y, hy, s, hsl, hn'⟩ := this
        exact ⟨y, hy, s, by rw [← hsame1]; exact hsl, hn'⟩
    · simp only [List.flatMap_cons]; exact hmv1.append hmv2
    · obtain ⟨lt, hc⟩ := hv1.chain hl
      exact ⟨_, fun n hn => (hs1 lt n hn).same hsame1, hc⟩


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

theorem Pure.newLoan (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none) {q : Nat}
    (hq : q < m.nextL) (h : Pure m q) : Pure (Sem.newLoan m k a p).1 q := by
  intro e he re q' rq hre hpe hrq
  rw [chainOf_newLoan ht hfresh hq] at he
  have hle := chain_le ht.parentLt _ _ e he
  rw [newLoan_old hfresh (by omega)] at hre
  have := ht.parentLt e re q' hre hpe
  rw [newLoan_old hfresh (by omega)] at hrq
  exact h e he re q' rq hre hpe hrq

theorem overlap_of_aid_ne {a b : Addr} (h : a.aid ≠ b.aid) : a.overlap b = false := by
  simp [Addr.overlap, h]

/-- The parent's chain of a valid new loan is valid. -/
theorem validLoan_newLoan_parent (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    {q : Nat} (hq : q < m.nextL) (hv : validLoan (Sem.newLoan m k a (some q)).1 m.nextL = true) :
    validLoan m q = true := by
  have hc := chainOf_newLoan_self (k := k) (a := a) (p := some q) ht hfresh
    (fun q' h => by injection h with h; subst h; exact hq)
  rw [← validLoan_newLoan (k := k) (a := a) (p := some q) ht hfresh hq]
  simp only [validLoan] at hv ⊢
  rw [hc] at hv
  rw [chainOf_newLoan ht hfresh hq]
  simp only [ancOf, List.all_cons, Bool.and_eq_true] at hv
  exact hv.2

/-- A new loan inside its parent's target (or a root) makes no heap edge. -/
theorem HeapKid.of_newLoan (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    (hpar : ∀ q, p = some q → q < m.nextL ∧ ∃ rq, m.loans q = some rq ∧ Within a rq.addr) {q : Nat}
    (h : HeapKid (Sem.newLoan m k a p).1 q) : HeapKid m q := by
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
    obtain ⟨hq, rq', hrq', hwi⟩ := hpar q h2
    rw [newLoan_old hfresh hq, hrq'] at h3; cases h3
    exact absurd hwi hw

/-- A new loan whose access revoked every valid conflicting loan off its parent's chain keeps
the loan table a forest. -/
theorem LoanTree.newLoan (ht : LoanTree m) (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    (haid : a.aid < m.nextA)
    (hpar : ParentOK m m.nextL { kind := k, addr := a, parent := p, active := true })
    (hconf : ∀ j r, m.loans j = some r → validLoan m j = true → r.addr.overlap a = true →
      (k = .mut ∨ r.kind = .mut) → j ∈ ancOf m p)
    (hkid : ∀ q rq, p = some q → m.loans q = some rq → rq.kind = .mut → Within a rq.addr →
      ¬ HeapKid m q)
    (hnew : ∀ q rq, p = some q → m.loans q = some rq → rq.kind = .mut → ¬ Within a rq.addr →
      ∀ j rj, m.loans j = some rj → validLoan m j = true → q ∈ chainOf m j → j ≠ q →
        rj.addr.overlap rq.addr = false) :
    LoanTree (Sem.newLoan m k a p).1 where
  wf := by
    intro l r h
    rcases Nat.lt_trichotomy l m.nextL with hl | rfl | hl
    · rw [newLoan_old hfresh hl] at h
      obtain ⟨h1, h2⟩ := ht.wf l r h
      refine ⟨h1, fun q hq => ?_⟩
      obtain ⟨hlt, rq, hrq, hk, hw⟩ := h2 q hq
      exact ⟨hlt, rq, by rw [newLoan_old hfresh (by omega)]; exact hrq, hk,
        hw.imp_right fun h' => ⟨h'.1, h'.2.newLoan ht hfresh (by have := newLoan_lt hfresh h; omega)⟩⟩
    · simp only [newLoan_fst, upd_same, Option.some.injEq] at h; subst h
      refine ⟨haid, fun q hq => ?_⟩
      obtain ⟨hlt, rq, hrq, hk, hw⟩ := hpar q hq
      exact ⟨hlt, rq, by rw [newLoan_old hfresh hlt]; exact hrq, hk,
        hw.imp_right fun h' => ⟨h'.1, h'.2.newLoan ht hfresh hlt⟩⟩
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
  heap := by
    have hp : ∀ q, p = some q → q < m.nextL := fun q hq => (hpar q hq).1
    have hlt : ∀ l r, (Sem.newLoan m k a p).1.loans l = some r → l ≤ m.nextL := by
      intro l r h
      false_or_by_contra
      rw [newLoan_none hfresh (by omega)] at h; cases h
    have hnew' : (Sem.newLoan m k a p).1.loans m.nextL =
        some { kind := k, addr := a, parent := p, active := true } := by simp [newLoan_fst]
    intro q rq hq hk hkid' j rj hj vj hqj hne
    obtain ⟨d, rd, rq', h1, h2, h3, hw, hv⟩ := hkid'
    rw [hq] at h3; cases h3
    have hqd : q < d := by
      rcases Nat.lt_or_eq_of_le (hlt d rd h1) with hd | rfl
      · rw [newLoan_old hfresh hd] at h1; exact ht.parentLt d rd q h1 h2
      · rw [hnew'] at h1; cases h1; exact hp q h2
    have hqn : q < m.nextL := Nat.lt_of_lt_of_le hqd (hlt d rd h1)
    rw [newLoan_old hfresh hqn] at hq
    -- The old facts about `j`, when `j` is old.
    have hold : j < m.nextL → (j < m.nextL → HeapKid m q) → rj.addr.overlap rq.addr = false := by
      intro hj' hk'
      rw [newLoan_old hfresh hj'] at hj
      rw [validLoan_newLoan ht hfresh hj'] at vj
      rw [chainOf_newLoan ht hfresh hj'] at hqj
      exact ht.heap q rq hq hk (hk' hj') j rj hj vj hqj hne
    rcases Nat.lt_or_eq_of_le (hlt d rd h1) with hd | rfl
    · -- an old heap edge
      rw [newLoan_old hfresh hd] at h1
      rw [validLoan_newLoan ht hfresh hd] at hv
      have hK : HeapKid m q := ⟨d, rd, rq, h1, h2, hq, hw, hv⟩
      rcases Nat.lt_or_eq_of_le (hlt j rj hj) with hj' | rfl
      · exact hold hj' fun _ => hK
      · rw [hnew'] at hj; cases hj
        rw [chainOf_newLoan_self ht hfresh hp] at hqj
        rcases List.mem_cons.mp hqj with h | hqj
        · exact absurd h.symm hne
        cases hpp : p with
        | none => rw [hpp] at hqj; cases hqj
        | some p' =>
          rw [hpp] at hqj vj
          have hp' := hp p' hpp
          have vp := validLoan_newLoan_parent ht hfresh hp' vj
          obtain ⟨-, rp', hrp', -, hwp⟩ := hpar p' hpp
          rcases hwp with hwp | ⟨hne', hpure⟩
          · by_cases he : p' = q
            · subst he; rw [hrp'] at hq; cases hq
              exact absurd hK (hkid _ _ hpp hrp' hk hwp)
            · have := ht.heap q rq hq hk hK p' rp' hrp' vp hqj he
              cases hov : a.overlap rq.addr
              · rfl
              · rw [hwp.overlap hov] at this; cases this
          · have hwq := (chain_within ht hpure hrp' hqj hq).1
            exact overlap_of_aid_ne (by rw [← hwq.aid]; exact hne')
    · -- the new loan is the heap edge
      rw [hnew'] at h1; cases h1
      simp only at h2 hw
      rcases Nat.lt_or_eq_of_le (hlt j rj hj) with hj' | rfl
      · rw [newLoan_old hfresh hj'] at hj
        rw [validLoan_newLoan ht hfresh hj'] at vj
        rw [chainOf_newLoan ht hfresh hj'] at hqj
        exact hnew q rq h2 hq hk hw j rj hj vj hqj hne
      · rw [hnew'] at hj; cases hj
        obtain ⟨-, rq2, hrq2, -, hwq⟩ := hpar q h2
        rw [hrq2] at hq; cases hq
        rcases hwq with hwq | ⟨hne', -⟩
        · exact absurd hwq hw
        · exact overlap_of_aid_ne hne'


end newLoan

/-- A new loan that is a root or inside its parent's target keeps the heap edges' facts. -/
theorem HeapInv.newLoan {m : Mem} {k a p} (h : HeapInv m) (ht : LoanTree m)
    (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    (hnew : ∀ q rq, p = some q → m.loans q = some rq → Within a rq.addr) :
    HeapInv (Sem.newLoan m k a p).1 := by
  intro d rd q rq h1 h2 h3 hw hv hl
  rcases Nat.lt_trichotomy d m.nextL with hd | rfl | hd
  · rw [newLoan_old hfresh hd] at h1
    obtain ⟨hlt, -⟩ := (ht.wf d rd h1).2 q h2
    rw [newLoan_old hfresh (by omega)] at h3
    rw [validLoan_newLoan ht hfresh hd] at hv
    exact h d rd q rq h1 h2 h3 hw hv hl
  · simp only [newLoan_fst, upd_same, Option.some.injEq] at h1; subst h1
    rcases Nat.lt_trichotomy q m.nextL with hq | rfl | hq
    · rw [newLoan_old hfresh hq] at h3; exact absurd (hnew q rq h2 h3) hw
    · simp only [newLoan_fst, upd_same, Option.some.injEq] at h3; subst h3; exact absurd (Within.refl _) hw
    · rw [newLoan_none hfresh hq] at h3; cases h3
  · rw [newLoan_none hfresh hd] at h1; cases h1

/-- A new loan that is a root, inside its parent's target, or off `K` keeps every heap edge's
child off `K`. -/
theorem HeapAid.newLoan {K : List Nat} {m : Mem} {k a p} (h : HeapAid K m) (ht : LoanTree m)
    (hfresh : ∀ l, m.nextL ≤ l → m.loans l = none)
    (hnew : ∀ q rq, p = some q → m.loans q = some rq → ¬ Within a rq.addr → a.aid ∉ K) :
    HeapAid K (Sem.newLoan m k a p).1 := by
  intro d rd q rq h1 h2 h3 hw
  rcases Nat.lt_trichotomy d m.nextL with hd | rfl | hd
  · rw [newLoan_old hfresh hd] at h1
    obtain ⟨hlt, -⟩ := (ht.wf d rd h1).2 q h2
    rw [newLoan_old hfresh (by omega)] at h3
    exact h d rd q rq h1 h2 h3 hw
  · simp only [newLoan_fst, upd_same, Option.some.injEq] at h1; subst h1
    rcases Nat.lt_trichotomy q m.nextL with hq | rfl | hq
    · rw [newLoan_old hfresh hq] at h3; exact hnew q rq h2 h3 hw
    · simp only [newLoan_fst, upd_same, Option.some.injEq] at h3; subst h3; exact absurd (Within.refl _) hw
    · rw [newLoan_none hfresh hq] at h3; cases h3
  · rw [newLoan_none hfresh hd] at h1; cases h1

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
    refine hm.loans.newLoan (p := none) hm.loans_fresh haid (fun q hq => by cases hq) ?_
      (fun q rq hq => by cases hq) (fun q rq hq => by cases hq)
    intro j r hj vj hov hk
    obtain ⟨h1, h2⟩ := hdisj j r hj (validLoan_active hj vj) hov
    rw [h1, h2] at hk; simp at hk
  haid := hm.haid.newLoan hm.loans hm.loans_fresh fun q rq hq => by cases hq
  targets := by
    intro l r h hact hroot z hz hza
    simp only [newLoan_fst] at h
    by_cases hl : l = m.nextL
    · subst hl; simp at h; subst h
      exact htgt z hz hza
    · rw [upd_other _ _ hl] at h
      exact hm.targets l r h hact hroot z hz hza

theorem newLoan_keep {m : Mem} (hm : MemOK env fr m) {k a par l r} (hl : m.loans l = some r) :
    (Sem.newLoan m k a par).1.loans l = some r := by
  simp only [newLoan_fst]
  have : l ≠ m.nextL := by
    intro h; subst h; rw [hm.loans_fresh _ (Nat.le_refl _)] at hl; cases hl
  rw [upd_other _ _ this]; exact hl

theorem Frozen.newLoan {stk : List SFrame} {m : Mem} (hlas : (allLa fr stk).Nodup) (hm : MemOK env fr m)
    {k a} (ha : a.aid ∈ fr.la) : Frozen (keepLa stk) (fun _ => False) m (Sem.newLoan m k a none).1 where
  nextA := Nat.le_refl _
  allocs := fun _ _ => rfl
  loansNew := by
    intro l r h hact _ hn
    simp only [newLoan_fst] at h
    by_cases hl : l = m.nextL
    · subst hl; simp at h; subst h; exact absurd ha (nodup_append_disj hlas · |>.elim hn)
    · rw [upd_other _ _ hl] at h; exact h
  chains := fun l hK _ d hd => by obtain ⟨rd, hrd, -⟩ := hK d hd; rw [newLoan_keep hm hrd, hrd]
  pos := fun _ _ _ h => Or.inl h
  kinds := fun _ ⟨r, h1, h2⟩ => ⟨r, newLoan_keep hm h1, h2⟩
  haid := fun h => h.newLoan hm.loans hm.loans_fresh fun q rq hq => by cases hq
  toks := fun t r h ha => ⟨r, h, ha, rfl⟩

theorem keepFor_newLoan {C : Nat → Prop} {m : Mem} (hm : MemOK env fr m) {k a par} :
    KeepFor env fr ext C m (Sem.newLoan m k a par).1 :=
  ⟨fun _ _ l hc d hd => by obtain ⟨rd, hrd, -⟩ := hc d hd; rw [newLoan_keep hm hrd, hrd],
    fun _ _ _ h => h, fun _ ⟨r, h1, h2⟩ => ⟨r, newLoan_keep hm h1, h2⟩⟩

/-- A new loan taken through `l0`: the access through `l0` revoked every valid conflicting
loan off `l0`'s chain, so the loan table stays a forest. The new loan is not a root. -/
theorem MemOK.newLoan_child {m : Mem} (hm : MemOK env fr m) {k : RK} {a : Addr} {l0 : Nat} {r0 : LoanR}
    (h0 : m.loans l0 = some r0) (hk : k = .mut → r0.kind = .mut) (hwi : Within a r0.addr)
    (hconf : ∀ j r, m.loans j = some r → validLoan m j = true → r.addr.overlap a = true →
      (k = .mut ∨ r.kind = .mut) → j ∈ chainOf m l0)
    (hkid : r0.kind = .mut → ¬ HeapKid m l0) :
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
    refine hm.loans.newLoan hm.loans_fresh (by rw [hwi.1]; exact (hm.loans.wf l0 r0 h0).1) ?_ hconf ?_ ?_
    · intro q hq
      simp only [Option.some.injEq] at hq; subst hq
      exact ⟨newLoan_lt hm.loans_fresh h0, r0, h0, hk, Or.inl hwi⟩
    · intro q rq hq hrq hm' _
      simp only [Option.some.injEq] at hq; subst hq; rw [h0] at hrq; cases hrq; exact hkid hm'
    · intro q rq hq hrq _ hn
      simp only [Option.some.injEq] at hq; subst hq; rw [h0] at hrq; cases hrq; exact absurd hwi hn
  haid := hm.haid.newLoan hm.loans hm.loans_fresh fun q rq hq hrq hn => by
    simp only [Option.some.injEq] at hq; subst hq; rw [h0] at hrq; cases hrq; exact absurd hwi hn
  targets := by
    intro l r h hact hroot z hz hza
    simp only [newLoan_fst] at h
    by_cases hl : l = m.nextL
    · subst hl; simp at h; subst h; simp at hroot
    · rw [upd_other _ _ hl] at h
      exact hm.targets l r h hact hroot z hz hza

/-- A new loan with a parent is no root, so the suspended frames see no new root loan. -/
theorem Frozen.newLoan_child {stk : List SFrame} {m : Mem} (hm : MemOK env fr m) {k a l0 r0}
    (h0 : m.loans l0 = some r0) (hwi : Within a r0.addr) :
    Frozen (keepLa stk) (fun _ => False) m (Sem.newLoan m k a (some l0)).1 where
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
  haid := fun h => h.newLoan hm.loans hm.loans_fresh fun q rq hq hrq hn => by
    simp only [Option.some.injEq] at hq; subst hq; rw [h0] at hrq; cases hrq; exact absurd hwi hn
  toks := fun t r h ha => ⟨r, h, ha, rfl⟩

end Borrowck.Proof
