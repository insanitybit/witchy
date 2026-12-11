import Borrowck.Proof.Inv

/-! Facts about the semantics' memory operations. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

/-! Revocation. -/

def revokes (m : Mem) (via : Option Nat) (a : Addr) (w : Bool) (i : Nat) (r : LoanR) : Bool :=
  r.active && r.addr.overlap a && (w || r.kind == .mut) &&
    !(match via with | some l => chainOf m l | none => []).contains i

@[simp] theorem revoke_allocs (m : Mem) via a w : (revoke m via a w).allocs = m.allocs := rfl
@[simp] theorem revoke_nextA (m : Mem) via a w : (revoke m via a w).nextA = m.nextA := rfl
@[simp] theorem revoke_nextL (m : Mem) via a w : (revoke m via a w).nextL = m.nextL := rfl
@[simp] theorem revoke_toks (m : Mem) via a w : (revoke m via a w).toks = m.toks := rfl

theorem revoke_loans (m : Mem) via a w i :
    (revoke m via a w).loans i = (m.loans i).map fun r =>
      if revokes m via a w i r then { r with active := false } else r := by
  cases h : m.loans i with
  | none => simp [revoke, h]
  | some r =>
    simp only [revoke, h, Option.map_some, revokes]
    exact (apply_ite some _ _ _).symm

theorem revoke_loans_some {m : Mem} {via a w i r'} (h : (revoke m via a w).loans i = some r') :
    ∃ r, m.loans i = some r ∧ r'.kind = r.kind ∧ r'.addr = r.addr ∧ r'.parent = r.parent ∧
      (r'.active = true → r.active = true) := by
  rw [revoke_loans] at h
  cases hm : m.loans i with
  | none => simp [hm] at h
  | some r =>
    simp only [hm, Option.map_some, Option.some.injEq] at h
    refine ⟨r, rfl, ?_⟩
    split at h <;> subst h <;> simp

theorem revoke_loans_none {m : Mem} {via a w i} :
    (revoke m via a w).loans i = none ↔ m.loans i = none := by
  rw [revoke_loans]; cases m.loans i <;> simp

theorem revoke_keep {m : Mem} {via a w i r} (h : m.loans i = some r)
    (hk : revokes m via a w i r = false) : (revoke m via a w).loans i = some r := by
  rw [revoke_loans, h]; simp [hk]

theorem cellAt_revoke (m : Mem) via a w b : cellAt (revoke m via a w) b = cellAt m b := rfl
theorem isLive_revoke (m : Mem) via a w b : isLive (revoke m via a w) b = isLive m b := rfl

/-! Chains of parentless loans. -/

theorem chainOf_root {m : Mem} {l r} (h : m.loans l = some r) (hp : r.parent = none) :
    chainOf m l = [l] := by
  simp [chainOf, chain, h, hp]

theorem validLoan_root {m : Mem} {l r} (h : m.loans l = some r) (hp : r.parent = none) :
    validLoan m l = r.active := by
  simp [validLoan, chainOf_root h hp, loanActive, h]

/-! Frames. -/

theorem addr_overlap {fr : Frame} {x y : Nat} {pf qf : Option Nat}
    (hx : x < fr.la.length) (hy : y < fr.la.length) (hnd : fr.la.Nodup)
    (h : (fr.addr x pf).overlap (fr.addr y qf) = true) : x = y ∧ ovlF pf qf = true := by
  simp only [Frame.addr, Addr.overlap, Bool.and_eq_true, beq_iff_eq] at h
  obtain ⟨⟨h1, -⟩, h3⟩ := h
  rw [List.getD_eq_getElem?_getD, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx,
    List.getElem?_eq_getElem hy] at h1
  exact ⟨(List.Nodup.getElem_inj hnd).mp h1, h3⟩

theorem addr_aid {fr : Frame} {x : Nat} {pf} (hx : x < fr.la.length) :
    (fr.addr x pf).aid = fr.la[x] := by
  simp [Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx]

theorem ovlF_comm (a b : Option Nat) : ovlF a b = ovlF b a := by
  cases a <;> cases b <;> simp [ovlF, Bool.beq_comm]

theorem ovl_eq_ovlF (a b : Option Nat) : ovl a b = ovlF a b := by
  cases a <;> cases b <;> simp [ovl, ovlF]

theorem overlap_comm (a b : Addr) : a.overlap b = b.overlap a := by
  simp only [Addr.overlap, ovlF_comm a.fld, Bool.beq_comm (a := a.aid), Bool.beq_comm (a := a.idx)]

end Borrowck.Proof
