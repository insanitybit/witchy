import Borrowck.Syntax

/-! Types: substitution, field and place types, variance, copy and linearity. -/
namespace Borrowck

def enumL {α} (l : List α) : List (Nat × α) := (List.range l.length).zip l

def Lt.subst (args : List Lt) : Lt → Lt
  | .v i => args.getD i .static
  | .static => .static

def Pointee.subst (args : List Lt) : Pointee → Pointee
  | .base b => .base b
  | .adt a as => .adt a (as.map (Lt.subst args))

def Leaf.subst (args : List Lt) : Leaf → Leaf
  | .base b => .base b
  | .ref k l p => .ref k (l.subst args) (p.subst args)

def Ty.subst (args : List Lt) : Ty → Ty
  | .leaf t => .leaf (t.subst args)
  | .adt a as => .adt a (as.map (Lt.subst args))

def Pointee.lts : Pointee → List Lt
  | .base _ => []
  | .adt _ as => as

def Leaf.lts : Leaf → List Lt
  | .base _ => []
  | .ref _ l p => l :: p.lts

def Ty.lts : Ty → List Lt
  | .leaf t => t.lts
  | .adt _ as => as

def Pointee.erase : Pointee → Pointee
  | .base b => .base b
  | .adt a as => .adt a (as.map fun _ => .static)

def Leaf.erase : Leaf → Leaf
  | .base b => .base b
  | .ref k _ p => .ref k .static p.erase

def Ty.erase : Ty → Ty
  | .leaf t => .leaf t.erase
  | .adt a as => .adt a (as.map fun _ => .static)

def Pointee.toTy : Pointee → Ty
  | .base b => .leaf (.base b)
  | .adt a as => .adt a as

/-- The pointee a place of this type would be, if it can be borrowed. -/
def Ty.toPointee : Ty → Option Pointee
  | .leaf (.base b) => some (.base b)
  | .leaf (.ref ..) => none
  | .adt a as => some (.adt a as)

def Base.isToken : Base → Bool
  | .pt | .range | .atok | .alloc | .counted | .node => true
  | _ => false

def Leaf.isCopy : Leaf → Bool
  | .base b => !b.isToken
  | .ref .shr _ _ => true
  | .ref .mut _ _ => false

def Leaf.hasTok : Leaf → Bool
  | .base b => b.isToken
  | .ref .. => false

def Leaf.isRef : Leaf → Bool
  | .base _ => false
  | .ref .. => true

def adtFields (adts : List AdtDecl) (a : Nat) : List Leaf :=
  match adts[a]? with
  | some d => d.variants.foldr (fun v acc => v.fields ++ acc) []
  | none => []

def Ty.isCopy (adts : List AdtDecl) : Ty → Bool
  | .leaf t => t.isCopy
  | .adt a _ => (adtFields adts a).all Leaf.isCopy

def Ty.hasTok (adts : List AdtDecl) : Ty → Bool
  | .leaf t => t.hasTok
  | .adt a _ => (adtFields adts a).any Leaf.hasTok

/-- The single variant of a record, or `none` for a sum. -/
def recordFields (adts : List AdtDecl) (a : Nat) : Option (List Leaf) :=
  match adts[a]? with
  | some { variants := [v], .. } => some v.fields
  | _ => none

def fieldLeaf (adts : List AdtDecl) (a : Nat) (args : List Lt) (i : Nat) : Option Leaf :=
  match recordFields adts a with
  | some fs => (fs[i]?).map (Leaf.subst args)
  | none => none

/-- Whether parameter `j` of record `a` occurs in an invariant position (behind `&mut`).
`fuel` bounds the walk through records named in pointees; running out answers "invariant". -/
def adtInv (adts : List AdtDecl) : Nat → Nat → Nat → Bool
  | 0, _, _ => true
  | fuel + 1, a, j =>
    (adtFields adts a).any fun f =>
      match f with
      | .base _ => false
      | .ref .mut _ p => p.lts.contains (.v j)
      | .ref .shr _ (.base _) => false
      | .ref .shr _ (.adt a' as) =>
        (enumL as).any fun (m, lt) => lt == .v j && adtInv adts fuel a' m

/-- The lifetime occurrences of a type, in the order of `Ty.lts`, each with whether it is
invariant. -/
def Ty.occ (adts : List AdtDecl) (t : Ty) : List (Lt × Bool) :=
  let fuel := adts.length + 1
  match t with
  | .leaf (.base _) => []
  | .leaf (.ref k l p) =>
    (l, false) ::
      match p with
      | .base _ => []
      | .adt a as => (enumL as).map fun (m, lt) => (lt, k == .mut || adtInv adts fuel a m)
  | .adt a as => (enumL as).map fun (m, lt) => (lt, adtInv adts fuel a m)

/-- Slot `j` of a local of type `t` is invariant. -/
def Ty.slotInv (adts : List AdtDecl) (t : Ty) (j : Nat) : Bool :=
  (t.occ adts).any fun (lt, inv) => inv && lt == .v j

/-- Pairs of lifetimes at the same position of two types equal up to lifetimes. -/
def transfer (dst src : Ty) : Option (List (Lt × Lt)) :=
  if dst.erase = src.erase then some (dst.lts.zip src.lts) else none

/-- Field `i` of a record type. -/
def Ty.field (adts : List AdtDecl) : Ty → Nat → Option Leaf
  | .adt a as, i => fieldLeaf adts a as i
  | .leaf _, _ => none

/-- Facts about a place: its type (lifetimes in the root's slot space); when it goes
through a reference, that reference's kind and lifetime. -/
structure PlaceInfo where
  ty : Ty
  derefKind : Option RK := none
  derefLt : Lt := .static

def placeInfo (adts : List AdtDecl) (locals : List Local) (p : Place) : Option PlaceInfo := do
  let loc ← locals[p.root]?
  let t1 ← match p.pf with
    | none => some loc.ty
    | some i => (loc.ty.field adts i).map Ty.leaf
  if p.deref then
    match t1 with
    | .leaf (.ref k l pt) =>
      let t2 ← match p.qf with
        | none => some pt.toTy
        | some j => (pt.toTy.field adts j).map Ty.leaf
      some { ty := t2, derefKind := some k, derefLt := l }
    | _ => none
  else
    if p.qf.isSome then none else some { ty := t1 }

end Borrowck
