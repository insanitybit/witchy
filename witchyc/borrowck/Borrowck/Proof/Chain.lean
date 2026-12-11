import Borrowck.Proof.Mem

/-!
Loan chains and the cells that hold references: the facts reborrows need.

A reborrow's loan has a parent. An access through a valid loan `l0` ends only loans below
`l0` (`revokes_some_desc`); such a loan's chain has an edge out of `l0`, and an edge out of a
`&mut` loan held by a cell is pinned by a reborrow site whose holder is that cell, which the
checker sees conflict with the access.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

/-! Places inside places. -/

theorem Within.refl (a : Addr) : Within a a := ⟨rfl, rfl, Or.inr rfl⟩

theorem Within.trans {a b c : Addr} (h1 : Within a b) (h2 : Within b c) : Within a c := by
  obtain ⟨e1, e2, e3⟩ := h1
  obtain ⟨f1, f2, f3⟩ := h2
  refine ⟨e1.trans f1, e2.trans f2, ?_⟩
  rcases f3 with f3 | f3
  · exact Or.inl f3
  · rcases e3 with e3 | e3
    · left; rw [← f3]; exact e3
    · exact Or.inr (e3.trans f3)

theorem refTarget_within {a t : Addr} {q : Option Nat} (h : refTarget a q = .ok t) : Within t a := by
  cases q with
  | none => simp [refTarget] at h; subst h; exact Within.refl _
  | some j =>
    simp only [refTarget] at h
    split at h
    · rename_i hn
      simp only [Res.ok.injEq] at h; subst h
      exact ⟨rfl, rfl, Or.inl (by simpa using hn)⟩
    · cases h

theorem refTarget_ovl {a t1 t2 : Addr} {q1 q2 : Option Nat} (h1 : refTarget a q1 = .ok t1)
    (h2 : refTarget a q2 = .ok t2) (hov : t1.overlap t2 = true) : ovl q1 q2 = true := by
  cases q1 with
  | none => simp [ovl]
  | some j1 =>
    cases q2 with
    | none => simp [ovl]
    | some j2 =>
      have e : ∀ j t, refTarget a (some j) = .ok t → t = { a with fld := some j } := by
        intro j t h
        simp only [refTarget] at h
        split at h
        · cases h; rfl
        · cases h
      rw [e j1 t1 h1, e j2 t2 h2] at hov
      simp [Addr.overlap, ovlF] at hov
      simp [ovl, hov]

/-! Chains. -/

theorem Within.aid {a b : Addr} (h : Within a b) : a.aid = b.aid := h.1

/-- A heap edge on `l`'s chain at or above `l`, below `d`: the child `x` (inside `l`'s
target), its parent `y` on another allocation, whose chain has no heap edge and holds `d`
inside `y`'s target. -/
def HeapStep (m : Mem) (l : Nat) (rl : LoanR) (d : Nat) (rd : LoanR) : Prop :=
  ∃ x rx y ry, x ∈ chainOf m l ∧ m.loans x = some rx ∧ rx.parent = some y ∧ m.loans y = some ry ∧
    rx.addr.aid ≠ ry.addr.aid ∧ Pure m y ∧ d ∈ chainOf m y ∧ Within rl.addr rx.addr ∧ Within ry.addr rd.addr

/-- A loan of a chain holds the chain's lower loans, up to at most one heap edge. -/
theorem chain_within' {m : Mem} (ht : LoanTree m) :
    ∀ l rl d rd, m.loans l = some rl → d ∈ chainOf m l → m.loans d = some rd →
      (Within rl.addr rd.addr ∨ HeapStep m l rl d rd) ∧ (rl.kind = .mut → rd.kind = .mut) := by
  intro l
  refine Nat.strongRecOn l ?_
  intro l ih rl d rd hl hd hrd
  cases hq : rl.parent with
  | none =>
    rw [chainOf_root hl hq, List.mem_singleton] at hd; subst hd
    rw [hl] at hrd; cases hrd
    exact ⟨Or.inl (Within.refl _), id⟩
  | some q =>
    have hcl := chainOf_parent ht.parentLt hl hq
    rw [hcl] at hd
    rcases List.mem_cons.mp hd with rfl | hd
    · rw [hl] at hrd; cases hrd; exact ⟨Or.inl (Within.refl _), id⟩
    · obtain ⟨hlt, rq, hrq, hk, hw⟩ := (ht.wf l rl hl).2 q hq
      obtain ⟨w2, k2⟩ := ih q hlt rq d rd hrq hd hrd
      refine ⟨?_, fun h => k2 (hk h)⟩
      have hsub : ∀ y ∈ chainOf m q, y ∈ chainOf m l := fun y hy => by
        rw [hcl]; exact List.mem_cons_of_mem _ hy
      rcases hw with hw | ⟨hne, hpure⟩
      · rcases w2 with w2 | ⟨x, rx, y, ry, hx, hrx, hxy, hry, hne', hp', hdy, hw1, hw2⟩
        · exact Or.inl (hw.trans w2)
        · exact Or.inr ⟨x, rx, y, ry, hsub x hx, hrx, hxy, hry, hne', hp', hdy, hw.trans hw1, hw2⟩
      · refine Or.inr ⟨l, rl, q, rq, mem_chainOf_self m l, hl, hq, hrq, hne, hpure, hd, Within.refl _, ?_⟩
        rcases w2 with w2 | ⟨x, rx, y, ry, hx, hrx, hxy, hry, hne', -, -, -, -⟩
        · exact w2
        · exact absurd (hpure x hx rx y ry hrx hxy hry).aid hne'

/-- Down a chain with no heap edge, each loan holds the lower ones. -/
theorem chain_within {m : Mem} (ht : LoanTree m) {l rl d rd} (hp : Pure m l) (hl : m.loans l = some rl)
    (hd : d ∈ chainOf m l) (hrd : m.loans d = some rd) :
    Within rl.addr rd.addr ∧ (rl.kind = .mut → rd.kind = .mut) := by
  obtain ⟨w, k⟩ := chain_within' ht l rl d rd hl hd hrd
  refine ⟨?_, k⟩
  rcases w with w | ⟨x, rx, y, ry, hx, hrx, hxy, hry, hne, -⟩
  · exact w
  · exact absurd (hp x hx rx y ry hrx hxy hry).aid hne

/-- A loan strictly above `j` on its chain has a child on that chain. -/
theorem chainOf_edge {m : Mem} (ht : LoanTree m) :
    ∀ j l0, l0 ∈ chainOf m j → j ≠ l0 →
      ∃ e ∈ chainOf m j, ∃ re, m.loans e = some re ∧ re.parent = some l0 := by
  intro j
  refine Nat.strongRecOn j ?_
  intro j ih l0 hl0 hne
  rcases chainOf_cases ht j with h | ⟨r, q, hj, hq, h⟩
  · rw [h, List.mem_singleton] at hl0; exact absurd hl0.symm hne
  · rw [h] at hl0
    rcases List.mem_cons.mp hl0 with rfl | hl0
    · exact absurd rfl hne
    · by_cases hql : q = l0
      · subst hql
        exact ⟨j, mem_chainOf_self m j, r, hj, hq⟩
      · obtain ⟨e, he, re, hre, hp⟩ := ih q ((ht.wf j r hj).2 q hq).1 l0 hl0 hql
        exact ⟨e, chainOf_sub ht hj hq e he, re, hre, hp⟩

/-- Every chain ends at a root. -/
theorem chain_root {m : Mem} (ht : LoanTree m) :
    ∀ l rl, m.loans l = some rl → ∃ ρ ∈ chainOf m l, ∃ rρ, m.loans ρ = some rρ ∧ rρ.parent = none := by
  intro l
  refine Nat.strongRecOn l ?_
  intro l ih rl hl
  cases hq : rl.parent with
  | none => exact ⟨l, mem_chainOf_self m l, rl, hl, hq⟩
  | some q =>
    obtain ⟨hlt, rq, hrq, -⟩ := (ht.wf l rl hl).2 q hq
    obtain ⟨ρ, hρ, rρ, h1, h2⟩ := ih q hlt rq hrq
    exact ⟨ρ, chainOf_sub ht hl hq ρ hρ, rρ, h1, h2⟩

/-- Every chain has a lowest anchor (a root or the child of a heap edge) whose target holds the
chain's own; when the anchor is a root, the chain has no heap edge. -/
theorem chain_anchor {m : Mem} (ht : LoanTree m) :
    ∀ l rl, m.loans l = some rl → ∃ y ∈ chainOf m l, ∃ ry, m.loans y = some ry ∧ Anchor m y ry ∧
      Within rl.addr ry.addr ∧ (rl.kind = .mut → ry.kind = .mut) ∧ (ry.parent = none → Pure m l) := by
  intro l
  refine Nat.strongRecOn l ?_
  intro l ih rl hl
  cases hq : rl.parent with
  | none =>
    refine ⟨l, mem_chainOf_self m l, rl, hl, Or.inl hq, Within.refl _, id, fun _ => ?_⟩
    intro e he re q rq hre hpe _
    rw [chainOf_root hl hq, List.mem_singleton] at he; subst he
    rw [hl] at hre; cases hre; rw [hq] at hpe; cases hpe
  | some q =>
    obtain ⟨hlt, rq, hrq, hk, -⟩ := (ht.wf l rl hl).2 q hq
    by_cases hw : Within rl.addr rq.addr
    · obtain ⟨y, hy, ry, h1, h2, h3, h4, h5⟩ := ih q hlt rq hrq
      refine ⟨y, chainOf_sub ht hl hq y hy, ry, h1, h2, hw.trans h3, fun h => h4 (hk h), fun hn => ?_⟩
      have hpq := h5 hn
      intro e he re q' rq' hre hpe hrq'
      rw [chainOf_parent ht.parentLt hl hq] at he
      rcases List.mem_cons.mp he with rfl | he
      · rw [hl] at hre; cases hre; rw [hq] at hpe; cases hpe; rw [hrq] at hrq'; cases hrq'; exact hw
      · exact hpq e he re q' rq' hre hpe hrq'
    · exact ⟨l, mem_chainOf_self m l, rl, hl, Or.inr ⟨q, rq, hq, hrq, hw⟩, Within.refl _, id,
        fun h => by rw [hq] at h; cases h⟩

/-- A loan below a heap edge is off `K`. -/
theorem HeapAid.of_impure {K : List Nat} {m : Mem} (h : HeapAid K m) (ht : LoanTree m) {d rd}
    (hd : m.loans d = some rd) (hp : ¬ Pure m d) : rd.addr.aid ∉ K := by
  obtain ⟨y, -, ry, hry, hanc, hwi, -, hpure⟩ := chain_anchor ht d rd hd
  rcases hanc with hr | ⟨q, rq, hq, hrq, hw⟩
  · exact absurd (hpure hr) hp
  · rw [hwi.aid]; exact h y ry q rq hry hq hrq hw

/-- The parent of a heap edge: on another allocation, with no heap edge on its chain. -/
theorem LoanTree.heap_edge {m : Mem} (ht : LoanTree m) {y ry q rq} (hy : m.loans y = some ry)
    (hq : ry.parent = some q) (hrq : m.loans q = some rq) (hw : ¬ Within ry.addr rq.addr) :
    ry.addr.aid ≠ rq.addr.aid ∧ Pure m q := by
  obtain ⟨-, rq', hrq', -, h⟩ := (ht.wf y ry hy).2 q hq
  rw [hrq] at hrq'; cases hrq'
  exact h.resolve_left hw

/-- A loan an access through the valid loan `l0` ends, on the chain of a valid loan `l`: the
chain has a child `e` of `l0` that the access overlaps, `l0` is mutable, and `e` is mutable
when the access is a read. -/
theorem revokes_via_edge {m : Mem} (ht : LoanTree m) {l0 r0 t w j rj l}
    (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true) (hw : w = true → r0.kind = .mut)
    (htin : ∀ b, t.overlap b = true → r0.addr.overlap b = true)
    (hvl : validLoan m l = true) (hj : j ∈ chainOf m l) (hrj : m.loans j = some rj)
    (h : revokes m (some l0) t w j rj = true) :
    ∃ e re, e ∈ chainOf m l ∧ m.loans e = some re ∧ re.parent = some l0 ∧ r0.kind = .mut ∧
      t.overlap re.addr = true ∧ (w = false → re.kind = .mut) := by
  have hvj := validLoan_of_mem ht hvl hj
  obtain ⟨hin, hne⟩ := revokes_some_desc ht h0 hv0 hw htin hrj hvj h
  obtain ⟨e, he, re, hre, hpe⟩ := chainOf_edge ht j l0 hin hne
  obtain ⟨hwi', hki⟩ := chain_within' ht j rj e re hrj he hre
  simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq] at h
  obtain ⟨⟨⟨-, hov⟩, hwk⟩, -⟩ := h
  have hwi : Within rj.addr re.addr := by
    rcases hwi' with hwi' | ⟨x, rx, y, ry, -, hrx, hxy, hry, hne, hpy, hey, hw1, hw2⟩
    · exact hwi'
    · -- a heap edge between `j` and `e`: `e`'s edge to `l0` stays on `y`'s allocation, which
      -- the access (inside `l0`'s target) is on, but `j` is on `x`'s
      obtain ⟨-, r0', h0', -, hw0⟩ := (ht.wf e re hre).2 l0 hpe
      rw [h0] at h0'; cases h0'
      have he0 : Within re.addr r0.addr := hw0.resolve_right fun ⟨hn, _⟩ =>
        hn (hpy e hey re l0 r0 hre hpe h0).aid
      have h1 : r0.addr.aid = rj.addr.aid := by
        have := htin rj.addr (by rw [overlap_comm]; exact hov)
        simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq] at this; exact this.1.1
      exact absurd (hw1.aid.symm.trans (h1.symm.trans (he0.aid.symm.trans hw2.aid.symm))) hne
  have hov' : t.overlap re.addr = true := by
    rw [overlap_comm]; exact hwi.overlap hov
  have hwe : w = false → re.kind = .mut := by
    intro hwf; rcases hwk with h | h
    · rw [hwf] at h; cases h
    · exact hki h
  refine ⟨e, re, chainOf_trans ht l j hj e he, hre, hpe, ?_, hov', hwe⟩
  cases hwv : w
  · obtain ⟨-, rp, hrp, hk, -⟩ := (ht.wf e re hre).2 l0 hpe
    rw [h0] at hrp; cases hrp; exact hk (hwe hwv)
  · exact hw hwv

/-- A revocation that ends no loan of a chain leaves the chain's records. -/
theorem spare_of_revokes {m : Mem} {via a w} {l : Nat}
    (h : ∀ d ∈ chainOf m l, ∀ rd, m.loans d = some rd → revokes m via a w d rd = false) :
    ∀ d ∈ chainOf m l, (revoke m via a w).loans d = m.loans d := by
  intro d hd
  cases hrd : m.loans d with
  | none => exact revoke_loans_none.mpr hrd
  | some rd => exact revoke_keep hrd (h d hd rd hrd)

/-! Cells that hold references. -/

theorem RefAt_revoke {m : Mem} {via a w pos p} : RefAt (revoke m via a w) pos p ↔ RefAt m pos p :=
  Iff.rfl

theorem RefAt_newLoan {m : Mem} {k a par pos p} : RefAt (Sem.newLoan m k a par).1 pos p ↔ RefAt m pos p :=
  Iff.rfl

theorem RefAt.loans_congr {m m' : Mem} (ha : m'.allocs = m.allocs) {pos p} :
    RefAt m' pos p ↔ RefAt m pos p := by
  simp only [RefAt, isLive, cellAt, ha]

def isMutB (m : Mem) (p : Nat) : Bool :=
  match m.loans p with
  | some r => r.kind == .mut
  | none => false

theorem isMutB_iff {m : Mem} {p : Nat} : isMutB m p = true ↔ MutL m p := by
  unfold isMutB MutL
  cases h : m.loans p with
  | none => simp
  | some r => simp

/-- The mutable loans of values in flight. -/
def mutLoans (m : Mem) (vs : List Val) : List Nat := (vs.flatMap Val.loans).filter (isMutB m)

theorem refOf_lf {a : Addr} {p : Nat} : Val.loans (.lf (.ref a p)) = [p] := rfl

def refOf : LV → Option Nat
  | .ref _ l => some l
  | _ => none

theorem loans_con (tg : Nat) (fs : List LV) : (Val.con tg fs).loans = fs.filterMap refOf := by
  simp only [Val.loans]; congr

theorem loans_lf (x : LV) : (Val.lf x).loans = (refOf x).toList := by
  cases x <;> rfl

/-- In a list whose selected images are distinct, one image comes from one index. -/
theorem filterMap_filter_unique {α} {g : α → Option Nat} {P : Nat → Bool} :
    ∀ {l : List α}, ((l.filterMap g).filter P).Nodup → ∀ {i j p} (hi : i < l.length) (hj : j < l.length),
      g l[i] = some p → g l[j] = some p → P p = true → i = j
  | [], _, i, j, p, hi, _, _, _, _ => by simp at hi
  | x :: l, hn, i, j, p, hi, hj, gi, gj, hp => by
    have key : ∀ k (hk : k < l.length), g l[k] = some p → g x = some p → False := by
      intro k hk gk gx
      simp only [List.filterMap_cons, gx, List.filter_cons, hp, ite_true, List.nodup_cons] at hn
      exact hn.1 (List.mem_filter.mpr ⟨List.mem_filterMap.mpr ⟨l[k], List.getElem_mem hk, gk⟩, hp⟩)
    have tl : ((l.filterMap g).filter P).Nodup := by
      cases gx : g x with
      | none => simpa [List.filterMap_cons, gx] using hn
      | some q =>
        simp only [List.filterMap_cons, gx, List.filter_cons] at hn
        split at hn
        · exact (List.nodup_cons.mp hn).2
        · exact hn
    cases i with
    | zero =>
      cases j with
      | zero => rfl
      | succ j => exact (key j (by simpa using hj) gj gi).elim
    | succ i =>
      cases j with
      | zero => exact (key i (by simpa using hi) gi gj).elim
      | succ j =>
        have := filterMap_filter_unique tl (by simpa using hi) (by simpa using hj) gi gj hp
        omega

/-! Chains whose records a step leaves alone. -/

theorem chain_spare {m m' : Mem} : ∀ n l, (∀ d ∈ chain m n l, m'.loans d = m.loans d) →
    chain m' n l = chain m n l
  | 0, _, _ => rfl
  | n + 1, l, h => by
    have hl := h l (by simp only [chain]; cases m.loans l <;> simp)
    unfold chain
    rw [hl]
    cases hr : m.loans l with
    | none => rfl
    | some r =>
      simp only
      cases hq : r.parent with
      | none => rfl
      | some q =>
        simp only
        rw [chain_spare n q ?_]
        intro d hd; apply h d
        simp only [chain, hr, hq, List.mem_cons]; exact Or.inr hd

theorem chainOf_spare {m m' : Mem} {l : Nat} (h : ∀ d ∈ chainOf m l, m'.loans d = m.loans d) :
    chainOf m' l = chainOf m l := chain_spare _ _ h

theorem chain_eq_of_loans {m m' : Mem} (hex : ∀ d, (m'.loans d).isSome = (m.loans d).isSome)
    (hp : ∀ d r r', m.loans d = some r → m'.loans d = some r' → r'.parent = r.parent) :
    ∀ n l, chain m' n l = chain m n l
  | 0, _ => rfl
  | n + 1, l => by
    unfold chain
    have he := hex l
    cases hr : m.loans l with
    | none =>
      rw [hr] at he
      cases hr' : m'.loans l with
      | none => rfl
      | some _ => rw [hr'] at he; cases he
    | some r =>
      rw [hr] at he
      cases hr' : m'.loans l with
      | none => rw [hr'] at he; cases he
      | some r' =>
        simp only
        rw [hp l r r' hr hr']
        cases r.parent with
        | none => rfl
        | some q => simp only [chain_eq_of_loans hex hp n q]

theorem chainOf_revoke' (m : Mem) via a w : chainOf (revoke m via a w) = chainOf m := by
  funext l; exact chainOf_revoke m via a w l

/-! Edges out of a loan. -/

theorem NoEdge.mono {m : Mem} {C C' : Nat → Prop} {p} (h : NoEdge m C p) (hc : ∀ l, C' l → C l) :
    NoEdge m C' p := fun l hl => h l (hc l hl)

theorem NoEdge.revoke {m : Mem} {C : Nat → Prop} {p via a w} (h : NoEdge m C p) :
    NoEdge (Sem.revoke m via a w) C p := by
  intro l hl e he re hre
  rw [chainOf_revoke] at he
  obtain ⟨r, hr, -, -, hp, -⟩ := revoke_loans_some hre
  rw [hp]; exact h l hl e he r hr

theorem NoEdge.of_spare {m m' : Mem} {C : Nat → Prop} {p} (h : NoEdge m C p)
    (hs : ∀ l, C l → ∀ d ∈ chainOf m l, m'.loans d = m.loans d) : NoEdge m' C p := by
  intro l hl e he re hre
  rw [chainOf_spare (hs l hl)] at he
  rw [hs l hl e he] at hre
  exact h l hl e he re hre

theorem chainOf_trans' {m : Mem} (ht : LoanTree m) {l d rd p} (hd : d ∈ chainOf m l)
    (hrd : m.loans d = some rd) (hp : rd.parent = some p) : p ∈ chainOf m l :=
  chainOf_trans ht l d hd p (chainOf_sub ht hrd hp p (mem_chainOf_self m p))

/-! Chains kept in force by the storage `K` of the suspended frames: every loan active and on
`K`, and every cell holding a `&mut` parent on `K`. -/

def KChain (K : List Nat) (m : Mem) (l : Nat) : Prop :=
  ∀ d ∈ chainOf m l, ∃ rd, m.loans d = some rd ∧ rd.active = true ∧ (rd.addr.aid ∈ K ∨ ¬ Pure m d) ∧
    ∀ p rp, rd.parent = some p → m.loans p = some rp → rp.kind = .mut → ∀ pos, RefAt m pos p → pos.aid ∈ K

theorem KChain.valid {K : List Nat} {m : Mem} {l : Nat} (h : KChain K m l) : validLoan m l = true := by
  apply List.all_eq_true.mpr
  intro d hd
  obtain ⟨rd, hrd, ha, -⟩ := h d hd
  simp [loanActive, hrd, ha]

/-- An owner's access off `K` and off every heap edge's child leaves a chain on `K`. -/
theorem KChain.spare_owner {K : List Nat} {m : Mem} (ht : LoanTree m) {l : Nat} (h : KChain K m l) {a : Addr} {w}
    (ha : a.aid ∉ K) (hh : HeapAid [a.aid] m) : ∀ d ∈ chainOf m l, (revoke m none a w).loans d = m.loans d := by
  apply spare_of_revokes
  intro d hd rd hrd
  obtain ⟨rd', hrd', -, hK, -⟩ := h d hd
  rw [hrd] at hrd'; cases hrd'
  cases hrv : revokes m none a w d rd
  · rfl
  · exfalso
    simp only [revokes, Bool.and_eq_true, Addr.overlap, beq_iff_eq] at hrv
    rcases hK with hK | hK
    · exact ha (hrv.1.1.2.1.1 ▸ hK)
    · exact hh.of_impure ht hrd hK (by rw [hrv.1.1.2.1.1]; exact List.mem_singleton_self _)

/-- An access through a valid loan held by a cell off `K` leaves a chain on `K`. -/
theorem KChain.spare_via {K : List Nat} {m : Mem} (ht : LoanTree m) {l : Nat} (h : KChain K m l)
    {l0 r0 t w pos0} (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true)
    (hw : w = true → r0.kind = .mut) (htin : ∀ b, t.overlap b = true → r0.addr.overlap b = true)
    (hpos : RefAt m pos0 l0) (hpK : pos0.aid ∉ K) :
    ∀ d ∈ chainOf m l, (revoke m (some l0) t w).loans d = m.loans d := by
  apply spare_of_revokes
  intro j hj rj hrj
  cases hrv : revokes m (some l0) t w j rj
  · rfl
  · exfalso
    obtain ⟨e, re, he, hre, hpe, hk0, -⟩ := revokes_via_edge ht h0 hv0 hw htin h.valid hj hrj hrv
    obtain ⟨re', hre', -, -, hpins⟩ := h e he
    rw [hre] at hre'; cases hre'
    exact hpK (hpins l0 r0 hpe h0 hk0 pos0 hpos)

/-- A loan below a heap edge stays below it while its chain keeps its records. -/
theorem impure_keep {m m' : Mem} (ht : LoanTree m) {d : Nat} (hs : ∀ x ∈ chainOf m d, m'.loans x = m.loans x)
    (h : ¬ Pure m d) : ¬ Pure m' d := by
  intro hp; apply h
  intro e he re q rq hre hq hrq
  have hqc := chainOf_trans' ht he hre hq
  exact hp e (by rw [chainOf_spare hs]; exact he) re q rq (by rw [hs e he]; exact hre) hq
    (by rw [hs q hqc]; exact hrq)

/-- A chain on `K` whose records stay and whose `&mut` parents gain no holder stays on `K`. -/
theorem KChain.keep {K : List Nat} {m m' : Mem} (ht : LoanTree m) {l : Nat} (h : KChain K m l)
    (hs : ∀ d ∈ chainOf m l, m'.loans d = m.loans d)
    (hpos : ∀ e ∈ chainOf m l, ∀ re p rp, m.loans e = some re → re.parent = some p → m.loans p = some rp →
      rp.kind = .mut → ∀ pos, RefAt m' pos p → RefAt m pos p) :
    KChain K m' l := by
  rw [KChain, chainOf_spare hs]
  intro d hd
  obtain ⟨rd, hrd, ha, hK, hp⟩ := h d hd
  refine ⟨rd, by rw [hs d hd]; exact hrd, ha,
    hK.imp_right (impure_keep ht fun x hx => hs x (chainOf_trans ht l d hd x hx)), fun p rp hpp hrp hk pos hr => ?_⟩
  have hpc : p ∈ chainOf m l := chainOf_trans' ht hd hrd hpp
  rw [hs p hpc] at hrp
  exact hp p rp hpp hrp hk pos (hpos d hd rd p rp hrd hpp hrp hk pos hr)

theorem RefInv.congr {m m' : Mem} (h : RefInv m) (hc : ∀ pos l, RefAt m' pos l → RefAt m pos l)
    (hl : ∀ l r, m.loans l = some r → ∃ r', m'.loans l = some r' ∧ r'.kind = r.kind)
    (hh : ∀ p, HeapKid m' p → HeapKid m p) : RefInv m' where
  ex := fun pos l hr => by
    obtain ⟨r, hr0⟩ := h.ex pos l (hc pos l hr)
    obtain ⟨r', h', -⟩ := hl l r hr0
    exact ⟨r', h'⟩
  uniq := by
    intro pos pos' l h1 h2 hm
    obtain ⟨r', hr', hk⟩ := hm
    obtain ⟨r, hr0⟩ := h.ex pos l (hc pos l h1)
    obtain ⟨r'', h'', hk'⟩ := hl l r hr0
    rw [hr'] at h''; cases h''
    exact h.uniq pos pos' l (hc _ _ h1) (hc _ _ h2) ⟨r, hr0, hk'.symm.trans hk⟩

  heap := by
    intro pos p hr hm hk
    obtain ⟨r', hr', hk'⟩ := hm
    obtain ⟨r, hr0⟩ := h.ex pos p (hc pos p hr)
    obtain ⟨r'', h'', hk''⟩ := hl p r hr0
    rw [hr'] at h''; cases h''
    exact h.heap pos p (hc _ _ hr) ⟨r, hr0, hk''.symm.trans hk'⟩ (hh p hk)

end Borrowck.Proof
