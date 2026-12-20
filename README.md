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
- [`grimoire/`](grimoire/) contains the project tool. Grimoire builds, reviews, runs, tests, and locks packages.
- [`coven/`](coven/) contains the registry, its operator tools, and its web and deployment code. Both are written in Witchy.

Install [mise](https://mise.jdx.dev/installing-mise.html), then run these
commands from the checkout. The build also needs the platform's C/C++ toolchain
and Perl.

```sh
t/bootstrap
t/build
t/test
```

Bootstrap installs the tools pinned in `mise.toml` to mise's cache. The native
tests use uv to provision Python 3.15.3. The build uses MBX and puts both
release binaries in this worktree's `witchyc/target/release`. The test command
runs both Rust crates' suites through MBX, then the Witchy package tests and native
command checks. The Rust suites share the available CPUs while testing. Set `RUST_TEST_THREADS`
to run the two in sequence with that many test threads each.
Run `t/test rust` or `t/test native` to select a suite. Pass Cargo test
arguments after `t/test rust` for focused compiler tests. The full Rust
suite includes bounded Loom tests for the native scheduler.

Run `t/test multicore` for the [async and multicore](witchyc/docs/cores.md)
regressions on native and Wasm. It needs the proof tools. Add
`--repeat 100` to stress the native programs without rebuilding between runs.

`t/test native` builds the compiler, installs Coven and Grimoire into a temporary
prefix, and runs the Witchy package tests for Coven, Grimoire and
[regex](witchyc/packages/regex/README.md#tests). It then runs the witnesses that
drive the installed commands from outside. It needs the pinned Lean
SDK (`t/bootstrap --proofs`), and a compiler built with AWS-LC
([`WITCHY_NATIVE_AWS_LC_ROOT`](witchyc/docs/native-backend.md)) for the programs that sign. Select checks
by name with `-k`. To reuse existing installations, pass
`--with COVEN_PREFIX GRIMOIRE_PREFIX`.

On Apple Silicon, native runtime tests reuse standalone programs under
`witchyc/target/release/runtime-fixtures`. Each test still launches its own
private executable. The tests check the compiler bytes, arguments, source, grants
and image before reuse. For standalone Rust probes they check the source,
flags, rustc version, test harness and runtime archive. Probes with external
crypto dependencies, build tests, proof tests and sanitizer tests keep their own
builds. Use `WITCHY_TEST_FRESH=1 t/test` to bypass reuse for one run.
After changing the system linker or SDK, clear `runtime-fixtures` to
refresh those programs on the next run.

For a fresh checkout that needs both binaries, `t/build --parallel` overlaps the
two release builds. The host and its dynamic libraries go under
`witchyc/tools/wasmtime-host/target/release`. Use the default
`t/build` when you want the compiler to finish first.

If another trusted local worktree already built both tools, run
`t/seed-build /path/to/built-worktree` from the fresh checkout. It asks MBX to
restore Cargo build state into empty targets, then runs `t/build --parallel`
so Cargo checks the restored state against this checkout's sources.

For repeated compiler and embedded-library edits, use `t/build --incremental`
or `t/test rust --incremental`. MBX manages incremental compilation and can
restore a cached binary when you revert an edit. These commands write to
`witchyc/target/compiler-edit` and leave the compiler crate unoptimized.
Dependencies, including Cranelift, stay optimized. On macOS the edit binaries
keep their symbols to skip a rewrite after linking. Incremental tests default
to a 16 MiB thread stack for unoptimized compiler frames. Set `RUST_MIN_STACK`
to override it. Use `t/build` to measure compiler performance.

`t/build` packages the standard library inside the release compiler. It checks
the shipped modules for Wasm and the host native target, then relinks the CLI.
It skips this step when the compiler and library still match. Incremental and
direct Cargo builds work from the embedded sources alone. You can copy the
release compiler without carrying `witchyc/target/stdlib.bin` with it.

The compiler loads matching syntax and checked function bodies on demand.
It checks the application's declarations, ownership rules and proof obligations
on each build. Changes to name resolution or type layouts can require checking
the library from source. Specialization, inlining and code generation still run
for the application. See [the packaging and fallback checks](witchyc/docs/development.md#precompiled-standard-library).

On Apple Silicon, `t/bootstrap --proofs` installs the pinned Lean SDK and builds
the reusable checker. Repeating bootstrap reuses the installed checker when
its sources, SDK, and toolchain match. With the checker configured, `t/test` reuses
proofs across worktrees in `$(t/dev-cache-dir)/proof-cache` unless you set
`WITCHY_PROOF_CACHE`. Rust integration tests
select the checker individually so tests that exercise missing-checker behavior
still run in isolation.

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

See [compiler development](witchyc/docs/development.md) for the proof checker setup and compiler test commands.

Coven's approval and release workers use the capability-free [WebAuthn verification package](witchyc/packages/webauthn/README.md) through pinned `@webauthn` imports. Coven owns enrollment, challenge and origin checks, and the SQLite counter transaction.
