import Borrowck.Proof.Typing

/-!
Accesses: every revocation the semantics performs spares the loans that the checker's
access check protects.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame}

/-- Site `n` is in a slot of a local of `live`. -/
def Covd (st : AState) (live : List Nat) (n : Nat) : Prop :=
  ∃ h ∈ live, ∃ s ∈ (getH st h).slots, Loan.site n ∈ s

theorem Covd.mono {st live live'} (hl : ∀ x ∈ live, x ∈ live') {n} (h : Covd st live n) :
    Covd st live' n := by
  obtain ⟨h, hh, s, hs, hn⟩ := h
  exact ⟨h, hl h hh, s, hs, hn⟩

theorem sitesIn_holder {st : AState} {live : List Nat} {x : Nat} (hx : x ∈ live) :
    SitesIn (getH st x).set (Covd st live) := by
  intro lt n hn
  cases lt with
  | static => simp [Holder.set] at hn
  | v i =>
    simp only [Holder.set] at hn
    rw [List.getD_eq_getElem?_getD] at hn
    cases hs : (getH st x).slots[i]? with
    | none => simp [hs] at hn
    | some s =>
      simp only [hs, Option.getD_some] at hn
      exact ⟨x, hx, s, List.mem_of_getElem? hs, hn⟩

theorem sitesIn_slots {st : AState} {live : List Nat} {x : Nat} (hx : x ∈ live)
    {slots : List LSet} (hs : slots = (getH st x).slots) : SitesIn (slotSet slots) (Covd st live) := by
  subst hs; simpa using sitesIn_holder (st := st) hx

theorem accessOK_covd {st live p ak n} (h : accessOK env st live p ak = true)
    (hc : Covd st live n) : loanOK env p ak (.site n) = true := by
  obtain ⟨x, hx, s, hs, hn⟩ := hc
  have := List.all_eq_true.mp h x hx
  simp only [holderOK, List.all_eq_true] at this
  exact this s hs _ hn

/-- The loan table only loses activity. -/
def Deact (lo lo' : Loans) : Prop :=
  ∀ l r', lo' l = some r' → ∃ r, lo l = some r ∧ r'.kind = r.kind ∧ r'.addr = r.addr ∧
    r'.parent = r.parent ∧ (r'.active = true → r.active = true)

theorem Deact.refl (lo : Loans) : Deact lo lo := by
  intro l r' h; exact ⟨r', h, rfl, rfl, rfl, id⟩

theorem Deact.trans {a b c : Loans} (h1 : Deact a b) (h2 : Deact b c) : Deact a c := by
  intro l r'' h
  obtain ⟨r', h', k1, a1, p1, act1⟩ := h2 l r'' h
  obtain ⟨r, h, k2, a2, p2, act2⟩ := h1 l r' h'
  exact ⟨r, h, k1.trans k2, a1.trans a2, p1.trans p2, fun x => act2 (act1 x)⟩

theorem deact_revoke (m : Mem) via a w : Deact m.loans (revoke m via a w).loans :=
  fun _ _ h => revoke_loans_some h

theorem MemOK.deact {m m'} (hm : MemOK env fr m) (ha : m'.allocs = m.allocs)
    (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL) (hd : Deact m.loans m'.loans) :
    MemOK env fr m' where
  la_len := hm.la_len
  la_nodup := hm.la_nodup
  la_alloc := by rw [ha]; exact hm.la_alloc
  la_lt := by rw [hA]; exact hm.la_lt
  allocs_fresh := by rw [ha, hA]; exact hm.allocs_fresh
  loans_fresh := by
    intro l hl
    cases h : m'.loans l with
    | none => rfl
    | some r' =>
      obtain ⟨r, hr, -⟩ := hd l r' h
      rw [hm.loans_fresh l (hL ▸ hl)] at hr; cases hr
  loans_wf := by
    intro l r' h
    obtain ⟨r, hr, -, ha', hp, -⟩ := hd l r' h
    obtain ⟨h1, h2⟩ := hm.loans_wf l r hr
    exact ⟨hp.trans h1, by rw [ha', hA]; exact h2⟩
  disj := by
    intro i j ri rj hij hi hj hai haj hov
    obtain ⟨ri0, hi0, k1, a1, -, act1⟩ := hd i ri hi
    obtain ⟨rj0, hj0, k2, a2, -, act2⟩ := hd j rj hj
    rw [k1, k2]
    exact hm.disj i j ri0 rj0 hij hi0 hj0 (act1 hai) (act2 haj) (by rw [← a1, ← a2]; exact hov)
  targets := by
    intro l r' h hact z hz hza
    obtain ⟨r, hr, -, ha', -, act⟩ := hd l r' h
    rw [ha'] at hza ⊢
    have hc : ∀ b, cellAt m' b = cellAt m b := by
      intro b; simp [cellAt, ha]
    obtain ⟨pi, pt, v, h1, h2, h3, h4, h5, h6⟩ := hm.targets l r hr (act hact) z hz hza
    exact ⟨pi, pt, v, h1, h2, h3, h4, by rw [hc]; exact h5, h6⟩

/-- After an access that spares the loans `live` protects, the invariant holds for `live`. -/
theorem Inv.access {L st m m' live} (hI : Inv env L st fr m) (hl : ∀ x ∈ live, x ∈ L)
    (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL)
    (hd : Deact m.loans m'.loans) (hk : KeepFor env fr (Covd st live) m.loans m'.loans) :
    Inv env live st fr m' where
  mem := hI.mem.deact ha hA hL hd
  wf := hI.wf
  held := by
    intro x hx hxl hy
    obtain ⟨v, hv, hok⟩ := hI.held x hx (hl x hxl) hy
    refine ⟨v, by rw [← hv]; simp [cellAt, ha], ValOK_keep hk (sitesIn_holder hxl) hok⟩

/-! The revocations. -/

theorem conflicts_nonderef {p q : Place} {ak : Acc} {kq : RK} (hp : p.deref = false)
    (hq : q.deref = false) (hr : q.root = p.root) :
    conflicts p ak q kq = (ovlF p.pf q.pf && (ak != .read || kq == .mut)) := by
  simp [conflicts, hp, hq, hr, ovl_eq_ovlF]

/-- An access by the owner to a place of a local spares every loan whose site the access
does not conflict with. -/
theorem keep_owner' {m : Mem} {C : Nat → Prop} {p ak w} (hm : MemOK env fr m) (hpd : p.deref = false)
    (hp : p.root < env.N) (hw : ak = .read → w = false)
    (hC : ∀ n, C n → loanOK env p ak (.site n) = true) :
    KeepFor env fr C m.loans (revoke m none (fr.addr p.root p.pf) w).loans := by
  intro l r n pt hl hact hpar hc hwit
  apply revoke_keep hl
  obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, hok, haddr⟩ := hwit
  have hlo := hC n hc
  simp only [loanOK, hsi, Bool.not_eq_true'] at hlo
  cases hrv : revokes m none (fr.addr p.root p.pf) w l r
  · rfl
  · exfalso
    simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, -⟩ := hrv
    rw [haddr] at hov
    have hlen := hm.la_len
    obtain ⟨heq, hf⟩ := addr_overlap (by rw [hlen]; exact hroot) (by rw [hlen]; exact hp)
      hm.la_nodup hov
    rw [conflicts_nonderef hpd hd heq, ovlF_comm, hf] at hlo
    simp only [Bool.true_and, Bool.or_eq_false_iff, bne_eq_false_iff_eq, beq_eq_false_iff_ne] at hlo
    obtain ⟨hr, hkm⟩ := hlo
    rcases hwk with hwk | hwk
    · rw [hw hr] at hwk; cases hwk
    · exact hkm (hk ▸ hwk)

/-- An access by the owner to a place of a local. -/
theorem keep_owner {m : Mem} {st live p ak w} (hm : MemOK env fr m) (hpd : p.deref = false)
    (hp : p.root < env.N) (hw : ak = .read → w = false) (hacc : accessOK env st live p ak = true) :
    KeepFor env fr (Covd st live) m.loans (revoke m none (fr.addr p.root p.pf) w).loans :=
  keep_owner' hm hpd hp hw fun _ hc => accessOK_covd hacc hc

/-- The owner's read of the reference a deref place goes through. -/
theorem keep_holder {m : Mem} {st live p ak} (hm : MemOK env fr m) (hpd : p.deref = true)
    (hp : p.root < env.N) (hacc : accessOK env st live p ak = true) :
    KeepFor env fr (Covd st live) m.loans (revoke m none (fr.addr p.root p.pf) false).loans := by
  intro l r n pt hl hact hpar hc hwit
  apply revoke_keep hl
  obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, hok, haddr⟩ := hwit
  have hlo := accessOK_covd hacc hc
  simp only [loanOK, hsi, Bool.not_eq_true'] at hlo
  cases hrv : revokes m none (fr.addr p.root p.pf) false l r
  · rfl
  · exfalso
    simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq, Bool.false_eq_true,
      false_or] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, -⟩ := hrv
    rw [haddr] at hov
    have hlen := hm.la_len
    obtain ⟨heq, hf⟩ := addr_overlap (by rw [hlen]; exact hroot) (by rw [hlen]; exact hp)
      hm.la_nodup hov
    simp only [conflicts, hpd, hd, heq, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte,
      ovl_eq_ovlF, hf, Bool.true_and, Bool.or_eq_false_iff, beq_eq_false_iff_ne,
      bne_eq_false_iff_eq] at hlo
    exact hlo.1 (hk ▸ hwk)

/-- An access through a valid root loan `l0` to a place `t` inside its target: no other
active loan is revoked, since an overlapping one is shared, as `l0` is for reads. -/
theorem keep_target {m : Mem} {l0 r0 t w} (hm : MemOK env fr m) (h0 : m.loans l0 = some r0)
    (ha0 : r0.active = true) (hp0 : r0.parent = none) (hw : w = true → r0.kind = .mut)
    (ht : ∀ b, t.overlap b = true → r0.addr.overlap b = true) :
    ∀ l r, m.loans l = some r → r.active = true → (revoke m (some l0) t w).loans l = some r := by
  intro l r hl hact
  apply revoke_keep hl
  cases hrv : revokes m (some l0) t w l r
  · rfl
  · exfalso
    simp only [revokes, chainOf_root h0 hp0, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq,
      Bool.not_eq_true', List.contains_cons, List.contains_nil, Bool.or_false,
      beq_eq_false_iff_ne] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, hne⟩ := hrv
    have hov' : r0.addr.overlap r.addr = true := ht _ (by rw [overlap_comm]; exact hov)
    obtain ⟨hk0, hk⟩ := hm.disj l0 l r0 r (Ne.symm hne) h0 hl ha0 hact hov'
    rcases hwk with hwk | hwk
    · rw [hw hwk] at hk0; cases hk0
    · rw [hk] at hwk; cases hwk

theorem keepFor_of_all {C : Nat → Prop} {lo lo' : Loans}
    (h : ∀ l r, lo l = some r → r.active = true → lo' l = some r) : KeepFor env fr C lo lo' := by
  intro l r n pt hl ha _ _ _; exact h l r hl ha

end Borrowck.Proof
