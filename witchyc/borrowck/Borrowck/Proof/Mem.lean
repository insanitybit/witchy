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

theorem Pure.congr {m m' : Mem} (h : m'.loans = m.loans) {p : Nat} (hp : Pure m p) : Pure m' p := by
  intro e he re q rq hre hq hrq
  rw [chainOf_congr h] at he; rw [h] at hre hrq
  exact hp e he re q rq hre hq hrq

theorem LoanTree.congr {m m' : Mem} (ht : LoanTree m) (h : m'.loans = m.loans) (hA : m.nextA ≤ m'.nextA) :
    LoanTree m' where
  wf := by
    intro l r hr
    rw [h] at hr
    obtain ⟨h1, h2⟩ := ht.wf l r hr
    refine ⟨Nat.lt_of_lt_of_le h1 hA, fun p hp => ?_⟩
    obtain ⟨hlt, rp, hrp, hk, hw⟩ := h2 p hp
    exact ⟨hlt, rp, by rw [h]; exact hrp, hk, hw.imp_right fun h' => ⟨h'.1, h'.2.congr h⟩⟩
  tree := by
    intro i j ri rj hij hi hj vi vj hov hk
    rw [h] at hi hj; rw [validLoan_congr h] at vi vj; rw [chainOf_congr h, chainOf_congr h]
    exact ht.tree i j ri rj hij hi hj vi vj hov hk
  heap := by
    intro p rp hp hk hkid j rj hj vj hpj hne
    rw [h] at hp hj; rw [validLoan_congr h] at vj; rw [chainOf_congr h] at hpj
    refine ht.heap p rp hp hk ?_ j rj hj vj hpj hne
    obtain ⟨d, rd, rp', h1, h2, h3, hw, hv⟩ := hkid
    rw [h] at h1 h3; rw [validLoan_congr h] at hv
    exact ⟨d, rd, rp', h1, h2, h3, hw, hv⟩


/-! Facts the loan forest gives. -/

theorem LoanTree.aid_lt {m : Mem} (h : LoanTree m) :
    ∀ l r, m.loans l = some r → r.addr.aid < m.nextA := fun l r hr => (h.wf l r hr).1

/-- Two active root loans that overlap are both shared. -/
theorem LoanTree.disj_root {m : Mem} (h : LoanTree m) :
    ∀ i j ri rj, i ≠ j → m.loans i = some ri → m.loans j = some rj → ri.parent = none →
      rj.parent = none → ri.active = true → rj.active = true → ri.addr.overlap rj.addr = true →
      ri.kind = .shr ∧ rj.kind = .shr := by
  intro i j ri rj hij hi hj pi pj ai aj hov
  have vi : validLoan m i = true := by rw [validLoan_root hi pi]; exact ai
  have vj : validLoan m j = true := by rw [validLoan_root hj pj]; exact aj
  cases hki : ri.kind <;> cases hkj : rj.kind
  · exact ⟨rfl, rfl⟩
  all_goals
    exfalso
    rcases h.tree i j ri rj hij hi hj vi vj hov (by simp [hki, hkj]) with hc | hc
    · rw [chainOf_root hj pj] at hc; exact hij (List.mem_singleton.mp hc)
    · rw [chainOf_root hi pi] at hc; exact hij (List.mem_singleton.mp hc).symm

theorem MemOK.aid_lt {env : Env} {fr : Frame} {m : Mem} (hm : MemOK env fr m) :
    ∀ l r, m.loans l = some r → r.addr.aid < m.nextA := hm.loans.aid_lt

theorem MemOK.disj_root {env : Env} {fr : Frame} {m : Mem} (hm : MemOK env fr m) :
    ∀ i j ri rj, i ≠ j → m.loans i = some ri → m.loans j = some rj → ri.parent = none →
      rj.parent = none → ri.active = true → rj.active = true → ri.addr.overlap rj.addr = true →
      ri.kind = .shr ∧ rj.kind = .shr :=
  hm.loans.disj_root

/-! Chains. A loan's parent is older, so its chain lists loans no newer than it. -/

/-- Every loan's parent is older. -/
def ParentLt (m : Mem) : Prop := ∀ l r p, m.loans l = some r → r.parent = some p → p < l

theorem LoanTree.parentLt {m : Mem} (h : LoanTree m) : ParentLt m :=
  fun l r p hr hp => ((h.wf l r hr).2 p hp).1

theorem chain_le {m : Mem} (hp : ParentLt m) : ∀ n l, ∀ x ∈ chain m n l, x ≤ l
  | 0, l, x, hx => by simp [chain] at hx
  | n + 1, l, x, hx => by
    simp only [chain] at hx
    cases hl : m.loans l with
    | none => simp [hl] at hx; omega
    | some r =>
      simp only [hl, List.mem_cons] at hx
      rcases hx with rfl | hx
      · exact Nat.le_refl _
      · cases hq : r.parent with
        | none => simp [hq] at hx
        | some q =>
          simp only [hq] at hx
          have := chain_le hp n q x hx
          have := hp l r q hl hq
          omega

theorem chain_fuel' {m : Mem} (hp : ParentLt m) : ∀ n k l, l < n → l < k → chain m n l = chain m k l
  | 0, _, l, h, _ => by omega
  | _ + 1, 0, l, _, h => by omega
  | n + 1, k + 1, l, h1, h2 => by
    simp only [chain]
    cases hl : m.loans l with
    | none => rfl
    | some r =>
      cases hq : r.parent with
      | none => simp [hq]
      | some q =>
        have := hp l r q hl hq
        simp only [hq, List.cons.injEq, true_and]
        exact chain_fuel' hp n k q (by omega) (by omega)

/-- With enough fuel the chain is the whole chain. -/
theorem chain_fuel {m : Mem} (hp : ParentLt m) (n l : Nat) (h : l < n) : chain m n l = chainOf m l :=
  chain_fuel' hp n (l + 1) l h (Nat.lt_succ_self l)

/-- A loan's chain is the loan followed by its parent's chain. -/
theorem chainOf_parent {m : Mem} (hp : ParentLt m) {l r q} (hl : m.loans l = some r)
    (hq : r.parent = some q) : chainOf m l = l :: chainOf m q := by
  have := hp l r q hl hq
  simp only [chainOf, chain, hl, hq]
  rw [chain_fuel hp l q this]; rfl

/-- The chain of an optional parent: the loans an access through it spares. -/
def ancOf (m : Mem) : Option Nat → List Nat
  | some q => chainOf m q
  | none => []

theorem mem_chainOf_self (m : Mem) (l : Nat) : l ∈ chainOf m l := by
  simp only [chainOf, chain]; cases m.loans l <;> simp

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

/-! Revocation along chains: what reborrows need. An access by the owner that spares the
root of a valid chain spares the whole chain, and an access through a valid loan `l0` ends
only valid loans strictly below `l0`. -/

theorem Within.overlap {a b c : Addr} (h : Within a b) (hc : a.overlap c = true) :
    b.overlap c = true := by
  obtain ⟨h1, h2, h3⟩ := h
  simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq] at hc ⊢
  obtain ⟨⟨e1, e2⟩, e3⟩ := hc
  refine ⟨⟨h1 ▸ e1, h2 ▸ e2⟩, ?_⟩
  rcases h3 with h3 | h3
  · rw [h3]; cases c.fld <;> rfl
  · rw [← h3]; exact e3

theorem chain_revoke (m : Mem) via a w : ∀ n l, chain (revoke m via a w) n l = chain m n l
  | 0, _ => rfl
  | n + 1, l => by
    simp only [chain, revoke_loans]
    cases h : m.loans l with
    | none => rfl
    | some r =>
      simp only [Option.map_some]
      by_cases hr : revokes m via a w l r = true <;> simp [hr, chain_revoke m via a w n]

theorem chainOf_revoke (m : Mem) via a w l : chainOf (revoke m via a w) l = chainOf m l :=
  chain_revoke m via a w _ _

theorem validLoan_parent {m : Mem} (ht : LoanTree m) {l r q} (hl : m.loans l = some r)
    (hq : r.parent = some q) (hv : validLoan m l = true) : validLoan m q = true := by
  simp only [validLoan, chainOf_parent ht.parentLt hl hq, List.all_cons, Bool.and_eq_true] at hv ⊢
  exact hv.2

theorem chainOf_sub {m : Mem} (ht : LoanTree m) {l r q} (hl : m.loans l = some r)
    (hq : r.parent = some q) : ∀ x ∈ chainOf m q, x ∈ chainOf m l := by
  intro x hx; rw [chainOf_parent ht.parentLt hl hq]; exact List.mem_cons_of_mem _ hx

theorem loanActive_of_valid {m : Mem} {l x} (hv : validLoan m l = true) (hx : x ∈ chainOf m l) :
    loanActive m x = true := List.all_eq_true.mp hv x hx

/-- The owner's access ends a child inside its parent only if it ends the parent. -/
theorem revokes_none_parent {m : Mem} (ht : LoanTree m) {a w j rj p rp}
    (hj : m.loans j = some rj) (hp : rj.parent = some p) (hrp : m.loans p = some rp)
    (hact : rp.active = true) (hw : Within rj.addr rp.addr) (h : revokes m none a w j rj = true) :
    revokes m none a w p rp = true := by
  obtain ⟨-, rp', hrp', hk, -⟩ := (ht.wf j rj hj).2 p hp
  rw [hrp] at hrp'; cases hrp'
  simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq, List.contains_nil,
    Bool.not_false, and_true] at h ⊢
  obtain ⟨⟨-, hov⟩, hwk⟩ := h
  refine ⟨⟨hact, hw.overlap hov⟩, ?_⟩
  rcases hwk with hwk | hwk
  · exact Or.inl hwk
  · exact Or.inr (hk hwk)

/-- A loan that is a root, or the child of a heap edge (not inside its parent's target). -/
def Anchor (m : Mem) (y : Nat) (ry : LoanR) : Prop :=
  ry.parent = none ∨ ∃ q rq, ry.parent = some q ∧ m.loans q = some rq ∧ ¬ Within ry.addr rq.addr

theorem anchor_root {m : Mem} {y : Nat} {ry : LoanR} (h : ry.parent = none) : Anchor m y ry := Or.inl h

/-- An access by the owner that spares every anchor on a valid chain spares the chain. -/
theorem spared_of_root {m : Mem} (ht : LoanTree m) {a w} :
    ∀ x rx, m.loans x = some rx → validLoan m x = true →
      (∀ y ∈ chainOf m x, ∀ ry, m.loans y = some ry → Anchor m y ry → revokes m none a w y ry = false) →
      revokes m none a w x rx = false := by
  intro x
  refine Nat.strongRecOn x ?_
  intro x ih
  · intro rx hx hv hroot
    cases hq : rx.parent with
    | none => exact hroot x (mem_chainOf_self m x) rx hx (Or.inl hq)
    | some q =>
      obtain ⟨hlt, rq, hrq, -, -⟩ := (ht.wf x rx hx).2 q hq
      by_cases hwq : Within rx.addr rq.addr
      · have hvq := validLoan_parent ht hx hq hv
        have hactq : rq.active = true := by
          have := loanActive_of_valid hvq (mem_chainOf_self m q); simpa [loanActive, hrq] using this
        have hq' := ih q hlt rq hrq hvq (fun y hy => hroot y (chainOf_sub ht hx hq y hy))
        cases hrv : revokes m none a w x rx
        · rfl
        · rw [revokes_none_parent ht hx hq hrq hactq hwq hrv] at hq'; cases hq'
      · exact hroot x (mem_chainOf_self m x) rx hx (Or.inr ⟨q, rq, hq, hrq, hwq⟩)

/-- A loan's chain is the loan alone, or the loan and its parent's chain. -/
theorem chainOf_cases {m : Mem} (ht : LoanTree m) (l : Nat) :
    chainOf m l = [l] ∨ ∃ r q, m.loans l = some r ∧ r.parent = some q ∧ chainOf m l = l :: chainOf m q := by
  cases hl : m.loans l with
  | none => left; simp [chainOf, chain, hl]
  | some r =>
    cases hq : r.parent with
    | none => left; exact chainOf_root hl hq
    | some q => right; exact ⟨r, q, rfl, hq, chainOf_parent ht.parentLt hl hq⟩

/-- A loan on a chain has its own chain inside it. -/
theorem chainOf_trans {m : Mem} (ht : LoanTree m) :
    ∀ l x, x ∈ chainOf m l → ∀ y ∈ chainOf m x, y ∈ chainOf m l := by
  intro l
  refine Nat.strongRecOn l ?_
  intro l ih
  · intro x hx y hy
    rcases chainOf_cases ht l with h | ⟨r, q, hl, hq, h⟩
    · rw [h] at hx; rw [List.mem_singleton.mp hx] at hy; exact hy
    · rw [h] at hx ⊢
      rcases List.mem_cons.mp hx with rfl | hx
      · rw [h] at hy; exact hy
      · exact List.mem_cons_of_mem _ (ih q ((ht.wf l r hl).2 q hq).1 x hx y hy)

theorem validLoan_of_mem {m : Mem} (ht : LoanTree m) {l x} (hv : validLoan m l = true)
    (hx : x ∈ chainOf m l) : validLoan m x = true :=
  List.all_eq_true.mpr fun y hy => loanActive_of_valid hv (chainOf_trans ht l x hx y hy)

/-- An access by the owner that spares every root on a valid chain leaves the chain valid. -/
theorem validLoan_revoke_none {m : Mem} (ht : LoanTree m) {a w x} (hv : validLoan m x = true)
    (hroot : ∀ y ∈ chainOf m x, ∀ ry, m.loans y = some ry → Anchor m y ry →
      revokes m none a w y ry = false) :
    validLoan (revoke m none a w) x = true := by
  simp only [validLoan, chainOf_revoke]
  apply List.all_eq_true.mpr
  intro y hy
  have hay := loanActive_of_valid hv hy
  cases hry : m.loans y with
  | none => simp [loanActive, hry] at hay
  | some ry =>
    have hs := spared_of_root ht y ry hry (validLoan_of_mem ht hv hy)
      (fun u hu => hroot u (chainOf_trans ht x y hy u hu))
    simp only [loanActive, hry] at hay
    simp only [loanActive, revoke_loans, hry, Option.map_some, hs]
    simpa using hay

/-- An access through a valid loan `l0` to a place inside its target ends only valid loans
strictly below `l0`. -/
theorem revokes_some_desc {m : Mem} (ht : LoanTree m) {l0 r0 t w j rj}
    (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true) (hw : w = true → r0.kind = .mut)
    (htin : ∀ b, t.overlap b = true → r0.addr.overlap b = true)
    (hj : m.loans j = some rj) (hvj : validLoan m j = true) (h : revokes m (some l0) t w j rj = true) :
    l0 ∈ chainOf m j ∧ j ≠ l0 := by
  simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq, Bool.not_eq_true'] at h
  obtain ⟨⟨⟨-, hov⟩, hwk⟩, hnc⟩ := h
  have hnc' : j ∉ chainOf m l0 := fun hm => by
    rw [List.contains_iff_mem.mpr hm] at hnc; cases hnc
  have hne : l0 ≠ j := fun he => hnc' (he ▸ mem_chainOf_self m l0)
  have hk : r0.kind = .mut ∨ rj.kind = .mut := by
    rcases hwk with hwk | hwk
    · exact Or.inl (hw hwk)
    · exact Or.inr hwk
  rcases ht.tree l0 j r0 rj hne h0 hj hv0 hvj (htin _ (by rw [overlap_comm]; exact hov)) hk with h | h
  · exact ⟨h, Ne.symm hne⟩
  · exact absurd h hnc'

end Borrowck.Proof
