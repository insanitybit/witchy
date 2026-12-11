import Borrowck.Proof.Match

/-! The statement-level soundness: what a statement's run promises, given the checker's
verdict on it. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

def OptLE (env : Env) (a c : Option AState) : Prop :=
  ∀ s, a = some s → ∃ t, c = some t ∧ Weaker env s t ∧ StWF env t

def OutLE (env : Env) (o1 o : Out) : Prop :=
  OptLE env o1.fall o.fall ∧ OptLE env o1.brk o.brk ∧ OptLE env o1.cont o.cont

theorem OptLE.refl {a : Option AState} (h : OptWF env a) : OptLE env a a :=
  fun s hs => ⟨s, hs, Weaker.refl s, h s hs⟩

theorem OptLE.trans {a b c : Option AState} (h1 : OptLE env a b) (h2 : OptLE env b c) : OptLE env a c := by
  intro s hs
  obtain ⟨t, ht, hw, -⟩ := h1 s hs
  obtain ⟨u, hu, hw', hwf⟩ := h2 t ht
  exact ⟨u, hu, hw.trans hw', hwf⟩

theorem OutLE.refl {o : Out} (h : OutWF env o) : OutLE env o o :=
  ⟨OptLE.refl h.1, OptLE.refl h.2.1, OptLE.refl h.2.2⟩

theorem OutLE.trans {a b c : Out} (h1 : OutLE env a b) (h2 : OutLE env b c) : OutLE env a c :=
  ⟨h1.1.trans h2.1, h1.2.1.trans h2.2.1, h1.2.2.trans h2.2.2⟩

theorem joinOpt_le {live a b c} (h : joinOpt env live a b = .ok c) (ha : OptWF env a)
    (hb : OptWF env b) : OptLE env a c ∧ OptLE env b c := by
  obtain ⟨h1, h2, h3⟩ := joinOpt_ok h ha hb
  refine ⟨fun s hs => ?_, fun s hs => ?_⟩
  · obtain ⟨t, ht, hw⟩ := h1 s hs; exact ⟨t, ht, hw, h3 t ht⟩
  · obtain ⟨t, ht, hw⟩ := h2 s hs; exact ⟨t, ht, hw, h3 t ht⟩

/-- Joining two outcomes: each is below the join. -/
theorem join_le {after brk cnt : List Nat} {o1 o2 : Out} {f bk ct}
    (w1 : OutWF env o1) (w2 : OutWF env o2)
    (hf : joinOpt env after o1.fall o2.fall = .ok f) (hbk : joinOpt env brk o1.brk o2.brk = .ok bk)
    (hct : joinOpt env cnt o1.cont o2.cont = .ok ct) :
    OutLE env o1 { fall := f, brk := bk, cont := ct } ∧ OutLE env o2 { fall := f, brk := bk, cont := ct } :=
  ⟨⟨(joinOpt_le hf w1.1 w2.1).1, (joinOpt_le hbk w1.2.1 w2.2.1).1, (joinOpt_le hct w1.2.2 w2.2.2).1⟩,
   ⟨(joinOpt_le hf w1.1 w2.1).2, (joinOpt_le hbk w1.2.1 w2.2.1).2, (joinOpt_le hct w1.2.2 w2.2.2).2⟩⟩

/-- The loan sets a returned value may use: for the result's lifetime `'a`, the parameters
`'a` allows. -/
def retSets (sig : Sig) : Lt → LSet
  | .v a => if a < sig.nlts then (upClosure sig a).map Loan.sym else []
  | .static => []

/-- What a return promises its caller: the suspended frames' invariants, and a value of the
result type that borrows only what the parameters allowed, once the frame's storage is freed
(so that no reborrow is pinned by a cell of the frame). -/
def RetPost (env : Env) (ext : Ext) (stk : List SFrame) (fr : Frame) (m : Mem) (v : Val) : Prop :=
  (∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m) ∧ GMem m ∧ (allLa fr stk).Nodup ∧
    (∀ x (h : x < fr.la.length), fr.la[x] < m.nextA) ∧
    ValOK env fr ext (freeAll m fr.la) (retSets env.fn.sig) env.fn.sig.result v ∧
    TokInv (allLa fr stk) m ∧ Flight (allLa fr stk) m v.toks ∧ RefInv m ∧
    Unpinned env stk fr [] [] (freeAll m fr.la) [v] ∧ HeapInv m

/-- What a statement's run promises: the invariant for the outcome's continuation. -/
def SPost (env : Env) (ext : Ext) (stk : List SFrame) (o : Out) (after brk cnt : List Nat)
    (r : Frame × Mem × Outcome) : Prop :=
  match r.2.2 with
  | .normal => ∃ st, o.fall = some st ∧ Inv env ext stk after st r.1 r.2.1
  | .brk => ∃ st, o.brk = some st ∧ Inv env ext stk brk st r.1 r.2.1
  | .cont => ∃ st, o.cont = some st ∧ Inv env ext stk cnt st r.1 r.2.1
  | .ret v => RetPost env ext stk r.1 r.2.1 v

theorem SPost.le {stk} {o1 o : Out} {after brk cnt r} (h : OutLE env o1 o) (hp : SPost env ext stk o1 after brk cnt r) :
    SPost env ext stk o after brk cnt r := by
  obtain ⟨fr', m', out⟩ := r
  cases out with
  | normal =>
    obtain ⟨st, hs, hI⟩ := hp
    obtain ⟨t, ht, hw, hwf⟩ := h.1 st hs
    exact ⟨t, ht, hI.weaker hw hwf⟩
  | brk =>
    obtain ⟨st, hs, hI⟩ := hp
    obtain ⟨t, ht, hw, hwf⟩ := h.2.1 st hs
    exact ⟨t, ht, hI.weaker hw hwf⟩
  | cont =>
    obtain ⟨st, hs, hI⟩ := hp
    obtain ⟨t, ht, hw, hwf⟩ := h.2.2 st hs
    exact ⟨t, ht, hI.weaker hw hwf⟩
  | ret v => exact hp

/-- A statement in the fragment whose borrow sites the environment knows. -/
def Good (env : Env) (s : Stmt) : Prop :=
  stmtOK env.adts env.locals env.N s = true ∧ ∀ p ∈ collectSites s, env.site p.1 = some p.2

def GoodA (env : Env) (a : Arms) : Prop :=
  armsOK env.adts env.locals env.N a = true ∧ ∀ p ∈ collectSitesArms a, env.site p.1 = some p.2

theorem GoodA.get : ∀ {a : Arms}, GoodA env a →
    ∀ {i bs s}, a.get i = some (bs, s) → Good env s ∧ ∀ b ∈ bs, b < env.N
  | .nil, h, i, bs, s, hg => by simp [Arms.get] at hg
  | .cons bs' s' rest, h, i, bs, s, hg => by
    obtain ⟨hok, hsites⟩ := h
    simp only [armsOK, Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq] at hok
    cases i with
    | zero =>
      simp only [Arms.get, Option.some.injEq, Prod.mk.injEq] at hg
      obtain ⟨rfl, rfl⟩ := hg
      exact ⟨⟨hok.1.2, fun p hp => hsites p (by simp [collectSitesArms, hp])⟩, hok.1.1⟩
    | succ i =>
      simp only [Arms.get] at hg
      exact GoodA.get ⟨hok.2, fun p hp => hsites p (by simp [collectSitesArms, hp])⟩ hg

/-- The arm a value of variant `i` runs. -/
theorem checkArms_get {N variants args src after brk cnt} (hN : N = env.N) :
    ∀ (a : Arms) {tag0 st o i bs body}, armsOK env.adts env.locals env.N a = true → StWF env st →
      checkArms env N variants args src a tag0 st after brk cnt = .ok o → a.get i = some (bs, body) →
      ∃ vr st2 o1, variants[tag0 + i]? = some vr ∧ bs.length = vr.fields.length ∧
        bindFields env vr.fields args src (liveBefore N body after brk cnt) st
          (bs.zip (List.range bs.length)) = .ok st2 ∧
        checkStmt env N body st2 after brk cnt = .ok o1 ∧ OutLE env o1 o
  | .nil, tag0, st, o, i, bs, body, hok, hw, h, hg => by simp [Arms.get] at hg
  | .cons bs' s rest, tag0, st, o, i, bs, body, hok, hw, h, hg => by
    subst hN
    rw [checkArms] at h
    simp only [armsOK, Bool.and_eq_true] at hok
    split at h
    · rename_i vr hvr
      exsimp at h
      obtain ⟨hlen, st1, hb, o1, h1, o2, h2, f, hf, bk, hbk, ct, hct, rfl⟩ := h
      have w1 := checkStmt_wf s hok.1.2 (bindFields_wf hw hb) h1
      have w2 := checkArms_wf rest hok.2 hw h2
      obtain ⟨le1, le2⟩ := join_le w1 w2 hf hbk hct
      cases i with
      | zero =>
        simp only [Arms.get, Option.some.injEq, Prod.mk.injEq] at hg
        obtain ⟨rfl, rfl⟩ := hg
        exact ⟨vr, st1, o1, by simpa using hvr, by simpa using hlen, hb, h1, le1⟩
      | succ i =>
        simp only [Arms.get] at hg
        obtain ⟨vr', st2, o3, h1', h2', h3', h4', h5'⟩ := checkArms_get rfl rest hok.2 hw h2 hg
        exact ⟨vr', st2, o3, by rw [show tag0 + (i + 1) = tag0 + 1 + i by omega]; exact h1', h2', h3', h4',
          h5'.trans le2⟩
    · simp at h

theorem liveArms_get {N after brk cnt} :
    ∀ {a : Arms} {i bs body}, a.get i = some (bs, body) →
      ∀ y ∈ liveBefore N body after brk cnt, y ∉ bs → y ∈ liveArms N a after brk cnt
  | .nil, i, bs, body, hg => by simp [Arms.get] at hg
  | .cons bs' s rest, i, bs, body, hg => by
    intro y hy hyb
    rw [liveArms]
    cases i with
    | zero =>
      simp only [Arms.get, Option.some.injEq, Prod.mk.injEq] at hg
      obtain ⟨rfl, rfl⟩ := hg
      simp [hy, hyb]
    | succ i =>
      simp only [Arms.get] at hg
      simp [liveArms_get hg y hy hyb]

/-- The checker's loop iteration ends at a state the body's exits all flow back into. -/
theorem checkLoop_cert {N body h after} (hN : N = env.N) (hs : stmtOK env.adts env.locals env.N body = true) :
    ∀ (k : Nat) {st o}, StWF env st → checkLoop env N body h after st k = .ok o →
      ∃ stK o', Weaker env st stK ∧ StWF env stK ∧ checkStmt env N body stK h after h = .ok o' ∧
        (∀ t, o'.fall = some t → Weaker env t stK) ∧ (∀ t, o'.cont = some t → Weaker env t stK) ∧
        o = { fall := o'.brk }
  | 0, st, o, hw, hc => by rw [checkLoop] at hc; simp at hc
  | k + 1, st, o, hw, hc => by
    subst hN
    rw [checkLoop] at hc
    simp only [bind, Except.bind] at hc
    split at hc
    · simp at hc
    rename_i ob hb
    split at hc
    · simp at hc
    rename_i e he
    have wb := checkStmt_wf body hs hw hb
    have we := joinOpt_wf he wb.1 wb.2.2
    obtain ⟨lef, lec⟩ := joinOpt_le he wb.1 wb.2.2
    -- the end of the walk
    have hdone : ∀ st', Weaker env st' st → (∀ e', e = some e' → Weaker env e' st') →
        o = { fall := ob.brk } → ∃ stK o', Weaker env st stK ∧ StWF env stK ∧
          checkStmt env env.N body stK h after h = .ok o' ∧
          (∀ t, o'.fall = some t → Weaker env t stK) ∧ (∀ t, o'.cont = some t → Weaker env t stK) ∧
          o = { fall := o'.brk } := by
      intro st' hw1 hw2 ho
      refine ⟨st, ob, Weaker.refl _, hw, hb, fun t ht => ?_, fun t ht => ?_, ho⟩
      · obtain ⟨e', he', hte, -⟩ := lef t ht
        exact (hte.trans (hw2 e' he')).trans hw1
      · obtain ⟨e', he', hte, -⟩ := lec t ht
        exact (hte.trans (hw2 e' he')).trans hw1
    cases e with
    | none =>
      simp only [pure, Except.pure] at hc
      split at hc
      · simp only [Except.ok.injEq] at hc
        exact hdone st (Weaker.refl _) (by simp) hc.symm
      · split at hc
        · simp [throw, throwThe, MonadExceptOf.throw] at hc
        · obtain ⟨stK, o', h1, h2, h3, h4, h5, h6⟩ := checkLoop_cert rfl hs k hw hc
          exact ⟨stK, o', h1, h2, h3, h4, h5, h6⟩
    | some e =>
      dsimp only at hc
      split at hc
      · simp at hc
      · rename_i v hv
        have wv : StWF env v := joinStates_wf hv hw
        obtain ⟨hsv, hev⟩ := joinStates_weaker hv hw.len (we e rfl).len
        split at hc
        · rename_i heqv
          simp only [pure, Except.pure, Except.ok.injEq] at hc
          exact hdone v (stateEqv_weaker heqv) (fun e' he' => by cases he'; exact hev) hc.symm
        · split at hc
          · simp [throw, throwThe, MonadExceptOf.throw] at hc
          · obtain ⟨stK, o', h1, h2, h3, h4, h5, h6⟩ := checkLoop_cert rfl hs k wv hc
            exact ⟨stK, o', hsv.trans h1, h2, h3, h4, h5, h6⟩

end Borrowck.Proof
