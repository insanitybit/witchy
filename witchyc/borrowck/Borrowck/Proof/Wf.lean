import Borrowck.Proof.BorrowDeref

/-! The checker's states stay well formed: one holder per local, enough slots. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

def OptWF (env : Env) (o : Option AState) : Prop := ∀ t, o = some t → StWF env t

def OutWF (env : Env) (o : Out) : Prop := OptWF env o.fall ∧ OptWF env o.brk ∧ OptWF env o.cont

theorem StWF.set {st : AState} (hw : StWF env st) {x : Nat} {h : Holder}
    (hl : (env.local x).nslots ≤ h.slots.length) : StWF env (setH st x h) where
  len := by simp [hw.len]
  slen := by
    intro y hy
    by_cases hxy : y = x
    · subst hxy
      rw [getH_setH_same (by rw [hw.len]; exact hy)]
      exact hl
    · rw [getH_setH_other hxy]; exact hw.slen y hy

theorem evalOperand_wf {st live o av st1} (hw : StWF env st)
    (h : Borrowck.evalOperand env st live o = .ok (av, st1)) : StWF env st1 := by
  cases o with
  | const n => obtain ⟨-, rfl⟩ := evalOperand_const h; exact hw
  | copy p => obtain ⟨-, -, -, -, -, -, rfl⟩ := evalOperand_copy h; exact hw
  | move x =>
    obtain ⟨-, -, -, rfl⟩ := evalOperand_move h
    exact hw.same (by simp) sameSlots_setInit

theorem evalOperands_wf {live} : ∀ {os : List Operand} {st avs st1}, StWF env st →
    evalOperands env live st os = .ok (avs, st1) → StWF env st1
  | [], st, avs, st1, hw, h => by
    simp only [evalOperands, ex_pure_ok, Prod.mk.injEq] at h; obtain ⟨-, rfl⟩ := h; exact hw
  | o :: os, st, avs, st1, hw, h => by
    simp only [evalOperands] at h
    exsimp at h
    obtain ⟨⟨av, st2⟩, h1, ⟨avs', st3⟩, h2, -, rfl⟩ := h
    exact evalOperands_wf (evalOperand_wf hw h1) h2

theorem assignLocal_wf {st live x slots st'} (hw : StWF env st)
    (hl : (env.local x).nslots ≤ slots.length) (h : assignLocal env st live x slots = .ok st') :
    StWF env st' := by
  obtain ⟨-, -, rfl⟩ := assignLocal_ok h
  exact (hw.set hl).killThrough _ _

theorem checkAssign_wf {st live x rv st'} (hw : StWF env st) (hrv : rvOK env.adts env.locals env.N rv = true)
    (h : checkAssign env st live x rv = .ok st') : StWF env st' := by
  cases rv with
  | use o =>
    obtain ⟨av, st1, slots, he, hb, ha⟩ := checkAssign_use h
    exact assignLocal_wf (evalOperand_wf hw he) (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha
  | borrow n k p =>
    obtain ⟨-, pi, pt, -, -, -, -, -, -, slots, hb, ha⟩ := checkAssign_borrow h
    exact assignLocal_wf hw (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha
  | con tag os =>
    obtain ⟨a, args, d, vr, -, -, -, -, avs, st1, slots, he, hb, ha⟩ := checkAssign_con h
    exact assignLocal_wf (evalOperands_wf hw he) (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha
  | call f os =>
    obtain ⟨fname, sig, avs, st1, inst, slots, -, he, -, hb, ha⟩ := checkAssign_call h
    clear h
    exact assignLocal_wf (evalOperands_wf hw he) (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha

theorem checkWrite_wf {st live p o st'} (hw : StWF env st) (h : checkWrite env st live p o = .ok st') :
    StWF env st' := by
  cases hd : p.deref with
  | true =>
    obtain ⟨-, pi, -, av, he, -⟩ := checkWrite_deref h hd
    exact evalOperand_wf hw he
  | false =>
    obtain ⟨-, pi, -, av, st1, cs, he, -, -, -, -, -, -, rfl⟩ := checkWrite_field h hd
    exact ((evalOperand_wf hw he).setSlots (by simp [writeSlots_length])).killThrough _ _

theorem bindFields_wf {fields args live} :
    ∀ {src : List LSet} {bs : List (Nat × Nat)} {st st'}, StWF env st →
      bindFields env fields args src live st bs = .ok st' → StWF env st'
  | _, [], st, st', hw, h => by simp only [bindFields, ex_pure_ok] at h; subst h; exact hw
  | _, (b, i) :: rest, st, st', hw, h => by
    simp only [bindFields] at h
    split at h
    · rename_i f hf
      simp only [bind, Except.bind] at h
      split at h
      · simp at h
      · rename_i slots hb
        split at h
        · simp [throw, throwThe, MonadExceptOf.throw] at h
        · split at h
          · simp at h
          · rename_i st1 ha
            exact bindFields_wf (assignLocal_wf hw (by rw [buildSlots_len hb]; exact Nat.le_refl _) ha) h
    · simp at h

theorem joinOpt_wf {live a b c} (h : joinOpt env live a b = .ok c) (ha : OptWF env a)
    (hb : OptWF env b) : OptWF env c := (joinOpt_ok h ha hb).2.2


theorem OutWF.empty : OutWF env {} := ⟨by simp [OptWF], by simp [OptWF], by simp [OptWF]⟩

theorem stmtOK_seq {a b : Stmt} (h : stmtOK env.adts env.locals env.N (.seq a b) = true) :
    stmtOK env.adts env.locals env.N a = true ∧ stmtOK env.adts env.locals env.N b = true := by
  simpa [stmtOK] using h

mutual
theorem checkStmt_wf {n : Nat} : ∀ (s : Stmt) {st after brk cnt o}, stmtOK env.adts env.locals env.N s = true →
    StWF env st → checkStmt env n s st after brk cnt = .ok o → OutWF env o
  | .skip, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h; simp only [ex_pure_ok] at h; subst h
    exact ⟨fun t ht => by cases ht; exact hw, by simp [OptWF], by simp [OptWF]⟩
  | .seq a b, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    simp only [stmtOK, Bool.and_eq_true] at hs
    exsimp at h
    obtain ⟨oa, ha, h⟩ := h
    have wa := checkStmt_wf a hs.1 hw ha
    split at h
    · simp only [ex_pure_ok] at h; subst h; exact wa
    · rename_i st1 hf
      exsimp at h
      obtain ⟨ob, hb, bk, hbk, ct, hct, rfl⟩ := h
      have wb := checkStmt_wf b hs.2 (wa.1 st1 hf) hb
      exact ⟨wb.1, joinOpt_wf hbk wa.2.1 wb.2.1, joinOpt_wf hct wa.2.2 wb.2.2⟩
  | .assign x rv, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    simp only [stmtOK, Bool.and_eq_true] at hs
    exsimp at h
    obtain ⟨st', h1, rfl⟩ := h
    exact ⟨fun t ht => by cases ht; exact checkAssign_wf hw hs.2 h1, by simp [OptWF], by simp [OptWF]⟩
  | .write p o', st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    exsimp at h
    obtain ⟨st', h1, rfl⟩ := h
    exact ⟨fun t ht => by cases ht; exact checkWrite_wf hw h1, by simp [OptWF], by simp [OptWF]⟩
  | .ite c a b, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    simp only [stmtOK, Bool.and_eq_true] at hs
    exsimp at h
    obtain ⟨⟨av, st1⟩, he, -, oa, ha, ob, hb, f, hf, bk, hbk, ct, hct, rfl⟩ := h
    have w1 := evalOperand_wf hw he
    have wa := checkStmt_wf a hs.1.2 w1 ha
    have wb := checkStmt_wf b hs.2 w1 hb
    exact ⟨joinOpt_wf hf wa.1 wb.1, joinOpt_wf hbk wa.2.1 wb.2.1, joinOpt_wf hct wa.2.2 wb.2.2⟩
  | .mtch x arms, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    simp only [stmtOK, Bool.and_eq_true] at hs
    exsimp at h
    obtain ⟨u, -, h⟩ := h
    split at h
    · rename_i a args hty
      split at h
      · rename_i d hd
        exsimp at h
        obtain ⟨-, u', -, h⟩ := h
        exact checkArms_wf arms hs.2 (hw.same (by simp) sameSlots_setInit) h
      · simp at h
    · simp at h
  | .loop body, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    simp only [stmtOK] at hs
    exsimp at h
    obtain ⟨-, h⟩ := h
    exact checkLoop_wf body 8 hs hw h
  | .brk, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h; simp only [ex_pure_ok] at h; subst h
    exact ⟨by simp [OptWF], fun t ht => by cases ht; exact hw, by simp [OptWF]⟩
  | .cont, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h; simp only [ex_pure_ok] at h; subst h
    exact ⟨by simp [OptWF], by simp [OptWF], fun t ht => by cases ht; exact hw⟩
  | .ret o', st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    exsimp at h
    obtain ⟨u, -, rfl⟩ := h
    exact OutWF.empty
  | .kill x, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkStmt] at h
    exsimp at h
    obtain ⟨-, -, rfl⟩ := h
    exact ⟨fun t ht => by cases ht; exact (hw.set (by simp)).killThrough _ _, by simp [OptWF], by simp [OptWF]⟩
termination_by s => (sizeOf s, 1, 0)
theorem checkArms_wf {n : Nat} {variants args src} : ∀ (a : Arms) {tag st after brk cnt o},
    armsOK env.adts env.locals env.N a = true → StWF env st →
    checkArms env n variants args src a tag st after brk cnt = .ok o → OutWF env o
  | .nil, tag, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkArms] at h; simp only [ex_pure_ok] at h; subst h; exact OutWF.empty
  | .cons bs s rest, tag, st, after, brk, cnt, o, hs, hw, h => by
    rw [checkArms] at h
    simp only [armsOK, Bool.and_eq_true] at hs
    split at h
    · rename_i vr hvr
      exsimp at h
      obtain ⟨-, st1, hb, o1, h1, o2, h2, f, hf, bk, hbk, ct, hct, rfl⟩ := h
      have w1 := checkStmt_wf s hs.1.2 (bindFields_wf hw hb) h1
      have w2 := checkArms_wf rest hs.2 hw h2
      exact ⟨joinOpt_wf hf w1.1 w2.1, joinOpt_wf hbk w1.2.1 w2.2.1, joinOpt_wf hct w1.2.2 w2.2.2⟩
    · simp at h
termination_by a => (sizeOf a, 1, 0)
theorem checkLoop_wf {n : Nat} : ∀ (body : Stmt) {h after st o} (k : Nat), stmtOK env.adts env.locals env.N body = true →
    StWF env st → checkLoop env n body h after st k = .ok o → OutWF env o
  | body, h, after, st, o, 0, hs, hw, hc => by
    rw [checkLoop] at hc; simp at hc
  | body, h, after, st, o, k + 1, hs, hw, hc => by
    rw [checkLoop] at hc
    simp only [bind, Except.bind] at hc
    split at hc
    · simp at hc
    rename_i ob hb
    split at hc
    · simp at hc
    rename_i e he
    have wb := checkStmt_wf body hs hw hb
    cases e with
    | none =>
      simp only [pure, Except.pure] at hc
      split at hc
      · simp only [Except.ok.injEq] at hc; subst hc
        exact ⟨wb.2.1, by simp [OptWF], by simp [OptWF]⟩
      · split at hc
        · simp [throw, throwThe, MonadExceptOf.throw] at hc
        · exact checkLoop_wf body k hs hw hc
    | some e =>
      dsimp only at hc
      split at hc
      · simp at hc
      · rename_i v hv
        have wv : StWF env v := joinStates_wf hv hw
        split at hc
        · simp only [pure, Except.pure, Except.ok.injEq] at hc; subst hc
          exact ⟨wb.2.1, by simp [OptWF], by simp [OptWF]⟩
        · split at hc
          · simp [throw, throwThe, MonadExceptOf.throw] at hc
          · exact checkLoop_wf body k hs wv hc
termination_by body _ _ _ _ k => (sizeOf body, 2, k)
end

end Borrowck.Proof
