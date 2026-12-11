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

theorem except_bind_ok {α} {x : Except String α} {g : α → Except String Unit}
    (h : (x >>= g) = .ok ()) : ∃ a, x = .ok a ∧ g a = .ok () := by
  cases x with
  | error e => cases h
  | ok a => exact ⟨a, rfl, h⟩

theorem checkFns_ok {P : Program} : ∀ {fs : List FnDecl}, checkFns P fs = .ok () → ∀ f ∈ fs, checkFn P f = .ok ()
  | [], _, f, hf => by cases hf
  | g :: gs, h, f, hf => by
    simp only [checkFns] at h
    obtain ⟨⟨⟩, hg, hr⟩ := except_bind_ok h
    rcases List.mem_cons.mp hf with rfl | hf
    · exact hg
    · exact checkFns_ok hr f hf

theorem checkFn_split {P : Program} {fd : FnDecl} (h : checkFn P fd = .ok ()) :
    fnWF P fd = .ok () ∧ checkBody P fd = .ok () := by
  simp only [checkFn] at h
  obtain ⟨⟨⟩, hw, hb⟩ := except_bind_ok h
  exact ⟨hw, hb⟩

theorem fnWF_ok {P : Program} {fd : FnDecl} (h : fnWF P fd = .ok ()) :
    sigWF P.adts fd.sig = true ∧ ∀ body, fd.body = some body →
      (fd.locals.all fun l => tyWF P.adts l.nslots l.ty) = true ∧ paramsOK fd = true ∧
      ((collectSites body).map (·.1)).Nodup ∧ stmtOK P.adts fd.locals fd.locals.length body = true := by
  simp only [fnWF] at h
  split at h
  · cases h
  rename_i hs
  refine ⟨by simpa using hs, fun body hb => ?_⟩
  simp only [hb] at h
  split at h
  · cases h
  split at h
  · cases h
  split at h
  · cases h
  split at h
  · cases h
  rename_i h1 h2 h3 h4
  exact ⟨by simpa using h1, by simpa using h2, by simpa using h3, by simpa using h4⟩

/-- A program in the fragment that passes the checker. -/
def ProgOK (P : Program) : Prop := inFragment P = true ∧ checkProgram P = .ok ()

theorem ProgOK.check {P : Program} (h : ProgOK P) : builtinAdtsOK P.adts = true ∧ ∀ f ∈ P.fns, checkFn P f = .ok () := by
  have h2 := h.2
  simp only [checkProgram] at h2
  split at h2
  · cases h2
  rename_i hb
  exact ⟨by simpa using hb, checkFns_ok h2⟩

theorem ProgOK.fn {P : Program} (h : ProgOK P) {fd : FnDecl} (hf : fd ∈ P.fns) :
    fnInFragment P.adts fd = true := by
  obtain ⟨hsw, hbody⟩ := fnWF_ok (checkFn_split (h.check.2 fd hf)).1
  have hk := List.all_eq_true.mp h.1 fd hf
  simp only [Bool.and_eq_true] at hk
  simp only [fnInFragment, Bool.and_eq_true]
  refine ⟨sigOK_of hsw (by simp only [Bool.and_eq_true]; exact hk.1), ?_⟩
  cases hb : fd.body with
  | none => rfl
  | some body =>
    obtain ⟨hl, hp, hn, hs⟩ := hbody body hb
    have hk2 := hk.2
    simp only [hb, List.all_eq_true] at hk2
    simp only [List.all_eq_true] at hl
    simp only [Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq]
    exact ⟨⟨⟨hs, fun l hl' => tyOK_of (hl l hl') (hk2 l hl')⟩, hn⟩, hp⟩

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
  refine ⟨⟨?_, ?_, ⟨rfl, rfl⟩, h.sigs, h.check.1⟩, ⟨hstmt, fun p hp => site_of_mem hnd hp⟩,
    hpar⟩
  · intro x hx
    have hx' : x < fd.locals.length := hx
    have := htys fd.locals[x] (List.getElem_mem hx')
    simpa [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx'] using this
  · exact tyOK_lts (sigOK_result hsig)

theorem checkFn_ok {P : Program} {fd : FnDecl} {body : Stmt} (h' : checkFn P fd = .ok ())
    (hb : fd.body = some body) :
    ∃ o, checkStmt (mkEnv P fd body) fd.locals.length body (initialState fd) [] [] [] = .ok o ∧
      ∀ st, o.fall = some st → fd.sig.result.erase = tInt := by
  have h := (checkFn_split h').2
  simp only [checkBody, hb] at h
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
    obtain ⟨o, hc, hfall⟩ := checkFn_ok (hprog.check.2 fd hmem) hb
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
