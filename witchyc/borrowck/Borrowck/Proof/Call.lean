import Borrowck.Proof.Sound

/-!
Returns and calls: what a return promises its caller, and how a call's arguments and result
move between the caller's view and the callee's.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-! Moving a value between two views of the same memory. -/

theorem LVOK_rewit {env2 : Env} {fr2 : Frame} {ext2 : Ext} {m S1 S2} (hadts : env.adts = env2.adts)
    (h : ∀ lt L k a pt, L ∈ S1 lt → Wit env fr ext L k a pt → ∃ L' ∈ S2 lt, Wit env2 fr2 ext2 L' k a pt)
    (hp : ∀ lt L rp rd pos p, L ∈ S1 lt → RefAt m pos p → PinW env fr ext L rp rd pos →
      ∃ L' ∈ S2 lt, PinW env2 fr2 ext2 L' rp rd pos)
    {t v} (hv : LVOK env fr ext m S1 t v) : LVOK env2 fr2 ext2 m S2 t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, htop⟩ := hv
    refine ⟨a, l, r, h1, h2, h3, h4, h5, fun d hd => ?_, htop.imp_left fun ⟨L, k', a', pt', hL, hw, hkk, hsub⟩ =>
      let ⟨L', hL', hw'⟩ := h lt L k' a' pt' hL hw; ⟨L', k', a', pt', hL', hw', hkk, hadts ▸ hsub⟩⟩
    obtain ⟨rd, hrd, ha, hcov, hpin⟩ := h6 d hd
    refine ⟨rd, hrd, ha, hcov.imp_left fun ⟨L1, k1, a1, pt1, hL1, hw1, hwi, hk1⟩ =>
      let ⟨L1', hL1', hw1'⟩ := h lt L1 k1 a1 pt1 hL1 hw1; ⟨L1', k1, a1, pt1, hL1', hw1', hwi, hk1⟩,
      fun q rq hq hrq hmk pos hr => ?_⟩
    obtain ⟨L2, hL2, hpw⟩ := hpin q rq hq hrq hmk pos hr
    exact hp lt L2 rq rd pos q hL2 hr hpw

theorem ValOK_rewit {env2 : Env} {fr2 : Frame} {ext2 : Ext} {m S1 S2} (hadts : env.adts = env2.adts)
    (h : ∀ lt L k a pt, L ∈ S1 lt → Wit env fr ext L k a pt → ∃ L' ∈ S2 lt, Wit env2 fr2 ext2 L' k a pt)
    (hp : ∀ lt L rp rd pos p, L ∈ S1 lt → RefAt m pos p → PinW env fr ext L rp rd pos →
      ∃ L' ∈ S2 lt, PinW env2 fr2 ext2 L' rp rd pos)
    {t v} (hv : ValOK env fr ext m S1 t v) : ValOK env2 fr2 ext2 m S2 t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_rewit hadts h hp h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, hadts ▸ h1, h2, h3, h4, fun i h1 h2 => LVOK_rewit hadts h hp (h5 i h1 h2)⟩

/-! `ValW` between two views and two types equal up to lifetimes. -/


theorem TgtVal_rewit {env2 : Env} {fr2 : Frame} {ext2 : Ext} {m S1 S2} (hadts : env.adts = env2.adts)
    (h : ∀ lt L k a pt, L ∈ S1 lt → Wit env fr ext L k a pt → ∃ L' ∈ S2 lt, Wit env2 fr2 ext2 L' k a pt)
    (hp : ∀ lt L rp rd pos p, L ∈ S1 lt → RefAt m pos p → PinW env fr ext L rp rd pos →
      ∃ L' ∈ S2 lt, PinW env2 fr2 ext2 L' rp rd pos)
    {b as w} (hv : TgtVal env fr ext m S1 b as w) : TgtVal env2 fr2 ext2 m S2 b as w :=
  TgtVal.of_val hadts.symm (fun _ _ _ hu => ValOK_rewit hadts h hp hu) hv

/-- A `&mut` leaf of a value at a type equal up to lifetimes to another: the same leaf there,
each pointee lifetime at a position of the two types that is invariant in the first. -/
theorem MutAt_transfer_occ {adts : List AdtDecl} {td ts : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (hm : MutAt adts td v pt a l) (he : td.erase = ts.erase) :
    ∃ pt' : Pointee, MutAt adts ts v pt' a l ∧ (∀ (i : Nat) dl, pt.lts[i]? = some dl → ∃ sl, pt'.lts[i]? = some sl ∧
      ((∃ k : Nat, td.lts[k]? = some dl ∧ ts.lts[k]? = some sl ∧ (td.occ adts)[k]? = some (dl, true)) ∨
        (dl = .static ∧ sl = .static))) ∧ pt'.erase = pt.erase := by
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
                refine ⟨as2[i], List.getElem?_eq_getElem (hlen ▸ hi1), Or.inl ⟨i + 1, ?_, ?_, ?_⟩⟩
                · simp [Ty.lts, Leaf.lts, Pointee.lts, hi1]
                · simp [Ty.lts, Leaf.lts, Pointee.lts, hlen ▸ hi1]
                · simp only [Ty.occ, List.getElem?_cons_succ, getElem?_enumL_map, hi1, dite_true]
                  simp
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
          refine ⟨_, rfl, ?_⟩
          cases lt0 with
          | static => exact Or.inr ⟨rfl, rfl⟩
          | v j =>
            simp only [Lt.subst, List.getD_eq_getElem?_getD]
            by_cases hj : j < das.length
            · left
              rw [List.getElem?_eq_getElem hj, List.getElem?_eq_getElem (hlen ▸ hj)]
              refine ⟨j, by simp [Ty.lts, hj], by simp [Ty.lts, hlen ▸ hj], ?_⟩
              simp only [Ty.occ, getElem?_enumL_map, hj, dite_true, Option.getD_some, Option.some.injEq,
                Prod.mk.injEq, true_and]
              simp only [adtInv, List.any_eq_true]
              refine ⟨_, mem_adtFields hd (List.mem_of_getElem? hvr) (List.mem_of_getElem? hf), ?_⟩
              simp only [Pointee.lts, List.contains_iff_mem]
              exact List.mem_of_getElem? h0
            · right
              rw [List.getElem?_eq_none (Nat.le_of_not_lt hj), List.getElem?_eq_none (hlen ▸ Nat.le_of_not_lt hj)]
              exact ⟨rfl, rfl⟩

/-- `WInc` for the pins at positions `Ok` only. -/
def WIncOn (Ok : Addr → Prop) (env : Env) (fr : Frame) (ext : Ext) (S : LSet) (env' : Env) (fr' : Frame)
    (ext' : Ext) (S' : LSet) : Prop :=
  (∀ L ∈ S, ∀ k a pt, Wit env fr ext L k a pt → ∃ L' ∈ S', Wit env' fr' ext' L' k a pt) ∧
  (∀ L ∈ S, ∀ rp rd pos, Ok pos → PinW env fr ext L rp rd pos → ∃ L' ∈ S', PinW env' fr' ext' L' rp rd pos)

theorem WInc.on {env' : Env} {fr' : Frame} {ext' : Ext} {S S' : LSet} (Ok : Addr → Prop)
    (h : WInc env fr ext S env' fr' ext' S') : WIncOn Ok env fr ext S env' fr' ext' S' :=
  ⟨h.1, fun L hL rp rd pos _ hp => h.2 L hL rp rd pos hp⟩

/-- `ValW` moved to another view and a type equal up to lifetimes: at each invariant position,
the sets include each other's witnesses (the pins only where the frames' sets can pin). -/
theorem ValW.conv {Fs m S ts v} {e2 : Env} {f2 : Frame} {x2 : Ext} {S' : Lt → LSet} {td : Ty}
    (Ok : Addr → Prop) (hadts : e2.adts = env.adts) (he : td.erase = ts.erase)
    (hOk : ∀ Z ∈ Fs, ∀ z lt L, L ∈ (getH Z.st z).set lt → ∀ rp rd pos,
      PinW Z.env Z.fr Z.ext L rp rd pos → Ok pos)
    (hmap : ∀ (k : Nat) dl sl, td.lts[k]? = some dl → ts.lts[k]? = some sl → (td.occ e2.adts)[k]? = some (dl, true) →
      WInc e2 f2 x2 (S' dl) env fr ext (S sl) ∧ WIncOn Ok env fr ext (S sl) e2 f2 x2 (S' dl))
    (hst : WInc e2 f2 x2 (S' .static) env fr ext (S .static) ∧
      WIncOn Ok env fr ext (S .static) e2 f2 x2 (S' .static))
    (h : ValW Fs m env fr ext S ts v) : ValW Fs m e2 f2 x2 S' td v := by
  intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
  rw [hadts] at hmut
  obtain ⟨pt', hmut', hidx, -⟩ := MutAt_transfer_occ hmut he
  obtain ⟨sl, hsl, hpair⟩ := hidx i lh h1
  obtain ⟨hf, hb⟩ := h pt' a l r hmut' hr ha hra Z hZ z hz hza hzl hzi i sl lz hsl h2
  have key : WInc e2 f2 x2 (S' lh) env fr ext (S sl) ∧ WIncOn Ok env fr ext (S sl) e2 f2 x2 (S' lh) := by
    rcases hpair with ⟨k, hk1, hk2, hk3⟩ | ⟨rfl, rfl⟩
    · exact hmap k lh sl hk1 hk2 (hadts ▸ hk3)
    · exact hst
  refine ⟨key.1.trans hf, fun j hj hinv => ?_⟩
  have hb' := hb j hj hinv
  exact ⟨fun L hL k a pt hw => let ⟨L2, h2L, hw2⟩ := hb'.1 L hL k a pt hw; key.2.1 L2 h2L k a pt hw2,
    fun L hL rp rd pos hp => let ⟨L2, h2L, hp2⟩ := hb'.2 L hL rp rd pos hp
      key.2.2 L2 h2L rp rd pos (hOk Z hZ z lz L hL rp rd pos hp) hp2⟩

/-- `ValB` moved to another view and a type equal up to lifetimes: at each invariant position,
the new set's witnesses and pins are the old set's. -/
theorem ValB.conv {Fs m S ts v} {e2 : Env} {f2 : Frame} {x2 : Ext} {S' : Lt → LSet} {td : Ty}
    (hadts : e2.adts = env.adts) (he : td.erase = ts.erase)
    (hmap : ∀ (k : Nat) dl sl, td.lts[k]? = some dl → ts.lts[k]? = some sl → (td.occ e2.adts)[k]? = some (dl, true) →
      WInc e2 f2 x2 (S' dl) env fr ext (S sl))
    (hst : WInc e2 f2 x2 (S' .static) env fr ext (S .static))
    (h : ValB Fs m env fr ext S ts v) : ValB Fs m e2 f2 x2 S' td v := by
  intro b as a l r hmut hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  rw [hadts] at hmut
  obtain ⟨pt0, hmut', hidx, hpe⟩ := MutAt_transfer_occ hmut he
  obtain ⟨as0, rfl⟩ : ∃ as0, pt0 = .adt b as0 := by
    cases pt0 with
    | base bb => simp [Pointee.erase] at hpe
    | adt b' as0 => simp only [Pointee.erase, Pointee.adt.injEq] at hpe; exact ⟨as0, by rw [hpe.1]⟩
  obtain ⟨as2, h1, h2⟩ := h b as0 a l r hmut' hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  refine ⟨as2, h1, fun μ => ?_⟩
  have key : WInc e2 f2 x2 (S' (μ.subst as)) env fr ext (S (μ.subst as0)) := by
    cases μ with
    | static => exact hst
    | v i =>
      cases hi : as[i]? with
      | none =>
        have hlen : as0.length = as.length := by
          simpa [Pointee.erase, Pointee.lts] using congrArg (fun p => (Pointee.lts p).length) hpe
        have hi0 : as0[i]? = none := by
          rw [List.getElem?_eq_none_iff] at hi ⊢; omega
        simp only [Lt.subst, List.getD_eq_getElem?_getD, hi, hi0, Option.getD_none]
        exact hst
      | some dl =>
        obtain ⟨sl, hsl, hpair⟩ := hidx i dl (by simpa [Pointee.lts] using hi)
        simp only [Pointee.lts] at hsl
        simp only [Lt.subst, List.getD_eq_getElem?_getD, hi, hsl, Option.getD_some]
        rcases hpair with ⟨k, hk1, hk2, hk3⟩ | ⟨rfl, rfl⟩
        · exact hmap k dl sl hk1 hk2 (hadts ▸ hk3)
        · exact hst
  exact key.trans (h2 μ)

theorem ValW.sub {Fs Fs' : List SFrame} {m S ty v} (h : ValW Fs m env fr ext S ty v) (hs : ∀ Z ∈ Fs', Z ∈ Fs) :
    ValW Fs' m env fr ext S ty v :=
  fun pt a l r h1 h2 h3 h4 Z hZ => h pt a l r h1 h2 h3 h4 Z (hs Z hZ)

theorem InvW.tail {F : SFrame} {Fs : List SFrame} {m : Mem} (h : InvW (F :: Fs) m) : InvW Fs m :=
  fun H hH x hx hxl hxi v hv => (h H (List.mem_cons_of_mem _ hH) x hx hxl hxi v hv).sub
    fun Z hZ => List.mem_cons_of_mem _ hZ

theorem ValB.sub {Fs Fs' : List SFrame} {m S ty v} (h : ValB Fs m env fr ext S ty v) (hs : ∀ Z ∈ Fs', Z ∈ Fs) :
    ValB Fs' m env fr ext S ty v :=
  fun b as a l r h1 h2 h3 h4 G hG => h b as a l r h1 h2 h3 h4 G (hs G hG)

theorem InvB.tail {F : SFrame} {Fs : List SFrame} {m : Mem} (h : InvB (F :: Fs) m) : InvB Fs m :=
  fun H hH x hx hxl hxi v hv => (h H (List.mem_cons_of_mem _ hH) x hx hxl hxi v hv).sub
    fun Z hZ => List.mem_cons_of_mem _ hZ

/-- A set of symbolic loans witnesses and pins the same in any environment with the same records. -/
theorem WInc.syms {e2 : Env} {S : LSet} (hS : ∀ L ∈ S, ∃ i, L = .sym i) (hadts : env.adts = e2.adts) :
    WInc env fr ext S e2 fr ext S := by
  refine ⟨fun L hL k a pt hw => ⟨L, hL, ?_⟩, fun L hL rp rd pos hp => ⟨L, hL, ?_⟩⟩
  · obtain ⟨i, rfl⟩ := hS L hL
    exact ⟨hw.1, hw.2⟩
  · obtain ⟨i, rfl⟩ := hS L hL
    exact hp

theorem mem_initSets {sig : Sig} {lt : Lt} : ∀ L ∈ initSets sig lt, ∃ i, L = .sym i := by
  intro L hL
  cases lt with
  | static => simp [initSets] at hL
  | v j =>
    simp only [initSets] at hL
    split at hL
    · simp only [List.mem_singleton] at hL; exact ⟨j, hL⟩
    · cases hL

/-! Returns. -/

theorem checkReturn_ok {st : AState} {o : Operand} (h : checkReturn env st o = .ok ()) :
    ∃ av st1 pairs, evalOperand env st o.uses o = .ok (av, st1) ∧
      transfer env.fn.sig.result av.ty = some pairs ∧
      (∀ p ∈ pairs, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true) ∧
      (retInvOK env env.fn.sig.result av pairs || holdsNoMut env.adts av) = true := by
  simp only [checkReturn] at h
  exsimp at h
  obtain ⟨⟨av, st1⟩, he, h⟩ := h
  refine ⟨av, st1, ?_⟩
  cases ht : transfer env.fn.sig.result av.ty with
  | none => simp [ht, throw, throwThe, MonadExceptOf.throw] at h
  | some pairs =>
    simp only [ht] at h
    split at h
    · rename_i hall
      split at h
      · rename_i hinv
        refine ⟨pairs, he, rfl, fun p hp L hL => ?_, hinv⟩
        have := List.all_eq_true.mp hall p hp
        exact List.all_eq_true.mp this L hL
      · simp [throw, throwThe, MonadExceptOf.throw] at h
    · split at h <;> simp [throw, throwThe, MonadExceptOf.throw] at h

/-- Only loans that can witness a reference: a site not taken through a reference, or a
parameter's loan. -/
def canWit (env : Env) : Loan → Bool
  | .site n => match env.site n with
    | some si => !si.place.deref
    | none => false
  | .sym _ => true

theorem freeAll_spec : ∀ (la : List Nat) (m : Mem),
    (freeAll m la).loans = m.loans ∧ (freeAll m la).nextA = m.nextA ∧ (freeAll m la).nextL = m.nextL ∧
    (freeAll m la).toks = m.toks ∧ (∀ b, b ∉ la → (freeAll m la).allocs b = m.allocs b) ∧
    (∀ b, m.allocs b = none → (freeAll m la).allocs b = none)
  | [], m => by simp [freeAll]
  | a :: la, m => by
    obtain ⟨h1, h2, h3, h4, h5, h6⟩ := freeAll_spec la (freeAlloc m a)
    simp only [freeAll]
    refine ⟨h1, h2, h3, h4, fun b hb => ?_, fun b hb => ?_⟩
    · rw [h5 b (fun h => hb (List.mem_cons_of_mem _ h))]
      have : b ≠ a := fun h => hb (h ▸ List.mem_cons_self)
      simp [freeAlloc, this]
    · apply h6; simp only [freeAlloc]; split <;> simp [hb]

theorem RefAt_freeAll : ∀ (la : List Nat) {m : Mem} {pos p}, RefAt (freeAll m la) pos p →
    RefAt m pos p ∧ pos.aid ∉ la
  | [], m, pos, p, h => ⟨h, by simp⟩
  | a :: la, m, pos, p, h => by
    obtain ⟨h1, h2⟩ := RefAt_freeAll la h
    refine ⟨RefAt_freeAlloc h1, fun hin => ?_⟩
    rcases List.mem_cons.mp hin with he | hin
    · have hl := h1.1
      simp only [isLive, freeAlloc, he, ite_true] at hl
      cases hm : m.allocs a <;> simp [hm] at hl
    · exact h2 hin

theorem RefInv.freeAll {m : Mem} {la : List Nat} (h : RefInv m) : RefInv (Sem.freeAll m la) :=
  h.congr (fun _ _ hr => (RefAt_freeAll la hr).1) (fun l r hl => ⟨r, by rw [(freeAll_spec la m).1]; exact hl, rfl⟩)
    fun _ hk => hk.congr (freeAll_spec la m).1

theorem cellAt_freeAll : ∀ (la : List Nat) (m : Mem) (a : Addr), cellAt (Sem.freeAll m la) a = cellAt m a
  | [], m, a => rfl
  | b :: la, m, a => by
    simp only [Sem.freeAll]
    rw [cellAt_freeAll la]
    unfold cellAt
    simp only [freeAlloc]
    by_cases h : a.aid = b
    · subst h; simp only [ite_true]; cases m.allocs a.aid <;> rfl
    · simp [h]

theorem HeldIn_freeAll {L : List Nat} {st : AState} {m : Mem} {la : List Nat} {l : Nat} :
    HeldIn env L st fr (Sem.freeAll m la) l ↔ HeldIn env L st fr m l := by
  simp only [HeldIn, TgtLoan, cellAt_freeAll, (freeAll_spec la m).1,
    LoanBelow.congr (cellAt_freeAll la m) (freeAll_spec la m).1]

/-- Values in flight stay unpinned when frames are freed; with no live locals the frame and
state they are read against do not matter. -/
theorem Unpinned.freeAll {stk live st m vs} {env' : Env} {fr' : Frame} {st' : AState}
    (h : Unpinned env stk fr live st m vs) (la : List Nat) :
    Unpinned env' stk fr' [] st' (Sem.freeAll m la) vs := by
  obtain ⟨f1, -⟩ := freeAll_spec la m
  have hmb : isMutB (Sem.freeAll m la) = isMutB m := by funext p; simp only [isMutB, f1]
  have hml : mutLoans (Sem.freeAll m la) vs = mutLoans m vs := by simp only [mutLoans, hmb]
  have hd : Deact m.loans (Sem.freeAll m la).loans := by rw [f1]; exact Deact.refl _
  refine ⟨hml ▸ h.nodup, ?_, ?_, ?_, ?_, fun p hp hk => h.heap p (hml ▸ hp) (hk.deact hd)⟩
  · intro p hp pos hr
    exact h.free p (hml ▸ hp) pos (RefAt_freeAll la hr).1
  · intro p hp
    exact (h.self p (hml ▸ hp)).deact hd
  · intro p _ l ⟨x, hx, _⟩; simp at hx
  · intro F hF p hp
    exact ((h.outer F hF p (hml ▸ hp)).deact hd).mono fun l hl => HeldIn_freeAll.mp hl

theorem Unpinned.reframe {stk st m vs} {env' : Env} {fr' : Frame} {st' : AState}
    (h : Unpinned env stk fr [] st m vs) : Unpinned env' stk fr' [] st' m vs :=
  ⟨h.nodup, h.free, h.self, fun p _ l ⟨x, hx, _⟩ => by simp at hx, h.outer, h.heap⟩

theorem ret_filter {m} {S : Lt → LSet} {t : Ty} {v : Val} (hla : fr.la.length = env.N)
    (hfree : ∀ pos p, RefAt m pos p → pos.aid ∉ fr.la) (hv : ValOK env fr ext m S t v) :
    ValOK env fr ext m (fun lt => (S lt).filter (canWit env)) t v := by
  refine ValOK_mono_w ⟨?_, ?_⟩ (fun l _ => ?_) hv
  rotate_right
  · intro lt e he re q rq hre hq hrq hk pos L hr hL hpw
    cases L with
    | sym i => simp only [List.mem_filter]; exact ⟨hL, rfl⟩
    | site n =>
      exfalso
      obtain ⟨si, hsi, hd, hroot, hpos, -⟩ := hpw
      apply hfree pos q hr
      rw [hpos, addr_aid (by rw [hla]; exact hroot)]
      exact List.getElem_mem _
  · intro lt n si hn hsi hd
    simp only [List.mem_filter]; exact ⟨hn, by simp [canWit, hsi, hd]⟩
  · intro lt i hn
    simp only [List.mem_filter]; exact ⟨hn, rfl⟩

theorem ret_map {av : AV} (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hall : ∀ p ∈ env.fn.sig.result.lts.zip av.ty.lts, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true) :
    ∀ dl sl, (dl, sl) ∈ env.fn.sig.result.lts.zip av.ty.lts → ∀ L, L ∈ (av.set sl).filter (canWit env) →
      L ∈ retSets env.fn.sig dl := by
  intro dl sl hds L hL
  simp only [List.mem_filter] at hL
  have hok := hall (dl, sl) hds L hL.1
  cases L with
  | site n =>
    exfalso
    have hc := hL.2
    simp only [retLoanOK, isHolderSite] at hok
    simp only [canWit] at hc
    cases hs : env.site n with
    | none => rw [hs] at hc; cases hc
    | some si => rw [hs] at hc hok; simp_all
  | sym i =>
    cases dl with
    | static => simp [retLoanOK] at hok
    | v a =>
      simp only [retLoanOK, List.contains_iff_mem] at hok
      have ha := hsig _ (List.of_mem_zip hds).1
      simp only [ltOK, decide_eq_true_eq] at ha
      simp [retSets, hok, ha]

theorem ret_value {m} {av : AV} {v : Val} {pairs : List (Lt × Lt)} (hla : fr.la.length = env.N)
    (hfree : ∀ pos p, RefAt m pos p → pos.aid ∉ fr.la)
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hv : ValOK env fr ext m av.set av.ty v) (ht : transfer env.fn.sig.result av.ty = some pairs)
    (hall : ∀ p ∈ pairs, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true) :
    ValOK env fr ext m (retSets env.fn.sig) env.fn.sig.result v := by
  unfold transfer at ht
  split at ht
  · rename_i he
    simp only [Option.some.injEq] at ht
    subst ht
    exact ValOK_transfer (fun L hL => by simp [AV.set] at hL) he (ret_map hsig hall)
      (ret_filter hla hfree hv)
  · cases ht

theorem ret_tgt {m} {av : AV} {v : Val} {pairs : List (Lt × Lt)} (hla : fr.la.length = env.N)
    (hfree : ∀ pos p, RefAt m pos p → pos.aid ∉ fr.la)
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hv : TgtOK env fr ext m av.set av.ty v) (ht : transfer env.fn.sig.result av.ty = some pairs)
    (hall : ∀ p ∈ pairs, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true) :
    TgtOK env fr ext m (retSets env.fn.sig) env.fn.sig.result v := by
  unfold transfer at ht
  split at ht
  · rename_i he
    simp only [Option.some.injEq] at ht
    subst ht
    refine TgtOK_transfer (fun L hL => by simp [AV.set] at hL) he (ret_map hsig hall) ?_
    intro b as a l r hrl hr ha hra
    exact DeepOK.map rfl (fun _ _ _ _ _ _ hok => TgtVal.of_val rfl (fun t u _ hu => ret_filter hla hfree hu) hok)
      (hv b as a l r hrl hr ha hra)
  · cases ht

theorem allLa_lt {stk L st m} (hI : Inv env ext stk L st fr m) : ∀ b ∈ allLa fr stk, b < m.nextA := by
  intro b hb
  rcases List.mem_append.mp hb with h | h
  · obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem h
    exact hI.mem.la_lt i hi
  · obtain ⟨F, hF, hbF⟩ := mem_keepLa.mp h
    obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hbF
    exact (hI.outer F hF).mem.la_lt i hi

theorem keepLa_cons (F : SFrame) (stk : List SFrame) : keepLa (F :: stk) = F.fr.la ++ keepLa stk := by
  simp [keepLa]

theorem StackGround.pin_mem : ∀ {stk : List SFrame}, StackGround stk → (∀ F ∈ stk, F.fr.la.length = F.env.N) →
    ∀ Z ∈ stk, ∀ {i rp rd pos}, Z.ext.pin i rp rd pos → pos.aid ∈ keepLa stk
  | [], _, _, Z, hZ, _, _, _, _, _ => by cases hZ
  | F :: stk, hs, hm, Z, hZ, i, rp, rd, pos, hp => by
    rw [keepLa_cons]
    rcases List.mem_cons.mp hZ with rfl | hZ
    · exact List.mem_append_right _ (hs.1.pin_mem (fun F hF => hm F (List.mem_cons_of_mem _ hF)) hp)
    · exact List.mem_append_right _
        (StackGround.pin_mem hs.2 (fun F hF => hm F (List.mem_cons_of_mem _ hF)) Z hZ hp)

/-- A member of a suspended frame's set pins only cells of the suspended frames. -/
theorem stk_pin_mem {stk : List SFrame} (hs : StackGround stk) (hm : ∀ F ∈ stk, F.fr.la.length = F.env.N)
    {Z : SFrame} (hZ : Z ∈ stk) {L : Loan} {rp rd pos} (hp : PinW Z.env Z.fr Z.ext L rp rd pos) :
    pos.aid ∈ keepLa stk := by
  cases L with
  | site n => exact mem_keepLa.mpr ⟨Z, hZ, hp.aid_mem (hm Z hZ)⟩
  | sym i => exact StackGround.pin_mem hs hm Z hZ hp.1

theorem holder_noWit {n : Nat} (hh : isHolderSite env (.site n) = true) {k a pt} :
    ¬ Wit env fr ext (.site n) k a pt := by
  rintro ⟨si, pi, hsi, -, hd, -⟩
  simp [isHolderSite, hsi, hd] at hh

theorem sameSym_spec {sig : Sig} {a : Nat} {L : Loan} (h : sameSym sig a L = true) :
    ∃ j, L = .sym j ∧ j < sig.nlts ∧ j ∈ upClosure sig a ∧ a ∈ upClosure sig j := by
  cases L with
  | site n => simp [sameSym] at h
  | sym j =>
    simp only [sameSym, sameLt, Bool.and_eq_true, decide_eq_true_eq, List.contains_iff_mem] at h
    exact ⟨j, rfl, h.1.1, h.1.2, h.2⟩

/-- The returned value's `&mut` leaves, in the caller's view: each pointee lifetime's own loan. -/
theorem ret_W {stk L st1 m} {av : AV} {v : Val} {pairs : List (Lt × Lt)} (hI : Inv env ext stk L st1 fr m)
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hw : ValW (⟨env, ext, L, st1, fr⟩ :: stk) m env fr ext av.set av.ty v)
    (ht : transfer env.fn.sig.result av.ty = some pairs)
    (hall : ∀ p ∈ pairs, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true)
    (hinv : retInvOK env env.fn.sig.result av pairs = true) :
    ValW stk m env noFrame ext (initSets env.fn.sig) env.fn.sig.result v := by
  have hmlen : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI.outer F hF).mem.la_len
  have hdisj : ∀ b ∈ keepLa stk, b ∉ fr.la := fun b hb hf => nodup_append_disj hI.las hf hb
  unfold transfer at ht
  split at ht
  case isFalse => cases ht
  rename_i he
  simp only [Option.some.injEq] at ht
  subst ht
  have hlt : ∀ (k : Nat) a, env.fn.sig.result.lts[k]? = some (.v a) → a < env.fn.sig.nlts := by
    intro k a hk
    have := hsig _ (List.mem_of_getElem? hk)
    simpa [ltOK] using this
  have hfwd : ∀ a, a < env.fn.sig.nlts → ∀ (S : LSet), (∃ L ∈ S, sameSym env.fn.sig a L = true) →
      WInc env noFrame ext (initSets env.fn.sig (.v a)) env fr ext S := by
    intro a ha S ⟨L0, hS, hs⟩
    obtain ⟨j, rfl, hj, -, haj⟩ := sameSym_spec hs
    refine ⟨fun L hL k b pt hwt => ?_, fun L hL rp rd pos hp => ?_⟩
    · simp only [initSets, ha, ite_true, List.mem_singleton] at hL
      subst hL
      have hw' := (hI.outl j hj a haj).1 _ _ _ hwt.1
      exact ⟨_, hS, hw', fun h => hdisj _ (hI.ground.aid_mem hmlen hw') h⟩
    · simp only [initSets, ha, ite_true, List.mem_singleton] at hL
      subst hL
      have hp' := (hI.outl j hj a haj).2 _ _ _ hp.1
      exact ⟨_, hS, hp', fun h => hdisj _ (hI.ground.pin_mem hmlen hp') h⟩
  have back : ∀ (S : LSet) (dl : Lt), (∀ a, dl = .v a → a < env.fn.sig.nlts) →
      (∀ L ∈ S, (∃ a, dl = .v a ∧ ∃ j, L = .sym j ∧ j ∈ upClosure env.fn.sig a) ∨
        ∃ n, L = .site n ∧ isHolderSite env (.site n) = true) →
      WIncOn (fun pos => pos.aid ∉ fr.la) env fr ext S env noFrame ext (initSets env.fn.sig dl) := by
    intro S dl hdl hS
    refine ⟨fun L hL k a pt hwt => ?_, fun L hL rp rd pos hok hp => ?_⟩
    · rcases hS L hL with ⟨b, rfl, j, rfl, hj⟩ | ⟨n, rfl, hh⟩
      · exact ⟨Loan.sym b, by simp [initSets, hdl b rfl], (hI.outl b (hdl b rfl) j hj).1 _ _ _ hwt.1,
          by simp [noFrame]⟩
      · exact absurd hwt (holder_noWit hh)
    · rcases hS L hL with ⟨b, rfl, j, rfl, hj⟩ | ⟨n, rfl, hh⟩
      · exact ⟨Loan.sym b, by simp [initSets, hdl b rfl], (hI.outl b (hdl b rfl) j hj).2 _ _ _ hp.1,
          by simp [noFrame]⟩
      · exact absurd (hp.aid_mem hI.mem.la_len) hok
  refine ((hw.sub fun Z hZ => List.mem_cons_of_mem _ hZ).conv (fun pos => pos.aid ∉ fr.la) rfl he
    (fun Z hZ z lt L hL rp rd pos hp h => hdisj _ (stk_pin_mem hI.sground hmlen hZ hp) h) ?_ ?_)
  · intro k dl sl hk1 hk2 hk3
    have hz : (env.fn.sig.result.lts.zip av.ty.lts)[k]? = some (dl, sl) :=
      List.getElem?_zip_eq_some.mpr ⟨hk1, hk2⟩
    have hallk := hall _ (List.mem_of_getElem? hz)
    have hinvk := List.all_eq_true.mp hinv _ (List.mem_of_getElem?
      (List.getElem?_zip_eq_some.mpr ⟨hz, hk3⟩ : (((env.fn.sig.result.lts.zip av.ty.lts).zip
        (env.fn.sig.result.occ env.adts))[k]? = some ((dl, sl), (dl, true)))))
    cases dl with
    | static =>
      refine ⟨⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩,
        back _ _ (fun a h => by cases h) fun L hL => ?_⟩
      have := hallk L hL
      cases L with
      | sym i => simp [retLoanOK] at this
      | site n => exact Or.inr ⟨n, rfl, this⟩
    | v a =>
      have ha := hlt k a hk1
      simp only [List.any_eq_true] at hinvk
      refine ⟨hfwd a ha _ hinvk, back _ _ (fun b h => by cases h; exact ha) fun L hL => ?_⟩
      have := hallk L hL
      cases L with
      | sym i => exact Or.inl ⟨a, rfl, i, rfl, by simpa [retLoanOK] using this⟩
      | site n => exact Or.inr ⟨n, rfl, this⟩
  · exact ⟨⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩,
      ⟨fun L hL => by simp [AV.set] at hL, fun L hL => by simp [AV.set] at hL⟩⟩

theorem ret_B {stk L st1 m} {av : AV} {v : Val} {pairs : List (Lt × Lt)} (hI : Inv env ext stk L st1 fr m)
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hb : ValB (⟨env, ext, L, st1, fr⟩ :: stk) m env fr ext av.set av.ty v)
    (ht : transfer env.fn.sig.result av.ty = some pairs)
    (hinv : retInvOK env env.fn.sig.result av pairs = true) :
    ValB stk m env noFrame ext (initSets env.fn.sig) env.fn.sig.result v := by
  have hmlen : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hI.outer F hF).mem.la_len
  have hdisj : ∀ b ∈ keepLa stk, b ∉ fr.la := fun b hb hf => nodup_append_disj hI.las hf hb
  unfold transfer at ht
  split at ht
  case isFalse => cases ht
  rename_i he
  simp only [Option.some.injEq] at ht
  subst ht
  have hlt : ∀ (k : Nat) a, env.fn.sig.result.lts[k]? = some (.v a) → a < env.fn.sig.nlts := by
    intro k a hk
    have := hsig _ (List.mem_of_getElem? hk)
    simpa [ltOK] using this
  refine (hb.sub fun Z hZ => List.mem_cons_of_mem _ hZ).conv rfl he ?_
    ⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩
  intro k dl sl hk1 hk2 hk3
  have hz : (env.fn.sig.result.lts.zip av.ty.lts)[k]? = some (dl, sl) :=
    List.getElem?_zip_eq_some.mpr ⟨hk1, hk2⟩
  have hinvk := List.all_eq_true.mp hinv _ (List.mem_of_getElem?
    (List.getElem?_zip_eq_some.mpr ⟨hz, hk3⟩ : (((env.fn.sig.result.lts.zip av.ty.lts).zip
      (env.fn.sig.result.occ env.adts))[k]? = some ((dl, sl), (dl, true)))))
  cases dl with
  | static => exact ⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩
  | v a =>
    have ha := hlt k a hk1
    simp only [Bool.and_eq_true, List.any_eq_true, List.all_eq_true, Bool.or_eq_true] at hinvk
    obtain ⟨L0, hS, hs⟩ := hinvk
    obtain ⟨j, rfl, hj, -, haj⟩ := sameSym_spec hs
    refine ⟨fun L hL k b pt hwt => ?_, fun L hL rp rd pos hp => ?_⟩
    · simp only [initSets, ha, ite_true, List.mem_singleton] at hL
      subst hL
      have hw' := (hI.outl j hj a haj).1 _ _ _ hwt.1
      exact ⟨_, hS, hw', fun h => hdisj _ (hI.ground.aid_mem hmlen hw') h⟩
    · simp only [initSets, ha, ite_true, List.mem_singleton] at hL
      subst hL
      have hp' := (hI.outl j hj a haj).2 _ _ _ hp.1
      exact ⟨_, hS, hp', fun h => hdisj _ (hI.ground.pin_mem hmlen hp') h⟩

/-- A value that holds no `&mut` to a record or sum by its loan sets has no such leaf: the loan of
one would be witnessed by a member of an empty set, and the heap holds only numbers. -/
theorem holdsNoMut_spec {m : Mem} {av : AV} {v : Val} (h : holdsNoMut env.adts av = true)
    (hv : ValOK env fr ext m av.set av.ty v) {b as a l} : ¬ MutAt env.adts av.ty v (.adt b as) a l := by
  intro hm
  unfold holdsNoMut at h
  cases hty : av.ty with
  | leaf t =>
    rw [hty] at hm
    cases t with
    | base bb => exact hm
    | ref k lt p => cases k <;> simp_all [MutAt]
  | adt c args =>
    rw [hty] at hm hv
    simp only [hty, noMutIn, List.all_eq_true] at h
    obtain ⟨tag, fs, d, vr, i, lt, p, hd, hvr, hve, hf, hp, hfs⟩ := hm
    obtain ⟨tag', fs', d', vr', hd', hvr', hve', hlen, hall⟩ := hv
    rw [hd] at hd'; cases hd'
    rw [hve] at hve'; cases hve'
    rw [hvr] at hvr'; cases hvr'
    cases p with
    | base bb => simp [Pointee.subst] at hp
    | adt a' as' =>
      have hmem := mem_adtFields hd (List.mem_of_getElem? hvr) (List.mem_of_getElem? hf)
      have hempty := h _ hmem
      simp only [List.isEmpty_iff] at hempty
      obtain ⟨h1, h1e⟩ := List.getElem?_eq_some_iff.mp hf
      obtain ⟨h2, h2e⟩ := List.getElem?_eq_some_iff.mp hfs
      have hl := hall i h1 h2
      rw [h1e, h2e] at hl
      simp only [Leaf.subst, LVOK] at hl
      obtain ⟨a0, l0, r0, -, -, -, -, -, -, ht⟩ := hl
      rcases ht with ⟨L, _, _, _, hL, _⟩ | ⟨hpt, _⟩
      · rw [hempty] at hL; cases hL
      · simp [Pointee.subst] at hpt

theorem holdsNoMut_W {Fs : List SFrame} {m : Mem} {av : AV} {v : Val} {e2 : Env} {f2 : Frame} {x2 : Ext}
    {S' : Lt → LSet} {td : Ty} (h : holdsNoMut env.adts av = true) (hadts : e2.adts = env.adts)
    (he : td.erase = av.ty.erase) (hv : ValOK env fr ext m av.set av.ty v) : ValW Fs m e2 f2 x2 S' td v := by
  intro pt a l r hmut _ _ _ _ _ _ _ _ _ _ i lh _ h1
  rw [hadts] at hmut
  obtain ⟨pt', hmut', -, hpe⟩ := MutAt_transfer_occ hmut he
  cases pt with
  | base b => simp [Pointee.lts] at h1
  | adt b as =>
    cases pt' with
    | base b => simp [Pointee.erase] at hpe
    | adt b' as' => exact absurd hmut' (holdsNoMut_spec h hv)

theorem holdsNoMut_B {Fs : List SFrame} {m : Mem} {av : AV} {v : Val} {e2 : Env} {f2 : Frame} {x2 : Ext}
    {S' : Lt → LSet} {td : Ty} (h : holdsNoMut env.adts av = true) (hadts : e2.adts = env.adts)
    (he : td.erase = av.ty.erase) (hv : ValOK env fr ext m av.set av.ty v) : ValB Fs m e2 f2 x2 S' td v := by
  intro b as a l r hmut
  rw [hadts] at hmut
  obtain ⟨pt', hmut', -, hpe⟩ := MutAt_transfer_occ hmut he
  cases pt' with
  | base b => simp [Pointee.erase] at hpe
  | adt b' as' => exact absurd hmut' (holdsNoMut_spec h hv)

theorem ret_post {stk L st m} {o : Operand} (hI : Inv env ext stk L st fr m)
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hok : opOK env.N o = true) (hu : ∀ y ∈ o.uses, y ∈ L)
    (hret : checkReturn env st o = .ok ()) :
    Safe (Sem.evalOperand fr m o) fun r => RetPost env ext stk fr r.1 r.2 := by
  obtain ⟨av, st1, pairs, he, ht, hall, hinv⟩ := checkReturn_ok hret
  refine Safe.mono (evalOperand_sound hI hu (fun y hy => hy) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, -, -, -, -, hmv, hun, -, hvw, htg, hte, -, -, hvb, -⟩
  have hte' : env.fn.sig.result.erase = av.ty.erase := by
    by_cases hne : env.fn.sig.result.erase = av.ty.erase
    · exact hne
    · simp [transfer, hne] at ht
  have hW : ValW stk m1 env noFrame ext (initSets env.fn.sig) env.fn.sig.result v := by
    rcases Bool.or_eq_true _ _ |>.mp hinv with hi | hn
    · exact ret_W hI1 hsig hvw ht hall hi
    · exact holdsNoMut_W hn rfl hte' hv
  have hB : ValB stk m1 env noFrame ext (initSets env.fn.sig) env.fn.sig.result v := by
    rcases Bool.or_eq_true _ _ |>.mp hinv with hi | hn
    · exact ret_B hI1 hsig hvb ht hi
    · exact holdsNoMut_B hn rfl hte' hv
  obtain ⟨f1, -, -, f4, -⟩ := freeAll_spec fr.la m1
  have htm : ∀ {S t} {w : Val}, ValOK env fr ext m1 S t w → ValOK env fr ext (freeAll m1 fr.la) S t w :=
    fun h => ValOK_tokmap (m := m1) (m' := freeAll m1 fr.la) f1 (fun pos p _ h => (RefAt_freeAll _ h).1)
      (fun x _ r h ha => ⟨r, by rw [f4]; exact h, ha, rfl⟩) h
  have hv' := htm hv
  have htg' : TgtOK env fr ext (freeAll m1 fr.la) av.set av.ty v := by
    intro b as a l r hrl hr ha hra
    rw [f1] at hr
    exact DeepOK.congr (cellAt_freeAll _ _) f1
      (fun _ _ _ _ _ _ hok => TgtVal_tokmap f1 (fun pos p _ h => (RefAt_freeAll _ h).1) hok)
      (htg b as a l r hrl hr ha hra)
  have hmb : isMutB (Sem.freeAll m1 fr.la) = isMutB m1 := by funext p; simp only [isMutB, f1]
  have hml : mutLoans (Sem.freeAll m1 fr.la) [v] = mutLoans m1 [v] := by simp only [mutLoans, hmb]
  have hd : Deact m1.loans (Sem.freeAll m1 fr.la).loans := by rw [f1]; exact Deact.refl _
  refine ⟨hI1.outer, hI1.mem.global, hI1.las, hI1.mem.la_lt,
    ret_value hI1.mem.la_len (fun pos p h => (RefAt_freeAll _ h).2) hsig hv' ht hall, hI1.tok, hmv.2.1, hI1.refs,
    hun.freeAll fr.la, hI1.hinv, hI1.w.tail, hW, hI1.b.tail, hB,
    ret_tgt hI1.mem.la_len (fun pos p h => (RefAt_freeAll _ h).2) hsig htg' ht hall, fun p hp => ?_⟩
  refine ((hte p (hml ▸ hp)).deact hd).mono fun l hl => ?_
  have := TgtLoan_transfer hl hte'
  simpa only [TgtLoan, cellAt_freeAll, f1, LoanBelow.congr (cellAt_freeAll fr.la m1) f1] using this

/-! Instantiation: the checker's side of a call. -/

theorem mem_unionAll {L : Loan} : ∀ {ss : List LSet} {acc : LSet},
    L ∈ ss.foldl LSet.union acc ↔ L ∈ acc ∨ ∃ s ∈ ss, L ∈ s
  | [], acc => by simp
  | s :: ss, acc => by
    simp only [List.foldl_cons]
    rw [mem_unionAll]
    simp only [LSet.mem_union, List.mem_cons, exists_eq_or_imp, or_assoc]

theorem mem_unionAll' {L : Loan} {ss : List LSet} : L ∈ unionAll ss ↔ ∃ s ∈ ss, L ∈ s := by
  simp [unionAll, mem_unionAll]

theorem instantiate_ok {fname : String} {sig : Sig} {avs : List AV} {inst : List LSet}
    (h : instantiate env fname sig avs = .ok inst) :
    avs.length = sig.params.length ∧ ∃ cs, argContribs env.adts sig avs = some cs ∧
      instOK sig cs = true ∧ inst = instOf sig cs := by
  simp only [instantiate] at h
  split at h
  · simp [throw, throwThe, MonadExceptOf.throw] at h
  rename_i hl
  simp only [bne_iff_ne, ne_eq, Decidable.not_not] at hl
  split at h
  · simp [throw, throwThe, MonadExceptOf.throw] at h
  rename_i cs hcs
  split at h
  · rename_i hok
    simp only [pure, Except.pure, Except.ok.injEq] at h
    exact ⟨hl, cs, hcs, hok, h.symm⟩
  · split at h <;> simp [throw, throwThe, MonadExceptOf.throw] at h

theorem occ_length (adts : List AdtDecl) (t : Ty) : (t.occ adts).length = t.lts.length := by
  cases t with
  | leaf l =>
    cases l with
    | base b => simp [Ty.occ, Ty.lts, Leaf.lts]
    | ref k l p => cases p <;> simp [Ty.occ, Ty.lts, Leaf.lts, Pointee.lts, enumL]
  | adt a as => simp [Ty.occ, Ty.lts, enumL]

theorem argContribs_mem {sig : Sig} {avs : List AV} {cs} (h : argContribs env.adts sig avs = some cs)
    {i : Nat} (h1 : i < sig.params.length) (h2 : i < avs.length) :
    sig.params[i].erase = avs[i].ty.erase ∧
      ∀ dl sl, (dl, sl) ∈ sig.params[i].lts.zip avs[i].ty.lts → ∃ inv, (dl, avs[i].set sl, inv) ∈ cs := by
  simp only [argContribs, Option.map_eq_some_iff] at h
  obtain ⟨parts, hparts, rfl⟩ := h
  have hmem : (sig.params[i], avs[i]) ∈ sig.params.zip avs := by
    rw [List.mem_iff_getElem]; exact ⟨i, by simp; omega, by simp⟩
  obtain ⟨y, hfy, hy⟩ := mapM_some_mem hparts _ hmem
  simp only [Option.map_eq_some_iff, transfer] at hfy
  obtain ⟨pairs, hp, rfl⟩ := hfy
  split at hp
  · rename_i he
    simp only [Option.some.injEq] at hp
    subst hp
    refine ⟨he, fun dl sl hds => ?_⟩
    obtain ⟨j, hj, hje⟩ := List.mem_iff_getElem.mp hds
    have hjo : j < (sig.params[i].occ env.adts).length := by
      rw [occ_length]; simp at hj; omega
    refine ⟨(sig.params[i].occ env.adts)[j].2 && !holdsNoMut env.adts avs[i], List.mem_flatten.mpr ⟨_, hy, ?_⟩⟩
    rw [List.mem_map]
    refine ⟨((dl, sl), (sig.params[i].occ env.adts)[j]), ?_, rfl⟩
    rw [List.mem_iff_getElem]
    exact ⟨j, by rw [List.length_zip, occ_length]; simp at hj ⊢; omega, by simp [← hje]⟩
  · cases hp

theorem mem_ownSet {cs : List (Lt × LSet × Bool)} {i : Nat} {s : LSet} (hc : (.v i, s, false) ∈ cs) :
    ∀ L ∈ s, L ∈ ownSet cs i := by
  intro L hL
  simp only [ownSet, mem_unionAll', List.mem_filterMap]
  exact ⟨s, ⟨_, hc, by simp⟩, hL⟩

theorem mem_invSets {cs : List (Lt × LSet × Bool)} {i : Nat} {s : LSet} (hc : (.v i, s, true) ∈ cs) :
    s ∈ invSets cs i := by
  simp only [invSets, List.mem_filterMap]
  exact ⟨_, hc, by simp⟩

/-- What an argument at a callee lifetime brings is in that lifetime's base set. -/
theorem contrib_sub_baseSet {sig : Sig} {cs} (hok : instOK sig cs = true) {j : Nat} {s : LSet} {inv : Bool}
    (hc : (.v j, s, inv) ∈ cs) (hj : j < sig.nlts) : ∀ L ∈ s, L ∈ baseSet cs j := by
  intro L hL
  simp only [instOK, Bool.and_eq_true, List.all_eq_true, List.mem_range] at hok
  have hj' := hok.2 j hj
  cases inv with
  | false =>
    have hown := mem_ownSet hc L hL
    unfold baseSet
    split
    · rename_i s0 rest hinv
      rw [hinv] at hj'
      simp only [Bool.and_eq_true, LSet.sub_iff] at hj'
      exact hj'.1.2 L hown
    · exact hown
  | true =>
    have hs := mem_invSets hc
    unfold baseSet
    split
    · rename_i s0 rest hinv
      rw [hinv] at hj' hs
      simp only [Bool.and_eq_true, List.all_eq_true] at hj'
      rcases List.mem_cons.mp hs with rfl | hs
      · exact hL
      · exact (LSet.eqv_iff.mp (hj'.1.1 s hs)).1 L hL
    · rename_i hinv; rw [hinv] at hs; cases hs

theorem contrib_static {sig : Sig} {cs} (hok : instOK sig cs = true) {s : LSet} {inv : Bool}
    (hc : (.static, s, inv) ∈ cs) : s = [] := by
  simp only [instOK, Bool.and_eq_true, List.all_eq_true] at hok
  have := hok.1 _ hc
  simpa using this

/-- A lifetime that may stand for the result's lifetime brings only what the result's
instantiation holds. -/
theorem baseSet_sub_inst {sig : Sig} {cs} (hok : instOK sig cs = true) {a i : Nat} (ha : a < sig.nlts)
    (hi : i ∈ upClosure sig a) : ∀ L ∈ baseSet cs i, L ∈ (instOf sig cs).getD a [] := by
  intro L hL
  simp only [instOK, Bool.and_eq_true, List.all_eq_true, List.mem_range] at hok
  have ha' := hok.2 a ha
  simp only [instOf, List.getD_eq_getElem?_getD, List.getElem?_map, List.getElem?_range ha,
    Option.map_some, Option.getD_some]
  split
  · rename_i s0 rest hinv
    rw [hinv] at ha'
    simp only [Bool.and_eq_true, List.all_eq_true, LSet.sub_iff] at ha'
    exact ha'.2 i hi L hL
  · exact mem_unionAll'.mpr ⟨_, List.mem_map.mpr ⟨i, hi, rfl⟩, hL⟩

theorem occ_get {adts : List AdtDecl} {t : Ty} {k : Nat} {dl : Lt} {b : Bool}
    (h : (t.occ adts)[k]? = some (dl, b)) : t.lts[k]? = some dl := by
  cases t with
  | leaf l =>
    cases l with
    | base bb => simp [Ty.occ] at h
    | ref kk lt p =>
      cases k with
      | zero => simp [Ty.occ] at h; simp [Ty.lts, Leaf.lts, h.1]
      | succ k =>
        cases p with
        | base bb => simp [Ty.occ] at h
        | adt a as =>
          simp only [Ty.occ, List.getElem?_cons_succ, getElem?_enumL_map] at h
          split at h
          · rename_i hk; simp only [Option.some.injEq, Prod.mk.injEq] at h
            simp [Ty.lts, Leaf.lts, Pointee.lts, hk, h.1]
          · cases h
  | adt a as =>
    simp only [Ty.occ, getElem?_enumL_map] at h
    split at h
    · rename_i hk; simp only [Option.some.injEq, Prod.mk.injEq] at h
      simp [Ty.lts, hk, h.1]
    · cases h

theorem lts_length_of_erase {t u : Ty} (h : t.erase = u.erase) : t.lts.length = u.lts.length := by
  cases t with
  | leaf l =>
    cases u with
    | adt _ _ => simp [Ty.erase] at h
    | leaf l' =>
      cases l with
      | base b => cases l' <;> simp [Ty.erase, Leaf.erase] at h ⊢; simp [Ty.lts, Leaf.lts]
      | ref k lt p =>
        cases l' with
        | base b => simp [Ty.erase, Leaf.erase] at h
        | ref k' lt' p' =>
          simp only [Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.ref.injEq] at h
          simp only [Ty.lts, Leaf.lts, List.length_cons, Nat.add_right_cancel_iff]
          cases p <;> cases p' <;> simp [Pointee.erase] at h <;> simp [Pointee.lts]
          simpa using congrArg List.length h.2.2
  | adt a as =>
    cases u with
    | leaf _ => simp [Ty.erase] at h
    | adt a' as' =>
      simp only [Ty.erase, Ty.adt.injEq] at h
      simpa [Ty.lts] using congrArg List.length h.2

/-- An argument's contribution at one position of its parameter's type, with that position's
variance. -/
theorem argContribs_mem_at {sig : Sig} {avs : List AV} {cs} (h : argContribs env.adts sig avs = some cs)
    {i : Nat} (h1 : i < sig.params.length) (h2 : i < avs.length) {j : Nat} {dl sl : Lt} {inv : Bool}
    (hd : sig.params[i].lts[j]? = some dl) (hs : avs[i].ty.lts[j]? = some sl)
    (ho : (sig.params[i].occ env.adts)[j]? = some (dl, inv)) :
    (dl, avs[i].set sl, inv && !holdsNoMut env.adts avs[i]) ∈ cs := by
  simp only [argContribs, Option.map_eq_some_iff] at h
  obtain ⟨parts, hparts, rfl⟩ := h
  have hmem : (sig.params[i], avs[i]) ∈ sig.params.zip avs := by
    rw [List.mem_iff_getElem]; exact ⟨i, by simp; omega, by simp⟩
  obtain ⟨y, hfy, hy⟩ := mapM_some_mem hparts _ hmem
  simp only [Option.map_eq_some_iff, transfer] at hfy
  obtain ⟨pairs, hp, rfl⟩ := hfy
  split at hp
  · simp only [Option.some.injEq] at hp
    subst hp
    refine List.mem_flatten.mpr ⟨_, hy, List.mem_map.mpr ⟨((dl, sl), (dl, inv)), ?_, rfl⟩⟩
    exact List.mem_of_getElem? (List.getElem?_zip_eq_some.mpr ⟨List.getElem?_zip_eq_some.mpr ⟨hd, hs⟩, ho⟩)
  · cases hp

theorem mem_upClosure_self (sig : Sig) (b : Nat) : b ∈ upClosure sig b := by
  unfold upClosure
  suffices h : ∀ (l : List Nat) (acc : List Nat), b ∈ acc → b ∈ l.foldl (fun acc _ =>
      sig.outlives.foldl (fun acc (a, c) => if acc.contains c && !acc.contains a then acc ++ [a] else acc) acc) acc from
    h _ _ (List.mem_singleton_self b)
  intro l
  induction l with
  | nil => intro acc h; exact h
  | cons x l ih =>
    intro acc h
    refine ih _ ?_
    clear ih
    generalize sig.outlives = os
    induction os generalizing acc with
    | nil => exact h
    | cons p os ih2 =>
      simp only [List.foldl_cons]
      refine ih2 _ ?_
      split
      · exact List.mem_append_left _ h
      · exact h

/-- One round of `upClosure`. -/
def upStep (os : List (Nat × Nat)) (acc : List Nat) : List Nat :=
  os.foldl (fun acc (a, c) => if acc.contains c && !acc.contains a then acc ++ [a] else acc) acc

/-- No lifetime outlives a member of `C` without being one. -/
def UpClosed (os : List (Nat × Nat)) (C : List Nat) : Prop := ∀ p ∈ os, p.2 ∈ C → p.1 ∈ C

theorem upStep_mem (os : List (Nat × Nat)) : ∀ (acc : List Nat), ∀ x ∈ acc, x ∈ upStep os acc := by
  induction os with
  | nil => intro acc x h; exact h
  | cons p os ih =>
    intro acc x h
    simp only [upStep, List.foldl_cons] at ih ⊢
    refine ih _ x ?_
    split
    · exact List.mem_append_left _ h
    · exact h

theorem upStep_sub {os0 : List (Nat × Nat)} {C : List Nat} (hC : UpClosed os0 C) :
    ∀ (os : List (Nat × Nat)), (∀ p ∈ os, p ∈ os0) → ∀ (acc : List Nat), (∀ x ∈ acc, x ∈ C) →
      ∀ x ∈ upStep os acc, x ∈ C := by
  intro os
  induction os with
  | nil => intro _ acc h x hx; exact h x hx
  | cons p os ih =>
    intro hos acc h x hx
    simp only [upStep, List.foldl_cons] at ih hx
    refine ih (fun q hq => hos q (List.mem_cons_of_mem _ hq)) _ ?_ x hx
    split
    · rename_i hc
      simp only [Bool.and_eq_true, Bool.not_eq_true', List.contains_eq_mem,
        decide_eq_true_eq] at hc
      intro y hy
      rcases List.mem_append.mp hy with hy | hy
      · exact h y hy
      · rw [List.mem_singleton.mp hy]; exact hC p (hos p List.mem_cons_self) (h _ hc.1)
    · exact h

theorem upStep_grow (os : List (Nat × Nat)) : ∀ (acc : List Nat),
    acc.length ≤ (upStep os acc).length ∧
    (acc.length < (upStep os acc).length ∨ UpClosed os acc) := by
  induction os with
  | nil => intro acc; exact ⟨Nat.le_refl _, Or.inr fun p hp => by cases hp⟩
  | cons p os ih =>
    intro acc
    simp only [upStep, List.foldl_cons] at ih ⊢
    split
    · obtain ⟨h1, -⟩ := ih (acc ++ [p.1])
      simp only [List.length_append, List.length_singleton] at h1
      exact ⟨by omega, Or.inl (by omega)⟩
    · rename_i hc
      obtain ⟨h1, h2⟩ := ih acc
      refine ⟨h1, h2.imp_right fun hcl q hq hq2 => ?_⟩
      rcases List.mem_cons.mp hq with rfl | hq
      · simp only [Bool.and_eq_true, List.contains_eq_mem, Bool.not_eq_true', decide_eq_true_eq,
          decide_eq_false_iff_not, not_and, Classical.not_not] at hc
        exact hc hq2
      · exact hcl q hq hq2

theorem upStep_bound {n : Nat} (os : List (Nat × Nat)) (hos : ∀ p ∈ os, p.1 < n) : ∀ (acc : List Nat),
    acc.Nodup → (∀ x ∈ acc, x < n) → (upStep os acc).Nodup ∧ ∀ x ∈ upStep os acc, x < n := by
  induction os with
  | nil => intro acc h1 h2; exact ⟨h1, h2⟩
  | cons p os ih =>
    intro acc h1 h2
    simp only [upStep, List.foldl_cons] at ih ⊢
    refine ih (fun q hq => hos q (List.mem_cons_of_mem _ hq)) _ ?_ ?_
    · split
      · rename_i hc
        simp only [Bool.and_eq_true, List.contains_eq_mem, Bool.not_eq_true', decide_eq_true_eq,
          decide_eq_false_iff_not] at hc
        exact List.nodup_append.mpr ⟨h1, (by simp), fun x hx y hy => by
          rw [List.mem_singleton.mp hy]; rintro rfl; exact hc.2 hx⟩
      · exact h1
    · split
      · intro x hx
        rcases List.mem_append.mp hx with hx | hx
        · exact h2 x hx
        · rw [List.mem_singleton.mp hx]; exact hos p List.mem_cons_self
      · exact h2

theorem upIter_closed {n : Nat} (os : List (Nat × Nat)) (hos : ∀ p ∈ os, p.1 < n) :
    ∀ (l : List Nat) (acc : List Nat), acc.Nodup → (∀ x ∈ acc, x < n) → n < acc.length + l.length →
      UpClosed os (l.foldl (fun acc _ => upStep os acc) acc) := by
  intro l
  induction l with
  | nil =>
    intro acc h1 h2 h3
    have := List.Nodup.length_le_of_subset h1 (l₂ := List.range n) fun x hx => List.mem_range.mpr (h2 x hx)
    simp at this h3; omega
  | cons y l ih =>
    intro acc h1 h2 h3
    simp only [List.foldl_cons]
    obtain ⟨g1, g2⟩ := upStep_grow os acc
    obtain ⟨b1, b2⟩ := upStep_bound os hos acc h1 h2
    rcases g2 with g2 | g2
    · exact ih _ b1 b2 (by simp at h3; omega)
    · -- `acc` is already closed: later rounds add nothing
      have hsub : ∀ (l : List Nat) (acc' : List Nat), (∀ x ∈ acc', x ∈ acc) → (∀ x ∈ acc, x ∈ acc') →
          ∀ x, x ∈ l.foldl (fun acc _ => upStep os acc) acc' ↔ x ∈ acc := by
        intro l
        induction l with
        | nil => intro acc' h h' x; exact ⟨h x, h' x⟩
        | cons _ l ih2 =>
          intro acc' h h'
          exact ih2 _ (upStep_sub g2 os (fun p hp => hp) acc' h)
            (fun x hx => upStep_mem os acc' x (h' x hx))
      intro p hp hp2
      have e := hsub l (upStep os acc) (upStep_sub g2 os (fun p hp => hp) acc (fun x hx => hx))
        (fun x hx => upStep_mem os acc x hx)
      exact (e p.1).mpr (g2 p hp ((e p.2).mp hp2))

theorem upClosure_closed {sig : Sig} (hos : ∀ p ∈ sig.outlives, p.1 < sig.nlts) {b : Nat} (hb : b < sig.nlts) :
    UpClosed sig.outlives (upClosure sig b) :=
  upIter_closed (n := sig.nlts) sig.outlives hos _ [b] (by simp)
    (fun x hx => by rw [List.mem_singleton.mp hx]; exact hb) (by simp; omega)

theorem upClosure_sub {sig : Sig} {C : List Nat} (hC : UpClosed sig.outlives C) {b : Nat} (hb : b ∈ C) :
    ∀ x ∈ upClosure sig b, x ∈ C := by
  unfold upClosure
  suffices h : ∀ (l : List Nat) (acc : List Nat), (∀ x ∈ acc, x ∈ C) →
      ∀ x ∈ l.foldl (fun acc _ => upStep sig.outlives acc) acc, x ∈ C from
    h _ [b] (fun x hx => by rw [List.mem_singleton.mp hx]; exact hb)
  intro l
  induction l with
  | nil => intro acc h; exact h
  | cons _ l ih => intro acc h; exact ih _ (upStep_sub hC _ (fun p hp => hp) acc h)

/-- `'a: 'b` read through `upClosure` is transitive. -/
theorem upClosure_trans {sig : Sig} (hos : ∀ p ∈ sig.outlives, p.1 < sig.nlts) {a i : Nat}
    (ha : a < sig.nlts) (hi : i ∈ upClosure sig a) : ∀ x ∈ upClosure sig i, x ∈ upClosure sig a :=
  upClosure_sub (upClosure_closed hos ha) hi

/-- At an invariant contribution, the argument's set and the base set hold the same loans. -/
theorem inv_baseSet {sig : Sig} {cs} (hok : instOK sig cs = true) {j : Nat} {s : LSet}
    (hc : (.v j, s, true) ∈ cs) (hj : j < sig.nlts) : ∀ L, L ∈ s ↔ L ∈ baseSet cs j := by
  intro L
  refine ⟨contrib_sub_baseSet hok hc hj L, fun hL => ?_⟩
  simp only [instOK, Bool.and_eq_true, List.all_eq_true, List.mem_range] at hok
  have hj' := hok.2 j hj
  have hs := mem_invSets hc
  unfold baseSet at hL
  split at hL
  · rename_i s0 rest hinv
    rw [hinv] at hj' hs
    simp only [Bool.and_eq_true, List.all_eq_true] at hj'
    rcases List.mem_cons.mp hs with rfl | hs
    · exact hL
    · exact (LSet.eqv_iff.mp (hj'.1.1 s hs)).2 L hL
  · rename_i hinv; rw [hinv] at hs; cases hs

/-- A lifetime with an invariant contribution is instantiated with its base set. -/
theorem inst_eq_base {sig : Sig} {cs} {a : Nat} {s : LSet} (hc : (.v a, s, true) ∈ cs) (ha : a < sig.nlts) :
    (instOf sig cs).getD a [] = baseSet cs a := by
  have hs := mem_invSets hc
  simp only [instOf, List.getD_eq_getElem?_getD, List.getElem?_map, List.getElem?_range ha,
    Option.map_some, Option.getD_some]
  unfold baseSet
  split
  · rfl
  · rename_i hinv; rw [hinv] at hs; cases hs

/-- The outlives bounds of a signature name its lifetime parameters. -/
theorem sigOK_outlives {adts : List AdtDecl} {sig : Sig} (h : sigOK adts sig = true) :
    ∀ p ∈ sig.outlives, p.1 < sig.nlts := by
  simp only [sigOK, Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq] at h
  exact fun p hp => (h.2 p hp).1

/-- A lifetime that outlives `'a` is instantiated with a part of `'a`'s set. -/
theorem inst_sub_inst {sig : Sig} {cs} (hok : instOK sig cs = true)
    (hos : ∀ p ∈ sig.outlives, p.1 < sig.nlts) {a i : Nat} (ha : a < sig.nlts)
    (hi : i ∈ upClosure sig a) : ∀ L ∈ (instOf sig cs).getD i [], L ∈ (instOf sig cs).getD a [] := by
  intro L hL
  by_cases hin : i < sig.nlts
  · simp only [instOf, List.getD_eq_getElem?_getD, List.getElem?_map, List.getElem?_range hin,
      Option.map_some, Option.getD_some] at hL
    split at hL
    · rename_i s0 rest hinv
      have hs : (Lt.v i, s0, true) ∈ cs := by
        have : s0 ∈ invSets cs i := by rw [hinv]; exact List.mem_cons_self
        simp only [invSets, List.mem_filterMap] at this
        obtain ⟨⟨fl, s, inv⟩, hm, he⟩ := this
        by_cases h1 : (fl == Lt.v i && inv) = true
        · simp only [h1, ite_true, Option.some.injEq] at he
          simp only [Bool.and_eq_true, beq_iff_eq] at h1
          obtain ⟨rfl, rfl⟩ := h1; subst he; exact hm
        · simp [h1] at he
      exact baseSet_sub_inst hok ha hi L ((inv_baseSet hok hs hin L).mp hL)
    · obtain ⟨s, hs, hLs⟩ := mem_unionAll'.mp hL
      obtain ⟨j, hj, rfl⟩ := List.mem_map.mp hs
      exact baseSet_sub_inst hok ha (upClosure_trans hos ha hi j hj) L hLs
  · simp [instOf, List.getD_eq_getElem?_getD, List.getElem?_map, List.getElem?_range, hin] at hL

/-- The result's type is well formed, by `sigOK`. -/
theorem sigOK_result {adts : List AdtDecl} {sig : Sig} (h : sigOK adts sig = true) :
    tyOK adts sig.nlts sig.result = true := by
  simp only [sigOK, Bool.and_eq_true] at h; exact h.1.2

/-! Calls: the semantics' side. -/

theorem allocLocals_spec : ∀ (vals : List Val) (m : Mem),
    (allocLocals m vals).2 = List.range' m.nextA vals.length ∧
    (allocLocals m vals).1.nextA = m.nextA + vals.length ∧
    (allocLocals m vals).1.loans = m.loans ∧
    (allocLocals m vals).1.nextL = m.nextL ∧
    (∀ i (hi : i < vals.length), (allocLocals m vals).1.allocs (m.nextA + i) =
      some { live := true, cells := [vals[i]] }) ∧
    (∀ aid, (aid < m.nextA ∨ m.nextA + vals.length ≤ aid) → (allocLocals m vals).1.allocs aid = m.allocs aid)
  | [], m => by simp [allocLocals]
  | v :: vs, m => by
    obtain ⟨h1, h2, h3, h4, h5, h6⟩ :=
      allocLocals_spec vs (setHomes (newAlloc m [v]).1 v (newAlloc m [v]).2)
    have hA : (setHomes (newAlloc m [v]).1 v (newAlloc m [v]).2).nextA = m.nextA + 1 := rfl
    have hal : ∀ aid, (setHomes (newAlloc m [v]).1 v (newAlloc m [v]).2).allocs aid =
        if aid = m.nextA then some { live := true, cells := [v] } else m.allocs aid := by
      intro aid; simp [setHomes, newAlloc, upd]
    simp only [allocLocals]
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
    · rw [h1, hA]; simp [newAlloc, List.range'_succ]
    · rw [h2, hA]; simp; omega
    · rw [h3]; rfl
    · rw [h4]; rfl
    · intro i hi
      cases i with
      | zero =>
        rw [h6 _ (by rw [hA]; omega), hal]; simp
      | succ i =>
        have := h5 i (by simp at hi; omega)
        rw [hA, show m.nextA + 1 + i = m.nextA + (i + 1) by omega] at this
        rw [this]; simp
    · intro aid haid
      rw [h6 _ (by rw [hA]; simp at haid; omega), hal]
      have : aid ≠ m.nextA := by simp at haid; omega
      simp [this]

theorem allocLocals_toks : ∀ (vals : List Val) (m : Mem) t r, m.toks t = some r → r.alive = true →
    ∃ r', (allocLocals m vals).1.toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind
  | [], m, t, r, h, ha => ⟨r, h, ha, rfl⟩
  | v :: vs, m, t, r, h, ha => by
    simp only [allocLocals]
    obtain ⟨r1, h1, a1, k1⟩ := setHomes_toks (newAlloc m [v]).1 v (newAlloc m [v]).2 t r h ha
    obtain ⟨r2, h2, a2, k2⟩ := allocLocals_toks vs _ t r1 h1 a1
    exact ⟨r2, h2, a2, k2.trans k1⟩

theorem allocLocals_eqv : ∀ (vals : List Val) (m : Mem) t tr, Live m.toks t tr →
    ∃ tr', Live (allocLocals m vals).1.toks t tr' ∧ TokEqv tr tr'
  | [], m, t, tr, h => ⟨tr, h, rfl, rfl, rfl, rfl⟩
  | v :: vs, m, t, tr, h => by
    simp only [allocLocals]
    have ht : (newAlloc m [v]).1.toks = m.toks := rfl
    have h1 : Live (setHomes (newAlloc m [v]).1 v (newAlloc m [v]).2).toks t
        (if v.toks.contains t then { tr with home := (newAlloc m [v]).2 } else tr) := by
      unfold Live; rw [setHomes_toks_eq, ht, h.1]; split <;> simp [h.2]
    obtain ⟨r2, h2, k, a, lo, hi⟩ := allocLocals_eqv vs _ t _ h1
    refine ⟨r2, h2, ?_⟩
    by_cases hc : v.toks.contains t = true
    · simp only [hc, ite_true] at k a lo hi; exact ⟨k, a, lo, hi⟩
    · simp only [hc, Bool.false_eq_true, ite_false] at k a lo hi; exact ⟨k, a, lo, hi⟩

theorem freeAll_nextT : ∀ (la : List Nat) (m : Mem), (freeAll m la).nextT = m.nextT
  | [], m => rfl
  | a :: la, m => by simp only [freeAll]; rw [freeAll_nextT la]; rfl

theorem isLive_freeAll : ∀ {la : List Nat} {m : Mem} {b : Nat}, b ∈ la → isLive (freeAll m la) b = false
  | a :: la, m, b, hb => by
    simp only [Sem.freeAll]
    by_cases hin : b ∈ la
    · exact isLive_freeAll hin
    · have hba : b = a := by
        rcases List.mem_cons.mp hb with h | h
        · exact h
        · exact absurd h hin
      subst hba
      obtain ⟨-, -, -, -, f5, -⟩ := freeAll_spec la (freeAlloc m b)
      unfold isLive; rw [f5 b hin]
      simp only [Sem.freeAlloc, ite_true]
      cases m.allocs b <;> rfl

theorem HeapInv.freeAll {m : Mem} (h : HeapInv m) (la : List Nat) : HeapInv (Sem.freeAll m la) := by
  obtain ⟨f1, -, -, f4, f5, -⟩ := freeAll_spec la m
  refine h.of_cells (by rw [f1]; exact Deact.refl _) (by rw [f4]; exact TokEqv.rfl') (fun _ rp _ hl => ?_)
    fun _ _ _ _ _ _ _ _ _ _ _ _ _ _ => ⟨cellAt_freeAll _ _ _, Or.inl (cellAt_freeAll _ _ _)⟩
  by_cases hb : rp.addr.aid ∈ la
  · rw [isLive_freeAll hb] at hl; cases hl
  · unfold isLive at hl ⊢; rw [f5 _ hb] at hl; exact hl

theorem TokInv.freeAll {fr2 : Frame} {stk : List SFrame} {m2 : Mem} (h : TokInv (allLa fr2 stk) m2)
    (hlas : (allLa fr2 stk).Nodup) : TokInv (keepLa stk) (freeAll m2 fr2.la) := by
  obtain ⟨f1, f2, f3, f4, f5, f6⟩ := freeAll_spec fr2.la m2
  have hnot : ∀ b ∈ keepLa stk, b ∉ fr2.la := fun b hb hin => nodup_append_disj hlas hin hb
  refine ⟨⟨?_, ?_, ?_, ?_, ?_⟩, by rw [f4]; exact h.ivl, h.heap.of fun b hb hl => ?_⟩
  rotate_right
  · have hnf : b ∉ fr2.la := fun hin => by rw [isLive_freeAll hin] at hl; cases hl
    exact ⟨fun hin => by
      rcases List.mem_append.mp hin with h' | h'
      · exact hnf h'
      · exact hb h', f5 b hnf⟩
  · intro aid hK al hal w hw
    rw [f5 aid (hnot aid hK)] at hal
    rw [f4]; exact h.homes aid (List.mem_append_right _ hK) al hal w hw
  · intro t ht; rw [f4]; rw [freeAll_nextT] at ht; exact h.fresh t ht
  · intro t r h1 h2
    rw [f4] at h1
    obtain ⟨ha, hn⟩ := h.aid t r h1 h2
    exact ⟨by rw [f2]; exact ha, fun hk => hn (List.mem_append_right _ hk)⟩
  · intro t r h1 h2 h3
    rw [f4] at h1
    have hn := (h.aid t r h1 h2).2
    have hl := h.live t r h1 h2 h3
    simp only [isLive] at hl ⊢
    rw [f5 _ (fun hin => hn (List.mem_append_left _ hin))]; exact hl
  · rw [f4]; exact h.uniq

theorem Flight.freeAll {fr2 : Frame} {stk : List SFrame} {m2 : Mem} {ts : List Nat}
    (h : Flight (allLa fr2 stk) m2 ts) (hlas : (allLa fr2 stk).Nodup) :
    Flight (keepLa stk) (freeAll m2 fr2.la) ts := by
  obtain ⟨-, -, -, -, f5, -⟩ := freeAll_spec fr2.la m2
  refine ⟨h.1, fun t ht ⟨aid, hK, al, hal, w, hw, htw⟩ => h.2 t ht ⟨aid, List.mem_append_right _ hK, al, ?_, w, hw, htw⟩⟩
  rw [← f5 aid (fun hin => nodup_append_disj hlas hin hK)]; exact hal

theorem TokInv.perm {K K' : List Nat} {m : Mem} (h : TokInv K m) (hK : ∀ b, b ∈ K' ↔ b ∈ K) : TokInv K' m :=
  ⟨⟨fun aid ha => h.homes aid ((hK aid).mp ha), h.fresh,
   fun t r h1 h2 => ⟨(h.aid t r h1 h2).1, fun hin => (h.aid t r h1 h2).2 ((hK _).mp hin)⟩, h.live, h.uniq⟩, h.ivl,
   h.heap.of fun b hb _ => ⟨fun hin => hb ((hK b).mpr hin), rfl⟩⟩

/-- A new local's storage, holding a value in flight. -/
theorem TokInv.newLocal {K : List Nat} {m : Mem} {v : Val} {vs : List Val} (h : TokInv K m)
    (hfl : Flight K m (v.toks ++ vs.flatMap Val.toks))
    (hex : ∀ t ∈ v.toks ++ vs.flatMap Val.toks, ∃ r, m.toks t = some r ∧ r.alive = true)
    (hlt : ∀ b ∈ K, b < m.nextA) :
    TokInv (m.nextA :: K) (setHomes (newAlloc m [v]).1 v m.nextA) ∧
      Flight (m.nextA :: K) (setHomes (newAlloc m [v]).1 v m.nextA) (vs.flatMap Val.toks) ∧
      (∀ t ∈ vs.flatMap Val.toks, ∃ r, (setHomes (newAlloc m [v]).1 v m.nextA).toks t = some r ∧
        r.alive = true) ∧
      (∀ b ∈ m.nextA :: K, b < (setHomes (newAlloc m [v]).1 v m.nextA).nextA) := by
  have hal : ∀ aid, (setHomes (newAlloc m [v]).1 v m.nextA).allocs aid =
      if aid = m.nextA then some { live := true, cells := [v] } else m.allocs aid := by
    intro aid; simp [setHomes, newAlloc, upd]
  have htk : (setHomes (newAlloc m [v]).1 v m.nextA).toks = (setHomes m v m.nextA).toks := rfl
  have hnd := List.nodup_append.mp hfl.1
  refine ⟨⟨⟨?_, ?_, ?_, ?_, ?_⟩, by rw [htk]; exact h.ivl.setHomes v m.nextA,
    h.heap.of fun b hb _ => ⟨fun hin => hb (List.mem_cons_of_mem _ hin), by
      rw [hal]; simp [show b ≠ m.nextA from fun he => hb (he ▸ List.mem_cons_self)]⟩⟩, ⟨hnd.2.1, ?_⟩, ?_, ?_⟩
  · intro aid hK al hal' w hw
    rw [hal] at hal'
    rw [htk]
    split at hal'
    · rename_i hae; subst hae
      simp only [Option.some.injEq] at hal'; subst hal'
      simp at hw; subst hw
      refine ⟨hnd.1, fun t ht => ?_⟩
      obtain ⟨r, hr, hra⟩ := hex t (List.mem_append_left _ ht)
      exact ⟨{ r with home := m.nextA }, by rw [setHomes_toks_eq]; simp [hr, ht], rfl, hra⟩
    · rename_i hne
      have hK0 : aid ∈ K := by
        rcases List.mem_cons.mp hK with h | h
        · exact absurd h hne
        · exact h
      obtain ⟨hnd0, hall⟩ := h.homes aid hK0 al hal' w hw
      refine ⟨hnd0, fun t ht => ?_⟩
      have htv : t ∉ v.toks := fun htv => hfl.2 t (List.mem_append_left _ htv) ⟨aid, hK0, al, hal', w, hw, ht⟩
      obtain ⟨r, hr, hh⟩ := hall t ht
      exact ⟨r, by rw [setHomes_toks_eq]; simp [hr, htv], hh⟩
  · intro t ht
    rw [htk, setHomes_toks_eq]; simp [h.fresh t ht]
  · intro t r' h1 h2
    rw [htk] at h1
    obtain ⟨r, hr, -, ha, hd, -⟩ := setHomes_toks_some h1
    rw [ha] at h2
    obtain ⟨hlt0, hn⟩ := h.aid t r hr h2
    refine ⟨by rw [hd]; show _ < m.nextA + 1; omega, fun hin => ?_⟩
    rcases List.mem_cons.mp hin with h' | h'
    · rw [hd] at h'; omega
    · rw [hd] at h'; exact hn h'
  · intro t r' h1 h2 h3
    rw [htk] at h1
    obtain ⟨r, hr, hk, ha, hd, -⟩ := setHomes_toks_some h1
    rw [ha] at h2; rw [hk] at h3
    have hl := h.live t r hr h2 h3
    have hne : r.aid ≠ m.nextA := by have := (h.aid t r hr h2).1; omega
    simp only [isLive] at hl ⊢
    rw [hal, hd]; simp only [hne, ite_false]; exact hl
  · intro t t' r1 r2 h1 h2 a1 a2 w1 w2 hd
    rw [htk] at h1 h2
    obtain ⟨r, hr, hk, ha, hd1, -⟩ := setHomes_toks_some h1
    obtain ⟨r', hr', hk', ha', hd2, -⟩ := setHomes_toks_some h2
    rw [ha] at a1; rw [ha'] at a2; rw [hk] at w1; rw [hk'] at w2
    exact h.uniq t t' r r' hr hr' a1 a2 w1 w2 (by rw [← hd1, ← hd2, hd])
  · intro t ht ⟨aid, hK, al, hal', w, hw, htw⟩
    rw [hal] at hal'
    split at hal'
    · simp only [Option.some.injEq] at hal'; subst hal'
      simp at hw; subst hw
      exact hnd.2.2 t htw t ht rfl
    · rename_i hne
      have hK0 : aid ∈ K := by
        rcases List.mem_cons.mp hK with h | h
        · exact absurd h hne
        · exact h
      exact hfl.2 t (List.mem_append_right _ ht) ⟨aid, hK0, al, hal', w, hw, htw⟩
  · intro t ht
    obtain ⟨r, hr, hra⟩ := hex t (List.mem_append_right _ ht)
    have htv : t ∉ v.toks := fun htv => hnd.2.2 t htv t ht rfl
    exact ⟨r, by rw [htk, setHomes_toks_eq]; simp [hr, htv], hra⟩
  · intro b hb
    show b < m.nextA + 1
    rcases List.mem_cons.mp hb with h' | h'
    · omega
    · have := hlt b h'; omega

theorem TokInv.allocLocals : ∀ (vals : List Val) {K : List Nat} {m : Mem}, TokInv K m →
    Flight K m (vals.flatMap Val.toks) → (∀ t ∈ vals.flatMap Val.toks, ∃ r, m.toks t = some r ∧ r.alive = true) →
    (∀ b ∈ K, b < m.nextA) → TokInv ((allocLocals m vals).2 ++ K) (allocLocals m vals).1
  | [], K, m, h, _, _, _ => by simpa [Sem.allocLocals] using h
  | v :: vs, K, m, h, hfl, hex, hlt => by
    simp only [List.flatMap_cons] at hfl hex
    obtain ⟨h1, h2, h3, h4⟩ := h.newLocal hfl hex hlt
    have := TokInv.allocLocals vs h1 h2 h3 h4
    simp only [Sem.allocLocals]
    refine this.perm fun b => ?_
    rw [List.cons_append]
    exact List.perm_middle.mem_iff.symm

theorem flatMap_filter_unique {α} {f : α → List Nat} {P : Nat → Bool} :
    ∀ {l : List α}, ((l.flatMap f).filter P).Nodup → ∀ {i j p} (hi : i < l.length) (hj : j < l.length),
      p ∈ f l[i] → p ∈ f l[j] → P p = true → i = j
  | [], _, i, j, p, hi, _, _, _, _ => by simp at hi
  | a :: l, hn, i, j, p, hi, hj, h1, h2, hP => by
    simp only [List.flatMap_cons, List.filter_append] at hn
    obtain ⟨-, hn2, hd⟩ := List.nodup_append.mp hn
    have hin : ∀ k (hk : k < l.length), p ∈ f l[k] → p ∈ (l.flatMap f).filter P := fun k hk h =>
      List.mem_filter.mpr ⟨List.mem_flatMap.mpr ⟨_, List.getElem_mem hk, h⟩, hP⟩
    cases i with
    | zero =>
      cases j with
      | zero => rfl
      | succ j =>
        exact absurd rfl (hd p (List.mem_filter.mpr ⟨h1, hP⟩) p (hin j (by simp at hj; omega) h2))
    | succ i =>
      cases j with
      | zero =>
        exact absurd rfl (hd p (List.mem_filter.mpr ⟨h2, hP⟩) p (hin i (by simp at hi; omega) h1))
      | succ j =>
        have := flatMap_filter_unique hn2 (by simp at hi; omega) (by simp at hj; omega) h1 h2 hP
        omega

theorem flatMap_filter_nodup_get {α} {f : α → List Nat} {P : Nat → Bool} :
    ∀ {l : List α}, ((l.flatMap f).filter P).Nodup → ∀ i (hi : i < l.length), ((f l[i]).filter P).Nodup
  | [], _, i, hi => by simp at hi
  | a :: l, hn, i, hi => by
    simp only [List.flatMap_cons, List.filter_append] at hn
    obtain ⟨hn1, hn2, -⟩ := List.nodup_append.mp hn
    cases i with
    | zero => exact hn1
    | succ i => exact flatMap_filter_nodup_get hn2 i (by simp at hi; omega)

/-- A reference in the cells after allocating the locals: an old one, or one of the new
locals' values at field `pos.fld` of its single cell. -/
theorem RefAt_allocLocals {vals : List Val} {m : Mem} {pos p} (h : RefAt (allocLocals m vals).1 pos p) :
    RefAt m pos p ∨ ∃ i, ∃ hi : i < vals.length, pos.aid = m.nextA + i ∧ pos.idx = 0 ∧
      LoanIn vals[i] none pos.fld p := by
  obtain ⟨-, -, -, -, h5, h6⟩ := allocLocals_spec vals m
  obtain ⟨hl, a, hc⟩ := h
  rcases pos with ⟨pa, pidx, pf⟩
  by_cases hr : pa < m.nextA ∨ m.nextA + vals.length ≤ pa
  · left
    have he := h6 _ hr
    refine ⟨?_, a, ?_⟩
    · unfold isLive at hl ⊢; simp only at hl ⊢; rw [he] at hl; exact hl
    · unfold cellAt at hc ⊢; simp only at hc ⊢; rw [he] at hc; exact hc
  · right
    have hi : pa - m.nextA < vals.length := by omega
    have hpa : pa = m.nextA + (pa - m.nextA) := by omega
    refine ⟨pa - m.nextA, hi, hpa, ?_⟩
    have hal := h5 _ hi
    rw [← hpa] at hal
    unfold cellAt at hc; simp only [hal] at hc
    cases pidx with
    | succ n => simp at hc
    | zero =>
      refine ⟨rfl, ?_⟩
      cases pf with
      | none =>
        simp at hc
        exact Or.inl ⟨rfl, a, hc⟩
      | some j =>
        cases hv : vals[pa - m.nextA] with
        | con tg fs =>
          rw [hv] at hc
          simp only [Option.bind_eq_bind, Option.bind_some, List.getElem?_cons_zero,
            Option.map_eq_some_iff] at hc
          obtain ⟨lv, hlv, he⟩ := hc
          cases he
          exact Or.inr ⟨rfl, tg, fs, j, a, rfl, rfl, hlv⟩
        | uninit => rw [hv] at hc; simp at hc
        | lf x => rw [hv] at hc; simp at hc

/-- The callee's view of its signature, before it has storage. -/
def sigEnv (P : Program) (fd : FnDecl) : Env := { adts := P.adts, fns := P.fns, fn := fd, sites := [] }


/-- What a call needs: the suspended frames' invariants, symbolic loans that stand for their
sites, and arguments of the parameter types. -/
structure CallPre (P : Program) (fd : FnDecl) (stk : List SFrame) (ext : Ext) (m : Mem) (vs : List Val) :
    Prop where
  outer : ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m
  gmem : GMem m
  las : (keepLa stk).Nodup
  lt : ∀ b ∈ keepLa stk, b < m.nextA
  ground : Ground ext stk
  sground : StackGround stk
  adts : ∀ F ∈ stk, F.env.adts = P.adts
  len : vs.length = fd.sig.params.length
  args : ∀ i (h1 : i < vs.length) (h2 : i < fd.sig.params.length),
    ValOK (sigEnv P fd) noFrame ext m (initSets fd.sig) fd.sig.params[i] vs[i]
  tok : TokInv (keepLa stk) m
  flight : Flight (keepLa stk) m (vs.flatMap Val.toks)
  refs : RefInv m
  /-- The arguments' `&mut` loans are held once, by no cell, and no chain held by the
  arguments or a suspended frame was taken through one of them. -/
  unp : Unpinned (sigEnv P fd) stk noFrame [] [] m vs
  hinv : HeapInv m
  /-- The suspended frames' locals, and each argument's `&mut` leaves to them, at each
  pointee lifetime's own loan. -/
  w : InvW stk m
  vw : ∀ i (h1 : i < vs.length) (h2 : i < fd.sig.params.length),
    ValW stk m (sigEnv P fd) noFrame ext (initSets fd.sig) fd.sig.params[i] vs[i]
  /-- The suspended frames' locals, and each argument's `&mut` leaves to records and sums, against
  the strict ancestors of their loans that the suspended frames hold. -/
  b : InvB stk m
  vb : ∀ i (h1 : i < vs.length) (h2 : i < fd.sig.params.length),
    ValB stk m (sigEnv P fd) noFrame ext (initSets fd.sig) fd.sig.params[i] vs[i]
  /-- What the arguments' references point at is typed in the parameters' sets. -/
  tgt : ∀ i (h1 : i < vs.length) (h2 : i < fd.sig.params.length),
    TgtOK (sigEnv P fd) noFrame ext m (initSets fd.sig) fd.sig.params[i] vs[i]
  /-- No chain held by an argument's target was taken through an argument's `&mut` loan. -/
  tedge : ∀ p ∈ mutLoans m vs, ∀ i (h1 : i < vs.length) (h2 : i < fd.sig.params.length),
    NoEdge m (TgtLoan P.adts m fd.sig.params[i] vs[i]) p
  /-- The lifetime parameters' meanings respect the outlives bounds. -/
  outl : ExtOutl ext fd.sig

/-- What a call gives back: the suspended frames' invariants, and a result that borrows only
what the parameters allowed. -/
def CallPost (P : Program) (fd : FnDecl) (stk : List SFrame) (ext : Ext) (m : Mem) (v : Val) : Prop :=
  (∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m) ∧ GMem m ∧ (∀ b ∈ keepLa stk, b < m.nextA) ∧
    ValOK (sigEnv P fd) noFrame ext m (retSets fd.sig) fd.sig.result v ∧
    TokInv (keepLa stk) m ∧ Flight (keepLa stk) m v.toks ∧ RefInv m ∧
    Unpinned (sigEnv P fd) stk noFrame [] [] m [v] ∧ HeapInv m ∧ InvW stk m ∧
    ValW stk m (sigEnv P fd) noFrame ext (initSets fd.sig) fd.sig.result v ∧
    InvB stk m ∧ ValB stk m (sigEnv P fd) noFrame ext (initSets fd.sig) fd.sig.result v ∧
    TgtOK (sigEnv P fd) noFrame ext m (retSets fd.sig) fd.sig.result v ∧
    ∀ p ∈ mutLoans m [v], NoEdge m (TgtLoan P.adts m fd.sig.result v) p

theorem paramsOK_get {fd : FnDecl} (h : paramsOK fd = true) {i : Nat} (hi : i < fd.sig.params.length) :
    ∃ loc, fd.locals[i]? = some loc ∧ loc.ty = fd.sig.params[i] ∧ loc.nslots = fd.sig.nlts := by
  simp only [paramsOK, List.all_eq_true, List.mem_range] at h
  have := h i hi
  split at this
  · rename_i loc t hloc ht
    simp only [Bool.and_eq_true, beq_iff_eq] at this
    rw [List.getElem?_eq_getElem hi] at ht; cases ht
    exact ⟨loc, hloc, this.1, this.2⟩
  · simp at this

theorem paramsOK_len {fd : FnDecl} (h : paramsOK fd = true) : fd.sig.params.length ≤ fd.locals.length := by
  by_cases hl : fd.sig.params.length ≤ fd.locals.length
  · exact hl
  · obtain ⟨loc, hloc, -⟩ := paramsOK_get h (i := fd.locals.length) (by omega)
    simp at hloc

theorem ground_lt {ext : Ext} {stk : List SFrame} {m : Mem} (hg : Ground ext stk)
    (hm : ∀ F ∈ stk, F.fr.la.length = F.env.N) (hlt : ∀ b ∈ keepLa stk, b < m.nextA) {i k a pt}
    (h : ext.wit i k a pt) : a.aid < m.nextA :=
  hlt _ (hg.aid_mem hm h)

/-- The callee's invariant at entry. -/
theorem entry_inv {P : Program} {fd : FnDecl} {body : Stmt} {stk : List SFrame} {ext : Ext} {m : Mem}
    {vs : List Val} {f : Nat} (hpre : CallPre P fd stk ext m vs) (hpar : paramsOK fd = true) (L : List Nat) :
    Inv (mkEnv P fd body) ext stk L (initialState fd)
      { fn := f, la := (allocLocals m (vs ++ List.replicate (fd.locals.length - vs.length) .uninit)).2 }
      (allocLocals m (vs ++ List.replicate (fd.locals.length - vs.length) .uninit)).1 := by
  generalize hvals : vs ++ List.replicate (fd.locals.length - vs.length) .uninit = vals
  have hpl := paramsOK_len hpar
  have hvl : vals.length = fd.locals.length := by
    rw [← hvals, List.length_append, List.length_replicate]; have := hpre.len; omega
  obtain ⟨h1, h2, h3, h4, h5, h6⟩ := allocLocals_spec vals m
  have hN : (mkEnv P fd body).N = fd.locals.length := rfl
  have hG := hpre.gmem
  have hla : ∀ x (hx : x < fd.locals.length), ((allocLocals m vals).2)[x]'(by rw [h1]; simp; omega) = m.nextA + x := by
    intro x hx; simp only [h1, List.getElem_range']; omega
  have hmlen : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F hF => (hpre.outer F hF).mem.la_len
  have hfresh : ∀ b ∈ (allocLocals m vals).2, m.nextA ≤ b := by
    intro b hb; rw [h1] at hb; simp [List.mem_range'] at hb; omega
  have hM : MemOK (mkEnv P fd body) { fn := f, la := (allocLocals m vals).2 } (allocLocals m vals).1 := by
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    · simp [h1, hvl, hN]
    · rw [h1]; exact List.nodup_range' _
    · intro x hx
      have hx' : x < fd.locals.length := by simp only [h1] at hx; simp at hx; omega
      simp only [hla x hx']
      exact ⟨_, h5 x (by omega)⟩
    · intro x hx
      have hx' : x < fd.locals.length := by simp only [h1] at hx; simp at hx; omega
      simp only [hla x hx', h2]; omega
    · intro aid haid
      rw [h2] at haid
      rw [h6 aid (Or.inr (by omega))]
      exact hG.allocs_fresh aid (by omega)
    · intro l hl; rw [h3]; exact hG.loans_fresh l (by rw [h4] at hl; exact hl)
    · exact hG.loans.congr h3 (by rw [h2]; omega)
    · intro d rd q rq hd _ _ _ hin
      rw [h3] at hd
      have := hG.aid_lt d rd hd; have := hfresh _ hin; omega
    · intro l r h hact _ z hz hza
      rw [h3] at h
      have := hG.aid_lt l r h
      have hin : r.addr.aid ∈ (allocLocals m vals).2 := by rw [hza]; exact List.getElem_mem hz
      have := hfresh _ hin
      omega
  have hloans : vals.flatMap Val.loans = vs.flatMap Val.loans := by
    rw [← hvals, List.flatMap_append]
    suffices h : ∀ n, (List.replicate n Val.uninit).flatMap Val.loans = [] by rw [h, List.append_nil]
    intro n; induction n with
    | zero => rfl
    | succ n ih => rw [List.replicate_succ, List.flatMap_cons, ih]; rfl
  have hvi : ∀ i (hi : i < vals.length) p, p ∈ vals[i].loans → ∃ hv : i < vs.length, p ∈ vs[i].loans := by
    intro i hi p hp
    by_cases hiv : i < vs.length
    · refine ⟨hiv, ?_⟩
      have : vals[i] = vs[i] := by simp [← hvals, List.getElem_append_left hiv]
      rwa [this] at hp
    · exfalso
      have : vals[i] = .uninit := by simp [← hvals, List.getElem_append, hiv]
      rw [this] at hp; simp [Val.loans] at hp
  have hinvs : ∀ i (hi : i < vals.length) p, p ∈ vals[i].loans → p ∈ vs.flatMap Val.loans := by
    intro i hi p hp
    rw [← hloans]; exact List.mem_flatMap.mpr ⟨_, List.getElem_mem hi, hp⟩
  have hmutvs : ∀ p, p ∈ vs.flatMap Val.loans → MutL m p → p ∈ mutLoans m vs := fun p hp hm =>
    List.mem_filter.mpr ⟨hp, isMutB_iff.mpr hm⟩
  have hRA : ∀ pos p, RefAt (allocLocals m vals).1 pos p → RefAt m pos p ∨
      (p ∈ vs.flatMap Val.loans ∧ ∃ i, ∃ hi : i < vals.length, pos.aid = m.nextA + i ∧ pos.idx = 0 ∧
        LoanIn vals[i] none pos.fld p) := by
    intro pos p hr
    rcases RefAt_allocLocals hr with h | ⟨i, hi, h⟩
    · exact Or.inl h
    · exact Or.inr ⟨hinvs i hi p h.2.2.mem, i, hi, h⟩
  have hmutM : ∀ p, MutL (allocLocals m vals).1 p → MutL m p := by
    intro p hp; unfold MutL at hp ⊢; rw [h3] at hp; exact hp
  have hrefs : RefInv (allocLocals m vals).1 := by
    constructor
    · intro pos l hr
      rw [h3]
      rcases hRA pos l hr with h | ⟨hl, -⟩
      · exact hpre.refs.ex pos l h
      · obtain ⟨v, hv, hlv⟩ := List.mem_flatMap.mp hl
        obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hv
        obtain ⟨lt, hc⟩ := ValOK.chain (hpre.args i hi (by rw [← hpre.len]; exact hi)) hlv
        obtain ⟨rd, hrd, -⟩ := hc l (mem_chainOf_self m l)
        exact ⟨rd, hrd⟩
    · intro pos pos' l h1 h2 hmut
      have hm := hmutM l hmut
      rcases hRA pos l h1 with a1 | ⟨hl1, i, hi, ea1, ei1, i1⟩ <;>
        rcases hRA pos' l h2 with a2 | ⟨hl2, j, hj, ea2, ei2, i2⟩
      · exact hpre.refs.uniq pos pos' l a1 a2 hm
      · exact absurd a1 (hpre.unp.free l (hmutvs l hl2 hm) pos)
      · exact absurd a2 (hpre.unp.free l (hmutvs l hl1 hm) pos')
      · have hnd : ((vals.flatMap Val.loans).filter (isMutB m)).Nodup := by
          rw [hloans]; exact hpre.unp.nodup
        have hij := flatMap_filter_unique hnd hi hj i1.mem i2.mem (isMutB_iff.mpr hm)
        subst hij
        have := LoanIn.unique (flatMap_filter_nodup_get hnd i hi) hm i1 i2
        rcases pos with ⟨pa, pi, pf⟩
        rcases pos' with ⟨qa, qi, qf⟩
        simp only at ea1 ei1 ea2 ei2 this
        simp only [Addr.mk.injEq]
        exact ⟨ea1.trans ea2.symm, ei1.trans ei2.symm, this⟩
    · intro pos p hr hmut hk
      have hm := hmutM p hmut
      have hk' : HeapKid m p := hk.congr h3
      rcases hRA pos p hr with a1 | ⟨hl1, -⟩
      · exact hpre.refs.heap pos p a1 hm hk'
      · exact hpre.unp.heap p (hmutvs p hl1 hm) hk'
  have hz : Frozen (keepLa stk) (· ∈ mutLoans m vs) m (allocLocals m vals).1 :=
    { nextA := by rw [h2]; omega
      allocs := fun aid hK => h6 aid (Or.inl (hpre.lt aid hK))
      loansNew := fun l r h _ _ _ => by rw [h3] at h; exact h
      chains := fun l _ _ d _ => by rw [h3]
      pos := fun pos p hmut hr => by
        rcases hRA pos p hr with h | ⟨hl, -⟩
        · exact Or.inl h
        · exact Or.inr (hmutvs p hl hmut)
      kinds := fun p hp => by unfold MutL at hp ⊢; rw [h3]; exact hp
      haid := fun h => h.congr h3
      toks := allocLocals_toks vals m }
  have hflat : vals.flatMap Val.toks = vs.flatMap Val.toks := by
    rw [← hvals, List.flatMap_append]
    suffices h : ∀ n, (List.replicate n Val.uninit).flatMap Val.toks = [] by rw [h, List.append_nil]
    intro n; induction n with
    | zero => rfl
    | succ n ih => rw [List.replicate_succ, List.flatMap_cons, ih]; rfl
  have htok : TokInv (allLa { fn := f, la := (allocLocals m vals).2 } stk) (allocLocals m vals).1 := by
    rw [allLa_eq]
    refine TokInv.allocLocals vals hpre.tok (by rw [hflat]; exact hpre.flight) ?_ hpre.lt
    intro t ht
    rw [hflat, List.mem_flatMap] at ht
    obtain ⟨v, hv, htv⟩ := ht
    obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hv
    exact ValOK_toks_alive (hpre.args i hi (by rw [← hpre.len]; exact hi)) t htv
  have hhi : HeapInv (allocLocals m vals).1 := by
    have hcl : ∀ b : Addr, b.aid < m.nextA → cellAt (allocLocals m vals).1 b = cellAt m b := fun b hb => by
      simp only [cellAt, h6 _ (Or.inl hb)]
    refine hpre.hinv.of_cells (by rw [h3]; exact Deact.refl _) (allocLocals_eqv vals m)
      (fun q rq hq hl => ?_) fun d rd q rq _ h1 _ h3' _ _ _ _ _ _ => ?_
    · rw [h3] at hq
      unfold isLive at hl ⊢; rw [h6 _ (Or.inl (hG.aid_lt q rq hq))] at hl; exact hl
    · rw [h3] at h1 h3'
      exact ⟨hcl _ (hG.aid_lt q rq h3'), Or.inl (hcl _ (hG.aid_lt d rd h1))⟩
  have hsym : ∀ (S : LSet), (∀ L ∈ S, ∃ i, L = .sym i) →
      WInc (sigEnv P fd) noFrame ext S (mkEnv P fd body) { fn := f, la := (allocLocals m vals).2 } ext S ∧
      WInc (mkEnv P fd body) { fn := f, la := (allocLocals m vals).2 } ext S (sigEnv P fd) noFrame ext S := by
    intro S hS
    refine ⟨⟨fun L hL k a pt hw => ⟨L, hL, ?_⟩, fun L hL rp rd pos hp => ⟨L, hL, ?_⟩⟩,
      ⟨fun L hL k a pt hw => ⟨L, hL, ?_⟩, fun L hL rp rd pos hp => ⟨L, hL, ?_⟩⟩⟩
    all_goals obtain ⟨i, rfl⟩ := hS L hL
    · refine ⟨hw.1, fun hin => ?_⟩
      have := ground_lt hpre.ground hmlen hpre.lt hw.1
      have := hfresh _ hin; omega
    · refine ⟨hp.1, fun hin => ?_⟩
      have := hpre.lt _ (hpre.ground.pin_mem hmlen hp.1)
      have := hfresh _ hin; omega
    · exact ⟨hw.1, by simp [noFrame]⟩
    · exact ⟨hp.1, by simp [noFrame]⟩
  -- A parameter's slot at entry holds every lifetime that outlives its own, which stands for no
  -- more than its own does (`ExtOutl`).
  have hent : ∀ lt : Lt,
      WInc (sigEnv P fd) noFrame ext (initSets fd.sig lt) (mkEnv P fd body)
        { fn := f, la := (allocLocals m vals).2 } ext (retSets fd.sig lt) ∧
      WInc (mkEnv P fd body) { fn := f, la := (allocLocals m vals).2 } ext (retSets fd.sig lt)
        (sigEnv P fd) noFrame ext (initSets fd.sig lt) := by
    intro lt
    have h1 := (hsym _ (mem_initSets (sig := fd.sig) (lt := lt))).1
    cases lt with
    | static => exact ⟨h1, fun L hL => by simp [retSets] at hL, fun L hL => by simp [retSets] at hL⟩
    | v a =>
      by_cases ha : a < fd.sig.nlts
      · refine ⟨⟨fun L hL k b pt hw => ?_, fun L hL rp rd pos hp => ?_⟩,
          fun L hL k b pt hw => ?_, fun L hL rp rd pos hp => ?_⟩
        · obtain ⟨L', hL', hw'⟩ := h1.1 L hL k b pt hw
          simp only [initSets, ha, ite_true, List.mem_singleton] at hL'; subst hL'
          exact ⟨.sym a, by simp [retSets, ha, mem_upClosure_self], hw'⟩
        · obtain ⟨L', hL', hp'⟩ := h1.2 L hL rp rd pos hp
          simp only [initSets, ha, ite_true, List.mem_singleton] at hL'; subst hL'
          exact ⟨.sym a, by simp [retSets, ha, mem_upClosure_self], hp'⟩
        · simp only [retSets, ha, ite_true, List.mem_map] at hL
          obtain ⟨i, hi, rfl⟩ := hL
          exact ⟨.sym a, by simp [initSets, ha], (hpre.outl a ha i hi).1 _ _ _ hw.1, by simp [noFrame]⟩
        · simp only [retSets, ha, ite_true, List.mem_map] at hL
          obtain ⟨i, hi, rfl⟩ := hL
          exact ⟨.sym a, by simp [initSets, ha], (hpre.outl a ha i hi).2 _ _ _ hp.1, by simp [noFrame]⟩
      · exact ⟨⟨fun L hL => by simp [initSets, ha] at hL, fun L hL => by simp [initSets, ha] at hL⟩,
          fun L hL => by simp [retSets, ha] at hL, fun L hL => by simp [retSets, ha] at hL⟩
  refine Inv.mk ⟨hM, ⟨?_, ?_⟩, ?_, ?tgt⟩ (outer_frozen hpre.outer hpre.sground hz hpre.unp.outer hM.global) ?_ hpre.ground
    hpre.sground (fun F hF => (hpre.adts F hF).trans rfl) htok hrefs hhi ?w ?b hpre.outl
  case tgt =>
    have hcl : ∀ b : Addr, b.aid < m.nextA → cellAt (allocLocals m vals).1 b = cellAt m b := fun b hb => by
      simp only [cellAt, h6 _ (Or.inl hb)]
    intro x hx hxl hyi v hv b as a l r hRL hlr hact hra
    rw [hN] at hx
    simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
      Option.getD_some] at hyi ⊢
    split at hyi
    · rename_i hxp
      obtain ⟨loc, hloc, hty, hns⟩ := paramsOK_get hpar hxp
      have hxv : x < vs.length := by rw [hpre.len]; exact hxp
      have hval : vals[x]'(by omega) = vs[x] := by
        simp [← hvals, List.getElem_append_left hxv]
      have hcv : cellAt (allocLocals m vals).1 (({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none) =
          some vs[x] := by
        have hal := h5 x (by omega)
        rw [hval] at hal
        have haddr : ({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none =
            { aid := m.nextA + x, idx := 0, fld := none } := by
          simp only [Frame.addr, List.getD_eq_getElem?_getD]
          rw [List.getElem?_eq_getElem (by rw [h1]; simp; omega), hla x hx]; rfl
        rw [haddr]; exact cellAt_one_none hal
      rw [hcv] at hv; cases hv
      have hloc' : (mkEnv P fd body).local x = loc := by
        simp [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, hloc]
      have hloc2 : fd.locals[x] = loc := by
        rw [List.getElem?_eq_getElem hx] at hloc; cases hloc; rfl
      rw [hloc', hty] at hRL
      rw [h3] at hlr
      refine DeepOK.imp (env := sigEnv P fd) (fr := noFrame) (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
        (fun l r r0 _ h1 h2 _ h0 => by rw [h3, h0] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
        (fun l r _ _ h1 h2 _ _ w hw _ => by rw [h3] at h1; rw [hcl _ (hG.aid_lt l r h1)]; exact hw)
        (fun w hw _ => by rw [hcl _ (by rw [← hra]; exact hG.aid_lt l r hlr)]; exact hw)
        (fun b1 _ as1 a1 w he hb hw hvw => he ▸ ?_) rfl (hpre.tgt x hxv hxp b as a l r hRL hlr hact hra)
      have hTL : ∀ l', l' ∈ w.loans → TgtLoan P.adts m fd.sig.params[x] vs[x] l' :=
        fun l' hl' => ⟨b, as, a, l, r, hRL, hlr, hact, hra, _, _, _, w, hb, hw, hl'⟩
      simp only [hloc2, hns]
      refine TgtVal_keep' hG.loans (fun l hl lt _ => ⟨fun d _ => by rw [h3], ?_⟩) ?_
        (allocLocals_toks vals m)
      · intro e he re p hre hpar hmp pos hr
        rcases hRA pos p hr with h | ⟨hp, -⟩
        · exact h
        · exact absurd hpar (hpre.tedge p (hmutvs p hp hmp) x hxv hxp l (hTL l hl) e he re hre)
      refine TgtVal_rewit (env := sigEnv P fd) (by rfl) ?wit2 ?pin2 hvw
      case pin2 =>
        intro lt L rp rd pos p hL hr hpw
        cases lt with
        | static => simp [initSets] at hL
        | v j =>
          simp only [initSets] at hL
          split at hL
          · rename_i hj
            simp only [List.mem_singleton] at hL
            subst hL
            refine ⟨.sym j, ?_, hpw.1, ?_⟩
            · simp [Holder.set, List.getD_eq_getElem?_getD, hj, hxp, List.getElem?_range hj, mem_upClosure_self]
            · intro hin
              have := hfresh _ hin
              have : pos.aid < m.nextA := by
                obtain ⟨hl, -⟩ := hr
                refine Nat.lt_of_not_le fun hc => ?_
                simp [isLive, hG.allocs_fresh _ hc] at hl
              omega
          · simp at hL
      intro lt L k a pt hL hw
      cases lt with
      | static => simp [initSets] at hL
      | v j =>
        simp only [initSets] at hL
        split at hL
        · rename_i hj
          simp only [List.mem_singleton] at hL
          subst hL
          obtain ⟨he, -⟩ := hw
          refine ⟨.sym j, ?_, he, ?_⟩
          · simp [Holder.set, List.getD_eq_getElem?_getD, hj, hxp, List.getElem?_range hj, mem_upClosure_self]
          · intro hin
            have := ground_lt hpre.ground hmlen hpre.lt he
            have := hfresh _ hin
            omega
        · simp at hL
    · cases hyi
  case w =>
    have hcl : ∀ b : Addr, b.aid < m.nextA → cellAt (allocLocals m vals).1 b = cellAt m b := fun b hb => by
      simp only [cellAt, h6 _ (Or.inl hb)]
    have hnew : ∀ z (hz : z < ((allocLocals m vals).2).length),
        m.nextA ≤ (({ fn := f, la := (allocLocals m vals).2 } : Frame).addr z none).aid := fun z hz => by
      rw [addr_aid hz]; exact hfresh _ (List.getElem_mem hz)
    have hre : ∀ {e : Env} {fr' : Frame} {x : Ext} {S : Lt → LSet} {ty : Ty} {w : Val},
        ValW stk m e fr' x S ty w →
        ValW (⟨mkEnv P fd body, ext, L, initialState fd, { fn := f, la := (allocLocals m vals).2 }⟩ :: stk)
          (allocLocals m vals).1 e fr' x S ty w := by
      intro e fr' x S ty w h
      refine h.reframe (Ex := fun a => m.nextA ≤ a.aid) (fun Z' hZ' z hz _ _ hex => ?_) fun l _ r' h1 _ => ?_
      · rcases List.mem_cons.mp hZ' with rfl | hZ'
        · exact absurd (hnew z hz) hex
        · exact ⟨Z', hZ', rfl, rfl, rfl, ‹_›, ‹_›, rfl⟩
      · rw [h3] at h1
        exact ⟨Nat.not_le.mpr (hG.aid_lt l r' h1), r', h1, ‹_›, rfl⟩
    intro H hH x hx hxl hxi v hv
    rcases List.mem_cons.mp hH with rfl | hH
    · dsimp only at hx hxl hxi hv ⊢
      rw [hN] at hx
      simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
        Option.getD_some] at hxi
      split at hxi
      · rename_i hxp
        obtain ⟨loc, hloc, hty, hns⟩ := paramsOK_get hpar hxp
        have hxv : x < vs.length := by rw [hpre.len]; exact hxp
        have hval : vals[x]'(by omega) = vs[x] := by
          simp [← hvals, List.getElem_append_left hxv]
        have hcv : cellAt (allocLocals m vals).1 (({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none) =
            some vs[x] := by
          have hal := h5 x (by omega)
          rw [hval] at hal
          have haddr : ({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none =
              { aid := m.nextA + x, idx := 0, fld := none } := by
            simp only [Frame.addr, List.getD_eq_getElem?_getD]
            rw [List.getElem?_eq_getElem (by rw [h1]; simp; omega), hla x hx]; rfl
          rw [haddr]; exact cellAt_one_none hal
        rw [hcv] at hv; cases hv
        have hloc' : (mkEnv P fd body).local x = loc := by
          simp [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, hloc]
        have hset : ∀ lt, (getH (initialState fd) x).set lt = retSets fd.sig lt := by
          have hloc2 : fd.locals[x] = loc := by
            rw [List.getElem?_eq_getElem hx] at hloc; cases hloc; rfl
          intro lt
          cases lt with
          | static => rfl
          | v j =>
            simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
              Option.getD_some, hxp, ite_true, Holder.set, hloc2, hns, retSets]
            by_cases hj : j < fd.sig.nlts
            · simp [hj, List.getElem?_range hj]
            · simp [hj]
        have hfun : (getH (initialState fd) x).set = retSets fd.sig := funext hset
        rw [hfun, hloc', hty]
        refine ValW.conv (env := sigEnv P fd) (e2 := mkEnv P fd body) (fun _ => True) rfl rfl
          (fun _ _ _ _ _ _ _ _ _ _ => trivial) (fun k dl sl hk1 hk2 _ => ?_) ?_ (hre (hpre.vw x hxv hxp))
        · rw [hk1] at hk2; cases hk2
          exact ⟨(hent dl).2, (hent dl).1.on _⟩
        · exact ⟨(hent .static).2, (hent .static).1.on _⟩
      · cases hxi
    · have hmlen' := hmlen H hH
      have hxl' : x < H.fr.la.length := by rw [hmlen']; exact hx
      rw [hcl _ (by rw [addr_aid hxl']; exact (hpre.outer H hH).mem.la_lt x hxl')] at hv
      exact hre (hpre.w H hH x hx hxl hxi v hv)
  case b =>
    have hcl : ∀ b : Addr, b.aid < m.nextA → cellAt (allocLocals m vals).1 b = cellAt m b := fun b hb => by
      simp only [cellAt, h6 _ (Or.inl hb)]
    have htop : ∀ x, x < (mkEnv P fd body).N → (getH (initialState fd) x).init = .yes → ∀ v,
        cellAt (allocLocals m vals).1 (({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none) = some v →
        ∃ (hxp : x < fd.sig.params.length) (hxv : x < vs.length), v = vs[x] ∧
          ((mkEnv P fd body).local x).ty = fd.sig.params[x] ∧
          (getH (initialState fd) x).set = retSets fd.sig := by
      intro x hx hxi v hv
      rw [hN] at hx
      have hxi' := hxi
      simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
        Option.getD_some] at hxi'
      split at hxi'
      · rename_i hxp
        obtain ⟨loc, hloc, hty, hns⟩ := paramsOK_get hpar hxp
        have hxv : x < vs.length := by rw [hpre.len]; exact hxp
        have hval : vals[x]'(by omega) = vs[x] := by
          simp [← hvals, List.getElem_append_left hxv]
        have hcv : cellAt (allocLocals m vals).1 (({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none) =
            some vs[x] := by
          have hal := h5 x (by omega)
          rw [hval] at hal
          have haddr : ({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none =
              { aid := m.nextA + x, idx := 0, fld := none } := by
            simp only [Frame.addr, List.getD_eq_getElem?_getD]
            rw [List.getElem?_eq_getElem (by rw [h1]; simp; omega), hla x hx]; rfl
          rw [haddr]; exact cellAt_one_none hal
        have hloc' : (mkEnv P fd body).local x = loc := by
          simp [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, hloc]
        have hloc2 : fd.locals[x] = loc := by
          rw [List.getElem?_eq_getElem hx] at hloc; cases hloc; rfl
        refine ⟨hxp, hxv, by rw [hcv] at hv; exact (Option.some.inj hv).symm, by rw [hloc', hty], funext fun lt => ?_⟩
        cases lt with
        | static => rfl
        | v j =>
          simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
            Option.getD_some, hxp, ite_true, Holder.set, hloc2, hns, retSets]
          by_cases hj : j < fd.sig.nlts
          · simp [hj, List.getElem?_range hj]
          · simp [hj]
      · cases hxi'
    have hstkc : ∀ H ∈ stk, ∀ x, x < H.env.N →
        cellAt (allocLocals m vals).1 (H.fr.addr x none) = cellAt m (H.fr.addr x none) := fun H hH x hx => by
      have hxl' : x < H.fr.la.length := by rw [hmlen H hH]; exact hx
      exact hcl _ (by rw [addr_aid hxl']; exact (hpre.outer H hH).mem.la_lt x hxl')
    have hargMut : ∀ i (h1 : i < vs.length) (h2 : i < fd.sig.params.length) pt a q,
        MutAt P.adts fd.sig.params[i] vs[i] pt a q → q ∈ mutLoans m vs := fun i h1 h2 pt a q hm =>
      hmutvs q (List.mem_flatMap.mpr ⟨vs[i], List.getElem_mem h1, MutAt_loans hm⟩)
        (MutAt_mutL (env := sigEnv P fd) hm (hpre.args i h1 h2))
    intro H hH x hx hxl hxi v hv b as a l r hmut hr ha hra G hG' y hy hyl hyi vy hvy pt' a' q rq hmq hrq
      haq hraq hq hql
    rw [h3] at hr hrq
    rw [chainOf_congr h3] at hq
    rcases List.mem_cons.mp hG' with rfl | hGs
    · dsimp only at hy hyl hyi hvy hmq
      obtain ⟨hyp, hyv, rfl, hty, -⟩ := htop y hy hyi vy hvy
      rw [hty] at hmq
      have hqm := hargMut y hyv hyp _ _ _ hmq
      obtain ⟨e, he, re, hre, hpe⟩ := chainOf_edge hG.loans l q hq (Ne.symm hql)
      rcases List.mem_cons.mp hH with rfl | hHs
      · dsimp only at hx hxl hxi hv hmut
        obtain ⟨hxp, hxv, rfl, htx, -⟩ := htop x hx hxi v hv
        rw [htx] at hmut
        exact absurd hpe (hpre.unp.self q hqm l
          (List.mem_flatMap.mpr ⟨vs[x], List.getElem_mem hxv, MutAt_loans hmut⟩) e he re hre)
      · rw [hstkc H hHs x hx] at hv
        exact absurd hpe
          (hpre.unp.outer H hHs q hqm l ⟨x, hxl, hx, hxi, v, hv, Or.inl (MutAt_loans hmut)⟩ e he re hre)
    · rw [hstkc G hGs y hy] at hvy
      rcases List.mem_cons.mp hH with rfl | hHs
      · dsimp only at hx hxl hxi hv hmut ⊢
        obtain ⟨hxp, hxv, rfl, htx, hset⟩ := htop x hx hxi v hv
        rw [htx] at hmut
        rw [hset]
        obtain ⟨as', hpt, hw⟩ := hpre.vb x hxv hxp b as a l r hmut hr ha hra G hGs y hy hyl hyi vy hvy pt' a' q
          rq hmq hrq haq hraq hq hql
        exact ⟨as', hpt, fun μ => (hent (μ.subst as)).2.trans (hw μ)⟩
      · rw [hstkc H hHs x hx] at hv
        exact hpre.b H hHs x hx hxl hxi v hv b as a l r hmut hr ha hra G hGs y hy hyl hyi vy hvy pt' a' q rq hmq
          hrq haq hraq hq hql
  · simp [initialState, enumL, hN]
  · intro x hx
    rw [hN] at hx
    simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
      Option.getD_some, Borrowck.Env.local, mkEnv]
    split <;> simp [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx]
  · intro x hx hxl hyi
    rw [hN] at hx
    simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
      Option.getD_some] at hyi ⊢
    split at hyi
    · rename_i hxp
      obtain ⟨loc, hloc, hty, hns⟩ := paramsOK_get hpar hxp
      have hxv : x < vs.length := by rw [hpre.len]; exact hxp
      have hval : vals[x]'(by omega) = vs[x] := by
        simp [← hvals, List.getElem_append_left hxv]
      refine ⟨vs[x], ?_, ?_⟩
      · have hal := h5 x (by omega)
        rw [hval] at hal
        have haddr : ({ fn := f, la := (allocLocals m vals).2 } : Frame).addr x none =
            { aid := m.nextA + x, idx := 0, fld := none } := by
          simp only [Frame.addr, List.getD_eq_getElem?_getD]
          rw [List.getElem?_eq_getElem (by rw [h1]; simp; omega), hla x hx]; rfl
        rw [haddr]; exact cellAt_one_none hal
      · have hloc' : (mkEnv P fd body).local x = loc := by
          simp [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, hloc]
        have hloc2 : fd.locals[x] = loc := by
          rw [List.getElem?_eq_getElem hx] at hloc; cases hloc; rfl
        simp only [hloc2, hloc', hty, hns]
        have hv := hpre.args x hxv hxp
        refine ValOK_keep' hG.loans (fun l hl lt _ => ⟨fun d _ => by rw [h3], ?_⟩) ?_
          (allocLocals_toks vals m)
        · intro e he re p hre hpar hmp pos hr
          rcases hRA pos p hr with h | ⟨hp, -⟩
          · exact h
          · exact absurd hpar (hpre.unp.self p (hmutvs p hp hmp) l
              (List.mem_flatMap.mpr ⟨vs[x], List.getElem_mem hxv, hl⟩) e he re hre)
        refine ValOK_rewit (env := sigEnv P fd) (by rfl) ?wit ?pin hv
        case pin =>
          intro lt L rp rd pos p hL hr hpw
          cases lt with
          | static => simp [initSets] at hL
          | v j =>
            simp only [initSets] at hL
            split at hL
            · rename_i hj
              simp only [List.mem_singleton] at hL
              subst hL
              refine ⟨.sym j, ?_, hpw.1, ?_⟩
              · simp [Holder.set, List.getD_eq_getElem?_getD, hj, hxp, List.getElem?_range hj, mem_upClosure_self]
              · intro hin
                have := hfresh _ hin
                have : pos.aid < m.nextA := by
                  obtain ⟨hl, -⟩ := hr
                  refine Nat.lt_of_not_le fun hc => ?_
                  simp [isLive, hG.allocs_fresh _ hc] at hl
                omega
            · simp at hL
        intro lt L k a pt hL hw
        cases lt with
        | static => simp [initSets] at hL
        | v j =>
          simp only [initSets] at hL
          split at hL
          · rename_i hj
            simp only [List.mem_singleton] at hL
            subst hL
            obtain ⟨he, -⟩ := hw
            refine ⟨.sym j, ?_, he, ?_⟩
            · simp [Holder.set, List.getD_eq_getElem?_getD, hj, hxp, List.getElem?_range hj, mem_upClosure_self]
            · intro hin
              have := ground_lt hpre.ground hmlen hpre.lt he
              have := hfresh _ hin
              omega
          · simp at hL
    · cases hyi
  · rw [allLa_eq]
    refine List.nodup_append.mpr ⟨by rw [h1]; exact List.nodup_range' _, hpre.las, ?_⟩
    intro b hb c hc hbc
    subst hbc
    have := hfresh _ hb
    have := hpre.lt _ hc
    omega

/-! Leaving the callee. -/


theorem exit_common {stk : List SFrame} {fr2 : Frame} {m2 : Mem}
    (hout : ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m2) (hG : GMem m2) (hlas : (allLa fr2 stk).Nodup) :
    (∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr (freeAll m2 fr2.la)) ∧ GMem (freeAll m2 fr2.la) ∧
      (∀ b ∈ keepLa stk, b < (freeAll m2 fr2.la).nextA) := by
  obtain ⟨f1, f2, f3, f4, f5, f6⟩ := freeAll_spec fr2.la m2
  have hfresh : ∀ aid, (freeAll m2 fr2.la).nextA ≤ aid → (freeAll m2 fr2.la).allocs aid = none :=
    fun aid h => f6 aid (hG.allocs_fresh aid (f2 ▸ h))
  refine ⟨fun F hF => ?_, ⟨hfresh, fun l hl => by rw [f1]; exact hG.loans_fresh l (f3 ▸ hl),
    hG.loans.congr f1 (by rw [f2]; exact Nat.le_refl _)⟩, ?_⟩
  · refine (hout F hF).untouched (fun x hx => f5 _ ?_) f1 f2 f3 f4 (fun _ _ _ h => (RefAt_freeAll _ h).1) hfresh
      (fun _ _ _ _ _ _ _ _ => by rw [cellAt_freeAll]; assumption)
      (fun _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ => Or.inl (cellAt_freeAll _ _ _))
    intro hin
    exact nodup_append_disj hlas hin (mem_keepLa.mpr ⟨F, hF, List.getElem_mem hx⟩)
  · intro b hb
    obtain ⟨F, hF, hbF⟩ := mem_keepLa.mp hb
    obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hbF
    rw [f2]; exact (hout F hF).mem.la_lt i hi

theorem exit_ret {P : Program} {fd : FnDecl} {body : Stmt} {stk : List SFrame} {ext : Ext} {fr2 : Frame}
    {m2 : Mem} {v : Val} (hR : RetPost (mkEnv P fd body) ext stk fr2 m2 v) :
    CallPost P fd stk ext (freeAll m2 fr2.la) v := by
  obtain ⟨hout, hG, hlas, -, hv, htok, hfl, hrefs, hun, hhi, hw, hvw, hb, hvb, htg, hte⟩ := hR
  obtain ⟨c1, c2, c3⟩ := exit_common hout hG hlas
  obtain ⟨f1, -⟩ := freeAll_spec fr2.la m2
  have hact : ActLE (freeAll m2 fr2.la) m2 := by rw [ActLE, f1]; exact ActLE.refl m2
  have hrw : ∀ {t : Ty} {w : Val}, ValOK (mkEnv P fd body) fr2 ext (freeAll m2 fr2.la) (retSets fd.sig) t w →
      ValOK (sigEnv P fd) noFrame ext (freeAll m2 fr2.la) (retSets fd.sig) t w := by
    intro t w h
    exact ValOK_rewit (env := mkEnv P fd body) (by rfl) (by
      intro lt L k a pt hL hw
      cases L with
      | site n =>
        exfalso
        cases lt with
        | static => simp [retSets] at hL
        | v a' => simp only [retSets] at hL; split at hL <;> simp at hL
      | sym i =>
        obtain ⟨he, -⟩ := hw
        exact ⟨.sym i, hL, he, by simp [noFrame]⟩) (by
      intro lt L rp rd pos q hL hr hpw
      cases L with
      | site n =>
        exfalso
        cases lt with
        | static => simp [retSets] at hL
        | v a' => simp only [retSets] at hL; split at hL <;> simp at hL
      | sym i => exact ⟨.sym i, hL, hpw.1, by simp [noFrame]⟩) h
  refine ⟨c1, c2, c3, ?_, htok.freeAll hlas, hfl.freeAll hlas, hrefs.freeAll, hun.reframe, hhi.freeAll _,
    hw.step (FramesLE.refl _) hact fun _ _ _ _ _ _ => cellAt_freeAll _ _ _, ?vw,
    hb.step (FramesLE.refl _) hact (fun l _ _ => chainOf_congr f1 l) fun _ _ _ _ _ _ => cellAt_freeAll _ _ _,
    ?vb, ?tg, hte⟩
  case vb =>
    refine ValB.conv (env := mkEnv P fd body) (e2 := sigEnv P fd) rfl rfl
      (fun k dl sl hk1 hk2 _ => ?_) (WInc.syms mem_initSets rfl) ?_
    · rw [hk1] at hk2; cases hk2; exact WInc.syms mem_initSets rfl
    · exact hvb.step (FramesLE.refl _) hact (fun l _ _ => chainOf_congr f1 l) fun _ _ _ _ _ _ => cellAt_freeAll _ _ _
  case vw =>
    have hs : ∀ {lt : Lt}, WInc (sigEnv P fd) noFrame ext (initSets fd.sig lt) (mkEnv P fd body) noFrame ext
        (initSets fd.sig lt) ∧ WIncOn (fun _ => True) (mkEnv P fd body) noFrame ext (initSets fd.sig lt)
        (sigEnv P fd) noFrame ext (initSets fd.sig lt) :=
      ⟨WInc.syms mem_initSets rfl, WInc.on _ (WInc.syms (env := mkEnv P fd body) (e2 := sigEnv P fd) mem_initSets rfl)⟩
    refine ValW.conv (env := mkEnv P fd body) (e2 := sigEnv P fd) (fun _ => True) rfl rfl
      (fun _ _ _ _ _ _ _ _ _ _ => trivial) (fun k dl sl hk1 hk2 _ => ?_) hs ?_
    · rw [hk1] at hk2; cases hk2; exact hs
    · exact hvw.step (FramesLE.refl _) hact
  case tg =>
    intro b as a l r hrl hr ha hra
    exact DeepOK.map (env := mkEnv P fd body) (fr := fr2) rfl
      (fun _ _ _ _ _ _ hok => TgtVal.of_val (env := mkEnv P fd body) rfl (fun _ _ _ hu => hrw hu) hok)
      (htg b as a l r hrl hr ha hra)
  exact hrw hv

theorem exit_normal {P : Program} {fd : FnDecl} {body : Stmt} {stk : List SFrame} {ext : Ext}
    {L : List Nat} {st : AState} {fr2 : Frame} {m2 : Mem} (hI : Inv (mkEnv P fd body) ext stk L st fr2 m2)
    (hres : fd.sig.result.erase = tInt) :
    CallPost P fd stk ext (freeAll m2 fr2.la) (.lf (.int 0)) := by
  obtain ⟨c1, c2, c3⟩ := exit_common hI.outer hI.mem.global hI.las
  obtain ⟨f1, -⟩ := freeAll_spec fr2.la m2
  have hact : ActLE (freeAll m2 fr2.la) m2 := by rw [ActLE, f1]; exact ActLE.refl m2
  refine ⟨c1, c2, c3, ?_, hI.tok.freeAll hI.las, Flight.nil, hI.refs.freeAll,
    Unpinned.nil (by simp [mutLoans, Val.loans]), hI.hinv.freeAll _,
    hI.w.tail.step (FramesLE.refl _) hact fun _ _ _ _ _ _ => cellAt_freeAll _ _ _, ?vw,
    hI.b.tail.step (FramesLE.refl _) hact (fun l _ _ => chainOf_congr f1 l) fun _ _ _ _ _ _ => cellAt_freeAll _ _ _,
    ?vb, ?tg,
    fun p hp => by simp [mutLoans, Val.loans] at hp⟩
  case tg =>
    intro b as a l r hrl
    cases ht : fd.sig.result with
    | leaf t => rw [ht] at hrl; cases t <;> simp [RefLeaf] at hrl
    | adt _ _ => rw [ht] at hrl; simp [RefLeaf] at hrl
  case vb =>
    refine ValB.of_none fun pt a l h => ?_
    cases ht : fd.sig.result with
    | adt a as => rw [ht] at hres; simp [Ty.erase, tInt] at hres
    | leaf l =>
      rw [ht] at h hres
      cases l with
      | ref k l p => simp [Ty.erase, Leaf.erase, tInt] at hres
      | base b => exact h
  case vw =>
    refine ValW.of_none fun pt a l h => ?_
    cases ht : fd.sig.result with
    | adt a as => rw [ht] at hres; simp [Ty.erase, tInt] at hres
    | leaf l =>
      rw [ht] at h hres
      cases l with
      | ref k l p => simp [Ty.erase, Leaf.erase, tInt] at hres
      | base b => exact h
  cases ht : fd.sig.result with
  | adt a as => rw [ht] at hres; simp [Ty.erase, tInt] at hres
  | leaf l =>
    rw [ht] at hres
    cases l with
    | ref k l p => simp [Ty.erase, Leaf.erase, tInt] at hres
    | base b =>
      simp only [Ty.erase, Leaf.erase, tInt, Ty.leaf.injEq, Leaf.base.injEq] at hres
      subst hres
      exact ⟨.int 0, rfl, 0, rfl⟩

/-! Entering and leaving a call, from the caller's side. -/


/-- The meaning of the callee's symbolic loans: what the caller's loans in each lifetime's
base set witness. -/
def calleeExt (env : Env) (fr : Frame) (ext : Ext) (sig : Sig) (cs : List (Lt × LSet × Bool)) : Ext :=
  { wit := fun i k a pt => ∃ L ∈ (instOf sig cs).getD i [], Wit env fr ext L k a pt
    pin := fun i rp rd pos => ∃ L ∈ (instOf sig cs).getD i [], PinW env fr ext L rp rd pos }

theorem call_pre {P : Program} {stk L st1 m1} (hI : Inv env ext stk L st1 fr m1)
    (henvP : env.adts = P.adts) {fd : FnDecl} {avs : List AV} {vs : List Val} {cs}
    (hsig : sigOK P.adts fd.sig = true) (hl : avs.length = fd.sig.params.length)
    (hcs : argContribs env.adts fd.sig avs = some cs) (hok : instOK fd.sig cs = true)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m1 av.set av.ty v) avs vs)
    (hfl : Flight (allLa fr stk) m1 (vs.flatMap Val.toks)) (hU : Unpinned env stk fr L st1 m1 vs)
    (hvw : All2 (fun (av : AV) v => ValW (⟨env, ext, L, st1, fr⟩ :: stk) m1 env fr ext av.set av.ty v) avs vs)
    (hvb : All2 (fun (av : AV) v => ValB (⟨env, ext, L, st1, fr⟩ :: stk) m1 env fr ext av.set av.ty v) avs vs)
    (htg : All2 (fun (av : AV) v => TgtOK env fr ext m1 av.set av.ty v) avs vs)
    (hte : ∀ p ∈ mutLoans m1 vs, All2 (fun (av : AV) v => NoEdge m1 (TgtLoan env.adts m1 av.ty v) p) avs vs) :
    CallPre P fd (⟨env, ext, L, st1, fr⟩ :: stk) (calleeExt env fr ext fd.sig cs) m1 vs := by
  have houtl : ExtOutl (calleeExt env fr ext fd.sig cs) fd.sig := fun a ha i hi =>
    ⟨fun _ _ _ ⟨L, hL, hw⟩ => ⟨L, inst_sub_inst hok (sigOK_outlives hsig) ha hi L hL, hw⟩,
     fun _ _ _ ⟨L, hL, hp⟩ => ⟨L, inst_sub_inst hok (sigOK_outlives hsig) ha hi L hL, hp⟩⟩
  obtain ⟨hvl, hvall⟩ := All2_iff.mp hvs
  simp only [sigOK, Bool.and_eq_true, List.all_eq_true] at hsig
  let Sb : Lt → LSet := fun lt => match lt with
    | .v j => if j < fd.sig.nlts then (instOf fd.sig cs).getD j [] else []
    | .static => []
  have hmap : ∀ i (h2 : i < fd.sig.params.length) (hia : i < avs.length),
      ∀ dl sl, (dl, sl) ∈ fd.sig.params[i].lts.zip avs[i].ty.lts → ∀ L, L ∈ avs[i].set sl → L ∈ Sb dl := by
    intro i h2 hia dl sl hds L hL
    obtain ⟨he, hmem⟩ := argContribs_mem hcs h2 hia
    have hlts := tyOK_lts (hsig.1.1 _ (List.getElem_mem h2))
    obtain ⟨inv, hc⟩ := hmem dl sl hds
    cases dl with
    | static => rw [contrib_static hok hc] at hL; cases hL
    | v j =>
      have hj := hlts _ (List.of_mem_zip hds).1
      simp only [ltOK, decide_eq_true_eq] at hj
      simp only [Sb, hj, ite_true]
      exact baseSet_sub_inst hok hj (mem_upClosure_self _ j) L (contrib_sub_baseSet hok hc hj L hL)
  have hrw : ∀ {t : Ty} {w : Val}, ValOK env fr ext m1 Sb t w →
      ValOK (sigEnv P fd) noFrame (calleeExt env fr ext fd.sig cs) m1 (initSets fd.sig) t w := by
    intro t w hv1
    refine ValOK_rewit (env2 := sigEnv P fd) henvP ?_ ?_ hv1
    rotate_right
    · intro lt L rp rd pos q hL hr hpw
      cases lt with
      | static => simp [Sb] at hL
      | v j =>
        simp only [Sb] at hL
        split at hL
        · rename_i hj
          exact ⟨.sym j, by simp [initSets, hj], ⟨L, hL, hpw⟩, by simp [noFrame]⟩
        · cases hL
    intro lt L k a pt hL hw
    cases lt with
    | static => simp [Sb] at hL
    | v j =>
      simp only [Sb] at hL
      split at hL
      · rename_i hj
        exact ⟨.sym j, by simp [initSets, hj], ⟨L, hL, hw⟩, by simp [noFrame]⟩
      · cases hL
  refine ⟨?_, hI.mem.global, by rw [keepLa_cons]; exact hI.las, by rw [keepLa_cons]; exact allLa_lt hI,
    ?_, ⟨hI.ground, hI.sground⟩, ?_, by rw [← hvl, hl], ?_, by rw [keepLa_cons]; exact hI.tok,
    by rw [keepLa_cons]; exact hfl, hI.refs,
    ⟨hU.nodup, hU.free, hU.self, fun p _ l ⟨x, hx, _⟩ => by simp at hx, fun F hF p hp => by
      rcases List.mem_cons.mp hF with rfl | hF
      · exact hU.held p hp
      · exact hU.outer F hF p hp, hU.heap⟩, hI.hinv, hI.w, ?_, hI.b, ?_, ?_, ?_, houtl⟩
  · intro F hF
    rcases List.mem_cons.mp hF with rfl | hF
    · exact hI.toFInv
    · exact hI.outer F hF
  · refine ⟨fun i k a pt ⟨L', hL', hw⟩ => ?_, fun i rp rd pos ⟨L', hL', hpw⟩ => ?_⟩
    · cases L' with
      | site n => exact ⟨_, List.mem_cons_self, n, hw⟩
      | sym j =>
        obtain ⟨F, hF, n, hsw⟩ := hI.ground.1 j k a pt hw.1
        exact ⟨F, List.mem_cons_of_mem _ hF, n, hsw⟩
    · cases L' with
      | site n => exact ⟨_, List.mem_cons_self, n, hpw⟩
      | sym j =>
        obtain ⟨F, hF, n, hps⟩ := hI.ground.2 j rp rd pos hpw.1
        exact ⟨F, List.mem_cons_of_mem _ hF, n, hps⟩
  · intro F hF
    rcases List.mem_cons.mp hF with rfl | hF
    · exact henvP
    · exact (hI.adts F hF).trans henvP
  · intro i h1 h2
    have hia : i < avs.length := by omega
    have hv := hvall i hia
    obtain ⟨he, -⟩ := argContribs_mem hcs h2 hia
    exact hrw (ValOK_transfer (fun L hL => by simp [AV.set] at hL) he (hmap i h2 hia) hv)
  · intro i h1 h2
    have hia : i < avs.length := by omega
    have hw := (All2_iff.mp hvw).2 i hia
    obtain ⟨he, -⟩ := argContribs_mem hcs h2 hia
    have hlts := tyOK_lts (hsig.1.1 _ (List.getElem_mem h2))
    by_cases hn : holdsNoMut env.adts avs[i] = true
    · exact holdsNoMut_W (e2 := sigEnv P fd) hn henvP.symm he (hvall i hia)
    refine ValW.conv (env := env) (e2 := sigEnv P fd) (fun _ => True) henvP.symm he
      (fun _ _ _ _ _ _ _ _ _ _ => trivial) ?_ ?_ hw
    · intro k dl sl hk1 hk2 hk3
      have hc := argContribs_mem_at hcs h2 hia hk1 hk2 (by rw [henvP]; exact hk3); simp only [hn, Bool.not_false, Bool.and_true] at hc
      cases dl with
      | static =>
        rw [contrib_static hok hc]
        exact ⟨⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩,
          fun L hL => by simp at hL, fun L hL => by simp at hL⟩
      | v j =>
        have hj := hlts _ (List.mem_of_getElem? hk1)
        simp only [ltOK, decide_eq_true_eq] at hj
        have hiff := inv_baseSet hok hc hj
        rw [← inst_eq_base hc hj] at hiff
        refine ⟨⟨fun L hL k a pt hw => ?_, fun L hL rp rd pos hp => ?_⟩, fun L hL k a pt hw => ?_,
          fun L hL rp rd pos _ hp => ?_⟩
        · simp only [initSets, hj, ite_true, List.mem_singleton] at hL; subst hL
          obtain ⟨⟨L', hL', hw'⟩, -⟩ := hw
          exact ⟨L', (hiff L').mpr hL', hw'⟩
        · simp only [initSets, hj, ite_true, List.mem_singleton] at hL; subst hL
          obtain ⟨⟨L', hL', hp'⟩, -⟩ := hp
          exact ⟨L', (hiff L').mpr hL', hp'⟩
        · exact ⟨Loan.sym j, by simp [initSets, hj], ⟨⟨L, (hiff L).mp hL, hw⟩, by simp [noFrame]⟩⟩
        · exact ⟨Loan.sym j, by simp [initSets, hj], ⟨L, (hiff L).mp hL, hp⟩, by simp [noFrame]⟩
    · exact ⟨⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩,
        fun L hL => by simp [AV.set] at hL, fun L hL => by simp [AV.set] at hL⟩
  · intro i h1 h2
    have hia : i < avs.length := by omega
    have hb := (All2_iff.mp hvb).2 i hia
    obtain ⟨he, -⟩ := argContribs_mem hcs h2 hia
    have hlts := tyOK_lts (hsig.1.1 _ (List.getElem_mem h2))
    by_cases hn : holdsNoMut env.adts avs[i] = true
    · exact holdsNoMut_B (e2 := sigEnv P fd) hn henvP.symm he (hvall i hia)
    refine ValB.conv (env := env) (e2 := sigEnv P fd) henvP.symm he ?_
      ⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩ hb
    intro k dl sl hk1 hk2 hk3
    have hc := argContribs_mem_at hcs h2 hia hk1 hk2 (by rw [henvP]; exact hk3); simp only [hn, Bool.not_false, Bool.and_true] at hc
    cases dl with
    | static =>
      rw [contrib_static hok hc]
      exact ⟨fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩
    | v j =>
      have hj := hlts _ (List.mem_of_getElem? hk1)
      simp only [ltOK, decide_eq_true_eq] at hj
      have hiff := inv_baseSet hok hc hj
      rw [← inst_eq_base hc hj] at hiff
      refine ⟨fun L hL k a pt hw => ?_, fun L hL rp rd pos hp => ?_⟩
      · simp only [initSets, hj, ite_true, List.mem_singleton] at hL; subst hL
        obtain ⟨⟨L', hL', hw'⟩, -⟩ := hw
        exact ⟨L', (hiff L').mpr hL', hw'⟩
      · simp only [initSets, hj, ite_true, List.mem_singleton] at hL; subst hL
        obtain ⟨⟨L', hL', hp'⟩, -⟩ := hp
        exact ⟨L', (hiff L').mpr hL', hp'⟩
  · intro i h1 h2
    have hia : i < avs.length := by omega
    obtain ⟨he, -⟩ := argContribs_mem hcs h2 hia
    have ht1 : TgtOK env fr ext m1 Sb fd.sig.params[i] vs[i] :=
      TgtOK_transfer (fun L hL => by simp [AV.set] at hL) he (hmap i h2 hia) ((All2_iff.mp htg).2 i hia)
    intro b as a l r hrl hr ha hra
    have hrl' : RefLeaf env.adts fd.sig.params[i] vs[i] (.adt b as) a l := by rw [henvP]; exact hrl
    exact DeepOK.map (env := env) henvP.symm (fun _ _ _ _ _ _ hok => TgtVal.of_val (env := env) henvP.symm (fun _ _ _ hu => hrw hu) hok)
      (ht1 b as a l r hrl' hr ha hra)
  · intro p hp i h1 h2
    have hia : i < avs.length := by omega
    obtain ⟨he, -⟩ := argContribs_mem hcs h2 hia
    refine ((All2_iff.mp (hte p hp)).2 i hia).mono fun l hl => ?_
    have := TgtLoan_transfer hl he
    rwa [← henvP] at this

theorem call_post {P : Program} {stk L st1 m1 m3} (hI : Inv env ext stk L st1 fr m1)
    (henvP : env.adts = P.adts) {fd : FnDecl} {avs : List AV} {cs} {v : Val}
    (hsig : sigOK P.adts fd.sig = true) (hl : avs.length = fd.sig.params.length)
    (hcs : argContribs env.adts fd.sig avs = some cs) (hok : instOK fd.sig cs = true)
    (hpost : CallPost P fd (⟨env, ext, L, st1, fr⟩ :: stk) (calleeExt env fr ext fd.sig cs) m3 v) :
    Inv env ext stk L st1 fr m3 ∧
      ValOK env fr ext m3 ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set
        fd.sig.result v ∧ Flight (allLa fr stk) m3 v.toks ∧ Unpinned env stk fr L st1 m3 [v] ∧
      ValW (⟨env, ext, L, st1, fr⟩ :: stk) m3 env fr ext ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set
        fd.sig.result v ∧
      ValB (⟨env, ext, L, st1, fr⟩ :: stk) m3 env fr ext ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set
        fd.sig.result v ∧
      TgtOK env fr ext m3 ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set fd.sig.result v ∧
      (∀ p ∈ mutLoans m3 [v], NoEdge m3 (TgtLoan env.adts m3 fd.sig.result v) p) := by
  obtain ⟨hout, -, -, hv, htok, hfl, hrefs, hun, hhi, hw, hvw, hb, hvb, htg, hte⟩ := hpost
  rw [keepLa_cons] at htok hfl
  have hrw : ∀ {t : Ty} {w : Val}, ValOK (sigEnv P fd) noFrame (calleeExt env fr ext fd.sig cs) m3 (retSets fd.sig) t w →
      ValOK env fr ext m3 ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set t w := by
    intro t w hv
    refine ValOK_rewit (env := sigEnv P fd) henvP.symm ?_ ?_ hv
    rotate_right
    · intro lt L rp rd pos q hL hr hpw
      cases lt with
      | static => simp [retSets] at hL
      | v a' =>
        simp only [retSets] at hL
        split at hL
        · rename_i ha'
          obtain ⟨i, hi, rfl⟩ := List.mem_map.mp hL
          obtain ⟨⟨L', hL', hpw'⟩, -⟩ := hpw
          exact ⟨L', by simpa [AV.set] using inst_sub_inst hok (sigOK_outlives hsig) ha' hi L' hL', hpw'⟩
        · cases hL
    intro lt L k a pt hL hw
    cases lt with
    | static => simp [retSets] at hL
    | v a' =>
      simp only [retSets] at hL
      split at hL
      · rename_i ha'
        obtain ⟨i, hi, rfl⟩ := List.mem_map.mp hL
        obtain ⟨⟨L', hL', hw'⟩, -⟩ := hw
        exact ⟨L', by simpa [AV.set] using inst_sub_inst hok (sigOK_outlives hsig) ha' hi L' hL', hw'⟩
      · cases hL
  refine ⟨Inv.mk (hout _ List.mem_cons_self) (fun F hF => hout F (List.mem_cons_of_mem _ hF)) hI.las
    hI.ground hI.sground hI.adts htok hrefs hhi hw hb hI.outl, ?_, hfl,
    ⟨hun.nodup, hun.free, hun.self, fun p hp => hun.outer _ List.mem_cons_self p hp,
      fun F hF p hp => hun.outer F (List.mem_cons_of_mem _ hF) p hp, hun.heap⟩, ?vw, ?vb, ?tg,
      fun p hp => by have := hte p hp; rwa [← henvP] at this⟩
  case tg =>
    intro b as a l r hrl hr ha hra
    have hrl' : RefLeaf P.adts fd.sig.result v (.adt b as) a l := by rw [← henvP]; exact hrl
    exact DeepOK.map (by rw [henvP]; rfl)
      (fun _ _ _ _ _ _ hok => TgtVal.of_val (env := sigEnv P fd) (by rw [henvP]; rfl) (fun _ _ _ hu => hrw hu) hok)
      (htg b as a l r hrl' hr ha hra)
  case vb =>
    have hlts := tyOK_lts (sigOK_result hsig)
    refine ValB.conv (env := sigEnv P fd) (e2 := env) henvP rfl ?_
      ⟨fun L hL => by simp [AV.set] at hL, fun L hL => by simp [AV.set] at hL⟩ hvb
    intro k dl sl hk1 hk2 hk3
    rw [hk1] at hk2; cases hk2
    cases dl with
    | static => exact ⟨fun L hL => by simp [AV.set] at hL, fun L hL => by simp [AV.set] at hL⟩
    | v a =>
      have ha := hlts _ (List.mem_of_getElem? hk1)
      simp only [ltOK, decide_eq_true_eq] at ha
      have hset : ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set (.v a) =
          (instOf fd.sig cs).getD a [] := rfl
      rw [hset]
      refine ⟨fun L hL k b pt hw => ?_, fun L hL rp rd pos hp => ?_⟩
      · exact ⟨Loan.sym a, by simp [initSets, ha], ⟨⟨L, hL, hw⟩, by simp [noFrame]⟩⟩
      · exact ⟨Loan.sym a, by simp [initSets, ha], ⟨L, hL, hp⟩, by simp [noFrame]⟩
  case vw =>
    have hlts := tyOK_lts (sigOK_result hsig)
    refine ValW.conv (env := sigEnv P fd) (e2 := env) (fun _ => True) henvP rfl
      (fun _ _ _ _ _ _ _ _ _ _ => trivial) ?_ ?_ hvw
    · intro k dl sl hk1 hk2 hk3
      rw [hk1] at hk2; cases hk2
      cases dl with
      | static =>
        exact ⟨⟨fun L hL => by simp [AV.set] at hL, fun L hL => by simp [AV.set] at hL⟩,
          fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩
      | v a =>
        have ha := hlts _ (List.mem_of_getElem? hk1)
        simp only [ltOK, decide_eq_true_eq] at ha
        have hset : ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set (.v a) =
            (instOf fd.sig cs).getD a [] := rfl
        rw [hset]
        refine ⟨⟨fun L hL k b pt hw => ?_, fun L hL rp rd pos hp => ?_⟩, fun L hL k b pt hw => ?_,
          fun L hL rp rd pos _ hp => ?_⟩
        · exact ⟨Loan.sym a, by simp [initSets, ha], ⟨⟨L, hL, hw⟩, by simp [noFrame]⟩⟩
        · exact ⟨Loan.sym a, by simp [initSets, ha], ⟨L, hL, hp⟩, by simp [noFrame]⟩
        · simp only [initSets, ha, ite_true, List.mem_singleton] at hL; subst hL
          obtain ⟨⟨L', hL', hw'⟩, -⟩ := hw
          exact ⟨L', hL', hw'⟩
        · simp only [initSets, ha, ite_true, List.mem_singleton] at hL; subst hL
          obtain ⟨⟨L', hL', hp'⟩, -⟩ := hp
          exact ⟨L', hL', hp'⟩
    · exact ⟨⟨fun L hL => by simp [AV.set] at hL, fun L hL => by simp [AV.set] at hL⟩,
        fun L hL => by simp [initSets] at hL, fun L hL => by simp [initSets] at hL⟩
  exact hrw hv

end Borrowck.Proof
