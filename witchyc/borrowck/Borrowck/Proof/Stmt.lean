import Borrowck.Proof.Counted

/-! Every statement the checker accepts runs safely: induction on fuel. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

def StmtSound (P : Program) (env : Env) (n : Nat) : Prop :=
  ∀ (ext : Ext) (stk : List SFrame) (s : Stmt) st after brk cnt o fr m, Good env s → checkStmt env env.N s st after brk cnt = .ok o →
    Inv env ext stk (liveBefore env.N s after brk cnt) st fr m →
    Safe (exec P n fr m s) (SPost env ext stk o after brk cnt)

/-- What a loop's run promises: a loop ends normally (at a `break`) or returns. -/
def LPost (env : Env) (ext : Ext) (stk : List SFrame) (b : Option AState) (after : List Nat)
    (r : Frame × Mem × Outcome) : Prop :=
  match r.2.2 with
  | .normal => ∃ st, b = some st ∧ Inv env ext stk after st r.1 r.2.1
  | .ret v => RetPost env ext stk r.1 r.2.1 v
  | _ => False

def LoopSound (P : Program) (env : Env) (n : Nat) : Prop :=
  ∀ (ext : Ext) (stk : List SFrame) (body : Stmt) h after stK o' fr m, Good env body → checkStmt env env.N body stK h after h = .ok o' →
    (∀ t, o'.fall = some t → WLE env h t stK) → (∀ t, o'.cont = some t → WLE env h t stK) →
    (∀ y ∈ liveBefore env.N body h after h, y ∈ h) → Inv env ext stk h stK fr m →
    Safe (exec P n fr m (.loop body)) (LPost env ext stk o'.brk after)

theorem exec_zero (P : Program) (fr : Frame) (m : Mem) (s : Stmt) : exec P 0 fr m s = .outOfFuel := by
  rw [exec]

theorem loop_step {P : Program} {n : Nat} (hS : StmtSound P env n) (hL : LoopSound P env n) :
    LoopSound P env (n + 1) := by
  intro ext stk body h after stK o' fr m hg hc hfall hcont hlive hI
  rw [exec]
  refine Safe.bind (hS ext stk body stK h after h o' fr m hg hc (hI.anti hlive)) ?_
  rintro ⟨fr1, m1, out⟩ hp
  cases out <;> dsimp only
  case
normal =>
    obtain ⟨t, ht, hIt⟩ := hp
    exact hL ext stk body h after stK o' fr1 m1 hg hc hfall hcont hlive (hIt.weaker (hfall t ht).1 (hfall t ht).2 hI.wf)
  case cont =>
    obtain ⟨t, ht, hIt⟩ := hp
    exact hL ext stk body h after stK o' fr1 m1 hg hc hfall hcont hlive (hIt.weaker (hcont t ht).1 (hcont t ht).2 hI.wf)
  case brk =>
    obtain ⟨t, ht, hIt⟩ := hp
    exact ⟨t, ht, hIt⟩
  case ret v => exact hp

theorem loop_zero {P : Program} : LoopSound P env 0 := by
  intro ext stk body h after stK o' fr m hg hc hfall hcont hlive hI
  rw [exec_zero]; exact Safe.outOfFuel

/-- A value of a number type is a number. -/
theorem ValOK_int {m S} {t : Ty} {v : Val} (ht : t.erase = tInt) (hv : ValOK env fr ext m S t v) :
    ∃ k, v = .lf (.int k) := by
  cases t with
  | adt a as => simp [Ty.erase, tInt] at ht
  | leaf l =>
    cases l with
    | base b =>
      simp only [Ty.erase, Leaf.erase, tInt, Ty.leaf.injEq, Leaf.base.injEq] at ht
      subst ht
      obtain ⟨lv, rfl, k, rfl⟩ := hv
      exact ⟨k, rfl⟩
    | ref k l p => simp [Ty.erase, Leaf.erase, tInt] at ht


/-- Every call reached with what it needs gives back what it promises. -/
def CallSound (P : Program) (n : Nat) : Prop :=
  ∀ f fd (stk : List SFrame) (ext : Ext) m vs, P.fns[f]? = some fd → CallPre P fd stk ext m vs →
    Safe (callFn P n f m vs) (fun r => CallPost P fd stk ext r.1 r.2)

section Cases
variable {P : Program} {n : Nat} {st : AState} {after brk cnt : List Nat} {o : Out} {m : Mem}

theorem calleeSig_fn {i : Nat} {fname : String} {sig : Sig} (h : calleeSig env (.fn i) = .ok (fname, sig)) :
    ∃ fd, env.fns[i]? = some fd ∧ sig = fd.sig := by
  simp only [calleeSig] at h
  split at h
  · rename_i fd hfd
    simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
    exact ⟨fd, hfd, h.2.symm⟩
  · simp [throw, throwThe, MonadExceptOf.throw] at h

theorem assign_call_sound (henv : EnvOK env) (henvP : env.adts = P.adts ∧ env.fns = P.fns)
    (hsigs : ∀ fd ∈ P.fns, sigOK P.adts fd.sig = true) (hC : CallSound P n) {x : Nat} {i : Nat}
    {os : List Operand} {st'}
    (hI : Inv env ext stk (lunion (lerase after x) (opsUses os)) st fr m) (hx : x < env.N)
    (hok : ∀ o ∈ os, opOK env.N o = true)
    (hc : checkAssign env st after x (.call (.fn i) os) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.call (.fn i) os))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨fname, sig, avs, st1, inst, slots, hcal, he, hinst, hb, ha⟩ := checkAssign_call hc
  obtain ⟨fd, hfd, rfl⟩ := calleeSig_fn hcal
  rw [henvP.2] at hfd
  obtain ⟨hl, cs, hcs, hokc, rfl⟩ := instantiate_ok hinst
  rw [exec_assign]
  simp only [evalRv, bind_assoc]
  refine Safe.bind (evalOperands_sound hI (fun y hy => hy)
    (fun o ho y hy => by simp only [mem_lunion, mem_opsUses]; exact Or.inr ⟨o, ho, hy⟩) hok he) ?_
  rintro ⟨m1, vs⟩ ⟨hI1, hvs, -, -, -, -, hmv, hU, -, -, hvw, htg, hte, -, -, hvb, -⟩
  have hsig := hsigs fd (List.mem_of_getElem? hfd)
  have hpre := call_pre hI1 henvP.1 hsig hl hcs hokc hvs hmv.2.1 hU hvw hvb htg hte
  refine Safe.bind (hC i fd _ _ m1 vs hfd hpre) ?_
  rintro ⟨m3, v⟩ hpost
  obtain ⟨hI3, hv, hfl, hun, hvw3, hvb3, htg3, hte3⟩ := call_post hI1 henvP.1 hsig hl hcs hokc hpost
  have hv' := buildSlots_part hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hv
  have hvw' := buildSlots_partW hb (List.mem_singleton_self _) (tyOK_lts (henv x hx))
    (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvw3
  have hvb' := buildSlots_partB hb (List.mem_singleton_self _) (tyOK_lts (henv x hx))
    (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi) hvb3
  refine Safe.bind (storeLocal_sound hI3 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
    hvw' hvb' hfl hun (buildSlots_tgt hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) htg3)
    (buildSlots_tgtEdge hb (List.mem_singleton_self _) hte3)) ?_
  rintro m4 ⟨hI4, -⟩
  exact ⟨rfl, rfl, hI4 after (fun y hy hxy => by simp [hy, hxy])⟩

theorem builtin_params_base {b : Builtin} (hb : tokOp b = true) :
    ∀ p ∈ (builtinSig b).params, ∃ bb, p = tBase bb := by
  cases b <;> simp [tokOp, builtinSig, tInt] at hb ⊢ <;>
    first | exact ⟨_, rfl⟩ | exact ⟨⟨_, rfl⟩, ⟨_, rfl⟩⟩ | exact ⟨⟨_, rfl⟩, ⟨_, rfl⟩, ⟨_, rfl⟩⟩

/-- The values of arguments whose parameters are of base types. -/
theorem base_args {b : Builtin} (hbase : ∀ p ∈ (builtinSig b).params, ∃ bb, p = tBase bb) {m1 : Mem} {vs avs cs}
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m1 av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig b).params.length) (hcs : argContribs env.adts (builtinSig b) avs = some cs) :
    All2 (ArgOK m1.toks) (builtinSig b).params vs := by
  obtain ⟨hvl, hvall⟩ := All2_iff.mp hvs
  refine All2_iff.mpr ⟨by rw [← hl, hvl], fun i hi => ?_⟩
  have hia : i < avs.length := by rw [hl]; exact hi
  obtain ⟨bb, hbb⟩ := hbase _ (List.getElem_mem hi)
  obtain ⟨herase, -⟩ := argContribs_mem hcs hi hia
  have := hvall i hia
  rw [hbb] at herase ⊢
  exact ValOK_base (by rw [← herase]; rfl) this

/-- An assignment from an operation whose result holds no reference. -/
theorem assign_owned_sound (henv : EnvOK env) (henvP : env.adts = P.adts ∧ env.fns = P.fns)
    (hbA : builtinAdtsOK P.adts = true) {x : Nat} {b : Builtin}
    {os : List Operand} {st'}
    (hstep : ∀ {m1 : Mem} {vs avs cs st1}, Inv env ext stk (lunion (lerase after x) (opsUses os)) st1 fr m1 →
      Unpinned env stk fr (lunion (lerase after x) (opsUses os)) st1 m1 vs →
      Flight (allLa fr stk) m1 (vs.flatMap Val.toks) →
      All2 (fun (av : AV) v => ValOK env fr ext m1 av.set av.ty v) avs vs →
      avs.length = (builtinSig b).params.length → argContribs env.adts (builtinSig b) avs = some cs →
      Safe (builtinStep m1 b vs)
        (OwnPost env ext stk (lunion (lerase after x) (opsUses os)) st1 fr (builtinSig b).result))
    (hI : Inv env ext stk (lunion (lerase after x) (opsUses os)) st fr m) (hx : x < env.N)
    (hok : ∀ o ∈ os, opOK env.N o = true)
    (hc : checkAssign env st after x (.call (.builtin b) os) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.call (.builtin b) os))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨fname, sig, avs, st1, inst, slots, hcal, he, hinst, hb, ha⟩ := checkAssign_call hc
  obtain rfl := calleeSig_builtin hcal
  obtain ⟨hl, cs, hcs, hokc, rfl⟩ := instantiate_ok hinst
  rw [exec_assign]
  simp only [evalRv, bind_assoc]
  refine Safe.bind (evalOperands_sound hI (fun y hy => hy)
    (fun o ho y hy => by simp only [mem_lunion, mem_opsUses]; exact Or.inr ⟨o, ho, hy⟩) hok he) ?_
  rintro ⟨m1, vs⟩ ⟨hI1, hvs, -, -, -, -, hmv, hU, -⟩
  refine Safe.bind (hstep hI1 hU hmv.2.1 hvs hl hcs) ?_
  rintro ⟨m3, v⟩ ⟨hI3, hfl, hres⟩
  have hv := hres env fr ext m3
    ({ ty := (builtinSig b).result, env := instOf (builtinSig b) cs } : AV).set rfl (henvP.1 ▸ hbA)
  have hv' := buildSlots_part hb (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hv
  have hnol : ∀ p ∈ v.loans, ¬ MutL m3 p := by
    intro p hp _
    have h0 := hres env fr ext { m3 with loans := fun _ => none } (fun _ => []) rfl (henvP.1 ▸ hbA)
    obtain ⟨lt, hc⟩ := ValOK.chain h0 hp
    obtain ⟨rd, hrd, -⟩ := hc p (mem_chainOf_self _ p)
    simp at hrd
  have hnone : ∀ p ∈ v.loans, False := by
    intro p hp
    have h0 := hres env fr ext { m3 with loans := fun _ => none } (fun _ => []) rfl (henvP.1 ▸ hbA)
    obtain ⟨lt, hc⟩ := ValOK.chain h0 hp
    obtain ⟨rd, hrd, -⟩ := hc p (mem_chainOf_self _ p)
    simp at hrd
  refine Safe.bind (storeLocal_sound hI3 hx (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha (extra := []) rfl hv'
    (ValW.of_none fun _ _ _ hm => hnone _ (MutAt_loans hm)) (ValB.of_none fun _ _ _ hm => hnone _ (MutAt_loans hm)) hfl (Unpinned.nil (mutLoans_nil hnol))
    (TgtOK.of_nil (List.eq_nil_iff_forall_not_mem.mpr hnone)) (fun p hp => by simp [mutLoans_nil hnol] at hp)) ?_
  rintro m4 ⟨hI4, -⟩
  exact ⟨rfl, rfl, hI4 after (fun y hy hxy => by simp [hy, hxy])⟩

theorem assign_builtin_sound (henv : EnvOK env) (henvP : env.adts = P.adts ∧ env.fns = P.fns)
    (hbA : builtinAdtsOK P.adts = true) {x : Nat} {b : Builtin} (hbok : tokOp b = true)
    {os : List Operand} {st'}
    (hI : Inv env ext stk (lunion (lerase after x) (opsUses os)) st fr m) (hx : x < env.N)
    (hok : ∀ o ∈ os, opOK env.N o = true)
    (hc : checkAssign env st after x (.call (.builtin b) os) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.call (.builtin b) os))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  refine assign_owned_sound henv henvP hbA (fun hI1 _ hfl hvs hl hcs => ?_) hI hx hok hc
  refine Safe.mono (builtin_sound hI1.tok (allLa_lt hI1) hfl hbok (base_args (builtin_params_base hbok) hvs hl hcs)) ?_
  rintro ⟨m3, v⟩ ⟨hs, htok, hfl, hres⟩
  exact ⟨hI1.tokStep hs htok, hfl, hres⟩

theorem sound_seq (hS : StmtSound P env n) {a b : Stmt} (hg : Good env (.seq a b))
    (hc : checkStmt env env.N (.seq a b) st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.seq a b) after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.seq a b)) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK, Bool.and_eq_true] at hs
  have ga : Good env a := ⟨hs.1, fun p hp => hsites p (by simp [collectSites, hp])⟩
  have gb : Good env b := ⟨hs.2, fun p hp => hsites p (by simp [collectSites, hp])⟩
  rw [checkStmt] at hc
  exsimp at hc
  obtain ⟨oa, ha, hc⟩ := hc
  rw [liveBefore] at hI
  have wa := checkStmt_wf a hs.1 hI.wf ha
  have hle : OptLE env brk oa.brk o.brk ∧ OptLE env cnt oa.cont o.cont := by
    cases hf : oa.fall with
    | none =>
      rw [hf] at hc; simp only [ex_pure_ok] at hc; subst hc
      exact ⟨OptLE.refl wa.2.1, OptLE.refl wa.2.2⟩
    | some st1 =>
      rw [hf] at hc; exsimp at hc
      obtain ⟨ob, hb, bk, hbk, ct, hct, rfl⟩ := hc
      have wb := checkStmt_wf b hs.2 (wa.1 st1 hf) hb
      exact ⟨(joinOpt_le hbk wa.2.1 wb.2.1).1, (joinOpt_le hct wa.2.2 wb.2.2).1⟩
  rw [exec]
  refine Safe.bind (hS ext stk a st _ brk cnt oa fr m ga ha hI) ?_
  rintro ⟨fr1, m1, out⟩ hp
  cases out <;> dsimp only
  case normal =>
    obtain ⟨st1, hst1, hI1⟩ := hp
    rw [hst1] at hc; exsimp at hc
    obtain ⟨ob, hb, bk, hbk, ct, hct, rfl⟩ := hc
    have wb := checkStmt_wf b hs.2 (wa.1 st1 hst1) hb
    refine Safe.mono (hS ext stk b st1 after brk cnt ob fr1 m1 gb hb hI1) (fun r hr => SPost.le ?_ hr)
    exact ⟨OptLE.refl wb.1, (joinOpt_le hbk wa.2.1 wb.2.1).2, (joinOpt_le hct wa.2.2 wb.2.2).2⟩
  case brk =>
    obtain ⟨t, ht, hIt⟩ := hp
    obtain ⟨t', ht', hw, hwf⟩ := hle.1 t ht
    exact ⟨t', ht', hIt.weaker hw.1 hw.2 hwf⟩
  case cont =>
    obtain ⟨t, ht, hIt⟩ := hp
    obtain ⟨t', ht', hw, hwf⟩ := hle.2 t ht
    exact ⟨t', ht', hIt.weaker hw.1 hw.2 hwf⟩
  case ret v => trivial

theorem sound_ite (hS : StmtSound P env n) {c : Operand} {a b : Stmt} (hg : Good env (.ite c a b))
    (hc : checkStmt env env.N (.ite c a b) st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.ite c a b) after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.ite c a b)) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK, Bool.and_eq_true] at hs
  have ga : Good env a := ⟨hs.1.2, fun p hp => hsites p (by simp [collectSites, hp])⟩
  have gb : Good env b := ⟨hs.2, fun p hp => hsites p (by simp [collectSites, hp])⟩
  rw [checkStmt] at hc
  exsimp at hc
  obtain ⟨⟨av, st1⟩, he, hint, oa, ha, ob, hb, f, hf, bk, hbk, ct, hct, rfl⟩ := hc
  rw [liveBefore] at hI
  simp only [bne_iff_ne, ne_eq, Decidable.not_not] at hint
  rw [exec]
  refine Safe.bind (evalOperand_sound hI (fun y hy => hy) (fun y hy => by simp [hy]) hs.1.1 he) ?_
  rintro ⟨m1, v⟩ ⟨hI1, hv, -, -, -, -⟩
  obtain ⟨k, rfl⟩ := ValOK_int hint hv
  have wa := checkStmt_wf a hs.1.2 hI1.wf ha
  have wb := checkStmt_wf b hs.2 hI1.wf hb
  obtain ⟨le1, le2⟩ := join_le wa wb hf hbk hct
  simp only [asInt, res_bind_ok]
  split
  · exact Safe.mono (hS ext stk a st1 after brk cnt oa fr m1 ga ha (hI1.anti fun y hy => by simp [hy]))
      (fun r hr => SPost.le le1 hr)
  · exact Safe.mono (hS ext stk b st1 after brk cnt ob fr m1 gb hb (hI1.anti fun y hy => by simp [hy]))
      (fun r hr => SPost.le le2 hr)


theorem sound_loop (hL : LoopSound P env (n + 1)) {body : Stmt} (hg : Good env (.loop body))
    (hc : checkStmt env env.N (.loop body) st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.loop body) after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.loop body)) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK] at hs
  have gb : Good env body := ⟨hs, fun p hp => hsites p (by simpa [collectSites] using hp)⟩
  rw [checkStmt] at hc
  exsimp at hc
  obtain ⟨hsub, hc⟩ := hc
  simp only [Bool.not_eq_true', Bool.not_eq_false] at hsub
  have hh : liveBefore env.N (.loop body) after brk cnt = liveBefore env.N (.loop body) after [] [] := by
    simp only [liveBefore]
  rw [hh] at hI
  obtain ⟨stK, o', hw, hwfK, hb, hf, hcn, rfl⟩ := checkLoop_cert rfl hs 8 hI.wf hc
  refine Safe.mono (hL ext stk body _ after stK o' fr m gb hb hf hcn (lsub_iff.mp (by simpa using hsub))
    (hI.weaker hw.1 hw.2 hwfK)) ?_
  rintro ⟨fr1, m1, out⟩ hp
  cases out with
  | normal => exact hp
  | brk => exact hp.elim
  | cont => exact hp.elim
  | ret v => exact hp

/-- A field of a record value keeps the record's `ValW`: a `&mut` leaf of the field is one of
the record, with the same pointee. -/
theorem ValW.field {Fs : List SFrame} {m : Mem} {S : Lt → LSet} {a : Nat} {args : List Lt} {tag : Nat}
    {fs : List LV} {d : AdtDecl} {vr : Variant} (hd : env.adts[a]? = some d) (hvr : d.variants[tag]? = some vr)
    (h : ValW Fs m env fr ext S (.adt a args) (.con tag fs)) {i : Nat} (hi : i < fs.length) {f : Leaf}
    (hf : vr.fields[i]? = some f) : ValW Fs m env fr ext S (.leaf (f.subst args)) (.lf fs[i]) := by
  intro pt a' l r hmut hr ha hra
  refine h pt a' l r ?_ hr ha hra
  cases f with
  | base b => exact hmut.elim
  | ref k lt p =>
    cases k
    · exact hmut.elim
    · obtain ⟨rfl, hv⟩ := hmut
      simp only [Val.lf.injEq] at hv
      exact ⟨tag, fs, d, vr, i, lt, p, hd, hvr, rfl, hf, rfl, by rw [List.getElem?_eq_getElem hi, hv]⟩

theorem ValB.field {Fs : List SFrame} {m : Mem} {S : Lt → LSet} {a : Nat} {args : List Lt} {tag : Nat}
    {fs : List LV} {d : AdtDecl} {vr : Variant} (hd : env.adts[a]? = some d) (hvr : d.variants[tag]? = some vr)
    (h : ValB Fs m env fr ext S (.adt a args) (.con tag fs)) {i : Nat} (hi : i < fs.length) {f : Leaf}
    (hf : vr.fields[i]? = some f) : ValB Fs m env fr ext S (.leaf (f.subst args)) (.lf fs[i]) := by
  intro b as a' l r hmut hr ha hra
  refine h b as a' l r ?_ hr ha hra
  cases f with
  | base b => exact hmut.elim
  | ref k lt p =>
    cases k
    · exact hmut.elim
    · obtain ⟨hpt, hv⟩ := hmut
      simp only [Val.lf.injEq] at hv
      exact ⟨tag, fs, d, vr, i, lt, p, hd, hvr, rfl, hf, hpt, by rw [List.getElem?_eq_getElem hi, hv]⟩

/-- A reference leaf of a field of a record is a reference leaf of the record. -/
theorem RefLeaf_field {adts : List AdtDecl} {a : Nat} {args : List Lt} {d : AdtDecl} {vr : Variant}
    {tag i : Nat} {fs : List LV} {f : Leaf} {pt : Pointee} {a' : Addr} {l : Nat}
    (hd : adts[a]? = some d) (hvr : d.variants[tag]? = some vr) (hfi : vr.fields[i]? = some f)
    (hi : i < fs.length) (h : RefLeaf adts (.leaf (f.subst args)) (.lf fs[i]) pt a' l) :
    RefLeaf adts (.adt a args) (.con tag fs) pt a' l := by
  cases f with
  | base b => simp only [Leaf.subst, RefLeaf] at h
  | ref k lt p =>
    simp only [Leaf.subst, RefLeaf, Val.lf.injEq] at h
    obtain ⟨rfl, he⟩ := h
    exact ⟨tag, fs, d, vr, i, k, lt, p, hd, hvr, rfl, hfi, rfl, by rw [List.getElem?_eq_getElem hi, he]⟩

theorem sound_mtch (henv : EnvOK env) (hS : StmtSound P env n) {x : Nat} {arms : Arms}
    (hg : Good env (.mtch x arms))
    (hc : checkStmt env env.N (.mtch x arms) st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.mtch x arms) after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.mtch x arms)) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK, Bool.and_eq_true, decide_eq_true_eq] at hs
  have ga : GoodA env arms := ⟨hs.2, fun p hp => hsites p (by simpa [collectSites] using hp)⟩
  rw [checkStmt] at hc
  simp only [bind, Except.bind] at hc
  split at hc
  · simp at hc
  rename_i u hreq
  split at hc
  · rename_i a args hty
    split at hc
    · rename_i d hd
      split at hc
      · simp [throw, throwThe, MonadExceptOf.throw] at hc
      rename_i hlen
      split at hc
      · simp at hc
      rename_i u' hacc
      rw [liveBefore] at hI
      have heval : Borrowck.evalOperand env st (lunion (liveArms env.N arms after brk cnt) [x]) (.move x) =
          .ok ({ ty := (env.local x).ty, env := (getH st x).slots },
            setH st x { getH st x with init := .no }) := by
        simp only [Borrowck.evalOperand, bind, Except.bind, hreq, hacc]; rfl
      rw [exec]
      refine Safe.bind (evalOperand_sound hI (fun y hy => by rw [mem_lunion] at hy ⊢; exact hy.symm) (by simp [Operand.uses])
        (by simpa [opOK] using hs.1) heval) ?_
      rintro ⟨m1, v⟩ ⟨hI1, hv, -, -, -, -, hmv, hun, -, hvw, htg, hte, -, -, hvb, -⟩
      simp only at hv hI1 hmv hun hvw htg hte hvb
      rw [hty] at hv hvw htg hte hvb
      obtain ⟨tag, fs, d', vr, hd', hvr, rfl, hlenfs, hfs⟩ := hv
      rw [hd] at hd'; cases hd'
      dsimp only
      cases hget : arms.get tag with
      | none => exact Safe.stuck
      | some arm =>
      obtain ⟨bs, body⟩ := arm
      dsimp only
      obtain ⟨gbody, hbs⟩ := ga.get hget
      obtain ⟨vr', st2, o1, hvr', hbl, hbf, hbody, hle⟩ :=
        checkArms_get rfl arms ga.1 hI1.wf hc hget
      rw [Nat.zero_add, hvr] at hvr'; cases hvr'
      have hbl' : bs.length = fs.length := by rw [hbl, hlenfs]
      simp only [hbl', bne_self_eq_false, Bool.false_eq_true, ite_false]
      rw [List.range_eq_range'] at hbf
      have hsub : ∀ y ∈ (liveBefore env.N body after brk cnt).filter (fun y => !bs.contains y),
          y ∈ lunion (liveArms env.N arms after brk cnt) [x] := by
        intro y hy
        simp only [List.mem_filter, Bool.not_eq_eq_eq_not, Bool.not_true, List.contains_eq_any_beq,
          List.any_eq_false, beq_iff_eq] at hy
        have := liveArms_get hget y hy.1 (fun h => hy.2 y h rfl)
        simp [this]
      refine Safe.bind (bindAll_sound henv _ bs 0 fs (hI1.anti hsub) hbs hbf (by omega) ?_ ?_
        ((hun.congr (by simp only [List.flatMap_cons, List.flatMap_nil, List.append_nil,
          loans_con_leaves])).anti hsub)) ?_
      · intro i hi
        have hfi : vr.fields[i]? = some vr.fields[i] := List.getElem?_eq_getElem (by omega)
        refine ⟨vr.fields[i], by simp [hfi], ?_, ?_, ?_, ?_, ?_⟩
        · have := hfs i (by omega) hi
          simpa using this
        · have := (hvw.field hd hvr hi hfi).step (FramesLE.cons_live hsub) (ActLE.refl _)
          simpa using this
        · have := (hvb.field hd hvr hi hfi).step (FramesLE.cons_live hsub) (ActLE.refl _) (fun _ _ _ => rfl)
            fun _ _ _ _ _ _ => rfl
          simpa using this
        · intro b as a' l r hrl hr ha hra
          exact htg b as a' l r (RefLeaf_field hd hvr hfi hi hrl) hr ha hra
        · intro p hp
          have hml : mutLoans m1 (fs.map .lf) = mutLoans m1 [.con tag fs] := by
            simp only [mutLoans, List.flatMap_cons, List.flatMap_nil, List.append_nil, loans_con_leaves]
          refine (hte p (hml ▸ hp)).mono fun l hl => ?_
          obtain ⟨b, as, a', l0, r, hrl, h1, h2, h3, h4⟩ := hl
          exact ⟨b, as, a', l0, r, RefLeaf_field hd hvr hfi hi hrl, h1, h2, h3, h4⟩
      · rw [← toks_con]; exact hmv.2.1
      · intro m2 hI2
        exact Safe.mono (hS ext stk body st2 after brk cnt o1 fr m2 gbody hbody hI2) (fun r hr => SPost.le hle hr)
    · simp [throw, throwThe, MonadExceptOf.throw] at hc
  · simp [throw, throwThe, MonadExceptOf.throw] at hc

theorem sound_assign (henv : EnvOK env) (henvP : env.adts = P.adts ∧ env.fns = P.fns)
    (hbA : builtinAdtsOK P.adts = true) (hsigs : ∀ fd ∈ P.fns, sigOK P.adts fd.sig = true) (hC : CallSound P n)
    {x : Nat} {rv : Rv} (hg : Good env (.assign x rv))
    (hc : checkStmt env env.N (.assign x rv) st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.assign x rv) after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.assign x rv)) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK, Bool.and_eq_true, decide_eq_true_eq] at hs
  rw [checkStmt] at hc
  exsimp at hc
  obtain ⟨st', hca, rfl⟩ := hc
  rw [liveBefore] at hI
  have hpost : ∀ r : Frame × Mem × Outcome, (r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1) →
      SPost env ext stk { fall := some st' } after brk cnt r := by
    rintro ⟨fr', m', out⟩ ⟨h1, h2, h3⟩
    simp only at h1 h2 h3; subst h1 h2
    exact ⟨st', rfl, h3⟩
  cases rv with
  | use o' =>
    simp only [Rv.uses] at hI
    exact Safe.mono (assign_use_sound henv hI hs.1 (by simpa [rvOK] using hs.2) hca) hpost
  | borrow site k p =>
    simp only [Rv.uses] at hI
    simp only [rvOK, Bool.and_eq_true, decide_eq_true_eq] at hs
    have hsite : env.site site = some { place := p, kind := k } :=
      hsites (site, { place := p, kind := k }) (by simp [collectSites])
    cases hd : p.deref with
    | false => exact Safe.mono (assign_borrow_sound henv hsite hI hs.1 hs.2 hd hca) hpost
    | true => exact Safe.mono (assign_borrow_deref_sound henv hsite hI hs.1 hs.2 hd hca) hpost
  | con tag os =>
    simp only [Rv.uses] at hI
    simp only [rvOK, List.all_eq_true] at hs
    exact Safe.mono (assign_con_sound henv hI hs.1 hs.2 hca) hpost
  | call f os =>
    simp only [Rv.uses] at hI
    cases f with
    | builtin b =>
      simp only [rvOK, Bool.and_eq_true, List.all_eq_true] at hs
      cases ht : tokOp b
      · cases b <;> simp [tokOp] at ht
        · exact Safe.mono (assign_heapborrow_sound henv (Or.inl rfl) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_heapborrow_sound henv (Or.inr rfl) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_heapwrite_sound henv (Or.inl rfl) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_heapwrite_sound henv (Or.inr rfl) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_owned_sound henv henvP hbA
            (fun hI1 hU _ hvs hl hcs => heapop_share (Or.inl rfl) hI1 hU hvs hl hcs) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_get_sound henv hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_owned_sound henv henvP hbA (fun hI1 _ hfl hvs hl hcs =>
            heapop_finish hI1 hfl (base_args (fun p hp => by simp [builtinSig] at hp; exact ⟨_, hp⟩) hvs hl hcs))
            hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_owned_sound henv henvP hbA
            (fun hI1 hU _ hvs hl hcs => heapop_share (Or.inr rfl) hI1 hU hvs hl hcs) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_owned_sound henv henvP hbA
            (fun hI1 hU hfl hvs hl hcs => heapop_nodeSet hI1 hU hfl hvs hl hcs) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_owned_sound henv henvP hbA
            (fun hI1 hU _ hvs hl hcs => heapop_nodeTake hI1 hU hvs hl hcs) hI hs.1 hs.2 hca) hpost
        · exact Safe.mono (assign_owned_sound henv henvP hbA (fun hI1 _ hfl hvs hl hcs =>
            heapop_nodeEnd hI1 hfl (base_args (fun p hp => by simp [builtinSig] at hp; exact ⟨_, hp⟩) hvs hl hcs))
            hI hs.1 hs.2 hca) hpost
      · exact Safe.mono (assign_builtin_sound henv henvP hbA ht hI hs.1 hs.2 hca) hpost
    | fn i =>
      simp only [rvOK, List.all_eq_true] at hs
      exact Safe.mono (assign_call_sound henv henvP hsigs hC hI hs.1 hs.2 hca) hpost

theorem sound_write (henv : EnvOK env) {p : Place} {o' : Operand} (hg : Good env (.write p o'))
    (hc : checkStmt env env.N (.write p o') st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.write p o') after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.write p o')) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK, Bool.and_eq_true, decide_eq_true_eq] at hs
  rw [checkStmt] at hc
  exsimp at hc
  obtain ⟨st', hcw, rfl⟩ := hc
  rw [liveBefore] at hI
  have hpost : ∀ r : Frame × Mem × Outcome, (r.2.2 = .normal ∧ Inv env ext stk after st' r.1 r.2.1) →
      SPost env ext stk { fall := some st' } after brk cnt r := by
    rintro ⟨fr', m', out⟩ ⟨h2, h3⟩
    simp only at h2 h3; subst h2
    exact ⟨st', rfl, h3⟩
  cases hd : p.deref with
  | true => exact Safe.mono (write_deref_sound hI hs.1 hs.2 hd hcw) hpost
  | false => exact Safe.mono (write_field_sound henv hI hs.1 hs.2 hd hcw) hpost

theorem sound_kill {x : Nat} (hg : Good env (.kill x))
    (hc : checkStmt env env.N (.kill x) st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.kill x) after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.kill x)) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK, decide_eq_true_eq] at hs
  rw [checkStmt] at hc
  exsimp at hc
  obtain ⟨hk, -, rfl⟩ := hc
  simp only [Bool.not_eq_true', Bool.not_eq_false] at hk
  rw [liveBefore] at hI
  rw [exec_kill]
  exact ⟨_, rfl, kill_sound hI hs (by simpa using hk)⟩

theorem sound_ret (hsig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true)
    {o' : Operand} (hg : Good env (.ret o'))
    (hc : checkStmt env env.N (.ret o') st after brk cnt = .ok o)
    (hI : Inv env ext stk (liveBefore env.N (.ret o') after brk cnt) st fr m) :
    Safe (exec P (n + 1) fr m (.ret o')) (SPost env ext stk o after brk cnt) := by
  obtain ⟨hs, hsites⟩ := hg
  simp only [stmtOK] at hs
  rw [checkStmt] at hc
  exsimp at hc
  obtain ⟨u, hret, rfl⟩ := hc
  rw [liveBefore] at hI
  rw [exec]
  exact Safe.bind (ret_post hI hsig hs (fun y hy => hy) hret) (fun r hr => hr)

end Cases

/-- The facts about one function the induction uses. -/
structure FnOK (P : Program) (env : Env) : Prop where
  tys : EnvOK env
  sig : ∀ lt ∈ env.fn.sig.result.lts, ltOK env.fn.sig.nlts lt = true
  prog : env.adts = P.adts ∧ env.fns = P.fns
  sigs : ∀ fd ∈ P.fns, sigOK P.adts fd.sig = true
  badts : builtinAdtsOK P.adts = true

theorem stmt_step {P : Program} (hok : FnOK P env) {n : Nat} (hS : StmtSound P env n) (hL : LoopSound P env n)
    (hC : CallSound P n) : StmtSound P env (n + 1) ∧ LoopSound P env (n + 1) := by
  have hL1 := loop_step hS hL
  refine ⟨?_, hL1⟩
  intro ext stk s st after brk cnt o fr m hg hc hI
  cases s with
  | skip =>
    rw [checkStmt] at hc; simp only [ex_pure_ok] at hc; subst hc
    rw [exec]; rw [liveBefore] at hI
    exact ⟨st, rfl, hI⟩
  | seq a b => exact sound_seq hS hg hc hI
  | assign x rv => exact sound_assign hok.tys hok.prog hok.badts hok.sigs hC hg hc hI
  | write p o' => exact sound_write hok.tys hg hc hI
  | ite c a b => exact sound_ite hS hg hc hI
  | mtch x arms => exact sound_mtch hok.tys hS hg hc hI
  | loop body => exact sound_loop hL1 hg hc hI
  | brk =>
    rw [checkStmt] at hc; simp only [ex_pure_ok] at hc; subst hc
    rw [exec]; rw [liveBefore] at hI
    exact ⟨st, rfl, hI⟩
  | cont =>
    rw [checkStmt] at hc; simp only [ex_pure_ok] at hc; subst hc
    rw [exec]; rw [liveBefore] at hI
    exact ⟨st, rfl, hI⟩
  | ret o' => exact sound_ret hok.sig hg hc hI
  | kill x => exact sound_kill hg hc hI

end Borrowck.Proof
