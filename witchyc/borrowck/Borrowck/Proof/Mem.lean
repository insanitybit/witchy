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

theorem chain_congr {m m' : Mem} (h : m'.loans = m.loans) : ∀ n l, chain m' n l = chain m n l
  | 0, _ => rfl
  | n + 1, l => by
    simp only [chain, h]
    cases m.loans l with
    | none => rfl
    | some r => cases r.parent <;> simp [chain_congr h n]

theorem chainOf_congr {m m' : Mem} (h : m'.loans = m.loans) (l : Nat) : chainOf m' l = chainOf m l :=
  chain_congr h _ _

theorem validLoan_congr {m m' : Mem} (h : m'.loans = m.loans) (l : Nat) : validLoan m' l = validLoan m l := by
  have : loanActive m' = loanActive m := by funext i; simp only [loanActive, h]
  simp only [validLoan, chainOf_congr h, this]

theorem LoanTree.congr {m m' : Mem} (ht : LoanTree m) (h : m'.loans = m.loans) (hA : m.nextA ≤ m'.nextA) :
    LoanTree m' where
  wf := by
    intro l r hr
    rw [h] at hr
    obtain ⟨h1, h2⟩ := ht.wf l r hr
    exact ⟨Nat.lt_of_lt_of_le h1 hA, fun p hp => by rw [h]; exact h2 p hp⟩
  roots := fun l r hr => ht.roots l r (h ▸ hr)
  tree := by
    intro i j ri rj hij hi hj vi vj hov hk
    rw [h] at hi hj; rw [validLoan_congr h] at vi vj; rw [chainOf_congr h, chainOf_congr h]
    exact ht.tree i j ri rj hij hi hj vi vj hov hk

/-! The loan forest while every loan is a root. -/

theorem LoanTree.of_disj {m : Mem}
    (hwf : ∀ l r, m.loans l = some r → r.parent = none ∧ r.addr.aid < m.nextA)
    (hdisj : ∀ i j ri rj, i ≠ j → m.loans i = some ri → m.loans j = some rj → ri.active = true →
      rj.active = true → ri.addr.overlap rj.addr = true → ri.kind = .shr ∧ rj.kind = .shr) :
    LoanTree m where
  wf := fun l r h => ⟨(hwf l r h).2, fun p hp => by rw [(hwf l r h).1] at hp; cases hp⟩
  roots := fun l r h => (hwf l r h).1
  tree := by
    intro i j ri rj hij hi hj vi vj hov hk
    rw [validLoan_root hi (hwf i ri hi).1] at vi
    rw [validLoan_root hj (hwf j rj hj).1] at vj
    obtain ⟨h1, h2⟩ := hdisj i j ri rj hij hi hj vi vj hov
    rw [h1, h2] at hk; simp at hk

theorem LoanTree.loans_wf {m : Mem} (h : LoanTree m) :
    ∀ l r, m.loans l = some r → r.parent = none ∧ r.addr.aid < m.nextA :=
  fun l r hr => ⟨h.roots l r hr, (h.wf l r hr).1⟩

theorem LoanTree.disj {m : Mem} (h : LoanTree m) :
    ∀ i j ri rj, i ≠ j → m.loans i = some ri → m.loans j = some rj → ri.active = true →
      rj.active = true → ri.addr.overlap rj.addr = true → ri.kind = .shr ∧ rj.kind = .shr := by
  intro i j ri rj hij hi hj ai aj hov
  have vi : validLoan m i = true := by rw [validLoan_root hi (h.roots i ri hi)]; exact ai
  have vj : validLoan m j = true := by rw [validLoan_root hj (h.roots j rj hj)]; exact aj
  cases hki : ri.kind <;> cases hkj : rj.kind
  · exact ⟨rfl, rfl⟩
  all_goals
    exfalso
    rcases h.tree i j ri rj hij hi hj vi vj hov (by simp [hki, hkj]) with hc | hc
    · rw [chainOf_root hj (h.roots j rj hj)] at hc; exact hij (List.mem_singleton.mp hc)
    · rw [chainOf_root hi (h.roots i ri hi)] at hc; exact hij (List.mem_singleton.mp hc).symm

theorem MemOK.loans_wf {env : Env} {fr : Frame} {m : Mem} (hm : MemOK env fr m) :
    ∀ l r, m.loans l = some r → r.parent = none ∧ r.addr.aid < m.nextA := hm.loans.loans_wf

theorem MemOK.disj {env : Env} {fr : Frame} {m : Mem} (hm : MemOK env fr m) :
    ∀ i j ri rj, i ≠ j → m.loans i = some ri → m.loans j = some rj → ri.active = true →
      rj.active = true → ri.addr.overlap rj.addr = true → ri.kind = .shr ∧ rj.kind = .shr :=
  hm.loans.disj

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
