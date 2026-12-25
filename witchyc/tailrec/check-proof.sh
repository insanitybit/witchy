#!/bin/sh
# Fail if the tailrec soundness proofs use `sorry`, declare an axiom, or depend on any
# axiom other than Lean's standard three (propext, Classical.choice, Quot.sound).
set -eu
cd "$(dirname "$0")"
if grep -rnwE 'sorry|admit|axiom|native_decide|implemented_by|extern' Tailrec 2>/dev/null; then
  echo "FAIL: the proof uses sorry, admit, axiom, native_decide, implemented_by or extern"
  exit 1
fi
lake build >/dev/null
cat > .lake/axioms.lean <<'EOF'
import Tailrec
#print axioms Tailrec.self_tco_exact_equiv
#print axioms Tailrec.runSelfLoop_constant_stack
#print axioms Tailrec.self_tco_borrow_safety
#print axioms Tailrec.self_tco_preserves_contracts
#print axioms Tailrec.frame_borrow_rejected_and_unsound
#print axioms Tailrec.pending_drop_rejected_and_reorders_trace
#print axioms Tailrec.mutual_tco_exact_equiv
#print axioms Tailrec.runMutualLoop_constant_stack
#print axioms Tailrec.mutual_tco_preserves_contracts
EOF
out=$(lake env lean .lake/axioms.lean)
echo "$out"
extra=$(echo "$out" | tr ',[]' '\n\n\n' | sed 's/^ *//; s/ *$//' | grep -vE "^$|depends on axioms|does not depend on any axioms|^(propext|Classical.choice|Quot.sound)$" || true)
if [ -n "$extra" ] || echo "$out" | grep -q sorryAx; then
  echo "FAIL: unexpected axioms: $extra"
  exit 1
fi
echo "tailrec proof check passes"
