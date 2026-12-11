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

theorem validLoan_deact {m m' : Mem} (hd : Deact m.loans m'.loans) {l} (h : validLoan m' l = true) :
    chainOf m' l = chainOf m l ∧ validLoan m l = true :=
  chain_deact hd _ _ h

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
    exact ⟨hlt, rp', hrp', fun hm => by rw [hk']; exact hkk (hk ▸ hm), by rw [ha', ha'']; exact hw⟩
  tree := by
    intro i j ri rj hij hi hj vi vj hov hk
    obtain ⟨ri0, hi0, k1, a1, -, -⟩ := hd.1 i ri hi
    obtain ⟨rj0, hj0, k2, a2, -, -⟩ := hd.1 j rj hj
    obtain ⟨ci, vi'⟩ := validLoan_deact hd vi
    obtain ⟨cj, vj'⟩ := validLoan_deact hd vj
    rw [ci, cj]
    exact ht.tree i j ri0 rj0 hij hi0 hj0 vi' vj' (by rw [← a1, ← a2]; exact hov)
      (by rw [← k1, ← k2]; exact hk)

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
  targets := by
    intro l r' h hact hroot z hz hza
    obtain ⟨r, hr, -, ha', hp, act⟩ := hd.1 l r' h
    rw [ha'] at hza ⊢
    have hc : ∀ b, cellAt m' b = cellAt m b := by
      intro b; simp [cellAt, ha]
    obtain ⟨pi, pt, v, h1, h2, h3, h4, h5, h6⟩ := hm.targets l r hr (act hact) (hp ▸ hroot) z hz hza
    exact ⟨pi, pt, v, h1, h2, h3, h4, by rw [hc]; exact h5, h6⟩

/-! The memory facts that hold for every frame. -/

structure GMem (m : Mem) : Prop where
  allocs_fresh : ∀ aid, m.nextA ≤ aid → m.allocs aid = none
  loans_fresh : ∀ l, m.nextL ≤ l → m.loans l = none
  loans : LoanTree m

theorem GMem.aid_lt {m : Mem} (h : GMem m) :
    ∀ l r, m.loans l = some r → r.addr.aid < m.nextA := h.loans.aid_lt

theorem MemOK.global {m : Mem} (hm : MemOK env fr m) : GMem m :=
  ⟨hm.allocs_fresh, hm.loans_fresh, hm.loans⟩

/-- A step that leaves the storage `K` of the suspended frames alone: their cells, the active
root loans on them, and the tokens they hold. -/
structure Frozen (K : List Nat) (m m' : Mem) : Prop where
  nextA : m.nextA ≤ m'.nextA
  allocs : ∀ aid ∈ K, m'.allocs aid = m.allocs aid
  loans : ∀ l r, m.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∈ K →
    m'.loans l = some r
  loansNew : ∀ l r, m'.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∈ K →
    m.loans l = some r
  toks : ∀ t r, m.toks t = some r → r.alive = true →
    ∃ r', m'.toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind

theorem Frozen.refl (K : List Nat) (m : Mem) : Frozen K m m :=
  ⟨Nat.le_refl _, fun _ _ => rfl, fun _ _ h _ _ _ => h, fun _ _ h _ _ _ => h,
   fun t r h ha => ⟨r, h, ha, rfl⟩⟩

theorem Frozen.trans {K : List Nat} {a b c : Mem} (h1 : Frozen K a b) (h2 : Frozen K b c) : Frozen K a c where
  nextA := Nat.le_trans h1.nextA h2.nextA
  allocs := fun aid h => (h2.allocs aid h).trans (h1.allocs aid h)
  loans := fun l r h ha hp hk => h2.loans l r (h1.loans l r h ha hp hk) ha hp hk
  loansNew := fun l r h ha hp hk => h1.loansNew l r (h2.loansNew l r h ha hp hk) ha hp hk
  toks := by
    intro t r h ha
    obtain ⟨r1, h1', a1, k1⟩ := h1.toks t r h ha
    obtain ⟨r2, h2', a2, k2⟩ := h2.toks t r1 h1' a1
    exact ⟨r2, h2', a2, k2.trans k1⟩

/-- A frame whose storage and witnesses are in `K` keeps its invariant across a step that
leaves `K` alone. -/
theorem FInv.frozen {L st m m'} {K : List Nat} (hF : FInv env ext L st fr m)
    (hK : ∀ x (h : x < fr.la.length), fr.la[x] ∈ K)
    (hW : ∀ L k a pt, Wit env fr ext L k a pt → a.aid ∈ K)
    (hz : Frozen K m m') (hG : GMem m') : FInv env ext L st fr m' where
  mem := by
    have hm := hF.mem
    refine ⟨hm.la_len, hm.la_nodup, ?_, ?_, hG.allocs_fresh, hG.loans_fresh, hG.loans, ?_⟩
    · intro x hx; rw [hz.allocs _ (hK x hx)]; exact hm.la_alloc x hx
    · intro x hx; exact Nat.lt_of_lt_of_le (hm.la_lt x hx) hz.nextA
    · intro l r h hact hroot z hz' hza
      have hKz : r.addr.aid ∈ K := by rw [hza]; exact hK z hz'
      have hold := hz.loansNew l r h hact hroot hKz
      obtain ⟨pi, pt, v, h1, h2, h3, h4, h5, h6⟩ := hm.targets l r hold hact hroot z hz' hza
      refine ⟨pi, pt, v, h1, h2, h3, h4, ?_, h6⟩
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
    · exact ValOK_keepK hz.loans (fun t r hr ha => hz.toks t r hr ha) hW hok

/-- After an access that spares the loans `live` protects, the frame's invariant holds for `live`. -/
theorem FInv.access {L st m m' live} (hI : FInv env ext L st fr m) (hl : ∀ x ∈ live, x ∈ L)
    (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL)
    (hd : Deact m.loans m'.loans) (hk : KeepFor env fr (Covd st live) m.loans m'.loans)
    (htk : m'.toks = m.toks) :
    FInv env ext live st fr m' where
  mem := hI.mem.deact ha hA hL hd
  wf := hI.wf
  held := by
    intro x hx hxl hy
    obtain ⟨v, hv, hok⟩ := hI.held x hx (hl x hxl) hy
    refine ⟨v, by rw [← hv]; simp [cellAt, ha], ?_⟩
    exact ValOK_keep hk (sitesIn_holder hxl) hok (TokKeep.of_eq htk)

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

theorem Ground.aid_mem {ext : Ext} {stk : List SFrame}
    (hg : Ground ext stk) (hm : ∀ F ∈ stk, F.fr.la.length = F.env.N) {i k a pt}
    (h : ext.wit i k a pt) : a.aid ∈ keepLa stk := by
  obtain ⟨F, hF, n, hw⟩ := hg i k a pt h
  exact mem_keepLa.mpr ⟨F, hF, hw.aid_mem (hm F hF)⟩

/-- A suspended frame's witnesses are on the storage of the suspended frames. -/
theorem stack_wit : ∀ {stk : List SFrame}, StackGround stk → (∀ F ∈ stk, F.fr.la.length = F.env.N) →
    ∀ F ∈ stk, ∀ L k a pt, Wit F.env F.fr F.ext L k a pt → a.aid ∈ keepLa stk
  | [], _, _, F, hF, _, _, _, _, _ => by simp at hF
  | G :: stk, ⟨hg, hs⟩, hm, F, hF, L, k, a, pt, hw => by
    have hm' : ∀ F ∈ stk, F.fr.la.length = F.env.N := fun F h => hm F (List.mem_cons_of_mem _ h)
    have hsub : ∀ b, b ∈ keepLa stk → b ∈ keepLa (G :: stk) := by
      intro b hb; obtain ⟨H, hH, hb⟩ := mem_keepLa.mp hb
      exact mem_keepLa.mpr ⟨H, List.mem_cons_of_mem _ hH, hb⟩
    rcases List.mem_cons.mp hF with rfl | hF
    · cases L with
      | site n =>
        exact mem_keepLa.mpr ⟨F, List.mem_cons_self, SiteWit.aid_mem (hm F List.mem_cons_self) hw⟩
      | sym i => exact hsub _ (hg.aid_mem hm' hw.1)
    · exact hsub _ (stack_wit hs hm' F hF L k a pt hw)

theorem keepLa_frame {stk : List SFrame} {F : SFrame} (hF : F ∈ stk) :
    ∀ x (h : x < F.fr.la.length), F.fr.la[x] ∈ keepLa stk :=
  fun x h => mem_keepLa.mpr ⟨F, hF, List.getElem_mem h⟩

/-- The suspended frames keep their invariant across a step that leaves their storage alone. -/
theorem outer_frozen {stk : List SFrame} {m m'} (ho : ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m)
    (hs : StackGround stk) (hz : Frozen (keepLa stk) m m') (hG : GMem m') :
    ∀ F ∈ stk, FInv F.env F.ext F.live F.st F.fr m' := by
  intro F hF
  exact (ho F hF).frozen (keepLa_frame hF)
    (stack_wit hs (fun G hG => (ho G hG).mem.la_len) F hF) hz hG

theorem nodup_append_disj {a b : List Nat} (h : (a ++ b).Nodup) {x : Nat} (ha : x ∈ a) : x ∉ b := by
  intro hb
  exact (List.nodup_append.mp h).2.2 x ha x hb rfl

/-- A step that only deactivates loans of this frame's storage, and changes no cell or token. -/
theorem Frozen.of_deact {stk : List SFrame} {m m' : Mem} (hlas : (allLa fr stk).Nodup)
    (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA) (hd : Deact m.loans m'.loans)
    (hk : ∀ l r, m.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∉ fr.la →
      m'.loans l = some r)
    (htk : m'.toks = m.toks) : Frozen (keepLa stk) m m' where
  nextA := by rw [hA]; exact Nat.le_refl _
  allocs := by intro aid _; rw [ha]
  loans := by
    intro l r h hact hp hK
    exact hk l r h hact hp (fun hin => nodup_append_disj hlas hin hK)
  loansNew := by
    intro l r' h hact hp hK
    obtain ⟨r, hr, h1, h2, h3, h4⟩ := hd.1 l r' h
    have := hk l r hr (h4 hact) (h3 ▸ hp) (by rw [← h2]; exact fun hin => nodup_append_disj hlas hin hK)
    rw [this] at h; cases h; exact hr
  toks := by intro t r h ha; rw [htk]; exact ⟨r, h, ha, rfl⟩

/-- The token invariant depends only on the cells, the token table and the counters. -/
theorem TokInv.congr {K : List Nat} {m m' : Mem} (h : TokInv K m) (ha : m'.allocs = m.allocs)
    (hA : m'.nextA = m.nextA) (ht : m'.toks = m.toks) (hT : m'.nextT = m.nextT) : TokInv K m' where
  homes := by rw [ha, ht]; exact h.homes
  fresh := by rw [ht, hT]; exact h.fresh
  aid := by rw [ht, hA]; exact h.aid
  live := by
    have : ∀ b, isLive m' b = isLive m b := fun b => by simp [isLive, ha]
    intro t r h1 h2 h3; rw [this]; rw [ht] at h1; exact h.live t r h1 h2 h3
  uniq := by rw [ht]; exact h.uniq

/-- The running frame's invariant after a step that leaves the suspended frames' storage alone. -/
theorem Inv.lift {stk L L' st st' m m'} (hI : Inv env ext stk L st fr m)
    (hF : FInv env ext L' st' fr m') (hz : Frozen (keepLa stk) m m') (ht : TokInv (allLa fr stk) m') :
    Inv env ext stk L' st' fr m' :=
  { hI with toFInv := hF, outer := outer_frozen hI.outer hI.sground hz hF.mem.global, tok := ht }

/-- A step that changes only cells of this frame's storage and adds loans on it. -/
theorem Frozen.local {stk : List SFrame} {m m' : Mem} (hlas : (allLa fr stk).Nodup)
    (hA : m.nextA ≤ m'.nextA) (ha : ∀ aid, aid ∉ fr.la → m'.allocs aid = m.allocs aid)
    (hl : ∀ l r, m.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∉ fr.la →
      m'.loans l = some r)
    (hl' : ∀ l r, m'.loans l = some r → r.active = true → r.parent = none → r.addr.aid ∉ fr.la →
      m.loans l = some r)
    (htk : ∀ t r, m.toks t = some r → r.alive = true →
      ∃ r', m'.toks t = some r' ∧ r'.alive = true ∧ r'.kind = r.kind) :
    Frozen (keepLa stk) m m' where
  nextA := hA
  allocs := fun aid hK => ha aid (fun hin => nodup_append_disj hlas hin hK)
  loans := fun l r h hact hp hK => hl l r h hact hp (fun hin => nodup_append_disj hlas hin hK)
  loansNew := fun l r h hact hp hK => hl' l r h hact hp (fun hin => nodup_append_disj hlas hin hK)
  toks := htk

/-- After an access that spares the loans `live` protects, the invariant holds for `live`. -/
theorem Inv.access {stk L st m m' live} (hI : Inv env ext stk L st fr m) (hl : ∀ x ∈ live, x ∈ L)
    (ha : m'.allocs = m.allocs) (hA : m'.nextA = m.nextA) (hL : m'.nextL = m.nextL)
    (hd : Deact m.loans m'.loans) (hk : KeepFor env fr (Covd st live) m.loans m'.loans)
    (htk : m'.toks = m.toks) (hT : m'.nextT = m.nextT := by first | rfl | (subst_vars; rfl)) :
    Inv env ext stk live st fr m' where
  toFInv := hI.toFInv.access hl ha hA hL hd hk htk
  outer := outer_frozen hI.outer hI.sground (Frozen.of_deact hI.las ha hA hd hk.2 htk)
    (hI.mem.deact ha hA hL hd).global
  las := hI.las
  ground := hI.ground
  sground := hI.sground
  adts := hI.adts
  tok := hI.tok.congr ha hA htk hT

/-! The revocations. -/

theorem conflicts_nonderef {p q : Place} {ak : Acc} {kq : RK} (hp : p.deref = false)
    (hq : q.deref = false) (hr : q.root = p.root) :
    conflicts p ak q kq = (ovlF p.pf q.pf && (ak != .read || kq == .mut)) := by
  simp [conflicts, hp, hq, hr, ovl_eq_ovlF]

/-- An access by the owner to a place of a local spares every loan on other storage. -/
theorem keep_other {m : Mem} {p : Place} {w : Bool} (hm : MemOK env fr m) (hp : p.root < env.N)
    {l r} (hl : m.loans l = some r) (hn : r.addr.aid ∉ fr.la) :
    (revoke m none (fr.addr p.root p.pf) w).loans l = some r := by
  apply revoke_keep hl
  have hp' : p.root < fr.la.length := by rw [hm.la_len]; exact hp
  have hne : r.addr.aid ≠ (fr.addr p.root p.pf).aid := by
    rw [addr_aid hp']; intro h; exact hn (h ▸ List.getElem_mem hp')
  simp [revokes, Addr.overlap, hne]

/-- An access by the owner to a place of a local spares every loan whose site the access
does not conflict with. -/
theorem keep_owner' {m : Mem} {C : Nat → Prop} {p ak w} (hm : MemOK env fr m) (hpd : p.deref = false)
    (hp : p.root < env.N) (hw : ak = .read → w = false)
    (hC : ∀ n, C n → loanOK env p ak (.site n) = true) :
    KeepFor env fr C m.loans (revoke m none (fr.addr p.root p.pf) w).loans := by
  refine ⟨?_, fun l r hl _ _ hn => keep_other hm hp hl hn⟩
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
  refine ⟨?_, fun l r hl _ _ hn => keep_other hm hp hl hn⟩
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
active root loan is revoked, since an overlapping one is shared, as `l0` is for reads. -/
theorem keep_target {m : Mem} {l0 r0 t w} (hm : MemOK env fr m) (h0 : m.loans l0 = some r0)
    (ha0 : r0.active = true) (hp0 : r0.parent = none) (hw : w = true → r0.kind = .mut)
    (ht : ∀ b, t.overlap b = true → r0.addr.overlap b = true) :
    ∀ l r, m.loans l = some r → r.active = true → r.parent = none →
      (revoke m (some l0) t w).loans l = some r := by
  intro l r hl hact hpl
  apply revoke_keep hl
  cases hrv : revokes m (some l0) t w l r
  · rfl
  · exfalso
    simp only [revokes, chainOf_root h0 hp0, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq,
      Bool.not_eq_true', List.contains_cons, List.contains_nil, Bool.or_false,
      beq_eq_false_iff_ne] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, hne⟩ := hrv
    have hov' : r0.addr.overlap r.addr = true := ht _ (by rw [overlap_comm]; exact hov)
    obtain ⟨hk0, hk⟩ := hm.disj_root l0 l r0 r (Ne.symm hne) h0 hl hp0 hpl ha0 hact hov'
    rcases hwk with hwk | hwk
    · rw [hw hwk] at hk0; cases hk0
    · rw [hk] at hwk; cases hwk

theorem keepFor_of_all {C : Nat → Prop} {lo lo' : Loans}
    (h : ∀ l r, lo l = some r → r.active = true → r.parent = none → lo' l = some r) :
    KeepFor env fr C lo lo' :=
  ⟨fun l r n pt hl ha hp _ _ => h l r hl ha hp, fun l r hl ha hp _ => h l r hl ha hp⟩

/-! Accesses against chains: the reborrow form of the facts above. -/

/-- An access by the owner to a place of a local spares a chain whose loans members of `W`
witness, when the checker sees no conflict with those members. -/
theorem spare_owner {m : Mem} {W : Loan → Prop} {p : Place} {ak : Acc} {w : Bool}
    (hm : MemOK env fr m) (hpd : p.deref = false) (hp : p.root < env.N) (hw : ak = .read → w = false)
    (hW : ∀ n, W (.site n) → loanOK env p ak (.site n) = true) {l : Nat}
    (hc : ∀ d ∈ chainOf m l, ∃ rd, m.loans d = some rd ∧ CovW env fr ext W rd) :
    ∀ d ∈ chainOf m l, (revoke m none (fr.addr p.root p.pf) w).loans d = m.loans d := by
  apply spare_of_revokes
  intro d hd rd hrd
  obtain ⟨rd', hrd', L, k, a, pt, hL, hwit, hwi, hkk⟩ := hc d hd
  rw [hrd] at hrd'; cases hrd'
  cases hrv : revokes m none (fr.addr p.root p.pf) w d rd
  · rfl
  · exfalso
    simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, -⟩ := hrv
    have hov' := hwi.overlap hov
    have hlen := hm.la_len
    cases L with
    | site n =>
      obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, hok, haddr⟩ := hwit
      rw [haddr] at hov'
      obtain ⟨heq, hf⟩ := addr_overlap (by rw [hlen]; exact hroot) (by rw [hlen]; exact hp)
        hm.la_nodup hov'
      have hlo := hW n hL
      simp only [loanOK, hsi, Bool.not_eq_true'] at hlo
      rw [conflicts_nonderef hpd hd heq, ovlF_comm, hf] at hlo
      simp only [Bool.true_and, Bool.or_eq_false_iff, bne_eq_false_iff_eq, beq_eq_false_iff_ne] at hlo
      obtain ⟨hr, hkm⟩ := hlo
      rcases hwk with hwk | hwk
      · rw [hw hr] at hwk; cases hwk
      · exact hkm (hk.trans (hkk hwk))
    | sym i =>
      obtain ⟨-, hn, -⟩ := hwit
      have hp' : p.root < fr.la.length := by rw [hlen]; exact hp
      simp only [Addr.overlap, Bool.and_eq_true, beq_iff_eq] at hov'
      exact hn (by rw [hov'.1.1, addr_aid hp']; exact List.getElem_mem hp')

/-- The owner's read of the reference a deref place goes through spares a covered chain. -/
theorem spare_holder {m : Mem} {W : Loan → Prop} {p : Place} {ak : Acc}
    (hm : MemOK env fr m) (hpd : p.deref = true) (hp : p.root < env.N)
    (hW : ∀ n, W (.site n) → loanOK env p ak (.site n) = true) {l : Nat}
    (hc : ∀ d ∈ chainOf m l, ∃ rd, m.loans d = some rd ∧ CovW env fr ext W rd) :
    ∀ d ∈ chainOf m l, (revoke m none (fr.addr p.root p.pf) false).loans d = m.loans d := by
  apply spare_of_revokes
  intro d hd rd hrd
  obtain ⟨rd', hrd', L, k, a, pt, hL, hwit, hwi, hkk⟩ := hc d hd
  rw [hrd] at hrd'; cases hrd'
  cases hrv : revokes m none (fr.addr p.root p.pf) false d rd
  · rfl
  · exfalso
    simp only [revokes, Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq, Bool.false_eq_true,
      false_or] at hrv
    obtain ⟨⟨⟨-, hov⟩, hwk⟩, -⟩ := hrv
    have hov' := hwi.overlap hov
    have hlen := hm.la_len
    cases L with
    | site n =>
      obtain ⟨si, pi, hsi, hk, hd, hroot, hpi, hpt, hok, haddr⟩ := hwit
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
      obtain ⟨-, hn, -⟩ := hwit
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

end Borrowck.Proof
