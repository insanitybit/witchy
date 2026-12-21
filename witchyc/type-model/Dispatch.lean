-- A case table for one fallback. Matching has already determined which
-- structural heads fit this key. Reject intersections before lookup.
namespace Dispatch

structure Table (α : Type) where
  fallback : α
  exact : List (Nat × α)
  structural : List ((Nat → Bool) × α)

def exactAt (t : Table α) (k : Nat) : List α :=
  (t.exact.filter (fun p => p.1 == k)).map Prod.snd

def patternsAt (t : Table α) (k : Nat) : List α :=
  (t.structural.filter (fun p => p.1 k)).map Prod.snd

def Valid (t : Table α) : Prop :=
  ∀ k, (exactAt t k).length ≤ 1 ∧ (patternsAt t k).length ≤ 1

def select (t : Table α) (k : Nat) : α :=
  ((exactAt t k).head?).getD (((patternsAt t k).head?).getD t.fallback)

inductive Chooses (t : Table α) (k : Nat) : α → Prop where
  | exactMatch (x) : x ∈ exactAt t k → Chooses t k x
  | patternMatch (x) : exactAt t k = [] → x ∈ patternsAt t k → Chooses t k x
  | fallback : exactAt t k = [] → patternsAt t k = [] → Chooses t k t.fallback

theorem select_sound (t : Table α) (k : Nat) : Chooses t k (select t k) := by
  unfold select
  cases he : exactAt t k with
  | cons a rest => exact .exactMatch a (by simp [he])
  | nil =>
    cases hp : patternsAt t k with
    | cons a rest => exact .patternMatch a he (by simp [hp])
    | nil => exact .fallback he hp

theorem only {xs : List α} {x : α} (h : xs.length ≤ 1) (hm : x ∈ xs) : xs = [x] := by
  cases xs with
  | nil => contradiction
  | cons a rest =>
    have empty : rest = [] := by simpa using h
    subst rest
    simp at hm
    simp [hm]

theorem unique {t : Table α} {k : Nat} {x : α} (v : Valid t)
    (h : Chooses t k x) : select t k = x := by
  obtain ⟨e, p⟩ := v k
  cases h with
  | exactMatch x he => simp [select, only e he]
  | patternMatch x he hp => simp [select, he, only p hp]
  | fallback he hp => simp [select, he, hp]

def tags : Table Nat := ⟨0, [(1, 2)], [(fun k => k < 3, 1)]⟩
example : [1, 2, 3].map (select tags) = [2, 1, 0] := by decide

end Dispatch
