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

/-! Returns. -/

theorem checkReturn_ok {st : AState} {o : Operand} (h : checkReturn env st o = .ok ()) :
    ∃ av st1 pairs, evalOperand env st o.uses o = .ok (av, st1) ∧
      transfer env.fn.sig.result av.ty = some pairs ∧
      ∀ p ∈ pairs, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true := by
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
      refine ⟨pairs, he, rfl, fun p hp L hL => ?_⟩
      have := List.all_eq_true.mp hall p hp
      exact List.all_eq_true.mp this L hL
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
  simp only [HeldIn, cellAt_freeAll]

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

theorem ret_value {m} {av : AV} {v : Val} {pairs : List (Lt × Lt)} (hla : fr.la.length = env.N)
    (hfree : ∀ pos p, RefAt m pos p → pos.aid ∉ fr.la)
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hv : ValOK env fr ext m av.set av.ty v) (ht : transfer env.fn.sig.result av.ty = some pairs)
    (hall : ∀ p ∈ pairs, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true) :
    ValOK env fr ext m (retSets env.fn.sig) env.fn.sig.result v := by
  let S0 : Lt → LSet := fun lt => (av.set lt).filter (canWit env)
  have hv0 : ValOK env fr ext m S0 av.ty v := by
    refine ValOK_mono_w ⟨?_, ?_⟩ (fun l _ => ?_) hv
    rotate_right
    · intro lt e he re q rq hre hq hrq hk pos L hr hL hpw
      cases L with
      | sym i => simp only [S0, List.mem_filter]; exact ⟨hL, rfl⟩
      | site n =>
        exfalso
        obtain ⟨si, hsi, hd, hroot, hpos, -⟩ := hpw
        apply hfree pos q hr
        rw [hpos, addr_aid (by rw [hla]; exact hroot)]
        exact List.getElem_mem _
    · intro lt n si hn hsi hd
      simp only [S0, List.mem_filter]; exact ⟨hn, by simp [canWit, hsi, hd]⟩
    · intro lt i hn
      simp only [S0, List.mem_filter]; exact ⟨hn, rfl⟩
  unfold transfer at ht
  split at ht
  · rename_i he
    simp only [Option.some.injEq] at ht
    subst ht
    refine ValOK_transfer (fun L hL => by simp [S0, AV.set] at hL) he ?_ hv0
    intro dl sl hds L hL
    simp only [S0, List.mem_filter] at hL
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
  · cases ht

theorem allLa_lt {stk L st m} (hI : Inv env ext stk L st fr m) : ∀ b ∈ allLa fr stk, b < m.nextA := by
  intro b hb
  rcases List.mem_append.mp hb with h | h
  · obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem h
    exact hI.mem.la_lt i hi
  · obtain ⟨F, hF, hbF⟩ := mem_keepLa.mp h
    obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hbF
    exact (hI.outer F hF).mem.la_lt i hi

theorem ret_post {stk L st m} {o : Operand} (hI : Inv env ext stk L st fr m)
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hok : opOK env.adts env.locals env.N o = true) (hu : ∀ y ∈ o.uses, y ∈ L)
    (hret : checkReturn env st o = .ok ()) :
    Safe (Sem.evalOperand fr m o) fun r => RetPost env ext stk fr r.1 r.2 := by
  obtain ⟨av, st1, pairs, he, ht, hall⟩ := checkReturn_ok hret
  refine Safe.mono (evalOperand_sound hI hu (fun y hy => hy) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, -, -, -, -, hmv, hun, -⟩
  obtain ⟨f1, -, -, f4, -⟩ := freeAll_spec fr.la m1
  have hv' := ValOK_tokmap (m := m1) (m' := freeAll m1 fr.la) f1 (fun pos p h => (RefAt_freeAll _ h).1)
    (fun x _ r h ha => ⟨r, by rw [f4]; exact h, ha, rfl⟩) hv
  exact ⟨hI1.outer, hI1.mem.global, hI1.las, hI1.mem.la_lt,
    ret_value hI1.mem.la_len (fun pos p h => (RefAt_freeAll _ h).2) hsig hv' ht hall, hI1.tok, hmv.2.1, hI1.refs,
    hun.freeAll fr.la, hI1.hinv⟩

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
    refine ⟨(sig.params[i].occ env.adts)[j].2, List.mem_flatten.mpr ⟨_, hy, ?_⟩⟩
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

def noFrame : Frame := { fn := 0, la := [] }

/-- The loan sets of the parameters at entry: lifetime parameter `j` holds the loan `j`. -/
def initSets (sig : Sig) : Lt → LSet
  | .v j => if j < sig.nlts then [.sym j] else []
  | .static => []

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

/-- What a call gives back: the suspended frames' invariants, and a result that borrows only
what the parameters allowed. -/
def CallPost (P : Program) (fd : FnDecl) (stk : List SFrame) (ext : Ext) (m : Mem) (v : Val) : Prop :=
  (∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m) ∧ GMem m ∧ (∀ b ∈ keepLa stk, b < m.nextA) ∧
    ValOK (sigEnv P fd) noFrame ext m (retSets fd.sig) fd.sig.result v ∧
    TokInv (keepLa stk) m ∧ Flight (keepLa stk) m v.toks ∧ RefInv m ∧
    Unpinned (sigEnv P fd) stk noFrame [] [] m [v] ∧ HeapInv m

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
  refine Inv.mk ⟨hM, ⟨?_, ?_⟩, ?_⟩ (outer_frozen hpre.outer hpre.sground hz hpre.unp.outer hM.global) ?_ hpre.ground
    hpre.sground (fun F hF => (hpre.adts F hF).trans rfl) htok hrefs hhi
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
              · simp [Holder.set, List.getD_eq_getElem?_getD, hj, hxp, List.getElem?_range hj]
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
            obtain ⟨he, -, hok⟩ := hw
            refine ⟨.sym j, ?_, he, ?_, hok⟩
            · simp [Holder.set, List.getD_eq_getElem?_getD, hj, hxp, List.getElem?_range hj]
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

theorem keepLa_cons (F : SFrame) (stk : List SFrame) : keepLa (F :: stk) = F.fr.la ++ keepLa stk := by
  simp [keepLa]

theorem exit_common {stk : List SFrame} {fr2 : Frame} {m2 : Mem}
    (hout : ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m2) (hG : GMem m2) (hlas : (allLa fr2 stk).Nodup) :
    (∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr (freeAll m2 fr2.la)) ∧ GMem (freeAll m2 fr2.la) ∧
      (∀ b ∈ keepLa stk, b < (freeAll m2 fr2.la).nextA) := by
  obtain ⟨f1, f2, f3, f4, f5, f6⟩ := freeAll_spec fr2.la m2
  have hfresh : ∀ aid, (freeAll m2 fr2.la).nextA ≤ aid → (freeAll m2 fr2.la).allocs aid = none :=
    fun aid h => f6 aid (hG.allocs_fresh aid (f2 ▸ h))
  refine ⟨fun F hF => ?_, ⟨hfresh, fun l hl => by rw [f1]; exact hG.loans_fresh l (f3 ▸ hl),
    hG.loans.congr f1 (by rw [f2]; exact Nat.le_refl _)⟩, ?_⟩
  · refine (hout F hF).untouched (fun x hx => f5 _ ?_) f1 f2 f3 f4 (fun _ _ h => (RefAt_freeAll _ h).1) hfresh
    intro hin
    exact nodup_append_disj hlas hin (mem_keepLa.mpr ⟨F, hF, List.getElem_mem hx⟩)
  · intro b hb
    obtain ⟨F, hF, hbF⟩ := mem_keepLa.mp hb
    obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hbF
    rw [f2]; exact (hout F hF).mem.la_lt i hi

theorem exit_ret {P : Program} {fd : FnDecl} {body : Stmt} {stk : List SFrame} {ext : Ext} {fr2 : Frame}
    {m2 : Mem} {v : Val} (hR : RetPost (mkEnv P fd body) ext stk fr2 m2 v) :
    CallPost P fd stk ext (freeAll m2 fr2.la) v := by
  obtain ⟨hout, hG, hlas, -, hv, htok, hfl, hrefs, hun, hhi⟩ := hR
  obtain ⟨c1, c2, c3⟩ := exit_common hout hG hlas
  refine ⟨c1, c2, c3, ?_, htok.freeAll hlas, hfl.freeAll hlas, hrefs.freeAll, hun.reframe, hhi.freeAll _⟩
  refine ValOK_rewit (env := mkEnv P fd body) (by rfl) ?_ ?_ hv
  rotate_right
  · intro lt L rp rd pos q hL hr hpw
    cases L with
    | site n =>
      exfalso
      cases lt with
      | static => simp [retSets] at hL
      | v a' => simp only [retSets] at hL; split at hL <;> simp at hL
    | sym i => exact ⟨.sym i, hL, hpw.1, by simp [noFrame]⟩
  intro lt L k a pt hL hw
  cases L with
  | site n =>
    exfalso
    cases lt with
    | static => simp [retSets] at hL
    | v a' => simp only [retSets] at hL; split at hL <;> simp at hL
  | sym i =>
    obtain ⟨he, -, hok⟩ := hw
    exact ⟨.sym i, hL, he, by simp [noFrame], hok⟩

theorem exit_normal {P : Program} {fd : FnDecl} {body : Stmt} {stk : List SFrame} {ext : Ext}
    {L : List Nat} {st : AState} {fr2 : Frame} {m2 : Mem} (hI : Inv (mkEnv P fd body) ext stk L st fr2 m2)
    (hres : fd.sig.result.erase = tInt) :
    CallPost P fd stk ext (freeAll m2 fr2.la) (.lf (.int 0)) := by
  obtain ⟨c1, c2, c3⟩ := exit_common hI.outer hI.mem.global hI.las
  refine ⟨c1, c2, c3, ?_, hI.tok.freeAll hI.las, Flight.nil, hI.refs.freeAll,
    Unpinned.nil (by simp [mutLoans, Val.loans]), hI.hinv.freeAll _⟩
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
def calleeExt (env : Env) (fr : Frame) (ext : Ext) (cs : List (Lt × LSet × Bool)) : Ext :=
  { wit := fun i k a pt => ∃ L ∈ baseSet cs i, Wit env fr ext L k a pt
    pin := fun i rp rd pos => ∃ L ∈ baseSet cs i, PinW env fr ext L rp rd pos }

theorem call_pre {P : Program} {stk L st1 m1} (hI : Inv env ext stk L st1 fr m1)
    (henvP : env.adts = P.adts) {fd : FnDecl} {avs : List AV} {vs : List Val} {cs}
    (hsig : sigOK P.adts fd.sig = true) (hl : avs.length = fd.sig.params.length)
    (hcs : argContribs env.adts fd.sig avs = some cs) (hok : instOK fd.sig cs = true)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m1 av.set av.ty v) avs vs)
    (hfl : Flight (allLa fr stk) m1 (vs.flatMap Val.toks)) (hU : Unpinned env stk fr L st1 m1 vs) :
    CallPre P fd (⟨env, ext, L, st1, fr⟩ :: stk) (calleeExt env fr ext cs) m1 vs := by
  obtain ⟨hvl, hvall⟩ := All2_iff.mp hvs
  simp only [sigOK, Bool.and_eq_true, List.all_eq_true] at hsig
  refine ⟨?_, hI.mem.global, by rw [keepLa_cons]; exact hI.las, by rw [keepLa_cons]; exact allLa_lt hI,
    ?_, ⟨hI.ground, hI.sground⟩, ?_, by rw [← hvl, hl], ?_, by rw [keepLa_cons]; exact hI.tok,
    by rw [keepLa_cons]; exact hfl, hI.refs,
    ⟨hU.nodup, hU.free, hU.self, fun p _ l ⟨x, hx, _⟩ => by simp at hx, fun F hF p hp => by
      rcases List.mem_cons.mp hF with rfl | hF
      · exact hU.held p hp
      · exact hU.outer F hF p hp, hU.heap⟩, hI.hinv⟩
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
    obtain ⟨he, hmem⟩ := argContribs_mem hcs h2 hia
    have hlts := tyOK_lts (hsig.1 _ (List.getElem_mem h2))
    let Sb : Lt → LSet := fun lt => match lt with
      | .v j => if j < fd.sig.nlts then baseSet cs j else []
      | .static => []
    have hv1 : ValOK env fr ext m1 Sb fd.sig.params[i] vs[i] := by
      refine ValOK_transfer (fun L hL => by simp [AV.set] at hL) he ?_ hv
      intro dl sl hds L hL
      obtain ⟨inv, hc⟩ := hmem dl sl hds
      cases dl with
      | static => rw [contrib_static hok hc] at hL; cases hL
      | v j =>
        have hj := hlts _ (List.of_mem_zip hds).1
        simp only [ltOK, decide_eq_true_eq] at hj
        simp only [Sb, hj, ite_true]
        exact contrib_sub_baseSet hok hc hj L hL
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
        refine ⟨.sym j, by simp [initSets, hj], ⟨L, hL, hw⟩, by simp [noFrame], ?_⟩
        have := Wit.ptOK hw
        rw [henvP] at this; exact this
      · cases hL

theorem call_post {P : Program} {stk L st1 m1 m3} (hI : Inv env ext stk L st1 fr m1)
    (henvP : env.adts = P.adts) {fd : FnDecl} {cs} {v : Val}
    (hok : instOK fd.sig cs = true)
    (hpost : CallPost P fd (⟨env, ext, L, st1, fr⟩ :: stk) (calleeExt env fr ext cs) m3 v) :
    Inv env ext stk L st1 fr m3 ∧
      ValOK env fr ext m3 ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set
        fd.sig.result v ∧ Flight (allLa fr stk) m3 v.toks ∧ Unpinned env stk fr L st1 m3 [v] := by
  obtain ⟨hout, -, -, hv, htok, hfl, hrefs, hun, hhi⟩ := hpost
  rw [keepLa_cons] at htok hfl
  refine ⟨Inv.mk (hout _ List.mem_cons_self) (fun F hF => hout F (List.mem_cons_of_mem _ hF)) hI.las
    hI.ground hI.sground hI.adts htok hrefs hhi, ?_, hfl,
    ⟨hun.nodup, hun.free, hun.self, fun p hp => hun.outer _ List.mem_cons_self p hp,
      fun F hF p hp => hun.outer F (List.mem_cons_of_mem _ hF) p hp, hun.heap⟩⟩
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
        exact ⟨L', by simpa [AV.set] using baseSet_sub_inst hok ha' hi L' hL', hpw'⟩
      · cases hL
  intro lt L k a pt hL hw
  cases lt with
  | static => simp [retSets] at hL
  | v a' =>
    simp only [retSets] at hL
    split at hL
    · rename_i ha'
      obtain ⟨i, hi, rfl⟩ := List.mem_map.mp hL
      obtain ⟨⟨L', hL', hw'⟩, -, -⟩ := hw
      exact ⟨L', by simpa [AV.set] using baseSet_sub_inst hok ha' hi L' hL', hw'⟩
    · cases hL

end Borrowck.Proof
