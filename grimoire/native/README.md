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

The standalone binary passes the words after `--` to its Witchy entry point.
Running `"$work/grimoire" -- new sample --tool` creates `sample` under the
current directory. Both build and launch use the normal native proof and
capability checks. Python is used by the optional qualification harness.
