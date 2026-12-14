# Witchy

## Start a project

Install native Grimoire to create, build, run, and test local Witchy projects.
The native quickstart works without Python or Wasmtime. It includes a small
program you can build, run, and test, then edit to see the compiler reject a
broken proof. [Install and use native Grimoire](grimoire/native/README.md)

## Editor support

[Use Witchy in Zed](editors/zed/README.md) for code completion and GitHub Copilot inline suggestions.

## Develop Witchy

- [`witchyc/`](witchyc/) contains the compiler, [standard library](witchyc/docs/standard-library.md), proof tooling, and target tests. Within `src/compiler/`, the [checker](witchyc/src/compiler/check/), [Wasm emitter](witchyc/src/compiler/emit/), and [scalar proof generator](witchyc/src/compiler/scalar_vc/) are organized by responsibility.
- [`witchyc/runtime/`](witchyc/runtime/) holds the native guest runtime. The compiler builds it as a separate Rust archive and links it into native executables. Cranelift lowering lives in [`src/compiler/native/`](witchyc/src/compiler/native/). The [Wasmtime host](witchyc/tools/wasmtime-host/) is a separate executable.
- [`grimoire/`](grimoire/) contains the package manager and package test runner. Grimoire builds, reviews, runs, and publishes packages.
- [`coven/`](coven/) contains the registry, its operator tools, and its web and deployment code.

Install [mise](https://mise.jdx.dev/installing-mise.html), then run these
commands from the checkout. The build also needs the platform's C/C++ toolchain
and Perl.

```sh
t/bootstrap
t/build
t/test
```

The tool versions are pinned in `mise.toml`. Bootstrap installs them to mise's
cache and provisions Python 3.15.2 through uv. The build uses MBX and puts both
release binaries in this worktree's `witchyc/target/release`. The test command
runs both Rust crates' suites through MBX, then runs Grimoire through uv.
The suites share the available CPUs while testing. Set `RUST_TEST_THREADS`
to run the two Rust suites in sequence with that many test threads each.
Run `t/test rust` or `t/test python` to select a suite. Pass Cargo test
arguments after `t/test rust` for focused compiler tests. The default
Grimoire suite reuses compiled Wasm modules across eligible tests in a
resident test host, which the first run builds through MBX.

On Apple Silicon, native runtime tests reuse standalone programs under
`witchyc/target/release/runtime-fixtures`. Each test still launches its own
private executable. The tests check the compiler bytes, arguments, source, grants
and image before reuse. For standalone Rust probes they check the source,
flags, rustc version, test harness and runtime archive. Probes with external
crypto dependencies, build tests, proof tests and sanitizer tests keep their own
builds. Use `WITCHY_TEST_FRESH=1 t/test` to bypass reuse for one run.
After changing the system linker or SDK, clear `runtime-fixtures` to
refresh those programs on the next run.

To run a single Grimoire case, use
`t/test python -k SnapshotPolicy.test_floors_are_kept_per_operator_key`.
The `-k` filter matches a substring or a wildcard in a full unittest name.
Repeat it to include more cases. An empty selection is an error.

For literal filters the launcher estimates how many workers to reserve
with MBX. Python still discovers every matching test. A few methods from
the same class can run together if the full suite already groups that
class. On large machines the default leaves some CPUs free when another
MBX process is running. Use `-j` to choose the worker count explicitly.
For example, `t/test python -j 1 -k Graph` reserves one CPU.

Grimoire picks up the binaries from this checkout. Set `WITCHYC`, `WITCHY_WASMTIME_HOST`, or `COVEN`
to select a different executable.

For a fresh checkout that needs both binaries, `t/build --parallel` overlaps the
two release builds. The host and its dynamic libraries go under
`witchyc/tools/wasmtime-host/target/release`. Grimoire discovers that host if
there is no host in the shared target directory. Set `WITCHY_WASMTIME_HOST`
to the host's executable path to select it explicitly. Use the default
`t/build` when you want the compiler to finish first.

If another trusted local worktree already built both tools, run
`t/seed-build /path/to/built-worktree` from the fresh checkout. It asks MBX to
restore Cargo build state into empty targets, then runs `t/build --parallel`
so Cargo checks the restored state against this checkout's sources.

For repeated compiler and embedded-library edits, use `t/build --incremental`
or `t/test rust --incremental`. These keep Cargo's incremental state under
`witchyc/target/compiler-edit` and leave the compiler's own crate unoptimized,
so an edit is runnable in about 3 seconds. On macOS, the incremental
compiler and test binaries keep their symbols to skip rewriting the binaries
after linking. Dependencies, including Cranelift, stay optimized.
Measure compiler speed with `t/build`. The first build and early edits warm the
incremental state. To run Grimoire against the incremental binary
and an existing Wasmtime host, use:

```sh
WITCHYC="$PWD/witchyc/target/compiler-edit/release/witchyc" t/test python
```

On Apple Silicon, `t/bootstrap --proofs` installs the pinned Lean SDK and builds
the reusable checker. Repeating bootstrap reuses the installed checker when
its sources, SDK, and toolchain match. With the checker configured, `t/test` reuses
proofs across worktrees in `$(t/dev-cache-dir)/proof-cache` unless you set
`WITCHY_PROOF_CACHE`. Rust integration tests
select the checker individually so tests that exercise missing-checker behavior
still run in isolation. Grimoire uses the checker for its compiler subprocesses.

For direct native compiler builds on macOS arm64, Linux arm64, and Linux
x86-64, run `t/bootstrap --native`. It uses the Rust, Cargo, and MBX versions
pinned in `mise.toml` from your PATH, or provisions them with mise.
It builds `witchyc` and prints the pinned Lean
SDK's `bin` directory. Set `WITCHY_WASM_LEAN_ROOT` to that directory's parent
for standalone proof checking and [native Grimoire installation](grimoire/native/README.md).
The Grimoire installer records the SDK path for subsequent shells.
This path needs the platform C toolchain. Bootstrap downloads the Lean SDK
using curl and a tar command with Zstandard support, or uses the pinned
installation at `WITCHY_LEAN_BIN`. It runs without Python, Wasmtime, or an
installed Witchy package manager or registry.

Set `WITCHY_WASM_TEST_READY_BINDING` to use an existing checker or
`WITCHY_PROOF_CACHE` to use a different private cache directory. For a separate
Lean installation without a reusable checker, set `WITCHY_WASM_TEST_LEAN_ROOT`.

From the repository root, run the additional Grimoire and Coven suites with the same build.

```sh
t/test python --process-boundaries
t/test python --http-witness
PATH="$PWD/grimoire:$PWD/witchyc/target/release:$PATH" \
  mise exec -- uv run --no-project --managed-python --python 3.15.2 python coven/witchy2/run_tests.py --all --packages
```

See [compiler development](witchyc/docs/development.md) for the proof checker setup and compiler test commands, and [Coven's test setup](coven/witchy2/README.md) for the crypto provider and resident host used by the timed suite.

Coven's approval and release workers use the capability-free [WebAuthn verification package](witchyc/packages/webauthn/README.md) through pinned `@webauthn` imports. Coven owns enrollment, challenge and origin checks, and the SQLite counter transaction.
