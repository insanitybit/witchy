import Borrowck.Proof.Init

/-!
# Soundness of the borrow checker

For a program that passes the checker (`checkProgram`: well-formedness and every function's
`checkFn`) and whose references point at pointees of the kinds the proof covers (`inFragment`,
see `Borrowck/Proof/Fragment.lean`), a call never reaches a bad state (a use of freed storage, a read
of uninitialized storage, a use of a revoked reference, a write through a shared one, a use
of a dead token, or a double free) when it starts from a well-formed state: the suspended
frames below it keep their invariants, its arguments have the parameter types, each
lifetime parameter standing for places of those frames, the token table agrees with the
frames' storage, and no frame holds an argument's token (`CallPre`). Running a function on
numbers from empty memory is such a start.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

theorem soundness (P : Program) (hfrag : inFragment P = true)
    (hcheck : checkProgram P = .ok ()) :
    ∀ fuel f fd stk ext m vs, P.fns[f]? = some fd → CallPre P fd stk ext m vs →
      ∀ b, callFn P fuel f m vs ≠ .bad b :=
  fun fuel f fd stk ext m vs hfd hpre =>
    Safe.not_bad ((sound_all ⟨hfrag, hcheck⟩ fuel).1 f fd stk ext m vs hfd hpre)

/-- Running a function whose parameters are numbers, from empty memory. -/
theorem soundness_run (P : Program) (hfrag : inFragment P = true)
    (hcheck : checkProgram P = .ok ())
    (main : Nat) (f : FnDecl) (hmain : P.fns[main]? = some f)
    (hparams : ∀ t ∈ f.sig.params, t = tInt) :
    ∀ fuel args b, Sem.runFn P fuel main args ≠ .bad b := by
  intro fuel args b
  unfold runFn
  by_cases hlen : args.length = f.sig.params.length
  · refine soundness P hfrag hcheck fuel main f [] ⟨fun _ _ _ _ => False, fun _ _ _ _ => False⟩ {} _ hmain
      ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ b
    · simp
    · exact ⟨fun _ _ => rfl, fun _ _ => rfl, { wf := fun _ _ h => (by cases h), tree := fun _ _ _ _ _ h => (by cases h), heap := fun _ _ h => (by cases h) }⟩
    · simp [keepLa]
    · simp [keepLa]
    · exact ⟨fun _ _ _ _ h => h.elim, fun _ _ _ _ h => h.elim⟩
    · trivial
    · simp
    · simpa using hlen
    · intro i h1 h2
      rw [hparams _ (List.getElem_mem h2)]
      simp only [List.getElem_map]
      exact ⟨.int args[i], rfl, args[i], rfl⟩
    · refine ⟨⟨fun _ h => by simp [keepLa] at h, fun _ _ => rfl, ?_, ?_, ?_⟩, ⟨?_, ?_, ?_, ?_⟩, ?_⟩
      · intro _ _ h; cases h
      · intro _ _ h; cases h
      · intro _ _ _ _ h; cases h
      · intro _ _ h; cases h.1
      · intro _ _ _ _ h; cases h.1
      · intro _ _ h; cases h.1
      · intro _ _ h; cases h.1
      · intro _ _ h; simp [isLive] at h
    · have : (args.map fun n => Val.lf (.int n)).flatMap Val.toks = [] := by
        rw [List.flatMap_eq_nil_iff]; intro v hv; simp only [List.mem_map] at hv
        obtain ⟨n, -, rfl⟩ := hv; rfl
      rw [this]; exact ⟨List.nodup_nil, fun _ h => by cases h⟩
    · refine ⟨fun _ _ h => ?_, fun _ _ _ h => ?_, fun _ _ h => ?_⟩ <;> exact absurd h.1 (by simp [isLive])
    · refine Unpinned.nil ?_
      rw [mutLoans, List.filter_eq_nil_iff]; intro p hp; simp only [List.mem_flatMap, List.mem_map] at hp
      obtain ⟨_, ⟨n, -, rfl⟩, hp⟩ := hp; simp [Val.loans] at hp
    · intro _ _ _ _ h; cases h
    · intro _ h; cases h
    · intro _ _ _ _ _ _ _ _ _ _ _ Z hZ; cases hZ
    · intro _ h; cases h
    · intro _ _ _ _ _ _ _ _ _ _ _ _ G hG; cases hG
    · intro i h1 h2
      exact TgtOK.of_nil (by simp only [List.getElem_map]; rfl)
    · intro p hp
      rw [mutLoans, List.mem_filter] at hp; simp only [List.mem_flatMap, List.mem_map] at hp
      obtain ⟨⟨_, ⟨n, -, rfl⟩, hp⟩, -⟩ := hp; simp [Val.loans] at hp
    · exact fun _ _ _ _ => ⟨fun _ _ _ h => h.elim, fun _ _ _ h => h.elim⟩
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
