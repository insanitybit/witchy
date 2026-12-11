import Borrowck.Check

/-!
The one condition the soundness proof still needs beyond the checker: the kinds of pointee.

A reference points at a number, at a `PointsTo` token, or at a record or sum whose fields are
numbers or references (`ptOK`). A reference to an address, to a `PointsToRange`,
`AllocationToken` or `Allocation`, or to a record holding one of those, is outside it. The
Witchy compiler forms such references (`&Vec<U64>`), so the checker does not refuse them.

`tyOK`, `sigOK` and `fnInFragment` are the proof's own combinations of this condition with the
checker's well-formedness checks (`tyWF`, `sigWF`, `fnWF`).
-/
set_option linter.unusedSimpArgs false
set_option linter.unusedVariables false

namespace Borrowck.Proof

/-- A pointee: a number, a `PointsTo` token, or a record or sum whose fields are numbers or
references. -/
def ptOK (adts : List AdtDecl) : Pointee → Bool
  | .base b => b == .int || b == .pt
  | .adt a _ =>
      match adts[a]? with
      | some d => d.variants.all fun v => v.fields.all fun f => f == .base .int || f.isRef
      | none => false

/-- Every reference a leaf is points at a pointee of these kinds. -/
def leafKinds (adts : List AdtDecl) : Leaf → Bool
  | .base _ => true
  | .ref _ _ p => ptOK adts p

/-- Every reference a type holds points at a pointee of these kinds. -/
def tyKinds (adts : List AdtDecl) : Ty → Bool
  | .leaf t => leafKinds adts t
  | .adt a _ =>
      match adts[a]? with
      | some d => d.variants.all fun v => v.fields.all (leafKinds adts)
      | none => true

/-- The program is in the fragment: every reference its signatures and locals hold points at a
pointee of these kinds. -/
def inFragment (P : Program) : Bool :=
  P.fns.all fun f =>
    f.sig.params.all (tyKinds P.adts) && tyKinds P.adts f.sig.result &&
    match f.body with
    | none => true
    | some _ => f.locals.all fun l => tyKinds P.adts l.ty

/-! The proof's combinations. -/

def leafOK (adts : List AdtDecl) (ns : Nat) : Leaf → Bool
  | .base _ => true
  | .ref _ l p => ltOK ns l && p.lts.all (ltOK ns) && ptOK adts p

def adtOK (adts : List AdtDecl) (a : Nat) : Bool :=
  match adts[a]? with
  | some d => d.variants.all fun v => v.fields.all (leafOK adts d.nparams)
  | none => false

def tyOK (adts : List AdtDecl) (ns : Nat) : Ty → Bool
  | .leaf t => leafOK adts ns t
  | .adt a as => as.all (ltOK ns) && adtOK adts a

def sigOK (adts : List AdtDecl) (sig : Sig) : Bool :=
  sig.params.all (tyOK adts sig.nlts) && tyOK adts sig.nlts sig.result &&
  sig.outlives.all fun p => decide (p.1 < sig.nlts) && decide (p.2 < sig.nlts)

def fnInFragment (adts : List AdtDecl) (f : FnDecl) : Bool :=
  sigOK adts f.sig &&
  match f.body with
  | none => true
  | some body =>
    stmtOK adts f.locals f.locals.length body &&
    f.locals.all (fun l => tyOK adts l.nslots l.ty) &&
    decide ((collectSites body).map (·.1)).Nodup &&
    paramsOK f

theorem leafOK_of {adts ns} {t : Leaf} (hw : leafWF ns t = true) (hk : leafKinds adts t = true) :
    leafOK adts ns t = true := by
  cases t with
  | base b => rfl
  | ref k l p =>
    simp only [leafWF, Leaf.lts, List.all_cons, Bool.and_eq_true] at hw
    simp only [leafKinds] at hk
    simp [leafOK, hw.1, hw.2, hk]

theorem tyOK_of {adts ns} {t : Ty} (hw : tyWF adts ns t = true) (hk : tyKinds adts t = true) :
    tyOK adts ns t = true := by
  cases t with
  | leaf t => exact leafOK_of hw hk
  | adt a as =>
    simp only [tyWF, Bool.and_eq_true] at hw
    simp only [tyOK, hw.1, Bool.true_and]
    simp only [adtWF] at hw
    simp only [tyKinds] at hk
    simp only [adtOK]
    cases hd : adts[a]? with
    | none => simp [hd] at hw
    | some d =>
      simp only [hd, List.all_eq_true] at hw hk ⊢
      exact fun v hv f hf => leafOK_of (hw.2 v hv f hf) (hk v hv f hf)

theorem sigOK_of {adts} {sig : Sig} (hw : sigWF adts sig = true)
    (hk : sig.params.all (tyKinds adts) && tyKinds adts sig.result = true) : sigOK adts sig = true := by
  simp only [sigWF, Bool.and_eq_true, List.all_eq_true] at hw hk
  simp only [sigOK, Bool.and_eq_true, List.all_eq_true]
  exact ⟨⟨fun t ht => tyOK_of (hw.1.1 t ht) (hk.1 t ht), tyOK_of hw.1.2 hk.2⟩, hw.2⟩

end Borrowck.Proof
