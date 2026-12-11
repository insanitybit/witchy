import Borrowck.Proof.Access

/-! Cells: writes, the typing of a place's cell, new loans and allocations. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem setCell_some {m : Mem} {a : Addr} {v : Val} {m' : Mem} (h : setCell m a v = some m') :
    ∃ al old nv, m.allocs a.aid = some al ∧ al.cells[a.idx]? = some old ∧
      m' = { m with allocs := upd m.allocs a.aid (some { al with cells := al.cells.set a.idx nv }) } ∧
      ((a.fld = none ∧ nv = v) ∨
       (∃ i t fs x, a.fld = some i ∧ old = .con t fs ∧ v = .lf x ∧ i < fs.length ∧
          nv = .con t (fs.set i x))) := by
  unfold setCell at h
  cases hal : m.allocs a.aid with
  | none => simp [hal] at h
  | some al =>
    cases hold : al.cells[a.idx]? with
    | none => simp [hal, hold] at h
    | some old =>
      refine ⟨al, old, ?_⟩
      simp only [hal, hold, Option.bind_eq_bind, Option.bind_some] at h
      cases hf : a.fld with
      | none =>
        simp only [hf, Option.some.injEq] at h
        exact ⟨v, rfl, hold, h.symm, Or.inl ⟨rfl, rfl⟩⟩
      | some i =>
        simp only [hf] at h
        cases old with
        | con t fs =>
          cases v with
          | lf x =>
            simp only at h
            split at h
            · rename_i hi
              simp only [Option.some.injEq] at h
              exact ⟨_, rfl, hold, h.symm, Or.inr ⟨i, t, fs, x, rfl, rfl, rfl, hi, rfl⟩⟩
            · simp at h
          | _ => simp at h
        | _ => simp at h

@[simp] theorem upd_same {α} (f : Nat → α) k v : upd f k v k = v := by simp [upd]
theorem upd_other {α} (f : Nat → α) {k k'} v (h : k' ≠ k) : upd f k v k' = f k' := by simp [upd, h]

theorem cellAt_other {m : Mem} {aid : Nat} {al : Alloc} {b : Addr} (h : b.aid ≠ aid) :
    cellAt { m with allocs := upd m.allocs aid (some al) } b = cellAt m b := by
  simp [cellAt, upd_other _ _ h]

/-- The cell of a one-cell allocation. -/
theorem cellAt_one_none {m : Mem} {aid : Nat} {live : Bool} {v : Val}
    (h : m.allocs aid = some { live, cells := [v] }) : cellAt m { aid, idx := 0, fld := none } = some v := by
  simp [cellAt, h]

theorem cellAt_one_con {m : Mem} {aid : Nat} {live : Bool} {t : Nat} {fs : List LV} {i : Nat}
    (h : m.allocs aid = some { live, cells := [.con t fs] }) :
    cellAt m { aid, idx := 0, fld := some i } = (fs[i]?).map Val.lf := by
  simp [cellAt, h]

theorem cellAt_one_uninit {m : Mem} {aid : Nat} {live : Bool} {fld : Option Nat}
    (h : m.allocs aid = some { live, cells := [.uninit] }) :
    cellAt m { aid, idx := 0, fld } = some .uninit := by
  cases fld <;> simp [cellAt, h]

/-! The type of a place of a local. -/

theorem placeInfo_local {adts : List AdtDecl} {locals : List Local} {x : Nat} {pf : Option Nat}
    {pi : PlaceInfo} (h : placeInfo adts locals { root := x, pf } = some pi) :
    ∃ loc, locals[x]? = some loc ∧
      ((pf = none ∧ pi.ty = loc.ty) ∨
       (∃ i f, pf = some i ∧ loc.ty.field adts i = some f ∧ pi.ty = .leaf f)) := by
  simp only [placeInfo, Option.bind_eq_bind] at h
  cases hl : locals[x]? with
  | none => simp [hl] at h
  | some loc =>
    refine ⟨loc, rfl, ?_⟩
    simp only [hl, Option.bind_some] at h
    cases pf with
    | none =>
      simp at h; subst h; exact Or.inl ⟨rfl, rfl⟩
    | some i =>
      cases hf : loc.ty.field adts i with
      | none => simp [hf] at h
      | some f =>
        simp [hf] at h; subst h; exact Or.inr ⟨i, f, rfl, hf, rfl⟩

theorem local_eq {env : Env} {x : Nat} {loc : Local} (h : env.locals[x]? = some loc) :
    env.local x = loc := by
  simp [Env.local, Env.locals] at h ⊢
  simp [h]

theorem field_some {adts : List AdtDecl} {a : Nat} {args : List Lt} {i : Nat} {f : Leaf}
    (h : (Ty.adt a args).field adts i = some f) :
    ∃ d vr g, adts[a]? = some d ∧ d.variants = [vr] ∧ vr.fields[i]? = some g ∧ f = g.subst args := by
  simp only [Ty.field, fieldLeaf, recordFields] at h
  cases hd : adts[a]? with
  | none => simp [hd] at h
  | some d =>
    obtain ⟨name, np, vs⟩ := d
    match vs, h with
    | [vr], h =>
      simp only [hd] at h
      cases hg : vr.fields[i]? with
      | none => simp [hg] at h
      | some g =>
        simp [hg] at h
        exact ⟨_, vr, g, rfl, rfl, hg, h.symm⟩
    | [], h => simp [hd] at h
    | _ :: _ :: _, h => simp [hd] at h

theorem PtVal_of_ValOK {lo tk S} {t : Ty} {pt : Pointee} {v : Val} (ht : t.toPointee = some pt)
    (hok : ptOK env.adts pt = true) (hv : ValOK env fr ext lo tk S t v) : PtVal env.adts pt v := by
  cases t with
  | leaf l =>
    cases l with
    | base b =>
      simp [Ty.toPointee] at ht; subst ht
      simp only [ptOK, beq_iff_eq] at hok; subst hok
      obtain ⟨lv, rfl, n, rfl⟩ := hv
      exact ⟨n, rfl⟩
    | ref k l p => simp [Ty.toPointee] at ht
  | adt a args =>
    simp [Ty.toPointee] at ht; subst ht
    obtain ⟨tag, fs, d, vr, h1, h2, h3, h4, h5⟩ := hv
    refine ⟨tag, fs, d, vr, h1, h2, h3, h4, ?_⟩
    intro lv hlv
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hlv
    have hf := h5 i (h4 ▸ hi) hi
    simp only [ptOK, Bool.and_eq_true, List.isEmpty_iff, h1, List.all_eq_true] at hok
    have hfi : vr.fields[i] = .base .int := by
      have := hok.2 vr (List.mem_of_getElem? h2) _ (List.getElem_mem (h4 ▸ hi : i < vr.fields.length))
      simpa using this
    rw [hfi] at hf
    obtain ⟨n, hn⟩ := hf
    exact ⟨n, hn⟩

/-- The cell of a borrowable place of a local holding a well-typed value has the place's
pointee type. -/
theorem place_cell {m : Mem} {x : Nat} {pf : Option Nat} {pi : PlaceInfo} {pt : Pointee} {lo tk S}
    {live : Bool} {v : Val} (hal : m.allocs (fr.addr x pf).aid = some { live, cells := [v] })
    (hv : ValOK env fr ext lo tk S (env.local x).ty v)
    (hpi : placeInfo env.adts env.locals { root := x, pf } = some pi)
    (hpt : pi.ty.toPointee = some pt) (hok : ptOK env.adts pt = true) :
    ∃ w, cellAt m (fr.addr x pf) = some w ∧ PtVal env.adts pt w := by
  obtain ⟨loc, hloc, hcase⟩ := placeInfo_local hpi
  rw [local_eq hloc] at hv
  simp only [Frame.addr] at hal ⊢
  rcases hcase with ⟨rfl, hty⟩ | ⟨i, f, rfl, hf, hty⟩
  · rw [hty] at hpt
    exact ⟨v, cellAt_one_none hal, PtVal_of_ValOK hpt hok hv⟩
  · rw [hty] at hpt
    cases f with
    | ref k l p => simp [Ty.toPointee] at hpt
    | base b =>
      simp [Ty.toPointee] at hpt; subst hpt
      simp only [ptOK, beq_iff_eq] at hok; subst hok
      cases hlt : loc.ty with
      | leaf t => rw [hlt] at hf; simp [Ty.field] at hf
      | adt a args =>
        rw [hlt] at hf hv
        obtain ⟨d, vr, g, hd, hvr, hg, hfg⟩ := field_some hf
        obtain ⟨tag, fs, d', vr', h1, h2, h3, h4, h5⟩ := hv
        rw [hd] at h1; cases h1
        rw [hvr] at h2
        have htag : tag = 0 := by
          cases tag with
          | zero => rfl
          | succ n => simp at h2
        subst htag
        simp at h2; subst h2
        obtain ⟨hi, rfl⟩ := List.getElem?_eq_some_iff.mp hg
        have hf' := h5 i hi (h4 ▸ hi)
        rw [← hfg] at hf'
        obtain ⟨n, hn⟩ : ∃ n, fs[i] = .int n := hf'
        refine ⟨.lf (.int n), ?_, n, rfl⟩
        rw [h3] at hal
        rw [cellAt_one_con hal]
        simp [List.getElem?_eq_getElem (h4 ▸ hi : i < fs.length), hn]

end Borrowck.Proof
