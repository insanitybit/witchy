import Borrowck.Proof.Stmt

/-! Calls run safely: induction on fuel over every function of a checked program at once. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

theorem site_of_mem : ∀ {sites : List (Nat × SiteInfo)}, (sites.map (·.1)).Nodup → ∀ {p}, p ∈ sites →
    (sites.find? (·.1 == p.1)).map (·.2) = some p.2
  | [], _, p, hp => by simp at hp
  | q :: qs, hnd, p, hp => by
    simp only [List.map_cons, List.nodup_cons, List.mem_map] at hnd
    rw [List.find?_cons]
    by_cases hq : q.1 = p.1
    · have : (q.1 == p.1) = true := by simp [hq]
      simp only [this, Option.map_some]
      rcases List.mem_cons.mp hp with rfl | hp
      · rfl
      · exact absurd ⟨p, hp, hq.symm⟩ hnd.1
    · have : (q.1 == p.1) = false := by simpa using hq
      simp only [this]
      rcases List.mem_cons.mp hp with rfl | hp
      · exact absurd rfl hq
      · exact site_of_mem hnd.2 hp

/-- A program in the fragment whose functions all pass the checker. -/
def ProgOK (P : Program) : Prop := inFragment P = true ∧ ∀ f ∈ P.fns, checkFn P f = .ok ()

theorem ProgOK.fn {P : Program} (h : ProgOK P) {fd : FnDecl} (hf : fd ∈ P.fns) :
    fnInFragment P.adts fd = true :=
  List.all_eq_true.mp (Bool.and_eq_true _ _ ▸ h.1).2 fd hf

theorem ProgOK.sigs {P : Program} (h : ProgOK P) : ∀ fd ∈ P.fns, sigOK P.adts fd.sig = true := by
  intro fd hf
  have := h.fn hf
  simp only [fnInFragment, Bool.and_eq_true] at this
  exact this.1

theorem ProgOK.body {P : Program} (h : ProgOK P) {fd : FnDecl} (hf : fd ∈ P.fns) {body : Stmt}
    (hb : fd.body = some body) :
    FnOK P (mkEnv P fd body) ∧ Good (mkEnv P fd body) body ∧ paramsOK fd = true := by
  have hfi := h.fn hf
  simp only [fnInFragment, hb, Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq] at hfi
  obtain ⟨hsig, ⟨⟨hstmt, htys⟩, hnd⟩, hpar⟩ := hfi
  refine ⟨⟨?_, ?_, ⟨rfl, rfl⟩, h.sigs, (Bool.and_eq_true _ _ ▸ h.1).1⟩, ⟨hstmt, fun p hp => site_of_mem hnd hp⟩,
    hpar⟩
  · intro x hx
    have hx' : x < fd.locals.length := hx
    have := htys fd.locals[x] (List.getElem_mem hx')
    simpa [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx'] using this
  · simp only [sigOK, Bool.and_eq_true] at hsig
    exact tyOK_lts hsig.2

theorem checkFn_ok {P : Program} {fd : FnDecl} {body : Stmt} (h : checkFn P fd = .ok ())
    (hb : fd.body = some body) :
    ∃ o, checkStmt (mkEnv P fd body) fd.locals.length body (initialState fd) [] [] [] = .ok o ∧
      ∀ st, o.fall = some st → fd.sig.result.erase = tInt := by
  simp only [checkFn, hb] at h
  exsimp at h
  obtain ⟨o, hc, h⟩ := h
  refine ⟨o, hc, fun st hst => ?_⟩
  rw [hst] at h
  simp only at h
  split at h
  · simp [throw, throwThe, MonadExceptOf.throw] at h
  · rename_i hne; simpa using hne

/-- One more unit of fuel for calls, given the statements of every body at the current fuel. -/
theorem call_step {P : Program} (hprog : ProgOK P) {n : Nat}
    (hS : ∀ fd body, fd ∈ P.fns → fd.body = some body → StmtSound P (mkEnv P fd body) n) :
    CallSound P (n + 1) := by
  intro f fd stk ext m vs hfd hpre
  have hmem := List.mem_of_getElem? hfd
  rw [callFn]
  simp only [hfd]
  cases hb : fd.body with
  | none => exact Safe.stuck
  | some body =>
    obtain ⟨hok, hgood, hpar⟩ := hprog.body hmem hb
    obtain ⟨o, hc, hfall⟩ := checkFn_ok (hprog.2 fd hmem) hb
    have hlen : (vs.length != fd.sig.params.length) = false := by simp [hpre.len]
    simp only [hlen, Bool.false_eq_true, ite_false]
    have hI0 := entry_inv (body := body) (f := f) hpre hpar (liveBefore fd.locals.length body [] [] [])
    have hsafe := hS fd body hmem hb ext stk body _ [] [] [] o _ _ hgood hc hI0
    revert hsafe
    generalize exec P n _ _ body = r
    intro hsafe
    cases r with
    | ok res =>
      obtain ⟨fr2, m2, out⟩ := res
      cases out with
      | normal =>
        obtain ⟨st, hst, hI⟩ := hsafe
        exact exit_normal hI (hfall st hst)
      | ret v => exact exit_ret hsafe
      | brk => exact Safe.stuck
      | cont => exact Safe.stuck
    | bad b => exact hsafe
    | stuck => exact Safe.stuck
    | contract => exact Safe.contract
    | outOfFuel => exact Safe.outOfFuel

theorem sound_all {P : Program} (hprog : ProgOK P) : ∀ n, CallSound P n ∧
    ∀ fd body, fd ∈ P.fns → fd.body = some body →
      StmtSound P (mkEnv P fd body) n ∧ LoopSound P (mkEnv P fd body) n
  | 0 => ⟨fun f fd stk ext m vs _ _ => by rw [callFn]; exact Safe.outOfFuel,
      fun fd body _ _ => ⟨fun _ _ s st after brk cnt o fr m _ _ _ => by rw [exec_zero]; exact Safe.outOfFuel,
        loop_zero⟩⟩
  | n + 1 => by
    obtain ⟨hC, hSL⟩ := sound_all hprog n
    refine ⟨call_step hprog fun fd body hf hb => (hSL fd body hf hb).1, fun fd body hf hb => ?_⟩
    obtain ⟨hS, hL⟩ := hSL fd body hf hb
    exact stmt_step (hprog.body hf hb).1 hS hL hC

end Borrowck.Proof
