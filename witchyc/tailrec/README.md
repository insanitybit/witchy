# Witchy `tailrec` Formal Verification Model (Lean 4)

This standalone Lean 4.37.0 package formally verifies Witchy's Phase 1 (self-tail
call loop lowering) and Phase 2 (mutual-recursion SCC dispatch loop lowering)
transformations.

## Proven theorems

All theorems compile under `-DwarningAsError=true` with zero `sorry` and depend
only on Lean's standard axioms (`propext`, `Classical.choice`, `Quot.sound` — or
no axioms at all):

- `Tailrec.self_tco_exact_equiv`: Call-stack recursion and lowered self-TCO loop
  execution produce the exact same observable outcome (return value, arithmetic
  overflow/underflow trap, or divergence) and the exact same destructor drop
  trace across all step bounds — without requiring a termination proof.
- `Tailrec.runSelfLoop_constant_stack`: Peak stack depth of the lowered self-TCO
  loop is bounded by `1` (`O(1)`).
- `Tailrec.self_tco_borrow_safety`: Under Witchy's frame-local borrow rejection
  rule, lowered loop execution never raises a dangling frame reference error.
- `Tailrec.self_tco_preserves_contracts`: Loop verification conditions preserve
  preconditions and loop invariants across iterations, eliminate arithmetic
  traps, and establish postconditions on return.
- `Tailrec.frame_borrow_rejected_and_unsound`: Proved counterexample showing why
  allowing a frame-local borrow into a tail call breaks loop-lowering soundness.
- `Tailrec.pending_drop_rejected_and_reorders_trace`: Proved counterexample
  showing why hoisting a pending post-call destructor reverses drop ordering.
- `Tailrec.mutual_tco_exact_equiv`: Call-stack mutual recursion and the shared
  SCC dispatch loop produce the exact same observable outcome and drop trace.
- `Tailrec.runMutualLoop_constant_stack`: Peak stack depth of the mutual SCC
  stub + dispatch loop is bounded by `2` (`O(1)`).
- `Tailrec.mutual_tco_preserves_contracts`: Per-state preconditions, arithmetic
  safety, and postconditions are preserved across mutual SCC transitions.

## Running

```sh
export PATH="/Users/cobrien/Library/Caches/witchy-dev.noindex/lean-4.37.0-darwin_aarch64/bin:$PATH"
cd witchyc/tailrec
sh check-proof.sh
sh run-tests.sh
```
