# Coven's programs

Native Witchy programs. `coven.wy` reads the command line and starts the rest. Install
them with [`coven/install-native`](../install-native).

- [Releases over TUF](tuf.md): sign, seal, authorize, publish, fetch
- [Private staging and maintainer approval](approval.md)
- [CI staging](ci-staging.md)
- [HTTPS mirror](mirror/README.md) and [web catalog](web/README.md)

Run every package suite and witness from the repository root:

```sh
t/test native
```

`-k PATTERN` selects checks by name. `--with COVEN_PREFIX GRIMOIRE_PREFIX` uses
existing installations, so only the tests run again. The witnesses in `tests/`
are Python programs that drive the installed commands from outside, with
independent implementations of the release format and the signatures.

## Building native SQLite workers

From the repository root, use a native compiler built by `t/bootstrap --native`
with the pinned AWS-LC installation configured and set `WITCHY_WASM_LEAN_ROOT`
to the pinned Lean SDK root. Build either the full worker set or named roles
from `native-sqlite-workers.tsv`.

```sh
t/build-coven-sqlite-workers /path/to/witchyc /path/to/new-workers staging-schema ci-check-schema
```

The build checks each source against its reviewed capability policy and writes
the executable and its embedded grant manifest into the new private directory.
Each worker runs SQLite itself, through the `@sqlite3` package
(`witchyc/packages/sqlite3`) and `sqlite_transaction.wy`. Its one grant is the
staging directory, `--store DIR`, where it opens `coven-staging.sqlite3`; the
runtime has no SQLite grant. CI roles also take the sealed nonce key with
`--nonce-key-fd`. Use a pipe for
worker request input. These worker binaries can be exercised directly during
the native runtime qualification.

## Qualifying the native HTTPS mirror

Build the listener and its TLS identity check with the pinned Lean SDK and
AWS-LC setup used for the SQLite workers. Set `target` to `macos-arm64`
or `linux-arm64` for the machine doing the build.

```sh
witchyc build coven/witchy2/mirror_https.wy -o /tmp/coven-mirror \
  "--target=$target" --manifest=coven/witchy2/mirror-https.native.grants.toml
witchyc build coven/witchy2/mirror_tls_check.wy -o /tmp/coven-mirror-tls-check \
  "--target=$target" --manifest=coven/witchy2/mirror-tls-check.native.grants.toml
uv run --no-project --managed-python --python 3.15.3 python \
  coven/witchy2/tests/native_mirror_witness.py /tmp/coven-mirror /tmp/coven-mirror-tls-check
```

Both executables resolve the read-only `published` directory under the
launcher's startup directory and check it against `--published-id`. The
listener binds `127.0.0.1:8419` and takes the signing key through `--key-fd`.
The identity check also takes a CA bundle through `--ca-fd` and returns
`verified`, a newline, and the 48-byte SHA-384 digest on success. The test
uses a temporary published tree, generates a fixture CA, and verifies the
listener with that CA over HTTPS.

The deployment launcher must run the identity check and compare its digest
with the independently provisioned pin before reporting readiness.

## Package releases

`coven pack PACKAGE` reads the publication manifest as TOML 1.0, resolves the
entry and its imports within the package directory, and writes the canonical
release. Pass `--manifest-pin` to require the exact bytes of the manifest.

Use `coven inspect RELEASE.coven` on the output of `coven pack PACKAGE`. It prints the package name and version, exact dependencies and the SHA-384 content digest. For a release of several files, which include any file a source embeds, it also prints the entry and each file's path, length and SHA-384, after checking each against the bytes. Publisher identity and admission are established separately by signed fetch.
