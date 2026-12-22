# Focused development

Read the repository coordination protocol before shared work. Use an isolated
worktree and owned compiler/runtime target directories; preserve unrelated work,
active interface owners, proof sources, fixtures and installed SDK/helper assets.
Reserve the host before builds, real proofs, execution or measurements. Source
review and passing focused checks are distinct evidence.
See the [compiler backend boundary](compiler-backends.md) for target ownership
and the release qualification checks.

## Fast loop

A source file may open with `import "relative/path.wy"` lines, before any
declaration. The compiler includes each imported file once, ahead of its
importer, and checks it exactly like text written in place; an import grants no
trust. Diagnostics name the file, line and column. A file without imports is
compiled byte for byte as before.

```sh
scripts/run-fixtures.py --compiler BIN --runtime HOST [--binding READY_BINDING] \
  tests/fixtures/string/build.wy tests/fixtures/scalar/truncate.wy
```

Each `NAME.wy` is compiled, run in Wasmtime and compared with `NAME.expected`;
every proof obligation must be freshly kernel checked. `NAME.refused.wy` must
fail to compile with each line of its `.expected` in the diagnostics.
For an entry point that returns `Err(3)`, put `status: 3` in
`NAME.flags`. The Wasm and native fixture runners check that status
and all output printed before the return. With no status line they
require a successful exit.
On a shared `run:` line, the native runners enforce a numeric
`--deadline-ms` on the child process. Wasm resource limits belong
on `run-wasm:` when they apply only to that target.

`tests/pending/` holds fixtures, in the same layout, for features not built yet:
each states the verdict its feature must give, in the syntax the design proposes.
The fixture run leaves them out; `scripts/run-pending.py` (same options) runs them
and lists those that already give their verdict, to be moved into `tests/fixtures`
by the change that builds the feature ([decisions](decisions.md#pending-fixtures-2026-12-10)).

Proof-free fixtures take milliseconds and need no Lean. A program that imports
the Vec library currently spends about 2 s in Lean plus about 3 s hashing the
SDK on each one-shot build; a build session pays the hashing once.

One proof request is capped at 65536 bytes by the compiler and the installed
helper, and at 160 units of proof work (`SEARCHES_PER_REQUEST` in
`src/compiler/proof.rs`: each closing tactic a goal's proof runs, and each 160
bytes of statement), so that no request comes near the checker's per-request
deadline. A program whose proofs fit both is sent as one request, byte for byte as
before. A larger program is split into contiguous requests; each is audited
and kernel checked, a healthy helper that reaches its request budget is
replaced, and nothing is published unless every request passes. Split
programs check every body directly and do not use a retained body theorem.
The receipt marks each obligation and audited dependency with its `request`.
A single obligation larger than the cap is refused.

When a proof is refused under a ready binding, the compiler prints which
function failed and why before the `W0402` line: the unproved `ensures` clause
with its Result arm, an unmet callee `requires` at a call, or a safety
condition inside the body. It first tries the individual body conditions if
every postcondition is the literal `true` or there are no postconditions.
Otherwise it checks each `ensures` clause with the others replaced by `true`.
These diagnostic checks run in fresh helpers after refusal. The `W0402` line itself
points at the clause, `return`, loop, call or function responsible, says what
was not proved there, and ends with `; next:` and one thing to do
(`src/compiler/proof_advice.rs`; docs/decisions.md, "Every proof refusal says
where, what and what next").

## Precompiled standard library

Run these commands from the repository root. For a normal release use `t/build`.
For the compiler alone, `mise exec -- t/package-stdlib` builds the CLI and
packages the standard library. Both commands use MBX. They use a configured
`WITCHY_WASM_READY_BINDING` or the shared Apple Silicon checker when available.
`t/bootstrap --proofs` prepares that checker and packages the verified library.
To explicitly select a mode, run one of the following.

```sh
mise exec -- t/package-stdlib --typed
WITCHY_WASM_READY_BINDING="$(t/dev-cache-dir proof-checker)/ready-binding.txt" \
  mise exec -- t/package-stdlib --proofs
```

The first mode needs no Lean installation. The second verifies library goals
through the normal checker, using a dedicated private cache under
`$(t/dev-cache-dir)/stdlib-proofs`. It exports only accepted keys and audited
axiom lists belonging to the checked standard modules. A changed compiler or
library invalidates the image. Packaging with a different checker regenerates
the evidence. The extra installation work and larger compiler are the cost of
avoiding repeated work when building applications.

A single build checks the program's own files whole, and of the standard library
only the bodies they reach (docs/decisions.md, "Checking only the library a
program reaches"). It takes parsed modules and proofs from the image, and no
bodies: those serve the sessions and the native worker, which check everything
once and keep it for the next edit.

The image contains parser checkpoints and typed, unspecialized bodies. The
compiler matches the target, source bytes and module offsets, then checks
whole-program inputs such as names, type layouts and signatures before
reusing bodies. A syntax match alone can still save parsing when a new
application type requires fresh body checks. Debug builds parse and check from
source. Each application still selects reachable instances and checks grants,
proofs and effects before emitting code. The CLI reads only its linked image.
Keep the build directory as trusted as the toolchain. The staging checksum
detects damage and provides no authentication.

To use packaged proofs, set the matching `WITCHY_WASM_READY_BINDING` and an
existing private absolute `WITCHY_PROOF_CACHE` as described in
[proof caching](wasm-proof-cache.md). The same cache key covers the audited
goal, proof and checker identity. A recorded refusal takes precedence.
Unmatched obligations still go to the checker. Standalone checking and builds
without a proof cache retain their existing proof behavior.

`witchyc precompile-stdlib --info` prints the compiler stamp, target-specific
entry count, number of proof records and whether the selected checker matches.
Use `WITCHY_STDLIB_REPORT=1` for diagnostics or `WITCHY_STDLIB=off` to compile
entirely from source with ordinary proof caching. Both disable the automatic
native worker for the comparison. Use a new private proof cache for each
side of a cold comparison.

To compare all shipped roots with source checking, and then test an installed
proof-enabled compiler with its matching checker, run the focused checks.

```sh
t/test rust --lib compiler::standard:: -- --include-ignored
t/test rust --test wasm_cli packaged_library_preserves -- --ignored
```

## Rust and runtime checks

Use MBX. Cargo runs library tests and the `wasm_scalar` and `wasm_cli`
integration targets. The latter includes native executable checks on supported
hosts. The Wasmtime execution helper is a separate crate with its own pinned
dependencies and target directory. Set `WITCHY_NATIVE_AWS_LC_ROOT` to the pinned
provider installation to include the native crypto cases.

```sh
mbx build --offline --target-dir /absolute/owned-compiler-target
mbx test --offline --locked --release --target-dir /absolute/owned-compiler-target
mbx build --manifest-path tools/wasmtime-host/Cargo.toml --release --offline \
  --target-dir /absolute/owned-runtime-target
export WITCHYC=/absolute/owned-compiler-target/debug/witchyc
export WITCHY_WASMTIME_HOST=/absolute/owned-runtime-target/release/witchy-wasmtime-host
mbx test --manifest-path tools/wasmtime-host/Cargo.toml --release --offline \
  --target-dir /absolute/owned-runtime-target
python3 scripts/run-fixtures.py --compiler $WITCHYC --runtime $WITCHY_WASMTIME_HOST \
  --binding READY-BINDING tests/fixtures/*/*.wy
```

Choose affected Rust filters and individual Wasm script selectors for routine
edits. Use the default test profile to check debug behavior. Time the complete
release command after an untimed build when comparing warm suite runs. Engine
controls require the Wasmtime binary. Set
`WITCHY_WASM_TEST_READY_BINDING` for CLI cases that exercise proof admission and
refusal. Leave `WITCHY_WASM_READY_BINDING` unset for the test command so the
scalar suite can check behavior without a proof checker. If the selected helper
needs a separate Lean root, set
`WITCHY_WASM_TEST_LEAN_ROOT` too. Those test variables let the suite pass the
checker only to the CLI cases that need it. Run the separately gated Lean audit
with `WITCHY_WASM_LEAN_ROOT` and an explicit filter.
The audit runs each control in its own Lean process and checks the SDK identity
before and after the group.

```sh
WITCHY_WASM_LEAN_ROOT=/absolute/lean-root \
  mbx test --offline --locked --release --lib -- --ignored --exact \
  compiler::proof::tests::real_audit_rejects_missing_unrelated_sorry_and_new_axiom
```

Check reported skips and actual output when recording execution or proof
validation.

The ready-binding helper builds on ARM64 macOS and Linux (`t/bootstrap --proofs`).
In a container, keep the target directory, `XDG_CACHE_HOME` and
`WITCHY_PROOF_CACHE` in a volume: without them every run compiles the compiler
and proves the library again. On Linux ARM64,
set `WITCHY_WASM_TEST_LEAN_ROOT` to run the four proof-diagnostic cases and
the native packed-layout case with standalone Lean. Linux also needs Clang
and `objdump` for the native vector object case. The proof cases report
skips when no checker is configured. The
stale-helper session case requires a ready binding because it checks proof
cache reuse. Set `WITCHY_WASM_LEAN_ROOT` for direct standalone builds and for
the independent audit command above.

The [native runtime](../runtime/native/) supplies `libwitchy_runtime.a`,
the Rust archive that `build.rs` embeds in the compiler. `t/test` and `t/test rust`
run its unit tests (`witchyc/runtime/Cargo.toml`). The native CLI tests
exercise the linked image and its platform sandbox. The [native verification commands](native-backend.md#native-runtime-sanitizer-build)
cover the separate Miri, fuzz, and Kani harnesses, which compile the runtime
core modules directly from that tree.

On macOS ARM64 with AWS-LC configured, the compiler selects the provider archive
when a runtime call or launch binding needs it. Other programs link with the
provider-free archive. The compiler stores the archives' identical trailing
bytes once, then writes the exact selected archive into the link directory.

## Proof-required memory and publishing

`scripts/test-proof-memory.py` exercises the actual generic library and focused
fixture with real Witchy proofs, invalid/missing claims, Wasmtime execution and
preserved output. It requires explicit compiler, ready binding, runtime, a new
output directory and a selected positive/negative case; inspect its arguments
before scheduling it. [Memory scope](wasm-proof-memory.md) describes the readonly
CopyStorage boundary and unsupported effects. It does not prove the whole Vec.

Proof-free compilation needs no Lean. Configure either the trusted fresh root
or a selected helper binding as described in [production builds](wasm-production-build.md).
The selected path uses an operator-maintained private distinct-inode readonly
SDK; no process may mutate, replace or clean it during the logical session,
including idle periods between renewed helpers.
Permissions do not prove immutability. Invalid bindings, kernel/identity/protocol
failures and source changes refuse without a fallback checker or publication.

`build FILE -o MODULE.wasm` publishes only after checks; `--watch` and
`build-session FILE -o MODULE.wasm` use the same source-bound atomic path.
Healthy exhausted helpers renew before the next request, stop/reap the previous
helper and start with empty retained state. Renewal pins the original binding
and repeats startup checks; it is not retry after failure. Every current proof
obligation remains checked. No logical edit-count ceiling follows from a
per-helper operation budget. Source validity and successful publication must
be reported separately from later shutdown errors.

## Runtime, resources and performance

Building grants no host authority. Wasmtime runs a fresh instance without WASI,
filesystem or network imports; grant output/allocation explicitly. The strict
launcher enforces profile and deadline checks; the helper also bounds fuel,
linear memory, stack and output. The [production guide](wasm-production-build.md)
records exact limits and the trusted checker/layout/allocator/emitter boundary.
The Wasmtime host defaults to 1,000,000 fuel, a 1 MiB Wasm stack, four pages
of linear memory across the program and allocator, and 64 KiB of output.
See [Wasm memory sizes and runtime limits](wasm-memory-sizes.md).

Use existing current harnesses only with an exclusive reservation, frozen
source/compiler/tool bindings, new external evidence directories, actual disk
capacity checks and owned-child cleanup. Keep setup, proof-free, valid proof-edit
and rejection timing separate; profile/SDK hashing must not overlap another
measurement. [Performance evidence](wasm-performance.md) and [scaling methodology](wasm-proof-scaling.md)
state measured workloads and limitations. This guide adds no performance claim.

Use `scripts/harness.py` for process-group cleanup and source snapshots.
The Rust suite and `scripts/run-fixtures.py` cover the compiler and emitted programs.
