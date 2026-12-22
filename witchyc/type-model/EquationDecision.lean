import Equations

/- The finite constructor fragment has a decision for every input.
   Eliminating a slot can grow the syntax, so count allowed slots
   before counting nodes. No bound on the Rust walk follows from
   this argument. -/
namespace Equations

def slots : Term → List Nat
  | .slot i => [i]
  | .head _ => []
  | .app a b => slots a ++ slots b

def support : Equations → List Nat
  | [] => []
  | (l,r) :: qs => slots l ++ (slots r ++ support qs)

theorem slots_fresh {i : Nat} {v : Term} (h : uses i v = false) : i ∉ slots v := by
  induction v with
  | slot j => simp [uses] at h; simp [slots, Ne.symm h]
  | head => simp [slots]
  | app a b ha hb =>
    simp [uses] at h
    simp [slots, ha h.1, hb h.2]

theorem slots_after {xs : List Nat} {i : Nat} {v t : Term}
    (hv : slots v ⊆ xs) (ht : slots t ⊆ xs) (fresh : uses i v = false) :
    slots (replace i v t) ⊆ xs.erase i := by
  induction t with
  | slot j =>
    simp only [replace]
    split
    · intro k hk
      have diff : k ≠ i := by rintro rfl; exact slots_fresh fresh hk
      exact (List.mem_erase_of_ne diff).mpr (hv hk)
    · rename_i diff
      intro k hk
      have eq : k = j := by simpa [slots] using hk
      subst k
      exact (List.mem_erase_of_ne diff).mpr (ht hk)
  | head => simp [replace, slots]
  | app a b ha hb =>
    rw [slots, List.append_subset] at ht
    exact List.append_subset.mpr ⟨ha ht.1, hb ht.2⟩

theorem support_after {xs : List Nat} {i : Nat} {v : Term} {qs : Equations}
    (hv : slots v ⊆ xs) (hq : support qs ⊆ xs) (fresh : uses i v = false) :
    support (applyTo i v qs) ⊆ xs.erase i := by
  induction qs with
  | nil => simp [applyTo, support]
  | cons q qs ih =>
    obtain ⟨l,r⟩ := q
    simp only [support, List.append_subset] at hq
    change support ((replace i v l, replace i v r) :: applyTo i v qs) ⊆ _
    simp only [support, List.append_subset]
    exact ⟨slots_after hv hq.1 fresh, slots_after hv hq.2.1 fresh, ih hq.2.2⟩

def weight : Term → Nat
  | .slot _ | .head _ => 1
  | .app a b => weight a + weight b + 1

def mass : Equations → Nat
  | [] => 0
  | (l,r) :: qs => weight l + weight r + 1 + mass qs

def Resolves (f : Nat → Answer) : Prop :=
  ∃ fuel a, a ≠ .exhausted ∧ ∀ n, fuel ≤ n → f n = a

theorem resolves_conflict : Resolves (fun _ => .conflict) :=
  ⟨0, .conflict, by decide, fun _ _ => rfl⟩

theorem resolves_step {l r : Term} {qs : Equations}
    (h : Resolves (fun n => step (solve n) l r qs)) :
    Resolves (fun n => solve n ((l,r) :: qs)) := by
  obtain ⟨fuel,a,ha,hs⟩ := h
  refine ⟨fuel+1, a, ha, ?_⟩
  rintro (_ | n) hn
  · omega
  · exact hs n (Nat.le_of_succ_le_succ hn)

theorem resolves_eliminate {xs : List Nat}
    (ih : ∀ ys : List Nat, ys.length < xs.length → ∀ qs, support qs ⊆ ys →
      Resolves (fun n => solve n qs))
    {i : Nat} {v : Term} {qs : Equations}
    (hi : slots (.slot i) ⊆ xs) (hv : slots v ⊆ xs) (hq : support qs ⊆ xs) :
    Resolves (fun n => eliminate (solve n) i v qs) := by
  cases h : uses i v with
  | true => simpa only [eliminate, h, ite_true] using resolves_conflict
  | false =>
    have mem : i ∈ xs := hi (by simp [slots])
    have less : (xs.erase i).length < xs.length := by
      rw [List.length_erase_of_mem mem]
      have := List.length_pos_of_mem mem
      omega
    obtain ⟨fuel,a,ha,hs⟩ := ih _ less _ (support_after hv hq h)
    refine ⟨fuel, prepend i v a, ?_, ?_⟩
    · cases a with
      | exhausted => contradiction
      | conflict | accept => simp [prepend]
    · intro n hn
      simp [eliminate, h, hs n hn]

theorem resolves_within (xs : List Nat) (qs : Equations) (scope : support qs ⊆ xs) :
    Resolves (fun n => solve n qs) := by
  generalize hx : xs.length = bound
  induction bound using Nat.strongRecOn generalizing xs qs with
  | ind bound outer =>
    have shrink : ∀ ys : List Nat, ys.length < xs.length → ∀ rs, support rs ⊆ ys →
        Resolves (fun n => solve n rs) := by
      intro ys less rs h
      exact outer _ (hx ▸ less) ys rs h rfl
    generalize hw : mass qs = size
    induction size using Nat.strongRecOn generalizing qs with
    | ind size inner =>
      cases qs with
      | nil => exact ⟨0, .accept [], by decide, fun n _ => by simp [solve]⟩
      | cons q qs =>
        obtain ⟨l,r⟩ := q
        apply resolves_step
        simp only [support, List.append_subset] at scope
        obtain ⟨hl,hr,hq⟩ := scope
        by_cases eq : l = r
        · simp only [step, eq, ite_true]
          apply inner _ _ qs hq rfl
          simp only [mass] at hw
          omega
        simp [step, eq]
        cases l with
        | slot => exact resolves_eliminate shrink hl hr hq
        | head =>
          cases r with
          | slot => exact resolves_eliminate shrink hr hl hq
          | _ => exact resolves_conflict
        | app a b =>
          cases r with
          | slot => exact resolves_eliminate shrink hr hl hq
          | head => exact resolves_conflict
          | app c d =>
            apply inner (mass ((a,c)::(b,d)::qs)) _ _ _ rfl
            · simp only [mass, weight] at hw ⊢
              omega
            · simp only [slots, List.append_subset] at hl hr
              simp only [support, List.append_subset]
              exact ⟨hl.1, hr.1, hl.2, hr.2, hq⟩

theorem resolves (qs : Equations) : Resolves (fun n => solve n qs) :=
  resolves_within (support qs) qs (List.Subset.refl _)

theorem eventually_accept (qs : Equations) :
    (∃ ρ, Models qs ρ) ↔ ∃ fuel plan, ∀ n, fuel ≤ n → solve n qs = .accept plan := by
  constructor
  · rintro ⟨ρ,h⟩
    obtain ⟨fuel,a,ha,hs⟩ := resolves qs
    cases a with
    | exhausted => contradiction
    | conflict => exact False.elim (conflict_impossible (hs fuel (Nat.le_refl _)) ρ h)
    | accept plan => exact ⟨fuel, plan, hs⟩
  · rintro ⟨fuel,plan,h⟩
    exact ⟨_, witness (h fuel (Nat.le_refl _)) (fun _ => .head 0)⟩

theorem eventually_conflict (qs : Equations) :
    (∀ ρ, ¬Models qs ρ) ↔ ∃ fuel, ∀ n, fuel ≤ n → solve n qs = .conflict := by
  constructor
  · intro h
    obtain ⟨fuel,a,ha,hs⟩ := resolves qs
    cases a with
    | exhausted => contradiction
    | conflict => exact ⟨fuel,hs⟩
    | accept plan =>
      exact False.elim (h _ (witness (hs fuel (Nat.le_refl _)) (fun _ => .head 0)))
  · rintro ⟨fuel,h⟩
    exact conflict_impossible (h fuel (Nat.le_refl _))

/- Realizing a successful plan leaves each solution fixed. Two successful
   reorderings can bind different slots first. Composing their actions on
   any assignment nevertheless keeps the first solution. -/
def Fixes (qs : Equations) (a : Answer) : Prop :=
  ∀ plan, a = .accept plan → ∀ ρ, Models qs ρ → realize plan ρ = ρ

theorem eliminate_fixes (next : Equations → Answer) (ih : ∀ qs, Fixes qs (next qs))
    (i : Nat) (t : Term) (qs : Equations) :
    Fixes ((.slot i,t)::qs) (eliminate next i t qs) := by
  intro plan h ρ hm
  obtain ⟨eq,rest⟩ := (models_cons _ _ _ ρ).mp hm
  have keep := fixed ρ i t eq
  have after : Models (applyTo i t qs) ρ := (replace_models _ _ _ _).mpr (by rwa [keep])
  unfold eliminate at h
  split at h
  · contradiction
  cases res : next (applyTo i t qs) with
  | accept tail =>
    rw [res, prepend] at h
    cases h
    rw [realize, ih _ tail res ρ after, keep]
  | _ => simp [res, prepend] at h

theorem step_fixes (next : Equations → Answer) (ih : ∀ qs, Fixes qs (next qs))
    (l r : Term) (qs : Equations) : Fixes ((l,r)::qs) (step next l r qs) := by
  intro plan h ρ hm
  obtain ⟨eq,rest⟩ := (models_cons _ _ _ ρ).mp hm
  unfold step at h
  split at h
  · exact ih qs plan h ρ rest
  have rev : Models ((r,l)::qs) ρ := (models_cons _ _ _ ρ).mpr ⟨eq.symm,rest⟩
  cases l with
  | slot i => exact eliminate_fixes next ih i r qs plan h ρ hm
  | head =>
    cases r with
    | slot i => exact eliminate_fixes next ih i _ qs plan h ρ rev
    | _ => contradiction
  | app a b =>
    cases r with
    | slot i => exact eliminate_fixes next ih i _ qs plan h ρ rev
    | head => contradiction
    | app c d =>
      apply ih ((a,c)::(b,d)::qs) plan h ρ
      simp [eval] at eq
      exact (models_cons _ _ _ _).mpr ⟨eq.1, (models_cons _ _ _ _).mpr ⟨eq.2,rest⟩⟩

theorem fixes_solutions (fuel : Nat) (qs : Equations) : Fixes qs (solve fuel qs) := by
  induction fuel generalizing qs with
  | zero => cases qs <;> simp [Fixes, solve, realize]
  | succ n ih =>
    cases qs with
    | nil => simp [Fixes, solve, realize]
    | cons q qs => exact step_fixes _ ih q.1 q.2 qs

theorem retraction {qs : Equations} {fuel : Nat} {plan : List Binding}
    (h : solve fuel qs = .accept plan) (ρ : Assignment) :
    realize plan (realize plan ρ) = realize plan ρ :=
  fixes_solutions fuel qs plan h _ (witness h ρ)

theorem same_solutions {qs rs : Equations} {m n : Nat} {left right : List Binding}
    (p : qs.Perm rs) (h : solve m qs = .accept left) (g : solve n rs = .accept right)
    (ρ : Assignment) :
    realize right (realize left ρ) = realize left ρ :=
  fixes_solutions n rs right g _ (fun q hq => witness h ρ q (p.mem_iff.mpr hq))

-- Duplicate slots, repeated outputs and a cycle after substitution.
#guard solve 0 [(.slot 0, .head 1)] == .exhausted
#guard solve 3 [(.slot 0, .slot 1), (.slot 1, .head 2), (.slot 0, .head 2)] ==
  .accept [(0, .slot 1), (1, .head 2)]
#guard solve 2 [(.slot 0, .slot 1), (.slot 1, .app (.head 2) (.slot 0))] == .conflict
#guard solve 2 [(.slot 1, .app (.head 2) (.slot 0)), (.slot 0, .slot 1)] == .conflict

end Equations
