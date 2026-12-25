import Tailrec.Syntax
import Tailrec.Semantics
import Tailrec.Check

namespace Tailrec

/-- A value holds no reference to any stack frame (only scalars, owned tags, or external borrows). -/
def Val.noFrameRef : Val → Prop
  | .ref (.frame _ _) => False
  | _ => True

/-- Every value in a list holds no stack-frame reference. -/
def ValsNoFrameRef (vs : List Val) : Prop :=
  ∀ v ∈ vs, v.noFrameRef

/-- External caller-owned store never stores references pointing into the callee's stack frames. -/
def ExtNoFrameRef (ext : ExtStore) : Prop :=
  ∀ id v, ext id = some v → v.noFrameRef

/-- External store has no dangling entries. -/
def ExtTotal (ext : ExtStore) : Prop :=
  ∀ id, ∃ v, ext id = some v

/-- A value holds at most a reference to a bound slot in frame `d`. -/
def Val.validFrame (bound : List VarId) (d : Nat) : Val → Prop
  | .ref (.frame d' s) => d' = d ∧ s ∈ bound
  | _ => True

/-- Remap references to frame `d1` into references to frame `d2`. -/
def Val.mapDepth (d1 d2 : Nat) : Val → Val
  | .ref (.frame d s) => if d == d1 then .ref (.frame d2 s) else .ref (.frame d s)
  | v => v

theorem Val.mapDepth_noFrameRef {d1 d2 : Nat} {v : Val} (h : v.noFrameRef) :
    v.mapDepth d1 d2 = v := by
  cases v with
  | u64 _ | bool _ | own _ => rfl
  | ref loc =>
    cases loc with
    | ext _ => rfl
    | frame _ _ => exact False.elim h

theorem Val.noFrameRef_validFrame {bound : List VarId} {d : Nat} {v : Val}
    (h : v.noFrameRef) : v.validFrame bound d := by
  cases v with
  | u64 _ | bool _ | own _ => trivial
  | ref loc =>
    cases loc with
    | ext _ => trivial
    | frame _ _ => exact False.elim h

theorem Val.validFrame_cons {bound : List VarId} {x : VarId} {d : Nat} {v : Val}
    (h : v.validFrame bound d) : v.validFrame (x :: bound) d := by
  cases v with
  | u64 _ | bool _ | own _ => trivial
  | ref loc =>
    cases loc with
    | ext _ => trivial
    | frame _ _ => exact ⟨h.1, List.mem_cons_of_mem x h.2⟩

theorem Env.bindParams_of_eq_len : ∀ (ps : List VarId) (vs : List Val),
    ps.length = vs.length → ∃ env, Env.bindParams ps vs = some env
  | [], [], _ => ⟨Env.empty, rfl⟩
  | p :: ps, v :: vs, h => by
    simp only [List.length_cons, Nat.succ.injEq] at h
    rcases Env.bindParams_of_eq_len ps vs h with ⟨env, henv⟩
    exact ⟨env.set p v, by simp [Env.bindParams, henv]⟩

theorem Env.bindParams_length : ∀ (ps : List VarId) (vs : List Val) (env : Env),
    Env.bindParams ps vs = some env → ps.length = vs.length
  | [], [], _, _ => rfl
  | [], _ :: _, _, h => by simp [Env.bindParams] at h
  | _ :: _, [], _, h => by simp [Env.bindParams] at h
  | _ :: ps, _ :: vs, _, h => by
    simp only [Env.bindParams] at h
    cases hs : Env.bindParams ps vs with
    | none => simp [hs] at h
    | some env' => simp [Env.bindParams_length ps vs env' hs]

theorem evalArgs_length {ext : ExtStore} {fs : FrameStore} {d : Nat} {env : Env} :
    ∀ (args : List Expr) (vs : List Val),
      evalArgs ext fs d env args = .ok vs → vs.length = args.length
  | [], vs, h => by simp [evalArgs] at h; subst h; rfl
  | a :: as, vs, h => by
    simp only [evalArgs] at h
    cases ha : evalExpr ext fs d env a with
    | trap _ => simp [ha] at h
    | bad _ => simp [ha] at h
    | ok v =>
      simp only [ha] at h
      cases has : evalArgs ext fs d env as with
      | trap _ => simp [has] at h
      | bad _ => simp [has] at h
      | ok ws =>
        simp only [has, ArgsRes.ok.injEq] at h
        subst h
        simp [evalArgs_length as ws has]

/-- Frame-slot totality for bound variables. -/
def FrameBoundTotal (bound : List VarId) (d : Nat) (fs : FrameStore) : Prop :=
  ∀ s ∈ bound, ∃ v, fs d s = some v

theorem FrameBoundTotal.write {bound : List VarId} {d : Nat} {fs : FrameStore}
    (ht : FrameBoundTotal bound d fs) (x : VarId) (v : Val) :
    FrameBoundTotal (x :: bound) d (fs.write d x v) := by
  intro s hs
  dsimp only [FrameStore.write]
  by_cases hsx : s = x
  · subst hsx; exact ⟨v, by simp⟩
  · simp only [beq_false_of_ne hsx, Bool.and_false]
    change ∃ w, fs d s = some w
    rcases List.mem_cons.mp hs with rfl | h
    · exact False.elim (hsx rfl)
    · exact ht s h

theorem FrameBoundTotal.init {params : List VarId} {args : List Val}
    (hlen : params.length = args.length) (d : Nat) (fs : FrameStore) :
    FrameBoundTotal params d (fs.writeEnv d params args) := by
  induction params generalizing args fs with
  | nil => intro s hs; cases hs
  | cons p ps ih =>
    intro s hs
    cases args with
    | nil => simp at hlen
    | cons a as =>
      simp only [List.length_cons, Nat.succ.injEq] at hlen
      dsimp only [FrameStore.writeEnv]
      by_cases hsps : s ∈ ps
      · exact ih hlen (fs.write d p a) s hsps
      · have hsp : s = p := by
          rcases List.mem_cons.mp hs with rfl | h
          · rfl
          · exact False.elim (hsps h)
        subst hsp
        have hpres : ∀ (qs : List VarId) (ws : List Val) (st : FrameStore),
            s ∉ qs → (st.writeEnv d qs ws) d s = st d s := by
          intro qs
          induction qs with
          | nil => intro ws st _; cases ws <;> rfl
          | cons q qs ihq =>
            intro ws st hnot
            cases ws with
            | nil => rfl
            | cons w ws =>
              have hsq : s ≠ q := fun h => hnot (h ▸ List.mem_cons_self ..)
              have hnot' : s ∉ qs := fun h => hnot (List.mem_cons_of_mem q h)
              dsimp only [FrameStore.writeEnv]
              rw [ihq ws (st.write d q w) hnot']
              unfold FrameStore.write
              simp [beq_false_of_ne hsq]
        rw [hpres ps as (fs.write d s a) hsps]
        exact ⟨a, by unfold FrameStore.write; simp⟩

/-- Relation connecting call-stack state `(fs1, d1, env1)` and loop state `(fs2, d2, env2)`
    within one iteration. -/
structure FrameRel (bound tainted : List VarId) (d1 d2 : Nat)
    (fs1 fs2 : FrameStore) (env1 env2 : Env) : Prop where
  envEq : ∀ x, env2 x = (env1 x).map (Val.mapDepth d1 d2)
  envValid : ∀ x v, env1 x = some v → v.validFrame bound d1
  envUntainted : ∀ x v, x ∉ tainted → env1 x = some v → v.noFrameRef
  fsEq : ∀ s, s ∈ bound →
    fs2 d2 s = (fs1 d1 s).map (Val.mapDepth d1 d2) ∧
    (∀ v, fs1 d1 s = some v → v.validFrame bound d1)

theorem FrameRel.write_slot {bound tainted : List VarId} {d1 d2 : Nat}
    {fs1 fs2 : FrameStore} {env1 env2 : Env}
    (hrel : FrameRel bound tainted d1 d2 fs1 fs2 env1 env2)
    (x : VarId) (e : Expr) (v1 : Val)
    (hvalid : v1.validFrame bound d1)
    (hunt : exprMayHoldFrameRef tainted e = false → v1.noFrameRef) :
    let tainted' := if exprMayHoldFrameRef tainted e then x :: tainted else tainted.filter (· != x)
    FrameRel (x :: bound) tainted' d1 d2
      (fs1.write d1 x v1) (fs2.write d2 x (v1.mapDepth d1 d2))
      (env1.set x v1) (env2.set x (v1.mapDepth d1 d2)) := by
  intro tainted'
  have hmem_t : ∀ y, y ∉ tainted' →
      (y = x ∧ exprMayHoldFrameRef tainted e = false) ∨ (y ≠ x ∧ y ∉ tainted) := by
    intro y hy
    by_cases hyx : y = x
    · subst hyx
      by_cases hm : exprMayHoldFrameRef tainted e = true
      · exfalso; apply hy; simp [tainted', hm]
      · left; exact ⟨rfl, Bool.eq_false_iff.mpr hm⟩
    · right
      refine ⟨hyx, ?_⟩
      intro hyt
      apply hy
      by_cases hm : exprMayHoldFrameRef tainted e = true
      · simp [tainted', hm, hyt]
      · simp [tainted', hm, hyt, hyx]
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro y
    dsimp only [Env.set]
    by_cases hyx : y == x
    · simp [hyx]
    · simp [hyx, hrel.envEq y]
  · intro y v hy
    dsimp only [Env.set] at hy
    by_cases hyx : y = x
    · subst hyx; simp at hy; subst hy
      exact Val.validFrame_cons hvalid
    · simp [beq_false_of_ne hyx] at hy
      exact Val.validFrame_cons (hrel.envValid y v hy)
  · intro y v hy hyenv
    dsimp only [Env.set] at hyenv
    rcases hmem_t y hy with ⟨rfl, hm⟩ | ⟨hyx, hyt⟩
    · simp at hyenv; subst hyenv; exact hunt hm
    · simp [beq_false_of_ne hyx] at hyenv
      exact hrel.envUntainted y v hyt hyenv
  · intro s hsB
    dsimp only [FrameStore.write]
    by_cases hsx : s = x
    · subst hsx
      simp only [beq_self_eq_true, Bool.and_self, ↓reduceIte, Option.map_some, true_and]
      intro v hv
      injection hv with hv
      subst hv
      exact Val.validFrame_cons hvalid
    · simp only [beq_false_of_ne hsx, Bool.and_false]
      have hsB' : s ∈ bound := by
        rcases List.mem_cons.mp hsB with rfl | h
        · exact False.elim (hsx rfl)
        · exact h
      have ⟨hfeq, hfval⟩ := hrel.fsEq s hsB'
      exact ⟨hfeq, fun v hv => Val.validFrame_cons (hfval v hv)⟩

theorem FrameRel.init {params : List VarId} {args : List Val} {env : Env}
    {d1 d2 : Nat} {fs1 fs2 : FrameStore}
    (hbind : Env.bindParams params args = some env)
    (hnf : ValsNoFrameRef args) :
    FrameRel params [] d1 d2
      (fs1.writeEnv d1 params args) (fs2.writeEnv d2 params args) env env := by
  have hEnvNF : ∀ x v, env x = some v → v.noFrameRef := by
    revert args env
    induction params with
    | nil =>
      intro args env hbind _ x v hx
      cases args with
      | nil => simp [Env.bindParams] at hbind; subst hbind; simp [Env.empty] at hx
      | cons _ _ => simp [Env.bindParams] at hbind
    | cons p ps ih =>
      intro args env hbind hnf x v hx
      cases args with
      | nil => simp [Env.bindParams] at hbind
      | cons a as =>
        simp only [Env.bindParams] at hbind
        cases hsub : Env.bindParams ps as with
        | none => simp [hsub] at hbind
        | some env' =>
          simp [hsub] at hbind
          subst hbind
          dsimp only [Env.set] at hx
          by_cases hxp : x = p
          · subst hxp; simp at hx; subst hx
            exact hnf a (List.mem_cons_self ..)
          · simp [beq_false_of_ne hxp] at hx
            exact ih hsub (fun w hw => hnf w (List.mem_cons_of_mem a hw)) x v hx
  have hlen := Env.bindParams_length params args env hbind
  have hFs : ∀ s, s ∈ params →
      (fs2.writeEnv d2 params args) d2 s = ((fs1.writeEnv d1 params args) d1 s).map (Val.mapDepth d1 d2) ∧
      (∀ v, (fs1.writeEnv d1 params args) d1 s = some v → v.validFrame params d1) := by
    have aux : ∀ (ps : List VarId) (vs : List Val) (f1 f2 : FrameStore),
        ps.length = vs.length → ValsNoFrameRef vs →
        ∀ s, s ∈ ps →
          (f2.writeEnv d2 ps vs) d2 s = ((f1.writeEnv d1 ps vs) d1 s).map (Val.mapDepth d1 d2) ∧
          (∀ v, (f1.writeEnv d1 ps vs) d1 s = some v → v.noFrameRef) := by
      intro ps
      induction ps with
      | nil => intro vs f1 f2 _ _ s hs; cases hs
      | cons p ps ih =>
        intro vs f1 f2 hl hvnf s hs
        cases vs with
        | nil => simp at hl
        | cons a as =>
          simp only [List.length_cons, Nat.succ.injEq] at hl
          dsimp only [FrameStore.writeEnv]
          by_cases hsps : s ∈ ps
          · exact ih as (f1.write d1 p a) (f2.write d2 p a) hl
              (fun w hw => hvnf w (List.mem_cons_of_mem a hw)) s hsps
          · have hsp : s = p := by
              rcases List.mem_cons.mp hs with rfl | h
              · rfl
              · exact False.elim (hsps h)
            subst hsp
            have hpres : ∀ (qs : List VarId) (ws : List Val) (st : FrameStore) (d : Nat),
                s ∉ qs → (st.writeEnv d qs ws) d s = st d s := by
              intro qs
              induction qs with
              | nil => intro ws st d _; cases ws <;> rfl
              | cons q qs ihq =>
                intro ws st d hnot
                cases ws with
                | nil => rfl
                | cons w ws =>
                  have hsq : s ≠ q := fun h => hnot (h ▸ List.mem_cons_self ..)
                  have hnot' : s ∉ qs := fun h => hnot (List.mem_cons_of_mem q h)
                  dsimp only [FrameStore.writeEnv]
                  rw [ihq ws (st.write d q w) d hnot']
                  dsimp only [FrameStore.write]
                  simp [beq_false_of_ne hsq]
            rw [hpres ps as (f2.write d2 s a) d2 hsps]
            rw [hpres ps as (f1.write d1 s a) d1 hsps]
            have ha : a.noFrameRef := hvnf a (List.mem_cons_self ..)
            dsimp only [FrameStore.write]
            simp [Val.mapDepth_noFrameRef ha]
            exact ha
    intro s hs
    have ⟨h1, h2⟩ := aux params args fs1 fs2 hlen hnf s hs
    exact ⟨h1, fun v hv => Val.noFrameRef_validFrame (h2 v hv)⟩
  refine ⟨?_, ?_, ?_, hFs⟩
  · intro x
    cases hx : env x with
    | none => rfl
    | some v => simp [Val.mapDepth_noFrameRef (hEnvNF x v hx)]
  · intro x v hx
    exact Val.noFrameRef_validFrame (hEnvNF x v hx)
  · intro x v _ hx
    exact hEnvNF x v hx

/-- Helper predicate for matching two expression results under `FrameRel`. -/
def ExprResRel (bound tainted : List VarId) (d1 d2 : Nat) (e : Expr) :
    ExprRes → ExprRes → Prop
  | .ok v1, .ok v2 =>
      v2 = v1.mapDepth d1 d2 ∧
      v1.validFrame bound d1 ∧
      (exprMayHoldFrameRef tainted e = false → v1.noFrameRef)
  | .trap t1, .trap t2 => t1 = t2
  | .bad _, .bad _ => True
  | _, _ => False

private def applyBinU64 (op : Nat → Nat → ExprRes) (ra rb : ExprRes) : ExprRes :=
  match ra with
  | .ok (.u64 x) =>
    match rb with
    | .ok (.u64 y) => op x y
    | .ok _ => .trap .typeError
    | err => err
  | .ok _ => .trap .typeError
  | err => err

theorem binU64_rel {bound tainted : List VarId} {d1 d2 : Nat} {a b e : Expr}
    {ra1 ra2 rb1 rb2 : ExprRes}
    (op : Nat → Nat → ExprRes)
    (hop : ∀ x y, match op x y with | .ok v => v.noFrameRef | _ => True)
    (ha : ExprResRel bound tainted d1 d2 a ra1 ra2)
    (hb : ExprResRel bound tainted d1 d2 b rb1 rb2) :
    ExprResRel bound tainted d1 d2 e
      (applyBinU64 op ra1 rb1) (applyBinU64 op ra2 rb2) := by
  simp only [applyBinU64]
  cases ra1 with
  | trap t1 => cases ra2 <;> simp [ExprResRel] at ha ⊢; exact ha
  | bad _ => cases ra2 <;> simp [ExprResRel] at ha ⊢
  | ok v1 =>
    cases ra2 <;> simp [ExprResRel] at ha
    rcases ha with ⟨rfl, _, _⟩
    cases v1 with
    | u64 x =>
      simp only [Val.mapDepth]
      cases rb1 with
      | trap t1 => cases rb2 <;> simp [ExprResRel] at hb ⊢; exact hb
      | bad _ => cases rb2 <;> simp [ExprResRel] at hb ⊢
      | ok w1 =>
        cases rb2 <;> simp [ExprResRel] at hb
        rcases hb with ⟨rfl, _, _⟩
        cases w1 with
        | u64 y =>
          simp only [Val.mapDepth]
          have h := hop x y
          cases hr : op x y with
          | ok v =>
            simp only [hr] at h
            exact ⟨(Val.mapDepth_noFrameRef h).symm, Val.noFrameRef_validFrame h, fun _ => h⟩
          | trap _ => exact rfl
          | bad _ => trivial
        | bool _ | own _ => exact rfl
        | ref loc =>
          cases loc with
          | ext _ => exact rfl
          | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h, ExprResRel]
    | bool _ | own _ => exact rfl
    | ref loc =>
      cases loc with
      | ext _ => exact rfl
      | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h, ExprResRel]

theorem evalExpr_rel {ext : ExtStore} (hext : ExtNoFrameRef ext)
    {bound tainted : List VarId} {d1 d2 : Nat}
    {fs1 fs2 : FrameStore} {env1 env2 : Env}
    (hrel : FrameRel bound tainted d1 d2 fs1 fs2 env1 env2) :
    ∀ e, exprWellScoped bound e = true →
      ExprResRel bound tainted d1 d2 e
        (evalExpr ext fs1 d1 env1 e) (evalExpr ext fs2 d2 env2 e) := by
  intro e
  induction e with
  | litU64 n =>
    intro _
    simp only [evalExpr]
    split
    · exact ⟨rfl, trivial, fun _ => trivial⟩
    · exact rfl
  | litBool b => intro _; exact ⟨rfl, trivial, fun _ => trivial⟩
  | litOwn tag => intro _; exact ⟨rfl, trivial, fun _ => trivial⟩
  | var x =>
    intro _
    simp only [evalExpr, hrel.envEq x]
    cases h1 : env1 x with
    | none => exact rfl
    | some v1 =>
      simp only [Option.map_some]
      refine ⟨rfl, hrel.envValid x v1 h1, ?_⟩
      intro ht
      simp [exprMayHoldFrameRef] at ht
      exact hrel.envUntainted x v1 ht h1
  | add a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    simp only [evalExpr]
    exact binU64_rel (e := .add a b)
      (fun x y => if x + y ≤ U64_MAX then .ok (.u64 (x + y)) else .trap .overflow)
      (fun x y => by by_cases h : x + y ≤ U64_MAX <;> simp [h, Val.noFrameRef])
      (iha hsc.1) (ihb hsc.2)
  | sub a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    simp only [evalExpr]
    exact binU64_rel (e := .sub a b)
      (fun x y => if y ≤ x then .ok (.u64 (x - y)) else .trap .underflow)
      (fun x y => by by_cases h : y ≤ x <;> simp [h, Val.noFrameRef])
      (iha hsc.1) (ihb hsc.2)
  | mul a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    simp only [evalExpr]
    exact binU64_rel (e := .mul a b)
      (fun x y => if x * y ≤ U64_MAX then .ok (.u64 (x * y)) else .trap .overflow)
      (fun x y => by by_cases h : x * y ≤ U64_MAX <;> simp [h, Val.noFrameRef])
      (iha hsc.1) (ihb hsc.2)
  | lt a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    simp only [evalExpr]
    exact binU64_rel (e := .lt a b)
      (fun x y => .ok (.bool (decide (x < y))))
      (fun _ _ => trivial)
      (iha hsc.1) (ihb hsc.2)
  | le a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    simp only [evalExpr]
    exact binU64_rel (e := .le a b)
      (fun x y => .ok (.bool (decide (x ≤ y))))
      (fun _ _ => trivial)
      (iha hsc.1) (ihb hsc.2)
  | eq a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    have ha := iha hsc.1
    have hb := ihb hsc.2
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs1 d1 env1 a with
    | trap t1 => cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha ⊢; exact ha
    | bad _ => cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha ⊢
    | ok v1 =>
      cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha
      rcases ha with ⟨rfl, _, _⟩
      cases v1 with
      | u64 x =>
        simp only [Val.mapDepth]
        cases hb1 : evalExpr ext fs1 d1 env1 b with
        | trap t1 => cases hb2 : evalExpr ext fs2 d2 env2 b <;> simp [hb1, hb2, ExprResRel] at hb ⊢; exact hb
        | bad _ => cases hb2 : evalExpr ext fs2 d2 env2 b <;> simp [hb1, hb2, ExprResRel] at hb ⊢
        | ok w1 =>
          cases hb2 : evalExpr ext fs2 d2 env2 b <;> simp [hb1, hb2, ExprResRel] at hb
          rcases hb with ⟨rfl, _, _⟩
          cases w1 with
          | u64 _ => exact ⟨rfl, trivial, fun _ => trivial⟩
          | bool _ | own _ => exact rfl
          | ref loc =>
            cases loc with
            | ext _ => exact rfl
            | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h, ExprResRel]
      | bool x =>
        simp only [Val.mapDepth]
        cases hb1 : evalExpr ext fs1 d1 env1 b with
        | trap t1 => cases hb2 : evalExpr ext fs2 d2 env2 b <;> simp [hb1, hb2, ExprResRel] at hb ⊢; exact hb
        | bad _ => cases hb2 : evalExpr ext fs2 d2 env2 b <;> simp [hb1, hb2, ExprResRel] at hb ⊢
        | ok w1 =>
          cases hb2 : evalExpr ext fs2 d2 env2 b <;> simp [hb1, hb2, ExprResRel] at hb
          rcases hb with ⟨rfl, _, _⟩
          cases w1 with
          | bool _ => exact ⟨rfl, trivial, fun _ => trivial⟩
          | u64 _ | own _ => exact rfl
          | ref loc =>
            cases loc with
            | ext _ => exact rfl
            | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h, ExprResRel]
      | own _ => exact rfl
      | ref loc =>
        cases loc with
        | ext _ => exact rfl
        | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h, ExprResRel]
  | not a iha =>
    intro hsc
    have ha := iha hsc
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs1 d1 env1 a with
    | trap t1 => cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha ⊢; exact ha
    | bad _ => cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha ⊢
    | ok v1 =>
      cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha
      rcases ha with ⟨rfl, _, _⟩
      cases v1 with
      | bool _ => exact ⟨rfl, trivial, fun _ => trivial⟩
      | u64 _ | own _ => exact rfl
      | ref loc =>
        cases loc with
        | ext _ => exact rfl
        | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h, ExprResRel]
  | borrowExt id =>
    intro _
    exact ⟨rfl, trivial, fun _ => trivial⟩
  | borrowFrame slot =>
    intro hsc
    simp only [exprWellScoped, decide_eq_true_eq] at hsc
    refine ⟨?_, ⟨rfl, hsc⟩, ?_⟩
    · simp [Val.mapDepth]
    · intro h; simp [exprMayHoldFrameRef] at h
  | deref a iha =>
    intro hsc
    have ha := iha hsc
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs1 d1 env1 a with
    | trap t1 => cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha ⊢; exact ha
    | bad _ => cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha ⊢
    | ok v1 =>
      cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha
      rcases ha with ⟨rfl, hval, hnt⟩
      cases v1 with
      | ref loc =>
        cases loc with
        | ext id =>
          simp only [Val.mapDepth]
          cases hxt : ext id with
          | none => trivial
          | some v =>
            have hvnf := hext id v hxt
            exact ⟨(Val.mapDepth_noFrameRef hvnf).symm, Val.noFrameRef_validFrame hvnf, fun _ => hvnf⟩
        | frame d slot =>
          rcases hval with ⟨rfl, hslot⟩
          simp only [Val.mapDepth, beq_self_eq_true, ↓reduceIte]
          have ⟨hfeq, hfval⟩ := hrel.fsEq slot hslot
          rw [hfeq]
          cases hf1 : fs1 d slot with
          | none => trivial
          | some v =>
            simp only [Option.map_some]
            refine ⟨rfl, hfval v hf1, ?_⟩
            intro hnt'
            simp only [exprMayHoldFrameRef] at hnt'
            exact False.elim (hnt hnt')
      | u64 _ | bool _ | own _ => exact rfl

def ArgsResRel : ArgsRes → ArgsRes → Prop
  | .ok vs1, .ok vs2 => vs2 = vs1 ∧ ValsNoFrameRef vs1
  | .trap t1, .trap t2 => t1 = t2
  | .bad _, .bad _ => True
  | _, _ => False

theorem evalArgs_rel {ext : ExtStore} (hext : ExtNoFrameRef ext)
    {bound tainted : List VarId} {d1 d2 : Nat}
    {fs1 fs2 : FrameStore} {env1 env2 : Env}
    (hrel : FrameRel bound tainted d1 d2 fs1 fs2 env1 env2) :
    ∀ args, args.all (fun a => exprWellScoped bound a && !exprMayHoldFrameRef tainted a) = true →
      ArgsResRel (evalArgs ext fs1 d1 env1 args) (evalArgs ext fs2 d2 env2 args) := by
  intro args
  induction args with
  | nil => intro _; exact ⟨rfl, fun _ h => by cases h⟩
  | cons a rest ih =>
    intro hall
    simp only [List.all_cons, Bool.and_eq_true, Bool.not_eq_true'] at hall
    rcases hall with ⟨⟨hsc, hnt⟩, hrest⟩
    have ha := evalExpr_rel hext hrel a hsc
    have hr := ih hrest
    simp only [evalArgs]
    cases ha1 : evalExpr ext fs1 d1 env1 a with
    | trap t1 =>
      cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha ⊢; exact ha
    | bad _ =>
      cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel, ArgsResRel] at ha ⊢
    | ok v1 =>
      cases ha2 : evalExpr ext fs2 d2 env2 a <;> simp [ha1, ha2, ExprResRel] at ha
      rcases ha with ⟨rfl, _, hnf_fn⟩
      have hvnf : v1.noFrameRef := hnf_fn hnt
      rw [Val.mapDepth_noFrameRef hvnf]
      cases hr1 : evalArgs ext fs1 d1 env1 rest with
      | trap t1 =>
        cases hr2 : evalArgs ext fs2 d2 env2 rest <;> simp [hr1, hr2, ArgsResRel] at hr ⊢; exact hr
      | bad _ =>
        cases hr2 : evalArgs ext fs2 d2 env2 rest <;> simp [hr1, hr2, ArgsResRel] at hr ⊢
      | ok ws1 =>
        cases hr2 : evalArgs ext fs2 d2 env2 rest <;> simp [hr1, hr2, ArgsResRel] at hr
        rcases hr with ⟨rfl, hrnf⟩
        refine ⟨rfl, ?_⟩
        intro w hw
        rcases List.mem_cons.mp hw with rfl | hw'
        · exact hvnf
        · exact hrnf w hw'

theorem dropEvents_rel {bound tainted : List VarId} {d1 d2 : Nat}
    {fs1 fs2 : FrameStore} {env1 env2 : Env}
    (hrel : FrameRel bound tainted d1 d2 fs1 fs2 env1 env2) (x : VarId) :
    dropEvents env2 x = dropEvents env1 x := by
  simp only [dropEvents, hrel.envEq x]
  cases h : env1 x with
  | none => rfl
  | some v =>
    cases v with
    | u64 _ | bool _ | own _ => rfl
    | ref loc =>
      cases loc with
      | ext _ => rfl
      | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h]

theorem Outcome.observe_prependDrops (ds : List DropEvent) (o : Outcome) :
    (o.prependDrops ds).observe =
      match o.observe with
      | .ok v ds' => .ok v (ds ++ ds')
      | .trap t ds' => .trap t (ds ++ ds')
      | .bad b ds' => .bad b (ds ++ ds')
      | .diverge ds' => .diverge (ds ++ ds') := by
  cases o <;> rfl

theorem Outcome.observe_raiseStack (s0 : Nat) (o : Outcome) :
    (o.raiseStack s0).observe = o.observe := by
  cases o <;> rfl

def ExprResSafe (bound : List VarId) (d : Nat) : ExprRes → Prop
  | .ok v => v.validFrame bound d
  | .trap _ => True
  | .bad _ => False

theorem evalExpr_no_bad {ext : ExtStore} (hextT : ExtTotal ext)
    {bound : List VarId} {d : Nat} {fs : FrameStore} {env : Env}
    (hft : FrameBoundTotal bound d fs)
    (hvalid : ∀ x v, env x = some v → v.validFrame bound d)
    (hfsvalid : ∀ s, s ∈ bound → ∀ v, fs d s = some v → v.validFrame bound d)
    (hextNF : ExtNoFrameRef ext) :
    ∀ e, exprWellScoped bound e = true →
      ExprResSafe bound d (evalExpr ext fs d env e) := by
  intro e
  induction e with
  | litU64 n => intro _; simp only [evalExpr]; split <;> trivial
  | litBool _ | litOwn _ | borrowExt _ => intro _; trivial
  | var x =>
    intro _
    simp only [evalExpr]
    cases hx : env x with
    | none => trivial
    | some v => exact hvalid x v hx
  | borrowFrame slot =>
    intro hsc
    simp only [exprWellScoped, decide_eq_true_eq] at hsc
    exact ⟨rfl, hsc⟩
  | add a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    have ha := iha hsc.1; have hb := ihb hsc.2
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs d env a with
    | trap _ => trivial
    | bad _ => simp [ha1, ExprResSafe] at ha
    | ok va =>
      cases va with
      | u64 _ =>
        cases hb1 : evalExpr ext fs d env b with
        | trap _ => trivial
        | bad _ => simp [hb1, ExprResSafe] at hb
        | ok vb =>
          cases vb with
          | u64 _ => dsimp only; split <;> trivial
          | bool _ | own _ | ref _ => trivial
      | bool _ | own _ | ref _ => trivial
  | sub a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    have ha := iha hsc.1; have hb := ihb hsc.2
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs d env a with
    | trap _ => trivial
    | bad _ => simp [ha1, ExprResSafe] at ha
    | ok va =>
      cases va with
      | u64 _ =>
        cases hb1 : evalExpr ext fs d env b with
        | trap _ => trivial
        | bad _ => simp [hb1, ExprResSafe] at hb
        | ok vb =>
          cases vb with
          | u64 _ => dsimp only; split <;> trivial
          | bool _ | own _ | ref _ => trivial
      | bool _ | own _ | ref _ => trivial
  | mul a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    have ha := iha hsc.1; have hb := ihb hsc.2
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs d env a with
    | trap _ => trivial
    | bad _ => simp [ha1, ExprResSafe] at ha
    | ok va =>
      cases va with
      | u64 _ =>
        cases hb1 : evalExpr ext fs d env b with
        | trap _ => trivial
        | bad _ => simp [hb1, ExprResSafe] at hb
        | ok vb =>
          cases vb with
          | u64 _ => dsimp only; split <;> trivial
          | bool _ | own _ | ref _ => trivial
      | bool _ | own _ | ref _ => trivial
  | eq a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    have ha := iha hsc.1; have hb := ihb hsc.2
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs d env a with
    | trap _ => trivial
    | bad _ => simp [ha1, ExprResSafe] at ha
    | ok va =>
      cases va with
      | u64 _ | bool _ =>
        cases hb1 : evalExpr ext fs d env b with
        | trap _ => trivial
        | bad _ => simp [hb1, ExprResSafe] at hb
        | ok vb => cases vb <;> trivial
      | own _ | ref _ => trivial
  | lt a b iha ihb | le a b iha ihb =>
    intro hsc
    simp only [exprWellScoped, Bool.and_eq_true] at hsc
    have ha := iha hsc.1; have hb := ihb hsc.2
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs d env a with
    | trap _ => trivial
    | bad _ => simp [ha1, ExprResSafe] at ha
    | ok va =>
      cases va with
      | u64 _ =>
        cases hb1 : evalExpr ext fs d env b with
        | trap _ => trivial
        | bad _ => simp [hb1, ExprResSafe] at hb
        | ok vb => cases vb <;> trivial
      | bool _ | own _ | ref _ => trivial
  | not a iha =>
    intro hsc
    have ha := iha hsc
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs d env a with
    | trap _ => trivial
    | bad _ => simp [ha1, ExprResSafe] at ha
    | ok va => cases va <;> trivial
  | deref a iha =>
    intro hsc
    have ha := iha hsc
    simp only [evalExpr]
    cases ha1 : evalExpr ext fs d env a with
    | trap _ => trivial
    | bad _ => simp [ha1, ExprResSafe] at ha
    | ok va =>
      simp only [ha1, ExprResSafe] at ha
      cases va with
      | ref loc =>
        cases loc with
        | ext id =>
          rcases hextT id with ⟨v, hv⟩
          simp [hv, ExprResSafe, Val.noFrameRef_validFrame (hextNF id v hv)]
        | frame d' slot =>
          rcases ha with ⟨rfl, hslot⟩
          rcases hft slot hslot with ⟨v, hv⟩
          simp [hv, ExprResSafe, hfsvalid slot hslot v hv]
      | u64 _ | bool _ | own _ => trivial

/-- Generic one-frame equivalence lemma bridging `execFrame` and `stepBody`. -/
theorem execFrame_equiv {p : Program} {scc : List FuncId} {ext : ExtStore}
    (hextNF : ExtNoFrameRef ext) (hextT : ExtTotal ext)
    (call : FrameStore → Nat → Func → List Val → Outcome)
    (cont : FuncId → List Val → Outcome)
    (hcont : ∀ (callee : FuncId) (vs : List Val) (d1 : Nat) (fs1 : FrameStore),
      callee ∈ scc → ValsNoFrameRef vs →
      ∀ f, p.get? callee = some f → vs.length = f.params.length →
        (call fs1 (d1 + 1) f vs).observe = (cont callee vs).observe) :
    ∀ (stmt : Stmt) (bound tainted : List VarId) (d1 d2 : Nat)
      (fs1 fs2 : FrameStore) (env1 env2 : Env),
      checkStmt p scc bound tainted stmt = true →
      FrameRel bound tainted d1 d2 fs1 fs2 env1 env2 →
      FrameBoundTotal bound d1 fs1 →
      (execFrame p ext call d1 fs1 env1 stmt).observe =
      (match stepBody ext fs2 d2 env2 stmt with
       | .ret v ds => .ok v ds
       | .trap t ds => .trap t ds
       | .bad b ds => .bad b ds
       | .jump callee vs ds =>
         if callee ∈ scc then
           ((cont callee vs).prependDrops ds).observe
         else
           .trap .badArity ds) := by
  intro stmt
  induction stmt with
  | ret e =>
    intro bound tainted d1 d2 fs1 fs2 env1 env2 hchk hrel hft
    simp only [checkStmt, Bool.and_eq_true, Bool.not_eq_true'] at hchk
    have he := evalExpr_rel hextNF hrel e hchk.1
    have hnb := evalExpr_no_bad hextT hft hrel.envValid (fun s hs => (hrel.fsEq s hs).2) hextNF e hchk.1
    simp only [execFrame, stepBody]
    cases h1 : evalExpr ext fs1 d1 env1 e with
    | bad _ => simp [h1, ExprResSafe] at hnb
    | trap t1 =>
      cases h2 : evalExpr ext fs2 d2 env2 e <;> simp [h1, h2, ExprResRel] at he
      subst he; rfl
    | ok v1 =>
      cases h2 : evalExpr ext fs2 d2 env2 e <;> simp [h1, h2, ExprResRel] at he
      rcases he with ⟨rfl, _, hnf⟩
      rw [Val.mapDepth_noFrameRef (hnf hchk.2)]
      rfl
  | tailCall callee args =>
    intro bound tainted d1 d2 fs1 fs2 env1 env2 hchk hrel hft
    simp only [checkStmt, Bool.and_eq_true, decide_eq_true_eq] at hchk
    rcases hchk with ⟨⟨hmem, harity⟩, hargs⟩
    have ha := evalArgs_rel hextNF hrel args hargs
    have hargs_nb : ∀ a ∈ args, exprWellScoped bound a = true := by
      intro a ha_mem
      exact (Bool.and_eq_true .. |>.mp (List.all_eq_true.mp hargs a ha_mem)).1
    have hno_bad_args : match evalArgs ext fs1 d1 env1 args with | .bad _ => False | _ => True := by
      clear ha hargs hmem harity
      induction args with
      | nil => trivial
      | cons a as iha =>
        simp only [evalArgs]
        have h1 := evalExpr_no_bad hextT hft hrel.envValid (fun s hs => (hrel.fsEq s hs).2) hextNF a
          (hargs_nb a (List.mem_cons_self ..))
        cases he1 : evalExpr ext fs1 d1 env1 a <;> simp [he1, ExprResSafe] at h1
        · have h2 := iha (fun x hx => hargs_nb x (List.mem_cons_of_mem a hx))
          cases has1 : evalArgs ext fs1 d1 env1 as <;> simp [has1] at h2 ⊢
        · trivial
    simp only [execFrame, stepBody]
    cases h1 : evalArgs ext fs1 d1 env1 args with
    | bad _ => simp [h1] at hno_bad_args
    | trap t1 =>
      cases h2 : evalArgs ext fs2 d2 env2 args <;> simp [h1, h2, ArgsResRel] at ha
      subst ha; rfl
    | ok vs1 =>
      cases h2 : evalArgs ext fs2 d2 env2 args with
      | trap _ => simp [h1, h2, ArgsResRel] at ha
      | bad _ => simp [h1, h2, ArgsResRel] at ha
      | ok vs2 =>
        simp only [h1, h2, ArgsResRel] at ha
        rcases ha with ⟨hvs, hvnf⟩
        subst vs2
        simp only [hmem, ↓reduceIte]
        cases hp : p.get? callee with
        | none => simp [hp] at harity
        | some f =>
          simp only [hp, beq_iff_eq] at harity
          have hlen : vs1.length = f.params.length := by
            rw [evalArgs_length args vs1 h1, harity]
          rw [Outcome.observe_raiseStack]
          rw [hcont callee vs1 d1 fs1 hmem hvnf f hp hlen]
          cases cont callee vs1 <;> simp [Outcome.prependDrops, Outcome.observe]
  | letBind x e rest ih =>
    intro bound tainted d1 d2 fs1 fs2 env1 env2 hchk hrel hft
    simp only [checkStmt, Bool.and_eq_true] at hchk
    rcases hchk with ⟨hsc, hrest⟩
    have he := evalExpr_rel hextNF hrel e hsc
    have hnb := evalExpr_no_bad hextT hft hrel.envValid (fun s hs => (hrel.fsEq s hs).2) hextNF e hsc
    simp only [execFrame, stepBody]
    cases h1 : evalExpr ext fs1 d1 env1 e with
    | bad _ => simp [h1, ExprResSafe] at hnb
    | trap t1 =>
      cases h2 : evalExpr ext fs2 d2 env2 e <;> simp [h1, h2, ExprResRel] at he
      subst he; rfl
    | ok v1 =>
      cases h2 : evalExpr ext fs2 d2 env2 e <;> simp [h1, h2, ExprResRel] at he
      rcases he with ⟨rfl, hval, hnt⟩
      have hrel' := hrel.write_slot x e v1 hval hnt
      have hft' := hft.write x v1
      exact ih (x :: bound) _ d1 d2 _ _ _ _ hrest hrel' hft'
  | drop x rest ih =>
    intro bound tainted d1 d2 fs1 fs2 env1 env2 hchk hrel hft
    simp only [checkStmt] at hchk
    simp only [execFrame, stepBody]
    rw [dropEvents_rel hrel x]
    rw [Outcome.observe_prependDrops]
    rw [ih bound tainted d1 d2 fs1 fs2 env1 env2 hchk hrel hft]
    cases stepBody ext fs2 d2 env2 rest with
    | ret v ds' => rfl
    | trap t ds' => rfl
    | bad b ds' => rfl
    | jump callee vs ds' =>
      by_cases hm : callee ∈ scc
      · simp only [hm, ↓reduceIte]
        rw [Outcome.observe_prependDrops, Outcome.observe_prependDrops]
        cases (cont callee vs).observe <;> simp [List.append_assoc]
      · simp [hm]
  | ite cond yes no ihy ihn =>
    intro bound tainted d1 d2 fs1 fs2 env1 env2 hchk hrel hft
    simp only [checkStmt, Bool.and_eq_true] at hchk
    rcases hchk with ⟨⟨hsc, hy⟩, hn⟩
    have hc := evalExpr_rel hextNF hrel cond hsc
    have hnb := evalExpr_no_bad hextT hft hrel.envValid (fun s hs => (hrel.fsEq s hs).2) hextNF cond hsc
    simp only [execFrame, stepBody]
    cases h1 : evalExpr ext fs1 d1 env1 cond with
    | bad _ => simp [h1, ExprResSafe] at hnb
    | trap t1 =>
      cases h2 : evalExpr ext fs2 d2 env2 cond <;> simp [h1, h2, ExprResRel] at hc
      subst hc; rfl
    | ok v1 =>
      cases h2 : evalExpr ext fs2 d2 env2 cond <;> simp [h1, h2, ExprResRel] at hc
      rcases hc with ⟨rfl, _, _⟩
      cases v1 with
      | bool b =>
        cases b with
        | true => exact ihy bound tainted d1 d2 fs1 fs2 env1 env2 hy hrel hft
        | false => exact ihn bound tainted d1 d2 fs1 fs2 env1 env2 hn hrel hft
      | u64 _ | own _ => exact rfl
      | ref loc =>
        cases loc with
        | ext _ => exact rfl
        | frame d s => by_cases h : d == d1 <;> simp [Val.mapDepth, h, Outcome.observe]
  | nonTailAdd _ _ _ =>
    intro _ _ _ _ _ _ _ _ hchk; simp [checkStmt] at hchk
  | dropAfterCall _ _ _ =>
    intro _ _ _ _ _ _ _ _ hchk; simp [checkStmt] at hchk

-- ============================================================================
-- Theorem 1: Phase 1 Self-TCO Exact Semantic & Drop-Trace Equivalence
-- ============================================================================

theorem self_tco_equiv_aux {p : Program} {selfId : FuncId} {f : Func} {ext : ExtStore}
    (hp : p.get? selfId = some f)
    (hchk : checkSelfTailrec p selfId = true)
    (hextNF : ExtNoFrameRef ext) (hextT : ExtTotal ext) :
    ∀ (fuel : Nat) (d1 : Nat) (fs1 fs2 : FrameStore) (args : List Val),
      args.length = f.params.length →
      ValsNoFrameRef args →
      (evalRecCall p ext fuel fs1 d1 f args).observe =
      (evalSelfLoop f selfId ext fuel fs2 args).observe := by
  have hbody : checkStmt p [selfId] f.params [] f.body = true := by
    simp [checkSelfTailrec, hp, Bool.and_eq_true] at hchk
    exact hchk.2
  intro fuel
  induction fuel with
  | zero => intro _ _ _ _ _ _; rfl
  | succ fuel ih =>
    intro d1 fs1 fs2 args hlen hnf
    rcases Env.bindParams_of_eq_len f.params args hlen.symm with ⟨env, henv⟩
    have hrel := FrameRel.init (d1 := d1) (d2 := 1) (fs1 := fs1) (fs2 := fs2) henv hnf
    have hft := FrameBoundTotal.init hlen.symm d1 fs1
    let fs2' := fs2.writeEnv 1 f.params args
    have hstep := execFrame_equiv (p := p) (scc := [selfId]) hextNF hextT
      (evalRecCall p ext fuel)
      (fun callee vs =>
        if callee == selfId then evalSelfLoop f selfId ext fuel fs2' vs else .trap .badArity [] 1)
      (fun callee vs d1' fs1' hmem hvnf f' hp' hlen' => by
        have hceq : callee = selfId := by simpa using hmem
        subst hceq
        rw [hp] at hp'
        injection hp' with hfeq
        subst hfeq
        simp only [beq_self_eq_true, ↓reduceIte]
        exact ih (d1' + 1) fs1' fs2' vs hlen' hvnf)
      f.body f.params [] d1 1 (fs1.writeEnv d1 f.params args) fs2' env env hbody hrel hft
    simp only [evalRecCall, evalSelfLoop, henv]
    rw [hstep]
    cases stepBody ext fs2' 1 env f.body with
    | ret v ds => rfl
    | trap t ds => rfl
    | bad b ds => rfl
    | jump callee vs ds =>
      by_cases hc : callee = selfId
      · subst hc
        simp [Outcome.observe_prependDrops]; rfl
      · simp [hc, beq_false_of_ne hc, Outcome.observe]

theorem self_tco_exact_equiv {p : Program} {selfId : FuncId} {f : Func} {ext : ExtStore}
    (hp : p.get? selfId = some f)
    (hchk : checkSelfTailrec p selfId = true)
    (hextNF : ExtNoFrameRef ext) (hextT : ExtTotal ext)
    (fuel : Nat) (args : List Val)
    (hlen : args.length = f.params.length) (hnf : ValsNoFrameRef args) :
    (evalRec p ext fuel selfId args).observe =
    (runSelfLoop f selfId ext fuel args).observe := by
  simp only [evalRec, runSelfLoop, hp]
  exact self_tco_equiv_aux hp hchk hextNF hextT fuel 1 FrameStore.empty FrameStore.empty args hlen hnf

-- ============================================================================
-- Theorem 2: Constant Stack Depth Bound (O(1) stack space)
-- ============================================================================

theorem Outcome.maxStack_prependDrops (ds : List DropEvent) (o : Outcome) :
    (o.prependDrops ds).maxStack = o.maxStack := by
  cases o <;> rfl

theorem self_tco_constant_stack (f : Func) (selfId : FuncId) (ext : ExtStore) :
    ∀ (fuel : Nat) (fs : FrameStore) (args : List Val),
      (evalSelfLoop f selfId ext fuel fs args).maxStack ≤ 1 := by
  intro fuel
  induction fuel with
  | zero => intro fs args; simp [evalSelfLoop, Outcome.maxStack]
  | succ fuel ih =>
    intro fs args
    simp only [evalSelfLoop]
    cases Env.bindParams f.params args with
    | none => simp [Outcome.maxStack]
    | some env =>
      dsimp only
      cases stepBody ext (fs.writeEnv 1 f.params args) 1 env f.body with
      | ret _ _ | trap _ _ | bad _ _ => simp [Outcome.maxStack]
      | jump callee vs ds =>
        by_cases hc : callee = selfId
        · subst hc
          simp only [beq_self_eq_true, ↓reduceIte, Outcome.maxStack_prependDrops]
          exact ih (fs.writeEnv 1 f.params args) vs
        · simp [beq_false_of_ne hc, Outcome.maxStack]

theorem runSelfLoop_constant_stack (f : Func) (selfId : FuncId) (ext : ExtStore)
    (fuel : Nat) (args : List Val) :
    (runSelfLoop f selfId ext fuel args).maxStack ≤ 1 :=
  self_tco_constant_stack f selfId ext fuel FrameStore.empty args

-- ============================================================================
-- Theorem 3: Borrow Safety (No Dangling Frame Reference in Lowered Loop)
-- ============================================================================

theorem stepBody_no_bad {p : Program} {scc : List FuncId} {ext : ExtStore}
    (hextNF : ExtNoFrameRef ext) (hextT : ExtTotal ext) :
    ∀ (stmt : Stmt) (bound tainted : List VarId) (d : Nat) (fs : FrameStore) (env : Env),
      checkStmt p scc bound tainted stmt = true →
      FrameBoundTotal bound d fs →
      (∀ x v, env x = some v → v.validFrame bound d) →
      (∀ x v, x ∉ tainted → env x = some v → v.noFrameRef) →
      (∀ s, s ∈ bound → ∀ v, fs d s = some v → v.validFrame bound d) →
      match stepBody ext fs d env stmt with
      | .bad _ _ => False
      | .jump _ vs _ => ValsNoFrameRef vs
      | _ => True := by
  intro stmt
  induction stmt with
  | ret e =>
    intro bound tainted d fs env hchk hft hval _ hfsval
    simp only [checkStmt, Bool.and_eq_true] at hchk
    have hnb := evalExpr_no_bad hextT hft hval hfsval hextNF e hchk.1
    simp only [stepBody]
    cases h : evalExpr ext fs d env e <;> simp [h, ExprResSafe] at hnb ⊢
  | tailCall callee args =>
    intro bound tainted d fs env hchk hft hval hunt hfsval
    simp only [checkStmt, Bool.and_eq_true] at hchk
    have hrel : FrameRel bound tainted d d fs fs env env :=
      ⟨fun x => by cases hx : env x with | none => rfl | some v =>
          have hv := hval x v hx
          cases v with
          | u64 _ | bool _ | own _ => rfl
          | ref loc => cases loc with | ext _ => rfl | frame d' s => rcases hv with ⟨rfl, _⟩; simp [Val.mapDepth],
       hval, hunt,
       fun s hs => ⟨by cases hf : fs d s with | none => rfl | some v =>
          have hv := hfsval s hs v hf
          cases v with
          | u64 _ | bool _ | own _ => rfl
          | ref loc => cases loc with | ext _ => rfl | frame d' s' => rcases hv with ⟨rfl, _⟩; simp [Val.mapDepth],
        hfsval s hs⟩⟩
    have ha := evalArgs_rel hextNF hrel args hchk.2
    have hargs_nb : ∀ a ∈ args, exprWellScoped bound a = true := by
      intro a ha_mem
      exact (Bool.and_eq_true .. |>.mp (List.all_eq_true.mp hchk.2 a ha_mem)).1
    have hno_bad_args : match evalArgs ext fs d env args with | .bad _ => False | _ => True := by
      clear ha hchk hrel
      induction args with
      | nil => trivial
      | cons a as iha =>
        simp only [evalArgs]
        have h1 := evalExpr_no_bad hextT hft hval hfsval hextNF a (hargs_nb a (List.mem_cons_self ..))
        cases he1 : evalExpr ext fs d env a <;> simp [he1, ExprResSafe] at h1
        · have h2 := iha (fun x hx => hargs_nb x (List.mem_cons_of_mem a hx))
          cases has1 : evalArgs ext fs d env as <;> simp [has1] at h2 ⊢
        · trivial
    simp only [stepBody]
    cases h : evalArgs ext fs d env args <;> simp [h, ArgsResRel] at ha hno_bad_args ⊢
    exact ha
  | letBind x e rest ih =>
    intro bound tainted d fs env hchk hft hval hunt hfsval
    simp only [checkStmt, Bool.and_eq_true] at hchk
    have hrel : FrameRel bound tainted d d fs fs env env :=
      ⟨fun y => by cases hy : env y with | none => rfl | some v =>
          have hv := hval y v hy
          cases v with
          | u64 _ | bool _ | own _ => rfl
          | ref loc => cases loc with | ext _ => rfl | frame d' s => rcases hv with ⟨rfl, _⟩; simp [Val.mapDepth],
       hval, hunt,
       fun s hs => ⟨by cases hf : fs d s with | none => rfl | some v =>
          have hv := hfsval s hs v hf
          cases v with
          | u64 _ | bool _ | own _ => rfl
          | ref loc => cases loc with | ext _ => rfl | frame d' s' => rcases hv with ⟨rfl, _⟩; simp [Val.mapDepth],
        hfsval s hs⟩⟩
    have he := evalExpr_rel hextNF hrel e hchk.1
    have hnb := evalExpr_no_bad hextT hft hval hfsval hextNF e hchk.1
    simp only [stepBody]
    cases h : evalExpr ext fs d env e <;> simp [h, ExprResRel, ExprResSafe] at he hnb ⊢
    rename_i v
    rcases he with ⟨_, hv, hnt⟩
    have hrel' := hrel.write_slot x e v hv hnt
    have hft' := hft.write x v
    exact ih (x :: bound) _ d (fs.write d x v) (env.set x v) hchk.2 hft' hrel'.envValid hrel'.envUntainted
      (fun s hs => (hrel'.fsEq s hs).2)
  | drop _ rest ih =>
    intro bound tainted d fs env hchk hft hval hunt hfsval
    simp only [checkStmt] at hchk
    have hr := ih bound tainted d fs env hchk hft hval hunt hfsval
    simp only [stepBody]
    cases h : stepBody ext fs d env rest <;> simp [h] at hr ⊢
    exact hr
  | ite cond yes no ihy ihn =>
    intro bound tainted d fs env hchk hft hval hunt hfsval
    simp only [checkStmt, Bool.and_eq_true] at hchk
    have hnb := evalExpr_no_bad hextT hft hval hfsval hextNF cond hchk.1.1
    simp only [stepBody]
    cases h : evalExpr ext fs d env cond <;> simp [h, ExprResSafe] at hnb ⊢
    rename_i v
    cases v with
    | bool b =>
      cases b with
      | true => exact ihy bound tainted d fs env hchk.1.2 hft hval hunt hfsval
      | false => exact ihn bound tainted d fs env hchk.2 hft hval hunt hfsval
    | u64 _ | own _ | ref _ => trivial
  | nonTailAdd _ _ _ => intro _ _ _ _ _ hchk; simp [checkStmt] at hchk
  | dropAfterCall _ _ _ => intro _ _ _ _ _ hchk; simp [checkStmt] at hchk

theorem self_tco_borrow_safety {p : Program} {selfId : FuncId} {f : Func} {ext : ExtStore}
    (hp : p.get? selfId = some f)
    (hchk : checkSelfTailrec p selfId = true)
    (hextNF : ExtNoFrameRef ext) (hextT : ExtTotal ext) :
    ∀ (fuel : Nat) (fs : FrameStore) (args : List Val),
      ValsNoFrameRef args →
      ∀ b ds, evalSelfLoop f selfId ext fuel fs args ≠ .bad b ds := by
  have hbody : checkStmt p [selfId] f.params [] f.body = true := by
    simp [checkSelfTailrec, hp, Bool.and_eq_true] at hchk
    exact hchk.2
  intro fuel
  induction fuel with
  | zero => intro _ _ _ b ds h; simp [evalSelfLoop] at h
  | succ fuel ih =>
    intro fs args hnf b ds
    simp only [evalSelfLoop]
    cases hb : Env.bindParams f.params args with
    | none => simp
    | some env =>
      have hlen := Env.bindParams_length f.params args env hb
      have hrel := FrameRel.init (d1 := 1) (d2 := 1) (fs1 := fs) (fs2 := fs) hb hnf
      have hft := FrameBoundTotal.init hlen 1 fs
      have hsb := stepBody_no_bad hextNF hextT f.body f.params [] 1
        (fs.writeEnv 1 f.params args) env hbody hft hrel.envValid hrel.envUntainted
        (fun s hs => (hrel.fsEq s hs).2)
      dsimp only
      cases hs : stepBody ext (fs.writeEnv 1 f.params args) 1 env f.body with
      | ret _ _ | trap _ _ => simp
      | bad b' ds' => simp [hs] at hsb
      | jump callee vs ds' =>
        simp only [hs] at hsb
        by_cases hc : callee = selfId
        · subst hc
          simp only [beq_self_eq_true, ↓reduceIte]
          intro hbad
          cases hev : evalSelfLoop f callee ext fuel (fs.writeEnv 1 f.params args) vs with
          | ok _ _ _ | trap _ _ _ | diverge _ => simp [hev, Outcome.prependDrops] at hbad
          | bad b'' ds'' => exact ih (fs.writeEnv 1 f.params args) vs hsb b'' ds'' hev
        · simp [beq_false_of_ne hc]

-- ============================================================================
-- Theorem 4: Precondition, Invariant, Arithmetic-Safety, and Postcondition
-- Preservation Across Lowered Self-TCO Loop Iterations
-- ============================================================================

def SelfContractValid (f : Func) (selfId : FuncId) (ext : ExtStore)
    (Pre : List Val → Prop)
    (Inv : List Val → List Val → Prop)
    (Post : List Val → Val → Prop) : Prop :=
  ∀ (entry cur : List Val) (fs : FrameStore),
    Pre cur → Inv entry cur →
    ∃ env, Env.bindParams f.params cur = some env ∧
      match stepBody ext (fs.writeEnv 1 f.params cur) 1 env f.body with
      | .ret v _ => Post entry v
      | .jump callee vs _ => callee = selfId ∧ Pre vs ∧ Inv entry vs
      | .trap _ _ => False
      | .bad _ _ => False

theorem self_tco_preserves_contracts {f : Func} {selfId : FuncId} {ext : ExtStore}
    {Pre : List Val → Prop} {Inv : List Val → List Val → Prop} {Post : List Val → Val → Prop}
    (hvc : SelfContractValid f selfId ext Pre Inv Post) :
    ∀ (fuel : Nat) (entry cur : List Val) (fs : FrameStore),
      Pre cur → Inv entry cur →
      match evalSelfLoop f selfId ext fuel fs cur with
      | .ok v _ _ => Post entry v
      | .diverge _ => True
      | .trap _ _ _ => False
      | .bad _ _ => False := by
  intro fuel
  induction fuel with
  | zero => intro _ _ _ _ _; simp [evalSelfLoop]
  | succ fuel ih =>
    intro entry cur fs hpre hinv
    rcases hvc entry cur fs hpre hinv with ⟨env, henv, hstep⟩
    simp only [evalSelfLoop, henv]
    cases hs : stepBody ext (fs.writeEnv 1 f.params cur) 1 env f.body with
    | ret v ds => simp [hs] at hstep; exact hstep
    | trap t ds => simp [hs] at hstep
    | bad b ds => simp [hs] at hstep
    | jump callee vs ds =>
      simp only [hs] at hstep
      rcases hstep with ⟨hceq, hpre', hinv'⟩
      subst hceq
      simp only [beq_self_eq_true, ↓reduceIte]
      have hrec := ih entry vs (fs.writeEnv 1 f.params cur) hpre' hinv'
      cases hev : evalSelfLoop f callee ext fuel (fs.writeEnv 1 f.params cur) vs with
      | ok v ds' s => rw [hev] at hrec; exact hrec
      | diverge ds' => trivial
      | trap t ds' s => rw [hev] at hrec; exact hrec
      | bad b ds' => rw [hev] at hrec; exact hrec

-- ============================================================================
-- Theorem 5: Soundness Counterexamples Justifying Witchy's Rejection Rules
-- ============================================================================

def badFrameBorrowFn : Func :=
  { name := "bad_borrow"
    params := [0, 1]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.deref (.var 1)))
        (.tailCall 0 [.sub (.var 0) (.litU64 1), .borrowFrame 0]) }

theorem frame_borrow_rejected_and_unsound :
    checkSelfTailrec [badFrameBorrowFn] 0 = false ∧
    (evalRec [badFrameBorrowFn] (fun _ => some (.u64 99)) 5 0 [.u64 1, .ref (.ext 0)]).observe ≠
    (runSelfLoop badFrameBorrowFn 0 (fun _ => some (.u64 99)) 5 [.u64 1, .ref (.ext 0)]).observe := by
  constructor
  · decide
  · intro h
    have h1 : (evalRec [badFrameBorrowFn] (fun _ => some (.u64 99)) 5 0 [.u64 1, .ref (.ext 0)]).observe =
              .ok (.u64 1) [] := rfl
    have h2 : (runSelfLoop badFrameBorrowFn 0 (fun _ => some (.u64 99)) 5 [.u64 1, .ref (.ext 0)]).observe =
              .ok (.u64 0) [] := rfl
    rw [h1, h2] at h
    injection h with hv
    injection hv with hn
    omega

def pendingDropFn : Func :=
  { name := "pending_drop"
    params := [0]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.litU64 0))
        (.letBind 1 (.litOwn 10)
          (.ite (.eq (.var 0) (.litU64 1))
            (.dropAfterCall 1 0 [.sub (.var 0) (.litU64 1)])
            (.letBind 2 (.litOwn 20)
              (.dropAfterCall 2 0 [.sub (.var 0) (.litU64 1)])))) }

def hoistedDropFn : Func :=
  { name := "hoisted_drop"
    params := [0]
    isTailrec := true
    body :=
      .ite (.eq (.var 0) (.litU64 0))
        (.ret (.litU64 0))
        (.letBind 1 (.litOwn 10)
          (.ite (.eq (.var 0) (.litU64 1))
            (.drop 1 (.tailCall 0 [.sub (.var 0) (.litU64 1)]))
            (.letBind 2 (.litOwn 20)
              (.drop 2 (.tailCall 0 [.sub (.var 0) (.litU64 1)]))))) }

theorem pending_drop_rejected_and_reorders_trace :
    checkSelfTailrec [pendingDropFn] 0 = false ∧
    (evalRec [pendingDropFn] (fun _ => some (.u64 0)) 5 0 [.u64 2]).observe = .ok (.u64 0) [10, 20] ∧
    (runSelfLoop hoistedDropFn 0 (fun _ => some (.u64 0)) 5 [.u64 2]).observe = .ok (.u64 0) [20, 10] :=
  ⟨by decide, rfl, rfl⟩

end Tailrec
