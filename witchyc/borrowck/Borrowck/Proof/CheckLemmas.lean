import Borrowck.Proof.Join

/-! Reading the checker's statements back. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem assignLocal_ok {st live x slots st'} (h : assignLocal env st live x slots = .ok st') :
    accessOK env st (lerase live x) { root := x } .shallow = true ∧
      (slots.all fun s => s.all (loanOK env { root := x } .shallow)) = true ∧
      st' = killThrough env (setH st x { init := .yes, slots }) x none := by
  simp only [assignLocal] at h
  exsimp at h
  obtain ⟨-, u, ha, hs, rfl⟩ := h
  exact ⟨checkAccess_ok ha, by simpa using hs, rfl⟩

theorem checkAssign_use {st live x o st'} (h : checkAssign env st live x (.use o) = .ok st') :
    ∃ av st1 slots,
      Borrowck.evalOperand env st (lunion (lerase live x) o.uses) o = .ok (av, st1) ∧
      buildSlots env (env.local x).name (env.local x).ty (env.local x).nslots
        [((env.local x).ty, av)] = .ok slots ∧
      assignLocal env st1 (lunion (lerase live x) o.uses) x slots = .ok st' := by
  simp only [checkAssign, Rv.uses] at h
  exsimp at h
  obtain ⟨⟨av, st1⟩, h1, slots, h2, h3⟩ := h
  exact ⟨av, st1, slots, h1, h2, h3⟩

theorem checkAssign_borrow {st live x n k p st'} (h : checkAssign env st live x (.borrow n k p) = .ok st') :
    (getH st p.root).init = .yes ∧ ∃ pi pt, placeInfo env.adts env.locals p = some pi ∧
      pi.ty.toPointee = some pt ∧ (pi.derefKind = some .shr → k = .shr) ∧
      accessOK env st (lerase live x) p (if k == .mut then .write else .read) = true ∧
      (p.deref = true → holderReadOK env st p = true) ∧
      (pt.lts.all fun l => ((getH st p.root).set l).all
        (loanOK env p (if k == .mut then .write else .read))) = true ∧
      ∃ slots, buildSlots env (env.local x).name (env.local x).ty (env.local x).nslots
        [((env.local x).ty, borrowAV st (env.local p.root).nslots n k pt
          (if p.deref then (getH st p.root).set pi.derefLt else []) p.root)] = .ok slots ∧
      assignLocal env st (lerase live x) x slots = .ok st' := by
  simp only [checkAssign] at h
  exsimp at h
  obtain ⟨u, hi, pi, hpi, h⟩ := h
  split at h
  · rename_i pt hpt
    exsimp at h
    obtain ⟨hshr, u', ha, hown, hself, slots, hb, has⟩ := h
    refine ⟨requireInit_ok hi, pi, pt, pinfo_ok hpi, hpt, fun hd => ?_, checkAccess_ok ha,
      fun hd => by simpa [hd] using hown, by simpa using hself, slots, hb, has⟩
    cases k <;> simp_all
  · simp at h

theorem checkAssign_con {st live x tag os st'} (h : checkAssign env st live x (.con tag os) = .ok st') :
    ∃ a args d vr, (env.local x).ty = .adt a args ∧ env.adts[a]? = some d ∧
      d.variants[tag]? = some vr ∧ vr.fields.length = os.length ∧
      ∃ avs st1 slots,
        evalOperands env (lunion (lerase live x) (opsUses os)) st os = .ok (avs, st1) ∧
        buildSlots env (env.local x).name (env.local x).ty (env.local x).nslots
          ((vr.fields.map fun f => Ty.leaf (f.subst args)).zip avs) = .ok slots ∧
        assignLocal env st1 (lunion (lerase live x) (opsUses os)) x slots = .ok st' := by
  simp only [checkAssign, Rv.uses] at h
  split at h
  · rename_i a args hty
    split at h
    · rename_i d hd
      split at h
      · rename_i vr hvr
        exsimp at h
        obtain ⟨hl, ⟨avs, st1⟩, h1, slots, h2, h3⟩ := h
        refine ⟨a, args, d, vr, hty, hd, hvr, by simpa using hl, avs, st1, slots, h1, h2, h3⟩
      · simp at h
    · simp at h
  · simp at h

theorem checkAssign_call {st live x f os st'} (h : checkAssign env st live x (.call f os) = .ok st') :
    ∃ fname sig avs st1 inst slots, calleeSig env f = .ok (fname, sig) ∧
      evalOperands env (lunion (lerase live x) (opsUses os)) st os = .ok (avs, st1) ∧
      instantiate env fname sig avs = .ok inst ∧
      buildSlots env (env.local x).name (env.local x).ty (env.local x).nslots
        [((env.local x).ty, { ty := sig.result, env := inst })] = .ok slots ∧
      assignLocal env st1 (lunion (lerase live x) (opsUses os)) x slots = .ok st' := by
  simp only [checkAssign, Rv.uses] at h
  exsimp at h
  obtain ⟨⟨fname, sig⟩, h0, ⟨avs, st1⟩, h1, inst, h2, slots, h3, h4⟩ := h
  exact ⟨fname, sig, avs, st1, inst, slots, h0, h1, h2, h3, h4⟩

theorem checkWrite_deref {st live p o st'} (h : checkWrite env st live p o = .ok st')
    (hd : p.deref = true) :
    (getH st p.root).init = .yes ∧ ∃ pi, placeInfo env.adts env.locals p = some pi ∧
      ∃ av, Borrowck.evalOperand env st (lunion (lunion live [p.root]) o.uses) o = .ok (av, st') ∧
      (∃ cs, contribs pi.ty av = some cs ∧ (cs.all fun c => c.set.sub ((getH st' p.root).set c.dl)) = true ∧
        (∀ c ∈ cs, ∀ j, c.dl = .v j → pi.ty.slotInv env.adts j = true →
          ((getH st' p.root).set c.dl).sub c.set = true)) ∧
      (getH st' p.root).init = .yes ∧ pi.derefKind = some .mut ∧
      accessOK env st' (lunion (lunion live [p.root]) o.uses) p .write = true ∧
      pi.ty.hasTok env.adts = false := by
  simp only [checkWrite] at h
  exsimp at h
  obtain ⟨u, hi, pi, hpi, hnt, ⟨av, st1⟩, he, h⟩ := h
  split at h
  · rename_i cs hcs
    simp only [hd, ite_true] at h
    exsimp at h
    obtain ⟨u2, hi2, hk, u', ha, hsub, heq, rfl⟩ := h
    refine ⟨requireInit_ok hi, pi, pinfo_ok hpi, av, he, ⟨cs, hcs, by simpa using hsub, fun c hc j hj hi => ?_⟩, requireInit_ok hi2, ?_, checkAccess_ok ha,
      by simpa using hnt⟩
    · have := List.all_eq_true.mp (by simpa using heq) c hc
      rw [hj] at this ⊢
      simpa [hi] using this
    · simpa using hk
  · simp at h

theorem checkWrite_field {st live p o st'} (h : checkWrite env st live p o = .ok st')
    (hd : p.deref = false) :
    (getH st p.root).init = .yes ∧ ∃ pi, placeInfo env.adts env.locals p = some pi ∧
      ∃ av st1 cs, Borrowck.evalOperand env st (lunion (lunion live [p.root]) o.uses) o = .ok (av, st1) ∧
      contribs pi.ty av = some cs ∧ (getH st1 p.root).init = .yes ∧ p.pf.isSome ∧
      pi.ty.hasTok env.adts = false ∧
      accessOK env st1 (lunion (lunion live [p.root]) o.uses) p .shallow = true ∧
      fieldWriteOK ((env.local p.root).ty.slotInv env.adts) (getH st1 p.root).slots cs = true ∧
      st' = killThrough env (setH st1 p.root { getH st1 p.root with
        slots := writeSlots ((env.local p.root).ty.slotInv env.adts) (getH st1 p.root).slots cs })
        p.root p.pf := by
  simp only [checkWrite] at h
  exsimp at h
  obtain ⟨u, hi, pi, hpi, hnt, ⟨av, st1⟩, he, h⟩ := h
  split at h
  · rename_i cs hcs
    simp only [hd, Bool.false_eq_true, ite_false] at h
    exsimp at h
    obtain ⟨u2, hi2, hpf, u', ha, hf, rfl⟩ := h
    refine ⟨requireInit_ok hi, pi, pinfo_ok hpi, av, st1, cs, he, hcs, requireInit_ok hi2, ?_, by simpa using hnt,
      checkAccess_ok ha, by simpa using hf, rfl⟩
    cases hp : p.pf <;> simp_all
  · simp at h

end Borrowck.Proof
