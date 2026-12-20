import Borrowck.Proof.Eval

/-! The abstract order, joins and the loop's stability test. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof
open Sem

variable {env : Env} {fr : Frame} {ext : Ext}

theorem Weaker.refl (st : AState) : Weaker env st st := fun x _ => ⟨id, fun _ _ h => h⟩

theorem Weaker.trans {a b c : AState} (h1 : Weaker env a b) (h2 : Weaker env b c) : Weaker env a c :=
  fun x hx => ⟨fun h => (h1 x hx).1 ((h2 x hx).1 h),
    fun lt n h => (h2 x hx).2 lt n ((h1 x hx).2 lt n h)⟩

/-- A weaker state keeps the invariant. -/
theorem FInv.weaker {L st st' m} (hI : FInv env ext L st fr m) (hw : Weaker env st st')
    (hwf : StWF env st') : FInv env ext L st' fr m where
  mem := hI.mem
  wf := hwf
  held := by
    intro x hx hxl hy
    obtain ⟨v, h1, h2⟩ := hI.held x hx hxl ((hw x hx).1 hy)
    exact ⟨v, h1, ValOK_mono (fun lt n h => (hw x hx).2 lt n h) h2⟩
  tgt := by
    intro x hx hxl hy v hv b as a l r hleaf hlr hact hra
    exact (hI.tgt x hx hxl ((hw x hx).1 hy) v hv b as a l r hleaf hlr hact hra).mono
      fun lt n h => (hw x hx).2 lt n h

/-- At a live local initialized in `st'`, an invariant slot's set is no larger than in `st`. -/
def WeakerW (env : Env) (L : List Nat) (st st' : AState) : Prop :=
  ∀ x, x < env.N → x ∈ L → (getH st' x).init = .yes → ∀ j, (env.local x).ty.slotInv env.adts j = true →
    ∀ n, n ∈ (getH st' x).set (.v j) → n ∈ (getH st x).set (.v j)

theorem WeakerW.refl (L : List Nat) (st : AState) : WeakerW env L st st := fun _ _ _ _ _ _ _ h => h

theorem WeakerW.trans {L : List Nat} {a b c : AState} (h1 : WeakerW env L a b) (h2 : WeakerW env L b c)
    (hw : Weaker env b c) : WeakerW env L a c :=
  fun x hx hxl hi j hj n hn => h1 x hx hxl ((hw x hx).1 hi) j hj n (h2 x hx hxl hi j hj n hn)

theorem WeakerW.anti {L L' : List Nat} {a b : AState} (h : WeakerW env L a b) (hl : ∀ x ∈ L', x ∈ L) :
    WeakerW env L' a b :=
  fun x hx hxl => h x hx (hl x hxl)

theorem WInc.mono {env' : Env} {fr' : Frame} {ext' : Ext} {S S' T T' : LSet}
    (h : WInc env fr ext S env' fr' ext' S') (hS : ∀ n ∈ T, n ∈ S) (hS' : ∀ n ∈ S', n ∈ T') :
    WInc env fr ext T env' fr' ext' T' :=
  ⟨fun L hL k a pt hw => let ⟨L', h1, h2⟩ := h.1 L (hS L hL) k a pt hw; ⟨L', hS' L' h1, h2⟩,
   fun L hL rp rd pos hp => let ⟨L', h1, h2⟩ := h.2 L (hS L hL) rp rd pos hp; ⟨L', hS' L' h1, h2⟩⟩

theorem mem_enumL {α} {l : List α} {i : Nat} (h : i < l.length) : (i, l[i]) ∈ enumL l := by
  unfold enumL
  rw [List.mem_iff_getElem]
  exact ⟨i, by simp [h], by simp⟩

/-- A pointee lifetime of a `&mut` leaf is an invariant slot of the holder's type. -/
theorem MutAt_slotInv {adts : List AdtDecl} {ty : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (hm : MutAt adts ty v pt a l) {i j : Nat} (hi : pt.lts[i]? = some (.v j)) : ty.slotInv adts j = true := by
  cases ty with
  | leaf t =>
    cases t with
    | base b => exact hm.elim
    | ref k lt p =>
      cases k
      · exact hm.elim
      · obtain ⟨rfl, -⟩ := hm
        cases pt with
        | base b => simp [Pointee.lts] at hi
        | adt a as =>
          simp only [Pointee.lts] at hi
          obtain ⟨hi1, hi2⟩ := List.getElem?_eq_some_iff.mp hi
          simp only [Ty.slotInv, Ty.occ, List.any_eq_true]
          refine ⟨(.v j, true), ?_, by simp⟩
          refine List.mem_cons_of_mem _ (List.mem_map.mpr ⟨(i, as[i]), mem_enumL hi1, ?_⟩)
          simp [hi2]
  | adt b as =>
    obtain ⟨tag, fs, d, vr, f, lt, p, hd, hvr, -, hf, rfl, -⟩ := hm
    cases p with
    | base bb => simp [Pointee.subst, Pointee.lts] at hi
    | adt a' as' =>
      simp only [Pointee.subst, Pointee.lts, List.getElem?_map] at hi
      cases h0 : as'[i]? with
      | none => simp [h0] at hi
      | some lt0 =>
        rw [h0] at hi
        simp only [Option.map_some, Option.some.injEq] at hi
        cases lt0 with
        | static => simp [Lt.subst] at hi
        | v j' =>
          simp only [Lt.subst, List.getD_eq_getElem?_getD] at hi
          cases h1 : as[j']? with
          | none => simp [h1] at hi
          | some lj =>
            rw [h1] at hi
            simp only [Option.getD_some] at hi
            subst hi
            obtain ⟨hj1, hj2⟩ := List.getElem?_eq_some_iff.mp h1
            have hinv : adtInv adts (adts.length + 1) b j' = true := by
              simp only [adtInv, List.any_eq_true]
              refine ⟨.ref .mut lt (.adt a' as'),
                mem_adtFields hd (List.mem_of_getElem? hvr) (List.mem_of_getElem? hf), ?_⟩
              simp only [Pointee.lts, List.contains_iff_mem]
              exact List.mem_of_getElem? h0
            simp only [Ty.slotInv, Ty.occ, List.any_eq_true]
            refine ⟨(.v j, true), List.mem_map.mpr ⟨(j', as[j']), mem_enumL hj1, ?_⟩, by simp⟩
            simp [hj2, hinv]

theorem InvW.weaker {stk L st st' m} (h : InvW (⟨env, ext, L, st, fr⟩ :: stk) m) (hw : Weaker env st st')
    (hww : WeakerW env L st st') (hla : fr.la.length = env.N) :
    InvW (⟨env, ext, L, st', fr⟩ :: stk) m := by
  intro H hH x hx hxl hxi v hv
  rcases List.mem_cons.mp hH with rfl | hH
  · have hxi0 := (hw x hx).1 hxi
    have hv0 := h _ List.mem_cons_self x hx hxl hxi0 v hv
    intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
    have hxs : ∀ n ∈ (getH st' x).set lh, n ∈ (getH st x).set lh := by
      cases lh with
      | static => intro n hn; simp [Holder.set] at hn
      | v j => exact hww x hx hxl hxi j (MutAt_slotInv hmut h1)
    have hxs' : ∀ n ∈ (getH st x).set lh, n ∈ (getH st' x).set lh := fun n hn => (hw x hx).2 lh n hn
    rcases List.mem_cons.mp hZ with rfl | hZ
    · have hz' : z < env.N := hla ▸ hz
      obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra _ List.mem_cons_self z hz hza hzl ((hw z hz').1 hzi) i lh lz h1 h2
      refine ⟨hf.mono hxs fun n hn => (hw z hz').2 lz n hn, fun j hj hinv => (hb j hj hinv).mono ?_ hxs'⟩
      subst hj; exact hww z hz' hzl hzi j hinv
    · obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra Z (List.mem_cons_of_mem _ hZ) z hz hza hzl hzi i lh lz h1 h2
      exact ⟨hf.mono hxs fun n hn => hn, fun j hj hinv => (hb j hj hinv).mono (fun n hn => hn) hxs'⟩
  · have hv0 := h H (List.mem_cons_of_mem _ hH) x hx hxl hxi v hv
    intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
    rcases List.mem_cons.mp hZ with rfl | hZ
    · have hz' : z < env.N := hla ▸ hz
      obtain ⟨hf, hb⟩ := hv0 pt a l r hmut hr ha hra _ List.mem_cons_self z hz hza hzl ((hw z hz').1 hzi) i lh lz h1 h2
      refine ⟨hf.mono (fun n hn => hn) fun n hn => (hw z hz').2 lz n hn,
        fun j hj hinv => (hb j hj hinv).mono ?_ (fun n hn => hn)⟩
      subst hj; exact hww z hz' hzl hzi j hinv
    · exact hv0 pt a l r hmut hr ha hra Z (List.mem_cons_of_mem _ hZ) z hz hza hzl hzi i lh lz h1 h2

/-- A pointee lifetime of a `&mut` leaf to a record or sum, substituted: `'static` or an
invariant slot of the holder's type. -/
theorem MutAt_subst_slot {adts : List AdtDecl} {ty : Ty} {v : Val} {b : Nat} {as : List Lt} {a : Addr}
    {l : Nat} (hm : MutAt adts ty v (.adt b as) a l) (μ : Lt) :
    μ.subst as = .static ∨ ∃ j, μ.subst as = .v j ∧ ty.slotInv adts j = true := by
  cases μ with
  | static => exact Or.inl rfl
  | v i =>
    simp only [Lt.subst, List.getD_eq_getElem?_getD]
    cases h : as[i]? with
    | none => exact Or.inl rfl
    | some lt =>
      cases lt with
      | static => exact Or.inl rfl
      | v j => exact Or.inr ⟨j, rfl, MutAt_slotInv hm (i := i) (by simpa [Pointee.lts] using h)⟩

/-- `ValB` with other sets for the value, no larger at its `&mut` leaves' pointee lifetimes. -/
theorem ValB.pin {Fs m S S' ty v} (h : ValB Fs m env fr ext S ty v)
    (hS : ∀ b as a l, MutAt env.adts ty v (.adt b as) a l → ∀ μ : Lt, ∀ n ∈ S' (μ.subst as), n ∈ S (μ.subst as)) :
    ValB Fs m env fr ext S' ty v := by
  intro b as a l r hmut hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  obtain ⟨as', h1, h2⟩ := h b as a l r hmut hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  exact ⟨as', h1, fun μ => (h2 μ).mono (hS b as a l hmut μ) fun n hn => hn⟩

/-- `ValB` in other frames: each live, initialized local of the new frames is one of the old
frames' with sets no smaller. -/
theorem ValB.frames {Fs Fs' : List SFrame} {m S ty v} (h : ValB Fs m env fr ext S ty v)
    (hF : ∀ G' ∈ Fs', ∀ y, y < G'.env.N → y ∈ G'.live → (getH G'.st y).init = .yes →
      ∃ G ∈ Fs, G.env = G'.env ∧ G.ext = G'.ext ∧ G.fr = G'.fr ∧ y ∈ G.live ∧
        (getH G.st y).init = .yes ∧ ∀ lt, ∀ n ∈ (getH G.st y).set lt, n ∈ (getH G'.st y).set lt) :
    ValB Fs' m env fr ext S ty v := by
  intro b as a l r hmut hr ha hra G' hG' y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  obtain ⟨G, hG, he, hx, hf, hlv, hinit, hset⟩ := hF G' hG' y hy hyl hyi
  obtain ⟨e', x', l', s', f'⟩ := G'
  dsimp only at he hx hf hy hvy hmq hset ⊢
  subst he hx hf
  obtain ⟨as', h1, h2⟩ := h b as a l r hmut hr ha hra G hG y hy hlv hinit vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  exact ⟨as', h1, fun μ => (h2 μ).mono (fun n hn => hn) (hset _)⟩

theorem InvB.weaker {stk L st st' m} (h : InvB (⟨env, ext, L, st, fr⟩ :: stk) m) (hw : Weaker env st st')
    (hww : WeakerW env L st st') :
    InvB (⟨env, ext, L, st', fr⟩ :: stk) m := by
  have hF : ∀ G' ∈ (⟨env, ext, L, st', fr⟩ :: stk : List SFrame), ∀ y, y < G'.env.N → y ∈ G'.live →
      (getH G'.st y).init = .yes →
      ∃ G ∈ (⟨env, ext, L, st, fr⟩ :: stk : List SFrame), G.env = G'.env ∧ G.ext = G'.ext ∧ G.fr = G'.fr ∧
        y ∈ G.live ∧ (getH G.st y).init = .yes ∧ ∀ lt, ∀ n ∈ (getH G.st y).set lt, n ∈ (getH G'.st y).set lt := by
    intro G' hG' y hy hyl hyi
    rcases List.mem_cons.mp hG' with rfl | hG'
    · exact ⟨_, List.mem_cons_self, rfl, rfl, rfl, hyl, (hw y hy).1 hyi, fun lt n hn => (hw y hy).2 lt n hn⟩
    · exact ⟨G', List.mem_cons_of_mem _ hG', rfl, rfl, rfl, hyl, hyi, fun _ _ hn => hn⟩
  intro H' hH' x hx hxl hxi v hv
  rcases List.mem_cons.mp hH' with rfl | hH'
  · have hv0 := h _ List.mem_cons_self x hx hxl ((hw x hx).1 hxi) v hv
    refine (hv0.frames hF).pin fun b as a l hmut μ n hn => ?_
    rcases MutAt_subst_slot hmut μ with h0 | ⟨j, h0, hinv⟩
    · rw [h0] at hn; simp [Holder.set] at hn
    · rw [h0] at hn ⊢; exact hww x hx hxl hxi j hinv n hn
  · exact (h H' (List.mem_cons_of_mem _ hH') x hx hxl hxi v hv).frames hF

theorem Inv.weaker {stk L st st' m} (hI : Inv env ext stk L st fr m) (hw : Weaker env st st')
    (hww : WeakerW env L st st') (hwf : StWF env st') : Inv env ext stk L st' fr m :=
  { hI with toFInv := hI.toFInv.weaker hw hwf, w := hI.w.weaker hw hww hI.mem.la_len, b := hI.b.weaker hw hww }

theorem getElem?_enumL_map {α β} (a : List α) (f : Nat × α → β) (x : Nat) :
    ((enumL a).map f)[x]? = if h : x < a.length then some (f (x, a[x])) else none := by
  unfold enumL
  by_cases h : x < a.length
  · simp [h, List.getElem?_zip_eq_some, List.getElem?_range h]
  · simp [h]

theorem getH_enumL_map (a : AState) (f : Nat × Holder → Holder) (x : Nat) (hx : x < a.length) :
    getH ((enumL a).map f) x = f (x, a[x]) := by
  rw [getH, List.getD_eq_getElem?_getD, getElem?_enumL_map]
  simp [hx]

theorem getH_eq {a : AState} {x : Nat} (hx : x < a.length) : getH a x = a[x] := by
  simp [getH, List.getD_eq_getElem?_getD, hx]

theorem Init.join_yes {i j : Init} (h : i.join j = .yes) : i = .yes ∧ j = .yes := by
  cases i <;> cases j <;> simp_all [Init.join]

theorem slots_getD_joinHolder (a b : Holder) (j : Nat) :
    ∀ n, (n ∈ a.slots.getD j [] ∨ n ∈ b.slots.getD j []) →
      n ∈ (joinHolder a b).slots.getD j [] := by
  intro n h
  simp only [joinHolder, List.getD_eq_getElem?_getD]
  by_cases hj : j < max a.slots.length b.slots.length
  · rw [List.getElem?_map, List.getElem?_range hj]
    simp only [Option.map_some, Option.getD_some, LSet.mem_union]
    simpa [List.getD_eq_getElem?_getD] using h
  · exfalso
    rcases h with h | h <;> rw [List.getD_eq_getElem?_getD, List.getElem?_eq_none (by omega)] at h <;>
      simp at h

theorem weaker_joinHolder_left (a b : Holder) :
    ((joinHolder a b).init = .yes → a.init = .yes) ∧
      ∀ lt n, n ∈ a.set lt → n ∈ (joinHolder a b).set lt := by
  refine ⟨fun h => (Init.join_yes h).1, fun lt n h => ?_⟩
  cases lt with
  | static => simp [Holder.set] at h
  | v j => exact slots_getD_joinHolder a b j n (Or.inl h)

theorem weaker_joinHolder_right (a b : Holder) :
    ((joinHolder a b).init = .yes → b.init = .yes) ∧
      ∀ lt n, n ∈ b.set lt → n ∈ (joinHolder a b).set lt := by
  refine ⟨fun h => (Init.join_yes h).2, fun lt n h => ?_⟩
  cases lt with
  | static => simp [Holder.set] at h
  | v j => exact slots_getD_joinHolder a b j n (Or.inr h)

theorem joinStates_ok {live a b c} (h : joinStates env live a b = .ok c) :
    c = (enumL a).map fun (x, ha) => joinHolder ha (b.getD x ha) := by
  unfold joinStates at h
  dsimp only at h
  split at h
  · exact (ex_pure_ok.mp h).symm
  · split at h <;> simp at h

theorem joinStates_len {live a b c} (h : joinStates env live a b = .ok c) : c.length = a.length := by
  rw [joinStates_ok h]; simp [enumL]

theorem joinStates_weaker {live a b c} (h : joinStates env live a b = .ok c) (ha : a.length = env.N)
    (hb : b.length = env.N) : Weaker env a c ∧ Weaker env b c := by
  rw [joinStates_ok h]
  constructor
  · intro x hx
    have hxa : x < a.length := by omega
    rw [getH_enumL_map _ _ _ hxa, getH_eq hxa]
    exact weaker_joinHolder_left _ _
  · intro x hx
    have hxa : x < a.length := by omega
    have hxb : x < b.length := by omega
    rw [getH_enumL_map _ _ _ hxa, getH_eq hxb]
    simp only [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hxb, Option.getD_some]
    exact weaker_joinHolder_right _ _

theorem joinHolder_slen (a b : Holder) : a.slots.length ≤ (joinHolder a b).slots.length := by
  simp [joinHolder]; omega

theorem joinStates_wf {live a b c} (h : joinStates env live a b = .ok c) (ha : StWF env a) :
    StWF env c where
  len := (joinStates_len h).trans ha.len
  slen := by
    intro x hx
    have hxa : x < a.length := by rw [ha.len]; exact hx
    rw [joinStates_ok h, getH_enumL_map _ _ _ hxa]
    exact Nat.le_trans (ha.slen x hx) (by rw [← getH_eq hxa]; exact joinHolder_slen _ _)

theorem joinOpt_ok {live a b c} (h : joinOpt env live a b = .ok c) (hwa : ∀ s, a = some s → StWF env s)
    (hwb : ∀ s, b = some s → StWF env s) :
    (∀ s, a = some s → ∃ t, c = some t ∧ Weaker env s t) ∧
    (∀ s, b = some s → ∃ t, c = some t ∧ Weaker env s t) ∧
    (∀ t, c = some t → StWF env t) := by
  cases a with
  | none =>
    simp only [joinOpt, ex_pure_ok] at h; subst h
    exact ⟨by simp, fun s hs => ⟨s, hs, Weaker.refl s⟩, hwb⟩
  | some sa =>
    cases b with
    | none =>
      simp only [joinOpt, ex_pure_ok] at h; subst h
      exact ⟨fun s hs => ⟨s, hs, Weaker.refl s⟩, by simp, hwa⟩
    | some sb =>
      simp only [joinOpt] at h
      obtain ⟨sc, hsc, rfl⟩ := ex_map_ok.mp h
      have wa := hwa sa rfl
      have wb := hwb sb rfl
      obtain ⟨h1, h2⟩ := joinStates_weaker hsc wa.len wb.len
      refine ⟨fun s hs => ?_, fun s hs => ?_, fun t ht => ?_⟩
      · cases hs; exact ⟨sc, rfl, h1⟩
      · cases hs; exact ⟨sc, rfl, h2⟩
      · cases ht; exact joinStates_wf hsc wa

theorem stateEqv_weaker {a b : AState} (h : stateEqv a b = true) : Weaker env a b := by
  simp only [stateEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at h
  obtain ⟨hl, hall⟩ := h
  intro x hx
  by_cases hxa : x < a.length
  · have hxb : x < b.length := by omega
    have hz : (a[x], b[x]) ∈ a.zip b := by
      rw [List.mem_iff_getElem]; exact ⟨x, by simp; omega, by simp⟩
    have he := hall _ hz
    simp only [holderEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at he
    obtain ⟨⟨hi, hsl⟩, hs⟩ := he
    rw [getH_eq hxa, getH_eq hxb]
    refine ⟨fun h => hi ▸ h, fun lt n hn => ?_⟩
    cases lt with
    | static => simp [Holder.set] at hn
    | v j =>
      simp only [Holder.set, List.getD_eq_getElem?_getD] at hn ⊢
      by_cases hj : j < a[x].slots.length
      · have hj' : j < b[x].slots.length := by omega
        rw [List.getElem?_eq_getElem hj] at hn
        rw [List.getElem?_eq_getElem hj']
        have hz2 : (a[x].slots[j], b[x].slots[j]) ∈ a[x].slots.zip b[x].slots := by
          rw [List.mem_iff_getElem]; exact ⟨j, by simp; omega, by simp⟩
        have := hs _ hz2
        simp only [LSet.eqv_iff] at this
        exact this.1 _ hn
      · rw [List.getElem?_eq_none (by omega)] at hn; simp at hn
  · have hxb : ¬ x < b.length := by omega
    simp only [getH, List.getD_eq_getElem?_getD, List.getElem?_eq_none (Nat.le_of_not_lt hxa),
      List.getElem?_eq_none (Nat.le_of_not_lt hxb)]
    exact ⟨id, fun _ _ h => h⟩

theorem stateEqv_symm {a b : AState} (h : stateEqv a b = true) : stateEqv b a = true := by
  simp only [stateEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at h ⊢
  obtain ⟨hl, hall⟩ := h
  refine ⟨hl.symm, fun p hp => ?_⟩
  obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hp
  have hia : i < a.length := by simp at hi; omega
  have hib : i < b.length := by simp at hi; omega
  have := hall (a[i], b[i]) (by rw [List.mem_iff_getElem]; exact ⟨i, by simp; omega, by simp⟩)
  simp only [List.getElem_zip]
  simp only [holderEqv, Bool.and_eq_true, beq_iff_eq, List.all_eq_true] at this ⊢
  obtain ⟨⟨h1, h2⟩, h3⟩ := this
  refine ⟨⟨h1.symm, h2.symm⟩, fun q hq => ?_⟩
  obtain ⟨j, hj, rfl⟩ := List.mem_iff_getElem.mp hq
  have hja : j < a[i].slots.length := by simp at hj; omega
  have hjb : j < b[i].slots.length := by simp at hj; omega
  have := h3 (a[i].slots[j], b[i].slots[j])
    (by rw [List.mem_iff_getElem]; exact ⟨j, by simp; omega, by simp⟩)
  simp only [List.getElem_zip]
  simp only [LSet.eqv_iff] at this ⊢
  exact ⟨this.2, this.1⟩

/-! `WeakerW` across joins and the loop's fixed point. -/

/-- Weaker, and no larger at the invariant slots of the live locals `L`. -/
def WLE (env : Env) (L : List Nat) (st st' : AState) : Prop := Weaker env st st' ∧ WeakerW env L st st'

theorem WLE.refl (L : List Nat) (st : AState) : WLE env L st st := ⟨Weaker.refl st, WeakerW.refl L st⟩

theorem WLE.trans {L : List Nat} {a b c : AState} (h1 : WLE env L a b) (h2 : WLE env L b c) : WLE env L a c :=
  ⟨h1.1.trans h2.1, h1.2.trans h2.2 h2.1⟩

theorem stateEqv_weakerW {L : List Nat} {a b : AState} (h : stateEqv a b = true) : WeakerW env L a b :=
  fun x hx _ _ j _ n hn => ((stateEqv_weaker (env := env) (stateEqv_symm h)) x hx).2 _ n hn

theorem stateEqv_wle {L : List Nat} {a b : AState} (h : stateEqv a b = true) : WLE env L a b :=
  ⟨stateEqv_weaker h, stateEqv_weakerW h⟩

theorem joinStates_check {live a b c} (h : joinStates env live a b = .ok c) :
    ∀ x (hx : x < a.length), joinHolderOK ((env.local x).ty.slotInv env.adts) (live.contains x) a[x]
      (b.getD x a[x]) = true := by
  unfold joinStates at h
  dsimp only at h
  split at h
  · rename_i hok
    intro x hx
    exact List.all_eq_true.mp hok (x, a[x]) (mem_enumL hx)
  · split at h <;> simp at h

theorem joinHolder_W {inv : Nat → Bool} {ha hb : Holder} (hok : joinHolderOK inv true ha hb = true)
    (hi : (joinHolder ha hb).init = .yes) {j : Nat} (hj : inv j = true) {n : Loan}
    (hn : n ∈ (joinHolder ha hb).set (.v j)) : n ∈ ha.set (.v j) ∧ n ∈ hb.set (.v j) := by
  obtain ⟨h1, h2⟩ := Init.join_yes hi
  simp only [joinHolderOK, h1, h2] at hok
  simp only [Holder.set, joinHolder, List.getD_eq_getElem?_getD] at hn ⊢
  by_cases hjm : j < max ha.slots.length hb.slots.length
  · rw [List.getElem?_map, List.getElem?_range hjm] at hn
    simp only [Option.map_some, Option.getD_some, LSet.mem_union] at hn
    have hok' : ∀ (x : Nat), x < max ha.slots.length hb.slots.length →
        inv x = false ∨ (ha.slots[x]?.getD []).eqv (hb.slots[x]?.getD []) = true := by simpa using hok
    have := (hok' j hjm).resolve_left (by rw [hj]; simp)
    rw [LSet.eqv_iff] at this
    rcases hn with hn | hn
    · exact ⟨hn, this.1 _ hn⟩
    · exact ⟨this.2 _ hn, hn⟩
  · rw [List.getElem?_eq_none (by simp; omega)] at hn
    simp at hn

theorem joinStates_wle {live a b c} (h : joinStates env live a b = .ok c) (ha : a.length = env.N)
    (hb : b.length = env.N) : WLE env live a c ∧ WLE env live b c := by
  obtain ⟨w1, w2⟩ := joinStates_weaker h ha hb
  have hk := joinStates_check h
  have key : ∀ x, x < env.N → x ∈ live → (getH c x).init = .yes → ∀ j,
      (env.local x).ty.slotInv env.adts j = true → ∀ n, n ∈ (getH c x).set (.v j) →
        n ∈ (getH a x).set (.v j) ∧ n ∈ (getH b x).set (.v j) := by
    intro x hx hxl hi j hj n hn
    have hxa : x < a.length := by omega
    have hxb : x < b.length := by omega
    have hk' := hk x hxa
    rw [joinStates_ok h, getH_enumL_map _ _ _ hxa] at hi hn
    simp only [List.getD_eq_getElem?_getD, List.getElem?_eq_getElem hxb, Option.getD_some] at hi hn hk'
    have hc : live.contains x = true := List.contains_iff_mem.mpr hxl
    rw [hc] at hk'
    rw [getH_eq hxa, getH_eq hxb]
    exact joinHolder_W hk' hi hj hn
  exact ⟨⟨w1, fun x hx hxl hi j hj n hn => (key x hx hxl hi j hj n hn).1⟩,
    ⟨w2, fun x hx hxl hi j hj n hn => (key x hx hxl hi j hj n hn).2⟩⟩

theorem joinOpt_okW {live a b c} (h : joinOpt env live a b = .ok c) (hwa : ∀ s, a = some s → StWF env s)
    (hwb : ∀ s, b = some s → StWF env s) :
    (∀ s, a = some s → ∃ t, c = some t ∧ WLE env live s t) ∧
    (∀ s, b = some s → ∃ t, c = some t ∧ WLE env live s t) ∧
    (∀ t, c = some t → StWF env t) := by
  cases a with
  | none =>
    simp only [joinOpt, ex_pure_ok] at h; subst h
    exact ⟨by simp, fun s hs => ⟨s, hs, WLE.refl _ s⟩, hwb⟩
  | some sa =>
    cases b with
    | none =>
      simp only [joinOpt, ex_pure_ok] at h; subst h
      exact ⟨fun s hs => ⟨s, hs, WLE.refl _ s⟩, by simp, hwa⟩
    | some sb =>
      simp only [joinOpt] at h
      obtain ⟨sc, hsc, rfl⟩ := ex_map_ok.mp h
      have wa := hwa sa rfl
      have wb := hwb sb rfl
      obtain ⟨h1, h2⟩ := joinStates_wle hsc wa.len wb.len
      refine ⟨fun s hs => ?_, fun s hs => ?_, fun t ht => ?_⟩
      · cases hs; exact ⟨sc, rfl, h1⟩
      · cases hs; exact ⟨sc, rfl, h2⟩
      · cases ht; exact joinStates_wf hsc wa

/-- A `&mut` leaf of a value at a type equal up to lifetimes to another: the same leaf there,
each pointee lifetime at a position of the two types that is invariant in the first. -/
theorem MutAt_transfer_occ {adts : List AdtDecl} {td ts : Ty} {v : Val} {pt : Pointee} {a : Addr} {l : Nat}
    (hm : MutAt adts td v pt a l) (he : td.erase = ts.erase) :
    ∃ pt' : Pointee, MutAt adts ts v pt' a l ∧ (∀ (i : Nat) dl, pt.lts[i]? = some dl → ∃ sl, pt'.lts[i]? = some sl ∧
      ((∃ k : Nat, td.lts[k]? = some dl ∧ ts.lts[k]? = some sl ∧ (td.occ adts)[k]? = some (dl, true)) ∨
        (dl = .static ∧ sl = .static))) ∧ pt'.erase = pt.erase := by
  cases td with
  | leaf t =>
    cases ts with
    | adt _ _ => simp [Ty.erase] at he
    | leaf t' =>
      cases t with
      | base b => exact hm.elim
      | ref k ld pd =>
        cases k
        · exact hm.elim
        · obtain ⟨rfl, rfl⟩ := hm
          cases t' with
          | base b => simp [Ty.erase, Leaf.erase] at he
          | ref k' ls ps =>
            simp only [Ty.erase, Leaf.erase, Ty.leaf.injEq, Leaf.ref.injEq, true_and] at he
            obtain ⟨rfl, hpe⟩ := he
            refine ⟨ps, ⟨rfl, rfl⟩, fun i dl hi => ?_, hpe.symm⟩
            cases pt with
            | base b => simp [Pointee.lts] at hi
            | adt a1 as1 =>
              cases ps with
              | base b => simp [Pointee.erase] at hpe
              | adt a2 as2 =>
                simp only [Pointee.erase, Pointee.adt.injEq] at hpe
                have hlen : as1.length = as2.length := by simpa using congrArg List.length hpe.2
                simp only [Pointee.lts] at hi ⊢
                obtain ⟨hi1, rfl⟩ := List.getElem?_eq_some_iff.mp hi
                refine ⟨as2[i], List.getElem?_eq_getElem (hlen ▸ hi1), Or.inl ⟨i + 1, ?_, ?_, ?_⟩⟩
                · simp [Ty.lts, Leaf.lts, Pointee.lts, hi1]
                · simp [Ty.lts, Leaf.lts, Pointee.lts, hlen ▸ hi1]
                · simp only [Ty.occ, List.getElem?_cons_succ, getElem?_enumL_map, hi1, dite_true]
                  simp
  | adt b das =>
    cases ts with
    | leaf _ => simp [Ty.erase] at he
    | adt b' sas =>
      simp only [Ty.erase, Ty.adt.injEq] at he
      obtain ⟨rfl, hle⟩ := he
      have hlen : das.length = sas.length := by simpa using congrArg List.length hle
      obtain ⟨tag, fs, d, vr, i', lt, p, hd, hvr, hv, hf, rfl, hfs⟩ := hm
      refine ⟨p.subst sas, ⟨tag, fs, d, vr, i', lt, p, hd, hvr, hv, hf, rfl, hfs⟩, fun i dl hi => ?_,
        by cases p <;> simp [Pointee.subst, Pointee.erase]⟩
      cases p with
      | base bb => simp [Pointee.subst, Pointee.lts] at hi
      | adt a' as' =>
        simp only [Pointee.subst, Pointee.lts, List.getElem?_map] at hi ⊢
        cases h0 : as'[i]? with
        | none => simp [h0] at hi
        | some lt0 =>
          simp only [h0, Option.map_some, Option.some.injEq] at hi ⊢
          subst hi
          refine ⟨_, rfl, ?_⟩
          cases lt0 with
          | static => exact Or.inr ⟨rfl, rfl⟩
          | v j =>
            simp only [Lt.subst, List.getD_eq_getElem?_getD]
            by_cases hj : j < das.length
            · left
              rw [List.getElem?_eq_getElem hj, List.getElem?_eq_getElem (hlen ▸ hj)]
              refine ⟨j, by simp [Ty.lts, hj], by simp [Ty.lts, hlen ▸ hj], ?_⟩
              simp only [Ty.occ, getElem?_enumL_map, hj, dite_true, Option.getD_some, Option.some.injEq,
                Prod.mk.injEq, true_and]
              simp only [adtInv, List.any_eq_true]
              refine ⟨_, mem_adtFields hd (List.mem_of_getElem? hvr) (List.mem_of_getElem? hf), ?_⟩
              simp only [Pointee.lts, List.contains_iff_mem]
              exact List.mem_of_getElem? h0
            · right
              rw [List.getElem?_eq_none (Nat.le_of_not_lt hj), List.getElem?_eq_none (hlen ▸ Nat.le_of_not_lt hj)]
              exact ⟨rfl, rfl⟩

/-- `WInc` for the pins at positions `Ok` only. -/
def WIncOn (Ok : Addr → Prop) (env : Env) (fr : Frame) (ext : Ext) (S : LSet) (env' : Env) (fr' : Frame)
    (ext' : Ext) (S' : LSet) : Prop :=
  (∀ L ∈ S, ∀ k a pt, Wit env fr ext L k a pt → ∃ L' ∈ S', Wit env' fr' ext' L' k a pt) ∧
  (∀ L ∈ S, ∀ rp rd pos, Ok pos → PinW env fr ext L rp rd pos → ∃ L' ∈ S', PinW env' fr' ext' L' rp rd pos)

theorem WInc.on {env' : Env} {fr' : Frame} {ext' : Ext} {S S' : LSet} (Ok : Addr → Prop)
    (h : WInc env fr ext S env' fr' ext' S') : WIncOn Ok env fr ext S env' fr' ext' S' :=
  ⟨h.1, fun L hL rp rd pos _ hp => h.2 L hL rp rd pos hp⟩

/-- `ValW` moved to another view and a type equal up to lifetimes: at each invariant position,
the sets include each other's witnesses (the pins only where the frames' sets can pin). -/
theorem ValW.conv {Fs m S ts v} {e2 : Env} {f2 : Frame} {x2 : Ext} {S' : Lt → LSet} {td : Ty}
    (Ok : Addr → Prop) (hadts : e2.adts = env.adts) (he : td.erase = ts.erase)
    (hOk : ∀ Z ∈ Fs, ∀ z lt L, L ∈ (getH Z.st z).set lt → ∀ rp rd pos,
      PinW Z.env Z.fr Z.ext L rp rd pos → Ok pos)
    (hmap : ∀ (k : Nat) dl sl, td.lts[k]? = some dl → ts.lts[k]? = some sl → (td.occ e2.adts)[k]? = some (dl, true) →
      WInc e2 f2 x2 (S' dl) env fr ext (S sl) ∧ WIncOn Ok env fr ext (S sl) e2 f2 x2 (S' dl))
    (hst : WInc e2 f2 x2 (S' .static) env fr ext (S .static) ∧
      WIncOn Ok env fr ext (S .static) e2 f2 x2 (S' .static))
    (h : ValW Fs m env fr ext S ts v) : ValW Fs m e2 f2 x2 S' td v := by
  intro pt a l r hmut hr ha hra Z hZ z hz hza hzl hzi i lh lz h1 h2
  rw [hadts] at hmut
  obtain ⟨pt', hmut', hidx, -⟩ := MutAt_transfer_occ hmut he
  obtain ⟨sl, hsl, hpair⟩ := hidx i lh h1
  obtain ⟨hf, hb⟩ := h pt' a l r hmut' hr ha hra Z hZ z hz hza hzl hzi i sl lz hsl h2
  have key : WInc e2 f2 x2 (S' lh) env fr ext (S sl) ∧ WIncOn Ok env fr ext (S sl) e2 f2 x2 (S' lh) := by
    rcases hpair with ⟨k, hk1, hk2, hk3⟩ | ⟨rfl, rfl⟩
    · exact hmap k lh sl hk1 hk2 (hadts ▸ hk3)
    · exact hst
  refine ⟨key.1.trans hf, fun j hj hinv => ?_⟩
  have hb' := hb j hj hinv
  exact ⟨fun L hL k a pt hw => let ⟨L2, h2L, hw2⟩ := hb'.1 L hL k a pt hw; key.2.1 L2 h2L k a pt hw2,
    fun L hL rp rd pos hp => let ⟨L2, h2L, hp2⟩ := hb'.2 L hL rp rd pos hp
      key.2.2 L2 h2L rp rd pos (hOk Z hZ z lz L hL rp rd pos hp) hp2⟩

/-- `ValB` moved to another view and a type equal up to lifetimes: at each invariant position,
the new set's witnesses and pins are the old set's. -/
theorem ValB.conv {Fs m S ts v} {e2 : Env} {f2 : Frame} {x2 : Ext} {S' : Lt → LSet} {td : Ty}
    (hadts : e2.adts = env.adts) (he : td.erase = ts.erase)
    (hmap : ∀ (k : Nat) dl sl, td.lts[k]? = some dl → ts.lts[k]? = some sl → (td.occ e2.adts)[k]? = some (dl, true) →
      WInc e2 f2 x2 (S' dl) env fr ext (S sl))
    (hst : WInc e2 f2 x2 (S' .static) env fr ext (S .static))
    (h : ValB Fs m env fr ext S ts v) : ValB Fs m e2 f2 x2 S' td v := by
  intro b as a l r hmut hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  rw [hadts] at hmut
  obtain ⟨pt0, hmut', hidx, hpe⟩ := MutAt_transfer_occ hmut he
  obtain ⟨as0, rfl⟩ : ∃ as0, pt0 = .adt b as0 := by
    cases pt0 with
    | base bb => simp [Pointee.erase] at hpe
    | adt b' as0 => simp only [Pointee.erase, Pointee.adt.injEq] at hpe; exact ⟨as0, by rw [hpe.1]⟩
  obtain ⟨as2, h1, h2⟩ := h b as0 a l r hmut' hr ha hra G hG y hy hyl hyi vy hvy pt' a' q rq hmq hrq haq hraq hq hql
  refine ⟨as2, h1, fun μ => ?_⟩
  have key : WInc e2 f2 x2 (S' (μ.subst as)) env fr ext (S (μ.subst as0)) := by
    cases μ with
    | static => exact hst
    | v i =>
      cases hi : as[i]? with
      | none =>
        have hlen : as0.length = as.length := by
          simpa [Pointee.erase, Pointee.lts] using congrArg (fun p => (Pointee.lts p).length) hpe
        have hi0 : as0[i]? = none := by
          rw [List.getElem?_eq_none_iff] at hi ⊢; omega
        simp only [Lt.subst, List.getD_eq_getElem?_getD, hi, hi0, Option.getD_none]
        exact hst
      | some dl =>
        obtain ⟨sl, hsl, hpair⟩ := hidx i dl (by simpa [Pointee.lts] using hi)
        simp only [Pointee.lts] at hsl
        simp only [Lt.subst, List.getD_eq_getElem?_getD, hi, hsl, Option.getD_some]
        rcases hpair with ⟨k, hk1, hk2, hk3⟩ | ⟨rfl, rfl⟩
        · exact hmap k dl sl hk1 hk2 (hadts ▸ hk3)
        · exact hst
  exact key.trans (h2 μ)

end Borrowck.Proof
