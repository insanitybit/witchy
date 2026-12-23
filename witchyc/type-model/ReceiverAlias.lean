import HeaderSelection

/- A source impl can spell its receiver through a chain of aliases.
   Each definition has its own slots. Applications supply all inputs,
   including defaults, in order. The executable traversal checks arity,
   scope and every formation premise before following the body. -/
namespace ReceiverAlias
open Equations HeaderSelection

inductive Source where
  | term (t : Term)
  | use (name : Nat) (args : List Term)
  deriving DecidableEq

structure Need where
  traitId : Nat
  receiver : Term
  deriving DecidableEq

structure Definition where
  arity : Nat
  needs : List Need
  body : Source

abbrev Table := Nat → Option Definition
abbrev Laws := Nat → Value → Prop
abbrev Subst := Nat → Term

def subst (s : Subst) : Term → Term
  | .slot i => s i
  | .head n => .head n
  | .app a b => .app (subst s a) (subst s b)

theorem eval_subst (s : Subst) (ρ : Assignment) (t : Term) :
    eval ρ (subst s t) = eval (eval ρ ∘ s) t := by
  induction t <;> simp_all [subst,eval]

theorem id_subst (t : Term) : subst Term.slot t = t := by
  induction t <;> simp_all [subst]

theorem compose (s t : Subst) (e : Term) :
    subst s (subst t e) = subst (subst s ∘ t) e := by
  induction e <;> simp_all [subst]

def withinScope (n : Nat) (t : Term) : Bool := (slots t).all (· < n)

theorem scoped_eq {n : Nat} {ρ σ : Assignment} (agree : ∀ i < n, ρ i = σ i)
    {t : Term} (ok : withinScope n t = true) : eval ρ t = eval σ t :=
  writes t (fun i m => agree i (of_decide_eq_true (List.all_eq_true.mp ok i m)))

-- Total environments simplify the two evaluation laws. Scoped terms
-- above never observe the extension past the last supplied argument.
def bind (args : List Term) (s : Subst) : Subst :=
  fun i => subst s (args[i]?.getD (.head 0))

def install (args : List Term) (ρ : Assignment) : Assignment :=
  fun i => eval ρ (args[i]?.getD (.head 0))

theorem binding (args : List Term) (s : Subst) (ρ : Assignment) :
    eval ρ ∘ bind args s = install args (eval ρ ∘ s) := by
  funext i
  exact eval_subst s ρ _

theorem supplied (args : List Term) (s : Subst) (ρ : Assignment) (i : Nat)
    (h : i < args.length) : eval ρ (bind args s i) = eval (eval ρ ∘ s) args[i] := by
  simp [bind,h,eval_subst]

def Need.fill (s : Subst) (b : Need) : Need := ⟨b.traitId,subst s b.receiver⟩

def Satisfies (laws : Laws) (ρ : Assignment) (bs : List Need) : Prop :=
  ∀ b ∈ bs, laws b.traitId (eval ρ b.receiver)

def coveredNeeds (known : List Need) (s : Subst) (d : Definition) : Bool :=
  d.needs.all fun b => withinScope d.arity b.receiver && known.contains (b.fill s)

theorem discharged {known : List Need} {s : Subst} {d : Definition}
    (done : coveredNeeds known s d = true) {laws ρ}
    (ok : Satisfies laws ρ known) : Satisfies laws (eval ρ ∘ s) d.needs := by
  intro b m
  simp [coveredNeeds] at done
  have actual := ok (b.fill s) (done b m).2
  simpa [Need.fill,eval_subst] using actual

/- The judgment uses values, without the syntactic substitution or
   the budget of the normalization algorithm. Even if no occurrence
   of an argument survives, its required bound must still hold. -/
inductive Forms (ds : Table) (laws : Laws) : Nat → Assignment → Source → Value → Prop where
  | term {n ρ t} (inside : withinScope n t = true) :
      Forms ds laws n ρ (.term t) (eval ρ t)
  | use {n ρ name args d v}
      (declared : ds name = some d)
      (arity : args.length = d.arity)
      (inside : args.all (withinScope n) = true)
      (premises : Satisfies laws (install args ρ) d.needs)
      (body : Forms ds laws d.arity (install args ρ) d.body v) :
      Forms ds laws n ρ (.use name args) v

theorem functional {ds laws n ρ e x y} (a : Forms ds laws n ρ e x)
    (b : Forms ds laws n ρ e y) : x = y := by
  induction a generalizing y with
  | term => cases b; rfl
  | use da _ _ _ _ ih =>
    cases b with
    | use db _ _ _ sub =>
      have same := Option.some.inj (db.symm.trans da)
      subst_vars
      exact ih sub

def expand (ds : Table) (known : List Need) : Nat → Nat → Subst → Source → Option Term
  | 0, _, _, _ => none
  | _+1, n, s, .term t => if withinScope n t then some (subst s t) else none
  | fuel+1, n, s, .use name args => do
    let d ← ds name
    if args.length == d.arity && args.all (withinScope n) && coveredNeeds known (bind args s) d then
      expand ds known fuel d.arity (bind args s) d.body
    else none

theorem sound {ds known fuel n s e t}
    (accepted : expand ds known fuel n s e = some t)
    {laws ρ} (given : Satisfies laws ρ known) :
    Forms ds laws n (eval ρ ∘ s) e (eval ρ t) := by
  induction fuel generalizing n s e with
  | zero => simp [expand] at accepted
  | succ fuel ih =>
    cases e with
    | term u =>
      simp [expand] at accepted
      rw [← accepted.2,eval_subst]
      exact .term accepted.1
    | use name args =>
      cases h : ds name with
      | none => simp [expand,h] at accepted
      | some d =>
        simp [expand,h] at accepted
        obtain ⟨⟨⟨arity,ok⟩,ready⟩,body⟩ := accepted
        apply Forms.use h arity (List.all_eq_true.mpr ok)
        · rw [← binding]
          exact discharged ready given
        · rw [← binding]
          exact ih body

def resolve (ds : Table) (known : List Need) (fuel n : Nat) (e : Source) : Option Term :=
  expand ds known fuel n Term.slot e

theorem formed {ds known fuel n e t}
    (accepted : resolve ds known fuel n e = some t)
    {laws ρ} (given : Satisfies laws ρ known) :
    Forms ds laws n ρ e (eval ρ t) := by
  exact sound accepted given

theorem same_value {ds known fuel n e t}
    (accepted : resolve ds known fuel n e = some t)
    {laws ρ v} (given : Satisfies laws ρ known) :
    Forms ds laws n ρ e v ↔ eval ρ t = v := by
  constructor
  · exact fun h => functional (formed accepted given) h
  · rintro rfl
    exact formed accepted given

theorem one_expansion {ds bs cs fuel extra n s e t u}
    (a : expand ds bs fuel n s e = some t)
    (b : expand ds cs extra n s e = some u) : t = u := by
  induction fuel generalizing n s e extra with
  | zero => simp [expand] at a
  | succ fuel ih =>
    cases extra with
    | zero => simp [expand] at b
    | succ extra =>
      cases e with
      | term v =>
        simp [expand] at a b
        exact a.2.symm.trans b.2
      | use name args =>
        cases h : ds name with
        | none => simp [expand,h] at a
        | some d =>
          simp [expand,h] at a b
          exact ih a.2 b.2

/- Normalize only the receiver. Trait arguments and the associated
   answer are already scoped terms. Key comparison ignores premises,
   while a call must establish every premise of the chosen declaration. -/
structure Impl where
  traitId : Nat
  arity : Nat
  needs : List Need
  receiver : Source
  inputs : List Term
  output : Term
  bodyId : Nat
  deriving DecidableEq

def Impl.header (d : Impl) (t : Term) : Header :=
  ⟨d.traitId,t,d.inputs,d.output,d.bodyId⟩

def determinedInputs (d : Impl) (h : Header) : Bool :=
  (List.range d.arity).all fun i => decide (i ∈ slots h.pattern)

def enter (ds : Table) (fuel : Nat) (d : Impl) : Option Header :=
  if withinScope d.arity d.output && d.inputs.all (withinScope d.arity) &&
      d.needs.all (fun b => withinScope d.arity b.receiver) then
    (resolve ds d.needs fuel d.arity d.receiver).bind fun t =>
      if determinedInputs d (d.header t) then some (d.header t) else none
  else none

theorem enter_spec {ds fuel d h} (ok : enter ds fuel d = some h) :
    (∃ t, resolve ds d.needs fuel d.arity d.receiver = some t ∧ d.header t = h) ∧
    determinedInputs d h = true := by
  unfold enter at ok
  split at ok
  · cases eq : resolve ds d.needs fuel d.arity d.receiver with
    | none => simp [eq] at ok
    | some t =>
      simp [eq] at ok
      obtain ⟨ready,rfl⟩ := ok
      exact ⟨⟨t,rfl,rfl⟩,ready⟩
  · contradiction

theorem entered {ds fuel d h} (ok : enter ds fuel d = some h) :
    ∃ t, resolve ds d.needs fuel d.arity d.receiver = some t ∧ d.header t = h :=
  (enter_spec ok).1

theorem same_inputs {ds fuel d h ρ σ k} (ok : enter ds fuel d = some h)
    (left : h.apply ρ = k) (right : h.apply σ = k) :
    ∀ i < d.arity, ρ i = σ i := by
  have visible := (enter_spec ok).2
  have eq : eval ρ h.pattern = eval σ h.pattern := by
    rw [pattern_eval,pattern_eval,left,right]
  exact fun i n => reads eq (of_decide_eq_true (List.all_eq_true.mp visible i (List.mem_range.mpr n)))

theorem one_header {ds m n d h g}
    (a : enter ds m d = some h) (b : enter ds n d = some g) : h = g := by
  obtain ⟨t,p,rfl⟩ := entered a
  obtain ⟨u,q,rfl⟩ := entered b
  exact congrArg d.header (one_expansion p q)

def Matches (ds : Table) (laws : Laws) (d : Impl) (ρ : Assignment)
    (k : Key) (r : Result) : Prop :=
  Satisfies laws ρ d.needs ∧ d.traitId = k.traitId ∧
  Forms ds laws d.arity ρ d.receiver k.receiver ∧ d.inputs.map (eval ρ) = k.inputs ∧
  r = ⟨d.bodyId,eval ρ d.output⟩

theorem matches_iff {ds fuel d h laws ρ k r} (ok : enter ds fuel d = some h) :
    Matches ds laws d ρ k r ↔
    Satisfies laws ρ d.needs ∧ h.apply ρ = k ∧ h.result ρ = r := by
  obtain ⟨t,res,rfl⟩ := entered ok
  cases k
  simp only [Matches,Impl.header,Header.apply,Header.result,Key.mk.injEq]
  constructor
  · rintro ⟨prem,id,form,ins,hr⟩
    exact ⟨prem,⟨id,(same_value res prem).mp form,ins⟩,hr.symm⟩
  · rintro ⟨prem,⟨id,eq,ins⟩,hr⟩
    exact ⟨prem,id,(same_value res prem).mpr eq,ins,hr.symm⟩

def prepare (ds : Table) (fuel : Nat) : List Impl → Option (List Header)
  | [] => some []
  | d :: entries => do
    let h ← enter ds fuel d
    let hs ← prepare ds fuel entries
    return h :: hs

theorem kept {ds fuel entries hs}
    (ok : prepare ds fuel entries = some hs) {d} (m : d ∈ entries) :
    ∃ h ∈ hs, enter ds fuel d = some h := by
  induction entries generalizing hs with
  | nil => contradiction
  | cons e tail ih =>
    cases hd : enter ds fuel e with
    | none => simp [prepare,hd] at ok
    | some g =>
      cases ht : prepare ds fuel tail with
      | none => simp [prepare,hd,ht] at ok
      | some gs =>
        simp [prepare,hd,ht] at ok
        subst hs
        rcases List.mem_cons.mp m with rfl | mem
        · exact ⟨g,List.mem_cons_self ..,hd⟩
        · obtain ⟨h,l,v⟩ := ih ht mem
          exact ⟨h,List.mem_cons_of_mem _ l,v⟩

theorem unique_result {ds laws fuel entries hs k r}
    (ok : prepare ds fuel entries = some hs) (choice : select fuel hs k = some r)
    {d ρ v} (m : d ∈ entries) (answer : Matches ds laws d ρ k v) : v = r := by
  obtain ⟨h,l,vh⟩ := kept ok m
  obtain ⟨_,key,body⟩ := (matches_iff vh).mp answer
  exact (HeaderSelection.sound choice).2 v ⟨h,l,ρ,key,body⟩

theorem collision_refused {ds laws fuel a b h g k ρ σ x y rest}
    (ha : enter ds fuel a = some h) (hb : enter ds fuel b = some g)
    (ma : Matches ds laws a ρ k x) (mb : Matches ds laws b σ k y) :
    coherent fuel (h :: g :: rest) = false := by
  cases co : coherent fuel (h :: g :: rest) with
  | false => rfl
  | true =>
    rw [coherent] at co
    have checked := List.all_eq_true.mp (Bool.and_eq_true_iff.mp (Bool.and_eq_true_iff.mp co).1).2
    exact False.elim <| disjoint (checked g (List.mem_cons_self ..))
      ⟨k,⟨ρ,((matches_iff ha).mp ma).2.1⟩,⟨σ,((matches_iff hb).mp mb).2.1⟩⟩

-- Evidence supplies the actual substitution, original declaration and
-- body. The checker independently runs selection on the complete table.
abbrev Facts := List (Nat × Value)

def holds (facts : Facts) : Laws := fun i x => (i,x) ∈ facts

structure Evidence where
  origin : Nat
  args : List Value
  result : Result

def Evidence.atSlot (ev : Evidence) : Assignment :=
  fun i => ev.args[i]?.getD (.head 0)

def supports (facts : Facts) (bs : List Need) (ρ : Assignment) : Bool :=
  bs.all fun b => facts.contains (b.traitId,eval ρ b.receiver)

theorem supports_iff {facts bs ρ} :
    supports facts bs ρ = true ↔ Satisfies (holds facts) ρ bs := by
  simp [supports,Satisfies,holds]

def verify (ds : Table) (fuel : Nat) (entries : List Impl) (facts : Facts)
    (k : Key) (ev : Evidence) : Bool :=
  match prepare ds fuel entries,entries[ev.origin]? with
  | some hs,some d =>
    match enter ds fuel d with
    | some h => ev.args.length == d.arity && supports facts d.needs ev.atSlot &&
        h.apply ev.atSlot == k && h.result ev.atSlot == ev.result &&
        select fuel hs k == some ev.result
    | none => false
  | _,_ => false

theorem verified {ds fuel entries facts k ev}
    (ok : verify ds fuel entries facts k ev = true) :
    (∃ d, entries[ev.origin]? = some d ∧ ev.args.length = d.arity ∧
          Matches ds (holds facts) d ev.atSlot k ev.result) ∧
    ∀ d ∈ entries, ∀ ρ v, Matches ds (holds facts) d ρ k v → v = ev.result := by
  unfold verify at ok
  split at ok
  next hs d table atD =>
    split at ok
    next h member =>
      simp only [Bool.and_eq_true,beq_iff_eq,supports_iff] at ok
      obtain ⟨⟨⟨⟨arity,bounds⟩,key⟩,body⟩,choice⟩ := ok
      exact ⟨⟨d,atD,arity,(matches_iff member).mpr ⟨bounds,key,body⟩⟩,
        fun _ m _ _ matchD => unique_result table choice m matchD⟩
    next => contradiction
  next => contradiction

theorem position {ds fuel entries hs}
    (ok : prepare ds fuel entries = some hs) {d : Impl} {i : Nat} (atD : entries[i]? = some d) :
    ∃ h, hs[i]? = some h ∧ enter ds fuel d = some h := by
  induction entries generalizing hs i with
  | nil => simp at atD
  | cons e tail ih =>
    cases hd : enter ds fuel e with
    | none => simp [prepare,hd] at ok
    | some g =>
      cases ht : prepare ds fuel tail with
      | none => simp [prepare,hd,ht] at ok
      | some gs =>
        simp [prepare,hd,ht] at ok
        subst hs
        cases i with
        | zero =>
          have same : e = d := by simpa using atD
          subst d
          exact ⟨g,rfl,hd⟩
        | succ j => exact ih ht (i := j) atD

theorem distinct_headers {fuel hs} (ok : coherent fuel hs = true) : hs.Nodup := by
  induction hs with
  | nil => exact List.nodup_nil
  | cons h hs ih =>
    simp [coherent] at ok
    refine List.nodup_cons.mpr ⟨?_,ih ok.2⟩
    intro mem
    let ρ : Assignment := fun _ => .head 0
    have matchH : Fits h (h.apply ρ) := ⟨ρ,rfl⟩
    exact disjoint (ok.1.2 h mem) ⟨h.apply ρ,matchH,matchH⟩

theorem selected_table {ds fuel entries facts k ev}
    (ok : verify ds fuel entries facts k ev = true) :
    ∃ hs, prepare ds fuel entries = some hs ∧ coherent fuel hs = true := by
  unfold verify at ok
  split at ok
  next hs d table atD =>
    split at ok
    next h member =>
      have chosen : select fuel hs k = some ev.result :=
        by simpa using (Bool.and_eq_true_iff.mp ok).2
      unfold select at chosen
      split at chosen
      next v => exact ⟨hs,table,v⟩
      next => contradiction
    next => contradiction
  next => contradiction

/- A valid key fixes the position and every substituted argument as
   well as the output and body, even when several outputs are equal. -/
theorem evidence_unique {ds fuel entries facts k a b}
    (p : verify ds fuel entries facts k a = true)
    (q : verify ds fuel entries facts k b = true) : a = b := by
  obtain ⟨hs,table,well⟩ := selected_table p
  obtain ⟨⟨d,da,al,aa⟩,same⟩ := verified p
  obtain ⟨⟨e,eb,bl,bb⟩,_⟩ := verified q
  have result := same _ (List.mem_of_getElem? eb) _ _ bb
  obtain ⟨h,ha,inH⟩ := position table da
  obtain ⟨g,gb,inG⟩ := position table eb
  have ka := ((matches_iff inH).mp aa).2.1
  have kb := ((matches_iff inG).mp bb).2.1
  have hg := HeaderSelection.unique well (List.mem_of_getElem? ha)
    (List.mem_of_getElem? gb) ⟨_,ka⟩ ⟨_,kb⟩
  subst g
  have inBounds : a.origin < hs.length := by
    by_cases small : a.origin < hs.length
    · exact small
    · rw [List.getElem?_eq_none (by omega)] at ha
      contradiction
  have index : a.origin = b.origin :=
    (List.Nodup.getElem?_inj inBounds (distinct_headers well)).mp (ha.trans gb.symm)
  have de : d = e := by rw [index,eb] at da; exact Option.some.inj da.symm
  subst e
  have args : a.args = b.args := by
    apply List.ext_getElem (al.trans bl.symm)
    intro i u v
    have sameSlot := same_inputs inH ka kb i (al ▸ u)
    simpa [Evidence.atSlot,u,v] using sameSlot
  cases a
  cases b
  simp only [Evidence.mk.injEq]
  exact ⟨index,args,result.symm⟩

/- A receiver lifetime header must cover independent choices at all
   its positions. Zero represents the distinguished static lifetime.
   This check concerns equality and constants, before outlives facts. -/
abbrev Regions := List (Option Nat)

def useRegion (s : Nat → Nat) : Option Nat → Nat
  | some i => s i
  | none => 0

def General (fields : Regions) : Prop :=
  ∀ values : List Nat, values.length = fields.length →
    ∃ s, fields.map (useRegion s) = values

theorem distinct_origins {fields : Regions} {s : Nat → Nat}
    (h : (fields.map (useRegion s)).Nodup) : fields.Nodup := by
  induction fields with
  | nil => exact List.nodup_nil
  | cons x xs ih =>
    have both := List.nodup_cons.mp h
    exact List.nodup_cons.mpr ⟨fun m => both.1 (List.mem_map_of_mem m), ih both.2⟩

theorem general_iff {fields : Regions} :
    General fields ↔ fields.Nodup ∧ none ∉ fields := by
  constructor
  · intro all
    obtain ⟨s,hs⟩ := all (List.range fields.length) (by simp)
    obtain ⟨t,ht⟩ := all (List.replicate fields.length 1) (by simp)
    refine ⟨distinct_origins (s := s) (by rw [hs]; exact List.nodup_range),?_⟩
    intro bad
    have wrong : useRegion t none ∈ fields.map (useRegion t) := List.mem_map_of_mem bad
    rw [ht] at wrong
    simp [useRegion] at wrong
  · rintro ⟨nd,localOnly⟩
    induction fields with
    | nil =>
      intro xs h
      exact ⟨id,by simp_all⟩
    | cons x xs ih =>
      obtain ⟨fresh,tail⟩ := List.nodup_cons.mp nd
      cases x with
      | none => simp at localOnly
      | some i =>
        intro ys n
        cases ys with
        | nil => simp at n
        | cons v vs =>
          obtain ⟨s,h⟩ := ih tail (fun bad => localOnly (List.mem_cons_of_mem _ bad))
            vs (by simpa using n)
          let t := fun j => if j = i then v else s j
          have same : xs.map (useRegion t) = xs.map (useRegion s) := by
            apply List.map_congr_left
            rintro (_ | j) m
            · rfl
            · have diff : j ≠ i := by intro eq; subst j; exact fresh m
              simp [useRegion,t,diff]
          refine ⟨t,?_⟩
          rw [List.map_cons,same,h]
          simp [useRegion,t]

def universal (fields : Regions) : Bool := decide (fields.Nodup ∧ none ∉ fields)

theorem universal_iff {fields : Regions} : universal fields = true ↔ General fields := by
  simp [universal,general_iff]

theorem no_repeated (i : Nat) (a b : Regions) :
    ¬General (some i :: a ++ some i :: b) := by
  intro g
  exact (List.nodup_cons.mp (general_iff.mp g).1).1 (by simp)

end ReceiverAlias
