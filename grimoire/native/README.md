# Native Grimoire

Install Grimoire and its compiler to a fresh prefix. For local projects, the
native workflow needs the platform C toolchain and the pinned Rust, Cargo,
MBX, and Lean versions. Bootstrap can provision Rust, Cargo, and MBX through
mise and download Lean with `curl` and a `tar` that supports Zstandard.
On Linux, use a glibc system with Landlock and seccomp.
[Native target requirements](../../witchyc/docs/native-backend.md)

Run these commands from the repository root. Bootstrap builds the compiler
and prints the pinned Lean SDK's `bin` directory. Pass its parent to the
installer as `WITCHY_WASM_LEAN_ROOT`. The installed Grimoire uses that SDK in
new shells. Keep the SDK at its installation path, or set
`WITCHY_WASM_LEAN_ROOT` to select another trusted installation of the pinned SDK.

On Apple Silicon, `t/bootstrap --proofs` also builds a reusable proof checker, which
proves several times faster than starting Lean for each build. To use it in the
installed Grimoire, add
`WITCHY_WASM_READY_BINDING="$(t/dev-cache-dir proof-checker)/ready-binding.txt"` to the
installer's environment. The installer records its path beside the compiler, so keep
that checker in place too. A macOS update can make it unusable. Builds then say so and
use the SDK until you build the checker again and reinstall. Setting
`WITCHY_WASM_LEAN_ROOT` for a build selects that SDK over the recorded checker.

```sh
lean_bin=$(t/bootstrap --native)
prefix="$HOME/.local/witchy-native"
mkdir -p "$(dirname "$prefix")"
WITCHY_WASM_LEAN_ROOT="${lean_bin%/bin}" \
  grimoire/install-native "$prefix" witchyc/target/release/witchyc
export PATH="$prefix/bin:$PATH"
```

Open a workspace outside the toolchain checkout. Create a project, build it,
then edit `sample/main.wy` and run the program. If you change the expected
output, update the `[[test]]` entry in `sample/witchy.toml` before running its test.

```sh
grimoire new sample
grimoire build sample
# Edit sample/main.wy and its expected output in sample/witchy.toml.
grimoire run sample
grimoire test sample
```

## Try a proof

In your workspace, run `grimoire new proof-demo`. Replace
`proof-demo/main.wy` with this program:

```witchy
fn answer() -> U64:
    ensures result == 42
    proof:
        auto
    return 42

fn main(console: Console<Write>):
    console.print_int(answer())
```

In `proof-demo/witchy.toml`, set the generated test's `stdout` field to
`"42\n"`. Build and run the program, then check its output with the test:

```sh
grimoire build proof-demo
grimoire run proof-demo
grimoire test proof-demo
```

Change `return 42` to `return 41` and build again. The compiler rejects
the edit because `answer` no longer satisfies its postcondition.

## Project commands

Pass a project directory or its `witchy.toml` to `build`, `run`, `test`,
`review`, `generate`, or `lock`. Both relative and absolute project paths work.

`new` creates executable, library, service and tool scaffolds. The default
executable scaffold uses a native launch manifest. `build` checks proofs and
places the executable at `target/main` in the project. `run` builds a fresh
artifact in a private temporary directory, starts it in the project
directory, and forwards its exit status. Pass program arguments after
`--`. The run plan supports console input, arguments, directories and read-only files
of the project, and loopback listeners. For a program that takes a secret or a path
of the operator's, `build` it and start `target/main` with the flags its manifest declares. `test` runs the executable cases in `[[test]]`
from `witchy.toml`. It checks exact stdout bytes, accepts optional stdin and
arguments, and compiles each case project once per suite.

When the project has a `test.wy`, the installed command also runs its package
suite:

```sh
grimoire new sample-lib --lib
grimoire test sample-lib
```

The command checks the production entry and its proofs, then runs the
cases in `test.wy` and any executable cases in `[[test]]`. Use
`grimoire test --projects` to run only the executable cases, or
`grimoire test --package` to require a package suite.
Supply public inputs with `--word CASE:SLOT=DECIMAL`,
`--bytes CASE:SLOT=HEX`, or `--fixture CASE:SLOT=NAME:HEX` after the project path.
Each package case uses a 100 ms deadline by default. Set `case-deadline-ms`
in `[tests]` in `witchy.toml`, or pass `--case-deadline-ms N` after the
project path to override it. Both take 25 to 4000 milliseconds. A case can
bind one directory of each right. Use `--fixture` for a private temporary
directory, or supply an existing directory for a named slot:

```sh
grimoire test sample-lib --read-dir 'test.wy::loads:input=/absolute/input'
grimoire test sample-lib --write-dir 'test.wy::saves:output=/absolute/output'
```

A case that takes `&Clock` gets a pinned clock, and its sleeps take no real
time. Choose where it starts with `--clock CASE:SLOT=MS`, in milliseconds
since the Unix epoch. [How time works in a test](../docs/package-tests.md#time)

A case that passed is skipped until the code it reaches or its inputs change.
Use `--explain-changes` to see why each case would run, or `--fresh` to run
them all. If nothing has changed since the same command passed, the suite is
not checked or proved again either. After an edit, only new proofs are checked;
set `WITCHY_TEST_PROOF_CACHE` to move or turn off [the proofs kept for this](../docs/package-tests.md#proofs-after-an-edit).
[What a case depends on](../docs/package-tests.md#running-only-what-changed)

A case that uses more than half of its time limit gets a note. Add `--slowest N`
to list the slowest cases. [How cases are timed](../docs/package-tests.md#slow-tests)

The directory flag must match the slot's `&Dir<Read>` or `&Dir<Write>` type. Each
path component must resolve directly, without a symbolic link. The runner
opens the selected directory before starting the case and passes its descriptor
with the declared right. Assertion failures include a source location and the
comparison. Cases using operator directories report only the line, column,
and reason for the failed comparison.

Use `grimoire test PROJECT --list` for case IDs and their input slots.
Run one package case with `--case ID` or match full IDs with a case-sensitive
pattern such as `--filter '*::http_*'`. These modes check production and suite
proofs and skip the manifest's executable cases. Combine either selector
with `--list` to preview the matching IDs without opening any case inputs. A
filtered run that selects no cases exits with status 2.

Use `grimoire test PROJECT --proof DECLARATION` to see the statement
digests and verification outcomes for a declaration. Grimoire checks the
production entry and the suite, then reports the selected obligations as
JSON with zero guest invocations.

To check an ordinary consumer that should be refused, put it under
`tests/reject/` and name the exact diagnostic code and source position.
Use `--lemma NAME` when the expected refusal is an unproved lemma.

```sh
grimoire test sample-lib --reject tests/reject/upper.wy --expect W0402@2:13 --lemma upper
```

Grimoire checks the consumer against the package's reviewed dependencies.
The compiler checks the consumer in memory and emits a JSON report.

## Make source before a build

If `witchy.toml` has `[build]`, `build`, `run`, `test` and `review` first run the project's
build script when one of its inputs has changed. `grimoire generate PROJECT` does only that, and
`grimoire generate PROJECT --check` tests that the generated files are current.
[Build scripts](../docs/build-scripts.md)

## Review what a program can use

The policy beside an entry, `main.policy`, says what each source file may use, and
every build applies it.

```sh
grimoire review sample
```

`review` prints what each file can reach now and what the launch manifest grants a run.
It exits with status 1 when the program does not fit its policy, saying why. With no
policy, it prints a draft.

- `--write-policy` writes that draft. Narrow it: it allows what the program already does.
- `--accept` updates the digests of packages to the code you reviewed. It changes no
  capability, and refuses while a file uses more than its line allows.
- `--write-policy --replace` drafts an existing policy again.

A package with C code, or that declares a C function, needs `; c` on its line. `review` says
that Witchy can't check the code. It can do anything your program can, so review all of it. A draft includes the flag, and `--accept` never adds it. The line's digest covers the C
source, so a change to it needs another review.

A project with registry dependencies is reviewed against its locked releases. Each
command refuses to write if the policy changed while it was reading.

## Run a service

To build and run the generated HTTP service, use:

```sh
grimoire new sample-service --service
grimoire build sample-service
grimoire test sample-service
grimoire run sample-service
```

The generated launch document listens at `127.0.0.1:8080`. The service's
request log lives in `sample-service/data/requests.log`. Stop the service
with Ctrl-C.

For a local checkout dependency, add a listing beside the production
entry. For example, add this line to `main.packages` if `main.wy`
imports `"@shared"`. Package tests inherit those dependencies and can
add test-only checkouts in `test.packages`.

```text
shared 1.0: ../shared/library.wy
```

Give the checkout an `@shared` rule in both `main.policy` and `test.policy`
when you run package tests. Grimoire rejects conflicting definitions of the
same dependency and keeps test-only checkouts out of the production graph.
Builds and runs use the consumer's launch manifest.
The dependency's own tests and launch grants stay outside the consumer.

The installer does not replace existing prefixes. Building an executable
checks proofs with the pinned Lean SDK. To verify a fresh installation and
check failure preservation in a temporary workspace, run:

```sh
grimoire/tests/native_install_witness.sh witchyc/target/release/witchyc
```

`t/test native` runs that and every other check of Grimoire and Coven.

## Building with frozen registry dependencies

Install native Coven and bind its prefix when you install Grimoire. Both
prefixes must remain available to the generated executables.

```sh
coven_prefix="$HOME/.local/coven-native"
coven/install-native "$coven_prefix" witchyc/target/release/witchyc
grimoire/install-native "$prefix" witchyc/target/release/witchyc --coven-prefix "$coven_prefix"
```

Run `grimoire lock PROJECT` to create or refresh `witchy.lock`. The
native command reads explicit registry trust from `witchy.toml`, follows
requirements from signed release payloads, and retains the existing pins
for unchanged versions. It updates the lock only if the project manifest
and previous lock still match the bytes it examined.

With a frozen TUF lock and reviewed policy, use the same `grimoire build`,
`grimoire run`, and `grimoire test` commands. Grimoire snapshots the local
source and controls into a private directory and fetches the locked releases
over HTTPS. `build` publishes `target/main` after checking the policy and
proofs. `run` and executable test cases launch privately built executables
from their original project directories under the checked launch manifests.
Registry cache state uses `XDG_STATE_HOME` or `$HOME/.local/state`.

When the project has a `test.wy`, `grimoire test` stages the suite and its
production entry against the same frozen lock. Review every release file
in `test.policy` and in the policy beside the production entry. Grimoire
compares the captured source and control files with the project again
before starting any package test case.

## Prepared native builds

`build_prepared.wy` is the compiler-invocation worker for a prepared project
tree. The caller authenticates the dependency graph and stages the release
files and the consumer's policy in a private tree. It passes that directory through `--project-root`
and an executable file name after `--`. The worker reads the project and
launch documents from that directory, checks Grimoire's launch restrictions,
and sends the captured launch document to the compiler, which checks its
identity before compiling and before publishing the executable.
When `witchy.toml` declares dependencies, the compiler requires a reviewed
SHA-384 digest for every staged release file. Use the resolver's package
list and `packages/` directory beside the entry source. The compiler
checks the full release inventory again before publishing the executable.

Build the worker with the native compiler from the bootstrap. It runs the
`witchyc` beside itself, so build it into the directory that holds the compiler.

```sh
witchyc build grimoire/native/build_prepared.wy -o "$tools/grimoire-build-prepared" \
  --target=native --manifest=grimoire/native/build_prepared.grants.toml
"$tools/grimoire-build-prepared" --project-root "$prepared" -- program
```

The worker passes only the designated Lean SDK variable to the bound compiler.
The compiler selects its host target, checks proofs, and publishes the
executable inside the prepared directory. Its diagnostics flow through
standard error and a refusal preserves the prior artifact.

## Staging verified releases

`stage_package.wy` takes the complete payload from a registry fetch and the
package name, version, payload pin, and requirements pin from the verified lock. It checks the
captured bytes against those pins and that coordinate, then uses Coven's package
record and import-closure checks. It unpacks both release formats, including
the opaque body of a version 1 release. Publication creates `files/`
exclusively and prints the entry path after publication. The staging root
belongs to the caller's private build directory.

```sh
witchyc build grimoire/native/stage_package.wy -o "$work/grimoire-stage-package" \
  --target=native --manifest=grimoire/native/stage_package.grants.toml
"$work/grimoire-stage-package" --payload-file "$payload" --stage-root "$package_stage" \
  -- "$name" "$version" "$payload_pin" "$requirements_pin"
```

The caller still authenticates the lock and registry, checks the complete
dependency graph and reviewed policy, and attaches the staged release to the
prepared build. The witness in `grimoire/tests/native_stage_witness.py` also
accepts the prepared builder to check that handoff and artifact preservation.

## Reading a frozen TUF lock

`read_tuf_lock.wy` reads snapshots of `witchy.toml` and `witchy.lock` through
the project directory grant. It checks that the lock names the same registry,
root, and release trust as the manifest, and checks an HTTPS CA pin when the
lock carries one. It rejects repeated packages, version conflicts, missing
pins, cycles, and rows unreachable from the manifest's dependencies.

```sh
witchyc build grimoire/native/read_tuf_lock.wy -o "$work/grimoire-read-tuf-lock" \
  --target=native --manifest=grimoire/native/read_tuf_lock.grants.toml
"$work/grimoire-read-tuf-lock" --project-root "$project"
```

A successful plan starts with the SHA-384 of each captured document, then
includes the snapshot digest and version and the expected package, publisher,
target and dependency pins. Each package row ends with the SHA-384 of its
canonical `requires NAME VERSION\n` lines. It ends with `end` after the complete graph
has passed preflight. Fetch authorization still depends on authenticating
the registry and confirming its release evidence and dependency records
against the plan.

## Resolving and staging a frozen TUF graph

`resolve_tuf.wy` uses the same lock preflight and runs the installed
native Coven HTTPS client for each admitted package. It checks the
publisher, target and payload pins, enforces the lock's snapshot floor,
and holds every package to the same verified snapshot. The package stager
checks the release's own dependency records before writing its source
files. The resolver emits a compiler package listing only after the whole
graph succeeds.

Bind `coven` and `grimoire-stage-package` in the resolver's launch
manifest. Pass a captured project directory and an empty private staging
directory. Pass the corresponding absolute project path and the absolute
Coven state directory after `--`. The caller owns the stage and can use
the listing in its prepared build after checking the project's reviewed
package policy.

The native resolver witness fetches a signed HTTPS fixture and builds a
proof-checked executable from its staged files. It also checks refusal
for a different publisher, snapshot rollback, and an unreachable lock
entry. Use `--stage-only` in place of the prepared compiler path for
sized archives that exercise the release staging limit independently
of the compiler's separate bundled-source limit.
