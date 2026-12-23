import Borrowck.Proof.Refs

/-! The token invariant across the memory operations that do not touch the token table. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

theorem filterMap_set_sublist {α β} (f : α → Option β) {x : α} (hx : f x = none) :
    ∀ (l : List α) (i : Nat), List.Sublist ((l.set i x).filterMap f) (l.filterMap f)
  | [], _ => by simp
  | a :: as, 0 => by
    simp only [List.set_cons_zero, List.filterMap_cons, hx]
    cases f a with
    | none => exact List.Sublist.refl _
    | some b => exact List.sublist_cons_self _ _
  | a :: as, i + 1 => by
    simp only [List.set_cons_succ, List.filterMap_cons]
    cases f a with
    | none => exact filterMap_set_sublist f hx as i
    | some b => exact (filterMap_set_sublist f hx as i).cons_cons b

theorem mem_filterMap_set {α β} (f : α → Option β) {x : α} {l : List α} {i : Nat} {b : β}
    (h : b ∈ (l.set i x).filterMap f) : b ∈ l.filterMap f ∨ f x = some b := by
  simp only [List.mem_filterMap] at h ⊢
  obtain ⟨a, ha, hfa⟩ := h
  rcases List.mem_or_eq_of_mem_set ha with ha | rfl
  · exact Or.inl ⟨a, ha, hfa⟩
  · exact Or.inr hfa

/-- The token picker of `Val.toks`. -/
def tokOf : LV → Option Nat
  | .tok t => some t
  | _ => none

theorem toks_con (tg : Nat) (fs : List LV) : (Val.con tg fs).toks = fs.filterMap tokOf := by
  simp only [Val.toks]
  first | rfl | (congr 1; funext x; cases x <;> rfl)

theorem toks_lf (x : LV) : (Val.lf x).toks = (tokOf x).toList := by
  cases x <;> rfl

/-- The tokens of a value after `setCell` wrote `v` into a cell holding `old`. -/
theorem setCell_toks {a : Addr} {v old nv : Val}
    (hnv : (a.fld = none ∧ nv = v) ∨ (∃ i t fs x, a.fld = some i ∧ old = .con t fs ∧ v = .lf x ∧
      i < fs.length ∧ nv = .con t (fs.set i x))) :
    ∀ t ∈ nv.toks, t ∈ old.toks ∨ t ∈ v.toks := by
  intro t ht
  rcases hnv with ⟨-, rfl⟩ | ⟨i, tg, fs, x, -, rfl, rfl, -, rfl⟩
  · exact Or.inr ht
  · rw [toks_con] at ht
    rcases mem_filterMap_set tokOf ht with h | h
    · exact Or.inl (by rw [toks_con]; exact h)
    · exact Or.inr (by rw [toks_lf, h]; simp)

theorem Holds_setCell {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (hs : setCell m a v = some m2)
    {aid : Nat} : Holds K m2 aid ↔ Holds K m aid := by
  simp only [Holds, isLive_setCell hs]

theorem InCells_setCell {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (hs : setCell m a v = some m2)
    {t : Nat} (h : InCells K m2 t) : InCells K m t ∨ t ∈ v.toks := by
  obtain ⟨aid, hK, al', hal', w, hw, ht⟩ := h
  rw [Holds_setCell hs] at hK
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some hs
  by_cases ha : aid = a.aid
  · subst ha
    simp only [upd_same, Option.some.injEq] at hal'
    subst hal'
    rcases List.mem_or_eq_of_mem_set hw with hw | rfl
    · exact Or.inl ⟨_, hK, al, hal, w, hw, ht⟩
    · rcases setCell_toks hnv t ht with h | h
      · exact Or.inl ⟨_, hK, al, hal, old, List.mem_of_getElem? hold, h⟩
      · exact Or.inr h
  · simp only [upd_other _ _ ha] at hal'
    exact Or.inl ⟨aid, hK, al', hal', w, hw, ht⟩

theorem isLive_upd {m : Mem} {aid b : Nat} {al : Alloc} (h : b ≠ aid) :
    isLive { m with allocs := upd m.allocs aid (some al) } b = isLive m b := by
  simp [isLive, upd_other _ _ h]

/-- Writing a cell of frame storage: the new cell is homed, or holds no tokens. -/
theorem TokInv.setCell {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (h : TokInv K m)
    (hK : a.aid ∈ K) (hs : setCell m a v = some m2)
    (hv : a.fld = none → HomeOK m.toks a.aid v) (hv' : a.fld ≠ none → v.toks = []) : TokInv K m2 := by
  have hho := fun aid => Holds_setCell (K := K) hs (aid := aid)
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some hs
  have hnew : HomeOK m.toks a.aid nv := by
    rcases hnv with ⟨hf, rfl⟩ | ⟨i, tg, fs, x, hf, rfl, rfl, hi, rfl⟩
    · exact hv hf
    · have hx : tokOf x = none := by
        have := hv' (by simp [hf])
        rw [toks_lf] at this
        cases h : tokOf x <;> simp_all
      have hsub : List.Sublist (Val.con tg (fs.set i x)).toks (Val.con tg fs).toks := by
        rw [toks_con, toks_con]; exact filterMap_set_sublist tokOf hx fs i
      obtain ⟨hnd, hall⟩ := h.homes _ (Or.inl hK) al hal _ (List.mem_of_getElem? hold)
      exact ⟨hnd.sublist hsub, fun t ht => hall t (hsub.subset ht)⟩
  have hne : ∀ t r, m.toks t = some r → r.alive = true → r.aid ≠ a.aid :=
    fun t r h1 h2 he => (h.aid t r h1 h2).2 (he ▸ hK)
  refine ⟨⟨?_, h.fresh, h.aid, ?_, h.uniq⟩, h.ivl, h.heap.of (TokMap.refl _) fun b hb hl => ?_,
    h.counts.of (fun t r hl => ⟨r, hl, TokEqv.refl r⟩) fun t r hl _ => upd_other _ _ (hne t r hl.1 hl.2)⟩
  rotate_right
  · have hne : b ≠ a.aid := fun he => hb (he ▸ hK)
    refine ⟨hb, ?_⟩; show upd m.allocs a.aid _ b = _; simp [upd, hne]
  · intro aid hK' al' hal' w hw
    rw [hho] at hK'
    by_cases ha : aid = a.aid
    · subst ha
      simp only [upd_same, Option.some.injEq] at hal'
      subst hal'
      rcases List.mem_or_eq_of_mem_set hw with hw | rfl
      · exact h.homes _ hK' al hal w hw
      · exact hnew
    · simp only [upd_other _ _ ha] at hal'
      exact h.homes aid hK' al' hal' w hw
  · intro t r h1 h2 h3
    rw [isLive_upd (hne t r h1 h2)]; exact h.live t r h1 h2 h3

/-- A write to a whole heap cell that keeps the counts, of a value a heap cell may hold whose
tokens are homed there. -/
theorem TokInv.setCell_heapV {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (h : TokInv K m)
    (hK : a.aid ∉ K) (hfa : a.fld = none) (hs : Sem.setCell m a v = some m2) (hh : HomeOK m.toks a.aid v)
    (hv : v = .uninit ∨ (∃ n, v = .lf (.int n)) ∨ NodeIn m.toks a.aid v)
    (hcn : Counts m2) : TokInv K m2 := by
  have hlv := isLive_setCell hs
  have hho := fun aid => Holds_setCell (K := K) hs (aid := aid)
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some hs
  have hnv' : nv = v := by
    rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
    · exact h
    · rw [hfa] at h; cases h
  subst hnv'
  refine ⟨⟨?_, h.fresh, h.aid, fun t r h1 h2 h3 => by rw [hlv]; exact h.live t r h1 h2 h3, h.uniq⟩, h.ivl, ?_, hcn⟩
  · intro aid hK' al' hal' w hw
    rw [hho] at hK'
    by_cases ha : aid = a.aid
    · subst ha
      simp only [upd_same, Option.some.injEq] at hal'
      subst hal'
      rcases List.mem_or_eq_of_mem_set hw with hw | rfl
      · exact h.homes _ hK' al hal w hw
      · exact hh
    · simp only [upd_other _ _ ha] at hal'
      exact h.homes aid hK' al' hal' w hw
  · intro aid hK' hl al' hal' w hw
    rw [hlv] at hl
    by_cases ha : aid = a.aid
    · subst ha
      simp only [upd_same, Option.some.injEq] at hal'
      subst hal'
      rcases List.mem_or_eq_of_mem_set hw with hw | rfl
      · exact h.heap _ hK' hl al hal w hw
      · exact hv
    · simp only [upd_other _ _ ha] at hal'
      exact h.heap aid hK' hl al' hal' w hw

/-- A write of a number or an uninitialized value to a whole heap cell that keeps the counts. -/
theorem TokInv.setCell_heap' {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (h : TokInv K m)
    (hK : a.aid ∉ K) (hfa : a.fld = none) (hs : Sem.setCell m a v = some m2)
    (hv : v = .uninit ∨ ∃ n, v = .lf (.int n)) (hcn : Counts m2) : TokInv K m2 :=
  h.setCell_heapV hK hfa hs (by rcases hv with rfl | ⟨n, rfl⟩ <;>
    exact ⟨by simp [Val.toks], fun t ht => by simp [Val.toks] at ht⟩) (hv.imp id Or.inl) hcn

/-- A write of a number or an uninitialized value to a whole heap cell, not of a counted
allocation. -/
theorem TokInv.setCell_heap {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (h : TokInv K m)
    (hK : a.aid ∉ K) (hfa : a.fld = none) (hs : Sem.setCell m a v = some m2)
    (hv : v = .uninit ∨ ∃ n, v = .lf (.int n))
    (hnc : ∀ t r, Live m.toks t r → Handle r.kind → r.aid ≠ a.aid) : TokInv K m2 := by
  refine h.setCell_heap' hK hfa hs hv ?_
  obtain ⟨al, old, nv, -, -, rfl, -⟩ := setCell_some hs
  exact h.counts.of (fun t r hl => ⟨r, hl, TokEqv.refl r⟩) fun t r hl hk => upd_other _ _ (hnc t r hl hk)

@[simp] theorem setHomes_allocs (m : Mem) v aid : (setHomes m v aid).allocs = m.allocs := rfl
@[simp] theorem setHomes_loans (m : Mem) v aid : (setHomes m v aid).loans = m.loans := rfl
@[simp] theorem setHomes_nextA (m : Mem) v aid : (setHomes m v aid).nextA = m.nextA := rfl
@[simp] theorem setHomes_nextL (m : Mem) v aid : (setHomes m v aid).nextL = m.nextL := rfl
@[simp] theorem setHomes_nextT (m : Mem) v aid : (setHomes m v aid).nextT = m.nextT := rfl

theorem setHomes_toks_eq (m : Mem) (v : Val) (aid t : Nat) :
    (setHomes m v aid).toks t = (m.toks t).map fun r => if v.toks.contains t then { r with home := aid } else r := by
  simp only [Sem.setHomes]
  cases m.toks t with
  | none => rfl
  | some r => by_cases ht : t ∈ v.toks <;> simp [ht]

theorem TokMap.setHomes (m : Mem) (v : Val) (aid : Nat) : TokMap m.toks (setHomes m v aid).toks := by
  refine ⟨fun t r' hl => ?_, fun t r h => ⟨_, by rw [setHomes_toks_eq, h]; rfl, by split <;> rfl⟩⟩
  obtain ⟨h1, h2⟩ := hl
  rw [setHomes_toks_eq] at h1
  cases hm : m.toks t with
  | none => rw [hm] at h1; cases h1
  | some r =>
    rw [hm] at h1; simp only [Option.map_some, Option.some.injEq] at h1; subst h1
    refine ⟨r, ⟨hm, ?_⟩, ?_⟩ <;> split at h2 <;> simp_all [TokEqv]

theorem HeapInv.setHomes {m : Mem} (h : HeapInv m) (v : Val) (aid : Nat) : HeapInv (setHomes m v aid) :=
  h.of_cells (Deact.refl _) (fun t tr hl => by
      refine ⟨if v.toks.contains t then { tr with home := aid } else tr, ?_, ?_⟩
      · unfold Live; rw [setHomes_toks_eq, hl.1]; split <;> simp [hl.2]
      · split <;> exact ⟨rfl, rfl, rfl, rfl⟩)
    (fun _ _ _ hb => hb) fun _ _ _ _ _ _ _ _ _ _ _ _ _ _ _ => ⟨rfl, Or.inl rfl⟩

theorem setHomes_toks_some {m : Mem} {v : Val} {aid t : Nat} {r' : TokR}
    (h : (setHomes m v aid).toks t = some r') :
    ∃ r, m.toks t = some r ∧ r'.kind = r.kind ∧ r'.alive = r.alive ∧ r'.aid = r.aid ∧
      (t ∉ v.toks → r' = r) := by
  rw [setHomes_toks_eq] at h
  cases hm : m.toks t with
  | none => simp [hm] at h
  | some r =>
    simp only [hm, Option.map_some, Option.some.injEq] at h
    refine ⟨r, rfl, ?_⟩
    by_cases ht : t ∈ v.toks
    · simp [ht] at h; subst h; simp [ht]
    · simp [ht] at h; subst h; simp [ht]

/-- A live token after homing was one before, with the same record but its home. -/
theorem live_setHomes {m : Mem} {v : Val} {aid t : Nat} {r' : TokR} (h : Live (setHomes m v aid).toks t r') :
    ∃ r, Live m.toks t r ∧ TokEqv r r' := by
  obtain ⟨h1, h2⟩ := h
  rw [setHomes_toks_eq] at h1
  cases hm : m.toks t with
  | none => rw [hm] at h1; cases h1
  | some r =>
    rw [hm] at h1; simp only [Option.map_some, Option.some.injEq] at h1; subst h1
    refine ⟨r, ⟨hm, ?_⟩, ?_⟩ <;> split at h2 <;> simp_all [TokEqv]

theorem Ivl.setHomes {m : Mem} (h : Ivl m.toks) (v : Val) (aid : Nat) : Ivl (setHomes m v aid).toks := by
  refine h.map (fun t r' hl => ?_) (fun t r hl => ?_)
  · obtain ⟨h1, h2⟩ := hl
    rw [setHomes_toks_eq] at h1
    cases hm : m.toks t with
    | none => rw [hm] at h1; cases h1
    | some r =>
      rw [hm] at h1; simp only [Option.map_some, Option.some.injEq] at h1; subst h1
      refine ⟨r, ⟨hm, ?_⟩, ?_⟩ <;> split at h2 <;> simp_all [TokEqv]
  · obtain ⟨h1, h2⟩ := hl
    refine ⟨_, ⟨by rw [setHomes_toks_eq, h1]; rfl, ?_⟩, ?_⟩ <;> split <;> simp_all [TokEqv]

/-- Storing a value in flight into a cell of frame storage, and homing its tokens there. -/
theorem TokInv.store {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} (h : TokInv K m)
    (hK : a.aid ∈ K) (hf : a.fld = none) (hs : Sem.setCell m a v = some m2) (hfl : Flight K m v.toks)
    (hex : ∀ t ∈ v.toks, ∃ r, m.toks t = some r ∧ r.alive = true) : TokInv K (setHomes m2 v a.aid) := by
  have hho := fun aid => Holds_setCell (K := K) hs (aid := aid)
  obtain ⟨al, old, nv, hal, hold, rfl, hnv⟩ := setCell_some hs
  have hnv' : nv = v := by
    rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
    · exact h
    · rw [hf] at h; cases h
  subst hnv'
  have hne : ∀ t r, m.toks t = some r → r.alive = true → r.aid ≠ a.aid :=
    fun t r h1 h2 he => (h.aid t r h1 h2).2 (he ▸ hK)
  -- a token of a cell is not in flight
  have hold_home : ∀ aid, Holds K m aid → ∀ al', m.allocs aid = some al' → ∀ w ∈ al'.cells,
      HomeOK (setHomes m nv a.aid).toks aid w := by
    intro aid hK' al' hal' w hw
    obtain ⟨hnd, hall⟩ := h.homes aid hK' al' hal' w hw
    refine ⟨hnd, fun t ht => ?_⟩
    have htv : t ∉ nv.toks := fun htv => hfl.2 t htv ⟨aid, hK', al', hal', w, hw, ht⟩
    obtain ⟨r, hr, hh⟩ := hall t ht
    refine ⟨r, ?_, hh⟩
    rw [setHomes_toks_eq]; simp [hr, htv]
  refine ⟨⟨?_, ?_, ?_, ?_, ?_⟩, Ivl.setHomes (m := { m with allocs := _ }) h.ivl _ _,
    h.heap.of (TokMap.setHomes { m with allocs := _ } _ _) fun b hb hl => ?_, h.counts.of (fun t r' hl => ?_)
      fun t r hl _ => upd_other _ _ (hne t r hl.1 hl.2)⟩
  rotate_right 2
  · have hne : b ≠ a.aid := fun he => hb (he ▸ hK)
    refine ⟨hb, ?_⟩; show upd m.allocs a.aid _ b = _; simp [upd, hne]
  · exact live_setHomes (m := { m with allocs := _ }) hl
  · intro aid hK' al' hal' w hw
    simp only [setHomes_allocs] at hal'
    replace hK' := (hho aid).mp hK'
    by_cases ha : aid = a.aid
    · subst ha
      simp only [upd_same, Option.some.injEq] at hal'
      subst hal'
      rcases List.mem_or_eq_of_mem_set hw with hw | rfl
      · exact hold_home _ hK' al hal w hw
      · refine ⟨hfl.1, fun t ht => ?_⟩
        obtain ⟨r, hr, hal⟩ := hex t ht
        exact ⟨{ r with home := a.aid }, by rw [setHomes_toks_eq]; simp [hr, ht], rfl, hal⟩
    · simp only [upd_other _ _ ha] at hal'
      exact hold_home aid hK' al' hal' w hw
  · intro t ht
    rw [setHomes_toks_eq]; simp [h.fresh t ht]
  · intro t r' h1 h2
    obtain ⟨r, hr, -, ha, hd, -⟩ := setHomes_toks_some h1
    rw [ha] at h2; rw [hd]; exact h.aid t r hr h2
  · intro t r' h1 h2 h3
    obtain ⟨r, hr, hk, ha, hd, -⟩ := setHomes_toks_some h1
    rw [ha] at h2; rw [hk] at h3; rw [hd]
    have := isLive_upd (m := m) (al := { al with cells := al.cells.set a.idx nv }) (hne t r hr h2)
    simp only [isLive, setHomes_allocs] at this ⊢
    rw [this]; exact h.live t r hr h2 h3
  · intro t t' r1 r2 h1 h2 a1 a2 w1 w2 hd
    obtain ⟨r, hr, hk, ha, hd1, -⟩ := setHomes_toks_some h1
    obtain ⟨r', hr', hk', ha', hd2, -⟩ := setHomes_toks_some h2
    rw [ha] at a1; rw [ha'] at a2; rw [hk] at w1; rw [hk'] at w2
    exact h.uniq t t' r r' hr hr' a1 a2 w1 w2 (by rw [← hd1, ← hd2, hd])

theorem HomeOK_nil {tk : Toks} {aid : Nat} {v : Val} (h : v.toks = []) : HomeOK tk aid v :=
  ⟨by rw [h]; exact List.nodup_nil, fun t ht => by rw [h] at ht; cases ht⟩

/-- A step that takes the value `v` out of the cells of `K`: the cells only lose tokens, and
`v`'s tokens were in a cell and are now in flight. -/
def TokMove (K : List Nat) (m m1 : Mem) (ts : List Nat) : Prop :=
  (∀ t, InCells K m1 t → InCells K m t) ∧ Flight K m1 ts ∧ ∀ t ∈ ts, InCells K m t

theorem TokMove.nil {K : List Nat} {m : Mem} : TokMove K m m [] :=
  ⟨fun _ h => h, ⟨List.nodup_nil, fun _ h => by cases h⟩, fun _ h => by cases h⟩

theorem TokMove.congr {K : List Nat} {m m1 : Mem} (ha : m1.allocs = m.allocs) : TokMove K m m1 [] :=
  ⟨fun t ⟨aid, hK, al, hal, w, hw, ht⟩ => ⟨aid, hK.of_live fun hl => by simpa [isLive, ha] using hl, al, by rw [← ha]; exact hal, w, hw, ht⟩,
   ⟨List.nodup_nil, fun _ h => by cases h⟩, fun _ h => by cases h⟩

theorem TokMove.append {K : List Nat} {m m1 m2 : Mem} {ts us : List Nat} (h1 : TokMove K m m1 ts)
    (h2 : TokMove K m1 m2 us) : TokMove K m m2 (ts ++ us) := by
  refine ⟨fun t h => h1.1 t (h2.1 t h), ⟨?_, ?_⟩, ?_⟩
  · refine List.nodup_append.mpr ⟨h1.2.1.1, h2.2.1.1, ?_⟩
    intro a ha b hb hab
    subst hab
    exact h1.2.1.2 a ha (h2.2.2 a hb)
  · intro t ht
    rcases List.mem_append.mp ht with ht | ht
    · exact fun hc => h1.2.1.2 t ht (h2.1 t hc)
    · exact h2.2.1.2 t ht
  · intro t ht
    rcases List.mem_append.mp ht with ht | ht
    · exact h1.2.2 t ht
    · exact h1.1 t (h2.2.2 t ht)

theorem Flight.nil {K : List Nat} {m : Mem} : Flight K m [] :=
  ⟨List.nodup_nil, fun _ h => by cases h⟩

theorem mapM_asLeaf_eq : ∀ {vs : List Val} {lvs : List LV}, vs.mapM asLeaf = .ok lvs → vs = lvs.map .lf
  | [], lvs, h => by simp [List.mapM_nil, pure] at h; cases h; rfl
  | v :: vs, lvs, h => by
    rw [List.mapM_cons] at h
    cases v with
    | lf x =>
      cases hr : vs.mapM asLeaf with
      | ok l =>
        rw [hr] at h
        simp only [asLeaf, bind, Res.bind, pure] at h
        cases h
        simp [mapM_asLeaf_eq hr]
      | bad b => rw [hr] at h; simp [asLeaf, bind, Res.bind] at h
      | stuck => rw [hr] at h; simp [asLeaf, bind, Res.bind] at h
      | contract => rw [hr] at h; simp [asLeaf, bind, Res.bind] at h
      | outOfFuel => rw [hr] at h; simp [asLeaf, bind, Res.bind] at h
    | con => simp [asLeaf, bind, Res.bind] at h
    | uninit => simp [asLeaf, bind, Res.bind] at h

theorem toks_con_leaves (tag : Nat) : ∀ (lvs : List LV),
    (Val.con tag lvs).toks = (lvs.map Val.lf).flatMap Val.toks
  | [] => rfl
  | lv :: lvs => by
    rw [toks_con] at *
    have := toks_con_leaves tag lvs
    rw [toks_con] at this
    simp only [List.filterMap_cons, List.map_cons, List.flatMap_cons, toks_lf, ← this]
    cases tokOf lv <;> rfl

theorem filterMap_tokOf_cons (v : LV) (fs : List LV) :
    (v :: fs).filterMap tokOf = (Val.lf v).toks ++ fs.filterMap tokOf := by
  rw [toks_lf]; simp only [List.filterMap_cons]; cases tokOf v <;> rfl

/-- After storing the head of values in flight, the rest are still in flight. -/
theorem Flight.tail {K : List Nat} {m m1 : Mem} {ts us : List Nat} (h : Flight K m (ts ++ us))
    (hb : ∀ t, InCells K m1 t → InCells K m t ∨ t ∈ ts) : Flight K m1 us := by
  obtain ⟨hnd, hall⟩ := h
  have hd := List.nodup_append.mp hnd
  refine ⟨hd.2.1, fun t ht hc => ?_⟩
  rcases hb t hc with h | h
  · exact hall t (List.mem_append_right _ ht) h
  · exact hd.2.2 t h t ht rfl

theorem Flight.head {K : List Nat} {m : Mem} {ts us : List Nat} (h : Flight K m (ts ++ us)) :
    Flight K m ts :=
  ⟨(List.nodup_append.mp h.1).1, fun t ht => h.2 t (List.mem_append_left _ ht)⟩

theorem Flight.congr {K : List Nat} {m m1 : Mem} {ts : List Nat} (h : Flight K m ts)
    (ha : ∀ t, InCells K m1 t → InCells K m t) : Flight K m1 ts :=
  ⟨h.1, fun t ht hc => h.2 t ht (ha t hc)⟩

/-! Copyable values hold no tokens. -/

section
variable {env : Env} {fr : Frame} {ext : Ext}

theorem Leaf.isCopy_subst (args : List Lt) (l : Leaf) : (l.subst args).isCopy = l.isCopy := by
  cases l with
  | base b => rfl
  | ref k lt pt => cases k <;> rfl

theorem LVOK_copy_tok {m S} {l : Leaf} {lv : LV} (h : LVOK env fr ext m S l lv)
    (hc : l.isCopy = true) : tokOf lv = none := by
  cases l with
  | ref k lt pt => obtain ⟨a, l, r, rfl, -⟩ := h; rfl
  | base b =>
    cases b <;> simp [Leaf.isCopy, Base.isToken] at hc <;> simp only [LVOK, BaseVal] at h
    · obtain ⟨n, rfl⟩ := h; rfl
    · obtain ⟨n, rfl⟩ := h; rfl

/-- A value of a copyable type holds no token. -/
theorem ValOK_copy_toks {m S} {t : Ty} {v : Val} (h : ValOK env fr ext m S t v)
    (hc : t.isCopy env.adts = true) : v.toks = [] := by
  cases t with
  | leaf l =>
    obtain ⟨lv, rfl, hlv⟩ := h
    rw [toks_lf, LVOK_copy_tok hlv hc]; rfl
  | adt a args =>
    obtain ⟨tag, fs, d, vr, h1, h2, rfl, h4, h5⟩ := h
    rw [toks_con, List.filterMap_eq_nil_iff]
    intro x hx
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hx
    have hi' : i < vr.fields.length := h4 ▸ hi
    refine LVOK_copy_tok (h5 i hi' hi) ?_
    rw [Leaf.isCopy_subst]
    simp only [Ty.isCopy, List.all_eq_true] at hc
    exact hc _ (mem_adtFields h1 (List.mem_of_getElem? h2) (List.getElem_mem hi'))

theorem Leaf.hasTok_erase (l : Leaf) : l.erase.hasTok = l.hasTok := by
  cases l <;> rfl

/-- A leaf of a type without tokens is not a token. -/
theorem LVOK_notok {m S} {l : Leaf} {lv : LV} (h : LVOK env fr ext m S l lv)
    (hc : l.hasTok = false) : tokOf lv = none := by
  cases l with
  | ref k lt pt => obtain ⟨a, l, r, rfl, -⟩ := h; rfl
  | base b =>
    cases b <;> simp [Leaf.hasTok, Base.isToken] at hc <;> simp only [LVOK, BaseVal] at h
    · obtain ⟨n, rfl⟩ := h; rfl
    · obtain ⟨n, rfl⟩ := h; rfl

/-- A target's typing does not depend on the token table: its token fields are only shapes. -/
theorem TgtVal_tokmap' {m m' S} (hlo : m'.loans = m.loans)
    {b as w} (hpos : ∀ l ∈ w.loans, NoNew m m' l) (hv : TgtVal env fr ext m S b as w) : TgtVal env fr ext m' S b as w := by
  obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
  refine ⟨tag, fs, d, vr, h1, h2, h3, h4, fun i hi1 hi2 => ?_⟩
  rcases h5 i hi1 hi2 with h | h
  · exact Or.inl h
  · cases ht : (vr.fields[i]).hasTok
    · right; refine LVOK_tokmap' hlo (fun a l e => hpos l (by subst h3; exact refOf_mem_loans hi2 e)) (fun x hx => ?_) h
      have := LVOK_notok h (by rw [Leaf.hasTok_subst]; exact ht); rw [hx] at this; cases this
    · left; refine ⟨by first | rfl | exact ht, ?_⟩
      cases hf : vr.fields[i] with
      | ref k l p => rw [hf] at ht; cases ht
      | base c =>
        rw [hf] at h ht
        cases c <;> simp [Leaf.hasTok, Base.isToken] at ht <;>
          simp only [Leaf.subst, LVOK, BaseVal, TokVal] at h <;>
          (obtain ⟨t, -, ht', -⟩ := h; exact ⟨t, ht'⟩)

theorem TgtVal_tokmap {m m' S} (hlo : m'.loans = m.loans) (hpos : ∀ pos p, MutL m p → RefAt m' pos p → RefAt m pos p)
    {b as w} (hv : TgtVal env fr ext m S b as w) : TgtVal env fr ext m' S b as w :=
  TgtVal_tokmap' hlo (fun l _ => NoNew.of_pos hpos l) hv

theorem PtVal_toks {adts : List AdtDecl} {pt : Pointee} {v : Val} (h : PtVal adts pt v)
    (hn : pt.toTy.hasTok adts = false) : v.toks = [] := by
  cases pt with
  | base b =>
    obtain ⟨lv, rfl, h⟩ := h
    rcases BShape.noTok h hn with ⟨n, rfl⟩ | ⟨n, rfl⟩ <;> rfl
  | adt a as =>
    obtain ⟨tag, fs, rfl, h5⟩ := PtVal_mem_noTok h hn
    rw [toks_con, List.filterMap_eq_nil_iff]
    intro x hx
    rcases h5 x hx with ⟨n, rfl⟩ | ⟨n, rfl⟩ | ⟨a, l, rfl⟩ <;> rfl

end

/-- Taking the value out of a one-cell allocation of `K`. -/
theorem TokMove.take {K : List Nat} {m m2 : Mem} {a : Addr} {v : Val} {live : Bool} (h : TokInv K m)
    (hK : a.aid ∈ K) (hal : m.allocs a.aid = some { live, cells := [v] }) (hi : a.idx = 0)
    (hs : Sem.setCell m a .uninit = some m2) : TokMove K m m2 v.toks := by
  have hho := fun aid => Holds_setCell (K := K) hs (aid := aid)
  have hv : HomeOK m.toks a.aid v := h.homes _ (Or.inl hK) _ hal v (by simp)
  have hback : ∀ t, InCells K m2 t → InCells K m t := by
    intro t ht
    rcases InCells_setCell hs ht with h | h
    · exact h
    · simp [Val.toks] at h
  refine ⟨hback, ⟨hv.1, fun t ht hc => ?_⟩, fun t ht => ⟨_, Or.inl hK, _, hal, v, by simp, ht⟩⟩
  obtain ⟨al, old, nv, hal', hold, rfl, hnv⟩ := setCell_some hs
  rw [hal] at hal'; cases hal'
  obtain ⟨aid, hK', al', hal2, w, hw, htw⟩ := hc
  rw [hho] at hK'
  by_cases ha : aid = a.aid
  · subst ha
    simp only [upd_same, Option.some.injEq] at hal2
    subst hal2
    rw [hi] at hw
    have hnv' : nv = .uninit := by
      rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, -, -, h, -⟩
      · exact h
      · cases h
    subst hnv'
    simp at hw; subst hw; simp [Val.toks] at htw
  · simp only [upd_other _ _ ha] at hal2
    obtain ⟨-, hw'⟩ := h.homes aid hK' al' hal2 w hw
    obtain ⟨r, hr, hh⟩ := hw' t htw
    obtain ⟨r', hr', hh'⟩ := hv.2 t ht
    rw [hr] at hr'; cases hr'
    exact ha (hh.1.symm.trans hh'.1)

end Borrowck.Proof
