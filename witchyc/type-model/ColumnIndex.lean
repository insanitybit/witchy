import StructuralCases

/- A column of rigid heads can prune candidates for both declaration
   checking and dispatch. An absent head (including an unindexed type)
   never excludes a candidate. A head is useful only when substitution
   preserves it. All headers retain their local slot spaces. -/
namespace ColumnIndex
open Equations HeaderSelection StructuralCases

def rigid : Term → Option Nat
  | .slot _ => none
  | .head n => some n
  | .app a _ => rigid a

def outer : Value → Nat
  | .head n => n
  | .app x _ => outer x

theorem unchanged {t : Term} {n : Nat} (tag : rigid t = some n) (ρ : Assignment) :
    outer (eval ρ t) = n := by
  induction t with
  | head => simpa [rigid, eval, outer] using tag
  | slot => contradiction
  | app a b ih => exact ih tag

def label (i : Nat) (h : Header) := h.inputs[i]?.bind rigid
def wanted (i : Nat) (k : Key) := k.inputs[i]?.map outer

theorem fits_label {i n : Nat} {h : Header} {k : Key} (fit : Fits h k)
    (tag : label i h = some n) : wanted i k = some n := by
  obtain ⟨ρ,rfl⟩ := fit
  unfold label at tag
  unfold wanted
  simp only [Header.apply, List.getElem?_map]
  cases q : h.inputs[i]? with
  | none => simp [q] at tag
  | some t =>
    simp only [q, Option.bind_some] at tag
    simp [unchanged tag ρ]

def keep : Option Nat → Option Nat → Bool
  | some a, some b => b == a
  | _, _ => true

theorem pair_kept {h g : Header} (i : Nat) (both : Overlap h g) :
    keep (label i h) (label i g) = true := by
  obtain ⟨k,p,q⟩ := both
  cases x : label i h with
  | none => simp [keep]
  | some a =>
    cases y : label i g with
    | none => simp [keep]
    | some b =>
      have eq := Option.some.inj ((fits_label p x).symm.trans (fits_label q y))
      simp [eq, keep]

theorem match_kept {h : Header} {k : Key} (i : Nat) (fit : Fits h k) :
    keep (wanted i k) (label i h) = true := by
  cases t : label i h with
  | none => cases wanted i k <;> rfl
  | some a => simp [fits_label fit t, keep]

/- Look up the matching bucket and then the unindexed entries. With
   no head in the query there is no restriction or reordering. -/
def candidates (i : Nat) (query : Option Nat) (hs : List Header) : List Header :=
  match query with
  | none => hs
  | some n =>
    hs.filter (fun h => label i h == some n) ++ hs.filter (fun h => (label i h).isNone)

theorem candidates_perm (i : Nat) (query : Option Nat) (hs : List Header) :
    (candidates i query hs).Perm (hs.filter (fun h => keep query (label i h))) := by
  cases query with
  | none =>
    have all : hs.filter (fun h => keep none (label i h)) = hs := by
      exact List.filter_eq_self.mpr (by intros; rfl)
    rw [all]
    exact .rfl
  | some n =>
    have partition := List.filter_append_perm (fun h => (label i h).isSome)
      (hs.filter (fun h => keep (some n) (label i h)))
    rw [List.filter_filter, List.filter_filter] at partition
    have left : (fun h => (label i h).isSome && keep (some n) (label i h)) =
        (fun h => label i h == some n) := by
      funext h
      cases label i h <;> simp [keep]
    have right : (fun h => !(label i h).isSome && keep (some n) (label i h)) =
        (fun h => (label i h).isNone) := by
      funext h
      cases label i h <;> simp [keep]
    rw [left, right] at partition
    exact partition

theorem checks_all (i : Nat) (h : Header) (hs : List Header) :
    (∃ g ∈ candidates i (label i h) hs, Overlap h g) ↔
    (∃ g ∈ hs, Overlap h g) := by
  simp only [(candidates_perm i (label i h) hs).mem_iff, List.mem_filter]
  exact ⟨fun ⟨g,m,w⟩ => ⟨g,m.1,w⟩, fun ⟨g,m,w⟩ => ⟨g,⟨m,pair_kept i w⟩,w⟩⟩

theorem filter_results (i : Nat) (k : Key) (hs : List Header) :
    results (hs.filter (fun h => keep (wanted i k) (label i h))) k = results hs k := by
  induction hs with
  | nil => rfl
  | cons h hs ih =>
    unfold results at *
    by_cases kept : keep (wanted i k) (label i h) = true
    · simp [kept, List.filterMap_cons, ih]
    have miss : takeCase k h = none := by
      cases t : takeCase k h with
      | none => rfl
      | some r =>
        obtain ⟨ρ,eq,_⟩ := gives t
        exact False.elim (kept (match_kept i ⟨ρ,eq⟩))
    simp [kept, miss, ih]

theorem same_results {fuel : Nat} {hs : List Header} (ok : coherent fuel hs = true)
    (i : Nat) (k : Key) :
    results (candidates i (wanted i k) hs) k = results hs k := by
  have perm : (results (candidates i (wanted i k) hs) k).Perm (results hs k) := by
    exact (candidates_perm i (wanted i k) hs).filterMap (takeCase k) |>.trans
      (List.Perm.of_eq (filter_results i k hs))
  have bound := one ok k
  cases l : results hs k with
  | nil => rw [l] at perm; exact perm.eq_nil
  | cons r rs =>
    rw [l] at perm bound
    have member : r ∈ r :: rs := by simp
    have short : (results (candidates i (wanted i k) hs) k).length ≤ 1 := by
      rw [perm.length_eq]
      exact bound
    exact (Dispatch.only short (perm.mem_iff.mpr member)).trans
      (Dispatch.only bound member).symm

def indexed (fuel i : Nat) (p : Plan) (xs : List Value) : Option Result :=
  if ready fuel p && xs.length == p.arity then
    let k := requestKey xs
    some (Dispatch.select
      ⟨⟨p.fallback, values xs⟩,
       (results p.exacts k).map (fun r => (0,r)),
       (results (candidates i (wanted i k) p.shapes) k).map (fun r => ((fun _ => true), r))⟩ 0)
  else none

theorem selection (fuel i : Nat) (p : Plan) (xs : List Value) :
    indexed fuel i p xs = resolve fuel p xs := by
  unfold indexed resolve
  split
  · next h =>
    have ok := (validated ((Bool.and_eq_true _ _).mp h).1).2
    simp only [same_results ok, table]
  · rfl

private def firstFree : Header := (Pattern.mk [.slot 0, .head 2] 1 1).header
private def nextFree : Header := (Pattern.mk [.head 3, .slot 0] 1 2).header
private def apartLeft : Header := (Pattern.mk [.head 4, .slot 0] 1 3).header

example : candidates 0 (label 0 nextFree) [firstFree, apartLeft] = [firstFree] := by decide
example : candidates 1 (label 1 firstFree) [nextFree, apartLeft] = [nextFree, apartLeft] := by decide
example : candidates 0 (label 0 firstFree) [nextFree, apartLeft] = [nextFree, apartLeft] := by decide
example : candidates 0 (some 3) [firstFree, apartLeft, nextFree] = [nextFree, firstFree] := by decide
example : candidates 0 (some 9) [apartLeft, nextFree] = [] := by decide
example : candidates 2 (some 9) [apartLeft, nextFree] = [apartLeft, nextFree] := by decide

end ColumnIndex
