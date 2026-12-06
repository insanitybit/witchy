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

mkdir "$work/workspace"
cd "$work/workspace"
grimoire() {
    env -i PATH=/nonexistent WITCHY_WASM_LEAN_ROOT="$WITCHY_WASM_LEAN_ROOT" \
        "$prefix/bin/grimoire" "$@"
}
grimoire new fixture-app
grimoire build fixture-app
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
cmp target/main "$work/previous"
cp "$work/grants" main.grants.toml
printf '\n[dependencies]\nexample = "1.0.0"\n' >> witchy.toml
if grimoire build > "$work/output" 2> "$work/error"; then
    echo "build accepted an unprepared dependency graph" >&2
    exit 1
fi
grep -q 'requires a prepared dependency graph' "$work/error"
cmp target/main "$work/previous"
printf '%s\n' 'Native installation, scaffold, build and artifact preservation passed'
