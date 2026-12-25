import Tailrec.Syntax
import Tailrec.Semantics
import Tailrec.Check
import Tailrec.SelfProof

namespace Tailrec

-- ============================================================================
-- Theorem 6: Phase 2 Mutual-Recursion SCC Dispatch-Loop Exact Equivalence
-- Holds for ANY finite closed `tailrec` SCC and ANY fuel bound k (covering
-- return values, arithmetic traps, exact drop traces, and non-termination).
-- ============================================================================

theorem mutual_tco_equiv_aux {p : Program} {scc : List FuncId} {ext : ExtStore}
    (hchk : checkMutualSCC p scc = true)
    (hextNF : ExtNoFrameRef ext) (hextT : ExtTotal ext) :
    ∀ (fuel : Nat) (fid : FuncId) (f : Func) (d1 : Nat) (fs1 fs2 : FrameStore) (args : List Val),
      fid ∈ scc →
      p.get? fid = some f →
      args.length = f.params.length →
      ValsNoFrameRef args →
      (evalRecCall p ext fuel fs1 d1 f args).observe =
      (evalMutualDispatch p scc ext fuel fs2 fid args).observe := by
  have hall : ∀ fid ∈ scc, match p.get? fid with
      | some f => f.isTailrec = true ∧ hasTailCall scc f.body = true ∧ checkStmt p scc f.params [] f.body = true
      | none => False := by
    simp only [checkMutualSCC, Bool.and_eq_true, List.all_eq_true] at hchk
    intro fid hmem
    have h := hchk.2 fid hmem
    cases hp : p.get? fid with
    | none => simp [hp] at h
    | some fn =>
      simp only [hp, Bool.and_eq_true] at h
      exact ⟨h.1.1, h.1.2, h.2⟩
  intro fuel
  induction fuel with
  | zero =>
    intro _ _ _ _ _ _ _ _ _ _
    rfl
  | succ fuel ih =>
    intro fid f d1 fs1 fs2 args hmem hp hlen hnf
    have hbody : checkStmt p scc f.params [] f.body = true := by
      have h := hall fid hmem
      simp only [hp] at h
      exact h.2.2
    rcases Env.bindParams_of_eq_len f.params args hlen.symm with ⟨env, henv⟩
    have hrel := FrameRel.init (d1 := d1) (d2 := 2) (fs1 := fs1) (fs2 := fs2) henv hnf
    have hft := FrameBoundTotal.init hlen.symm d1 fs1
    let fs2' := fs2.writeEnv 2 f.params args
    have hstep := execFrame_equiv (p := p) (scc := scc) hextNF hextT
      (evalRecCall p ext fuel)
      (fun callee vs => evalMutualDispatch p scc ext fuel fs2' callee vs)
      (fun callee vs d1' fs1' hcmem hvnf f' hp' hlen' =>
        ih callee f' (d1' + 1) fs1' fs2' vs hcmem hp' hlen' hvnf)
      f.body f.params [] d1 2 (fs1.writeEnv d1 f.params args) fs2' env env hbody hrel hft
    simp [evalRecCall, evalMutualDispatch, hmem, hp, henv]
    rw [hstep]
    cases stepBody ext fs2' 2 env f.body with
    | ret v ds => rfl
    | trap t ds => rfl
    | bad b ds => rfl
    | jump callee vs ds =>
      by_cases hc : callee ∈ scc
      · simp [hc, Outcome.observe_prependDrops]; rfl
      · simp [hc, Outcome.observe]

/-- Main Phase 2 Equivalence Theorem: for any closed mutually recursive `tailrec` SCC `scc`
    and any entry function `entryId ∈ scc`, call-stack execution and the shared SCC dispatch
    loop produce the exact same observable outcome (return value, arithmetic trap, or
    divergence) and exact same destructor drop trace. -/
theorem mutual_tco_exact_equiv {p : Program} {scc : List FuncId} {ext : ExtStore}
    {entryId : FuncId} {f : Func}
    (hchk : checkMutualSCC p scc = true)
    (hmem : entryId ∈ scc)
    (hp : p.get? entryId = some f)
    (hextNF : ExtNoFrameRef ext) (hextT : ExtTotal ext)
    (fuel : Nat) (args : List Val)
    (hlen : args.length = f.params.length) (hnf : ValsNoFrameRef args) :
    (evalRec p ext fuel entryId args).observe =
    (runMutualLoop p scc ext fuel entryId args).observe := by
  simp only [evalRec, runMutualLoop, hp]
  exact mutual_tco_equiv_aux hchk hextNF hextT fuel entryId f 1 FrameStore.empty FrameStore.empty
    args hmem hp hlen hnf

-- ============================================================================
-- Theorem 7: Constant Stack Depth Bound for Mutual SCC Dispatch Loop (≤ 2)
-- (1 frame for the entry forwarding stub + 1 frame for the shared dispatch loop)
-- ============================================================================

theorem mutual_tco_constant_stack (p : Program) (scc : List FuncId) (ext : ExtStore) :
    ∀ (fuel : Nat) (fs : FrameStore) (stateId : FuncId) (args : List Val),
      (evalMutualDispatch p scc ext fuel fs stateId args).maxStack ≤ 2 := by
  intro fuel
  induction fuel with
  | zero => intro _ _ _; simp [evalMutualDispatch, Outcome.maxStack]
  | succ fuel ih =>
    intro fs stateId args
    simp only [evalMutualDispatch]
    by_cases hmem : stateId ∈ scc
    · simp only [hmem, decide_true, Bool.not_true, Bool.false_eq_true, ↓reduceIte]
      cases p.get? stateId with
      | none => simp [Outcome.maxStack]
      | some f =>
        dsimp only
        cases Env.bindParams f.params args with
        | none => simp [Outcome.maxStack]
        | some env =>
          dsimp only
          cases stepBody ext (fs.writeEnv 2 f.params args) 2 env f.body with
          | ret _ _ | trap _ _ | bad _ _ => simp [Outcome.maxStack]
          | jump callee vs ds =>
            by_cases hc : callee ∈ scc
            · simp only [hc, ↓reduceIte, Outcome.maxStack_prependDrops]
              exact ih (fs.writeEnv 2 f.params args) callee vs
            · simp [hc, Outcome.maxStack]
    · simp [hmem, Outcome.maxStack]

theorem runMutualLoop_constant_stack (p : Program) (scc : List FuncId) (ext : ExtStore)
    (fuel : Nat) (entryId : FuncId) (args : List Val) :
    (runMutualLoop p scc ext fuel entryId args).maxStack ≤ 2 :=
  mutual_tco_constant_stack p scc ext fuel FrameStore.empty entryId args

-- ============================================================================
-- Theorem 8: Per-State Contract Preservation Across Mutual SCC Transitions
-- ============================================================================

def MutualContractValid (p : Program) (scc : List FuncId) (ext : ExtStore)
    (Pre : FuncId → List Val → Prop)
    (Post : Val → Prop) : Prop :=
  ∀ (fid : FuncId) (cur : List Val) (fs : FrameStore),
    fid ∈ scc → Pre fid cur →
    ∃ f env, p.get? fid = some f ∧ Env.bindParams f.params cur = some env ∧
      match stepBody ext (fs.writeEnv 2 f.params cur) 2 env f.body with
      | .ret v _ => Post v
      | .jump callee vs _ => callee ∈ scc ∧ Pre callee vs
      | .trap _ _ => False
      | .bad _ _ => False

theorem mutual_tco_preserves_contracts {p : Program} {scc : List FuncId} {ext : ExtStore}
    {Pre : FuncId → List Val → Prop} {Post : Val → Prop}
    (hvc : MutualContractValid p scc ext Pre Post) :
    ∀ (fuel : Nat) (stateId : FuncId) (cur : List Val) (fs : FrameStore),
      stateId ∈ scc → Pre stateId cur →
      match evalMutualDispatch p scc ext fuel fs stateId cur with
      | .ok v _ _ => Post v
      | .diverge _ => True
      | .trap _ _ _ => False
      | .bad _ _ => False := by
  intro fuel
  induction fuel with
  | zero => intro _ _ _ _ _; simp [evalMutualDispatch]
  | succ fuel ih =>
    intro stateId cur fs hmem hpre
    rcases hvc stateId cur fs hmem hpre with ⟨f, env, hp, henv, hstep⟩
    simp only [evalMutualDispatch, hmem, decide_true, Bool.not_true, Bool.false_eq_true, ↓reduceIte, hp, henv]
    cases hs : stepBody ext (fs.writeEnv 2 f.params cur) 2 env f.body with
    | ret v ds => simp [hs] at hstep; exact hstep
    | trap t ds => simp [hs] at hstep
    | bad b ds => simp [hs] at hstep
    | jump callee vs ds =>
      simp only [hs] at hstep
      rcases hstep with ⟨hcmem, hpre'⟩
      simp only [hcmem, ↓reduceIte]
      have hrec := ih callee vs (fs.writeEnv 2 f.params cur) hcmem hpre'
      cases hev : evalMutualDispatch p scc ext fuel (fs.writeEnv 2 f.params cur) callee vs with
      | ok v ds' s => rw [hev] at hrec; exact hrec
      | diverge ds' => trivial
      | trap t ds' s => rw [hev] at hrec; exact hrec
      | bad b ds' => rw [hev] at hrec; exact hrec

end Tailrec
