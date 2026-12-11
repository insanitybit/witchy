import Borrowck.Proof.Init

/-!
# Soundness of the borrow checker

For a program in the fragment (`inFragment`, see `Borrowck/Proof/Fragment.lean`) whose
functions all pass `checkFn`, running a function that takes numbers never reaches a bad
state: a use of freed storage, a read of uninitialized storage, a use of a revoked
reference, or a write through a shared one.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

theorem soundness (P : Program) (hfrag : inFragment P = true)
    (hcheck : ∀ f ∈ P.fns, checkFn P f = .ok ())
    (main : Nat) (f : FnDecl) (hmain : P.fns[main]? = some f)
    (hparams : ∀ i < f.sig.params.length, ∃ loc, f.locals[i]? = some loc ∧ loc.ty = tInt) :
    ∀ fuel args b, Sem.runFn P fuel main args ≠ .bad b := by
  intro fuel args b
  have hf : f ∈ P.fns := List.mem_of_getElem? hmain
  have hfi := List.all_eq_true.mp hfrag f hf
  have hck := hcheck f hf
  unfold runFn
  cases fuel with
  | zero => rw [callFn]; simp
  | succ n =>
    rw [callFn]
    simp only [hmain]
    cases hb : f.body with
    | none => simp
    | some body =>
      simp only [fnInFragment, hb, Bool.and_eq_true, List.all_eq_true, decide_eq_true_eq] at hfi
      obtain ⟨⟨hstmt, htys⟩, hnd⟩ := hfi
      simp only [checkFn, hb] at hck
      exsimp at hck
      obtain ⟨o, hc, -⟩ := hck
      simp only [List.length_map]
      split
      · simp
      rename_i hlen
      simp only [bne_iff_ne, ne_eq, Decidable.not_not] at hlen
      have henv : EnvOK (mkEnv P f body) := by
        intro x hx
        have hx' : x < f.locals.length := hx
        have := htys f.locals[x] (List.getElem_mem hx')
        simpa [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx'] using this
      have hgood : Good (mkEnv P f body) body := by
        refine ⟨hstmt, fun p hp => ?_⟩
        exact site_of_mem hnd hp
      have hI := initial_inv (P := P) (body := body) (main := main) hparams hlen
        (liveBefore f.locals.length body [] [] [])
      have hsafe := (sound_all (P := P) henv n).1 body _ [] [] [] o _ _ hgood hc hI
      have hnb := Safe.not_bad hsafe
      simp only [startVals] at hnb
      split
      · simp
      · simp
      · simp
      · rename_i b' hb'
        exact absurd hb' (hnb b')
      · simp
      · simp
      · simp

end Borrowck.Proof
