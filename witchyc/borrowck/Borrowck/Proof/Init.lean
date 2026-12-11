import Borrowck.Proof.Stmt

/-! The start of a run: fresh storage for each local, the parameters set. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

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

/-- The values a run of a function on number arguments starts with. -/
def startVals (f : FnDecl) (args : List Int) : List Val :=
  args.map (fun n => Val.lf (.int n)) ++ List.replicate (f.locals.length - args.length) .uninit

theorem initial_inv {P : Program} {f : FnDecl} {body : Stmt} {main : Nat} {args : List Int}
    (hparams : ∀ i < f.sig.params.length, ∃ loc, f.locals[i]? = some loc ∧ loc.ty = tInt)
    (hlen : args.length = f.sig.params.length) (L : List Nat) :
    Inv (mkEnv P f body) L (initialState f) { fn := main, la := (allocLocals {} (startVals f args)).2 }
      (allocLocals {} (startVals f args)).1 := by
  have hpl : f.sig.params.length ≤ f.locals.length := by
    by_cases h : f.sig.params.length ≤ f.locals.length
    · exact h
    · obtain ⟨loc, hl, -⟩ := hparams f.locals.length (by omega)
      simp at hl
  have hvl : (startVals f args).length = f.locals.length := by simp [startVals]; omega
  obtain ⟨h1, h2, h3, h4, h5, h6⟩ := allocLocals_spec (startVals f args) {}
  simp only [Nat.zero_add] at h1 h2 h5 h6
  have hN : (mkEnv P f body).N = f.locals.length := rfl
  have hla : ∀ x (hx : x < f.locals.length), ((allocLocals {} (startVals f args)).2)[x]'(by rw [h1]; simp; omega) = x := by
    intro x hx; simp only [h1, List.getElem_range']; simp
  refine ⟨⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩, ⟨?_, ?_⟩, ?_⟩
  · simp [h1, hvl, hN]
  · rw [h1]; exact List.nodup_range' _
  · intro x hx
    have hx' : x < f.locals.length := by rw [h1] at hx; simp at hx; omega
    rw [hla x hx']
    exact ⟨_, h5 x (by omega)⟩
  · intro x hx
    have hx' : x < f.locals.length := by rw [h1] at hx; simp at hx; omega
    rw [hla x hx', h2]; omega
  · intro aid haid
    rw [h2] at haid
    rw [h6 aid (Or.inr (by omega))]
  · intro l hl; rw [h3]
  · intro l r h; rw [h3] at h; cases h
  · intro i j ri rj hij hi; rw [h3] at hi; cases hi
  · intro l r h; rw [h3] at h; cases h
  · simp [initialState, enumL, hN]
  · intro x hx
    rw [hN] at hx
    simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
      Option.getD_some, Borrowck.Env.local, mkEnv]
    split <;> simp [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx]
  · intro x hx hxl hyi
    rw [hN] at hx
    simp only [getH, initialState, List.getD_eq_getElem?_getD, getElem?_enumL_map, hx, dite_true,
      Option.getD_some] at hyi
    split at hyi
    · rename_i hxp
      obtain ⟨loc, hloc, hty⟩ := hparams x hxp
      have hxa : x < args.length := by omega
      refine ⟨.lf (.int args[x]), ?_, ?_⟩
      · have hal := h5 x (by omega)
        have hv : (startVals f args)[x]'(by omega) = .lf (.int args[x]) := by
          simp [startVals, List.getElem_append_left (by simpa using hxa : x < (args.map _).length)]
        rw [hv] at hal
        have haddr : ({ fn := main, la := (allocLocals {} (startVals f args)).2 } : Frame).addr x none =
            { aid := x, idx := 0, fld := none } := by
          simp only [Frame.addr, List.getD_eq_getElem?_getD]
          rw [List.getElem?_eq_getElem (by rw [h1]; simp; omega), hla x hx]; rfl
        rw [haddr]; exact cellAt_one_none hal
      · have hloc' : (mkEnv P f body).local x = loc := by
          simp [Borrowck.Env.local, mkEnv, List.getD_eq_getElem?_getD, hloc]
        rw [hloc', hty]
        exact ⟨.int args[x], rfl, args[x], rfl⟩
    · cases hyi

end Borrowck.Proof
