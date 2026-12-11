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

theorem LVOK_rewit {env2 : Env} {fr2 : Frame} {ext2 : Ext} {lo tk S1 S2}
    (h : ∀ lt L k a pt, L ∈ S1 lt → Wit env fr ext L k a pt → ∃ L' ∈ S2 lt, Wit env2 fr2 ext2 L' k a pt)
    {t v} (hv : LVOK env fr ext lo tk S1 t v) : LVOK env2 fr2 ext2 lo tk S2 t v := by
  cases t with
  | base b => exact hv
  | ref k lt pt =>
    obtain ⟨a, l, r, h1, h2, h3, h4, h5, h6, L, hn, hw⟩ := hv
    obtain ⟨L', hL', hw'⟩ := h lt L k a pt hn hw
    exact ⟨a, l, r, h1, h2, h3, h4, h5, h6, L', hL', hw'⟩

theorem ValOK_rewit {env2 : Env} {fr2 : Frame} {ext2 : Ext} {lo tk S1 S2} (hadts : env.adts = env2.adts)
    (h : ∀ lt L k a pt, L ∈ S1 lt → Wit env fr ext L k a pt → ∃ L' ∈ S2 lt, Wit env2 fr2 ext2 L' k a pt)
    {t v} (hv : ValOK env fr ext lo tk S1 t v) : ValOK env2 fr2 ext2 lo tk S2 t v := by
  cases t with
  | leaf t =>
    obtain ⟨lv, h1, h2⟩ := hv
    exact ⟨lv, h1, LVOK_rewit h h2⟩
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    exact ⟨tag, fs, d, vr, hadts ▸ h1, h2, h3, h4, fun i h1 h2 => LVOK_rewit h (h5 i h1 h2)⟩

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

theorem ret_value {lo tk} {av : AV} {v : Val} {pairs : List (Lt × Lt)}
    (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    (hv : ValOK env fr ext lo tk av.set av.ty v) (ht : transfer env.fn.sig.result av.ty = some pairs)
    (hall : ∀ p ∈ pairs, ∀ L ∈ av.set p.2, retLoanOK env env.fn.sig p.1 L = true) :
    ValOK env fr ext lo tk (retSets env.fn.sig) env.fn.sig.result v := by
  let S0 : Lt → LSet := fun lt => (av.set lt).filter (canWit env)
  have hv0 : ValOK env fr ext lo tk S0 av.ty v := by
    refine ValOK_mono_w ⟨?_, ?_⟩ hv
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
    (hok : opOK env.N o = true) (hu : ∀ y ∈ o.uses, y ∈ L)
    (hret : checkReturn env st o = .ok ()) :
    Safe (Sem.evalOperand fr m o) fun r => RetPost env ext stk fr r.1 r.2 := by
  obtain ⟨av, st1, pairs, he, ht, hall⟩ := checkReturn_ok hret
  refine Safe.mono (evalOperand_sound hI hu (fun y hy => hy) hok he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, -, -, -, -, hmv⟩
  exact ⟨hI1.outer, hI1.mem.global, hI1.las, hI1.mem.la_lt, ret_value hsig hv ht hall, hI1.tok, hmv.2.1⟩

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

theorem freeAll_nextT : ∀ (la : List Nat) (m : Mem), (freeAll m la).nextT = m.nextT
  | [], m => rfl
  | a :: la, m => by simp only [freeAll]; rw [freeAll_nextT la]; rfl

theorem TokInv.freeAll {fr2 : Frame} {stk : List SFrame} {m2 : Mem} (h : TokInv (allLa fr2 stk) m2)
    (hlas : (allLa fr2 stk).Nodup) : TokInv (keepLa stk) (freeAll m2 fr2.la) := by
  obtain ⟨f1, f2, f3, f4, f5, f6⟩ := freeAll_spec fr2.la m2
  have hnot : ∀ b ∈ keepLa stk, b ∉ fr2.la := fun b hb hin => nodup_append_disj hlas hin hb
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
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
  ⟨fun aid ha => h.homes aid ((hK aid).mp ha), h.fresh,
   fun t r h1 h2 => ⟨(h.aid t r h1 h2).1, fun hin => (h.aid t r h1 h2).2 ((hK _).mp hin)⟩, h.live, h.uniq⟩

/-- A new local's storage, holding a value in flight. -/
theorem TokInv.newLocal {K : List Nat} {m : Mem} {v : Val} {vs : List Val} (h : TokInv K m)
    (hfl : Flight K m (v.toks ++ vs.flatMap Val.toks))
    (hex : ∀ t ∈ v.toks ++ vs.flatMap Val.toks, ∃ r, m.toks t = some r)
    (hlt : ∀ b ∈ K, b < m.nextA) :
    TokInv (m.nextA :: K) (setHomes (newAlloc m [v]).1 v m.nextA) ∧
      Flight (m.nextA :: K) (setHomes (newAlloc m [v]).1 v m.nextA) (vs.flatMap Val.toks) ∧
      (∀ t ∈ vs.flatMap Val.toks, ∃ r, (setHomes (newAlloc m [v]).1 v m.nextA).toks t = some r) ∧
      (∀ b ∈ m.nextA :: K, b < (setHomes (newAlloc m [v]).1 v m.nextA).nextA) := by
  have hal : ∀ aid, (setHomes (newAlloc m [v]).1 v m.nextA).allocs aid =
      if aid = m.nextA then some { live := true, cells := [v] } else m.allocs aid := by
    intro aid; simp [setHomes, newAlloc, upd]
  have htk : (setHomes (newAlloc m [v]).1 v m.nextA).toks = (setHomes m v m.nextA).toks := rfl
  have hnd := List.nodup_append.mp hfl.1
  refine ⟨⟨?_, ?_, ?_, ?_, ?_⟩, ⟨hnd.2.1, ?_⟩, ?_, ?_⟩
  · intro aid hK al hal' w hw
    rw [hal] at hal'
    rw [htk]
    split at hal'
    · rename_i hae; subst hae
      simp only [Option.some.injEq] at hal'; subst hal'
      simp at hw; subst hw
      refine ⟨hnd.1, fun t ht => ?_⟩
      obtain ⟨r, hr⟩ := hex t (List.mem_append_left _ ht)
      exact ⟨{ r with home := m.nextA }, by rw [setHomes_toks_eq]; simp [hr, ht], rfl⟩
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
    obtain ⟨r, hr⟩ := hex t (List.mem_append_right _ ht)
    rw [htk, setHomes_toks_eq, hr]; exact ⟨_, rfl⟩
  · intro b hb
    show b < m.nextA + 1
    rcases List.mem_cons.mp hb with h' | h'
    · omega
    · have := hlt b h'; omega

theorem TokInv.allocLocals : ∀ (vals : List Val) {K : List Nat} {m : Mem}, TokInv K m →
    Flight K m (vals.flatMap Val.toks) → (∀ t ∈ vals.flatMap Val.toks, ∃ r, m.toks t = some r) →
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
    ValOK (sigEnv P fd) noFrame ext m.loans m.toks (initSets fd.sig) fd.sig.params[i] vs[i]
  tok : TokInv (keepLa stk) m
  flight : Flight (keepLa stk) m (vs.flatMap Val.toks)

/-- What a call gives back: the suspended frames' invariants, and a result that borrows only
what the parameters allowed. -/
def CallPost (P : Program) (fd : FnDecl) (stk : List SFrame) (ext : Ext) (m : Mem) (v : Val) : Prop :=
  (∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m) ∧ GMem m ∧ (∀ b ∈ keepLa stk, b < m.nextA) ∧
    ValOK (sigEnv P fd) noFrame ext m.loans m.toks (retSets fd.sig) fd.sig.result v ∧
    TokInv (keepLa stk) m ∧ Flight (keepLa stk) m v.toks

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
    (h : ext i k a pt) : a.aid < m.nextA :=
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
    · intro l r h; rw [h3] at h; obtain ⟨p1, p2⟩ := hG.loans_wf l r h; exact ⟨p1, by rw [h2]; omega⟩
    · intro i j ri rj hij hi hj; rw [h3] at hi hj; exact hG.disj i j ri rj hij hi hj
    · intro l r h hact z hz hza
      rw [h3] at h
      have := (hG.loans_wf l r h).2
      have hin : r.addr.aid ∈ (allocLocals m vals).2 := by rw [hza]; exact List.getElem_mem hz
      have := hfresh _ hin
      omega
  have hz : Frozen (keepLa stk) m (allocLocals m vals).1 := by
    refine ⟨by rw [h2]; omega, fun aid hK => h6 aid (Or.inl (hpre.lt aid hK)),
      fun l r h _ _ => by rw [h3]; exact h, fun l r h _ _ => by rw [h3] at h; exact h,
      allocLocals_toks vals m⟩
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
    obtain ⟨r, hr, -⟩ := ValOK_toks_alive (hpre.args i hi (by rw [← hpre.len]; exact hi)) t htv
    exact ⟨r, hr⟩
  refine Inv.mk ⟨hM, ⟨?_, ?_⟩, ?_⟩ (outer_frozen hpre.outer hpre.sground hz hM.global) ?_ hpre.ground
    hpre.sground (fun F hF => (hpre.adts F hF).trans rfl) htok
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
        refine ValOK_tokmap (fun t _ r h ha => allocLocals_toks vals m t r h ha) ?_
        rw [h3]
        refine ValOK_rewit (env := sigEnv P fd) (by rfl) ?_ hv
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
    fun l r h => by rw [f1] at h; rw [f2]; exact hG.loans_wf l r h,
    fun i j ri rj hij hi hj => by rw [f1] at hi hj; exact hG.disj i j ri rj hij hi hj⟩, ?_⟩
  · refine (hout F hF).untouched (fun x hx => f5 _ ?_) f1 f2 f3 f4 hfresh
    intro hin
    exact nodup_append_disj hlas hin (mem_keepLa.mpr ⟨F, hF, List.getElem_mem hx⟩)
  · intro b hb
    obtain ⟨F, hF, hbF⟩ := mem_keepLa.mp hb
    obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem hbF
    rw [f2]; exact (hout F hF).mem.la_lt i hi

theorem exit_ret {P : Program} {fd : FnDecl} {body : Stmt} {stk : List SFrame} {ext : Ext} {fr2 : Frame}
    {m2 : Mem} {v : Val} (hR : RetPost (mkEnv P fd body) ext stk fr2 m2 v) :
    CallPost P fd stk ext (freeAll m2 fr2.la) v := by
  obtain ⟨hout, hG, hlas, -, hv, htok, hfl⟩ := hR
  obtain ⟨c1, c2, c3⟩ := exit_common hout hG hlas
  obtain ⟨f1, -, -, f4, -⟩ := freeAll_spec fr2.la m2
  refine ⟨c1, c2, c3, ?_, htok.freeAll hlas, hfl.freeAll hlas⟩
  rw [f1, f4]
  refine ValOK_rewit (env := mkEnv P fd body) (by rfl) ?_ hv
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
  refine ⟨c1, c2, c3, ?_, hI.tok.freeAll hI.las, Flight.nil⟩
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

theorem Wit.ptOK {L k a pt} (h : Wit env fr ext L k a pt) : ptOK env.adts pt = true := by
  cases L with
  | site n => obtain ⟨_, _, _, _, _, _, _, _, hok, _⟩ := h; exact hok
  | sym i => exact h.2.2

/-- The meaning of the callee's symbolic loans: what the caller's loans in each lifetime's
base set witness. -/
def calleeExt (env : Env) (fr : Frame) (ext : Ext) (cs : List (Lt × LSet × Bool)) : Ext :=
  fun i k a pt => ∃ L ∈ baseSet cs i, Wit env fr ext L k a pt

theorem call_pre {P : Program} {stk L st1 m1} (hI : Inv env ext stk L st1 fr m1)
    (henvP : env.adts = P.adts) {fd : FnDecl} {avs : List AV} {vs : List Val} {cs}
    (hsig : sigOK P.adts fd.sig = true) (hl : avs.length = fd.sig.params.length)
    (hcs : argContribs env.adts fd.sig avs = some cs) (hok : instOK fd.sig cs = true)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m1.loans m1.toks av.set av.ty v) avs vs)
    (hfl : Flight (allLa fr stk) m1 (vs.flatMap Val.toks)) :
    CallPre P fd (⟨env, ext, L, st1, fr⟩ :: stk) (calleeExt env fr ext cs) m1 vs := by
  obtain ⟨hvl, hvall⟩ := All2_iff.mp hvs
  simp only [sigOK, Bool.and_eq_true, List.all_eq_true] at hsig
  refine ⟨?_, hI.mem.global, by rw [keepLa_cons]; exact hI.las, by rw [keepLa_cons]; exact allLa_lt hI,
    ?_, ⟨hI.ground, hI.sground⟩, ?_, by rw [← hvl, hl], ?_, by rw [keepLa_cons]; exact hI.tok,
    by rw [keepLa_cons]; exact hfl⟩
  · intro F hF
    rcases List.mem_cons.mp hF with rfl | hF
    · exact hI.toFInv
    · exact hI.outer F hF
  · intro i k a pt ⟨L', hL', hw⟩
    cases L' with
    | site n => exact ⟨_, List.mem_cons_self, n, hw⟩
    | sym j =>
      obtain ⟨F, hF, n, hsw⟩ := hI.ground j k a pt hw.1
      exact ⟨F, List.mem_cons_of_mem _ hF, n, hsw⟩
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
    have hv1 : ValOK env fr ext m1.loans m1.toks Sb fd.sig.params[i] vs[i] := by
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
    refine ValOK_rewit (env2 := sigEnv P fd) henvP ?_ hv1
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
      ValOK env fr ext m3.loans m3.toks ({ ty := fd.sig.result, env := instOf fd.sig cs } : AV).set
        fd.sig.result v ∧ Flight (allLa fr stk) m3 v.toks := by
  obtain ⟨hout, -, -, hv, htok, hfl⟩ := hpost
  rw [keepLa_cons] at htok hfl
  refine ⟨Inv.mk (hout _ List.mem_cons_self) (fun F hF => hout F (List.mem_cons_of_mem _ hF)) hI.las
    hI.ground hI.sground hI.adts htok, ?_, hfl⟩
  refine ValOK_rewit (env := sigEnv P fd) henvP.symm ?_ hv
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
