import Borrowck.Proof.Call

/-!
The token operations that do not reach a heap cell (`tokOp`): `alloc`, `free`, `into_parts`,
`from_parts`, `release`, `split`, `join`, `cell` and `unsplit`. Their arguments are in flight, so the
tokens they consume are held by no local; a live owner or `AllocationToken` names a live
allocation, and it is the only live one that does.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false
set_option linter.unusedSectionVars false

namespace Borrowck.Proof
open Sem

/-! The token table. -/

/-- The cells of a new heap allocation: numbers or uninitialized. -/
def Plain (cs : List Val) : Prop := ∀ v ∈ cs, v = .uninit ∨ ∃ n, v = .lf (.int n)

@[simp] theorem killTok_allocs (m : Mem) t : (Sem.killTok m t).allocs = m.allocs := rfl
@[simp] theorem killTok_loans (m : Mem) t : (Sem.killTok m t).loans = m.loans := rfl
@[simp] theorem killTok_nextA (m : Mem) t : (Sem.killTok m t).nextA = m.nextA := rfl
@[simp] theorem killTok_nextL (m : Mem) t : (Sem.killTok m t).nextL = m.nextL := rfl
@[simp] theorem killTok_nextT (m : Mem) t : (Sem.killTok m t).nextT = m.nextT := rfl

theorem killTok_toks (m : Mem) (t i : Nat) :
    (Sem.killTok m t).toks i = if i = t then (m.toks i).map fun r => { r with alive := false } else m.toks i := rfl

theorem killTok_some {m : Mem} {t i : Nat} {r' : TokR} (h : (Sem.killTok m t).toks i = some r') :
    ∃ r, m.toks i = some r ∧ r'.kind = r.kind ∧ r'.aid = r.aid ∧ r'.home = r.home ∧
      (r'.alive = true → r.alive = true ∧ i ≠ t) := by
  rw [killTok_toks] at h
  split at h
  · rename_i hi
    cases hm : m.toks i with
    | none => rw [hm] at h; cases h
    | some r =>
      rw [hm] at h; simp only [Option.map_some, Option.some.injEq] at h; subst h
      exact ⟨r, rfl, rfl, rfl, rfl, fun h => by simp at h⟩
  · rename_i hi
    exact ⟨r', h, rfl, rfl, rfl, fun h => ⟨h, hi⟩⟩

theorem killTok_other {m : Mem} {t i : Nat} (h : i ≠ t) : (Sem.killTok m t).toks i = m.toks i := by
  rw [killTok_toks]; simp [h]

theorem TokBase.killTok {K : List Nat} {m : Mem} (h : TokBase K m) (t : Nat) (ht : ¬ InCells K m t) :
    TokBase K (Sem.killTok m t) where
  homes := by
    intro aid hK al hal w hw
    obtain ⟨hnd, hall⟩ := h.homes aid hK al hal w hw
    refine ⟨hnd, fun i hi => ?_⟩
    obtain ⟨r, hr, hh⟩ := hall i hi
    by_cases hit : i = t
    · subst hit; exact absurd ⟨aid, hK, al, hal, w, hw, hi⟩ ht
    · exact ⟨r, by rw [killTok_other hit]; exact hr, hh⟩
  fresh := by
    intro i hi; rw [killTok_toks]; simp [h.fresh i hi]
  aid := by
    intro i r' h1 h2
    obtain ⟨r, hr, -, ha, -, hal⟩ := killTok_some h1
    rw [ha]; exact h.aid i r hr (hal h2).1
  live := by
    intro i r' h1 h2 h3
    obtain ⟨r, hr, hk, ha, -, hal⟩ := killTok_some h1
    rw [ha]; rw [hk] at h3; exact h.live i r hr (hal h2).1 h3
  uniq := by
    intro i j r1 r2 h1 h2 a1 a2 w1 w2 hd
    obtain ⟨r, hr, hk, ha, -, hal⟩ := killTok_some h1
    obtain ⟨r', hr', hk', ha', -, hal'⟩ := killTok_some h2
    rw [hk] at w1; rw [hk'] at w2
    exact h.uniq i j r r' hr hr' (hal a1).1 (hal' a2).1 w1 w2 (by rw [← ha, ← ha', hd])

/-- After killing `t`, no live owner or `AllocationToken` other than `t` names `t`'s allocation. -/
theorem TokBase.killTok_whole {K : List Nat} {m : Mem} (h : TokBase K m) {t : Nat} {r : TokR}
    (ht : m.toks t = some r) (ha : r.alive = true) (hw : Whole r.kind) :
    ∀ i r', (Sem.killTok m t).toks i = some r' → r'.alive = true → Whole r'.kind → r'.aid ≠ r.aid := by
  intro i r' h1 h2 h3 he
  obtain ⟨r0, hr0, hk, ha0, -, hal⟩ := killTok_some h1
  obtain ⟨a1, hne⟩ := hal h2
  rw [hk] at h3
  exact hne (h.uniq i t r0 r hr0 ht a1 ha h3 hw (by rw [← ha0, he]))

theorem newTok_toks (m : Mem) (k : TK) (aid lo hi i : Nat) :
    (Sem.newTok m k aid lo hi).1.toks i =
      if i = m.nextT then some { kind := k, aid, lo, hi, alive := true } else m.toks i := by
  simp [newTok, upd]

@[simp] theorem newTok_allocs (m : Mem) k aid lo hi : (Sem.newTok m k aid lo hi).1.allocs = m.allocs := rfl
@[simp] theorem newTok_loans (m : Mem) k aid lo hi : (Sem.newTok m k aid lo hi).1.loans = m.loans := rfl
@[simp] theorem newTok_nextA (m : Mem) k aid lo hi : (Sem.newTok m k aid lo hi).1.nextA = m.nextA := rfl
@[simp] theorem newTok_nextL (m : Mem) k aid lo hi : (Sem.newTok m k aid lo hi).1.nextL = m.nextL := rfl
@[simp] theorem newTok_nextT (m : Mem) k aid lo hi : (Sem.newTok m k aid lo hi).1.nextT = m.nextT + 1 := rfl
@[simp] theorem newTok_snd (m : Mem) k aid lo hi : (Sem.newTok m k aid lo hi).2 = m.nextT := rfl

theorem newTok_old {m : Mem} {k aid lo hi i} (h : i ≠ m.nextT) : (Sem.newTok m k aid lo hi).1.toks i = m.toks i := by
  rw [newTok_toks]; simp [h]

theorem newTok_new (m : Mem) (k : TK) (aid lo hi : Nat) :
    (Sem.newTok m k aid lo hi).1.toks m.nextT = some { kind := k, aid, lo, hi, alive := true } := by
  rw [newTok_toks]; simp

/-- A new token on an allocation that is not frame storage; a new owner or
`AllocationToken` on a live allocation that no live one names. -/
theorem TokBase.newTok {K : List Nat} {m : Mem} (h : TokBase K m) {k : TK} {aid lo hi : Nat}
    (ha : aid < m.nextA) (hK : aid ∉ K)
    (hw : Whole k → isLive m aid = true ∧
      ∀ i r, m.toks i = some r → r.alive = true → Whole r.kind → r.aid ≠ aid) :
    TokBase K (Sem.newTok m k aid lo hi).1 where
  homes := by
    intro a hK' al hal w hw'
    obtain ⟨hnd, hall⟩ := h.homes a hK' al hal w hw'
    refine ⟨hnd, fun i hi => ?_⟩
    obtain ⟨r, hr, hh⟩ := hall i hi
    have : i ≠ m.nextT := fun he => by rw [h.fresh i (by omega)] at hr; cases hr
    exact ⟨r, by rw [newTok_old this]; exact hr, hh⟩
  fresh := by
    intro i hi
    simp only [newTok_nextT] at hi
    rw [newTok_old (by omega)]; exact h.fresh i (by omega)
  aid := by
    intro i r h1 h2
    by_cases hi : i = m.nextT
    · subst hi; rw [newTok_new] at h1; cases h1; exact ⟨ha, hK⟩
    · rw [newTok_old hi] at h1; exact h.aid i r h1 h2
  live := by
    intro i r h1 h2 h3
    by_cases hi : i = m.nextT
    · subst hi; rw [newTok_new] at h1; cases h1; exact (hw h3).1
    · rw [newTok_old hi] at h1; exact h.live i r h1 h2 h3
  uniq := by
    intro i j r1 r2 h1 h2 a1 a2 w1 w2 hd
    by_cases hi : i = m.nextT <;> by_cases hj : j = m.nextT
    · rw [hi, hj]
    · subst hi; rw [newTok_new] at h1; cases h1
      rw [newTok_old hj] at h2
      exact absurd hd.symm ((hw w1).2 j r2 h2 a2 w2)
    · subst hj; rw [newTok_new] at h2; cases h2
      rw [newTok_old hi] at h1
      exact absurd hd ((hw w2).2 i r1 h1 a1 w1)
    · rw [newTok_old hi] at h1; rw [newTok_old hj] at h2
      exact h.uniq i j r1 r2 h1 h2 a1 a2 w1 w2 hd

theorem freeAlloc_allocs (m : Mem) (aid b : Nat) :
    (Sem.freeAlloc m aid).allocs b = if b = aid then (m.allocs b).map fun a => { a with live := false } else m.allocs b := rfl

@[simp] theorem freeAlloc_toks (m : Mem) aid : (Sem.freeAlloc m aid).toks = m.toks := rfl
@[simp] theorem freeAlloc_loans (m : Mem) aid : (Sem.freeAlloc m aid).loans = m.loans := rfl
@[simp] theorem freeAlloc_nextA (m : Mem) aid : (Sem.freeAlloc m aid).nextA = m.nextA := rfl
@[simp] theorem freeAlloc_nextL (m : Mem) aid : (Sem.freeAlloc m aid).nextL = m.nextL := rfl
@[simp] theorem freeAlloc_nextT (m : Mem) aid : (Sem.freeAlloc m aid).nextT = m.nextT := rfl

/-- Freeing an allocation that is not frame storage and that no live owner or
`AllocationToken` names. -/
theorem TokBase.freeAlloc {K : List Nat} {m : Mem} (h : TokBase K m) {aid : Nat} (hK : aid ∉ K)
    (hw : ∀ i r, m.toks i = some r → r.alive = true → Whole r.kind → r.aid ≠ aid) :
    TokBase K (Sem.freeAlloc m aid) where
  homes := by
    intro a hK' al hal
    rw [freeAlloc_allocs] at hal
    have : a ≠ aid := fun he => by
      subst he
      rcases hK' with hK' | hl
      · exact hK hK'
      · simp only [isLive, freeAlloc_allocs, ite_true] at hl
        cases hm : m.allocs a <;> simp [hm] at hl
    simp only [this, ite_false] at hal
    exact h.homes a (hK'.of_live fun hl => by simpa [isLive, freeAlloc_allocs, this] using hl) al hal
  fresh := h.fresh
  aid := h.aid
  live := by
    intro i r h1 h2 h3
    have hl := h.live i r h1 h2 h3
    simp only [isLive, freeAlloc_allocs, hw i r h1 h2 h3, ite_false] at hl ⊢
    exact hl
  uniq := h.uniq

theorem newAlloc_allocs (m : Mem) (cells : List Val) (b : Nat) :
    (Sem.newAlloc m cells).1.allocs b = if b = m.nextA then some { live := true, cells } else m.allocs b := by
  simp [newAlloc, upd]

@[simp] theorem newAlloc_toks (m : Mem) cells : (Sem.newAlloc m cells).1.toks = m.toks := rfl
@[simp] theorem newAlloc_loans (m : Mem) cells : (Sem.newAlloc m cells).1.loans = m.loans := rfl
@[simp] theorem newAlloc_nextA (m : Mem) cells : (Sem.newAlloc m cells).1.nextA = m.nextA + 1 := rfl
@[simp] theorem newAlloc_nextL (m : Mem) cells : (Sem.newAlloc m cells).1.nextL = m.nextL := rfl
@[simp] theorem newAlloc_nextT (m : Mem) cells : (Sem.newAlloc m cells).1.nextT = m.nextT := rfl
@[simp] theorem newAlloc_snd (m : Mem) cells : (Sem.newAlloc m cells).2 = m.nextA := rfl

theorem TokBase.newAlloc {K : List Nat} {m : Mem} (h : TokBase K m) (hlt : ∀ b ∈ K, b < m.nextA)
    {cells : List Val} (hcs : Plain cells) : TokBase K (Sem.newAlloc m cells).1 where
  homes := by
    intro a hK al hal
    rw [newAlloc_allocs] at hal
    by_cases this : a = m.nextA
    · simp only [this, ite_true, Option.some.injEq] at hal; subst hal
      intro w hw
      rcases hcs w hw with rfl | ⟨n, rfl⟩ <;> exact HomeOK_nil rfl
    simp only [this, ite_false] at hal
    exact h.homes a (hK.of_live fun hl => by simpa [isLive, newAlloc_allocs, this] using hl) al hal
  fresh := h.fresh
  aid := by
    intro i r h1 h2
    obtain ⟨ha, hn⟩ := h.aid i r h1 h2
    exact ⟨by simp only [newAlloc_nextA]; omega, hn⟩
  live := by
    intro i r h1 h2 h3
    have hl := h.live i r h1 h2 h3
    have : r.aid ≠ m.nextA := by have := (h.aid i r h1 h2).1; omega
    simp only [isLive, newAlloc_allocs, this, ite_false] at hl ⊢
    exact hl
  uniq := h.uniq

/-! A step of the token operations, seen from the frames. -/

/-- Token `t` sits in a cell of frame storage. -/
def InStore (K : List Nat) (m : Mem) (t : Nat) : Prop :=
  ∃ aid ∈ K, ∃ al, m.allocs aid = some al ∧ ∃ v ∈ al.cells, t ∈ v.toks

theorem InStore.incells {K : List Nat} {m : Mem} {t : Nat} (h : InStore K m t) : InCells K m t := by
  obtain ⟨aid, hK, h⟩ := h; exact ⟨aid, Or.inl hK, h⟩

/-- A step that changes no loan and no cell of `K`, no token held in a cell of `K`, and puts no
token in a cell. -/
structure TokStep (K : List Nat) (m m' : Mem) : Prop where
  loans : m'.loans = m.loans
  nextL : m'.nextL = m.nextL
  nextA : m.nextA ≤ m'.nextA
  allocs : ∀ aid ∈ K, m'.allocs aid = m.allocs aid
  fresh : (∀ aid, m.nextA ≤ aid → m.allocs aid = none) → ∀ aid, m'.nextA ≤ aid → m'.allocs aid = none
  toks : ∀ t, InStore K m t → m'.toks t = m.toks t
  gain : ∀ t, InCells K m' t → InCells K m t
  nextT : m.nextT ≤ m'.nextT
  some : ∀ t r, m'.toks t = some r → t < m.nextT → ∃ r0, m.toks t = some r0
  /-- No cell gains a reference. -/
  refs : ∀ pos p, RefAt m' pos p → RefAt m pos p
  /-- The allocations below `nextA` keep their cells, and none comes back to life. -/
  cells : ∀ b : Addr, b.aid < m.nextA → cellAt m' b = cellAt m b
  live : ∀ b, b < m.nextA → isLive m' b = true → isLive m b = true

theorem TokStep.refl (K : List Nat) (m : Mem) : TokStep K m m :=
  ⟨rfl, rfl, Nat.le_refl _, fun _ _ => rfl, id, fun _ _ => rfl, fun _ h => h, Nat.le_refl _, fun _ r h _ => ⟨r, h⟩, fun _ _ h => h,
   fun _ _ => rfl, fun _ _ h => h⟩

theorem TokStep.instore {K : List Nat} {m m' : Mem} (h : TokStep K m m') {t : Nat} :
    InStore K m' t ↔ InStore K m t := by
  constructor
  · rintro ⟨aid, hK, al, hal, w, hw, ht⟩; exact ⟨aid, hK, al, by rw [← h.allocs aid hK]; exact hal, w, hw, ht⟩
  · rintro ⟨aid, hK, al, hal, w, hw, ht⟩; exact ⟨aid, hK, al, by rw [h.allocs aid hK]; exact hal, w, hw, ht⟩

theorem TokStep.trans {K : List Nat} {a b c : Mem} (h1 : TokStep K a b) (h2 : TokStep K b c) : TokStep K a c where
  loans := h2.loans.trans h1.loans
  nextL := h2.nextL.trans h1.nextL
  nextA := Nat.le_trans h1.nextA h2.nextA
  allocs := fun aid hK => (h2.allocs aid hK).trans (h1.allocs aid hK)
  fresh := fun hf => h2.fresh (h1.fresh hf)
  toks := fun t ht => (h2.toks t (h1.instore.mpr ht)).trans (h1.toks t ht)
  gain := fun t ht => h1.gain t (h2.gain t ht)
  nextT := Nat.le_trans h1.nextT h2.nextT
  some := fun t r h ht => by
    obtain ⟨r1, h1'⟩ := h2.some t r h (Nat.lt_of_lt_of_le ht h1.nextT)
    exact h1.some t r1 h1' ht
  refs := fun pos p h => h1.refs pos p (h2.refs pos p h)
  cells := fun b hb => (h2.cells b (Nat.lt_of_lt_of_le hb h1.nextA)).trans (h1.cells b hb)
  live := fun b hb h => h1.live b hb (h2.live b (Nat.lt_of_lt_of_le hb h1.nextA) h)

theorem TokStep.killTok {K : List Nat} {m : Mem} {t : Nat} (ht : ¬ InCells K m t) : TokStep K m (Sem.killTok m t) :=
  ⟨rfl, rfl, Nat.le_refl _, fun _ _ => rfl, id,
   fun i hi => killTok_other (fun he => ht (he ▸ hi.incells)), fun _ h => h, Nat.le_refl _,
   fun i r h _ => by obtain ⟨r0, h0, -⟩ := killTok_some h; exact ⟨r0, h0⟩,
   fun _ _ h => (RefAt.loans_congr rfl).mp h, fun _ _ => rfl, fun _ _ h => h⟩

theorem TokStep.newTok {K : List Nat} {m : Mem} (h : TokBase K m) (k : TK) (aid lo hi : Nat) :
    TokStep K m (Sem.newTok m k aid lo hi).1 :=
  ⟨rfl, rfl, Nat.le_refl _, fun _ _ => rfl, id,
   fun i ⟨a, hK, al, hal, w, hw, hi⟩ => by
     obtain ⟨r, hr, -⟩ := (h.homes a (Or.inl hK) al hal w hw).2 i hi
     have : i ≠ m.nextT := fun he => by rw [h.fresh i (by omega)] at hr; cases hr
     exact newTok_old this,
   fun _ h => h, by simp, fun i r h' hi => ⟨r, by rw [newTok_old (by omega)] at h'; exact h'⟩,
   fun _ _ h => (RefAt.loans_congr rfl).mp h, fun _ _ => rfl, fun _ _ h => h⟩

theorem TokStep.freeAlloc {K : List Nat} {m : Mem} {aid : Nat} (hK : aid ∉ K) : TokStep K m (Sem.freeAlloc m aid) :=
  ⟨rfl, rfl, Nat.le_refl _,
   fun a ha => by rw [freeAlloc_allocs]; simp [show a ≠ aid from fun he => hK (he ▸ ha)],
   fun hf b hb => by rw [freeAlloc_allocs]; split <;> simp [hf b hb],
   fun _ _ => rfl, fun t ⟨a, ha, al, hal, w, hw, ht⟩ => by
     have hne : a ≠ aid := fun he => by
       subst he
       rcases ha with ha | hl
       · exact hK ha
       · simp only [isLive, freeAlloc_allocs, ite_true] at hl
         cases hm : m.allocs a <;> simp [hm] at hl
     rw [freeAlloc_allocs] at hal; simp only [hne, ite_false] at hal
     exact ⟨a, ha.of_live fun hl => by simpa [isLive, freeAlloc_allocs, hne] using hl, al, hal, w, hw, ht⟩,
   Nat.le_refl _, fun _ r h _ => ⟨r, h⟩, fun _ _ h => RefAt_freeAlloc h,
   fun b _ => by
     by_cases hb : b.aid = aid
     · simp only [cellAt, freeAlloc_allocs, hb, ite_true]; cases m.allocs aid <;> simp
     · simp [cellAt, freeAlloc_allocs, hb],
   fun b _ h => by
     by_cases hb : b = aid
     · subst hb; simp only [isLive, freeAlloc_allocs, ite_true] at h; cases hm : m.allocs b <;> simp [hm] at h
     · simpa [isLive, freeAlloc_allocs, hb] using h⟩

theorem Plain.uninits (n : Nat) : Plain (List.replicate n .uninit) :=
  fun _ hv => Or.inl (List.eq_of_mem_replicate hv)

theorem RefAt_newAlloc_plain {m : Mem} {cs : List Val} (hcs : Plain cs) {pos p}
    (h : RefAt (Sem.newAlloc m cs).1 pos p) : RefAt m pos p := by
  obtain ⟨hl, a, hc⟩ := h
  by_cases he : pos.aid = m.nextA
  · exfalso
    simp only [cellAt, Sem.newAlloc, he, upd_same, Option.bind_eq_bind, Option.bind_some] at hc
    cases hi : cs[pos.idx]? with
    | none => rw [hi] at hc; simp at hc
    | some w =>
      rw [hi] at hc
      rcases hcs w (List.mem_of_getElem? hi) with rfl | ⟨n, rfl⟩ <;>
        cases hf : pos.fld <;> simp [hf] at hc
  · refine ⟨?_, a, ?_⟩
    · simpa [isLive, Sem.newAlloc, upd_other _ _ he] using hl
    · simpa [cellAt, Sem.newAlloc, upd_other _ _ he] using hc

theorem TokStep.newAlloc {K : List Nat} {m : Mem} (hlt : ∀ b ∈ K, b < m.nextA) {cs : List Val}
    (hcs : Plain cs) : TokStep K m (Sem.newAlloc m cs).1 :=
  ⟨rfl, rfl, by simp, fun a ha => by rw [newAlloc_allocs]; simp [show a ≠ m.nextA by have := hlt a ha; omega],
   fun hf b hb => by
     simp only [newAlloc_nextA] at hb
     rw [newAlloc_allocs]; simp [show b ≠ m.nextA by omega, hf b (by omega)],
   fun _ _ => rfl, fun t ⟨a, ha, al, hal, w, hw, ht⟩ => by
     rw [newAlloc_allocs] at hal
     by_cases hne : a = m.nextA
     · simp only [hne, ite_true, Option.some.injEq] at hal; subst hal
       rcases hcs w hw with rfl | ⟨n, rfl⟩ <;> simp [Val.toks] at ht
     · simp only [hne, ite_false] at hal
       exact ⟨a, ha.of_live fun hl => by simpa [isLive, newAlloc_allocs, hne] using hl, al, hal, w, hw, ht⟩,
   Nat.le_refl _, fun _ r h _ => ⟨r, h⟩, fun _ _ h => RefAt_newAlloc_plain hcs h,
   fun b hb => by simp [cellAt, newAlloc_allocs, show b.aid ≠ m.nextA by omega],
   fun b hb h => by simpa [isLive, newAlloc_allocs, show b ≠ m.nextA by omega] using h⟩

/-! The operations. -/

/-- An argument of a token operation: a leaf of the parameter's base type, its token live. -/
def ArgOK (tk : Toks) : Ty → Val → Prop
  | .leaf (.base b), v => ∃ lv, v = .lf lv ∧ BaseVal tk b lv
  | _, _ => False

theorem getTok_ok {m : Mem} {t : Nat} {k : TK} {r : TokR} (h : m.toks t = some r) (ha : r.alive = true)
    (hk : r.kind = k) : getTok m t k = .ok r := by
  simp [getTok, h, ha, hk]

section
variable {env : Env} {fr : Frame} {ext : Ext}

theorem ValOK_record {m S} {a : Nat} {fields : List Leaf} {lvs : List LV}
    (hA : adtFieldsAre env.adts a fields = true)
    (hall : All2 (fun (f : Leaf) lv => ∃ bb, f = .base bb ∧ BaseVal m.toks bb lv) fields lvs) :
    ValOK env fr ext m S (.adt a []) (.con 0 lvs) := by
  simp only [adtFieldsAre] at hA
  split at hA
  · rename_i d hd
    simp only [beq_iff_eq] at hA
    cases hv : d.variants with
    | nil => rw [hv] at hA; simp at hA
    | cons vr rest =>
      rw [hv] at hA
      simp only [List.map_cons, List.cons.injEq, List.map_eq_nil_iff] at hA
      obtain ⟨hf, -⟩ := hA
      obtain ⟨hlen, hget⟩ := All2_iff.mp hall
      refine ⟨0, lvs, d, vr, hd, by simp [hv], rfl, by rw [hf, hlen], fun i h1 h2 => ?_⟩
      have hi : i < fields.length := by rw [← hf]; exact h1
      obtain ⟨bb, hbb, hbv⟩ := hget i hi
      have : vr.fields[i] = .base bb := by simp only [hf]; exact hbb
      rw [this]; exact hbv
  · simp at hA

theorem ValOK_tok {m S} {b : Base} {t : Nat} (h : BaseVal m.toks b (.tok t)) :
    ValOK env fr ext m S (tBase b) (.lf (.tok t)) := ⟨_, rfl, h⟩

end

theorem All2_one {α β} {R : α → β → Prop} {a : α} {vs : List β} (h : All2 R [a] vs) :
    ∃ v, vs = [v] ∧ R a v := by
  cases h with
  | cons h1 h2 => cases h2 with
    | nil => exact ⟨_, rfl, h1⟩

theorem All2_two {α β} {R : α → β → Prop} {a b : α} {vs : List β} (h : All2 R [a, b] vs) :
    ∃ v w, vs = [v, w] ∧ R a v ∧ R b w := by
  cases h with
  | cons h1 h2 => cases h2 with
    | cons h3 h4 => cases h4 with
      | nil => exact ⟨_, _, rfl, h1, h3⟩

theorem All2_three {α β} {R : α → β → Prop} {a b c : α} {vs : List β} (h : All2 R [a, b, c] vs) :
    ∃ u v w, vs = [u, v, w] ∧ R a u ∧ R b v ∧ R c w := by
  cases h with
  | cons h1 h2 => cases h2 with
    | cons h3 h4 => cases h4 with
      | cons h5 h6 => cases h6 with
        | nil => exact ⟨_, _, _, rfl, h1, h3, h5⟩

theorem TokBase.notin_fresh {K : List Nat} {m : Mem} (h : TokBase K m) {t : Nat} (ht : m.nextT ≤ t) :
    ¬ InCells K m t := by
  rintro ⟨aid, hK, al, hal, w, hw, htw⟩
  obtain ⟨r, hr, -⟩ := (h.homes aid hK al hal w hw).2 t htw
  rw [h.fresh t ht] at hr; cases hr

/-- No live owner or `AllocationToken` names `aid`. -/
def NoWhole (m : Mem) (aid : Nat) : Prop :=
  ∀ i r, m.toks i = some r → r.alive = true → Whole r.kind → r.aid ≠ aid

theorem NoWhole.killTok {m : Mem} {aid : Nat} (h : NoWhole m aid) (t : Nat) : NoWhole (Sem.killTok m t) aid := by
  intro i r' h1 h2 h3
  obtain ⟨r, hr, hk, ha, -, hal⟩ := killTok_some h1
  rw [ha]; rw [hk] at h3; exact h i r hr (hal h2).1 h3

theorem NoWhole.newTok {m : Mem} {aid : Nat} (h : NoWhole m aid) {k : TK} (hk : ¬ Whole k) (a lo hi : Nat) :
    NoWhole (Sem.newTok m k a lo hi).1 aid := by
  intro i r h1 h2 h3
  by_cases hi : i = m.nextT
  · subst hi; rw [newTok_new] at h1; cases h1; exact absurd h3 hk
  · rw [newTok_old hi] at h1; exact h i r h1 h2 h3

theorem not_whole_range : ¬ Whole .range := by simp [Whole]
theorem not_whole_pt : ¬ Whole .pt := by simp [Whole]
theorem part_range : Part .range := Or.inr rfl
theorem part_pt : Part .pt := Or.inl rfl
theorem Part.not_whole {k : TK} (h : Part k) : ¬ Whole k := by
  rcases h with rfl | rfl <;> simp [Whole]

theorem isLive_killTok (m : Mem) (t a : Nat) : isLive (Sem.killTok m t) a = isLive m a := rfl
theorem isLive_newTok (m : Mem) k aid lo hi a : isLive (Sem.newTok m k aid lo hi).1 a = isLive m a := rfl

/-! The frames across a token step. -/

/-- A value without references points at nothing. -/
theorem TgtOK.of_nil {m S} {ty : Ty} {v : Val} (h : v.loans = []) : TgtOK env fr ext m S ty v :=
  fun _ _ _ _ _ hrl => absurd (RefLeaf_loans hrl) (by simp [h])

theorem FInv.tokStep {env ext L st fr} {K : List Nat} {m m' : Mem} (hF : FInv env ext L st fr m)
    (h : TokStep K m m') (hK : ∀ a ∈ fr.la, a ∈ K) : FInv env ext L st fr m' where
  mem := by
    have hm := hF.mem
    have ha : ∀ x (hx : x < fr.la.length), m'.allocs fr.la[x] = m.allocs fr.la[x] :=
      fun x hx => h.allocs _ (hK _ (List.getElem_mem hx))
    refine ⟨hm.la_len, hm.la_nodup, fun x hx => by rw [ha x hx]; exact hm.la_alloc x hx,
      fun x hx => Nat.lt_of_lt_of_le (hm.la_lt x hx) h.nextA, h.fresh hm.allocs_fresh,
      fun l hl => by rw [h.loans]; exact hm.loans_fresh l (h.nextL ▸ hl),
      hm.loans.congr h.loans h.nextA, hm.haid.congr h.loans, ?_⟩
    intro l r hr hact hroot z hz hza
    rw [h.loans] at hr
    obtain ⟨pi, pt, v, h1, h2, h3, h5, h6⟩ := hm.targets l r hr hact hroot z hz hza
    refine ⟨pi, pt, v, h1, h2, h3, ?_, h6⟩
    rw [← h5]; simp only [cellAt, hza, ha z hz]
  wf := hF.wf
  held := by
    intro x hx hxl hy
    obtain ⟨v, hv, hok⟩ := hF.held x hx hxl hy
    have hx' : x < fr.la.length := by rw [hF.mem.la_len]; exact hx
    have hc : cellAt m' (fr.addr x none) = cellAt m (fr.addr x none) := by
      simp only [cellAt, Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx',
        Option.getD_some, h.allocs _ (hK _ (List.getElem_mem hx'))]
    refine ⟨v, by rw [hc]; exact hv, ?_⟩
    have hin : ∀ i ∈ v.toks, InStore K m i := by
      intro i hi
      obtain ⟨w, hw⟩ := hF.mem.la_alloc x hx'
      refine ⟨fr.la[x], hK _ (List.getElem_mem hx'), _, hw, v, ?_, hi⟩
      have : cellAt m (fr.addr x none) = some w := by
        simp only [cellAt, Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx',
          Option.getD_some, hw]; rfl
      rw [hv] at this; cases this; simp
    exact ValOK_tokmap h.loans (fun pos p _ hr => h.refs pos p hr)
      (fun i hi r hr ha => ⟨r, by rw [h.toks i (hin i hi)]; exact hr, ha, rfl⟩) hok
  tgt := by
    intro x hx hxl hy v hv b as a l r hrl hlr hact hra
    have hx' : x < fr.la.length := by rw [hF.mem.la_len]; exact hx
    have hc : cellAt m' (fr.addr x none) = cellAt m (fr.addr x none) := by
      simp only [cellAt, Frame.addr, List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hx',
        Option.getD_some, h.allocs _ (hK _ (List.getElem_mem hx'))]
    rw [hc] at hv
    rw [h.loans] at hlr
    exact DeepOK.move h.loans (fun l _ => NoNew.of_pos (fun pos p _ hr => h.refs pos p hr) l)
      (fun l r hr _ _ => h.cells _ (hF.mem.global.aid_lt l r hr))
      (h.cells _ (by rw [← hra]; exact hF.mem.global.aid_lt l r hlr)) (hF.tgt x hx hxl hy v hv b as a l r hrl hlr hact hra)

theorem RefInv.tokStep {K : List Nat} {m m' : Mem} (hr : RefInv m) (h : TokStep K m m') : RefInv m' where
  ex := fun pos l hp => by rw [h.loans]; exact hr.ex pos l (h.refs pos l hp)
  uniq := fun pos pos' l h1 h2 hm => hr.uniq pos pos' l (h.refs pos l h1) (h.refs pos' l h2)
    (by unfold MutL at hm ⊢; rw [h.loans] at hm; exact hm)
  heap := fun pos p hp hm hk => hr.heap pos p (h.refs pos p hp)
    (by unfold MutL at hm ⊢; rw [h.loans] at hm; exact hm) (hk.congr h.loans)

theorem InStore_of_cellAt {K : List Nat} {m : Mem} {b : Addr} {t : Nat} (hK : b.aid ∈ K)
    (hc : cellAt m b = some (.lf (.tok t))) : InStore K m t := by
  simp only [cellAt, Option.bind_eq_bind] at hc
  cases hal : m.allocs b.aid with
  | none => simp [hal] at hc
  | some al =>
    cases hv : al.cells[b.idx]? with
    | none => simp [hal, hv] at hc
    | some v =>
      refine ⟨b.aid, hK, al, hal, v, List.mem_of_getElem? hv, ?_⟩
      cases hf : b.fld with
      | none => simp [hal, hv, hf] at hc; subst hc; simp [Val.toks]
      | some i =>
        cases v with
        | con tg fs =>
          simp [hal, hv, hf] at hc
          simp only [Val.toks, List.mem_filterMap]
          exact ⟨_, List.mem_of_getElem? hc, rfl⟩
        | _ => simp [hal, hv, hf] at hc

/-- A token step keeps the heap edges' facts: the parent's cell is frame storage, so its token
is not in flight. -/
theorem HeapInv.tokStep {K : List Nat} {m m' : Mem} (h : HeapInv m) (hs : TokStep K m m')
    (hc : HeapCells K m) (ht : LoanTree m) : HeapInv m' := by
  intro d rd p rp h1 h2 h3 hw hv hl
  rw [hs.loans] at h1 h3
  have hv' : validLoan m d = true := by rw [← validLoan_congr hs.loans]; exact hv
  have hpa := ht.aid_lt p rp h3
  have hda := ht.aid_lt d rd h1
  have hl0 := hs.live _ hpa hl
  obtain ⟨t, tr, c1, c2, c3, c4, n, c5⟩ := h d rd p rp h1 h2 h3 hw hv' hl0
  have hin := InStore_of_cellAt (hc.tok_in hl0 c1 ⟨tr, c2, by rcases c3 with h | ⟨h, -⟩ <;> rw [h] <;> simp⟩) c1
  refine ⟨t, tr, by rw [hs.cells _ hpa]; exact c1, by unfold Live; rw [hs.toks t hin]; exact c2, c3, c4, n,
    by rw [hs.cells _ hda]; exact c5⟩

theorem Inv.tokStep {env ext stk L st fr} {m m' : Mem} (hI : Inv env ext stk L st fr m)
    (h : TokStep (allLa fr stk) m m') (ht : TokInv (allLa fr stk) m') : Inv env ext stk L st fr m' := by
  have hc : ∀ F ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), ∀ x, x < F.env.N → x ∈ F.live →
      (getH F.st x).init = .yes → cellAt m' (F.fr.addr x none) = cellAt m (F.fr.addr x none) := by
    intro F hF x hx _ _
    have hmF : F.fr.la.length = F.env.N ∧ ∀ i (hi : i < F.fr.la.length), F.fr.la[i] < m.nextA := by
      rcases List.mem_cons.mp hF with rfl | hF
      · exact ⟨hI.mem.la_len, hI.mem.la_lt⟩
      · exact ⟨(hI.outer F hF).mem.la_len, (hI.outer F hF).mem.la_lt⟩
    have hx' : x < F.fr.la.length := by rw [hmF.1]; exact hx
    exact h.cells _ (by rw [addr_aid hx']; exact hmF.2 x hx')
  have hact : ActLE m' m := by rw [ActLE, h.loans]; exact ActLE.refl m
  exact Inv.mk (hI.toFInv.tokStep h fun a ha => List.mem_append_left _ ha)
    (fun F hF => (hI.outer F hF).tokStep h fun a ha =>
      List.mem_append_right _ (mem_keepLa.mpr ⟨F, hF, ha⟩))
    hI.las hI.ground hI.sground hI.adts ht (hI.refs.tokStep h) (hI.hinv.tokStep h hI.tok.heap hI.mem.loans)
    (hI.w.step (FramesLE.refl _) hact hc)
    (hI.b.step (FramesLE.refl _) hact (fun l _ _ => chainOf_congr h.loans l) hc) hI.outl

/-! The operations, one at a time. -/

/-- A result of the operation's result type, in any function of a program whose first
declarations are the token operations' records. -/
def ResOK (tk : Toks) (t : Ty) (v : Val) : Prop :=
  ∀ (env : Env) fr ext (m : Mem) S, m.toks = tk → builtinAdtsOK env.adts = true → ValOK env fr ext m S t v

def BPost (K : List Nat) (m : Mem) (t : Ty) (r : Mem × Val) : Prop :=
  TokStep K m r.1 ∧ TokInv K r.1 ∧ Flight K r.1 r.2.toks ∧ ResOK r.1.toks t r.2

theorem Flight.fresh {K : List Nat} {m m' : Mem} (h : TokInv K m) (hs : TokStep K m m') {ts : List Nat}
    (hnd : ts.Nodup) (hge : ∀ t ∈ ts, m.nextT ≤ t) : Flight K m' ts :=
  ⟨hnd, fun t ht hc => h.notin_fresh (hge t ht) (hs.gain t hc)⟩

theorem TokBase.newPart {K : List Nat} {m : Mem} (h : TokBase K m) {k : TK} (hk : ¬ Whole k) {aid : Nat}
    (ha : aid < m.nextA) (hK : aid ∉ K) (lo hi : Nat) : TokBase K (Sem.newTok m k aid lo hi).1 :=
  h.newTok ha hK fun w => absurd w hk

theorem ResOK.int {tk : Toks} (n : Int) : ResOK tk tInt (.lf (.int n)) :=
  fun _ _ _ _ _ _ _ => ⟨_, rfl, n, rfl⟩

theorem ResOK.tok {tk : Toks} {b : Base} {t : Nat} (h : BaseVal tk b (.tok t)) : ResOK tk (tBase b) (.lf (.tok t)) :=
  fun _ _ _ _ _ ht _ => ValOK_tok (ht ▸ h)

theorem ResOK.record {tk : Toks} {a : Nat} {fields : List Leaf} {lvs : List LV}
    (hA : ∀ adts, builtinAdtsOK adts = true → adtFieldsAre adts a fields = true)
    (hall : All2 (fun (f : Leaf) lv => ∃ bb, f = .base bb ∧ BaseVal tk bb lv) fields lvs) :
    ResOK tk (.adt a []) (.con 0 lvs) :=
  fun env _ _ _ _ ht hb => ValOK_record (hA _ hb) (ht ▸ hall)

theorem tokVal_of {tk : Toks} {k : TK} {t : Nat} {r : TokR} (h : tk t = some r) (ha : r.alive = true)
    (hk : r.kind = k) : TokVal tk k (.tok t) := ⟨t, r, rfl, h, ha, hk⟩

theorem tokVal_new (m : Mem) (k : TK) (aid lo hi : Nat) :
    TokVal (Sem.newTok m k aid lo hi).1.toks k (.tok (Sem.newTok m k aid lo hi).2) :=
  tokVal_of (newTok_new m k aid lo hi) rfl rfl

theorem TokVal.newTok {m : Mem} {k k' : TK} {t : Nat} (h : TokVal m.toks k (.tok t)) (ht : t < m.nextT)
    (aid lo hi : Nat) : TokVal (Sem.newTok m k' aid lo hi).1.toks k (.tok t) := by
  obtain ⟨_, r, he, h1, h2, h3⟩ := h
  cases he
  exact tokVal_of (by rw [newTok_old (by omega)]; exact h1) h2 h3

theorem whole_owner : Whole .owner := Or.inl rfl
theorem whole_atok : Whole .atok := Or.inr rfl
theorem not_whole_range' : ¬ Whole .range := by simp [Whole]

/-! The parts' intervals. -/

theorem live_killTok {m : Mem} {t i : Nat} {r : TokR} (h : Live (Sem.killTok m t).toks i r) :
    Live m.toks i r ∧ i ≠ t := by
  obtain ⟨h1, h2⟩ := h
  by_cases hi : i = t
  · subst hi; rw [killTok_toks] at h1
    cases hm : m.toks i with
    | none => simp [hm] at h1
    | some r0 => simp [hm] at h1; subst h1; simp at h2
  · rw [killTok_other hi] at h1; exact ⟨⟨h1, h2⟩, hi⟩

theorem live_killTok' {m : Mem} {t i : Nat} {r : TokR} (h : Live m.toks i r) (hi : i ≠ t) :
    Live (Sem.killTok m t).toks i r := by
  unfold Live; rw [killTok_other hi]; exact h

theorem live_newTok {m : Mem} {k : TK} {aid lo hi i : Nat} {r : TokR}
    (h : Live (Sem.newTok m k aid lo hi).1.toks i r) :
    (i = m.nextT ∧ r = { kind := k, aid, lo, hi, alive := true }) ∨ (Live m.toks i r ∧ i ≠ m.nextT) := by
  obtain ⟨h1, h2⟩ := h
  by_cases hin : i = m.nextT
  · subst hin; rw [newTok_new] at h1; cases h1; exact Or.inl ⟨rfl, rfl⟩
  · rw [newTok_old hin] at h1; exact Or.inr ⟨⟨h1, h2⟩, hin⟩

theorem live_newTok' {m : Mem} {k : TK} {aid lo hi i : Nat} {r : TokR} (h : Live m.toks i r)
    (hin : i ≠ m.nextT) : Live (Sem.newTok m k aid lo hi).1.toks i r := by
  unfold Live; rw [newTok_old hin]; exact h

theorem TokBase.live_lt {K : List Nat} {m : Mem} (h : TokBase K m) {i : Nat} {r : TokR}
    (hl : Live m.toks i r) : i ≠ m.nextT := fun he => by
  have := hl.1; rw [he, h.fresh _ (Nat.le_refl _)] at this; cases this

theorem killTok_comm (m : Mem) {a b : Nat} (hab : a ≠ b) :
    Sem.killTok (Sem.killTok m a) b = Sem.killTok (Sem.killTok m b) a := by
  cases m
  simp only [Sem.killTok, Mem.mk.injEq, true_and, and_true]
  funext i
  by_cases ha : i = a
  · subst ha; simp [hab]
  · by_cases hb : i = b
    · subst hb; simp [ha]
    · simp [ha, hb]

/-- Killing a token that is no owner or `AllocationToken` keeps the intervals. -/
theorem Ivl.killOther {m : Mem} (h : Ivl m.toks) {t : Nat} (hw : ∀ r, m.toks t = some r → ¬ Whole r.kind) :
    Ivl (Sem.killTok m t).toks where
  le := fun i r hl hw' => h.le i r (live_killTok hl).1 hw'
  disj := fun i j r r' h1 h2 => h.disj i j r r' (live_killTok h1).1 (live_killTok h2).1
  pt := fun i r hl hk => h.pt i r (live_killTok hl).1 hk
  cover := by
    intro i r hl hw' hlt
    obtain ⟨w, rw, hlw, hk, ha, hh⟩ := h.cover i r (live_killTok hl).1 hw' hlt
    have : w ≠ t := fun he => hw rw (he ▸ hlw.1) (by rw [hk]; exact whole_atok)
    exact ⟨w, rw, live_killTok' hlw this, hk, ha, hh⟩

theorem Ivl.killPart {m : Mem} (h : Ivl m.toks) {t : Nat} (hw : ∀ r, m.toks t = some r → Part r.kind) :
    Ivl (Sem.killTok m t).toks := h.killOther fun r e => (hw r e).not_whole

/-- Killing an owner or `AllocationToken` whose allocation has no nonempty part. -/
theorem Ivl.killWhole {m : Mem} (h : Ivl m.toks) {t : Nat} {r0 : TokR} (ht : m.toks t = some r0)
    (hno : ∀ i r, Live m.toks i r → Part r.kind → r.aid = r0.aid → r.hi ≤ r.lo) :
    Ivl (Sem.killTok m t).toks where
  le := fun i r hl hw' => h.le i r (live_killTok hl).1 hw'
  disj := fun i j r r' h1 h2 => h.disj i j r r' (live_killTok h1).1 (live_killTok h2).1
  pt := fun i r hl hk => h.pt i r (live_killTok hl).1 hk
  cover := by
    intro i r hl hw' hlt
    have hl0 := (live_killTok hl).1
    obtain ⟨w, rw, hlw, hk, ha, hh⟩ := h.cover i r hl0 hw' hlt
    by_cases hwt : w = t
    · subst hwt; have e := hlw.1; rw [ht] at e; cases e
      have := hno i r hl0 hw' ha.symm; omega
    · exact ⟨w, rw, live_killTok' hlw hwt, hk, ha, hh⟩

/-- A new part, ordered, disjoint from the live parts of its allocation, and inside its
`AllocationToken` when nonempty. -/
theorem Ivl.newPart {K : List Nat} {m : Mem} (h : Ivl m.toks) (hb : TokBase K m) {k : TK} (hk : Part k)
    {aid lo hi : Nat} (hle : lo ≤ hi)
    (hd : ∀ i r, Live m.toks i r → Part r.kind → r.aid = aid → r.hi ≤ lo ∨ hi ≤ r.lo ∨ r.hi ≤ r.lo ∨ hi ≤ lo)
    (hc : lo < hi → ∃ w rw, Live m.toks w rw ∧ rw.kind = .atok ∧ rw.aid = aid ∧ hi ≤ rw.hi)
    (hpt : k = .pt → lo < hi) :
    Ivl (Sem.newTok m k aid lo hi).1.toks where
  pt := by
    intro i r hl hk'
    rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
    · exact hpt hk'
    · exact h.pt i r hl hk'
  le := by
    intro i r hl hw
    rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
    · exact hle
    · exact h.le i r hl hw
  disj := by
    intro i j r r' h1 h2 hne w1 w2 ha
    rcases live_newTok h1 with ⟨rfl, rfl⟩ | ⟨h1, -⟩ <;> rcases live_newTok h2 with ⟨rfl, rfl⟩ | ⟨h2, -⟩
    · exact absurd rfl hne
    · have := hd j r' h2 w2 ha.symm; simp only at this ⊢; omega
    · have := hd i r h1 w1 ha; simp only at this ⊢; omega
    · exact h.disj i j r r' h1 h2 hne w1 w2 ha
  cover := by
    intro i r hl hw hlt
    rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
    · obtain ⟨w, rw, hlw, h1, h2, h3⟩ := hc hlt
      exact ⟨w, rw, live_newTok' hlw (hb.live_lt hlw), h1, h2, h3⟩
    · obtain ⟨w, rw, hlw, h1, h2, h3⟩ := h.cover i r hl hw hlt
      exact ⟨w, rw, live_newTok' hlw (hb.live_lt hlw), h1, h2, h3⟩

/-- A new token that is no part. -/
theorem Ivl.newOther {K : List Nat} {m : Mem} (h : Ivl m.toks) (hb : TokBase K m) {k : TK} (hk : ¬ Part k)
    (aid lo hi : Nat) : Ivl (Sem.newTok m k aid lo hi).1.toks where
  pt := by
    intro i r hl hk'
    rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
    · exact absurd (Or.inl hk') hk
    · exact h.pt i r hl hk'
  le := by
    intro i r hl hw
    rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
    · exact absurd hw hk
    · exact h.le i r hl hw
  disj := by
    intro i j r r' h1 h2 hne w1 w2 ha
    rcases live_newTok h1 with ⟨-, rfl⟩ | ⟨h1, -⟩
    · exact absurd w1 hk
    rcases live_newTok h2 with ⟨-, rfl⟩ | ⟨h2, -⟩
    · exact absurd w2 hk
    exact h.disj i j r r' h1 h2 hne w1 w2 ha
  cover := by
    intro i r hl hw hlt
    rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
    · exact absurd hw hk
    obtain ⟨w, rw, hlw, h1, h2, h3⟩ := h.cover i r hl hw hlt
    exact ⟨w, rw, live_newTok' hlw (hb.live_lt hlw), h1, h2, h3⟩

/-- A new owner or `AllocationToken`. -/
theorem Ivl.newWhole {K : List Nat} {m : Mem} (h : Ivl m.toks) (hb : TokBase K m) {k : TK} (hk : Whole k)
    (aid lo hi : Nat) : Ivl (Sem.newTok m k aid lo hi).1.toks :=
  h.newOther hb (fun hp => hp.not_whole hk) aid lo hi

/-- A live owner's allocation has no nonempty part. -/
theorem TokInv.noPart_owner {K : List Nat} {m : Mem} (h : TokInv K m) {t : Nat} {r0 : TokR}
    (ht : Live m.toks t r0) (hk : r0.kind = .owner) :
    ∀ i r, Live m.toks i r → Part r.kind → r.aid = r0.aid → r.hi ≤ r.lo := by
  intro i r hl hw ha
  apply Nat.le_of_not_lt; intro hlt
  obtain ⟨w, rw, hlw, hwk, hwa, -⟩ := h.ivl.cover i r hl hw hlt
  have := h.uniq t w r0 rw ht.1 hlw.1 ht.2 hlw.2 (by rw [hk]; exact whole_owner)
    (by rw [hwk]; exact whole_atok) (by rw [hwa, ha])
  subst this; have e := hlw.1; rw [ht.1] at e; cases e; rw [hk] at hwk; cases hwk

/-- With the `AllocationToken` and a part covering it all, the allocation has no other
nonempty part. -/
theorem TokInv.only_whole_range {K : List Nat} {m : Mem} (h : TokInv K m) {tw tp : Nat} {rw rp : TokR}
    (hw : Live m.toks tw rw) (hwk : rw.kind = .atok) (hp : Live m.toks tp rp) (hpk : Part rp.kind)
    (ha : rp.aid = rw.aid) (hlo : rp.lo = 0) (hhi : rp.hi = rw.hi) :
    ∀ i r, Live m.toks i r → i ≠ tp → Part r.kind → r.aid = rw.aid → r.hi ≤ r.lo := by
  intro i r hl hne hk ha'
  apply Nat.le_of_not_lt; intro hlt
  obtain ⟨w, rw', hlw, hwk', hwa, hh⟩ := h.ivl.cover i r hl hk hlt
  have := h.uniq w tw rw' rw hlw.1 hw.1 hlw.2 hw.2 (by rw [hwk']; exact whole_atok)
    (by rw [hwk]; exact whole_atok) (by rw [hwa, ha'])
  subst this; have e := hlw.1; rw [hw.1] at e; cases e
  have := h.ivl.disj i tp r rp hl hp hne hk hpk (by rw [ha', ha])
  omega

theorem TokInv.ivl_whole_range {K : List Nat} {m : Mem} (h : TokInv K m) {tw tp : Nat} {rw rp : TokR}
    (hw1 : m.toks tw = some rw) (hw2 : rw.alive = true) (hw3 : rw.kind = .atok)
    (hp1 : m.toks tp = some rp) (hp2 : rp.alive = true) (hp3 : rp.kind = .range)
    (hpa : rp.aid = rw.aid) (hplo : rp.lo = 0) (hphi : rp.hi = rw.hi) :
    Ivl (Sem.killTok (Sem.killTok m tw) tp).toks := by
  have hne : tw ≠ tp := fun he => by subst he; rw [hw1] at hp1; cases hp1; rw [hw3] at hp3; cases hp3
  have hpw : Part rp.kind := by rw [hp3]; exact part_range
  have honly := h.only_whole_range ⟨hw1, hw2⟩ hw3 ⟨hp1, hp2⟩ hpw hpa hplo hphi
  rw [killTok_comm m hne]
  refine (h.ivl.killPart (fun r e => by rw [hp1] at e; cases e; exact hpw)).killWhole (r0 := rw)
    (by rw [killTok_other hne]; exact hw1) ?_
  intro i r hl hk ha
  obtain ⟨hl, hit⟩ := live_killTok hl
  exact honly i r hl hit hk ha

/-- A nonempty live part names a live allocation. -/
theorem TokInv.part_live {K : List Nat} {m : Mem} (h : TokInv K m) {t : Nat} {r : TokR}
    (hl : Live m.toks t r) (hk : Part r.kind) (hlt : r.lo < r.hi) : isLive m r.aid = true := by
  obtain ⟨w, rw, hlw, hwk, hwa, -⟩ := h.ivl.cover t r hl hk hlt
  rw [← hwa]; exact h.live w rw hlw.1 hlw.2 (by rw [hwk]; exact whole_atok)

theorem TokMap.killTok (m : Mem) (t : Nat) : TokMap m.toks (Sem.killTok m t).toks :=
  ⟨fun _ r hl => ⟨r, (live_killTok hl).1, TokEqv.refl r⟩, fun i r h => by
    by_cases hi : i = t
    · exact ⟨{ r with alive := false }, by rw [killTok_toks, h]; simp [hi], rfl⟩
    · exact ⟨r, by rw [killTok_other hi]; exact h, rfl⟩⟩

theorem HeapCells.killTok {K : List Nat} {m : Mem} (h : HeapCells K m) (t : Nat) :
    HeapCells K (Sem.killTok m t) := h.of (TokMap.killTok m t) fun _ hb _ => ⟨hb, rfl⟩

/-- `aid`, if it is live, holds numbers and uninitialized cells. -/
def NumsAt (m : Mem) (aid : Nat) : Prop :=
  isLive m aid = true → ∀ al, m.allocs aid = some al → Plain al.cells

/-- An allocation that a token other than a node names holds numbers. -/
theorem TokInv.nums {K : List Nat} {m : Mem} (h : TokInv K m) {t : Nat} {r : TokR} (hl : Live m.toks t r)
    (hk : r.kind ≠ .node) : NumsAt m r.aid := fun hlv al hal v hv => by
  rcases h.heap r.aid (h.aid t r hl.1 hl.2).2 hlv al hal v hv with h1 | h1 | ⟨-, h1⟩
  · exact Or.inl h1
  · exact Or.inr h1
  · exact absurd (h1 t r hl rfl) hk

/-- A new node, or a new token on an allocation that holds numbers. -/
theorem HeapCells.newTok {K : List Nat} {m : Mem} (h : HeapCells K m) (hb : TokBase K m) {k : TK} {aid : Nat}
    (hn : k = .node ∨ NumsAt m aid) (lo hi : Nat) : HeapCells K (Sem.newTok m k aid lo hi).1 := by
  intro b hK hl al hal v hv
  rcases h b hK hl al hal v hv with h1 | h1 | ⟨⟨t, r, rfl, h2, h3⟩, h4⟩
  · exact Or.inl h1
  · exact Or.inr (Or.inl h1)
  · refine Or.inr (Or.inr ⟨⟨t, r, rfl, ?_, h3⟩, fun u s hs ha => ?_⟩)
    · rw [newTok_old fun he => by rw [hb.fresh t (by omega)] at h2; cases h2]; exact h2
    · rcases live_newTok hs with ⟨-, rfl⟩ | ⟨hs, -⟩
      · rcases hn with hn | hn
        · exact hn
        · simp only at ha; subst ha
          rcases hn hl al hal _ hv with h5 | ⟨_, h5⟩ <;> cases h5
      · exact h4 u s hs ha

theorem HeapCells.freeAlloc {K : List Nat} {m : Mem} (h : HeapCells K m) (aid : Nat) :
    HeapCells K (Sem.freeAlloc m aid) :=
  h.of (TokMap.refl _) fun b hb hl => by
    have hne : b ≠ aid := fun he => by
      subst he; simp only [isLive, freeAlloc_allocs, ite_true] at hl
      cases hm : m.allocs b <;> simp [hm] at hl
    exact ⟨hb, by rw [freeAlloc_allocs]; simp [hne]⟩

theorem HeapCells.newAlloc_plain {K : List Nat} {m : Mem} (h : HeapCells K m) {cs : List Val}
    (hcs : Plain cs) : HeapCells K (Sem.newAlloc m cs).1 := by
  intro aid hK hl al hal v hv
  rw [newAlloc_allocs] at hal
  split at hal
  · cases hal; exact (hcs v hv).imp id Or.inl
  · rename_i hne
    exact h aid hK (by simpa [isLive, newAlloc_allocs, hne] using hl) al hal v hv

theorem NumsAt.newAlloc {m : Mem} {cs : List Val} (hcs : Plain cs) : NumsAt (Sem.newAlloc m cs).1 m.nextA :=
  fun _ al hal => by rw [newAlloc_allocs] at hal; simp only [ite_true, Option.some.injEq] at hal; subst hal; exact hcs

/-- No live handle names `aid`. -/
def NC (m : Mem) (aid : Nat) : Prop := ∀ t r, Live m.toks t r → Handle r.kind → r.aid ≠ aid

theorem NC.killTok {m : Mem} {aid : Nat} (h : NC m aid) (t : Nat) : NC (Sem.killTok m t) aid :=
  fun i r hl hk => h i r (live_killTok hl).1 hk

theorem NC.newTok {m : Mem} {aid : Nat} (h : NC m aid) {k : TK} (hk : ¬ Handle k) (a lo hi : Nat) :
    NC (Sem.newTok m k a lo hi).1 aid := by
  intro i r hl hk'
  rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
  · exact absurd hk' hk
  · exact h i r hl hk'

theorem NC.next {K : List Nat} {m : Mem} (h : TokBase K m) : NC m m.nextA :=
  fun t r hl _ => by have := (h.aid t r hl.1 hl.2).1; omega

theorem Counts.killTok {m : Mem} (h : Counts m) (t : Nat) : Counts (Sem.killTok m t) :=
  h.of (fun i r hl => ⟨r, (live_killTok hl).1, TokEqv.refl r⟩) fun _ _ _ _ => rfl

/-- A new token that is no handle, on an allocation that is not counted. -/
theorem Counts.newTok {m : Mem} (h : Counts m) {k : TK} (hk : ¬ Handle k) {aid : Nat} (hn : NC m aid)
    {lo hi : Nat} : Counts (Sem.newTok m k aid lo hi).1 := by
  intro t r hl hk'
  rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
  · exact absurd hk' hk
  obtain ⟨h1, ts, n, x, h2, h3, h4⟩ := h t r hl hk'
  refine ⟨h1, ts, n, x, fun t' r' hl' ha => ?_, h3, h4⟩
  rcases live_newTok hl' with ⟨-, rfl⟩ | ⟨hl', -⟩
  · exact absurd ha.symm (hn t r hl hk')
  · exact h2 t' r' hl' ha

theorem Counts.freeAlloc {m : Mem} (h : Counts m) {aid : Nat} (hn : NC m aid) :
    Counts (Sem.freeAlloc m aid) :=
  h.of (fun i r hl => ⟨r, hl, TokEqv.refl r⟩) fun t r hl hk => by
    rw [freeAlloc_allocs]; simp [hn t r hl hk]

theorem Counts.newAlloc {K : List Nat} {m : Mem} (h : Counts m) (hb : TokBase K m) (cs : List Val) :
    Counts (Sem.newAlloc m cs).1 :=
  h.of (fun i r hl => ⟨r, hl, TokEqv.refl r⟩) fun t r hl hk => by
    rw [newAlloc_allocs]; simp [NC.next hb t r hl hk]

/-- Two live parts on one allocation that hold one index are the same token. -/
theorem Ivl.unique_at {tk : Toks} (h : Ivl tk) {t t' : Nat} {r r' : TokR} (h1 : Live tk t r)
    (h2 : Live tk t' r') (w1 : Part r.kind) (w2 : Part r'.kind) (ha : r.aid = r'.aid) {c : Nat}
    (c1 : r.lo ≤ c) (c2 : c < r.hi) (c3 : r'.lo ≤ c) (c4 : c < r'.hi) : t = t' := by
  apply Classical.byContradiction; intro hne
  have := h.disj t t' r r' h1 h2 hne w1 w2 ha
  omega

/-- The cells `[lo, hi)` of `aid` are free of every live part, and lie inside its live
`AllocationToken` when nonempty: room for a new part there. -/
def Room (tk : Toks) (aid lo hi : Nat) : Prop :=
  (∀ i r, Live tk i r → Part r.kind → r.aid = aid → r.hi ≤ lo ∨ hi ≤ r.lo ∨ r.hi ≤ r.lo ∨ hi ≤ lo) ∧
  (lo < hi → ∃ w rw, Live tk w rw ∧ rw.kind = .atok ∧ rw.aid = aid ∧ hi ≤ rw.hi)

theorem Room.sub {tk : Toks} {aid lo hi : Nat} (h : Room tk aid lo hi) {lo' hi' : Nat} (h1 : lo ≤ lo')
    (h2 : lo' ≤ hi') (h3 : hi' ≤ hi) : Room tk aid lo' hi' := by
  refine ⟨fun i r hl hk ha => ?_, fun hlt => ?_⟩
  · have := h.1 i r hl hk ha; omega
  · obtain ⟨w, rw, h4, h5, h6, h7⟩ := h.2 (by omega)
    exact ⟨w, rw, h4, h5, h6, by omega⟩

theorem Room.join {tk : Toks} {aid l1 h1 h2 : Nat} (ha : Room tk aid l1 h1) (hc : Room tk aid h1 h2)
    (e1 : l1 ≤ h1) (e2 : h1 ≤ h2) : Room tk aid l1 h2 := by
  refine ⟨fun i r hl hk ha' => ?_, fun hlt => ?_⟩
  · have := ha.1 i r hl hk ha'; have := hc.1 i r hl hk ha'; omega
  · by_cases hlt2 : h1 < h2
    · exact hc.2 hlt2
    · obtain ⟨w, rw, h4, h5, h6, h7⟩ := ha.2 (by omega)
      exact ⟨w, rw, h4, h5, h6, by omega⟩

/-- A new token beside the room keeps it. -/
theorem Room.newTok {K : List Nat} {m : Mem} (hb : TokBase K m) {aid lo hi : Nat} (h : Room m.toks aid lo hi)
    {k : TK} {a lo2 hi2 : Nat} (hd : a = aid → hi2 ≤ lo ∨ hi ≤ lo2) :
    Room (Sem.newTok m k a lo2 hi2).1.toks aid lo hi := by
  refine ⟨fun i r hl hk ha => ?_, fun hlt => ?_⟩
  · rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
    · have := hd ha; simp only at this ⊢; omega
    · exact h.1 i r hl hk ha
  · obtain ⟨w, rw, h4, h5, h6, h7⟩ := h.2 hlt
    exact ⟨w, rw, live_newTok' h4 (hb.live_lt h4), h5, h6, h7⟩

/-- A new part in room. -/
theorem Ivl.newPart' {K : List Nat} {m : Mem} (h : Ivl m.toks) (hb : TokBase K m) {k : TK} (hk : Part k)
    {aid lo hi : Nat} (hle : lo ≤ hi) (hr : Room m.toks aid lo hi)
    (hpt : k = .pt → lo < hi := by intro h; cases h <;> omega) : Ivl (Sem.newTok m k aid lo hi).1.toks :=
  h.newPart hb hk hle hr.1 hr.2 hpt

/-- A live part's cells are room once it and other tokens that are not `AllocationToken`s are gone. -/
theorem TokInv.room {K : List Nat} {m : Mem} (h : TokInv K m) {tp : Nat} {rp : TokR} (hp : Live m.toks tp rp)
    (hpw : Part rp.kind) {tk : Toks} (hsub : ∀ i r, Live tk i r → Live m.toks i r ∧ i ≠ tp)
    (hsup : ∀ w rw, Live m.toks w rw → rw.kind = .atok → Live tk w rw) : Room tk rp.aid rp.lo rp.hi := by
  refine ⟨fun i r hl hk ha => ?_, fun hlt => ?_⟩
  · obtain ⟨hl, hne⟩ := hsub i r hl
    have := h.ivl.disj i tp r rp hl hp hne hk hpw ha; omega
  · obtain ⟨w, rw, h4, h5, h6, h7⟩ := h.ivl.cover tp rp hp hpw hlt
    exact ⟨w, rw, hsup w rw h4 h5, h5, h6, h7⟩

theorem live_killTok_atok {m : Mem} {t w : Nat} {rw : TokR} (hl : Live m.toks w rw) (hk : rw.kind = .atok)
    (ht : ∀ r, m.toks t = some r → Part r.kind) : Live (Sem.killTok m t).toks w rw :=
  live_killTok' hl fun he => (ht rw (he ▸ hl.1)).not_whole (by rw [hk]; exact whole_atok)

section
variable {K : List Nat} {m : Mem} {vs : List Val} (h : TokInv K m) (hlt : ∀ a ∈ K, a < m.nextA)
  (hfl : Flight K m (vs.flatMap Val.toks))
include h hlt hfl

theorem step_alloc (hargs : All2 (ArgOK m.toks) (builtinSig .alloc).params vs) :
    Safe (builtinStep m .alloc vs) (BPost K m (builtinSig .alloc).result) := by
  obtain ⟨v, rfl, lv, rfl, n, rfl⟩ := All2_one hargs
  simp only [builtinStep, asInt, res_bind_ok]
  split
  · exact Safe.contract
  · have h1 := h.newAlloc hlt (Plain.uninits n.toNat)
    have hs := (TokStep.newAlloc hlt (Plain.uninits n.toNat)).trans
      (TokStep.newTok h1 .owner m.nextA 0 n.toNat)
    have hK : m.nextA ∉ K := fun hin => by have := hlt _ hin; omega
    refine ⟨hs, ⟨h1.newTok (by simp) hK fun _ => ⟨by simp [isLive, newAlloc_allocs], ?_⟩,
      Ivl.newWhole (m := (Sem.newAlloc m _).1) h.ivl h1 whole_owner _ _ _,
      (h.heap.newAlloc_plain (Plain.uninits n.toNat)).newTok h1 (Or.inr (NumsAt.newAlloc (Plain.uninits n.toNat))) _ _,
      (h.counts.newAlloc h.toTokBase _).newTok (k := .owner) (aid := m.nextA) (by simp)
        (show NC (Sem.newAlloc m _).1 m.nextA from NC.next h.toTokBase)⟩,
      Flight.fresh h hs (by simp [Val.toks]) (by simp [Val.toks]), ResOK.tok (tokVal_new _ _ _ _ _)⟩
    intro i r hr ha' _ he
    have := (h.aid i r hr ha').1
    simp only [newAlloc_snd] at he
    omega

theorem step_free (hargs : All2 (ArgOK m.toks) (builtinSig .free).params vs) :
    Safe (builtinStep m .free vs) (BPost K m (builtinSig .free).result) := by
  obtain ⟨v, rfl, lv, rfl, t, r, rfl, hr, ha, hk⟩ := All2_one hargs
  have hw : Whole r.kind := by rw [hk]; exact whole_owner
  simp only [builtinStep, asTok, getTok_ok hr ha hk, res_bind_ok, h.live t r hr ha hw]
  have hK := (h.aid t r hr ha).2
  exact ⟨(TokStep.killTok (hfl.2 t (by simp [Val.toks]))).trans (TokStep.freeAlloc hK),
    ⟨(h.killTok t (hfl.2 t (by simp [Val.toks]))).freeAlloc hK (h.killTok_whole hr ha hw),
      h.ivl.killWhole hr (h.noPart_owner ⟨hr, ha⟩ hk),
      (h.heap.killTok t).freeAlloc r.aid,
      (h.counts.killTok t).freeAlloc (NC.killTok (h.counts.ne ⟨hr, ha⟩ (by rw [hk]; simp)) t)⟩, Flight.nil, ResOK.int 0⟩

theorem step_intoParts (hargs : All2 (ArgOK m.toks) (builtinSig .intoParts).params vs) :
    Safe (builtinStep m .intoParts vs) (BPost K m (builtinSig .intoParts).result) := by
  obtain ⟨v, rfl, lv, rfl, t, r, rfl, hr, ha, hk⟩ := All2_one hargs
  have hw : Whole r.kind := by rw [hk]; exact whole_owner
  simp only [builtinStep, asTok, getTok_ok hr ha hk, res_bind_ok]
  obtain ⟨hA, hK⟩ := h.aid t r hr ha
  have hnc : NC m r.aid := h.counts.ne ⟨hr, ha⟩ (by rw [hk]; simp)
  have h1 := h.killTok t (hfl.2 t (by simp [Val.toks]))
  have h2 := h1.newTok (k := .atok) (lo := 0) (hi := r.hi) hA hK fun _ => ⟨h.live t r hr ha hw, h.killTok_whole hr ha hw⟩
  have h3 := h2.newPart not_whole_range' hA hK 0 r.hi
  have hs := (TokStep.killTok (hfl.2 t (by simp [Val.toks]))).trans
    ((TokStep.newTok h1 .atok r.aid 0 r.hi).trans (TokStep.newTok h2 .range r.aid 0 r.hi))
  have hv1 := h.ivl.killWhole hr (h.noPart_owner ⟨hr, ha⟩ hk)
  have hv2 := hv1.newWhole h1 (k := .atok) whole_atok r.aid 0 r.hi
  have hv3 : Ivl (Sem.newTok (Sem.newTok (Sem.killTok m t) .atok r.aid 0 r.hi).1 .range r.aid 0 r.hi).1.toks := by
    refine hv2.newPart h2 part_range (Nat.zero_le _) ?_ ?_ (fun h => by cases h)
    · intro i r' hl hw' ha'
      rcases live_newTok hl with ⟨-, rfl⟩ | ⟨hl, -⟩
      · exact absurd whole_atok hw'.not_whole
      have := h.noPart_owner ⟨hr, ha⟩ hk i r' (live_killTok hl).1 hw' ha'
      omega
    · intro _
      exact ⟨_, _, ⟨newTok_new _ _ _ _ _, rfl⟩, rfl, rfl, Nat.le_refl _⟩
  have hN := h.nums ⟨hr, ha⟩ (by rw [hk]; simp)
  refine ⟨hs, ⟨h3, hv3, ((h.heap.killTok t).newTok h1 (Or.inr hN) _ _).newTok h2 (Or.inr hN) _ _,
      ((h.counts.killTok t).newTok (by simp) (hnc.killTok t)).newTok (by simp) ((hnc.killTok t).newTok (by simp) _ _ _)⟩, Flight.fresh h hs (by simp [Val.toks]) (by simp [Val.toks]), ?_⟩
  refine ResOK.record (fields := [.base .raw, .base .atok, .base .range])
    (fun adts hb => by simp only [builtinAdtsOK, Bool.and_eq_true] at hb; exact hb.1.1.2) ?_
  exact .cons ⟨_, rfl, _, rfl⟩ (.cons ⟨_, rfl, (tokVal_new _ _ _ _ _).newTok (by simp) _ _ _⟩
    (.cons ⟨_, rfl, tokVal_new _ _ _ _ _⟩ .nil))

theorem step_fromParts (hargs : All2 (ArgOK m.toks) (builtinSig .fromParts).params vs) :
    Safe (builtinStep m .fromParts vs) (BPost K m (builtinSig .fromParts).result) := by
  obtain ⟨u, v, w, rfl, ⟨_, rfl, a, rfl⟩, ⟨_, rfl, tw, rw, rfl, hw1, hw2, hw3⟩,
    ⟨_, rfl, tp, rp, rfl, hp1, hp2, hp3⟩⟩ := All2_three hargs
  simp only [builtinStep, asRaw, asTok, getTok_ok hw1 hw2 hw3, getTok_ok hp1 hp2 hp3, res_bind_ok]
  split
  · exact Safe.contract
  · rename_i hc
    simp only [Bool.not_eq_true', Bool.not_eq_false, Bool.and_eq_true, beq_iff_eq] at hc
    obtain ⟨⟨⟨rfl, hpa⟩, hplo⟩, hphi⟩ := hc
    have hwh : Whole rw.kind := by rw [hw3]; exact whole_atok
    obtain ⟨hA, hK⟩ := h.aid tw rw hw1 hw2
    have hv1 := h.ivl_whole_range hw1 hw2 hw3 hp1 hp2 hp3 hpa hplo hphi
    have h1 := (h.killTok tw (hfl.2 tw (by simp [Val.toks]))).killTok tp (hfl.2 tp (by simp [Val.toks]))
    have hnw : NoWhole (Sem.killTok (Sem.killTok m tw) tp) rw.aid :=
      (show NoWhole _ rw.aid from h.killTok_whole hw1 hw2 hwh).killTok tp
    have h2 := h1.newTok (k := .owner) (lo := 0) (hi := rw.hi) hA hK fun _ => ⟨h.live tw rw hw1 hw2 hwh, hnw⟩
    have hs := ((TokStep.killTok (hfl.2 tw (by simp [Val.toks]))).trans
      (TokStep.killTok (m := Sem.killTok m tw) (hfl.2 tp (by simp [Val.toks])))).trans
      (TokStep.newTok h1 .owner rw.aid 0 rw.hi)
    have hN := h.nums ⟨hw1, hw2⟩ (by rw [hw3]; simp)
    exact ⟨hs, ⟨h2, hv1.newWhole h1 whole_owner _ _ _, ((h.heap.killTok tw).killTok tp).newTok h1 (Or.inr hN) _ _,
      ((h.counts.killTok tw).killTok tp).newTok (by simp)
        ((NC.killTok (h.counts.ne ⟨hw1, hw2⟩ (by rw [hw3]; simp)) tw).killTok tp)⟩, Flight.fresh h hs (by simp [Val.toks]) (by simp [Val.toks]),
      ResOK.tok (tokVal_new _ _ _ _ _)⟩

theorem step_release (hargs : All2 (ArgOK m.toks) (builtinSig .release).params vs) :
    Safe (builtinStep m .release vs) (BPost K m (builtinSig .release).result) := by
  obtain ⟨u, v, w, rfl, ⟨_, rfl, a, rfl⟩, ⟨_, rfl, tw, rw, rfl, hw1, hw2, hw3⟩,
    ⟨_, rfl, tp, rp, rfl, hp1, hp2, hp3⟩⟩ := All2_three hargs
  simp only [builtinStep, asRaw, asTok, getTok_ok hw1 hw2 hw3, getTok_ok hp1 hp2 hp3, res_bind_ok]
  split
  · exact Safe.contract
  · rename_i hc
    simp only [Bool.not_eq_true', Bool.not_eq_false, Bool.and_eq_true, beq_iff_eq] at hc
    obtain ⟨⟨⟨rfl, hpa⟩, hplo⟩, hphi⟩ := hc
    have hwh : Whole rw.kind := by rw [hw3]; exact whole_atok
    obtain ⟨hA, hK⟩ := h.aid tw rw hw1 hw2
    have hv1 := h.ivl_whole_range hw1 hw2 hw3 hp1 hp2 hp3 hpa hplo hphi
    simp only [h.live tw rw hw1 hw2 hwh, Bool.not_true, Bool.false_eq_true, ite_false]
    have h1 := (h.killTok tw (hfl.2 tw (by simp [Val.toks]))).killTok tp (hfl.2 tp (by simp [Val.toks]))
    have hnw : NoWhole (Sem.killTok (Sem.killTok m tw) tp) rw.aid :=
      (show NoWhole _ rw.aid from h.killTok_whole hw1 hw2 hwh).killTok tp
    have hs := ((TokStep.killTok (hfl.2 tw (by simp [Val.toks]))).trans
      (TokStep.killTok (m := Sem.killTok m tw) (hfl.2 tp (by simp [Val.toks])))).trans
      (TokStep.freeAlloc hK)
    have hfin : BPost K m (builtinSig .release).result
        (Sem.freeAlloc (Sem.killTok (Sem.killTok m tw) tp) rw.aid, .lf (.int 0)) :=
      ⟨hs, ⟨h1.freeAlloc hK hnw, hv1,
        ((h.heap.killTok tw).killTok tp).freeAlloc rw.aid,
        ((h.counts.killTok tw).killTok tp).freeAlloc
          ((NC.killTok (h.counts.ne ⟨hw1, hw2⟩ (by rw [hw3]; simp)) tw).killTok tp)⟩, Flight.nil, ResOK.int 0⟩
    split <;> (split <;> first | exact Safe.contract | exact hfin)

theorem step_split (hargs : All2 (ArgOK m.toks) (builtinSig .split).params vs) :
    Safe (builtinStep m .split vs) (BPost K m (builtinSig .split).result) := by
  obtain ⟨u, v, rfl, ⟨_, rfl, tp, rp, rfl, hp1, hp2, hp3⟩, ⟨_, rfl, n, rfl⟩⟩ := All2_two hargs
  simp only [builtinStep, asInt, asTok, getTok_ok hp1 hp2 hp3, res_bind_ok]
  split
  · exact Safe.contract
  · rename_i hc
    have hmid : rp.lo + n.toNat ≤ rp.hi := by simp at hc; omega
    obtain ⟨hA, hK⟩ := h.aid tp rp hp1 hp2
    have hnc : NC m rp.aid := h.counts.ne ⟨hp1, hp2⟩ (by rw [hp3]; simp)
    have hpw : Part rp.kind := by rw [hp3]; exact part_range
    have hkp : ∀ r, m.toks tp = some r → Part r.kind := fun r e => by rw [hp1] at e; cases e; exact hpw
    have h1 := h.killTok tp (hfl.2 tp (by simp [Val.toks]))
    have h2 := h1.newPart not_whole_range' hA hK rp.lo (rp.lo + n.toNat)
    have h3 := h2.newPart not_whole_range' hA hK (rp.lo + n.toNat) rp.hi
    have hr : Room (Sem.killTok m tp).toks rp.aid rp.lo rp.hi :=
      h.room ⟨hp1, hp2⟩ hpw (fun i r hl => live_killTok hl) fun w rw hl hk => live_killTok_atok hl hk hkp
    have hv := (h.ivl.killPart hkp).newPart' h1 part_range (Nat.le_add_right _ _)
      (hr.sub (Nat.le_refl _) (Nat.le_add_right _ _) hmid)
    have hv' := hv.newPart' h2 part_range hmid
      ((hr.sub (Nat.le_add_right _ _) hmid (Nat.le_refl _)).newTok h1 fun _ => Or.inl (Nat.le_refl _))
    have hs := (TokStep.killTok (hfl.2 tp (by simp [Val.toks]))).trans
      ((TokStep.newTok h1 .range rp.aid rp.lo (rp.lo + n.toNat)).trans
        (TokStep.newTok h2 .range rp.aid (rp.lo + n.toNat) rp.hi))
    have hN := h.nums ⟨hp1, hp2⟩ (by rw [hp3]; simp)
    refine ⟨hs, ⟨h3, hv', ((h.heap.killTok tp).newTok h1 (Or.inr hN) _ _).newTok h2 (Or.inr hN) _ _,
      ((h.counts.killTok tp).newTok (by simp) (hnc.killTok tp)).newTok (by simp) ((hnc.killTok tp).newTok (by simp) _ _ _)⟩, Flight.fresh h hs (by simp [Val.toks]) (by simp [Val.toks]), ?_⟩
    refine ResOK.record (fields := [.base .range, .base .range])
      (fun adts hb => by simp only [builtinAdtsOK, Bool.and_eq_true] at hb; exact hb.1.2) ?_
    exact .cons ⟨_, rfl, (tokVal_new _ _ _ _ _).newTok (by simp) _ _ _⟩ (.cons ⟨_, rfl, tokVal_new _ _ _ _ _⟩ .nil)

theorem step_join (hargs : All2 (ArgOK m.toks) (builtinSig .join).params vs) :
    Safe (builtinStep m .join vs) (BPost K m (builtinSig .join).result) := by
  obtain ⟨u, v, rfl, ⟨_, rfl, ta, ra, rfl, ha1, ha2, ha3⟩, ⟨_, rfl, tc, rc, rfl, hc1, hc2, hc3⟩⟩ :=
    All2_two hargs
  simp only [builtinStep, asTok, getTok_ok ha1 ha2 ha3, getTok_ok hc1 hc2 hc3, res_bind_ok]
  split
  · exact Safe.contract
  · rename_i hc
    simp only [Bool.not_eq_true', Bool.not_eq_false, Bool.and_eq_true, beq_iff_eq] at hc
    obtain ⟨hac, hadj⟩ := hc
    obtain ⟨hA, hK⟩ := h.aid ta ra ha1 ha2
    have haw : Part ra.kind := by rw [ha3]; exact part_range
    have hcw : Part rc.kind := by rw [hc3]; exact part_range
    have hka : ∀ r, m.toks ta = some r → Part r.kind := fun r e => by rw [ha1] at e; cases e; exact haw
    have hkc : ∀ r, m.toks tc = some r → Part r.kind := fun r e => by rw [hc1] at e; cases e; exact hcw
    have hkc' : ∀ r, (Sem.killTok m ta).toks tc = some r → Part r.kind := fun r e => by
      obtain ⟨r0, e0, hk0, -⟩ := killTok_some e; rw [hk0]; exact hkc r0 e0
    have hsub : ∀ i r, Live (Sem.killTok (Sem.killTok m ta) tc).toks i r → Live m.toks i r ∧ i ≠ ta ∧ i ≠ tc :=
      fun i r hl => ⟨(live_killTok (live_killTok hl).1).1, (live_killTok (live_killTok hl).1).2, (live_killTok hl).2⟩
    have hsup : ∀ w rw, Live m.toks w rw → rw.kind = .atok → Live (Sem.killTok (Sem.killTok m ta) tc).toks w rw :=
      fun w rw hl hk => live_killTok_atok (live_killTok_atok hl hk hka) hk hkc'
    have hra := h.room ⟨ha1, ha2⟩ haw (fun i r hl => ⟨(hsub i r hl).1, (hsub i r hl).2.1⟩) hsup
    have hrc := h.room ⟨hc1, hc2⟩ hcw (fun i r hl => ⟨(hsub i r hl).1, (hsub i r hl).2.2⟩) hsup
    have hla := h.ivl.le ta ra ⟨ha1, ha2⟩ haw
    have hlc := h.ivl.le tc rc ⟨hc1, hc2⟩ hcw
    rw [← hac, ← hadj] at hrc
    have hv := ((h.ivl.killPart hka).killPart hkc').newPart' ((h.killTok ta (hfl.2 ta (by simp [Val.toks]))).killTok tc (hfl.2 tc (by simp [Val.toks]))) part_range
      (k := .range) (by omega) (hra.join hrc hla (by omega))
    have h1 := (h.killTok ta (hfl.2 ta (by simp [Val.toks]))).killTok tc (hfl.2 tc (by simp [Val.toks]))
    have hs := ((TokStep.killTok (hfl.2 ta (by simp [Val.toks]))).trans
      (TokStep.killTok (m := Sem.killTok m ta) (hfl.2 tc (by simp [Val.toks])))).trans
      (TokStep.newTok h1 .range ra.aid ra.lo rc.hi)
    have hN := h.nums ⟨ha1, ha2⟩ (by rw [ha3]; simp)
    exact ⟨hs, ⟨h1.newPart not_whole_range' hA hK _ _, hv, ((h.heap.killTok ta).killTok tc).newTok h1 (Or.inr hN) _ _,
      ((h.counts.killTok ta).killTok tc).newTok (by simp)
        ((NC.killTok (h.counts.ne ⟨ha1, ha2⟩ (by rw [ha3]; simp)) ta).killTok tc)⟩, Flight.fresh h hs (by simp [Val.toks]) (by simp [Val.toks]),
      ResOK.tok (tokVal_new _ _ _ _ _)⟩

theorem step_cell (hargs : All2 (ArgOK m.toks) (builtinSig .cell).params vs) :
    Safe (builtinStep m .cell vs) (BPost K m (builtinSig .cell).result) := by
  obtain ⟨u, v, rfl, ⟨_, rfl, tp, rp, rfl, hp1, hp2, hp3⟩, ⟨_, rfl, n, rfl⟩⟩ := All2_two hargs
  simp only [builtinStep, asInt, asTok, getTok_ok hp1 hp2 hp3, res_bind_ok]
  split
  · exact Safe.contract
  · rename_i hc
    have hmid : rp.lo + n.toNat + 1 ≤ rp.hi := by simp at hc; omega
    obtain ⟨hA, hK⟩ := h.aid tp rp hp1 hp2
    have hnc : NC m rp.aid := h.counts.ne ⟨hp1, hp2⟩ (by rw [hp3]; simp)
    have hpt : ¬ Whole .pt := by simp [Whole]
    have hpw : Part rp.kind := by rw [hp3]; exact part_range
    have hkp : ∀ r, m.toks tp = some r → Part r.kind := fun r e => by rw [hp1] at e; cases e; exact hpw
    have hr : Room (Sem.killTok m tp).toks rp.aid rp.lo rp.hi :=
      h.room ⟨hp1, hp2⟩ hpw (fun i r hl => live_killTok hl) fun w rw hl hk => live_killTok_atok hl hk hkp
    have h1 := h.killTok tp (hfl.2 tp (by simp [Val.toks]))
    have h2 := h1.newPart not_whole_range' hA hK rp.lo (rp.lo + n.toNat)
    have h3 := h2.newPart hpt hA hK (rp.lo + n.toNat) (rp.lo + n.toNat + 1)
    have h4 := h3.newPart not_whole_range' hA hK (rp.lo + n.toNat + 1) rp.hi
    have hv1 := (h.ivl.killPart hkp).newPart' h1 part_range (Nat.le_add_right _ _)
      (hr.sub (Nat.le_refl _) (Nat.le_add_right _ _) (Nat.le_trans (Nat.le_succ _) hmid))
    have hv2 := hv1.newPart' h2 part_pt (Nat.le_add_right _ _)
      ((hr.sub (Nat.le_add_right _ _) (Nat.le_add_right _ _) hmid).newTok h1 fun _ => Or.inl (Nat.le_refl _))
    have hv3 := hv2.newPart' h3 part_range hmid
      (((hr.sub (by omega) hmid (Nat.le_refl _)).newTok h1 fun _ => Or.inl (by omega)).newTok h2
        fun _ => Or.inl (Nat.le_refl _))
    have hs := (TokStep.killTok (hfl.2 tp (by simp [Val.toks]))).trans
      ((TokStep.newTok h1 .range rp.aid rp.lo (rp.lo + n.toNat)).trans
        ((TokStep.newTok h2 .pt rp.aid (rp.lo + n.toNat) (rp.lo + n.toNat + 1)).trans
        (TokStep.newTok h3 .range rp.aid (rp.lo + n.toNat + 1) rp.hi)))
    have hN := h.nums ⟨hp1, hp2⟩ (by rw [hp3]; simp)
    refine ⟨hs, ⟨h4, hv3, (((h.heap.killTok tp).newTok h1 (Or.inr hN) _ _).newTok h2 (Or.inr hN) _ _).newTok h3 (Or.inr hN) _ _,
      (((h.counts.killTok tp).newTok (by simp) (hnc.killTok tp)).newTok (by simp)
        ((hnc.killTok tp).newTok (by simp) _ _ _)).newTok (by simp)
        (((hnc.killTok tp).newTok (by simp) _ _ _).newTok (by simp) _ _ _)⟩, Flight.fresh h hs (by simp [Val.toks]; omega) (by simp [Val.toks]; omega), ?_⟩
    refine ResOK.record (fields := [.base .range, .base .pt, .base .range])
      (fun adts hb => by simp only [builtinAdtsOK, Bool.and_eq_true] at hb; exact hb.2) ?_
    exact .cons ⟨_, rfl, ((tokVal_new _ _ _ _ _).newTok (by simp) _ _ _).newTok (by simp; omega) _ _ _⟩
      (.cons ⟨_, rfl, (tokVal_new _ _ _ _ _).newTok (by simp) _ _ _⟩ (.cons ⟨_, rfl, tokVal_new _ _ _ _ _⟩ .nil))

theorem step_unsplit (hargs : All2 (ArgOK m.toks) (builtinSig .unsplit).params vs) :
    Safe (builtinStep m .unsplit vs) (BPost K m (builtinSig .unsplit).result) := by
  obtain ⟨u, v, w, rfl, ⟨_, rfl, tl, rl, rfl, hl1, hl2, hl3⟩, ⟨_, rfl, tc, rc, rfl, hc1, hc2, hc3⟩,
    ⟨_, rfl, th, rh, rfl, hh1, hh2, hh3⟩⟩ := All2_three hargs
  simp only [builtinStep, asTok, getTok_ok hl1 hl2 hl3, getTok_ok hc1 hc2 hc3, getTok_ok hh1 hh2 hh3,
    res_bind_ok]
  split
  · exact Safe.contract
  · rename_i hcon
    simp only [Bool.not_eq_true', Bool.not_eq_false, Bool.and_eq_true, beq_iff_eq] at hcon
    obtain ⟨⟨⟨hlc, hch⟩, hadj1⟩, hadj2⟩ := hcon
    obtain ⟨hA, hK⟩ := h.aid tl rl hl1 hl2
    have hlw : Part rl.kind := by rw [hl3]; exact part_range
    have hcw : Part rc.kind := by rw [hc3]; exact part_pt
    have hhw : Part rh.kind := by rw [hh3]; exact part_range
    have hkl : ∀ r, m.toks tl = some r → Part r.kind := fun r e => by rw [hl1] at e; cases e; exact hlw
    have hkc : ∀ r, (Sem.killTok m tl).toks tc = some r → Part r.kind := fun r e => by
      obtain ⟨r0, e0, hk0, -⟩ := killTok_some e; rw [hk0]; rw [hc1] at e0; cases e0; exact hcw
    have hkh : ∀ r, (Sem.killTok (Sem.killTok m tl) tc).toks th = some r → Part r.kind := fun r e => by
      obtain ⟨r0, e0, hk0, -⟩ := killTok_some e
      obtain ⟨r1, e1, hk1, -⟩ := killTok_some e0
      rw [hk0, hk1]; rw [hh1] at e1; cases e1; exact hhw
    have hsub : ∀ i r, Live (Sem.killTok (Sem.killTok (Sem.killTok m tl) tc) th).toks i r →
        Live m.toks i r ∧ i ≠ tl ∧ i ≠ tc ∧ i ≠ th := fun i r hl => by
      obtain ⟨hl, h3⟩ := live_killTok hl
      obtain ⟨hl, h2⟩ := live_killTok hl
      obtain ⟨hl, h1⟩ := live_killTok hl
      exact ⟨hl, h1, h2, h3⟩
    have hsup : ∀ w rw, Live m.toks w rw → rw.kind = .atok →
        Live (Sem.killTok (Sem.killTok (Sem.killTok m tl) tc) th).toks w rw :=
      fun w rw hl hk => live_killTok_atok (live_killTok_atok (live_killTok_atok hl hk hkl) hk hkc) hk hkh
    have hrl := h.room ⟨hl1, hl2⟩ hlw (fun i r hl => ⟨(hsub i r hl).1, (hsub i r hl).2.1⟩) hsup
    have hrc := h.room ⟨hc1, hc2⟩ hcw (fun i r hl => ⟨(hsub i r hl).1, (hsub i r hl).2.2.1⟩) hsup
    have hrh := h.room ⟨hh1, hh2⟩ hhw (fun i r hl => ⟨(hsub i r hl).1, (hsub i r hl).2.2.2⟩) hsup
    have e1 := h.ivl.le tl rl ⟨hl1, hl2⟩ hlw
    have e2 := h.ivl.le tc rc ⟨hc1, hc2⟩ hcw
    have e3 := h.ivl.le th rh ⟨hh1, hh2⟩ hhw
    rw [← hlc, ← hadj1] at hrc
    rw [← hch, ← hlc, ← hadj2] at hrh
    have hv := (((h.ivl.killPart hkl).killPart hkc).killPart hkh).newPart'
      (((h.killTok tl (hfl.2 tl (by simp [Val.toks]))).killTok tc (hfl.2 tc (by simp [Val.toks]))).killTok th (hfl.2 th (by simp [Val.toks]))) part_range (k := .range) (by omega)
      ((hrl.join hrc e1 (by omega)).join hrh (by omega) (by omega))
    have h1 := ((h.killTok tl (hfl.2 tl (by simp [Val.toks]))).killTok tc (hfl.2 tc (by simp [Val.toks]))).killTok th (hfl.2 th (by simp [Val.toks]))
    have hs := (((TokStep.killTok (hfl.2 tl (by simp [Val.toks]))).trans
      (TokStep.killTok (m := Sem.killTok m tl) (hfl.2 tc (by simp [Val.toks])))).trans
      (TokStep.killTok (m := Sem.killTok (Sem.killTok m tl) tc) (hfl.2 th (by simp [Val.toks])))).trans
      (TokStep.newTok h1 .range rl.aid rl.lo rh.hi)
    have hN := h.nums ⟨hl1, hl2⟩ (by rw [hl3]; simp)
    exact ⟨hs, ⟨h1.newPart not_whole_range' hA hK _ _, hv, (((h.heap.killTok tl).killTok tc).killTok th).newTok h1 (Or.inr hN) _ _,
      (((h.counts.killTok tl).killTok tc).killTok th).newTok (by simp)
        (((NC.killTok (h.counts.ne ⟨hl1, hl2⟩ (by rw [hl3]; simp)) tl).killTok tc).killTok th)⟩, Flight.fresh h hs (by simp [Val.toks]) (by simp [Val.toks]),
      ResOK.tok (tokVal_new _ _ _ _ _)⟩

omit hfl in
/-- A counted allocation of a number, and its first handle. -/
theorem step_newHandle {k : TK} (hk : Handle k) (x : Int) {b : Base}
    (hb : ∀ tk t, TokVal tk k (.tok t) → BaseVal tk b (.tok t)) :
    BPost K m (tBase b) (newHandle m k (.int x)) := by
  simp only [newHandle]
  have hcs : Plain [.lf (.int 1), .lf (.int x)] := by
    intro v hv; simp at hv; rcases hv with rfl | rfl <;> exact Or.inr ⟨_, rfl⟩
  have h1 := h.newAlloc hlt hcs
  have hs := (TokStep.newAlloc hlt hcs).trans (TokStep.newTok h1 k m.nextA 1 2)
  have hK : m.nextA ∉ K := fun hin => by have := hlt _ hin; omega
  have hnp : ¬ Part k := by rcases hk with rfl | rfl <;> simp [Part]
  have hnw : ¬ Whole k := by rcases hk with rfl | rfl <;> simp [Whole]
  refine ⟨hs, ⟨h1.newTok (by simp) hK fun w => absurd w hnw,
    Ivl.newOther (m := (Sem.newAlloc m _).1) h.ivl h1 hnp _ _ _,
    (h.heap.newAlloc_plain hcs).newTok h1 (Or.inr (NumsAt.newAlloc hcs)) _ _, ?_⟩,
    Flight.fresh h hs (by simp [Val.toks]) (by simp [Val.toks]), ResOK.tok (hb _ _ (tokVal_new _ _ _ _ _))⟩
  have hold : ∀ t r, Live m.toks t r → r.aid ≠ m.nextA := fun t r hl => by
    have := (h.aid t r hl.1 hl.2).1; omega
  have hc := h.counts.newAlloc h.toTokBase [.lf (.int 1), .lf (.int x)]
  intro t r hl hk
  rcases live_newTok hl with ⟨rfl, rfl⟩ | ⟨hl, -⟩
  · refine ⟨rfl, [m.nextT], 1, .int x, fun t' r' hl' ha => ?_, by simp, by simp [newAlloc_allocs], fun _ => ⟨x, rfl⟩⟩
    rcases live_newTok hl' with ⟨rfl, rfl⟩ | ⟨hl', -⟩
    · exact ⟨rfl, by simp⟩
    · exact absurd ha (hold t' r' hl')
  · obtain ⟨e1, ts, n, y, e2, e3, e4⟩ := hc t r hl hk
    refine ⟨e1, ts, n, y, fun t' r' hl' ha => ?_, e3, e4⟩
    rcases live_newTok hl' with ⟨rfl, rfl⟩ | ⟨hl', -⟩
    · exact absurd ha.symm (hold t r hl)
    · exact e2 t' r' hl' ha

theorem step_counted (hargs : All2 (ArgOK m.toks) (builtinSig .counted).params vs) :
    Safe (builtinStep m .counted vs) (BPost K m (builtinSig .counted).result) := by
  obtain ⟨v, rfl, lv, rfl, x, rfl⟩ := All2_one hargs
  simp only [builtinStep, asInt, res_bind_ok]
  exact step_newHandle h hlt (Or.inl rfl) x fun _ _ h => h

theorem step_node (hargs : All2 (ArgOK m.toks) (builtinSig .node).params vs) :
    Safe (builtinStep m .node vs) (BPost K m (builtinSig .node).result) := by
  cases hargs
  exact step_newHandle h hlt (Or.inr rfl) 0 fun _ _ h => h

/-- The token operations that do not reach a heap cell. -/
def tokOp : Builtin → Bool
  | .borrow | .borrowMut | .init | .take | .share | .get | .finish
  | .nodeShare | .nodeSet | .nodeTake | .nodeEnd => false
  | _ => true

/-- A token operation that does not reach a heap cell, on arguments in flight, runs without a
dead token or a double free. -/
theorem builtin_sound {b : Builtin} (hb : tokOp b = true)
    (hargs : All2 (ArgOK m.toks) (builtinSig b).params vs) :
    Safe (builtinStep m b vs) (BPost K m (builtinSig b).result) := by
  cases b with
  | alloc => exact step_alloc h hlt hfl hargs
  | free => exact step_free h hlt hfl hargs
  | intoParts => exact step_intoParts h hlt hfl hargs
  | fromParts => exact step_fromParts h hlt hfl hargs
  | release => exact step_release h hlt hfl hargs
  | split => exact step_split h hlt hfl hargs
  | join => exact step_join h hlt hfl hargs
  | cell => exact step_cell h hlt hfl hargs
  | unsplit => exact step_unsplit h hlt hfl hargs
  | counted => exact step_counted h hlt hfl hargs
  | node => exact step_node h hlt hfl hargs
  | borrow | borrowMut | init | take | share | get | finish | nodeShare | nodeSet | nodeTake | nodeEnd =>
    simp [tokOp] at hb

end

end Borrowck.Proof
