import Borrowck.Proof.HeapCall

/-!
The operations on a counted handle: `counted_get`, `counted_share` and `counted_end`.

`counted_get` takes a shared heap edge to the value, as `borrow` does. The other two change the
count and the handles: `Counts` says that the count is never below the number of handles left, so
the handle that finds it at one is the last, and nothing names the allocation it frees.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-! The counts. -/

/-- `ts` covers the live tokens of allocation `aid`, which are all handles. -/
def Cover (m : Mem) (aid : Nat) (ts : List Nat) : Prop :=
  ∀ t r, Live m.toks t r → r.aid = aid → r.kind = .counted ∧ t ∈ ts

/-- The count set to a number no smaller than the handles. -/
theorem Counts.setCount {m m2 : Mem} (h : Counts m) {aid : Nat} {n x n' : Int} {ts : List Nat}
    (hal : m.allocs aid = some { live := true, cells := [.lf (.int n), .lf (.int x)] })
    (hs : setCell m { aid := aid, idx := 0 } (.lf (.int n')) = some m2) (hc : Cover m aid ts)
    (hn : (ts.length : Int) ≤ n') : Counts m2 := by
  obtain ⟨al, old, nv, ha, -, rfl, hnv⟩ := setCell_some hs
  rw [hal] at ha; cases ha
  have : nv = .lf (.int n') := by
    rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
    · exact h
    · cases h
  subst this
  intro t r hl hk
  obtain ⟨h1, us, k, y, h2, h3, h4⟩ := h t r hl hk
  by_cases he : r.aid = aid
  · exact ⟨h1, ts, n', x, fun t' r' hl' ha' => hc t' r' hl' (ha'.trans he), hn, by rw [he]; simp [upd]⟩
  · exact ⟨h1, us, k, y, h2, h3, by show upd m.allocs aid _ r.aid = _; rw [upd_other _ _ he]; exact h4⟩

/-- A new handle, once the count has room for it. -/
theorem Counts.newHandle {m : Mem} (h : Counts m) {aid : Nat} {n x : Int} {ts : List Nat}
    (hal : m.allocs aid = some { live := true, cells := [.lf (.int n), .lf (.int x)] })
    (hc : Cover m aid ts) (hn : (ts.length : Int) + 1 ≤ n) : Counts (Sem.newTok m .counted aid 1 2).1 := by
  have hc' : Cover (Sem.newTok m .counted aid 1 2).1 aid (m.nextT :: ts) := by
    intro t r hl ha
    rcases live_newTok hl with ⟨rfl, rfl⟩ | ⟨hl, -⟩
    · exact ⟨rfl, List.mem_cons_self⟩
    · exact ⟨(hc t r hl ha).1, List.mem_cons_of_mem _ (hc t r hl ha).2⟩
  have hlen : ((m.nextT :: ts).length : Int) ≤ n := by simp only [List.length_cons]; omega
  intro t r hl hk
  rcases live_newTok hl with ⟨rfl, rfl⟩ | ⟨hl0, -⟩
  · exact ⟨rfl, _, n, x, hc', hlen, hal⟩
  · obtain ⟨h1, us, k, y, h2, h3, h4⟩ := h t r hl0 hk
    by_cases he : r.aid = aid
    · exact ⟨h1, _, n, x, fun t' r' hl' ha' => hc' t' r' hl' (ha'.trans he), hlen, by rw [he]; exact hal⟩
    · refine ⟨h1, us, k, y, fun t' r' hl' ha' => ?_, h3, h4⟩
      rcases live_newTok hl' with ⟨rfl, rfl⟩ | ⟨hl', -⟩
      · exact absurd ha'.symm he
      · exact h2 t' r' hl' ha'

/-- The cover after one of its handles is gone. -/
theorem Cover.kill {m : Mem} {aid : Nat} {ts : List Nat} (h : Cover m aid ts) (t : Nat) :
    Cover (Sem.killTok m t) aid (ts.erase t) := fun i r hl ha => by
  obtain ⟨hl, hne⟩ := live_killTok hl
  exact ⟨(h i r hl ha).1, (List.mem_erase_of_ne hne).mpr (h i r hl ha).2⟩

/-! Using a reference to a handle. -/

theorem handle_access {stk live st m vs S lt a l0} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs) (hlv : LVOK env fr ext m S (.ref .shr lt (.base .counted)) (.ref a l0))
    (hin : Val.lf (.ref a l0) ∈ vs) :
    Safe (handleCell m (.lf (.ref a l0))) fun y =>
      y = (a, l0, tokCell y.2.2.2, y.2.2.2) ∧ ∃ r0 t, m.loans l0 = some r0 ∧ r0.kind = .shr ∧ r0.addr = a ∧
        ChainOK env fr ext m (· ∈ S lt) l0 ∧ a.aid ∈ allLa fr stk ∧
        cellAt m a = some (.lf (.tok t)) ∧ Live m.toks t y.2.2.2 ∧ y.2.2.2.kind = .counted ∧
        y.2.2.2.aid ∉ allLa fr stk ∧ y.2.2.2.aid < m.nextA ∧ isLive m y.2.2.2.aid = true ∧
        Inv env ext stk live st fr
          (revoke (revoke m (some l0) a false) (some l0) (tokCell y.2.2.2) false) := by
  obtain ⟨r0, t, h0, ha0, hk0, hadr, hch, hv0, hlive, hc, hK, tr, htr, hal⟩ := heap_ref (Or.inr rfl) hI hlv
  have hrd : readCell m a = .ok (.lf (.tok t)) := readCell_ok hc (by simp)
  simp only [handleCell, useRef_ok hv0 hlive, res_bind_ok, hrd, asTok]
  by_cases hk : tr.kind = .counted
  · have hl : Live m.toks t tr := ⟨htr, hal⟩
    have hlh := (hI.tok.counts.cells hl hk).1
    simp only [getTok, htr, hk, hal, bne_self_eq_false, Bool.false_eq_true, ite_false, ite_true,
      res_bind_ok, Res.ofBool, hlh]
    have hI2 := hI.heapop (w := false) hU h0 hv0 (fun h => by cases h)
      (fun h => by rw [hk0] at h; cases h) (by rw [hadr]; exact hK) (by rw [hadr]; exact hc) hl
      (Or.inr ⟨hk, rfl⟩)
    have hTa := hI.tok.aid t tr htr hal
    rw [hadr] at hI2
    exact ⟨rfl, r0, t, h0, hk0, hadr, hch, hK, hc, hl, hk, hTa.2, hTa.1, hlh, hI2⟩
  · simp only [getTok, htr, show (tr.kind != TK.counted) = true by simpa using hk, ite_true, res_bind_ok]
    exact Safe.stuck

/-- What an operation that gives no reference leaves. -/
def OwnPost (env : Env) (ext : Ext) (stk : List SFrame) (live : List Nat) (st : AState) (fr : Frame) (t : Ty)
    (r : Mem × Val) : Prop :=
  Inv env ext stk live st fr r.1 ∧ Flight (allLa fr stk) r.1 r.2.toks ∧ ResOK r.1.toks t r.2

theorem heapop_share {stk live st m vs avs cs} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig .share).params.length)
    (hcs : argContribs env.adts (builtinSig .share) avs = some cs) :
    Safe (builtinStep m .share vs) (OwnPost env ext stk live st fr (builtinSig .share).result) := by
  obtain ⟨a0, rfl⟩ : ∃ a0, avs = [a0] := by
    match avs, hl with
    | [a0], _ => exact ⟨a0, rfl⟩
  obtain ⟨pv, rfl, h0⟩ := All2_one hvs
  have e0 := (argContribs_mem hcs (i := 0) (by simp [builtinSig]) (by simp)).1
  simp only [builtinSig, List.getElem_cons_zero] at e0
  obtain ⟨lt, a, l0, hty, rfl, hlv⟩ := ValOK_ref_pt e0 h0
  simp only [builtinStep]
  refine Safe.bind (handle_access hI hU hlv (by simp)) ?_
  rintro ⟨a', l', h, tr⟩ ⟨hx, r0, t, h0, hk0, hadr, hch, hK, hc, htr, htk, hnK, hlt, hlh, hI2⟩
  simp only [Prod.mk.injEq] at hx
  obtain ⟨e1, e2, e3, -⟩ := hx
  subst e1 e2 e3
  obtain ⟨M2, hM2⟩ : ∃ M2, M2 = revoke (revoke m (some l') a' false) (some l') (tokCell tr) false := ⟨_, rfl⟩
  simp only at hnK hlt hlh hI2 htr ⊢
  rw [← hM2] at hI2 ⊢
  obtain ⟨-, ts, n, x, hcov, hlen, hal⟩ := hI.tok.counts t tr htr htk
  have hal2 : M2.allocs tr.aid = some { live := true, cells := [.lf (.int n), .lf (.int x)] } := by
    rw [hM2]; exact hal
  have hcov2 : Cover M2 tr.aid ts := by rw [hM2]; exact hcov
  have hrd : readCell M2 { aid := (tokCell tr).aid, idx := 0 } = .ok (.lf (.int n)) := by
    simp [readCell, cellAt, tokCell, hal2]
  simp only [hrd, asInt, res_bind_ok]
  cases hs : setCell M2 { aid := (tokCell tr).aid, idx := 0 } (.lf (.int (n + 1))) with
  | none => exact Safe.stuck
  | some M3 =>
    have hnK' : ({ aid := (tokCell tr).aid, idx := 0 } : Addr).aid ∉ allLa fr stk := hnK
    have hcn : Counts M3 := hI2.tok.counts.setCount hal2 hs hcov2 (by omega)
    have htok := hI2.tok.setCell_heap' hnK' rfl hs (Or.inr ⟨_, rfl⟩) hcn
    have hI3 := hI2.heap_write hnK' (by simp [isLive, tokCell, hal2]) (by rw [hM2]; exact hlt) rfl
      (Or.inr ⟨_, rfl⟩) hs htok
      (hI2.hinv.write_int (Deact.refl _) rfl rfl hI2.tok.heap hnK' rfl hs)
    obtain ⟨al, old, nv, ha3, -, hM3, hnv⟩ := setCell_some hs
    have hnv' : nv = .lf (.int (n + 1)) := by
      rcases hnv with ⟨-, h⟩ | ⟨i, _, _, _, h, -⟩
      · exact h
      · cases h
    subst hnv'
    have ha3' : al = { live := true, cells := [.lf (.int n), .lf (.int x)] } := by
      have := ha3.symm.trans hal2; exact Option.some.inj this
    have hal3 : M3.allocs tr.aid = some { live := true, cells := [.lf (.int (n + 1)), .lf (.int x)] } := by
      rw [hM3, ha3']; simp [upd, tokCell]
    have hcov3 : Cover M3 tr.aid ts := by rw [hM3]; exact hcov2
    have hA3 : tr.aid < M3.nextA := by rw [hM3, hM2]; exact hlt
    have hst := TokStep.newTok (K := allLa fr stk) htok.toTokBase .counted tr.aid 1 2
    have hT4 : TokInv (allLa fr stk) (Sem.newTok M3 .counted tr.aid 1 2).1 :=
      ⟨htok.toTokBase.newTok hA3 hnK fun w => by simp [Whole] at w,
        htok.ivl.newOther htok.toTokBase (by simp [Part]) _ _ _, htok.heap.toks_eq rfl,
        hcn.newHandle hal3 hcov3 (by omega)⟩
    exact ⟨hI3.tokStep hst hT4, Flight.fresh htok hst (by simp [Val.toks]) (by simp [Val.toks]),
      ResOK.tok (tokVal_new _ _ _ _ _)⟩

theorem heapop_finish {stk live st m vs} (hI : Inv env ext stk live st fr m)
    (hfl : Flight (allLa fr stk) m (vs.flatMap Val.toks))
    (hargs : All2 (ArgOK m.toks) (builtinSig .finish).params vs) :
    Safe (builtinStep m .finish vs) (OwnPost env ext stk live st fr (builtinSig .finish).result) := by
  obtain ⟨v, rfl, lv, rfl, t, tr, rfl, hr, ha, hk⟩ := All2_one hargs
  have hl : Live m.toks t tr := ⟨hr, ha⟩
  obtain ⟨-, ts, n, x, hcov, hlen, hal⟩ := hI.tok.counts t tr hl hk
  have hcov : Cover m tr.aid ts := hcov
  have hmem := (hcov t tr hl rfl).2
  have hlv : isLive m tr.aid = true := by simp [isLive, hal]
  have h0 : readCell m { aid := tr.aid, idx := 0 } = .ok (.lf (.int n)) := by simp [readCell, cellAt, hal]
  have h1 : readCell m { aid := tr.aid, idx := 1 } = .ok (.lf (.int x)) := by simp [readCell, cellAt, hal]
  simp only [builtinStep, asTok, getTok_ok hr ha hk, res_bind_ok, hlv, h0, asInt, Bool.not_true,
    Bool.false_eq_true, ite_false]
  have hin := hfl.2 t (by simp [Val.toks])
  have hK := (hI.tok.aid t tr hr ha).2
  have hA := (hI.tok.aid t tr hr ha).1
  have hsk := TokStep.killTok hin
  have hc1 := hcov.kill t
  have hlen1 : ((ts.erase t).length : Int) = ts.length - 1 := by
    have := List.length_pos_of_mem hmem
    rw [List.length_erase_of_mem hmem]; omega
  have hT1 : TokInv (allLa fr stk) (Sem.killTok m t) :=
    ⟨hI.tok.toTokBase.killTok t hin,
      hI.tok.ivl.killOther (fun r e => by rw [hr] at e; cases e; rw [hk]; simp [Whole]),
      hI.tok.heap.toks_eq rfl, hI.tok.counts.killTok t⟩
  split
  · -- the last handle: nothing else names the allocation
    rename_i hn
    have hn1 : n = 1 := by simpa using hn
    have hnil : ts.erase t = [] := List.eq_nil_of_length_eq_zero (by omega)
    have hnone : ∀ i r, Live (Sem.killTok m t).toks i r → r.aid ≠ tr.aid := fun i r hl' he => by
      have := (hc1 i r hl' he).2; rw [hnil] at this; cases this
    simp only [h1, asInt, res_bind_ok]
    have hs := hsk.trans (TokStep.freeAlloc hK)
    exact ⟨hI.tokStep hs ⟨hT1.toTokBase.freeAlloc hK fun i r h2 h3 _ => hnone i r ⟨h2, h3⟩, hT1.ivl,
      hT1.heap.freeAlloc _, hT1.counts.freeAlloc fun i r hl' _ => hnone i r hl'⟩, Flight.nil, ResOK.int x⟩
  · have hI1 := hI.tokStep hsk hT1
    have hal1 : (Sem.killTok m t).allocs tr.aid = some { live := true, cells := [.lf (.int n), .lf (.int x)] } := hal
    cases hs : setCell (Sem.killTok m t) { aid := tr.aid, idx := 0 } (.lf (.int (n - 1))) with
    | none => exact Safe.stuck
    | some M3 =>
      have hK' : ({ aid := tr.aid, idx := 0 } : Addr).aid ∉ allLa fr stk := hK
      have htok := hT1.setCell_heap' hK' rfl hs (Or.inr ⟨_, rfl⟩) (hT1.counts.setCount hal1 hs hc1 (by omega))
      exact ⟨hI1.heap_write hK' hlv hA rfl (Or.inr ⟨_, rfl⟩) hs htok
        (hI1.hinv.write_int (Deact.refl _) rfl rfl hT1.heap hK' rfl hs), Flight.nil, ResOK.int 0⟩

theorem heapop_get {stk live st m vs avs cs} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig .get).params.length)
    (hcs : argContribs env.adts (builtinSig .get) avs = some cs) (hokc : instOK (builtinSig .get) cs = true) :
    Safe (builtinStep m .get vs) fun r => Inv env ext stk live st fr r.1 ∧
      ValOK env fr ext r.1 ({ ty := (builtinSig .get).result, env := instOf (builtinSig .get) cs } : AV).set
        (builtinSig .get).result r.2 ∧
      Unpinned env stk fr live st r.1 [r.2] ∧ r.2.toks = [] := by
  obtain ⟨a0, rfl⟩ : ∃ a0, avs = [a0] := by
    match avs, hl with
    | [a0], _ => exact ⟨a0, rfl⟩
  obtain ⟨pv, rfl, hpv⟩ := All2_one hvs
  have e0 := (argContribs_mem hcs (i := 0) (by simp [builtinSig]) (by simp)).1
  simp only [builtinSig, List.getElem_cons_zero] at e0
  obtain ⟨lt, a, l0, hty, rfl, hlv⟩ := ValOK_ref_pt e0 hpv
  obtain ⟨inv, hin⟩ := (argContribs_mem hcs (i := 0) (by simp [builtinSig]) (by simp)).2 (.v 0) lt
    (by simp only [List.getElem_cons_zero, hty]; simp [builtinSig, Ty.lts, Leaf.lts, Pointee.lts])
  have hsub := fun L (hL : L ∈ a0.set lt) => baseSet_sub_inst hokc (a := 0) (by simp [builtinSig]) (by decide) L
      (contrib_sub_baseSet hokc hin (by simp [builtinSig]) L hL)
  simp only [builtinStep]
  refine Safe.bind (handle_access hI hU hlv (by simp)) ?_
  rintro ⟨a', l', h, tr⟩ ⟨hx, r0, t, h0, hk0, hadr, hch, hK, hc, htr, htk, hnK, hlt, hlh, hI2⟩
  simp only [Prod.mk.injEq] at hx
  obtain ⟨e1, e2, e3, -⟩ := hx
  subst e1 e2 e3
  obtain ⟨-, hlo, n, x, hal⟩ := hI.tok.counts.cells htr htk
  simp only at hlo hal
  have hrd : ∀ l1 l2 b1 b2, readCell (revoke (revoke m l1 b1 false) l2 b2 false) (tokCell tr) =
      readPerm (revoke (revoke m l1 b1 false) l2 b2 false) (tokCell tr) := fun _ _ _ _ => by
    have hc : cellAt m (tokCell tr) = some (.lf (.int x)) := by simp [cellAt, tokCell, hal, hlo]
    have hc' : ∀ l1 l2 b1 b2, cellAt (revoke (revoke m l1 b1 false) l2 b2 false) (tokCell tr) = some (.lf (.int x)) :=
      fun _ _ _ _ => by rw [cellAt_revoke, cellAt_revoke, hc]
    simp [readCell, readPerm, hc']
  have := borrow_finish (k := .shr)
    (Sf := ({ ty := (builtinSig .get).result, env := instOf (builtinSig .get) cs } : AV).set) hI hU h0 hk0 hadr hch hK hc htr (Or.inr ⟨htk, rfl⟩) hnK hlt hlh hI2
    (fun h => by rw [hk0] at h; cases h) hsub
  simp only [show (RK.shr == RK.mut) = false from rfl] at this
  simp only [hrd]
  exact this

/-- `x := counted_get(p)`. -/
theorem assign_get_sound (henv : EnvOK env) {x : Nat}
    {os : List Operand} {st'}
    (hI : Inv env ext stk (lunion (lerase after x) (opsUses os)) st fr m) (hx : x < env.N)
    (hok : ∀ o ∈ os, opOK env.N o = true)
    (hc : checkAssign env st after x (.call (.builtin .get) os) = .ok st') :
    Safe (exec P (n + 1) fr m (.assign x (.call (.builtin .get) os))) fun r =>
      r.1 = fr ∧ r.2.2 = .normal ∧ Inv env ext stk after st' fr r.2.1 := by
  obtain ⟨fname, sig, avs, st1, inst, slots, hcal, he, hinst, hb', ha⟩ := checkAssign_call hc
  obtain rfl := calleeSig_builtin hcal
  obtain ⟨hl, cs, hcs, hokc, rfl⟩ := instantiate_ok hinst
  rw [exec_assign]
  simp only [evalRv, bind_assoc]
  refine Safe.bind (evalOperands_sound hI (fun y hy => hy)
    (fun o ho y hy => by simp only [mem_lunion, mem_opsUses]; exact Or.inr ⟨o, ho, hy⟩) hok he) ?_
  rintro ⟨m1, vs⟩ ⟨hI1, hvs, -, -, -, -, -, hU, -⟩
  refine Safe.bind (heapop_get hI1 hU hvs hl hcs hokc) ?_
  rintro ⟨m3, v⟩ ⟨hI3, hv, hU3, htoks⟩
  have hv' := buildSlots_part hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx)) hv
  refine Safe.bind (storeLocal_sound hI3 hx (by rw [buildSlots_len hb']; exact Nat.le_refl _) ha (extra := []) rfl hv'
    (buildSlots_partW hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi)
      (av := ({ ty := (builtinSig .get).result, env := instOf (builtinSig .get) cs } : AV))
      (by exact ValW.of_basePt))
    (buildSlots_partB hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (fun _ _ _ _ _ hm hi => MutAt_slotInv hm hi)
      (av := ({ ty := (builtinSig .get).result, env := instOf (builtinSig .get) cs } : AV))
      (by exact ValB.of_basePt))
    (by simp only at htoks ⊢; rw [htoks]; exact Flight.nil) hU3
    (buildSlots_tgt hb' (List.mem_singleton_self _) (tyOK_lts (henv x hx))
      (av := ({ ty := (builtinSig .get).result, env := instOf (builtinSig .get) cs } : AV))
      fun _ _ _ _ _ hrl => by simp [builtinSig, RefLeaf] at hrl)
    (buildSlots_tgtEdge hb' (List.mem_singleton_self _)
      (av := ({ ty := (builtinSig .get).result, env := instOf (builtinSig .get) cs } : AV))
      fun _ _ _ hl => by
        obtain ⟨_, _, _, _, _, hrl, -⟩ := hl
        simp [builtinSig, RefLeaf] at hrl)) ?_
  rintro m4 ⟨hI4, -⟩
  exact ⟨rfl, rfl, hI4 after (fun y hy hxy => by simp [hy, hxy])⟩

end Borrowck.Proof
