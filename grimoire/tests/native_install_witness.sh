#!/bin/sh
set -eu
: "${WITCHY_WASM_LEAN_ROOT:?set WITCHY_WASM_LEAN_ROOT to the pinned Lean SDK}"
if [ "$#" -ne 1 ]; then
    echo "usage: native_install_witness.sh WITCHYC" >&2
    exit 2
fi
source=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
prefix="$work/native toolchain"
"$source/install-native" "$prefix" "$1"
if "$source/install-native" "$prefix" "$1" > "$work/output" 2> "$work/error"; then
    echo "installer accepted an occupied prefix" >&2
    exit 1
fi
grep -q 'installation prefix already exists' "$work/error"

mkdir "$work/workspace" "$work/runs"
cd "$work/workspace"
grimoire() {
    env -i PATH=/nonexistent TMPDIR="$work/runs" "$prefix/bin/grimoire" "$@"
}
grimoire new fixture-library --lib
test "$(grimoire test fixture-library/witchy.toml)" = 'ok test.wy::doubles'
# The same request again is answered from the kept run, which names the planner it used.
mv "$prefix/bin/grimoire-test-plan" "$work/planner"
if grimoire test fixture-library > "$work/output" 2> "$work/error"; then
    echo "a kept test run outlived its planner" >&2
    exit 1
fi
mv "$work/planner" "$prefix/bin/grimoire-test-plan"
test "$(grimoire test fixture-library)" = 'ok test.wy::doubles (cached)'
test "$(find fixture-library/target/test-runs -type f | wc -l | tr -d ' ')" = 1
test "$(cd fixture-library && grimoire test)" = 'ok test.wy::doubles (cached)'
test "$(grimoire test fixture-library --case test.wy::doubles)" = 'ok test.wy::doubles (cached)'
test "$(grimoire test fixture-library --fresh)" = 'ok test.wy::doubles'
# Execute every requested order even with an ordinary success on file.
test "$(grimoire test --task-order 2:3 fixture-library)" = 'ok test.wy::doubles (3 task orders from seed 2)'
test "$(grimoire test fixture-library --task-order 3)" = 'ok test.wy::doubles (task order seed 3)'
test "$(grimoire test fixture-library --task-order all:4)" = 'ok test.wy::doubles (1 task order checked)'
test "$(grimoire test fixture-library)" = 'ok test.wy::doubles (cached)'
# The kept run answers with the slowest cases too, wherever the option is written.
for order in before after; do
    if [ "$order" = before ]; then set -- --slowest 1 fixture-library; else set -- fixture-library --slowest 1; fi
    grimoire test "$@" > "$work/output"
    test "$(sed 's/[0-9.]* ms/TIME/; s/^  *//' "$work/output")" = 'ok test.wy::doubles (cached)
slowest tests:
TIME  test.wy::doubles (cached)'
done
cp fixture-library/test.wy "$work/test.wy"
printf '\ntest fn added() -> Result<(), Failure>:\n    return testing.ok(true)\n' >> fixture-library/test.wy
test "$(grimoire test fixture-library)" = 'ok test.wy::doubles (cached)
ok test.wy::added'
test "$(grimoire test fixture-library)" = 'ok test.wy::doubles (cached)
ok test.wy::added (cached)'
cp "$work/test.wy" fixture-library/test.wy
cp fixture-library/witchy.toml "$work/witchy.toml"
printf '\n[tests]\ncase-deadline-ms = 1\n' >> fixture-library/witchy.toml
if grimoire test fixture-library > "$work/output" 2> "$work/error"; then
    echo "a kept test run hid a refused manifest" >&2
    exit 1
fi
grep -q 'the case deadline is a number of milliseconds' "$work/error"
cp "$work/witchy.toml" fixture-library/witchy.toml
mkdir linked-project
ln -s ../fixture-library/witchy.toml linked-project/witchy.toml
if grimoire test linked-project/witchy.toml > "$work/output" 2> "$work/error"; then
    echo "test accepted a symlinked project manifest" >&2
    exit 1
fi
grep -q 'project manifest must be a regular witchy.toml file' "$work/error"
work=$(CDPATH='' cd -- "$work" && pwd -P)
mkdir -p "$work/operator/input" "$work/operator/output"
printf x > "$work/operator/input/marker"
ln -s "$work/operator" "$work/linked"
cat > fixture-library/test.wy <<'DIRECTORIES'
import fs
import testing

test fn directories(input: &Dir<Read>, output: &Dir<Write>) -> Result<(), Failure>:
    if !input.exists("marker"):
        return testing.ok(false)
    if let Err(_) = output.make_dir("wrote"):
        return testing.ok(false)
    return testing.ok(true)
DIRECTORIES
test "$(grimoire test fixture-library \
    --read-dir "test.wy::directories:input=$work/operator/input" \
    --write-dir "test.wy::directories:output=$work/operator/output")" = 'ok test.wy::directories'
test -d "$work/operator/output/wrote"
test ! -e "$work/operator/input/wrote"
test "$(grimoire test fixture-library \
    --fixture test.wy::directories:input=marker:78 \
    --fixture test.wy::directories:output=unused:00)" = 'ok test.wy::directories'
if grimoire test fixture-library \
    --write-dir "test.wy::directories:input=$work/operator/input" \
    --write-dir "test.wy::directories:output=$work/operator/output" > "$work/output" 2> "$work/error"; then
    echo "package test accepted a directory binding with the wrong right" >&2
    exit 1
fi
grep -q 'wrong provider for test.wy::directories:input' "$work/error"
if grimoire test fixture-library \
    --read-dir "test.wy::directories:input=$work/linked/input" \
    --write-dir "test.wy::directories:output=$work/operator/output" > "$work/output" 2> "$work/error"; then
    echo "package test accepted a symlink in a directory binding" >&2
    exit 1
fi
test ! -s "$work/output"
grep -Fq "directory $work/linked/input:" "$work/error"
test -z "$(ls -A "$work/runs")"
cat >> fixture-library/test.wy <<'SELECTED'

test fn selected() -> Result<(), Failure>:
    return testing.ok(true)
SELECTED
printf '\n[[test]]\nname = 7\n' >> fixture-library/witchy.toml
test "$(grimoire test --list fixture-library)" = 'test.wy::directories input: &Dir<Read>, output: &Dir<Write>
test.wy::selected '
test "$(grimoire test fixture-library --case test.wy::selected)" = 'ok test.wy::selected'
test "$(grimoire test --case test.wy::selected fixture-library --list)" = 'test.wy::selected '
test "$(grimoire test --filter '*::[rs]electe?' fixture-library)" = 'ok test.wy::selected (cached)'
test "$(grimoire test fixture-library --list --filter '*::[!s]*')" = 'test.wy::directories input: &Dir<Read>, output: &Dir<Write>'
unmatched_status=0
unmatched=$(grimoire test fixture-library --filter 'unmatched/*') || unmatched_status=$?
test "$unmatched_status" = 2
test -z "$unmatched"
if grimoire test fixture-library --case test.wy::selected --filter '*' > "$work/output" 2> "$work/error"; then
    echo "package test accepted two selection modes" >&2
    exit 1
fi
test ! -s "$work/output"
if grimoire test fixture-library --case test.wy::missing > "$work/output" 2> "$work/error"; then
    echo "package test accepted an unknown case" >&2
    exit 1
fi
test ! -s "$work/output"
grep -q 'unknown selected case' "$work/error"
test -z "$(ls -A "$work/runs")"
cat > fixture-library/unchecked.wy <<'BAD_LIBRARY'
pub fn broken() -> U64:
    return
BAD_LIBRARY
cat > fixture-library/witchy.toml <<'LIBRARY'
[package]
name = "fixture-library"
version = "0.1.0"
source = "unchecked.wy"
LIBRARY
if grimoire test fixture-library > "$work/output" 2> "$work/error"; then
    echo "package test accepted an invalid production source" >&2
    exit 1
fi
test ! -s "$work/output"
grep -q 'unchecked.wy' "$work/error"
test -z "$(ls -A "$work/runs")"
grimoire new fixture-app
test "$(grimoire run "$PWD/fixture-app/witchy.toml")" = 'hello from fixture-app'
cat >> fixture-app/witchy.toml <<'CASE'
[[test]]
name = "greets again"
project = "./witchy.toml"
stdout = "hello from fixture-app\n"
CASE
test "$(grimoire test fixture-app)" = 'ok greets
ok greets again'
cat > fixture-app/test.wy <<'PACKAGE_TEST'
import testing

test fn local_suite() -> Result<(), Failure>:
    return testing.ok(true)
PACKAGE_TEST
test "$(grimoire test fixture-app)" = 'ok test.wy::local_suite
ok greets
ok greets again'
# The package cases are answered from the kept run. Executable cases start every time.
test "$(find fixture-app/target/test-runs -type f | wc -l | tr -d ' ')" = 1
test "$(grimoire test fixture-app)" = 'ok test.wy::local_suite (cached)
ok greets
ok greets again'
printf '%s\n' 'this source must not enter the executable-only suite' > fixture-app/test.wy
test "$(grimoire test --projects fixture-app)" = 'ok greets
ok greets again'
test "$(ls fixture-app/target)" = 'test-results
test-results.reach
test-runs
test-times'
test -z "$(ls -A "$work/runs")"
# A test run keeps the proofs of its cases and executables in the user's cache directory.
grimoire new proved-app
cat > proved-app/main.wy <<'PROVED'
import console

fn one() -> U64:
    ensures result == 1
    proof:
        auto
    return 1

fn main(console: Console<Write>):
    console.print_int(one())
PROVED
sed 's/hello from proved-app/1/' proved-app/witchy.toml > "$work/witchy.toml"
cp "$work/witchy.toml" proved-app/witchy.toml
mkdir "$work/home"
with_home() {
    env -i PATH=/nonexistent TMPDIR="$work/runs" HOME="$work/home" "$prefix/bin/grimoire" "$@"
}
proofs="$work/home/.cache/witchy/proofs"
with_home build proved-app
test ! -e "$work/home/.cache"
env -i PATH=/nonexistent TMPDIR="$work/runs" WITCHY_TEST_PROOF_CACHE="$work/unused" "$prefix/bin/grimoire" build proved-app
test ! -e "$work/unused"
with_home test --fresh proved-app 2> "$work/error" || :
test ! -e "$work/home/.cache"
test "$(with_home test proved-app)" = 'ok greets'
test -s "$proofs/accepted.v1"
cp "$proofs/accepted.v1" "$work/accepted"
test "$(with_home test proved-app)" = 'ok greets'
cmp "$proofs/accepted.v1" "$work/accepted"
mkdir "$work/home/Library" "$work/home/Library/Caches"
test "$(with_home test proved-app)" = 'ok greets'
test -s "$work/home/Library/Caches/witchy/proofs/accepted.v1"
test "$(env -i PATH=/nonexistent TMPDIR="$work/runs" HOME="$work/home" XDG_CACHE_HOME="$work/xdg" "$prefix/bin/grimoire" test proved-app)" = 'ok greets'
test -s "$work/xdg/witchy/proofs/accepted.v1"
test -z "$(ls -A "$work/runs")"
grimoire build "$PWD/fixture-app"
cd fixture-app
test "$(env -i PATH=/nonexistent ./target/main)" = 'hello from fixture-app'
cp target/main "$work/previous"
cp main.grants.toml "$work/grants"
printf '\n[net]\n' >> main.grants.toml
if grimoire build . > "$work/output" 2> "$work/error"; then
    echo "build accepted a plan with outbound network authority" >&2
    exit 1
fi
grep -q 'grimoire grants no outbound network access' "$work/error"
if grimoire run . > "$work/output" 2> "$work/error"; then
    echo "run accepted a plan with outbound network authority" >&2
    exit 1
fi
grep -q 'grimoire grants no outbound network access' "$work/error"
test -z "$(ls -A "$work/runs")"
cmp target/main "$work/previous"
cp "$work/grants" main.grants.toml
printf '\n[dependencies]\nexample = "1.0.0"\n' >> witchy.toml
if grimoire build > "$work/output" 2> "$work/error"; then
    echo "build accepted an unprepared dependency graph" >&2
    exit 1
fi
grep -q 'requires a prepared dependency graph' "$work/error"
cmp target/main "$work/previous"
cd ..
grimoire new fixture-tool --tool
cd fixture-tool
test "$(printf 'hello\n' | grimoire run -- '--word with spaces ')" = '--word with spaces hello'
test -z "$(ls -A "$work/runs")"

cat >> witchy.toml <<'CASE'
[[test]]
name = "preserves newline in argument"
project = "."
args = ["lead\n"]
stdin = "x\n"
stdout = "lead\nx\n"
CASE
test "$(grimoire test .)" = 'ok prefixes
ok preserves newline in argument'

cp witchy.toml "$work/valid-suite"
cat >> witchy.toml <<'CASE'
[[test]]
name = "prefixes"
project = "."
stdout = ""
CASE
if grimoire test > "$work/output" 2> "$work/error"; then
    echo "test accepted a repeated case name" >&2
    exit 1
fi
test ! -s "$work/output"
grep -q 'duplicate test name' "$work/error"
cp "$work/valid-suite" witchy.toml
cat >> witchy.toml <<'CASE'
[[test]]
name = "outside the suite"
project = "../fixture-app"
stdout = "hello from fixture-app\n"
CASE
if grimoire test > "$work/output" 2> "$work/error"; then
    echo "test accepted a project outside the suite" >&2
    exit 1
fi
test ! -s "$work/output"
grep -q 'test.project must name a directory inside the suite' "$work/error"

cat > main.wy <<'EXIT_SOURCE'
fn main() -> Result<(), U64>:
    return Err(23)
EXIT_SOURCE
printf '[launch]\nversion = 1\n' > main.grants.toml
printf 'main.wy: nothing\n' > main.policy
status=0
grimoire run || status=$?
test "$status" = 23
test -z "$(ls -A "$work/runs")"
printf '%s\n' 'Native installation, scaffold, build, run, test and artifact preservation passed'
