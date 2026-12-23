import Borrowck.Proof.HeapCall

/-!
The operations on handles: `counted_get`, `counted_share` and `counted_end`, and those of a node,
`node_share`, `node_set`, `node_take` and `node_end`.

`counted_get` takes a shared heap edge to the value, as `borrow` does. The other two change the
count and the handles: `Counts` says that the count is never below the number of handles left, so
the handle that finds it at one is the last, and nothing names the allocation it frees.

A node's cell holds another node. A token has one home, so what a swap or the last handle takes
out of the cell is in no other, and it is alive.
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

/-! The counts. -/

/-- `ts` covers the live tokens of allocation `aid`, which are all handles of kind `k`. -/
def Cover (m : Mem) (aid : Nat) (k : TK) (ts : List Nat) : Prop :=
  ∀ t r, Live m.toks t r → r.aid = aid → r.kind = k ∧ t ∈ ts

/-- The two cells of a counted allocation. -/
def Pair (m : Mem) (aid : Nat) (n : Int) (x : LV) : Prop :=
  m.allocs aid = some { live := true, cells := [.lf (.int n), .lf x] }

theorem setCell_whole {m m2 : Mem} {a : Addr} {v : Val} (hf : a.fld = none) (hs : setCell m a v = some m2) :
    ∃ al, m.allocs a.aid = some al ∧
      m2 = { m with allocs := upd m.allocs a.aid (some { al with cells := al.cells.set a.idx v }) } := by
  obtain ⟨al, old, nv, ha, -, rfl, hnv⟩ := setCell_some hs
  rcases hnv with ⟨-, rfl⟩ | ⟨i, _, _, _, h, -⟩
  · exact ⟨al, ha, rfl⟩
  · rw [hf] at h; cases h

theorem Pair.setCount {m m2 : Mem} {aid : Nat} {n n' : Int} {x : LV} (h : Pair m aid n x)
    (hs : setCell m { aid := aid, idx := 0 } (.lf (.int n')) = some m2) : Pair m2 aid n' x := by
  obtain ⟨al, ha, rfl⟩ := setCell_whole rfl hs
  have := ha.symm.trans h; simp only [Option.some.injEq] at this; subst this
  simp [Pair, upd]

theorem Pair.setValue {m m2 : Mem} {aid : Nat} {n : Int} {x y : LV} (h : Pair m aid n x)
    (hs : setCell m { aid := aid, idx := 1 } (.lf y) = some m2) : Pair m2 aid n y := by
  obtain ⟨al, ha, rfl⟩ := setCell_whole rfl hs
  have := ha.symm.trans h; simp only [Option.some.injEq] at this; subst this
  simp [Pair, upd]

/-- A write to a counted allocation whose count is no smaller than its handles. -/
theorem Counts.write {m m2 : Mem} (h : Counts m) {a : Addr} {v : Val} {k : TK} {n : Int} {x : LV} {ts : List Nat}
    (hf : a.fld = none) (hs : setCell m a v = some m2) (hp : Pair m2 a.aid n x) (hc : Cover m a.aid k ts)
    (hn : (ts.length : Int) ≤ n) (hx : k = .counted → ∃ i, x = .int i) : Counts m2 := by
  obtain ⟨al, -, rfl⟩ := setCell_whole hf hs
  intro t r hl hk
  obtain ⟨h1, us, c, y, h2, h3, h4, h5⟩ := h t r hl hk
  by_cases he : r.aid = a.aid
  · have hkr := (hc t r hl he).1
    exact ⟨h1, ts, n, x, fun t' r' hl' ha' => by rw [hkr]; exact hc t' r' hl' (ha'.trans he), hn,
      by rw [he]; exact hp, by rw [hkr]; exact hx⟩
  · exact ⟨h1, us, c, y, h2, h3, by show upd m.allocs a.aid _ r.aid = _; rw [upd_other _ _ he]; exact h4, h5⟩

/-- A new handle, once the count has room for it. -/
theorem Counts.newHandle {m : Mem} (h : Counts m) {aid : Nat} {k : TK} {n : Int} {x : LV} {ts : List Nat}
    (hal : Pair m aid n x) (hc : Cover m aid k ts) (hn : (ts.length : Int) + 1 ≤ n)
    (hx : k = .counted → ∃ i, x = .int i) : Counts (Sem.newTok m k aid 1 2).1 := by
  have hc' : Cover (Sem.newTok m k aid 1 2).1 aid k (m.nextT :: ts) := by
    intro t r hl ha
    rcases live_newTok hl with ⟨rfl, rfl⟩ | ⟨hl, -⟩
    · exact ⟨rfl, List.mem_cons_self⟩
    · exact ⟨(hc t r hl ha).1, List.mem_cons_of_mem _ (hc t r hl ha).2⟩
  have hlen : (((m.nextT :: ts).length : Nat) : Int) ≤ n := by simp only [List.length_cons]; omega
  intro t r hl hk
  by_cases he : r.aid = aid
  · have hkr := (hc' t r hl he).1
    have hlo : r.lo = 1 := by
      rcases live_newTok hl with ⟨rfl, rfl⟩ | ⟨hl0, -⟩
      · rfl
      · exact (h t r hl0 hk).1
    exact ⟨hlo, _, n, x, fun t' r' hl' ha' => by rw [hkr]; exact hc' t' r' hl' (ha'.trans he), hlen,
      by rw [he]; exact hal, by rw [hkr]; exact hx⟩
  · rcases live_newTok hl with ⟨rfl, rfl⟩ | ⟨hl0, -⟩
    · exact absurd rfl he
    obtain ⟨h1, us, c, y, h2, h3, h4⟩ := h t r hl0 hk
    refine ⟨h1, us, c, y, fun t' r' hl' ha' => ?_, h3, h4⟩
    rcases live_newTok hl' with ⟨rfl, rfl⟩ | ⟨hl', -⟩
    · exact absurd ha'.symm he
    · exact h2 t' r' hl' ha'

/-- The cover after one of its handles is gone. -/
theorem Cover.kill {m : Mem} {aid : Nat} {k : TK} {ts : List Nat} (h : Cover m aid k ts) (t : Nat) :
    Cover (Sem.killTok m t) aid k (ts.erase t) := fun i r hl ha => by
  obtain ⟨hl, hne⟩ := live_killTok hl
  exact ⟨(h i r hl ha).1, (List.mem_erase_of_ne hne).mpr (h i r hl ha).2⟩

/-- What the invariant says of a live handle. -/
theorem TokInv.handle {K : List Nat} {m : Mem} (h : TokInv K m) {t : Nat} {tr : TokR} (hl : Live m.toks t tr)
    (hk : Handle tr.kind) : ∃ ts n x, tr.lo = 1 ∧ Cover m tr.aid tr.kind ts ∧ (ts.length : Int) ≤ n ∧
      Pair m tr.aid n x ∧ (tr.kind = .counted → ∃ i, x = .int i) := by
  obtain ⟨h1, ts, n, x, h2, h3, h4, h5⟩ := h.counts t tr hl hk
  exact ⟨ts, n, x, h1, h2, h3, h4, h5⟩

/-! What a node's cell holds. -/

/-- The value of a counted allocation is a number, or a live node that is in no other cell. -/
theorem TokInv.held {K : List Nat} {m : Mem} (h : TokInv K m) {aid : Nat} {n : Int} {x : LV} (hK : aid ∉ K)
    (hp : Pair m aid n x) : (∃ i, x = .int i) ∨
      ∃ t r, x = .tok t ∧ Live m.toks t r ∧ r.kind = .node ∧ r.home = aid ∧ InCells K m t := by
  have hl : isLive m aid = true := by unfold isLive; rw [show m.allocs aid = _ from hp]
  have hmem : Val.lf x ∈ [Val.lf (.int n), .lf x] := by simp
  rcases h.heap aid hK hl _ hp _ hmem with h1 | ⟨i, h1⟩ | ⟨⟨t, r, h1, h2, h3⟩, -⟩
  · cases h1
  · cases h1; exact Or.inl ⟨i, rfl⟩
  · cases h1
    obtain ⟨r', h4, h5, h6⟩ := (h.homes aid (Or.inr hl) _ hp _ hmem).2 t (by simp [Val.toks])
    rw [h2] at h4; cases h4
    exact Or.inr ⟨t, r, rfl, ⟨h2, h6⟩, h3, h5, aid, Or.inr hl, _, hp, _, hmem, by simp [Val.toks]⟩

/-- A token homed in one allocation is in no cell of another. -/
theorem TokBase.elsewhere {K : List Nat} {m : Mem} (h : TokBase K m) {t : Nat} {r : TokR} (hr : m.toks t = some r)
    {b : Nat} (hb : Holds K m b) (hne : b ≠ r.home) {al : Alloc} (hal : m.allocs b = some al) {w : Val}
    (hw : w ∈ al.cells) : t ∉ w.toks := fun ht => by
  obtain ⟨r', h1, h2, -⟩ := (h.homes b hb al hal w hw).2 t ht
  rw [hr] at h1; cases h1; exact hne h2.symm

theorem ResOK.contents {tk : Toks} {x : LV} (hx : (∃ i, x = .int i) ∨ ∃ t, x = .tok t ∧ TokVal tk .node (.tok t)) :
    ∃ v, contents x = .ok v ∧ v.toks = (Val.lf x).toks ∧ ResOK tk (.adt adtContents []) v := by
  have key : ∀ adts, builtinAdtsOK adts = true → ∃ d v0 v1, adts[adtContents]? = some d ∧
      d.variants = [v0, v1] ∧ v0.fields = [] ∧ v1.fields = [.base .node] := by
    intro adts hb
    simp only [builtinAdtsOK, contentsAre, Bool.and_eq_true] at hb
    have hb := hb.1.1.1
    split at hb
    · rename_i d hd
      simp only [beq_iff_eq] at hb
      cases hv : d.variants with
      | nil => rw [hv] at hb; cases hb
      | cons v0 rest =>
        cases rest with
        | nil => rw [hv] at hb; simp at hb
        | cons v1 rest =>
          rw [hv] at hb
          simp only [List.map_cons, List.cons.injEq, List.map_eq_nil_iff] at hb
          obtain ⟨h0, h1, rfl⟩ := hb
          exact ⟨d, v0, v1, hd, hv, h0, h1⟩
    · cases hb
  rcases hx with ⟨i, rfl⟩ | ⟨t, rfl, ht⟩
  · refine ⟨_, rfl, rfl, fun env _ _ _ _ _ hb => ?_⟩
    obtain ⟨d, v0, v1, h1, h2, h3, h4⟩ := key _ hb
    exact ⟨0, [], d, v0, h1, by rw [h2]; rfl, rfl, by rw [h3]; rfl, fun i h => by rw [h3] at h; cases h⟩
  · refine ⟨_, rfl, rfl, fun env _ _ _ _ hm hb => ?_⟩
    obtain ⟨d, v0, v1, h1, h2, h3, h4⟩ := key _ hb
    refine ⟨1, [.tok t], d, v1, h1, by rw [h2]; rfl, rfl, by rw [h4]; rfl, fun i h _ => ?_⟩
    have hi : i = 0 := by rw [h4] at h; simpa using h
    subst hi
    have : v1.fields[0] = .base .node := by simp [h4]
    rw [this]; subst hm; exact ht

/-! Using a reference to a handle. -/

/-- The type of the handles of kind `k`. -/
def HandleTy (b : Base) (k : TK) : Prop := (b = .counted ∧ k = .counted) ∨ (b = .node ∧ k = .node)

theorem HandleTy.handle {b k} (h : HandleTy b k) : Handle k := by rcases h with ⟨-, rfl⟩ | ⟨-, rfl⟩ <;> simp

theorem HandleTy.tok {b k tk t} (h : HandleTy b k) (ht : TokVal tk k (.tok t)) : BaseVal tk b (.tok t) := by
  rcases h with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ <;> exact ht

theorem HandleTy.untok {b k tk lv} (h : HandleTy b k) (ht : BaseVal tk b lv) : TokVal tk k lv := by
  rcases h with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩ <;> exact ht

theorem handle_access {b k} (hbk : HandleTy b k) {stk live st m vs S lt a l0} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs) (hlv : LVOK env fr ext m S (.ref .shr lt (.base b)) (.ref a l0))
    (hin : Val.lf (.ref a l0) ∈ vs) :
    Safe (handleCell m k (.lf (.ref a l0))) fun y =>
      y = (a, l0, tokCell y.2.2.2, y.2.2.2) ∧ ∃ r0 t, m.loans l0 = some r0 ∧ r0.kind = .shr ∧ r0.addr = a ∧
        ChainOK env fr ext m (· ∈ S lt) l0 ∧ a.aid ∈ allLa fr stk ∧
        cellAt m a = some (.lf (.tok t)) ∧ Live m.toks t y.2.2.2 ∧ y.2.2.2.kind = k ∧
        y.2.2.2.aid ∉ allLa fr stk ∧ y.2.2.2.aid < m.nextA ∧ isLive m y.2.2.2.aid = true ∧
        Inv env ext stk live st fr
          (revoke (revoke m (some l0) a false) (some l0) (tokCell y.2.2.2) false) := by
  obtain ⟨r0, t, h0, ha0, hk0, hadr, hch, hv0, hlive, hc, hK, tr, htr, hal⟩ :=
    heap_ref (by rcases hbk with ⟨rfl, -⟩ | ⟨rfl, -⟩ <;> simp) hI hlv
  have hrd : readCell m a = .ok (.lf (.tok t)) := readCell_ok hc (by simp)
  simp only [handleCell, useRef_ok hv0 hlive, res_bind_ok, hrd, asTok]
  by_cases hk : tr.kind = k
  · have hl : Live m.toks t tr := ⟨htr, hal⟩
    have hh : Handle tr.kind := hk ▸ hbk.handle
    have hlh := (hI.tok.counts.cells hl hh).1
    simp only [getTok, htr, hk, hal, bne_self_eq_false, Bool.false_eq_true, ite_false, ite_true,
      res_bind_ok, Res.ofBool, hlh]
    have hI2 := hI.heapop (w := false) hU h0 hv0 (fun h => by cases h)
      (fun h => by rw [hk0] at h; cases h) (by rw [hadr]; exact hK) (by rw [hadr]; exact hc) hl
      (Or.inr ⟨hh, rfl⟩)
    have hTa := hI.tok.aid t tr htr hal
    rw [hadr] at hI2
    exact ⟨rfl, r0, t, h0, hk0, hadr, hch, hK, hc, hl, hk, hTa.2, hTa.1, hlh, hI2⟩
  · simp only [getTok, htr, show (tr.kind != k) = true by simpa using hk, ite_true, res_bind_ok]
    exact Safe.stuck

/-- What an operation that gives no reference leaves. -/
def OwnPost (env : Env) (ext : Ext) (stk : List SFrame) (live : List Nat) (st : AState) (fr : Frame) (t : Ty)
    (r : Mem × Val) : Prop :=
  Inv env ext stk live st fr r.1 ∧ Flight (allLa fr stk) r.1 r.2.toks ∧ ResOK r.1.toks t r.2

/-- The count of a counted allocation set to a number no smaller than its handles. -/
theorem Inv.setCount {stk live st M M3} {aid : Nat} {k : TK} {ts : List Nat} {n n' : Int} {x : LV}
    (hI : Inv env ext stk live st fr M) (hnK : aid ∉ allLa fr stk) (hlt : aid < M.nextA)
    (hp : Pair M aid n x) (hc : Cover M aid k ts) (hn : (ts.length : Int) ≤ n') (hx : k = .counted → ∃ i, x = .int i)
    (hs : setCell M { aid := aid, idx := 0 } (.lf (.int n')) = some M3) :
    Inv env ext stk live st fr M3 := by
  have hnK' : ({ aid := aid, idx := 0 } : Addr).aid ∉ allLa fr stk := hnK
  have hlv : isLive M aid = true := by unfold isLive; rw [show M.allocs aid = _ from hp]
  exact hI.heap_write hnK' hlv hlt rfl rfl hs
    (hI.tok.setCell_heap' hnK' rfl hs (Or.inr ⟨_, rfl⟩) (hI.tok.counts.write rfl hs (hp.setCount hs) hc hn hx))
    (hI.hinv.write_int (Deact.refl _) rfl rfl hI.tok.heap hnK' rfl hs)

theorem share_safe {b k} (hbk : HandleTy b k) {stk live st m vs S lt a l0} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs) (hlv : LVOK env fr ext m S (.ref .shr lt (.base b)) (.ref a l0))
    (hin : Val.lf (.ref a l0) ∈ vs) :
    Safe (shareStep m k (.lf (.ref a l0))) (OwnPost env ext stk live st fr (tBase b)) := by
  simp only [shareStep]
  refine Safe.bind (handle_access hbk hI hU hlv hin) ?_
  rintro ⟨a', l', h, tr⟩ ⟨hx, r0, t, h0, hk0, hadr, hch, hK, hc, htr, htk, hnK, hlt, hlh, hI2⟩
  simp only [Prod.mk.injEq] at hx
  obtain ⟨e1, e2, e3, -⟩ := hx
  subst e1 e2 e3
  obtain ⟨M2, hM2⟩ : ∃ M2, M2 = revoke (revoke m (some l') a' false) (some l') (tokCell tr) false := ⟨_, rfl⟩
  simp only at hnK hlt hlh hI2 htr htk ⊢
  rw [← hM2] at hI2 ⊢
  obtain ⟨ts, n, x, -, hcov, hlen, hal, hxi⟩ := hI.tok.handle htr (htk ▸ hbk.handle)
  rw [htk] at hcov hxi
  have hal2 : Pair M2 tr.aid n x := by rw [hM2]; exact hal
  have hcov2 : Cover M2 tr.aid k ts := by rw [hM2]; exact hcov
  have hrd : readCell M2 { aid := (tokCell tr).aid, idx := 0 } = .ok (.lf (.int n)) := by
    simp [readCell, cellAt, tokCell, show M2.allocs tr.aid = _ from hal2]
  simp only [hrd, asInt, res_bind_ok]
  cases hs : setCell M2 { aid := (tokCell tr).aid, idx := 0 } (.lf (.int (n + 1))) with
  | none => exact Safe.stuck
  | some M3 =>
    have hlt2 : tr.aid < M2.nextA := by rw [hM2]; exact hlt
    have hI3 := hI2.setCount (aid := tr.aid) hnK hlt2 hal2 hcov2 (n' := n + 1) (by omega) hxi hs
    have hal3 : Pair M3 tr.aid (n + 1) x := hal2.setCount hs
    obtain ⟨al, -, hM3⟩ := setCell_whole rfl hs
    have hcov3 : Cover M3 tr.aid k ts := by rw [hM3]; exact hcov2
    have hA3 : tr.aid < M3.nextA := by rw [hM3]; exact hlt2
    have htok := hI3.tok
    have hst := TokStep.newTok (K := allLa fr stk) htok.toTokBase k tr.aid 1 2
    have hnums : k = .node ∨ NumsAt M3 tr.aid := by
      rcases hbk with ⟨-, rfl⟩ | ⟨-, rfl⟩
      · exact Or.inr (htok.nums (t := t) (r := tr) (by rw [hM3, hM2]; exact htr) (by rw [htk]; simp))
      · exact Or.inl rfl
    have hT4 : TokInv (allLa fr stk) (Sem.newTok M3 k tr.aid 1 2).1 :=
      ⟨htok.toTokBase.newTok hA3 hnK fun w => by rcases hbk.handle with rfl | rfl <;> simp [Whole] at w,
        htok.ivl.newOther htok.toTokBase (by rcases hbk.handle with rfl | rfl <;> simp [Part]) _ _ _,
        htok.heap.newTok htok.toTokBase hnums _ _,
        htok.counts.newHandle hal3 hcov3 (by omega) hxi⟩
    exact ⟨hI3.tokStep hst hT4, Flight.fresh htok hst (by simp [Val.toks]) (by simp [Val.toks]),
      ResOK.tok (hbk.tok (tokVal_new _ _ _ _ _))⟩

/-- The one reference argument of an operation on handles. -/
theorem handle_arg {b : Base} {b' : Builtin} {m vs avs cs}
    (hsig : (builtinSig b').params = [.leaf (.ref .shr (.v 0) (.base b))])
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig b').params.length)
    (hcs : argContribs env.adts (builtinSig b') avs = some cs) :
    ∃ (S : Lt → LSet) (lt : Lt) (a : Addr) (l0 : Nat), vs = [.lf (.ref a l0)] ∧
      LVOK env fr ext m S (.ref .shr lt (.base b)) (.ref a l0) := by
  rw [hsig] at hl
  obtain ⟨a0, rfl⟩ : ∃ a0, avs = [a0] := by
    match avs, hl with
    | [a0], _ => exact ⟨a0, rfl⟩
  obtain ⟨pv, rfl, h0⟩ := All2_one hvs
  have e0 := (argContribs_mem hcs (i := 0) (by simp [hsig]) (by simp)).1
  simp only [hsig, List.getElem_cons_zero] at e0
  obtain ⟨lt, a, l0, hty, rfl, hlv⟩ := ValOK_ref_pt e0 h0
  exact ⟨_, lt, a, l0, rfl, hlv⟩

theorem heapop_share {b : Builtin} (hb : b = .share ∨ b = .nodeShare) {stk live st m vs avs cs}
    (hI : Inv env ext stk live st fr m) (hU : Unpinned env stk fr live st m vs)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig b).params.length)
    (hcs : argContribs env.adts (builtinSig b) avs = some cs) :
    Safe (builtinStep m b vs) (OwnPost env ext stk live st fr (builtinSig b).result) := by
  rcases hb with rfl | rfl
  · obtain ⟨S, lt, a, l0, rfl, hlv⟩ := handle_arg rfl hvs hl hcs
    exact share_safe (Or.inl ⟨rfl, rfl⟩) hI hU hlv (by simp)
  · obtain ⟨S, lt, a, l0, rfl, hlv⟩ := handle_arg rfl hvs hl hcs
    exact share_safe (Or.inr ⟨rfl, rfl⟩) hI hU hlv (by simp)

/-! Giving up a handle. -/

/-- What `endStep` leaves: the invariant, and the value if the handle was the last, in no cell. -/
def EndPost (env : Env) (ext : Ext) (stk : List SFrame) (live : List Nat) (st : AState) (fr : Frame) (k : TK)
    (r : Mem × Option LV) : Prop :=
  Inv env ext stk live st fr r.1 ∧ ∀ x, r.2 = some x →
    (k = .counted → ∃ i, x = .int i) ∧ Flight (allLa fr stk) r.1 (Val.lf x).toks ∧
    ((∃ i, x = .int i) ∨ ∃ t, x = .tok t ∧ TokVal r.1.toks .node (.tok t))

theorem end_safe {b k} (hbk : HandleTy b k) {stk live st m v} (hI : Inv env ext stk live st fr m)
    (hfl : Flight (allLa fr stk) m v.toks) (harg : ArgOK m.toks (tBase b) v) :
    Safe (endStep m k v) (EndPost env ext stk live st fr k) := by
  obtain ⟨lv, rfl, hbv⟩ := harg
  obtain ⟨t, tr, rfl, hr, ha, hk⟩ := hbk.untok hbv
  have hl : Live m.toks t tr := ⟨hr, ha⟩
  obtain ⟨ts, n, x, -, hcov, hlen, hal, hxi⟩ := hI.tok.handle hl (hk ▸ hbk.handle)
  rw [hk] at hcov hxi
  have hmem := (hcov t tr hl rfl).2
  have halE : m.allocs tr.aid = _ := hal
  have hlv : isLive m tr.aid = true := by simp [isLive, halE]
  have h0 : readCell m { aid := tr.aid, idx := 0 } = .ok (.lf (.int n)) := by simp [readCell, cellAt, halE]
  have h1 : readCell m { aid := tr.aid, idx := 1 } = .ok (.lf x) := by simp [readCell, cellAt, halE]
  simp only [endStep, asTok, getTok_ok hr ha hk, res_bind_ok, hlv, h0, asInt, Bool.not_true,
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
      hI.tok.ivl.killOther (fun r e => by
        rw [hr] at e; cases e; rw [hk]; rcases hbk.handle with rfl | rfl <;> simp [Whole]),
      hI.tok.heap.killTok t, hI.tok.counts.killTok t⟩
  split
  · -- the last handle: nothing else names the allocation
    rename_i hn
    have hn1 : n = 1 := by simpa using hn
    have hnil : ts.erase t = [] := List.eq_nil_of_length_eq_zero (by omega)
    have hnone : ∀ i r, Live (Sem.killTok m t).toks i r → r.aid ≠ tr.aid := fun i r hl' he => by
      have := (hc1 i r hl' he).2; rw [hnil] at this; cases this
    simp only [h1, asLeaf, res_bind_ok]
    have hs := hsk.trans (TokStep.freeAlloc hK)
    have hT2 : TokInv (allLa fr stk) (Sem.freeAlloc (Sem.killTok m t) tr.aid) :=
      ⟨hT1.toTokBase.freeAlloc hK fun i r h2 h3 _ => hnone i r ⟨h2, h3⟩, hT1.ivl,
        hT1.heap.freeAlloc _, hT1.counts.freeAlloc fun i r hl' _ => hnone i r hl'⟩
    refine ⟨hI.tokStep hs hT2, fun y hy => ?_⟩
    cases hy
    refine ⟨hxi, ?_⟩
    have hp1 : Pair (Sem.killTok m t) tr.aid n x := hal
    rcases hT1.held hK hp1 with ⟨i, rfl⟩ | ⟨u, ru, rfl, hu, huk, huh, -⟩
    · exact ⟨Flight.nil, Or.inl ⟨i, rfl⟩⟩
    · refine ⟨⟨by simp [Val.toks], fun w hw hc => ?_⟩, Or.inr ⟨u, rfl, tokVal_of hu.1 hu.2 huk⟩⟩
      -- what the freed cell held is in no other cell
      simp only [Val.toks, List.mem_singleton] at hw; subst hw
      obtain ⟨b, hb, al, hal', w, hw, ht⟩ := hc
      obtain ⟨b', hb', -⟩ := (TokStep.freeAlloc (m := Sem.killTok m t) hK).gain _ ⟨b, hb, al, hal', w, hw, ht⟩
      by_cases hbe : b = tr.aid
      · subst hbe
        rcases hb with hb | hb
        · exact hK hb
        · simp only [isLive, freeAlloc_allocs, ite_true] at hb
          cases hm : (Sem.killTok m t).allocs tr.aid <;> simp [hm] at hb
      · exact hT2.toTokBase.elsewhere (r := ru) hu.1 hb (by rw [huh]; exact hbe) hal' hw ht
  · have hI1 := hI.tokStep hsk hT1
    cases hs : setCell (Sem.killTok m t) { aid := tr.aid, idx := 0 } (.lf (.int (n - 1))) with
    | none => exact Safe.stuck
    | some M3 =>
      exact ⟨hI1.setCount (aid := tr.aid) hK hA (show Pair (Sem.killTok m t) tr.aid n x from hal) hc1 (by omega) hxi hs,
        fun x hx => by cases hx⟩

theorem heapop_finish {stk live st m vs} (hI : Inv env ext stk live st fr m)
    (hfl : Flight (allLa fr stk) m (vs.flatMap Val.toks))
    (hargs : All2 (ArgOK m.toks) (builtinSig .finish).params vs) :
    Safe (builtinStep m .finish vs) (OwnPost env ext stk live st fr (builtinSig .finish).result) := by
  obtain ⟨v, rfl, harg⟩ := All2_one hargs
  simp only [builtinStep]
  refine Safe.bind (end_safe (Or.inl ⟨rfl, rfl⟩) hI (by simpa using hfl) harg) ?_
  rintro ⟨m1, x⟩ ⟨hI1, hx⟩
  cases x with
  | none => exact ⟨hI1, Flight.nil, ResOK.int 0⟩
  | some x =>
    obtain ⟨i, rfl⟩ := (hx x rfl).1 rfl
    exact ⟨hI1, Flight.nil, ResOK.int i⟩

theorem heapop_nodeEnd {stk live st m vs} (hI : Inv env ext stk live st fr m)
    (hfl : Flight (allLa fr stk) m (vs.flatMap Val.toks))
    (hargs : All2 (ArgOK m.toks) (builtinSig .nodeEnd).params vs) :
    Safe (builtinStep m .nodeEnd vs) (OwnPost env ext stk live st fr (builtinSig .nodeEnd).result) := by
  obtain ⟨v, rfl, harg⟩ := All2_one hargs
  simp only [builtinStep]
  refine Safe.bind (end_safe (Or.inr ⟨rfl, rfl⟩) hI (by simpa using hfl) harg) ?_
  rintro ⟨m1, x⟩ ⟨hI1, hx⟩
  cases x with
  | none =>
    obtain ⟨v, h1, h2, h3⟩ := ResOK.contents (tk := m1.toks) (x := .int 0) (Or.inl ⟨0, rfl⟩)
    simp only [Option.getD_none, h1, res_bind_ok]
    exact ⟨hI1, by rw [h2]; exact Flight.nil, h3⟩
  | some x =>
    obtain ⟨-, hf, hc⟩ := hx x rfl
    obtain ⟨v, h1, h2, h3⟩ := ResOK.contents hc
    simp only [Option.getD_some, h1, res_bind_ok]
    exact ⟨hI1, by rw [h2]; exact hf, h3⟩

/-! Changing what a node's cell holds. -/

/-- Homing a value in flight before it is stored. -/
theorem TokInv.rehome {K : List Nat} {m : Mem} (h : TokInv K m) {v : Val} (hfl : Flight K m v.toks) (aid : Nat) :
    TokInv K (setHomes m v aid) where
  homes := by
    intro b hb al hal w hw
    obtain ⟨hnd, hall⟩ := h.homes b hb al hal w hw
    refine ⟨hnd, fun t ht => ?_⟩
    obtain ⟨r, hr, hh⟩ := hall t ht
    have htv : t ∉ v.toks := fun htv => hfl.2 t htv ⟨b, hb, al, hal, w, hw, ht⟩
    exact ⟨r, by rw [setHomes_toks_eq]; simp [hr, htv], hh⟩
  fresh := fun t ht => by rw [setHomes_toks_eq]; simp [h.fresh t ht]
  aid := fun t r' h1 h2 => by
    obtain ⟨r, hr, -, ha, hd, -⟩ := setHomes_toks_some h1
    rw [hd]; exact h.aid t r hr (ha ▸ h2)
  live := fun t r' h1 h2 h3 => by
    obtain ⟨r, hr, hk, ha, hd, -⟩ := setHomes_toks_some h1
    rw [hd]; exact h.live t r hr (ha ▸ h2) (hk ▸ h3)
  uniq := fun t t' r1 r2 h1 h2 a1 a2 w1 w2 hd => by
    obtain ⟨r, hr, hk, ha, hd1, -⟩ := setHomes_toks_some h1
    obtain ⟨r', hr', hk', ha', hd2, -⟩ := setHomes_toks_some h2
    exact h.uniq t t' r r' hr hr' (ha ▸ a1) (ha' ▸ a2) (hk ▸ w1) (hk' ▸ w2) (by rw [← hd1, ← hd2, hd])
  ivl := h.ivl.setHomes v aid
  heap := h.heap.of (TokMap.setHomes m v aid) fun b hb _ => ⟨hb, rfl⟩
  counts := h.counts.of (fun _ _ hl => live_setHomes hl) fun _ _ _ _ => rfl

theorem TokStep.rehome {K : List Nat} {m : Mem} {v : Val} (hfl : Flight K m v.toks) (aid : Nat) :
    TokStep K m (setHomes m v aid) :=
  ⟨rfl, rfl, Nat.le_refl _, fun _ _ => rfl, id,
   fun t ht => by
     have : t ∉ v.toks := fun h => hfl.2 t h ht.incells
     rw [setHomes_toks_eq]; cases m.toks t <;> simp [this],
   fun _ h => h, Nat.le_refl _,
   fun t r h _ => by obtain ⟨r0, h0, -⟩ := setHomes_toks_some h; exact ⟨r0, h0⟩,
   fun _ _ h => (RefAt.loans_congr rfl).mp h, fun _ _ => rfl, fun _ _ h => h⟩

theorem setCell_setHomes {m m2 : Mem} {a : Addr} {v : Val} (w : Val) (aid : Nat) (hf : a.fld = none)
    (hs : setCell m a v = some m2) : setCell (setHomes m w aid) a v = some (setHomes m2 w aid) := by
  obtain ⟨al, old, -, ha, hold, -, -⟩ := setCell_some hs
  obtain ⟨al', ha', rfl⟩ := setCell_whole hf hs
  rw [ha] at ha'; cases ha'
  simp only [Sem.setCell, setHomes_allocs, ha, hold, hf, Option.bind_eq_bind, Option.bind_some]
  rfl

/-- What may be put in a node's cell: a number, or a live node in flight. -/
def Puts (K : List Nat) (m : Mem) (x : LV) : Prop :=
  (∃ i, x = .int i) ∨ ∃ t, x = .tok t ∧ TokVal m.toks .node (.tok t) ∧ ¬ InCells K m t

theorem swap_safe {stk live st m vs S lt a l0 x} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs) (hlv : LVOK env fr ext m S (.ref .shr lt (.base .node)) (.ref a l0))
    (hin : Val.lf (.ref a l0) ∈ vs) (hx : Puts (allLa fr stk) m x) :
    Safe (swapStep m (.lf (.ref a l0)) x) (OwnPost env ext stk live st fr (.adt adtContents [])) := by
  simp only [swapStep]
  refine Safe.bind (handle_access (Or.inr ⟨rfl, rfl⟩) hI hU hlv hin) ?_
  rintro ⟨a', l', h, tr⟩ ⟨hxe, r0, t, h0, hk0, hadr, hch, hK, hc, htr, htk, hnK, hlt, hlh, hI2⟩
  simp only [Prod.mk.injEq] at hxe
  obtain ⟨e1, e2, e3, -⟩ := hxe
  subst e1 e2 e3
  obtain ⟨M2, hM2⟩ : ∃ M2, M2 = revoke (revoke m (some l') a' false) (some l') (tokCell tr) false := ⟨_, rfl⟩
  simp only at hnK hlt hlh hI2 htr htk ⊢
  rw [← hM2] at hI2 ⊢
  obtain ⟨ts, n, old, hlo, hcov, hlen, hal, -⟩ := hI.tok.handle htr (htk ▸ Or.inr rfl)
  rw [htk] at hcov
  have hcell : tokCell tr = { aid := tr.aid, idx := 1 } := by simp [tokCell, hlo]
  rw [hcell]
  have hin2 : ∀ u, InCells (allLa fr stk) M2 u → InCells (allLa fr stk) m u := by rw [hM2]; exact fun _ h => h
  have hal2 : Pair M2 tr.aid n old := by rw [hM2]; exact hal
  have hcov2 : Cover M2 tr.aid .node ts := by rw [hM2]; exact hcov
  have hlt2 : tr.aid < M2.nextA := by rw [hM2]; exact hlt
  have hx2 : Puts (allLa fr stk) M2 x := by
    rcases hx with h | ⟨u, h1, h2, h3⟩
    · exact Or.inl h
    · exact Or.inr ⟨u, h1, by rw [hM2]; exact h2, fun h => h3 (hin2 u h)⟩
  clear hM2
  have hrd : readCell M2 { aid := tr.aid, idx := 1 } = .ok (.lf old) := by
    simp [readCell, cellAt, show M2.allocs tr.aid = _ from hal2]
  simp only [hrd, asLeaf, res_bind_ok]
  cases hs : setCell M2 { aid := tr.aid, idx := 1 } (.lf x) with
  | none =>
    cases old <;> exact Safe.stuck
  | some M3 =>
    -- the new contents are homed first, then stored
    have hfl : Flight (allLa fr stk) M2 (Val.lf x).toks := by
      rcases hx2 with ⟨i, rfl⟩ | ⟨u, rfl, -, h3⟩
      · exact Flight.nil
      · exact ⟨by simp [Val.toks], fun w hw => by simp only [Val.toks, List.mem_singleton] at hw; subst hw; exact h3⟩
    have hs' := setCell_setHomes (.lf x) tr.aid rfl hs
    have hIh := hI2.tokStep (TokStep.rehome hfl tr.aid) (hI2.tok.rehome hfl tr.aid)
    have halh : Pair (setHomes M2 (.lf x) tr.aid) tr.aid n old := hal2
    have hcovh : Cover (setHomes M2 (.lf x) tr.aid) tr.aid .node ts := fun u r hl ha => by
      obtain ⟨r0, h1, k, a, -⟩ := live_setHomes hl
      rw [k]; exact hcov2 u r0 h1 (a ▸ ha)
    have hheld := hIh.tok.held hnK halh
    have hnew : HomeOK (setHomes M2 (.lf x) tr.aid).toks tr.aid (.lf x) ∧
        (Val.lf x = .uninit ∨ (∃ i, Val.lf x = .lf (.int i)) ∨ NodeIn (setHomes M2 (.lf x) tr.aid).toks tr.aid (.lf x)) := by
      rcases hx2 with ⟨i, rfl⟩ | ⟨u, rfl, ⟨_, r, he, h1, h2, h3⟩, -⟩
      · exact ⟨HomeOK_nil rfl, Or.inr (Or.inl ⟨i, rfl⟩)⟩
      · cases he
        have hu : (setHomes M2 (.lf (.tok u)) tr.aid).toks u = some { r with home := tr.aid } := by
          rw [setHomes_toks_eq, h1]; simp [Val.toks]
        refine ⟨⟨by simp [Val.toks], fun w hw => ?_⟩, Or.inr (Or.inr ⟨⟨u, _, rfl, hu, h3⟩, fun w r' hl ha => (hcovh w r' hl ha).1⟩)⟩
        simp only [Val.toks, List.mem_singleton] at hw; subst hw
        exact ⟨_, hu, rfl, h2⟩
    have hnK' : ({ aid := tr.aid, idx := 1 } : Addr).aid ∉ allLa fr stk := hnK
    have hT3 : TokInv (allLa fr stk) (setHomes M3 (.lf x) tr.aid) :=
      hIh.tok.setCell_heapV hnK' rfl hs' hnew.1 hnew.2
        (hIh.tok.counts.write rfl hs' (halh.setValue hs') hcovh hlen fun h => by cases h)
    have hlvh : isLive (setHomes M2 (.lf x) tr.aid) tr.aid = true := by
      simp [isLive, show M2.allocs tr.aid = _ from hal2]
    have hH3 : HeapInv (setHomes M3 (.lf x) tr.aid) := by
      refine hIh.hinv.write_off hIh.tok.heap hnK' hs' fun d rd p rp h1 h2 h3 hw hv hl hov => ?_
      obtain ⟨u, ur, -, c2, c3, c4, -⟩ := hIh.hinv d rd p rp h1 h2 h3 hw hv hl
      have he : ur.aid = tr.aid := by simp [Addr.overlap, c4] at hov; exact hov.1.1
      have := (hcovh u ur c2 he).1
      rcases c3 with c3 | ⟨c3, -⟩ <;> rw [c3] at this <;> cases this
    have hI3 := hIh.heap_write hnK' hlvh hlt2 rfl
      (by rcases hx2 with ⟨i, rfl⟩ | ⟨u, rfl, -⟩ <;> rfl) hs' hT3 hH3
    have hold : (∃ i, old = .int i) ∨ ∃ u, old = .tok u ∧ TokVal (setHomes M3 (.lf x) tr.aid).toks .node (.tok u) := by
      rcases hheld with h | ⟨u, r, rfl, hu, huk, -⟩
      · exact Or.inl h
      · obtain ⟨al, -, hM3⟩ := setCell_whole rfl hs'
        exact Or.inr ⟨u, rfl, by rw [hM3]; exact tokVal_of hu.1 hu.2 huk⟩
    obtain ⟨v, e1, e2, e3⟩ := ResOK.contents hold
    simp only [e1, res_bind_ok]
    refine ⟨hI3, ?_, e3⟩
    rw [e2]
    rcases hheld with ⟨i, rfl⟩ | ⟨u, r, rfl, hu, huk, huh, huc⟩
    · exact Flight.nil
    · refine ⟨by simp [Val.toks], fun z hz hc => ?_⟩
      -- the old contents are in no cell now: this one holds `x`, and they had no other home
      simp only [Val.toks, List.mem_singleton] at hz; subst hz
      obtain ⟨b, hb, al, hal', w, hw, ht⟩ := hc
      by_cases hbe : b = tr.aid
      · subst hbe
        have := hal'.symm.trans (halh.setValue hs'); simp only [Option.some.injEq] at this; subst this
        simp only [List.mem_cons, List.not_mem_nil, or_false] at hw
        rcases hw with rfl | rfl
        · simp [Val.toks] at ht
        · exact hfl.2 z ht ((TokStep.rehome hfl tr.aid).gain z huc)
      · have hu3 : (setHomes M3 (.lf x) tr.aid).toks z = some r := by
          obtain ⟨al, -, hM3⟩ := setCell_whole rfl hs'
          rw [hM3]; exact hu.1
        exact hT3.toTokBase.elsewhere hu3 hb (by rw [huh]; exact hbe) hal' hw ht

theorem heapop_nodeTake {stk live st m vs avs cs} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs)
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig .nodeTake).params.length)
    (hcs : argContribs env.adts (builtinSig .nodeTake) avs = some cs) :
    Safe (builtinStep m .nodeTake vs) (OwnPost env ext stk live st fr (builtinSig .nodeTake).result) := by
  obtain ⟨S, lt, a, l0, rfl, hlv⟩ := handle_arg rfl hvs hl hcs
  exact swap_safe hI hU hlv (by simp) (Or.inl ⟨0, rfl⟩)

theorem heapop_nodeSet {stk live st m vs avs cs} (hI : Inv env ext stk live st fr m)
    (hU : Unpinned env stk fr live st m vs) (hfl : Flight (allLa fr stk) m (vs.flatMap Val.toks))
    (hvs : All2 (fun (av : AV) v => ValOK env fr ext m av.set av.ty v) avs vs)
    (hl : avs.length = (builtinSig .nodeSet).params.length)
    (hcs : argContribs env.adts (builtinSig .nodeSet) avs = some cs) :
    Safe (builtinStep m .nodeSet vs) (OwnPost env ext stk live st fr (builtinSig .nodeSet).result) := by
  obtain ⟨a0, a1, rfl⟩ : ∃ a0 a1, avs = [a0, a1] := by
    match avs, hl with
    | [a0, a1], _ => exact ⟨a0, a1, rfl⟩
  obtain ⟨pv, xv, rfl, h0, h1⟩ := All2_two hvs
  have e0 := (argContribs_mem hcs (i := 0) (by simp [builtinSig]) (by simp)).1
  have e1 : (tBase .node).erase = a1.ty.erase := (argContribs_mem hcs (i := 1) (by simp [builtinSig]) (by simp)).1
  simp only [builtinSig, List.getElem_cons_zero] at e0
  obtain ⟨lt, a, l0, hty, rfl, hlv⟩ := ValOK_ref_pt e0 h0
  obtain ⟨_, rfl, t, r, rfl, hr⟩ := ValOK_base (b := .node) (by rw [← e1]; rfl) h1
  simp only [builtinStep, asTok, res_bind_ok]
  exact swap_safe hI hU hlv (by simp) (Or.inr ⟨t, rfl, ⟨t, r, rfl, hr⟩, hfl.2 t (by simp [Val.toks])⟩)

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
  refine Safe.bind (handle_access (Or.inl ⟨rfl, rfl⟩) hI hU hlv (by simp)) ?_
  rintro ⟨a', l', h, tr⟩ ⟨hx, r0, t, h0, hk0, hadr, hch, hK, hc, htr, htk, hnK, hlt, hlh, hI2⟩
  simp only [Prod.mk.injEq] at hx
  obtain ⟨e1, e2, e3, -⟩ := hx
  subst e1 e2 e3
  obtain ⟨-, hlo, n, x, hal, hxi⟩ := hI.tok.counts.cells htr (Or.inl htk)
  simp only at hlo hal
  obtain ⟨x, rfl⟩ := hxi htk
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
