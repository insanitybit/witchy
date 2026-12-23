import Borrowck.Proof.Typing

/-!
Accesses: every revocation the semantics performs spares the loans that the checker's
access check protects.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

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

/-- The loan table only loses activity: no loan is added or dropped, and a loan keeps its
kind, address and parent. -/
def Deact (lo lo' : Loans) : Prop :=
  (∀ l r', lo' l = some r' → ∃ r, lo l = some r ∧ r'.kind = r.kind ∧ r'.addr = r.addr ∧
    r'.parent = r.parent ∧ (r'.active = true → r.active = true)) ∧
  (∀ l r, lo l = some r → ∃ r', lo' l = some r')

theorem Deact.refl (lo : Loans) : Deact lo lo :=
  ⟨fun l r' h => ⟨r', h, rfl, rfl, rfl, id⟩, fun l r h => ⟨r, h⟩⟩

theorem Deact.trans {a b c : Loans} (h1 : Deact a b) (h2 : Deact b c) : Deact a c := by
  refine ⟨?_, ?_⟩
  · intro l r'' h
    obtain ⟨r', h', k1, a1, p1, act1⟩ := h2.1 l r'' h
    obtain ⟨r, h, k2, a2, p2, act2⟩ := h1.1 l r' h'
    exact ⟨r, h, k1.trans k2, a1.trans a2, p1.trans p2, fun x => act2 (act1 x)⟩
  · intro l r h
    obtain ⟨r', h'⟩ := h1.2 l r h
    exact h2.2 l r' h'

theorem HeapAid.deact {K : List Nat} {m m' : Mem} (h : HeapAid K m) (hd : Deact m.loans m'.loans) :
    HeapAid K m' := by
  intro d rd p rp h1 h2 h3 hw
  obtain ⟨r0, h0, -, ha, hp, -⟩ := hd.1 d rd h1
  obtain ⟨rp0, hp0, -, hpa, -, -⟩ := hd.1 p rp h3
  rw [ha]; exact h d r0 p rp0 h0 (hp ▸ h2) hp0 (by rw [← ha, ← hpa]; exact hw)

theorem HeapAid.congr {K : List Nat} {m m' : Mem} (h : HeapAid K m) (hlo : m'.loans = m.loans) :
    HeapAid K m' := by
  intro d rd p rp h1 h2 h3 hw; rw [hlo] at h1 h3; exact h d rd p rp h1 h2 h3 hw

theorem HeapAid.sub {K K' : List Nat} {m : Mem} (h : HeapAid K m) (hs : ∀ a ∈ K', a ∈ K) :
    HeapAid K' m := fun d rd p rp h1 h2 h3 hw hK => h d rd p rp h1 h2 h3 hw (hs _ hK)

theorem HeapAid.of_mem {K : List Nat} {m : Mem} (h : ∀ a ∈ K, HeapAid [a] m) : HeapAid K m :=
  fun d rd p rp h1 h2 h3 hw hK => h _ hK d rd p rp h1 h2 h3 hw (List.mem_singleton_self _)

theorem deact_revoke (m : Mem) via a w : Deact m.loans (revoke m via a w).loans := by
  refine ⟨fun _ _ h => revoke_loans_some h, fun l r h => ?_⟩
  cases h' : (revoke m via a w).loans l with
  | none => rw [revoke_loans_none.mp h'] at h; cases h
  | some r' => exact ⟨r', rfl⟩

/-- A chain all of whose loans are active after deactivation was the same chain before, and
all of its loans were active then too. -/
theorem chain_deact {m m' : Mem} (hd : Deact m.loans m'.loans) :
    ∀ n l, (chain m' n l).all (loanActive m') = true →
      chain m' n l = chain m n l ∧ (chain m n l).all (loanActive m) = true
  | 0, l, _ => ⟨rfl, rfl⟩
  | n + 1, l, h => by
    cases h' : m'.loans l with
    | none => simp [chain, h', loanActive] at h
    | some r' =>
      obtain ⟨r, hr, -, -, hp, ha⟩ := hd.1 l r' h'
      simp only [chain, h', hr, List.all_cons, Bool.and_eq_true, loanActive] at h ⊢
      rw [hp] at h ⊢
      cases hq : r.parent with
      | none => simp [ha h.1]
      | some q =>
        simp only [hq] at h ⊢
        obtain ⟨e, a⟩ := chain_deact hd n q h.2
        exact ⟨by rw [e], ha h.1, a⟩

theorem chain_deact_eq {m m' : Mem} (hd : Deact m.loans m'.loans) : ∀ n l, chain m' n l = chain m n l
  | 0, l => rfl
  | n + 1, l => by
    cases h' : m'.loans l with
    | none =>
      cases hr : m.loans l with
      | none => simp [chain, h', hr]
      | some r => obtain ⟨r', hr'⟩ := hd.2 l r hr; rw [h'] at hr'; cases hr'
    | some r' =>
      obtain ⟨r, hr, -, -, hp, -⟩ := hd.1 l r' h'
      simp only [chain, h', hr, hp]
      cases r.parent with
      | none => rfl
      | some q => simp [chain_deact_eq hd n q]

theorem Pure.deact {m m' : Mem} (hd : Deact m.loans m'.loans) {p : Nat} (hp : Pure m p) : Pure m' p := by
  intro e he re q rq hre hq hrq
  rw [chainOf, chain_deact_eq hd] at he
  obtain ⟨re0, hre0, -, ha, hpe, -⟩ := hd.1 e re hre
  obtain ⟨rq0, hrq0, -, hb, -, -⟩ := hd.1 q rq hrq
  rw [ha, hb]; exact hp e he re0 q rq0 hre0 (hpe ▸ hq) hrq0

theorem validLoan_deact {m m' : Mem} (hd : Deact m.loans m'.loans) {l} (h : validLoan m' l = true) :
    chainOf m' l = chainOf m l ∧ validLoan m l = true :=
  chain_deact hd _ _ h

/-- Ending loans makes no heap edge valid. -/
theorem HeapKid.deact {m m' : Mem} (hd : Deact m.loans m'.loans) {p} (h : HeapKid m' p) : HeapKid m p := by
  obtain ⟨d, rd, rp, h1, h2, h3, hw, hv⟩ := h
  obtain ⟨r0, h0, -, hda, hp, -⟩ := hd.1 d rd h1
  obtain ⟨rp0, hp0, -, hpa, -, -⟩ := hd.1 p rp h3
  exact ⟨d, r0, rp0, h0, hp ▸ h2, hp0, by rw [← hda, ← hpa]; exact hw, (validLoan_deact hd hv).2⟩

theorem HeapKid.congr {m m' : Mem} (hlo : m'.loans = m.loans) {p} (h : HeapKid m' p) : HeapKid m p :=
  h.deact (by rw [hlo]; exact Deact.refl _)

/-- Ending loans keeps the heap edges' facts. -/
theorem HeapInv.deact {m m' : Mem} (h : HeapInv m) (ha : m'.allocs = m.allocs) (ht : m'.toks = m.toks)
    (hd : Deact m.loans m'.loans) : HeapInv m' := by
  intro d rd p rp h1 h2 h3 hw hv hl
  obtain ⟨r0, h0, hdk, hda, hp, -⟩ := hd.1 d rd h1
  obtain ⟨rp0, hp0, -, hpa, -, -⟩ := hd.1 p rp h3
  have hc : ∀ b, cellAt m' b = cellAt m b := fun b => by simp [cellAt, ha]
  have hlv : ∀ b, isLive m' b = isLive m b := fun b => by simp [isLive, ha]
  rw [hlv, hpa] at hl
  obtain ⟨t, tr, c1, c2, c3, c4, n, c5⟩ := h d r0 p rp0 h0 (hp ▸ h2) hp0 (by rw [← hda, ← hpa]; exact hw)
    (validLoan_deact hd hv).2 hl
  refine ⟨t, tr, by rw [hc, hpa]; exact c1, by unfold Live; rw [ht]; exact c2, by rw [hdk]; exact c3, by rw [hda]; exact c4, n,
    by rw [hc, hda]; exact c5⟩

theorem LoanTree.deact {m m' : Mem} (ht : LoanTree m) (hd : Deact m.loans m'.loans)
    (hA : m.nextA ≤ m'.nextA) : LoanTree m' where
  wf := by
    intro l r' h
    obtain ⟨r, hr, hk, ha', hp, -⟩ := hd.1 l r' h
    obtain ⟨h1, h2⟩ := ht.wf l r hr
    refine ⟨by rw [ha']; exact Nat.lt_of_lt_of_le h1 hA, fun p hpp => ?_⟩
    obtain ⟨hlt, rp, hrp, hkk, hw⟩ := h2 p (hp ▸ hpp)
    obtain ⟨rp', hrp'⟩ := hd.2 p rp hrp
    obtain ⟨rp0, hrp0, hk', ha'', -, -⟩ := hd.1 p rp' hrp'
    rw [hrp] at hrp0; cases hrp0
    exact ⟨hlt, rp', hrp', fun hm => by rw [hk']; exact hkk (hk ▸ hm), by
      rw [ha', ha'']; exact hw.imp_right fun h' => ⟨h'.1, h'.2.deact hd⟩⟩
  tree := by
    intro i j ri rj hij hi hj vi vj hov hk
    obtain ⟨ri0, hi0, k1, a1, -, -⟩ := hd.1 i ri hi
    obtain ⟨rj0, hj0, k2, a2, -, -⟩ := hd.1 j rj hj
    obtain ⟨ci, vi'⟩ := validLoan_deact hd vi
    obtain ⟨cj, vj'⟩ := validLoan_deact hd vj
    rw [ci, cj]
    exact ht.tree i j ri0 rj0 hij hi0 hj0 vi' vj' (by rw [← a1, ← a2]; exact hov)
      (by rw [← k1, ← k2]; exact hk)
  heap := by
    intro p rp hp hk hkid j rj hj vj hpj hne
    obtain ⟨rp0, hp0, k1, a1, -, -⟩ := hd.1 p rp hp
    obtain ⟨rj0, hj0, -, a2, -, -⟩ := hd.1 j rj hj
    obtain ⟨cj, vj'⟩ := validLoan_deact hd vj
    rw [a1, a2]
    exact ht.heap p rp0 hp0 (k1 ▸ hk) (hkid.deact hd) j rj0 hj0 vj' (cj ▸ hpj) hne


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
      obtain ⟨r, hr, -⟩ := hd.1 l r' h
      rw [hm.loans_fresh l (hL ▸ hl)] at hr; cases hr
  loans := hm.loans.deact hd (by rw [hA]; exact Nat.le_refl _)
  haid := hm.haid.deact hd
  targets := by
    intro l r' h hact hroot z hz hza
    obtain ⟨r, hr, -, ha', hp, act⟩ := hd.1 l r' h
    rw [ha'] at hza ⊢
    have hc : ∀ b, cellAt m' b = cellAt m b := by
      intro b; simp [cellAt, ha]
    obtain ⟨pi, pt, v, h1, h2, h3, h5, h6⟩ := hm.targets l r hr (act hact) (hp ▸ hroot) z hz hza
    exact ⟨pi, pt, v, h1, h2, h3, by rw [hc]; exact h5, h6⟩

/-! The memory facts that hold for every frame. -/

structure GMem (m : Mem) : Prop where
  allocs_fresh : ∀ aid, m.nextA ≤ aid → m.allocs aid = none
  loans_fresh : ∀ l, m.nextL ≤ l → m.loans l = none
  loans : LoanTree m

theorem GMem.aid_lt {m : Mem} (h : GMem m) :
    ∀ l r, m.loans l = some r → r.addr.aid < m.nextA := h.loans.aid_lt

theorem MemOK.global {m : Mem} (hm : MemOK env fr m) : GMem m :=
  ⟨hm.allocs_fresh, hm.loans_fresh, hm.loans⟩

/-- A step that leaves the storage `K` of the suspended frames alone: their cells, the root
loans on them, every chain kept in force on `K` whose `&mut` parents are not among the loans `N`
the step puts in cells, and the tokens. Only loans of `N` gain a holder. -/
structure Frozen (K : List Nat) (N : Nat → Prop) (m m' : Mem) : Prop where
  nextA : m.nextA ≤ m'.nextA
  allocs : ∀ aid ∈ K, m'.allocs aid = m.allocs aid
  loansNew : ∀ l r, m'.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∈ K →
    m.loans l = some r
  chains : ∀ l, KChain K m l → (∀ e ∈ chainOf m l, ∀ re p, m.loans e = some re → re.parent = some p →
    MutL m p → ¬ N p) → ∀ d ∈ chainOf m l, m'.loans d = m.loans d
  pos : ∀ pos p, MutL m p → RefAt m' pos p → RefAt m pos p ∨ N p
  kinds : ∀ p, MutL m p → MutL m' p
  haid : HeapAid K m → HeapAid K m'
  toks : ∀ t r, m.toks t = some r → r.alive = true →
    ∃ r', m'.toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind

theorem Frozen.refl (K : List Nat) (m : Mem) : Frozen K (fun _ => False) m m :=
  ⟨Nat.le_refl _, fun _ _ => rfl, fun _ _ h _ _ _ => h, fun _ _ _ _ _ => rfl, fun _ _ _ h => Or.inl h,
   fun _ h => h, id, fun t r h ha => ⟨r, h, ha, rfl⟩⟩

theorem Frozen.mono {K : List Nat} {N N' : Nat → Prop} {m m' : Mem} (h : Frozen K N m m')
    (hN : ∀ p, N p → N' p) : Frozen K N' m m' :=
  { h with
    chains := fun l hK hn => h.chains l hK fun e he re p h1 h2 h3 hp => hn e he re p h1 h2 h3 (hN p hp)
    pos := fun pos p hm hr => (h.pos pos p hm hr).elim Or.inl fun hp => Or.inr (hN p hp) }

theorem Frozen.trans {K : List Nat} {N1 N2 : Nat → Prop} {a b c : Mem} (ht : LoanTree a)
    (h1 : Frozen K N1 a b) (h2 : Frozen K N2 b c) : Frozen K (fun p => N1 p ∨ N2 p) a c where
  nextA := Nat.le_trans h1.nextA h2.nextA
  allocs := fun aid h => (h2.allocs aid h).trans (h1.allocs aid h)
  loansNew := fun l r h ha hp hk => h1.loansNew l r (h2.loansNew l r h ha hp hk) ha hp hk
  chains := by
    intro l hK hN d hd
    have hs1 := h1.chains l hK fun e he re p x y z hn => hN e he re p x y z (Or.inl hn)
    have hK1 : KChain K b l := hK.keep ht hs1 fun e he re p rp hre hp hrp hk pos hr =>
      (h1.pos pos p ⟨rp, hrp, hk⟩ hr).elim id fun hn => absurd hn (hN e he re p hre hp ⟨rp, hrp, hk⟩ ∘ Or.inl)
    have hc := chainOf_spare hs1
    have hs2 := h2.chains l hK1 (by
      intro e he re p hre hp hm hn
      rw [hc] at he
      rw [hs1 e he] at hre
      have hpc := chainOf_trans' ht he hre hp
      obtain ⟨rp, hrp, hk⟩ := hm
      rw [hs1 p hpc] at hrp
      exact hN e he re p hre hp ⟨rp, hrp, hk⟩ (Or.inr hn))
    rw [hs2 d (by rw [hc]; exact hd), hs1 d hd]
  pos := fun pos p hm h => (h2.pos pos p (h1.kinds p hm) h).elim
    (fun h' => (h1.pos pos p hm h').elim Or.inl fun hn => Or.inr (Or.inl hn)) fun hn => Or.inr (Or.inr hn)
  kinds := fun p hm => h2.kinds p (h1.kinds p hm)
  haid := fun h => h2.haid (h1.haid h)
  toks := by
    intro t r h ha
    obtain ⟨r1, h1', a1, k1⟩ := h1.toks t r h ha
    obtain ⟨r2, h2', a2, k2⟩ := h2.toks t r1 h1' a1
    exact ⟨r2, h2', a2, k2.trans k1⟩

theorem RefLeaf_loans {adts : List AdtDecl} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (h : RefLeaf adts ty v pt a l) : l ∈ v.loans := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h.elim
    | ref k lt p => obtain ⟨-, rfl⟩ := h; simp [Val.loans]
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, k, lt, p, -, -, rfl, -, -, hfs⟩ := h
    simp only [Val.loans, List.mem_filterMap]
    exact ⟨_, List.mem_of_getElem? hfs, rfl⟩

/-- A reference leaf of a typed value is a typed reference. -/
theorem ValOK_refLeaf {m S} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (h : RefLeaf env.adts ty v pt a l) (hv : ValOK env fr ext m S ty v) :
    ∃ k lt, LVOK env fr ext m S (.ref k lt pt) (.ref a l) := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h.elim
    | ref k lt p =>
      obtain ⟨rfl, rfl⟩ := h
      obtain ⟨lv, h1, h2⟩ := hv
      cases h1; exact ⟨k, lt, h2⟩
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, k, lt, p, hd, hvr, rfl, hf, rfl, hfs⟩ := h
    obtain ⟨tag', fs', d', vr', hd', hvr', he, hlen, hall⟩ := hv
    cases he
    rw [hd] at hd'; cases hd'
    rw [hvr] at hvr'; cases hvr'
    obtain ⟨hi1, hfe⟩ := List.getElem?_eq_some_iff.mp hf
    obtain ⟨hi2, hse⟩ := List.getElem?_eq_some_iff.mp hfs
    have := hall i hi1 hi2
    rw [hfe, hse] at this
    exact ⟨k, lt.subst as, this⟩

/-- A typed reference to a record or sum points into storage some member of its set witnesses. -/
theorem LVOK_adt_wit {m S} {k : RK} {lt : Lt} {b : Nat} {as : List Lt} {a : Addr} {l : Nat}
    (h : LVOK env fr ext m S (.ref k lt (.adt b as)) (.ref a l)) :
    ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = a ∧ ChainOK env fr ext m (· ∈ S lt) l ∧
      ∃ L k' a' pt', L ∈ S lt ∧ Wit env fr ext L k' a' pt' ∧ a.aid = a'.aid := by
  obtain ⟨a0, l0, r, he, hr, hact, -, hra, hch, htop⟩ := h
  cases he
  refine ⟨r, hr, hact, hra, hch, ?_⟩
  rcases htop with ⟨L, k', a', pt', hL, hw, -, hsub⟩ | ⟨hpt, -⟩
  · refine ⟨L, k', a', pt', hL, hw, ?_⟩
    rcases hsub with ⟨rfl, -⟩ | ⟨-, j, f, rfl, -⟩
    · rfl
    · rfl
  · cases hpt

theorem LVOK.chain {m S t a l} (h : LVOK env fr ext m S t (.ref a l)) :
    ∃ lt, ChainOK env fr ext m (· ∈ S lt) l := by
  cases t with
  | base b => cases b <;> simp [LVOK, BaseVal, TokVal] at h
  | ref k lt pt =>
    obtain ⟨a', l', r, he, -, -, -, -, hc, -⟩ := h
    cases he; exact ⟨lt, hc⟩

/-- Every loan a typed value holds has its chain in force for one of the value's sets. -/
theorem ValOK.chain {m S t v l} (hv : ValOK env fr ext m S t v) (hl : l ∈ v.loans) :
    ∃ lt, ChainOK env fr ext m (· ∈ S lt) l := by
  cases t with
  | leaf t =>
    obtain ⟨lv, rfl, h⟩ := hv
    cases lv with
    | ref a l' =>
      simp only [refOf_lf, List.mem_singleton] at hl; subst hl
      exact h.chain
    | _ => simp [loans_lf, refOf] at hl
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := hv
    rw [loans_con] at hl
    obtain ⟨y, hy, hyr⟩ := List.mem_filterMap.mp hl
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hy
    have hy' := h5 i (by omega) hi
    cases hfi : fs[i] with
    | ref a l' =>
      rw [hfi] at hyr hy'; simp only [refOf, Option.some.injEq] at hyr; subst hyr
      exact hy'.chain
    | _ => rw [hfi] at hyr; simp [refOf] at hyr

theorem TgtVal.chain {m S b as w l} (hv : TgtVal env fr ext m S b as w) (hl : l ∈ w.loans) :
    ∃ lt, ChainOK env fr ext m (· ∈ S lt) l := by
  obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := hv
  rw [loans_con] at hl
  obtain ⟨y, hy, hyr⟩ := List.mem_filterMap.mp hl
  obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hy
  cases hfi : fs[i] with
  | ref a l' =>
    rw [hfi] at hyr; simp only [refOf, Option.some.injEq] at hyr; subst hyr
    rcases h5 i (by omega) hi with ⟨-, t, e⟩ | hy'
    · rw [hfi] at e; cases e
    · rw [hfi] at hy'; exact hy'.chain
  | _ => rw [hfi] at hyr; simp [refOf] at hyr

theorem zip_mem_getElem {α β} {l1 : List α} {l2 : List β} {i : Nat} (h1 : i < l1.length) (h2 : i < l2.length) :
    (l1[i], l2[i]) ∈ l1.zip l2 := by
  rw [List.mem_iff_getElem]
  exact ⟨i, by simp [h1, h2]; omega, by simp⟩

theorem lt_subst_pair {das sas : List Lt} (hl : das.length = sas.length) (lt0 : Lt) :
    (lt0.subst das, lt0.subst sas) ∈ das.zip sas ∨ (lt0.subst das = .static ∧ lt0.subst sas = .static) := by
  cases lt0 with
  | static => exact Or.inr ⟨rfl, rfl⟩
  | v j =>
    simp only [Lt.subst, List.getD_eq_getElem?_getD]
    by_cases hj : j < das.length
    · left
      rw [List.getElem?_eq_getElem hj, List.getElem?_eq_getElem (hl ▸ hj)]
      exact zip_mem_getElem hj (hl ▸ hj)
    · right
      rw [List.getElem?_eq_none (Nat.le_of_not_lt hj), List.getElem?_eq_none (hl ▸ Nat.le_of_not_lt hj)]
      exact ⟨rfl, rfl⟩

theorem Lt.subst_subst (lt : Lt) (ps as : List Lt) : (lt.subst ps).subst as = lt.subst (ps.map (Lt.subst as)) := by
  cases lt with
  | static => rfl
  | v j =>
    simp only [Lt.subst, List.getD_eq_getElem?_getD, List.getElem?_map]
    cases ps[j]? <;> rfl


/-! What a reference reaches through shared references, at any depth. -/

theorem mem_zip_map_map {f g : Lt → Lt} {qs : List Lt} {x y : Lt} (h : (x, y) ∈ (qs.map f).zip (qs.map g)) :
    ∃ q ∈ qs, x = f q ∧ y = g q := by
  rw [List.zip_map, List.mem_map] at h
  obtain ⟨⟨q1, q2⟩, hq, he⟩ := h
  have : q1 = q2 := by
    obtain ⟨i, hi, hq'⟩ := List.mem_iff_getElem.mp hq
    simp only [List.getElem_zip, Prod.mk.injEq] at hq'
    rw [← hq'.1, ← hq'.2]
  subst this
  simp only [Prod.map, Prod.mk.injEq] at he
  exact ⟨q1, List.of_mem_zip hq |>.1, he.1.symm, he.2.symm⟩

/-- A shared hop's pointee arguments are the field's, substituted by the holder's: the same hop is
taken at any other arguments. -/
theorem ShrHop.args {adts : List AdtDecl} {m : Mem} {b b2 : Nat} {das das2 : List Lt} {w : Val} {a2 : Addr}
    (h : ShrHop adts m b das w b2 das2 a2) :
    ∃ qs : List Lt, das2 = qs.map (Lt.subst das) ∧ ∀ sas : List Lt, ShrHop adts m b sas w b2 (qs.map (Lt.subst sas)) a2 := by
  obtain ⟨l, r, ⟨tag, fs, d, vr, i, k, lt, p, hd, hvr, hv, hf, hpt, hfs⟩, hr, hact, hra, hk⟩ := h
  cases p with
  | base _ => simp [Pointee.subst] at hpt
  | adt b' qs =>
    simp only [Pointee.subst, Pointee.adt.injEq] at hpt
    obtain ⟨rfl, rfl⟩ := hpt
    exact ⟨qs, rfl, fun sas => ⟨l, r, ⟨tag, fs, d, vr, i, k, lt, .adt b2 qs, hd, hvr, hv, hf, rfl, hfs⟩, hr, hact, hra, hk⟩⟩

/-- A reference leaf of a typed target is a typed reference. -/
theorem TgtVal.refLeaf {m S} {b : Nat} {as : List Lt} {w : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (hv : TgtVal env fr ext m S b as w) (h : RefLeaf env.adts (.adt b as) w pt a l) :
    ∃ k lt, LVOK env fr ext m S (.ref k lt pt) (.ref a l) := by
  obtain ⟨tag, fs, d, vr, i, k, lt, p, hd, hvr, rfl, hf, rfl, hfs⟩ := h
  obtain ⟨tag', fs', d', vr', hd', hvr', he, hlen, hall⟩ := hv
  cases he
  rw [hd] at hd'; cases hd'
  rw [hvr] at hvr'; cases hvr'
  obtain ⟨hi1, hfe⟩ := List.getElem?_eq_some_iff.mp hf
  obtain ⟨hi2, hse⟩ := List.getElem?_eq_some_iff.mp hfs
  have := hall i hi1 hi2
  rw [hfe, hse] at this
  rcases this with ⟨-, t, e⟩ | this
  · cases e
  · exact ⟨k, lt.subst as, this⟩

/-- The loan of a reference leaf of a typed target exists. -/
theorem TgtVal.refLeaf_loan {m S} {b : Nat} {as : List Lt} {w : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (hv : TgtVal env fr ext m S b as w) (h : RefLeaf env.adts (.adt b as) w pt a l) : ∃ r, m.loans l = some r := by
  obtain ⟨k, lt, a0, l0, r, he, hr, -⟩ := hv.refLeaf h
  cases he; exact ⟨r, hr⟩

/-- Loan `l` is held by a reference to a record or sum, in a cell reached from `a`. -/
def HopIn (adts : List AdtDecl) (m : Mem) (b : Nat) (as : List Lt) (a : Addr) (l : Nat) : Prop :=
  ∃ b1 as1 a1 w b2 as2 a2, Below adts m b as a b1 as1 a1 ∧ cellAt m a1 = some w ∧
    RefLeaf adts (.adt b1 as1) w (.adt b2 as2) a2 l

theorem HopIn.loanBelow {adts : List AdtDecl} {m : Mem} {b : Nat} {as : List Lt} {a : Addr} {l : Nat}
    (h : HopIn adts m b as a l) : LoanBelow adts m b as a l :=
  let ⟨_, _, _, w, _, _, _, hb, hw, hrl⟩ := h
  ⟨_, _, _, w, hb, hw, RefLeaf_loans hrl⟩

/-- A loan held below a typed target is in force for one of the target's sets. -/
theorem DeepOK.chain {m S} {b : Nat} {as : List Lt} {a : Addr} {l : Nat} (h : DeepOK env fr ext m S b as a)
    (hl : LoanBelow env.adts m b as a l) : ∃ lt, ChainOK env fr ext m (· ∈ S lt) l := by
  obtain ⟨b1, as1, a1, w, hb, hw, hlw⟩ := hl
  obtain ⟨w', hw', hv⟩ := h _ _ _ hb
  rw [hw] at hw'; cases hw'
  exact hv.chain hlw

/-- A loan below a value's targets is in force for one of the value's sets. -/
theorem TgtOK.chain {m S} {ty : Ty} {v : Val} {l : Nat} (h : TgtOK env fr ext m S ty v)
    (hl : TgtLoan env.adts m ty v l) : ∃ lt, ChainOK env fr ext m (· ∈ S lt) l := by
  obtain ⟨b, as, a, l0, r, hleaf, hr, hact, hra, hlb⟩ := hl
  exact (h b as a l0 r hleaf hr hact hra).chain hlb

/-- A reference held below a typed target, to a record or sum, is typed. -/
theorem DeepOK.hop {m S} {b : Nat} {as : List Lt} {a : Addr} {l : Nat} (h : DeepOK env fr ext m S b as a)
    (hl : HopIn env.adts m b as a l) : ∃ k lt b2 as2 a2, LVOK env fr ext m S (.ref k lt (.adt b2 as2)) (.ref a2 l) := by
  obtain ⟨b1, as1, a1, w, b2, as2, a2, hb, hw, hrl⟩ := hl
  obtain ⟨w', hw', hv⟩ := h _ _ _ hb
  rw [hw] at hw'; cases hw'
  obtain ⟨k, lt, h'⟩ := hv.refLeaf hrl
  exact ⟨k, lt, b2, as2, a2, h'⟩

theorem TgtVal.con {m S} {b : Nat} {as : List Lt} {w : Val} (h : TgtVal env fr ext m S b as w) :
    ∃ t fs, w = .con t fs :=
  let ⟨t, fs, _, _, _, _, he, _⟩ := h; ⟨t, fs, he⟩

theorem DeepOK.here {m S} {b : Nat} {as : List Lt} {a : Addr} (h : DeepOK env fr ext m S b as a) :
    ∃ w, cellAt m a = some w ∧ TgtVal env fr ext m S b as w :=
  h b as a .refl

theorem Below.trans {adts : List AdtDecl} {m : Mem} {b b1 b2 : Nat} {as as1 as2 : List Lt} {a a1 a2 : Addr}
    (h1 : Below adts m b as a b1 as1 a1) (h2 : Below adts m b1 as1 a1 b2 as2 a2) : Below adts m b as a b2 as2 a2 := by
  induction h2 with
  | refl => exact h1
  | hop _ hw hh ih => exact .hop ih hw hh

theorem Below.front {adts : List AdtDecl} {m : Mem} {b b' : Nat} {as as' : List Lt} {a a' : Addr}
    (h : Below adts m b as a b' as' a') :
    (b' = b ∧ as' = as ∧ a' = a) ∨ ∃ w b1 as1 a1, cellAt m a = some w ∧ ShrHop adts m b as w b1 as1 a1 ∧
      Below adts m b1 as1 a1 b' as' a' := by
  induction h with
  | refl => exact Or.inl ⟨rfl, rfl, rfl⟩
  | hop hb hw hh ih =>
    rcases ih with ⟨rfl, rfl, rfl⟩ | ⟨w0, b1, as1, a1, h0, hh0, hb1⟩
    · exact Or.inr ⟨_, _, _, _, hw, hh, .refl⟩
    · exact Or.inr ⟨w0, b1, as1, a1, h0, hh0, .hop hb1 hw hh⟩

theorem DeepOK.next {m S} {b b1 : Nat} {as as1 : List Lt} {a a1 : Addr} {w : Val}
    (h : DeepOK env fr ext m S b as a) (hw : cellAt m a = some w) (hh : ShrHop env.adts m b as w b1 as1 a1) :
    DeepOK env fr ext m S b1 as1 a1 :=
  fun _ _ _ hb => h _ _ _ ((Below.hop .refl hw hh).trans hb)

theorem DeepOK.below {m S} {b b1 : Nat} {as as1 : List Lt} {a a1 : Addr}
    (h : DeepOK env fr ext m S b as a) (hb : Below env.adts m b as a b1 as1 a1) :
    DeepOK env fr ext m S b1 as1 a1 :=
  fun _ _ _ hb' => h _ _ _ (hb.trans hb')

theorem DeepOK.intro {m S} {b : Nat} {as : List Lt} {a : Addr} {w : Val} (hw : cellAt m a = some w)
    (hv : TgtVal env fr ext m S b as w)
    (hn : ∀ b1 as1 a1, ShrHop env.adts m b as w b1 as1 a1 → DeepOK env fr ext m S b1 as1 a1) :
    DeepOK env fr ext m S b as a := by
  intro b' as' a' hb
  rcases hb.front with ⟨rfl, rfl, rfl⟩ | ⟨w0, b1, as1, a1, h0, hh, hb1⟩
  · exact ⟨w, hw, hv⟩
  · rw [hw] at h0; cases h0
    exact hn _ _ _ hh _ _ _ hb1

/-- `DeepOK` across a change of memory, view, sets and lifetime arguments: a shared hop of the new
memory out of a cell typed in the old one is a hop of the old one, to a cell unchanged, and the
typing of each target carries over between arguments related by `R`, which substitution keeps. -/
theorem DeepOK.imp {env' : Env} {fr' : Frame} {ext' : Ext} {m m' S S'} {b : Nat} {as as' : List Lt} {a : Addr}
    (R : List Lt → List Lt → Prop)
    (hRs : ∀ das sas (qs : List Lt), R das sas → R (qs.map (Lt.subst das)) (qs.map (Lt.subst sas)))
    (hadts : env'.adts = env.adts)
    (hlo : ∀ l r r0, HopIn env.adts m b as a l → m'.loans l = some r → r.active = true → r.kind = .shr →
      m.loans l = some r0 → r0.active = true ∧ r0.addr = r.addr ∧ r0.kind = r.kind)
    (hc : ∀ l r r0, HopIn env.adts m b as a l → m'.loans l = some r → r.active = true → r.kind = .shr →
      m.loans l = some r0 → ∀ w, cellAt m r.addr = some w → (∃ t fs, w = .con t fs) → cellAt m' r.addr = some w)
    (h0 : ∀ w, cellAt m a = some w → (∃ t fs, w = .con t fs) → cellAt m' a = some w)
    (hv : ∀ b1 das sas a1 w, R das sas → Below env.adts m b as a b1 sas a1 → cellAt m a1 = some w →
      TgtVal env fr ext m S b1 sas w → TgtVal env' fr' ext' m' S' b1 das w)
    (hRa : R as' as) (h : DeepOK env fr ext m S b as a) : DeepOK env' fr' ext' m' S' b as' a := by
  have key : ∀ b' das a', Below env'.adts m' b as' a b' das a' →
      ∃ sas, Below env.adts m b as a b' sas a' ∧ R das sas ∧
        ∀ w, cellAt m a' = some w → (∃ t fs, w = .con t fs) → cellAt m' a' = some w := by
    intro b' das a' hb
    induction hb with
    | refl => exact ⟨as, .refl, hRa, h0⟩
    | @hop b1 das1 a1 w b2 das2 a2 _ hw hh ih =>
      obtain ⟨sas1, hb1, hR1, hc1⟩ := ih
      obtain ⟨w', hw', hv1⟩ := h _ _ _ hb1
      have hww : w = w' := by rw [hc1 w' hw' hv1.con] at hw; exact (Option.some.inj hw).symm
      subst hww
      obtain ⟨qs, rfl, hall⟩ := ShrHop.args hh
      obtain ⟨l, r, hrl, hr, hact, hra, hk⟩ := hall sas1
      rw [hadts] at hrl
      obtain ⟨r0, hr0⟩ := hv1.refLeaf_loan hrl
      have hlb : HopIn env.adts m b as a l := ⟨_, _, _, w, _, _, _, hb1, hw', hrl⟩
      obtain ⟨ha0, haddr, hk0⟩ := hlo l r r0 hlb hr hact hk hr0
      exact ⟨_, .hop hb1 hw' ⟨l, r0, hrl, hr0, ha0, haddr.trans hra, hk0.trans hk⟩, hRs _ _ _ hR1,
        by rw [← hra]; exact hc l r r0 hlb hr hact hk hr0⟩
  intro b' das a' hb
  obtain ⟨sas, hb', hR, hc'⟩ := key b' das a' hb
  obtain ⟨w, hw, hv'⟩ := h _ _ _ hb'
  exact ⟨w, hc' w hw hv'.con, hv _ _ _ _ _ hR hb' hw hv'⟩

/-- `DeepOK` across a step that only deactivates loans, changes no cell an active loan points at
nor the first, and keeps the typing of every target. -/
theorem DeepOK.keepWith {m m' S S'} {b : Nat} {as : List Lt} {a : Addr} (hd : Deact m.loans m'.loans)
    (hc : ∀ l r, m'.loans l = some r → r.active = true → cellAt m' r.addr = cellAt m r.addr)
    (h0 : cellAt m' a = cellAt m a)
    (hv : ∀ b1 as1 w, TgtVal env fr ext m S b1 as1 w → TgtVal env fr ext m' S' b1 as1 w)
    (h : DeepOK env fr ext m S b as a) : DeepOK env fr ext m' S' b as a :=
  DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
    (fun l r r0 _ h1 h2 _ h3 => by
      obtain ⟨r1, h4, hk, ha, -, hact⟩ := hd.1 l r h1
      rw [h3] at h4; cases h4
      exact ⟨hact h2, ha.symm, hk.symm⟩)
    (fun l r _ _ h1 h2 _ _ _ hw _ => by rw [hc l r h1 h2]; exact hw) (fun _ hw _ => by rw [h0]; exact hw) (fun _ _ _ _ _ h _ _ hv' => h ▸ hv _ _ _ hv') rfl h

/-- `DeepOK` in the same memory, each node retyped. -/
theorem DeepOK.map {env' : Env} {fr' : Frame} {ext' : Ext} {m S S'} {b : Nat} {as : List Lt} {a : Addr}
    (hadts : env'.adts = env.adts)
    (hv : ∀ b1 as1 a1 w, Below env.adts m b as a b1 as1 a1 → cellAt m a1 = some w →
      TgtVal env fr ext m S b1 as1 w → TgtVal env' fr' ext' m S' b1 as1 w)
    (h : DeepOK env fr ext m S b as a) : DeepOK env' fr' ext' m S' b as a := by
  intro b' as' a' hb
  rw [hadts] at hb
  obtain ⟨w, hw, hok⟩ := h _ _ _ hb
  exact ⟨w, hw, hv _ _ _ _ hb hw hok⟩

theorem Below.congr {adts : List AdtDecl} {m m' : Mem} (hc : ∀ a, cellAt m' a = cellAt m a)
    (hl : m'.loans = m.loans) {b b' : Nat} {as as' : List Lt} {a a' : Addr} :
    Below adts m' b as a b' as' a' ↔ Below adts m b as a b' as' a' := by
  have key : ∀ {m m' : Mem}, (∀ a, cellAt m' a = cellAt m a) → m'.loans = m.loans →
      ∀ {b' as' a'}, Below adts m' b as a b' as' a' → Below adts m b as a b' as' a' := by
    intro m m' hc hl b' as' a' h
    induction h with
    | refl => exact .refl
    | hop _ hw hh ih =>
      obtain ⟨l, r, hrl, hr, hact, hra, hk⟩ := hh
      exact .hop ih (by rw [← hc]; exact hw) ⟨l, r, hrl, by rw [← hl]; exact hr, hact, hra, hk⟩
  exact ⟨key hc hl, key (fun a => (hc a).symm) hl.symm⟩

theorem LoanBelow.congr {adts : List AdtDecl} {m m' : Mem} (hc : ∀ a, cellAt m' a = cellAt m a)
    (hl : m'.loans = m.loans) {b : Nat} {as : List Lt} {a : Addr} {l : Nat} :
    LoanBelow adts m' b as a l ↔ LoanBelow adts m b as a l := by
  constructor
  · rintro ⟨b', as', a', w, hb, hw, hlw⟩; exact ⟨b', as', a', w, (Below.congr hc hl).mp hb, by rw [← hc]; exact hw, hlw⟩
  · rintro ⟨b', as', a', w, hb, hw, hlw⟩; exact ⟨b', as', a', w, (Below.congr hc hl).mpr hb, by rw [hc]; exact hw, hlw⟩

theorem DeepOK.congr {m m' S S'} {b : Nat} {as : List Lt} {a : Addr} (hc : ∀ a, cellAt m' a = cellAt m a)
    (hl : m'.loans = m.loans)
    (hv : ∀ b1 as1 a1 w, Below env.adts m b as a b1 as1 a1 → cellAt m a1 = some w →
      TgtVal env fr ext m S b1 as1 w → TgtVal env fr ext m' S' b1 as1 w)
    (h : DeepOK env fr ext m S b as a) : DeepOK env fr ext m' S' b as a := by
  intro b' as' a' hb
  rw [Below.congr hc hl] at hb
  obtain ⟨w, hw, hok⟩ := h _ _ _ hb
  exact ⟨w, by rw [hc]; exact hw, hv _ _ _ _ hb hw hok⟩

/-- `DeepOK.keepWith`, where each node's typing may use where it sits. -/
theorem DeepOK.keepBelow {m m' S S'} {b : Nat} {as : List Lt} {a : Addr} (hd : Deact m.loans m'.loans)
    (hc : ∀ l r, m'.loans l = some r → r.active = true → cellAt m' r.addr = cellAt m r.addr)
    (h0 : cellAt m' a = cellAt m a)
    (hv : ∀ b1 as1 a1 w, Below env.adts m b as a b1 as1 a1 → cellAt m a1 = some w →
      TgtVal env fr ext m S b1 as1 w → TgtVal env fr ext m' S' b1 as1 w)
    (h : DeepOK env fr ext m S b as a) : DeepOK env fr ext m' S' b as a :=
  DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
    (fun l r r0 _ h1 h2 _ h3 => by
      obtain ⟨r1, h4, hk, ha, -, hact⟩ := hd.1 l r h1
      rw [h3] at h4; cases h4
      exact ⟨hact h2, ha.symm, hk.symm⟩)
    (fun l r _ _ h1 h2 _ _ _ hw _ => by rw [hc l r h1 h2]; exact hw) (fun _ hw _ => by rw [h0]; exact hw)
    (fun _ _ _ _ _ h hb hw hv' => h ▸ hv _ _ _ _ hb hw hv') rfl h

/-- `DeepOK` across a step after which every active loan was active, with its cell unchanged. -/
theorem DeepOK.stepWith {m m' S S'} {b : Nat} {as : List Lt} {a : Addr}
    (hcl : ∀ l r, m'.loans l = some r → r.active = true → m.loans l = some r ∧ cellAt m' r.addr = cellAt m r.addr)
    (h0 : cellAt m' a = cellAt m a)
    (hv : ∀ b1 as1 a1 w, Below env.adts m b as a b1 as1 a1 → cellAt m a1 = some w →
      TgtVal env fr ext m S b1 as1 w → TgtVal env fr ext m' S' b1 as1 w)
    (h : DeepOK env fr ext m S b as a) : DeepOK env fr ext m' S' b as a :=
  DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
    (fun l r r0 _ h1 h2 _ h3 => by
      obtain ⟨h4, -⟩ := hcl l r h1 h2; rw [h4] at h3; cases h3; exact ⟨h2, rfl, rfl⟩)
    (fun l r _ _ h1 h2 _ _ w hw _ => by rw [(hcl l r h1 h2).2]; exact hw)
    (fun w hw _ => by rw [h0]; exact hw)
    (fun _ _ _ _ _ h hb hw hv' => h ▸ hv _ _ _ _ hb hw hv') rfl h

theorem DeepOK.mono {m S S'} (hs : SetSub S S') {b : Nat} {as : List Lt} {a : Addr}
    (h : DeepOK env fr ext m S b as a) : DeepOK env fr ext m S' b as a := fun _ _ _ hb =>
  let ⟨w, h1, h2⟩ := h _ _ _ hb; ⟨w, h1, TgtVal_mono hs h2⟩

/-- Lifetime arguments `das` whose sets in `S'` contain those of `sas` in `S`, position by position. -/
def ArgsSub (S S' : Lt → LSet) (das sas : List Lt) : Prop :=
  das.length = sas.length ∧ ∀ dl sl, (dl, sl) ∈ das.zip sas → ∀ L, L ∈ S sl → L ∈ S' dl

theorem ArgsSub.subst {S S' : Lt → LSet} (hS : ∀ L, L ∉ S .static) {das sas : List Lt} (h : ArgsSub S S' das sas)
    (qs : List Lt) : ArgsSub S S' (qs.map (Lt.subst das)) (qs.map (Lt.subst sas)) := by
  refine ⟨by simp, fun dl sl hds L hL => ?_⟩
  obtain ⟨q, -, rfl, rfl⟩ := mem_zip_map_map hds
  rcases lt_subst_pair h.1 q with hp | ⟨-, hs⟩
  · exact h.2 _ _ hp L hL
  · rw [hs] at hL; exact absurd hL (hS L)

theorem Below.args {adts : List AdtDecl} {m : Mem} {b b' : Nat} {as as' : List Lt} {a a' : Addr}
    (h : Below adts m b as a b' as' a') (as2 : List Lt) : ∃ as2', Below adts m b as2 a b' as2' a' := by
  induction h with
  | refl => exact ⟨as2, .refl⟩
  | hop _ hw hh ih =>
    obtain ⟨as1', hb⟩ := ih
    obtain ⟨qs, -, hall⟩ := ShrHop.args hh
    exact ⟨_, .hop hb hw (hall as1')⟩

theorem LoanBelow.args {adts : List AdtDecl} {m : Mem} {b : Nat} {as : List Lt} {a : Addr} {l : Nat}
    (h : LoanBelow adts m b as a l) (as2 : List Lt) : LoanBelow adts m b as2 a l := by
  obtain ⟨b', as', a', w, hb, hw, hl⟩ := h
  obtain ⟨as2', hb'⟩ := hb.args as2
  exact ⟨b', as2', a', w, hb', hw, hl⟩

/-- The loans below a target, across a step that only deactivates loans and changes no cell an
active loan points at, nor the first. -/
theorem LoanBelow.back {adts : List AdtDecl} {m m' : Mem} {b : Nat} {as : List Lt} {a : Addr} {l : Nat}
    (hd : Deact m.loans m'.loans)
    (hc : ∀ l r, m'.loans l = some r → r.active = true → cellAt m' r.addr = cellAt m r.addr)
    (h0 : cellAt m' a = cellAt m a) (h : LoanBelow adts m' b as a l) : LoanBelow adts m b as a l := by
  have key : ∀ b' as' a', Below adts m' b as a b' as' a' → Below adts m b as a b' as' a' ∧ cellAt m' a' = cellAt m a' := by
    intro b' as' a' hb
    induction hb with
    | refl => exact ⟨.refl, h0⟩
    | hop _ hw hh ih =>
      obtain ⟨l1, r, hrl, hr, hact, hra, hk⟩ := hh
      obtain ⟨r0, hr0, hk0, ha0, -, hact0⟩ := hd.1 l1 r hr
      refine ⟨.hop ih.1 (by rw [← ih.2]; exact hw) ⟨l1, r0, hrl, hr0, hact0 hact, ha0 ▸ hra, hk0 ▸ hk⟩, ?_⟩
      rw [← hra]; exact hc l1 r hr hact
  obtain ⟨b', as', a', w, hb, hw, hl⟩ := h
  obtain ⟨hb', hc'⟩ := key b' as' a' hb
  exact ⟨b', as', a', w, hb', by rw [← hc']; exact hw, hl⟩

/-- A loan a frame holds, whose chain is witnessed and pinned in `K`, is kept by a step that freezes
`K`. -/
theorem frozen_keeps {L st m m'} {K : List Nat} {N : Nat → Prop}
    (hW : ∀ L k a pt, Wit env fr ext L k a pt → a.aid ∈ K)
    (hP : ∀ L rp rd pos, PinW env fr ext L rp rd pos → pos.aid ∈ K)
    (hz : Frozen K N m m') (hN : ∀ p, N p → NoEdge m (HeldIn env L st fr m) p)
    {S : Lt → LSet} {l : Nat} (hheld : HeldIn env L st fr m l) : Keeps env fr ext S m m' l := by
  intro lt hc
  have hkc : KChain K m l := by
    intro d hd
    obtain ⟨rd, hrd, ha, hcov, hpin⟩ := hc d hd
    refine ⟨rd, hrd, ha, hcov.imp_left fun ⟨L, k, a, pt, _, hw, hwi, _⟩ => by
      rw [hwi.1]; exact hW L k a pt hw, ?_⟩
    intro p rp hp hrp hk pos hr
    obtain ⟨L', -, hpw⟩ := hpin p rp hp hrp hk pos hr
    exact hP L' rp rd pos hpw
  have hne : ∀ e ∈ chainOf m l, ∀ re p, m.loans e = some re → re.parent = some p → MutL m p → ¬ N p :=
    fun e he re p hre hp _ hn => hN p hn l hheld e he re hre hp
  refine ⟨hz.chains l hkc hne, fun e he re p hre hp hm pos hr => ?_⟩
  exact (hz.pos pos p hm hr).elim id fun hn => absurd hn (hne e he re p hre hp hm)

/-- A frame whose storage, witnesses and pins are in `K` keeps its invariant across a step that
leaves `K` alone, when its chains have no edge out of a loan the step puts in a cell. -/
theorem FInv.frozen {L st m m'} {K : List Nat} {N : Nat → Prop} (hF : FInv env ext L st fr m)
    (hK : ∀ x (h : x < fr.la.length), fr.la[x] ∈ K)
    (hW : ∀ L k a pt, Wit env fr ext L k a pt → a.aid ∈ K)
    (hP : ∀ L rp rd pos, PinW env fr ext L rp rd pos → pos.aid ∈ K)
    (hz : Frozen K N m m') (hN : ∀ p, N p → NoEdge m (HeldIn env L st fr m) p) (hG : GMem m')
    (hH : HeapAid K m') :
    FInv env ext L st fr m' where
  mem := by
    have hm := hF.mem
    refine ⟨hm.la_len, hm.la_nodup, ?_, ?_, hG.allocs_fresh, hG.loans_fresh, hG.loans,
      hH.sub fun a ha => by obtain ⟨x, hx, rfl⟩ := List.getElem_of_mem ha; exact hK x hx, ?_⟩
    · intro x hx; rw [hz.allocs _ (hK x hx)]; exact hm.la_alloc x hx
    · intro x hx; exact Nat.lt_of_lt_of_le (hm.la_lt x hx) hz.nextA
    · intro l r h hact hroot z hz' hza
      have hKz : r.addr.aid ∈ K := by rw [hza]; exact hK z hz'
      have hold := hz.loansNew l r h hact hroot hKz
      obtain ⟨pi, pt, v, h1, h2, h3, h5, h6⟩ := hm.targets l r hold hact hroot z hz' hza
      refine ⟨pi, pt, v, h1, h2, h3, ?_, h6⟩
      have : cellAt m' r.addr = cellAt m r.addr := by
        simp only [cellAt, hz.allocs _ hKz]
      rw [this]; exact h5
  wf := hF.wf
  held := by
    intro x hx hxl hy
    obtain ⟨v, hv, hok⟩ := hF.held x hx hxl hy
    have hx' : x < fr.la.length := by rw [hF.mem.la_len]; exact hx
    have hK' : (fr.addr x none).aid ∈ K := by
      simp only [Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx']; exact hK x hx'
    refine ⟨v, ?_, ?_⟩
    · rw [← hv]; simp only [cellAt, hz.allocs _ hK']
    · exact ValOK_keep' hF.mem.loans (fun l hl => frozen_keeps hW hP hz hN
        ⟨x, hxl, hx, hy, v, hv, Or.inl hl⟩) hok hz.toks
  tgt := by
    intro x hx hxl hy v hv b as a l r hleaf hlr hact hra
    obtain ⟨v0, hv0, hok⟩ := hF.held x hx hxl hy
    have hx' : x < fr.la.length := by rw [hF.mem.la_len]; exact hx
    have hK' : (fr.addr x none).aid ∈ K := by
      simp only [Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx']; exact hK x hx'
    have hvv : v0 = v := by
      rw [← Option.some.injEq, ← hv, ← hv0]; simp only [cellAt, hz.allocs _ hK']
    subst hvv
    obtain ⟨k, lt, hlv⟩ := ValOK_refLeaf hleaf hok
    obtain ⟨r0, hr0, hact0, hra0, hch, L1, k', a', pt', -, hw, haid⟩ := LVOK_adt_wit hlv
    have hheld : HeldIn env L st fr m l := ⟨x, hxl, hx, hy, v0, hv0, Or.inl (RefLeaf_loans hleaf)⟩
    have hkeep := (frozen_keeps (S := (getH st x).set) hW hP hz hN hheld lt hch).1 l (mem_chainOf_self m l)
    have hlr0 : r = r0 := by rw [hkeep, hr0] at hlr; exact (Option.some.injEq _ _).mp hlr |>.symm
    subst hlr0
    have hdeep := hF.tgt x hx hxl hy v0 hv0 b as a l r hleaf hr0 hact hra
    have hKa : a.aid ∈ K := by rw [haid]; exact hW L1 k' a' pt' hw
    have hkb : ∀ l2, LoanBelow env.adts m b as a l2 → Keeps env fr ext (getH st x).set m m' l2 :=
      fun l2 hl2 => frozen_keeps hW hP hz hN ⟨x, hxl, hx, hy, v0, hv0, Or.inr ⟨b, as, a, l, r, hleaf, hr0, hact, hra0, hl2⟩⟩
    have hlo : ∀ l2, HopIn env.adts m b as a l2 → m'.loans l2 = m.loans l2 := fun l2 hl2 => by
      obtain ⟨lt2, hch2⟩ := hdeep.chain hl2.loanBelow
      exact (hkb l2 hl2.loanBelow lt2 hch2).1 l2 (mem_chainOf_self m l2)
    refine DeepOK.imp (fun x y => x = y) (fun _ _ _ h => by rw [h]) rfl
      (fun l2 r2 r3 hl2 h1 h2 _ h3 => by
        rw [hlo l2 hl2, h3] at h1; cases h1; exact ⟨h2, rfl, rfl⟩)
      (fun l2 r2 r3 hl2 h1 h2 _ h3 => by
        rw [hlo l2 hl2, h3] at h1; cases h1
        obtain ⟨k2, lt2, b2, as2, a2, hlv2⟩ := hdeep.hop hl2
        obtain ⟨r4, hr4, -, hra4, -, L4, k4, a4, pt4, -, hw4, haid4⟩ := LVOK_adt_wit hlv2
        rw [h3] at hr4; cases hr4
        have hK4 : r2.addr.aid ∈ K := by rw [hra4, haid4]; exact hW L4 k4 a4 pt4 hw4
        intro w hw _; rw [← hw]; simp only [cellAt, hz.allocs _ hK4])
      (fun w hw _ => by rw [← hw]; simp only [cellAt, hz.allocs _ hKa])
      (fun b1 das sas a1 w hR hb1 hw1 hv => by
        subst hR
        exact TgtVal_keep' hF.mem.loans (fun l2 hl2 => hkb l2 ⟨_, _, _, w, hb1, hw1, hl2⟩) hv hz.toks) rfl hdeep

/-- After an access that spares the chains `live` protects, the frame's invariant holds for `live`. -/
theorem FInv.access {L st m m' live} (hI : FInv env ext L st fr m) (hl : ∀ x ∈ live, x ∈ L)
    (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL)
    (hd : Deact m.loans m'.loans) (hk : KeepFor env fr ext (Covd st live) m m')
    (htk : m'.toks = m.toks) :
    FInv env ext live st fr m' where
  mem := hI.mem.deact ha hA hL hd
  wf := hI.wf
  held := by
    intro x hx hxl hy
    obtain ⟨v, hv, hok⟩ := hI.held x hx (hl x hxl) hy
    refine ⟨v, by rw [← hv]; simp [cellAt, ha], ?_⟩
    exact ValOK_keep hI.mem.loans hk (sitesIn_holder hxl) hok (TokKeep.of_eq htk)
  tgt := by
    intro x hx hxl hy v hv b as a l r hleaf hlr hact hra
    obtain ⟨r0, h0, -, ha0, -, hact0⟩ := hd.1 l r hlr
    have hcell : ∀ a', cellAt m' a' = cellAt m a' := fun _ => by simp [cellAt, ha]
    exact (hI.tgt x hx (hl x hxl) hy v (by rw [← hv]; simp [cellAt, ha]) b as a l r0
      hleaf h0 (hact0 hact) (ha0 ▸ hra)).keepWith hd (fun _ _ _ _ => hcell _) (hcell _)
      fun _ _ _ hv => TgtVal_keep hI.mem.loans hk (sitesIn_holder hxl) hv (TokKeep.of_eq htk)

/-! The suspended frames' storage. -/

def keepLa (stk : List SFrame) : List Nat := (stk.map fun F => F.fr.la).flatten

theorem mem_keepLa {stk : List SFrame} {a : Nat} : a ∈ keepLa stk ↔ ∃ F ∈ stk, a ∈ F.fr.la := by
  simp only [keepLa, List.mem_flatten, List.mem_map]
  constructor
  · rintro ⟨l, ⟨F, hF, rfl⟩, ha⟩; exact ⟨F, hF, ha⟩
  · rintro ⟨F, hF, ha⟩; exact ⟨_, ⟨F, hF, rfl⟩, ha⟩

theorem allLa_eq (fr : Frame) (stk : List SFrame) : allLa fr stk = fr.la ++ keepLa stk := rfl

theorem SiteWit.aid_mem {env : Env} {fr : Frame} {n k a pt} (hm : fr.la.length = env.N)
    (h : SiteWit env fr n k a pt) : a.aid ∈ fr.la := by
  obtain ⟨si, pi, -, -, -, hroot, -, -, -, rfl⟩ := h
  have : si.place.root < fr.la.length := by rw [hm]; exact hroot
  rw [addr_aid this]; exact List.getElem_mem this

theorem PinSite.aid_mem {env : Env} {fr : Frame} {n rp rd pos} (hm : fr.la.length = env.N)
    (h : PinSite env fr n rp rd pos) : pos.aid ∈ fr.la := by
  obtain ⟨si, -, -, hroot, rfl, -⟩ := h
  have : si.place.root < fr.la.length := by rw [hm]; exact hroot
  rw [addr_aid this]; exact List.getElem_mem this

theorem Ground.aid_mem {ext : Ext} {stk : List SFrame}
    (hg : Ground ext stk) (hm : ∀ F ∈ stk, F.fr.la.length = F.env.N) {i k a pt}
    (h : ext.wit i k a pt) : a.aid ∈ keepLa stk := by
  obtain ⟨F, hF, n, hw⟩ := hg.1 i k a pt h
  exact mem_keepLa.mpr ⟨F, hF, hw.aid_mem (hm F hF)⟩

theorem Ground.pin_mem {ext : Ext} {stk : List SFrame}
    (hg : Ground ext stk) (hm : ∀ F ∈ stk, F.fr.la.length = F.env.N) {i rp rd pos}
    (h : ext.pin i rp rd pos) : pos.aid ∈ keepLa stk := by
  obtain ⟨F, hF, n, hw⟩ := hg.2 i rp rd pos h
  exact mem_keepLa.mpr ⟨F, hF, hw.aid_mem (hm F hF)⟩

theorem keepLa_sub {G : SFrame} {stk : List SFrame} {b : Nat} (hb : b ∈ keepLa stk) :
    b ∈ keepLa (G :: stk) := by
  obtain ⟨H, hH, hb⟩ := mem_keepLa.mp hb
  exact mem_keepLa.mpr ⟨H, List.mem_cons_of_mem _ hH, hb⟩

/-- A suspended frame's witnesses are on the storage of the suspended frames. -/
theorem stack_wit : ∀ {stk : List SFrame}, StackGround stk → (∀ F ∈ stk, F.fr.la.length = F.env.N) →
    ∀ F ∈ stk, ∀ L k a pt, Wit F.env F.fr F.ext L k a pt → a.aid ∈ keepLa stk
  | [], _, _, F, hF, _, _, _, _, _ => by simp at hF
  | G :: stk, ⟨hg, hs⟩, hm, F, hF, L, k, a, pt, hw => by
    have hm' : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F h => hm F (List.mem_cons_of_mem _ h)
    rcases List.mem_cons.mp hF with rfl | hF
    · cases L with
      | site n =>
        exact mem_keepLa.mpr ⟨F, List.mem_cons_self, SiteWit.aid_mem (hm F List.mem_cons_self) hw⟩
      | sym i => exact keepLa_sub (hg.aid_mem hm' hw.1)
    · exact keepLa_sub (stack_wit hs hm' F hF L k a pt hw)

/-- A suspended frame's pins are on the storage of the suspended frames. -/
theorem stack_pin : ∀ {stk : List SFrame}, StackGround stk → (∀ F ∈ stk, F.fr.la.length = F.env.N) →
    ∀ F ∈ stk, ∀ L rp rd pos, PinW F.env F.fr F.ext L rp rd pos → pos.aid ∈ keepLa stk
  | [], _, _, F, hF, _, _, _, _, _ => by simp at hF
  | G :: stk, ⟨hg, hs⟩, hm, F, hF, L, rp, rd, pos, hw => by
    have hm' : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F h => hm F (List.mem_cons_of_mem _ h)
    rcases List.mem_cons.mp hF with rfl | hF
    · cases L with
      | site n =>
        exact mem_keepLa.mpr ⟨F, List.mem_cons_self, PinSite.aid_mem (hm F List.mem_cons_self) hw⟩
      | sym i => exact keepLa_sub (hg.pin_mem hm' hw.1)
    · exact keepLa_sub (stack_pin hs hm' F hF L rp rd pos hw)

theorem keepLa_frame {stk : List SFrame} {F : SFrame} (hF : F ∈ stk) :
    ∀ x (h : x < F.fr.la.length), F.fr.la[x] ∈ keepLa stk :=
  fun x h => mem_keepLa.mpr ⟨F, hF, List.getElem_mem h⟩

/-- No suspended frame's chain has an edge out of a loan of `N`. -/
def OuterFree (stk : List SFrame) (m : Mem) (N : Nat → Prop) : Prop :=
  ∀ F ∈ stk, ∀ p, N p → NoEdge m (HeldIn F.env F.live F.st F.fr m) p

theorem OuterFree.none (stk : List SFrame) (m : Mem) : OuterFree stk m fun _ => False :=
  fun _ _ _ h => h.elim

/-- The suspended frames keep their invariant across a step that leaves their storage alone. -/
theorem outer_frozen {stk : List SFrame} {m m'} {N : Nat → Prop}
    (ho : ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m)
    (hs : StackGround stk) (hz : Frozen (keepLa stk) N m m') (hN : OuterFree stk m N) (hG : GMem m') :
    ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m' := by
  intro F hF
  have hm : ∀ G ∈ stk, G.fr.la.length = G.env.N := fun G hG => (ho G hG).mem.la_len
  have hH : HeapAid (keepLa stk) m := HeapAid.of_mem fun a ha => by
    obtain ⟨G, hG, ha⟩ := mem_keepLa.mp ha
    exact (ho G hG).mem.haid.sub fun b hb => by rw [List.mem_singleton.mp hb]; exact ha
  exact (ho F hF).frozen (keepLa_frame hF) (stack_wit hs hm F hF) (stack_pin hs hm F hF) hz
    (hN F hF) hG (hz.haid hH)

theorem nodup_append_disj {a b : List Nat} (h : (a ++ b).Nodup) {x : Nat} (ha : x ∈ a) : x ∉ b := by
  intro hb
  exact (List.nodup_append.mp h).2.2 x ha x hb rfl

/-- Two token records agree on what the interval invariant reads. -/
def TokEqv (r r' : TokR) : Prop := r'.kind = r.kind ∧ r'.aid = r.aid ∧ r'.lo = r.lo ∧ r'.hi = r.hi

theorem TokEqv.refl (r : TokR) : TokEqv r r := ⟨rfl, rfl, rfl, rfl⟩

/-- The counts across a step that makes no token and leaves the counted allocations alone. -/
theorem Counts.of {m m' : Mem} (h : Counts m)
    (hf : ∀ t r', Live m'.toks t r' → ∃ r, Live m.toks t r ∧ TokEqv r r')
    (ha : ∀ t r, Live m.toks t r → Handle r.kind → m'.allocs r.aid = m.allocs r.aid) : Counts m' := by
  intro t r' hl hk
  obtain ⟨r, hr, k, a, lo, -⟩ := hf t r' hl
  rw [k] at hk
  obtain ⟨h1, ts, n, x, h2, h3, h4⟩ := h t r hr hk
  refine ⟨lo.trans h1, ts, n, x, fun t2 r2 hl2 ha2 => ?_, h3, by rw [a, ha t r hr hk]; exact h4.1,
    by rw [k]; exact h4.2⟩
  obtain ⟨s, hs, k2, a2, -⟩ := hf t2 r2 hl2
  rw [k2, k]; exact h2 t2 s hs (by rw [← a2, ha2, a])

theorem Ivl.map {tk tk' : Toks} (h : Ivl tk)
    (hf : ∀ t r', Live tk' t r' → ∃ r, Live tk t r ∧ TokEqv r r')
    (hb : ∀ t r, Live tk t r → ∃ r', Live tk' t r' ∧ TokEqv r r') : Ivl tk' where
  pt := by
    intro t r' hl hk
    obtain ⟨r, hr, k, a, lo, hi⟩ := hf t r' hl
    rw [lo, hi]; exact h.pt t r hr (k ▸ hk)
  le := by
    intro t r' hl hw
    obtain ⟨r, hr, k, a, lo, hi⟩ := hf t r' hl
    rw [k] at hw; rw [lo, hi]; exact h.le t r hr hw
  disj := by
    intro t t' r1 r2 h1 h2 hne w1 w2 ha
    obtain ⟨s1, hs1, k1, a1, lo1, hi1⟩ := hf t r1 h1
    obtain ⟨s2, hs2, k2, a2, lo2, hi2⟩ := hf t' r2 h2
    rw [k1] at w1; rw [k2] at w2; rw [lo1, hi1, lo2, hi2]
    exact h.disj t t' s1 s2 hs1 hs2 hne w1 w2 (by rw [← a1, ← a2, ha])
  cover := by
    intro t r' hl hw hlt
    obtain ⟨r, hr, k, a, lo, hi⟩ := hf t r' hl
    rw [k] at hw; rw [lo, hi] at hlt
    obtain ⟨w, rw, hlw, hk, ha, hh⟩ := h.cover t r hr hw hlt
    obtain ⟨rw', hlw', k', a', -, hi'⟩ := hb w rw hlw
    exact ⟨w, rw', hlw', by rw [k', hk], by rw [a', ha, a], by rw [hi', hi]; exact hh⟩

/-- A step of the token table that makes no live token and keeps the kinds. -/
def TokMap (tk tk' : Toks) : Prop :=
  (∀ t r', Live tk' t r' → ∃ r, Live tk t r ∧ TokEqv r r') ∧
    ∀ t r, tk t = some r → ∃ r', tk' t = some r' ∧ r'.kind = r.kind

theorem TokMap.refl (tk : Toks) : TokMap tk tk := ⟨fun _ r h => ⟨r, h, TokEqv.refl r⟩, fun _ r h => ⟨r, h, rfl⟩⟩

theorem TokMap.of_eq {tk tk' : Toks} (h : tk' = tk) : TokMap tk tk' := h ▸ TokMap.refl tk

theorem NodeIn.map {tk tk' : Toks} {aid : Nat} {v : Val} (h : NodeIn tk aid v) (hm : TokMap tk tk') :
    NodeIn tk' aid v := by
  obtain ⟨⟨t, r, h1, h2, h3⟩, h4⟩ := h
  obtain ⟨r', h5, h6⟩ := hm.2 t r h2
  refine ⟨⟨t, r', h1, h5, h6.trans h3⟩, fun u s hl ha => ?_⟩
  obtain ⟨s0, hs, k, a, -⟩ := hm.1 u s hl
  rw [k]; exact h4 u s0 hs (a ▸ ha)

theorem Holds.of_live {K : List Nat} {m m' : Mem} {aid : Nat} (h : Holds K m aid)
    (hl : isLive m aid = true → isLive m' aid = true) : Holds K m' aid := h.imp id hl

theorem HeapCells.of {K K' : List Nat} {m m' : Mem} (h : HeapCells K m) (hm : TokMap m.toks m'.toks)
    (hc : ∀ aid, aid ∉ K' → isLive m' aid = true → aid ∉ K ∧ m'.allocs aid = m.allocs aid) :
    HeapCells K' m' := by
  intro aid hK hl al hal v hv
  obtain ⟨hK0, he⟩ := hc aid hK hl
  have hl0 : isLive m aid = true := by simp only [isLive] at hl ⊢; rw [← he]; exact hl
  exact (h aid hK0 hl0 al (he ▸ hal) v hv).imp id (Or.imp id fun h => h.map hm)

/-- The token invariant depends only on the cells, the token table and the counters. -/
theorem TokInv.congr {K : List Nat} {m m' : Mem} (h : TokInv K m) (ha : m'.allocs = m.allocs)
    (hA : m'.nextA = m.nextA) (ht : m'.toks = m.toks) (hT : m'.nextT = m.nextT) : TokInv K m' where
  homes := fun aid hK => by
    rw [ha, ht]; exact h.homes aid (hK.of_live fun hl => by simpa [isLive, ha] using hl)
  fresh := by rw [ht, hT]; exact h.fresh
  aid := by rw [ht, hA]; exact h.aid
  live := by
    have : ∀ b, isLive m' b = isLive m b := fun b => by simp [isLive, ha]
    intro t r h1 h2 h3; rw [this]; rw [ht] at h1; exact h.live t r h1 h2 h3
  uniq := by rw [ht]; exact h.uniq
  ivl := by rw [ht]; exact h.ivl
  heap := h.heap.of (TokMap.of_eq ht) fun aid hK hl => ⟨hK, by rw [ha]⟩
  counts := h.counts.of (fun t r hl => ⟨r, by unfold Live at hl ⊢; rw [← ht]; exact hl, TokEqv.refl r⟩)
    fun _ _ _ _ => by rw [ha]

/-! `InvW` across steps that change no checker state. -/

/-- Each frame of `Fs'` is one of `Fs` with fewer live locals, the same loan sets, and fewer
initialized locals. -/
def FramesLE (Fs' Fs : List SFrame) : Prop :=
  ∀ F' ∈ Fs', ∃ F ∈ Fs, F'.env = F.env ∧ F'.ext = F.ext ∧ F'.fr = F.fr ∧ (∀ x ∈ F'.live, x ∈ F.live) ∧
    (∀ x, (getH F'.st x).slots = (getH F.st x).slots) ∧
    (∀ x, (getH F'.st x).init = .yes → (getH F.st x).init = .yes)

/-- A loan active in `m'` was active in `m`, at the same address. -/
def ActLE (m' m : Mem) : Prop :=
  ∀ l r', m'.loans l = some r' → r'.active = true →
    ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr

theorem FramesLE.refl (Fs : List SFrame) : FramesLE Fs Fs :=
  fun F hF => ⟨F, hF, rfl, rfl, rfl, fun _ h => h, fun _ => rfl, fun _ h => h⟩

theorem FramesLE.trans {Fs1 Fs2 Fs3 : List SFrame} (h1 : FramesLE Fs1 Fs2) (h2 : FramesLE Fs2 Fs3) :
    FramesLE Fs1 Fs3 := by
  intro F1 hF1
  obtain ⟨F2, hF2, e1, x1, f1, l1, s1, i1⟩ := h1 F1 hF1
  obtain ⟨F3, hF3, e2, x2, f2, l2, s2, i2⟩ := h2 F2 hF2
  exact ⟨F3, hF3, e1.trans e2, x1.trans x2, f1.trans f2, fun x h => l2 x (l1 x h),
    fun x => (s1 x).trans (s2 x), fun x h => i2 x (i1 x h)⟩

/-- The running frame changes only by fewer live locals, the same sets and fewer initialized
locals. -/
theorem FramesLE.cons {stk : List SFrame} {L L' : List Nat} {st st' : AState} (hl : ∀ x ∈ L', x ∈ L)
    (hs : ∀ x, (getH st' x).slots = (getH st x).slots)
    (hi : ∀ x, (getH st' x).init = .yes → (getH st x).init = .yes) :
    FramesLE (⟨env, ext, L', st', fr⟩ :: stk) (⟨env, ext, L, st, fr⟩ :: stk) := by
  intro F hF
  rcases List.mem_cons.mp hF with rfl | hF
  · exact ⟨_, List.mem_cons_self, rfl, rfl, rfl, hl, hs, hi⟩
  · exact (FramesLE.refl stk) F hF |>.imp fun G ⟨hG, h⟩ => ⟨List.mem_cons_of_mem _ hG, h⟩

theorem FramesLE.cons_live {stk : List SFrame} {L L' : List Nat} {st : AState} (hl : ∀ x ∈ L', x ∈ L) :
    FramesLE (⟨env, ext, L', st, fr⟩ :: stk) (⟨env, ext, L, st, fr⟩ :: stk) :=
  FramesLE.cons hl (fun _ => rfl) fun _ h => h

theorem ActLE.refl (m : Mem) : ActLE m m := fun l r h ha => ⟨r, h, ha, rfl⟩

theorem ActLE.of_deact {m m' : Mem} (hd : Deact m.loans m'.loans) : ActLE m' m := by
  intro l r' h ha
  obtain ⟨r, hr, -, hadr, -, hra⟩ := hd.1 l r' h
  exact ⟨r, hr, hra ha, hadr.symm⟩

theorem ActLE.trans {m1 m2 m3 : Mem} (h1 : ActLE m3 m2) (h2 : ActLE m2 m1) : ActLE m3 m1 :=
  fun l r h ha => let ⟨r2, h2', ha2, hd2⟩ := h1 l r h ha
    let ⟨r1, h1', ha1, hd1⟩ := h2 l r2 h2' ha2; ⟨r1, h1', ha1, hd1.trans hd2⟩

theorem MutAt_loans {adts : List AdtDecl} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (h : MutAt adts ty v pt a l) : l ∈ v.loans := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact h.elim
    | ref k lt p =>
      cases k
      · exact h.elim
      · obtain ⟨-, rfl⟩ := h; simp [Val.loans]
  | adt b as =>
    obtain ⟨tag, fs, d, vr, i, lt, p, -, -, rfl, -, -, hfs⟩ := h
    simp only [Val.loans, List.mem_filterMap]
    exact ⟨_, List.mem_of_getElem? hfs, rfl⟩

theorem WInc.refl (S : LSet) : WInc env fr ext S env fr ext S :=
  ⟨fun L hL _ _ _ hw => ⟨L, hL, hw⟩, fun L hL _ _ _ hp => ⟨L, hL, hp⟩⟩

theorem WInc.trans {e2 e3 : Env} {f2 f3 : Frame} {x2 x3 : Ext} {S1 S2 S3 : LSet}
    (h1 : WInc env fr ext S1 e2 f2 x2 S2) (h2 : WInc e2 f2 x2 S2 e3 f3 x3 S3) : WInc env fr ext S1 e3 f3 x3 S3 :=
  ⟨fun L hL k a pt hw => let ⟨L2, h2L, hw2⟩ := h1.1 L hL k a pt hw; h2.1 L2 h2L k a pt hw2,
   fun L hL rp rd pos hp => let ⟨L2, h2L, hp2⟩ := h1.2 L hL rp rd pos hp; h2.2 L2 h2L rp rd pos hp2⟩

/-- A value's `ValW` in other frames and memory: every live, initialized local of the new
frames off the addresses `Ex` is one of the old frames, with the same sets; no active loan of
the new memory is on `Ex`. -/
theorem ValW.reframe {Fs Fs' : List SFrame} {m m' : Mem} {S ty v} {Ex : Addr → Prop}
    (h : ValW Fs m env fr ext S ty v)
    (hF : ∀ Z' ∈ Fs', ∀ z, z < Z'.fr.la.length → z ∈ Z'.live → (getH Z'.st z).init = .yes →
      ¬ Ex (Z'.fr.addr z none) → ∃ Z ∈ Fs, Z'.env = Z.env ∧ Z'.ext = Z.ext ∧ Z'.fr = Z.fr ∧
        z ∈ Z.live ∧ (getH Z.st z).init = .yes ∧ (getH Z'.st z).slots = (getH Z.st z).slots)
    (hl : ∀ l ∈ v.loans, ∀ r', m'.loans l = some r' → r'.active = true →
      ¬ Ex r'.addr ∧ ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr) :
    ValW Fs' m' env fr ext S ty v := by
  intro pt a l r' hmut hr' ha' hra' Z' hZ' z hz hza hzl hzi i lh lz h1 h2
  obtain ⟨hex, r, hr, ha, hra⟩ := hl l (MutAt_loans hmut) r' hr' ha'
  obtain ⟨Z, hZ, he, hx, hf, hzl', hzi', hset⟩ := hF Z' hZ' z hz hzl hzi (by rw [← hza, ← hra']; exact hex)
  have hsz : (getH Z'.st z).set = (getH Z.st z).set := by rw [holder_set, holder_set, hset]
  rw [hsz]
  obtain ⟨e', x', l', s', f'⟩ := Z'
  dsimp only at he hx hf hz hza h2 ⊢
  subst he hx hf
  exact h pt a l r hmut hr ha (hra.trans hra') Z hZ z hz hza hzl' hzi' i lh lz h1 h2

theorem ValW.step {Fs Fs' : List SFrame} {m m' : Mem} {S ty v}
    (h : ValW Fs m env fr ext S ty v) (hF : FramesLE Fs' Fs) (hl : ActLE m' m) :
    ValW Fs' m' env fr ext S ty v := by
  refine h.reframe (Ex := fun _ => False) (fun Z' hZ' z _ hzl hzi _ => ?_) fun l _ r' h1 h2 => ⟨id, hl l r' h1 h2⟩
  obtain ⟨Z, hZ, he, hx, hf, hlv, hset, hinit⟩ := hF Z' hZ'
  exact ⟨Z, hZ, he, hx, hf, hlv z hzl, hinit z hzi, hset z⟩

/-- `InvW` across a step that changes no checker state, given each live holder's loans. -/
theorem InvW.stepH {Fs Fs' : List SFrame} {m m' : Mem} (h : InvW Fs m) (hF : FramesLE Fs' Fs)
    (hc : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes →
      cellAt m' (F.fr.addr x none) = cellAt m (F.fr.addr x none))
    (hl : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes → ∀ v,
      cellAt m (F.fr.addr x none) = some v → ∀ l ∈ v.loans, ∀ r', m'.loans l = some r' → r'.active = true →
        ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr) :
    InvW Fs' m' := by
  intro H' hH' x hx hxl hxi v hv
  have hc' := hc H' hH' x hx hxl hxi
  have hl' := hl H' hH' x hx hxl hxi
  obtain ⟨H, hH, he, hex, hf, hlv, hset, hinit⟩ := hF H' hH'
  have hsx : (getH H'.st x).set = (getH H.st x).set := by rw [holder_set, holder_set, hset]
  rw [hc'] at hv
  have hl'' := hl' v hv
  rw [hsx]
  obtain ⟨e', x', l', s', f'⟩ := H'
  dsimp only at he hex hf hx hv hl'' ⊢
  subst he hex hf
  refine (h H hH x hx (hlv x hxl) (hinit x hxi) v hv).reframe (Ex := fun _ => False) ?_
    fun l hl r' h1 h2 => ⟨id, hl'' l hl r' h1 h2⟩
  intro Z' hZ' z _ hzl hzi _
  obtain ⟨Z, hZ, he, hx, hf, hlv, hset, hinit⟩ := hF Z' hZ'
  exact ⟨Z, hZ, he, hx, hf, hlv z hzl, hinit z hzi, hset z⟩

theorem InvW.step {Fs Fs' : List SFrame} {m m' : Mem} (h : InvW Fs m) (hF : FramesLE Fs' Fs)
    (hl : ActLE m' m)
    (hc : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes →
      cellAt m' (F.fr.addr x none) = cellAt m (F.fr.addr x none)) :
    InvW Fs' m' := by
  intro H' hH' x hx hxl hxi v hv
  have hc' := hc H' hH' x hx hxl hxi
  obtain ⟨H, hH, he, hex, hf, hlv, hset, hinit⟩ := hF H' hH'
  have hsx : (getH H'.st x).set = (getH H.st x).set := by rw [holder_set, holder_set, hset]
  rw [hc'] at hv
  rw [hsx]
  obtain ⟨e', x', l', s', f'⟩ := H'
  dsimp only at he hex hf hx hv ⊢
  subst he hex hf
  exact (h H hH x hx (hlv x hxl) (hinit x hxi) v hv).step hF hl

theorem InvW.anti {stk : List SFrame} {L L' : List Nat} {st : AState} {m : Mem}
    (h : InvW (⟨env, ext, L, st, fr⟩ :: stk) m) (hl : ∀ x ∈ L', x ∈ L) :
    InvW (⟨env, ext, L', st, fr⟩ :: stk) m :=
  h.step (FramesLE.cons_live hl) (ActLE.refl m) fun _ _ _ _ _ _ => rfl

theorem chainOf_deact {m m' : Mem} (hd : Deact m.loans m'.loans) : chainOf m' = chainOf m := by
  funext l
  refine chain_eq_of_loans (fun d => ?_) (fun d r r' h h' => ?_) _ _
  · cases h : m.loans d with
    | none =>
      cases h' : m'.loans d with
      | none => rfl
      | some r' => obtain ⟨r, hr, -⟩ := hd.1 d r' h'; rw [h] at hr; cases hr
    | some r => obtain ⟨r', h'⟩ := hd.2 d r h; rw [h']; rfl
  · obtain ⟨r0, h0, -, -, hp, -⟩ := hd.1 d r' h'
    rw [h] at h0; cases h0; exact hp

/-! `InvB` across steps that change no checker state. -/

/-- A value's `ValB` in other frames and memory: every live, initialized local of the new
frames is one of the old frames with the same sets and cell; active loans of the new memory
were active at the same address, and the chains of old loans are unchanged. -/
theorem ValB.step {Fs Fs' : List SFrame} {m m' : Mem} {S ty v}
    (h : ValB Fs m env fr ext S ty v) (hF : FramesLE Fs' Fs) (hl : ActLE m' m)
    (hch : ∀ l r, m.loans l = some r → chainOf m' l = chainOf m l)
    (hc : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes →
      cellAt m' (F.fr.addr x none) = cellAt m (F.fr.addr x none)) :
    ValB Fs' m' env fr ext S ty v := by
  intro b as a l r' hmut hr' ha' hra' G' hG' y hy hyl hyi vy hvy pt' a' q rq' hmq hrq' haq' hraq hq hql
  obtain ⟨r, hr, ha, hra⟩ := hl l r' hr' ha'
  obtain ⟨rq, hrq, haq, hraq'⟩ := hl q rq' hrq' haq'
  obtain ⟨G, hG, he, hx, hf, hlv, hset, hinit⟩ := hF G' hG'
  have hsy : (getH G'.st y).set = (getH G.st y).set := by rw [holder_set, holder_set, hset]
  rw [hc G' hG' y hy hyl hyi] at hvy
  rw [hch l r hr] at hq
  rw [hsy]
  obtain ⟨e', x', l', s', f'⟩ := G'
  dsimp only at he hx hf hy hvy hmq ⊢
  subst he hx hf
  exact h b as a l r hmut hr ha (hra.trans hra') G hG y hy (hlv y hyl) (hinit y hyi) vy hvy pt' a' q rq hmq
    hrq haq (hraq'.trans hraq) hq hql

theorem InvB.step {Fs Fs' : List SFrame} {m m' : Mem} (h : InvB Fs m) (hF : FramesLE Fs' Fs)
    (hl : ActLE m' m) (hch : ∀ l r, m.loans l = some r → chainOf m' l = chainOf m l)
    (hc : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes →
      cellAt m' (F.fr.addr x none) = cellAt m (F.fr.addr x none)) :
    InvB Fs' m' := by
  intro H' hH' x hx hxl hxi v hv
  have hc' := hc H' hH' x hx hxl hxi
  obtain ⟨H, hH, he, hex, hf, hlv, hset, hinit⟩ := hF H' hH'
  have hsx : (getH H'.st x).set = (getH H.st x).set := by rw [holder_set, holder_set, hset]
  rw [hc'] at hv
  rw [hsx]
  obtain ⟨e', x', l', s', f'⟩ := H'
  dsimp only at he hex hf hx hv ⊢
  subst he hex hf
  exact (h H hH x hx (hlv x hxl) (hinit x hxi) v hv).step hF hl hch hc

/-- Loan `l`, when active in `m'`, was active in `m` at the same address, with the same chain. -/
def LoanLE (m m' : Mem) (l : Nat) : Prop :=
  ∀ r', m'.loans l = some r' → r'.active = true →
    ∃ r, m.loans l = some r ∧ r.active = true ∧ r.addr = r'.addr ∧ chainOf m' l = chainOf m l

/-- `ValB` across a step that changes no checker state, given the loans of the value and of
each live holder. -/
theorem ValB.stepH {Fs Fs' : List SFrame} {m m' : Mem} {S ty v}
    (h : ValB Fs m env fr ext S ty v) (hF : FramesLE Fs' Fs)
    (hc : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes →
      cellAt m' (F.fr.addr x none) = cellAt m (F.fr.addr x none))
    (hl : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes → ∀ w,
      cellAt m (F.fr.addr x none) = some w → ∀ l ∈ w.loans, LoanLE m m' l)
    (hv : ∀ l ∈ v.loans, LoanLE m m' l) :
    ValB Fs' m' env fr ext S ty v := by
  intro b as a l r' hmut hr' ha' hra' G' hG' y hy hyl hyi vy hvy pt' a' q rq' hmq hrq' haq' hraq hq hql
  obtain ⟨r, hr, ha, hra, hcl⟩ := hv l (MutAt_loans hmut) r' hr' ha'
  have hvy' := hvy
  rw [hc G' hG' y hy hyl hyi] at hvy'
  obtain ⟨rq, hrq, haq, hraq', -⟩ := hl G' hG' y hy hyl hyi vy hvy' q (MutAt_loans hmq) rq' hrq' haq'
  obtain ⟨G, hG, he, hx, hf, hlv, hset, hinit⟩ := hF G' hG'
  have hsy : (getH G'.st y).set = (getH G.st y).set := by rw [holder_set, holder_set, hset]
  rw [hcl] at hq
  rw [hsy]
  obtain ⟨e', x', l', s', f'⟩ := G'
  dsimp only at he hx hf hy hvy' hmq ⊢
  subst he hx hf
  exact h b as a l r hmut hr ha (hra.trans hra') G hG y hy (hlv y hyl) (hinit y hyi) vy hvy' pt' a' q rq hmq
    hrq haq (hraq'.trans hraq) hq hql

theorem InvB.stepH {Fs Fs' : List SFrame} {m m' : Mem} (h : InvB Fs m) (hF : FramesLE Fs' Fs)
    (hc : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes →
      cellAt m' (F.fr.addr x none) = cellAt m (F.fr.addr x none))
    (hl : ∀ F ∈ Fs', ∀ x, x < F.env.N → x ∈ F.live → (getH F.st x).init = .yes → ∀ w,
      cellAt m (F.fr.addr x none) = some w → ∀ l ∈ w.loans, LoanLE m m' l) :
    InvB Fs' m' := by
  intro H' hH' x hx hxl hxi v hv
  have hc' := hc H' hH' x hx hxl hxi
  have hl' := hl H' hH' x hx hxl hxi
  obtain ⟨H, hH, he, hex, hf, hlv, hset, hinit⟩ := hF H' hH'
  have hsx : (getH H'.st x).set = (getH H.st x).set := by rw [holder_set, holder_set, hset]
  rw [hc'] at hv
  have hl'' := hl' v hv
  rw [hsx]
  obtain ⟨e', x', l', s', f'⟩ := H'
  dsimp only at he hex hf hx hv hl'' ⊢
  subst he hex hf
  exact (h H hH x hx (hlv x hxl) (hinit x hxi) v hv).stepH hF hc hl hl''

theorem InvB.anti {stk : List SFrame} {L L' : List Nat} {st : AState} {m : Mem}
    (h : InvB (⟨env, ext, L, st, fr⟩ :: stk) m) (hl : ∀ x ∈ L', x ∈ L) :
    InvB (⟨env, ext, L', st, fr⟩ :: stk) m :=
  h.step (FramesLE.cons_live hl) (ActLE.refl m) (fun _ _ _ => rfl) fun _ _ _ _ _ _ => rfl

/-- The running frame's invariant after a step that leaves the suspended frames' storage alone. -/
theorem Inv.lift {stk L L' st st' m m'} {N : Nat → Prop} (hI : Inv env ext stk L st fr m)
    (hF : FInv env ext L' st' fr m') (hz : Frozen (keepLa stk) N m m') (hN : OuterFree stk m N)
    (ht : TokInv (allLa fr stk) m') (hr : RefInv m') (hh : HeapInv m')
    (hw : InvW (⟨env, ext, L', st', fr⟩ :: stk) m') (hb : InvB (⟨env, ext, L', st', fr⟩ :: stk) m') :
    Inv env ext stk L' st' fr m' :=
  { hI with
    toFInv := hF
    outer := outer_frozen hI.outer hI.sground hz hN hF.mem.global
    tok := ht
    refs := hr
    hinv := hh
    w := hw
    b := hb }

theorem Deact.kind {lo lo' : Loans} (hd : Deact lo lo') {l r} (hl : lo l = some r) :
    ∃ r', lo' l = some r' ∧ r'.kind = r.kind := by
  obtain ⟨r', h'⟩ := hd.2 l r hl
  obtain ⟨r0, h0, hk, -⟩ := hd.1 l r' h'
  rw [hl, Option.some.injEq] at h0
  exact ⟨r', h', h0 ▸ hk⟩

theorem MutL.revoke {m : Mem} {p via a w} (h : MutL m p) : MutL (Sem.revoke m via a w) p := by
  obtain ⟨r, hr, hk⟩ := h
  obtain ⟨r', h', hk'⟩ := (deact_revoke m via a w).kind hr
  exact ⟨r', h', hk'.trans hk⟩

theorem revoke_active {m : Mem} {via a w l r} (h : (revoke m via a w).loans l = some r)
    (ha : r.active = true) : m.loans l = some r := by
  rw [revoke_loans] at h
  cases h0 : m.loans l with
  | none => simp [h0] at h
  | some r0 =>
    simp only [h0, Option.map_some, Option.some.injEq] at h
    split at h
    · subst h; simp at ha
    · rw [h]

theorem revoke_owner_active {m : Mem} {a : Addr} {l : Nat} {r' : LoanR}
    (h : (revoke m none a true).loans l = some r') (ha : r'.active = true) :
    m.loans l = some r' ∧ r'.addr.overlap a = false := by
  have h0 := revoke_active h ha
  refine ⟨h0, ?_⟩
  rw [revoke_loans, h0] at h
  simp only [Option.map_some, Option.some.injEq] at h
  split at h
  · rw [← h] at ha; simp at ha
  · rename_i hn
    simp only [revokes, ha, Bool.true_and, Bool.true_or, Bool.and_true, List.contains_nil,
      Bool.not_false] at hn
    simpa using hn

/-- A revocation that spares every chain kept in force on `K`. -/
theorem Frozen.revoke {K : List Nat} {m : Mem} {via a w}
    (hch : ∀ l, KChain K m l → ∀ d ∈ chainOf m l, (Sem.revoke m via a w).loans d = m.loans d) :
    Frozen K (fun _ => False) m (Sem.revoke m via a w) where
  nextA := Nat.le_refl _
  allocs := fun _ _ => rfl
  loansNew := fun l r h ha _ _ => revoke_active h ha
  chains := fun l hK _ => hch l hK
  pos := fun pos p _ h => Or.inl (RefAt_revoke.mp h)
  kinds := fun _ h => h.revoke
  haid := fun h => h.deact (deact_revoke m via a w)
  toks := fun t r h ha => ⟨r, h, ha, rfl⟩

theorem RefInv.revoke {m : Mem} (h : RefInv m) {via a w} : RefInv (Sem.revoke m via a w) :=
  h.congr (fun _ _ hr => RefAt_revoke.mp hr) (fun _ _ hl => (deact_revoke m via a w).kind hl)
    fun _ hk => hk.deact (deact_revoke m via a w)

/-- After an access that spares the chains `live` protects, the invariant holds for `live`. -/
theorem Inv.access {stk L st m m' live} (hI : Inv env ext stk L st fr m) (hl : ∀ x ∈ live, x ∈ L)
    (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL)
    (hd : Deact m.loans m'.loans) (hk : KeepFor env fr ext (Covd st live) m m')
    (hz : Frozen (keepLa stk) (fun _ => False) m m')
    (htk : m'.toks = m.toks) (hT : m'.nextT = m.nextT := by first | rfl | (subst_vars; rfl)) :
    Inv env ext stk live st fr m' where
  toFInv := hI.toFInv.access hl ha hA hL hd hk htk
  outer := outer_frozen hI.outer hI.sground hz (OuterFree.none _ _) (hI.mem.deact ha hA hL hd).global
  las := hI.las
  ground := hI.ground
  sground := hI.sground
  adts := hI.adts
  tok := hI.tok.congr ha hA htk hT
  refs := hI.refs.congr (fun pos p h => (RefAt.loans_congr ha).mp h) (fun _ _ hl => hd.kind hl)
    fun _ hk => hk.deact hd
  hinv := hI.hinv.deact ha htk hd
  w := hI.w.step (FramesLE.cons_live hl) (ActLE.of_deact hd) fun _ _ _ _ _ _ => by simp [cellAt, ha]
  b := hI.b.step (FramesLE.cons_live hl) (ActLE.of_deact hd) (fun _ _ _ => by rw [chainOf_deact hd])
    fun _ _ _ _ _ _ => by simp [cellAt, ha]
  outl := hI.outl

/-! The revocations. -/

theorem conflicts_nonderef {p q : Place} {ak : Acc} {kq : RK} (hp : p.deref = false)
    (hq : q.deref = false) (hr : q.root = p.root) :
    conflicts p ak q kq = (ovlF p.pf q.pf && (ak != .read || kq == .mut)) := by
  simp [conflicts, hp, hq, hr, ovl_eq_ovlF]

/-! Accesses against chains: the reborrow form of the facts above. -/

/-- An access by the owner to a place of a local spares a chain whose loans members of `W`
witness, when the checker sees no conflict with those members. -/
theorem spare_owner {m : Mem} {W : Loan → Prop} {p : Place} {ak : Acc} {w : Bool}
    (hm : MemOK env fr m) (hpd : p.deref = false) (hp : p.root < env.N) (hw : ak = .read → w = false)
    (hW : ∀ n si, W (.site n) → env.site n = some si → si.place.deref = false →
      loanOK env p ak (.site n) = true) {l : Nat}
    (hc : ∀ d ∈ chainOf m l, ∃ rd, m.loans d = some rd ∧ (CovW env fr ext W rd ∨ ¬ Pure m d)) :
    ∀ d ∈ chainOf m l, (revoke m none (fr.addr p.root p.pf) w).loans d = m.loans d := by
  apply spare_of_revokes
  intro d hd rd hrd
  obtain ⟨rd', hrd', hcov⟩ := hc d hd
  rw [hrd] at hrd'; cases hrd'
  cases hrv : revokes m none (fr.addr p.root p.pf) w d rd
  · rfl
  · exfalso
    simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, -⟩ := hrv
    have hp' : p.root < fr.la.length := by rw [hm.la_len]; exact hp
    rcases hcov with ⟨L, k, a, pt, hL, hwit, hwi, hkk⟩ | hcov
    rotate_left
    · simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq] at hov
      exact hm.haid.of_impure hm.loans hrd hcov (by rw [hov.1.1, addr_aid hp']; exact List.getElem_mem hp')
    have hov' := hwi.overlap hov
    have hlen := hm.la_len
    cases L with
    | site n =>
      obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, haddr⟩ := hwit
      rw [haddr] at hov'
      obtain ⟨heq, hf⟩ := addr_overlap (by rw [hlen]; exact hroot) (by rw [hlen]; exact hp)
        hm.la_nodup hov'
      have hlo := hW n si hL hsi hd
      simp only [loanOK, hsi, Bool.not_eq_true'] at hlo
      rw [conflicts_nonderef hpd hd heq, ovlF_comm, hf] at hlo
      simp only [Bool.true_and, Bool.or_eq_false_iff, bne_eq_false_iff_eq, beq_eq_false_iff_ne] at hlo
      obtain ⟨hr, hkm⟩ := hlo
      rcases hwk with hwk | hwk
      · rw [hw hr] at hwk; cases hwk
      · exact hkm (hk.trans (hkk hwk))
    | sym i =>
      obtain ⟨-, hn⟩ := hwit
      have hp' : p.root < fr.la.length := by rw [hlen]; exact hp
      simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq] at hov'
      exact hn (by rw [hov'.1.1, addr_aid hp']; exact List.getElem_mem hp')

/-- The owner's read of the reference a deref place goes through spares a covered chain. -/
theorem spare_holder {m : Mem} {W : Loan → Prop} {p : Place} {ak : Acc}
    (hm : MemOK env fr m) (hpd : p.deref = true) (hp : p.root < env.N)
    (hW : ∀ n, W (.site n) → loanOK env p ak (.site n) = true) {l : Nat}
    (hc : ∀ d ∈ chainOf m l, ∃ rd, m.loans d = some rd ∧ (CovW env fr ext W rd ∨ ¬ Pure m d)) :
    ∀ d ∈ chainOf m l, (revoke m none (fr.addr p.root p.pf) false).loans d = m.loans d := by
  apply spare_of_revokes
  intro d hd rd hrd
  obtain ⟨rd', hrd', hcov⟩ := hc d hd
  rw [hrd] at hrd'; cases hrd'
  cases hrv : revokes m none (fr.addr p.root p.pf) false d rd
  · rfl
  · exfalso
    simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq, Bool.false_eq_true,
      false_or] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, -⟩ := hrv
    have hp' : p.root < fr.la.length := by rw [hm.la_len]; exact hp
    rcases hcov with ⟨L, k, a, pt, hL, hwit, hwi, hkk⟩ | hcov
    rotate_left
    · simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq] at hov
      exact hm.haid.of_impure hm.loans hrd hcov (by rw [hov.1.1, addr_aid hp']; exact List.getElem_mem hp')
    have hov' := hwi.overlap hov
    have hlen := hm.la_len
    cases L with
    | site n =>
      obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, haddr⟩ := hwit
      rw [haddr] at hov'
      obtain ⟨heq, hf⟩ := addr_overlap (by rw [hlen]; exact hroot) (by rw [hlen]; exact hp)
        hm.la_nodup hov'
      have hlo := hW n hL
      simp only [loanOK, hsi, Bool.not_eq_true'] at hlo
      simp only [conflicts, hpd, hd, heq, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte,
        ovl_eq_ovlF, hf, Bool.true_and, Bool.or_eq_false_iff, beq_eq_false_iff_ne,
        bne_eq_false_iff_eq] at hlo
      exact hlo.1 (hk.trans (hkk hwk))
    | sym i =>
      obtain ⟨-, hn⟩ := hwit
      have hp' : p.root < fr.la.length := by rw [hlen]; exact hp
      simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq] at hov'
      exact hn (by rw [hov'.1.1, addr_aid hp']; exact List.getElem_mem hp')

/-- An access through the reference a local holds spares a covered chain: a loan it would end
is below the reference's loan, and the chain's child of that loan is pinned by a reborrow site
whose holder is the local, which conflicts with the access. -/
theorem spare_deref {m : Mem} {W : Loan → Prop} {p : Place} {ak : Acc} {w : Bool}
    (hm : MemOK env fr m) (hpd : p.deref = true) (hp : p.root < env.N) (hw : ak = .read → w = false)
    (hW : ∀ n, W (.site n) → loanOK env p ak (.site n) = true)
    {l0 r0 t} (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true) (hw0 : w = true → r0.kind = .mut)
    (hpos : RefAt m (fr.addr p.root p.pf) l0) (ht : refTarget r0.addr p.qf = .ok t) {l : Nat}
    (hc : ChainOK env fr ext m W l) :
    ∀ d ∈ chainOf m l, (revoke m (some l0) t w).loans d = m.loans d := by
  apply spare_of_revokes
  intro j hj rj hrj
  cases hrv : revokes m (some l0) t w j rj
  · rfl
  · exfalso
    have hvl : validLoan m l = true := List.all_eq_true.mpr fun d hd => by
      obtain ⟨rd, hrd, ha, -⟩ := hc d hd; simp [loanActive, hrd, ha]
    have htin : ∀ b, t.overlap b = true → r0.addr.overlap b = true :=
      fun b hb => (refTarget_within ht).overlap hb
    obtain ⟨e, re, he, hre, hpe, hk0, hov, hwe⟩ := revokes_via_edge hm.loans h0 hv0 hw0 htin hvl hj hrj hrv
    obtain ⟨re', hre', -, -, hpin⟩ := hc e he
    rw [hre] at hre'; cases hre'
    obtain ⟨L, hL, hpw⟩ := hpin l0 r0 hpe h0 hk0 _ hpos
    have hpr : p.root < fr.la.length := by rw [hm.la_len]; exact hp
    cases L with
    | site n =>
      obtain ⟨si, hsi, hd, hroot, hposeq, hkind, hrt⟩ := hpw
      have hsr : si.place.root < fr.la.length := by rw [hm.la_len]; exact hroot
      have heq : si.place.root = p.root ∧ si.place.pf = p.pf := by
        have h1 := congrArg Addr.aid hposeq
        have h2 := congrArg Addr.fld hposeq
        rw [addr_aid hpr, addr_aid hsr] at h1
        exact ⟨((List.Nodup.getElem_inj hm.la_nodup).mp h1).symm, by simpa [Frame.addr] using h2.symm⟩
      have hlo := hW n hL
      simp only [loanOK, hsi, Bool.not_eq_true'] at hlo
      have hq := refTarget_ovl ht hrt hov
      simp only [conflicts, hpd, hd, heq.1, heq.2, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte,
        beq_self_eq_true, hq, Bool.true_and] at hlo
      simp only [Bool.or_eq_false_iff, bne_eq_false_iff_eq, beq_eq_false_iff_ne] at hlo
      obtain ⟨hr, hkm⟩ := hlo
      exact hkm (hkind.symm.trans (hwe (hw hr)))
    | sym i =>
      obtain ⟨-, hn⟩ := hpw
      exact hn (by rw [addr_aid hpr]; exact List.getElem_mem hpr)

/-! What the revocations keep. -/

theorem keep_owner' {m : Mem} {C : Nat → Prop} {p ak w} (hm : MemOK env fr m) (hpd : p.deref = false)
    (hp : p.root < env.N) (hw : ak = .read → w = false)
    (hC : ∀ n, C n → loanOK env p ak (.site n) = true) :
    KeepFor env fr ext C m (revoke m none (fr.addr p.root p.pf) w) :=
  ⟨fun W hW l hc => spare_owner hm hpd hp hw (fun n _ hn _ _ => hC n (hW n hn))
      (fun d hd => let ⟨rd, h1, _, h3, _⟩ := hc d hd; ⟨rd, h1, h3⟩),
    fun _ _ _ h => RefAt_revoke.mp h, fun _ h => h.revoke⟩

/-- An access by the owner to a place of a local. -/
theorem keep_owner {m : Mem} {st live p ak w} (hm : MemOK env fr m) (hpd : p.deref = false)
    (hp : p.root < env.N) (hw : ak = .read → w = false) (hacc : accessOK env st live p ak = true) :
    KeepFor env fr ext (Covd st live) m (revoke m none (fr.addr p.root p.pf) w) :=
  keep_owner' hm hpd hp hw fun _ hc => accessOK_covd hacc hc

/-- The owner's read of the reference a deref place goes through. -/
theorem keep_holder {m : Mem} {st live p ak} (hm : MemOK env fr m) (hpd : p.deref = true)
    (hp : p.root < env.N) (hacc : accessOK env st live p ak = true) :
    KeepFor env fr ext (Covd st live) m (revoke m none (fr.addr p.root p.pf) false) :=
  ⟨fun W hW l hc => spare_holder hm hpd hp (fun n hn => accessOK_covd hacc (hW n hn))
      (fun d hd => let ⟨rd, h1, _, h3, _⟩ := hc d hd; ⟨rd, h1, h3⟩),
    fun _ _ _ h => RefAt_revoke.mp h, fun _ h => h.revoke⟩

/-- The holder's read of the reference a deref place goes through, when the loans of `C` on
places of locals do not conflict with that read. -/
theorem keep_holder_read {m : Mem} {C : Nat → Prop} {p : Place} (hm : MemOK env fr m)
    (hp : p.root < env.N)
    (hC : ∀ n si, C n → env.site n = some si → si.place.deref = false →
      loanOK env { root := p.root, pf := p.pf } .read (.site n) = true) :
    KeepFor env fr ext C m (revoke m none (fr.addr p.root p.pf) false) :=
  ⟨fun W hW l hc => spare_owner (p := { root := p.root, pf := p.pf }) hm rfl hp (fun _ => rfl)
      (fun n si hn hsi hd => hC n si (hW n hn) hsi hd)
      (fun d hd => let ⟨rd, h1, _, h3, _⟩ := hc d hd; ⟨rd, h1, h3⟩),
    fun _ _ _ h => RefAt_revoke.mp h, fun _ h => h.revoke⟩

/-- On places of locals, a read of a holder conflicts with no more than an access through it. -/
theorem loanOK_holder {p : Place} {ak : Acc} {n : Nat} {si : SiteInfo} (hpd : p.deref = true)
    (hsi : env.site n = some si) (hd : si.place.deref = false) (h : loanOK env p ak (.site n) = true) :
    loanOK env { root := p.root, pf := p.pf } .read (.site n) = true := by
  simp only [loanOK, hsi, Bool.not_eq_true'] at h ⊢
  simp only [conflicts, hpd, hd] at h ⊢
  by_cases hr : p.root = si.place.root
  · simp only [hr, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, ovl_eq_ovlF] at h ⊢
    rw [ovlF_comm]
    cases hk : si.kind <;> cases ak <;> simp_all
  · simp [hr]

/-- An access through the reference held at a place of a local. -/
theorem keep_deref {m : Mem} {st live p ak w} (hm : MemOK env fr m) (hpd : p.deref = true)
    (hp : p.root < env.N) (hw : ak = .read → w = false) (hacc : accessOK env st live p ak = true)
    {l0 r0 t} (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true) (hw0 : w = true → r0.kind = .mut)
    (hpos : RefAt m (fr.addr p.root p.pf) l0) (ht : refTarget r0.addr p.qf = .ok t) :
    KeepFor env fr ext (Covd st live) m (revoke m (some l0) t w) :=
  ⟨fun W hW l hc => spare_deref hm hpd hp hw (fun n hn => accessOK_covd hacc (hW n hn)) h0 hv0 hw0 hpos ht hc,
    fun _ _ _ h => RefAt_revoke.mp h, fun _ h => h.revoke⟩

/-- An owner's access to this frame's storage leaves the suspended frames alone. -/
theorem frozen_owner {stk : List SFrame} {m : Mem} (hlas : (allLa fr stk).Nodup) (hm : MemOK env fr m)
    {x : Nat} (hx : x < env.N) (pf : Option Nat) (w : Bool) :
    Frozen (keepLa stk) (fun _ => False) m (revoke m none (fr.addr x pf) w) := by
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  refine Frozen.revoke fun l hK => hK.spare_owner hm.loans ?_ (hm.haid.sub ?_)
  · rw [addr_aid hx']; exact nodup_append_disj hlas (List.getElem_mem hx')
  · intro b hb; rw [List.mem_singleton.mp hb, addr_aid hx']; exact List.getElem_mem hx'

/-- An access through a valid loan held by this frame leaves the suspended frames alone. -/
theorem frozen_via {stk : List SFrame} {m : Mem} (hlas : (allLa fr stk).Nodup) (hm : MemOK env fr m)
    {x : Nat} (hx : x < env.N) {pf : Option Nat} {l0 r0 t w}
    (h0 : m.loans l0 = some r0) (hv0 : validLoan m l0 = true) (hw : w = true → r0.kind = .mut)
    (htin : ∀ b, t.overlap b = true → r0.addr.overlap b = true) (hpos : RefAt m (fr.addr x pf) l0) :
    Frozen (keepLa stk) (fun _ => False) m (revoke m (some l0) t w) := by
  have hx' : x < fr.la.length := by rw [hm.la_len]; exact hx
  refine Frozen.revoke fun l hK => hK.spare_via hm.loans h0 hv0 hw htin hpos ?_
  rw [addr_aid hx']; exact nodup_append_disj hlas (List.getElem_mem hx')

end Borrowck.Proof
