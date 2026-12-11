#!/bin/sh
# Check every tests/*.core against tests/*.expected, then execute every function without
# parameters in the operational semantics: an accepted function must never reach a bad state.
set -eu
cd "$(dirname "$0")"
lake build witchy-borrowck >/dev/null
bin=./.lake/build/bin/witchy-borrowck
fail=0
for f in tests/*.core; do
  exp="${f%.core}.expected"
  if ! "$bin" "$f" | diff -u "$exp" - ; then
    echo "FAIL: $f differs from $exp"
    fail=1
  fi
  # Pair each run line with the verdict line before it.
  if "$bin" --run "$f" | awk '
      /^  run / { if (acc && $0 ~ /BAD/) { print "accepted but " $0; bad = 1 }; next }
      { acc = ($0 ~ /: accepted$/) }
      END { exit bad }'; then :; else
    echo "FAIL: $f: an accepted function reaches a bad state"
    fail=1
  fi
done
if [ "$fail" = 0 ]; then echo "all tests pass"; fi
exit "$fail"
