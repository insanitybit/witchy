#!/bin/sh
# Fail if the soundness proof uses `sorry`, declares an axiom, or depends on an axiom other
# than Lean's standard three (propext, Classical.choice, Quot.sound).
set -eu
cd "$(dirname "$0")"
if grep -rnwE 'sorry|admit|axiom|native_decide|implemented_by|extern' Borrowck/Proof.lean Borrowck/Proof 2>/dev/null; then
  echo "FAIL: the proof uses sorry, admit, axiom, native_decide, implemented_by or extern"
  exit 1
fi
lake build >/dev/null
out=$(printf 'import Borrowck\n#print axioms Borrowck.Proof.soundness\n#print axioms Borrowck.Proof.soundness_run\n' > .lake/axioms.lean && lake env lean .lake/axioms.lean)
echo "$out"
extra=$(echo "$out" | tr ',[]' '\n\n\n' | sed 's/^ *//; s/ *$//' | grep -vE "^$|depends on axioms|^(propext|Classical.choice|Quot.sound)$" || true)
if [ -n "$extra" ] || echo "$out" | grep -q sorryAx; then
  echo "FAIL: unexpected axioms: $extra"
  exit 1
fi
echo "proof check passes"
