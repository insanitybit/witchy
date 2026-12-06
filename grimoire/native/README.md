# Native Grimoire

The native entry point currently implements `new` for executables, libraries,
services, and tools. It uses the same files and capability policies as the
shipped scaffolder. The launch document grants writes in the startup directory.
The scaffolder writes into a temporary directory and publishes the complete
tree with an exclusive rename. An existing destination wins, including when
two scaffolds race. The installed Grimoire command still handles the full CLI.

Use `witchyc` from `t/bootstrap --native` and set `WITCHY_WASM_LEAN_ROOT` to
the pinned Lean SDK root. Set `target` to `macos-arm64` or `linux-arm64` for
your build host. From the repository root, choose a fresh working directory
for the standalone executables and their qualification builds.

```sh
work=$(mktemp -d)
witchyc build grimoire/native/grimoire.wy -o "$work/grimoire" \
  "--target=$target" --manifest=grimoire/native/grimoire.grants.toml
sed 's/fs-entries = 8/fs-entries = 3/' grimoire/native/grimoire.grants.toml > "$work/limited.toml"
witchyc build grimoire/native/grimoire.wy -o "$work/grimoire-limited" \
  "--target=$target" --manifest="$work/limited.toml"
python3 grimoire/tests/native_scaffold_witness.py "$work/grimoire" "$work/grimoire-limited"
```

Running `"$work/grimoire" new sample --tool` creates `sample` under the
current directory. Both build and launch use the normal native proof and
capability checks. Python is used by the optional qualification harness.

## Prepared native builds

`build_prepared.wy` is the compiler-invocation worker for a prepared project
tree. The caller verifies and stages the dependency graph and its policy
before invoking it. It passes the staged directory through `--project-root`
and an executable file name after `--`. The worker reads the project and
launch documents from that directory, checks Grimoire's launch restrictions,
and supplies the captured launch document's SHA-256 to the compiler.

Build the worker with the native compiler from the bootstrap. Its launch
manifest binds `witchyc` in `~/.local/witchy/bin` for the default install.
When preparing another prefix, bind that prefix's compiler directory in the
manifest before compiling the worker.

```sh
witchyc build grimoire/native/build_prepared.wy -o "$work/grimoire-build-prepared" \
  --target=native --manifest=grimoire/native/build_prepared.grants.toml
"$work/grimoire-build-prepared" --project-root "$prepared" -- program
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
