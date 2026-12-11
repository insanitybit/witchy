import Borrowck.Proof.Init

/-!
# Soundness of the borrow checker

For a program in the fragment (`inFragment`, see `Borrowck/Proof/Fragment.lean`) whose
functions all pass `checkFn`, a call never reaches a bad state (a use of freed storage, a read
of uninitialized storage, a use of a revoked reference, a write through a shared one, a use
of a dead token, or a double free) when it starts from a well-formed state: the suspended
frames below it keep their invariants, and its arguments have the parameter types, each
lifetime parameter standing for places of those frames (`CallPre`). Running a function on
numbers from empty memory is such a start.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

theorem soundness (P : Program) (hfrag : inFragment P = true)
    (hcheck : ∀ f ∈ P.fns, checkFn P f = .ok ()) :
    ∀ fuel f fd stk ext m vs, P.fns[f]? = some fd → CallPre P fd stk ext m vs →
      ∀ b, callFn P fuel f m vs ≠ .bad b :=
  fun fuel f fd stk ext m vs hfd hpre =>
    Safe.not_bad ((sound_all ⟨hfrag, hcheck⟩ fuel).1 f fd stk ext m vs hfd hpre)

/-- Running a function whose parameters are numbers, from empty memory. -/
theorem soundness_run (P : Program) (hfrag : inFragment P = true)
    (hcheck : ∀ f ∈ P.fns, checkFn P f = .ok ())
    (main : Nat) (f : FnDecl) (hmain : P.fns[main]? = some f)
    (hparams : ∀ t ∈ f.sig.params, t = tInt) :
    ∀ fuel args b, Sem.runFn P fuel main args ≠ .bad b := by
  intro fuel args b
  unfold runFn
  by_cases hlen : args.length = f.sig.params.length
  · refine soundness P hfrag hcheck fuel main f [] (fun _ _ _ _ => False) {} _ hmain ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ b
    · simp
    · exact ⟨fun _ _ => rfl, fun _ _ => rfl, fun _ _ h => (by cases h), fun _ _ _ _ _ h => (by cases h)⟩
    · simp [keepLa]
    · simp [keepLa]
    · intro _ _ _ _ h; exact h.elim
    · trivial
    · simp
    · simpa using hlen
    · intro i h1 h2
      rw [hparams _ (List.getElem_mem h2)]
      simp only [List.getElem_map]
      exact ⟨.int args[i], rfl, args[i], rfl⟩
  · cases fuel with
    | zero => rw [callFn]; simp
    | succ n =>
      rw [callFn]
      simp only [hmain]
      cases f.body with
      | none => simp
      | some body =>
        simp [hlen]

end Borrowck.Proof
