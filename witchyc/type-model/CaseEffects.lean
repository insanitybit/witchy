import ColumnIndex
import EffectGraph

/- Check one reported specialization against the normalized key, the
   synchronous fallback's effect bound and a closed graph of supplied instances.
   An instance label includes the complete substitution in binder order.
   Relating those labels to source bodies is an elaboration obligation. -/
namespace CaseEffects
open Equations HeaderSelection StructuralCases Permissions EffectGraph

structure Image where
  entries : List (Result × Body)

def Image.tags (m : Image) := m.entries.map Prod.fst
def Image.code (m : Image) := m.entries.map Prod.snd

def bodies (p : Plan) : List Nat :=
  p.fallback :: (p.exactCases.map Prod.snd ++ p.patterns.map Pattern.bodyId)

theorem listed {fuel : Nat} {p : Plan} {xs : List Value} {r : Result}
    (chosen : resolve fuel p xs = some r) : r.bodyId ∈ bodies p := by
  apply contract chosen (fun out => out.bodyId ∈ bodies p)
  · simp [bodies]
  · intro e mem _
    exact .tail _ (List.mem_append_left _ (List.mem_map_of_mem mem))
  · intro q mem ρ _
    exact .tail _ (List.mem_append_right _ (List.mem_map_of_mem mem))

/- An absent, hidden or overridden body is never selected by its
   effects. All supplied instances of a case must honor the same bound.
   Unreachable cases need no entry to authorize this concrete edge. -/
def bound (p : Plan) (g : Guarantees) (item : Result × Body) : Bool :=
  !(bodies p).contains item.1.bodyId || accepts g item.2.bounds

def checked (m : Image) (c : Catalog) (p : Plan) (g : Guarantees) : Bool :=
  decide m.tags.Nodup && validate m.code c && (g.nosuspend && m.entries.all (bound p g))

structure Call where
  args : List Value
  caller : Guarantees
  declared : Guarantees

structure Edge where
  key : Result
  address : Nat
  deriving DecidableEq, Repr

def confirm (fuel col : Nat) (m : Image) (c : Catalog) (p : Plan) (x : Call) (e : Edge) : Bool :=
  checked m c p x.declared && accepts x.caller x.declared &&
    decide (ColumnIndex.indexed fuel col p x.args = some e.key) &&
    decide (m.tags[e.address]? = some e.key)

theorem evidence {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e : Edge} :
    confirm fuel col m c p x e = true ↔
      ((checked m c p x.declared = true ∧ accepts x.caller x.declared = true) ∧
        resolve fuel p x.args = some e.key) ∧ m.tags[e.address]? = some e.key := by
  simp only [confirm, Bool.and_eq_true, decide_eq_true_eq, ColumnIndex.selection]

theorem stable {fuel i j : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e : Edge} :
    confirm fuel i m c p x e = confirm fuel j m c p x e := by
  simp only [confirm, ColumnIndex.selection]

theorem unique {fuel i j : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e f : Edge}
    (left : confirm fuel i m c p x e = true) (right : confirm fuel j m c p x f = true) :
    e = f := by
  obtain ⟨⟨⟨ok,_⟩,a⟩,b⟩ := evidence.mp left
  obtain ⟨⟨_,d⟩,t⟩ := evidence.mp right
  have same := Option.some.inj (a.symm.trans d)
  have nodup : m.tags.Nodup := of_decide_eq_true
    ((Bool.and_eq_true _ _).mp ((Bool.and_eq_true _ _).mp ok).1).1
  have address : e.address = f.address := nodup.eq_of_getElem?_eq
    (List.getElem?_eq_some_iff.mp b).choose (by rw [b,t,same])
  cases e; cases f; simp_all

theorem fulfills {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e : Edge}
    (ok : confirm fuel col m c p x e = true) :
    validate m.code c = true ∧ allowed m.code c x.caller (.through x.declared e.address) = true := by
  obtain ⟨⟨⟨v,sub⟩,chosen⟩,pos⟩ := evidence.mp ok
  simp only [checked, Bool.and_eq_true, List.all_eq_true] at v
  refine ⟨v.1.2, (Bool.and_eq_true _ _).mpr ⟨sub, target_iff.mpr ?_⟩⟩
  simp only [Image.tags, List.getElem?_map] at pos
  cases pick : m.entries[e.address]? with
  | none => simp [pick] at pos
  | some item =>
    have eq : item.1 = e.key := by simpa [pick] using pos
    refine ⟨item.2, by simp [Image.code, pick], ?_⟩
    have itemOK := v.2.2 item (List.mem_of_getElem? pick)
    simpa [bound, eq, listed chosen] using itemOK

def start (x : Call) (e : Edge) (k : Frame) (s : Stack) : Stack :=
  ⟨.through x.declared e.address :: k.todo, k.pending⟩ :: s

theorem enters {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e : Edge}
    (ok : confirm fuel col m c p x e = true) (host : Host) (k : Frame) (s : Stack) :
    ∃ b, m.code[e.address]? = some b ∧ accepts x.declared b.bounds = true ∧
      Step m.code host (start x e k s) [] (⟨b.code,[]⟩ :: k :: s) := by
  have permit := (fulfills ok).2
  obtain ⟨b,pick,sub⟩ := target_iff.mp ((Bool.and_eq_true _ _).mp permit).2
  exact ⟨b,pick,sub,.through pick⟩

theorem safe_call {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e : Edge}
    {k : Frame} {s : Stack} (ok : confirm fuel col m c p x e = true)
    (resume : Safe m.code c x.caller (k :: s)) :
    Safe m.code c x.caller (start x e k s) := by
  obtain ⟨first,rest⟩ := safe_cons.mp resume
  exact safe_cons.mpr ⟨ready_cons.mpr ⟨(fulfills ok).2, first⟩,rest⟩

theorem execution {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e : Edge}
    {host : Host} {k : Frame} {s t : Stack} {trace : List Event}
    (ok : confirm fuel col m c p x e = true)
    (impl : Implements host c) (live : Available host c)
    (resume : Safe m.code c x.caller (k :: s))
    (run : Steps m.code host (start x e k s) trace t) :
    respects x.caller trace ∧ Safe m.code c x.caller t ∧
      (t = [] ∨ ∃ out u, Step m.code host t out u) ∧
      ∃ reg rel, Audit m.code host (start x e k s) trace t reg rel ∧
        ∀ i, waiting i (k :: s) + reg.count i = waiting i t + rel.count i := by
  obtain ⟨res,safe⟩ := prefixes (fulfills ok).1 impl (safe_call ok resume) run
  obtain ⟨reg,rel,audit⟩ := audit_iff.mp run
  have counts := conserved audit
  exact ⟨res,safe,progress live safe,reg,rel,audit,counts⟩

theorem callee_contract {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan}
    {x : Call} {e : Edge} {host : Host} {b : Body} {t : Stack} {trace : List Event}
    (ok : confirm fuel col m c p x e = true)
    (impl : Implements host c) (live : Available host c)
    (pick : m.code[e.address]? = some b)
    (run : Steps m.code host [⟨b.code,[]⟩] trace t) :
    respects x.declared trace ∧ respects x.caller trace ∧
      (t = [] ∨ ∃ out u, Step m.code host t out u) ∧
      ∃ reg rel, Audit m.code host [⟨b.code,[]⟩] trace t reg rel ∧
        (t = [] → ∀ i, reg.count i = rel.count i) := by
  obtain ⟨valid,site⟩ := fulfills ok
  obtain ⟨caller,found⟩ := (Bool.and_eq_true _ _).mp site
  obtain ⟨_,loc,sub⟩ := target_iff.mp found
  cases Option.some.inj (loc.symm.trans pick)
  obtain ⟨res,more⟩ := EffectGraph.execute valid impl live pick run
  have declared := Permissions.substitute sub res
  obtain ⟨reg,rel,audit⟩ := audit_iff.mp run
  refine ⟨declared,Permissions.substitute caller declared,more,reg,rel,audit,?_⟩
  intro done
  subst t
  exact cleanup_entries audit

theorem synchronous {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan} {x : Call} {e : Edge}
    (ok : confirm fuel col m c p x e = true) : x.declared.nosuspend = true := by
  have checkedCall := (evidence.mp ok).1.1.1
  simp only [checked, Bool.and_eq_true] at checkedCall
  exact checkedCall.2.1

theorem no_pause {fuel col : Nat} {m : Image} {c : Catalog} {p : Plan}
    {x : Call} {e : Edge} {host : Host} {b : Body} {t : Stack} {trace : List Event}
    (ok : confirm fuel col m c p x e = true)
    (impl : Implements host c) (live : Available host c)
    (pick : m.code[e.address]? = some b)
    (run : Steps m.code host [⟨b.code,[]⟩] trace t) :
    Event.pause ∉ trace := by
  intro mem
  have h := (callee_contract ok impl live pick run).1 .pause mem
  exact Bool.noConfusion ((synchronous ok).symm.trans h)

namespace Example
open StructuralCases.Tests

def restriction : Guarantees := ⟨true,false,false,false⟩
def calm : Guarantees := { restriction with nosuspend := true }
def unrestricted : Guarantees := { calm with noalloc := false }
def quietCode : Body := ⟨calm, []⟩
def releaseCode : Body := ⟨calm,[.emit .block]⟩
def active : Body :=
  ⟨calm,[.deferCall 2,.emit .reenter,.checkpoint,.emit .reenter]⟩

def exactKey : Result := ⟨4,.head 0⟩
def patternKey : Result := ⟨1,values [.head 6]⟩
def quietKey : Result := ⟨0,values [wrapped (.head 8),.head 9]⟩
def cleanupKey : Result := ⟨10,.head 0⟩

def image : Image :=
  ⟨[(exactKey,active),(patternKey,active),(cleanupKey,releaseCode),(quietKey,quietCode)]⟩

def external : Catalog := fun _ => none
def internal : Host := fun _ _ => False
def frame : Frame := ⟨[],[]⟩
def query (id tag : Nat) : Call := ⟨[wrapped (.head id),.head tag],restriction,calm⟩
def exactCall := query 5 3
def patternCall := query 6 3
def fallbackCall := query 8 9

theorem exact_edge : confirm 80 0 image external plan exactCall ⟨exactKey,0⟩ = true := by decide
theorem pattern_edge : confirm 80 1 image external plan patternCall ⟨patternKey,1⟩ = true := by decide
theorem fallback_edge : confirm 80 1 image external plan fallbackCall ⟨quietKey,3⟩ = true := by decide

/- A checkpoint models an exit or continuation in the case body. In
   either case the call returns to the original continuation after
   starting the registered cleanup once. -/
theorem leave : Audit image.code internal (start exactCall ⟨exactKey,0⟩ frame [])
    [.reenter,.block] [] [2] [2] := by
  exact .cons (.through (b := active) rfl) (.cons .register (.cons .emit (.cons .exit
    (.cons (.release (b := releaseCode) rfl) (.cons .emit (.cons .pop (.cons .pop (.cons .pop .nil))))))))

theorem resume : Audit image.code internal (start patternCall ⟨patternKey,1⟩ frame [])
    [.reenter,.reenter,.block] [] [2] [2] := by
  exact .cons (.through (b := active) rfl) (.cons .register (.cons .emit (.cons .proceed
    (.cons .emit (.cons (.release (b := releaseCode) rfl) (.cons .emit (.cons .pop
      (.cons .pop (.cons .pop .nil)))))))))

/- Begin with another cleanup in the caller. The callee exits early
   and runs its cleanup before the caller can pause. -/
def continuation : Frame := ⟨[.emit .pause],[2]⟩

theorem continues : Audit image.code internal
    (start exactCall ⟨exactKey,0⟩ continuation [])
    [.reenter,.block,.pause,.block] [] [2] [2,2] := by
  exact .cons (.through (b := active) rfl) (.cons .register (.cons .emit (.cons .exit
    (.cons (.release (b := releaseCode) rfl) (.cons .emit (.cons .pop (.cons .pop
      (.cons .emit (.cons (.release (b := releaseCode) rfl) (.cons .emit
        (.cons .pop (.cons .pop .nil))))))))))))

theorem caller_contract :
    respects exactCall.caller [.reenter,.block,.pause,.block] := by
  have impl : Implements internal external := by simp [Implements, external]
  have live : Available internal external := by simp [Available, external]
  have ok : Safe image.code external exactCall.caller [continuation] := by
    simp only [Safe, List.mem_singleton, forall_eq]
    simp only [Ready, continuation, List.mem_singleton, forall_eq]
    decide
  exact (execution exact_edge impl live ok (audit_iff.mpr ⟨_,_,continues⟩)).1

-- The key must identify the selected body, substitution and address.
#guard !confirm 80 0 image external plan exactCall ⟨patternKey,1⟩
#guard !confirm 80 0 image external plan patternCall ⟨⟨1,values [.head 5]⟩,1⟩
#guard !confirm 80 0 image external plan patternCall ⟨patternKey,0⟩
#guard !confirm 80 0 image external plan patternCall ⟨patternKey,4⟩
#guard !confirm 80 0 ⟨(patternKey,quietCode) :: image.entries⟩ external plan patternCall ⟨patternKey,0⟩
-- An empty body cannot justify a suspending interface or grant noblock.
#guard !confirm 80 1 image external plan {fallbackCall with declared := restriction} ⟨quietKey,3⟩
#guard !confirm 80 1 image external plan
  {fallbackCall with caller := { calm with noblock := true }} ⟨quietKey,3⟩
-- An unselected case must also honor the synchronous interface.
#guard !confirm 80 1 ⟨[(quietKey,quietCode),(exactKey,⟨restriction,[]⟩)]⟩
  external plan fallbackCall ⟨quietKey,0⟩
#guard !confirm 80 0 ⟨[(exactKey,⟨calm,[.emit .pause]⟩)]⟩ external plan exactCall ⟨exactKey,0⟩
-- Allocation remains a separate promise.
#guard !confirm 80 0 ⟨[(exactKey,⟨unrestricted,[.emit .allocate]⟩)]⟩ external plan exactCall ⟨exactKey,0⟩
#guard !confirm 80 0 ⟨[(exactKey,⟨calm,[.emit .allocate]⟩)]⟩ external plan exactCall ⟨exactKey,0⟩

end Example
end CaseEffects
