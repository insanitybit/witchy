# Grimoire

Grimoire is the Witchy project and package tool: `grimoire new`, `build`,
`run`, `test`, `lock`, `generate` and `review`. Its commands are native Witchy programs.
[Install and use it](native/README.md)

| | |
|---|---|
| [Package tests](docs/package-tests.md) | `test fn` cases, fixtures, clocks, and what reruns after an edit |
| [Build scripts](docs/build-scripts.md) | make source from a schema or other files before a build |
| [Multi-file packages](docs/multi-file-packages.md) | the release format and what a policy pins |
| [Releases over TUF](../coven/witchy2/tuf.md#consume-releases-through-grimoire) | registry dependencies and their trust settings |

Package authors publish through [Coven](../coven/README.md): `coven pack`, then
maintainer approval, then `coven tuf publish`.

## Examples

From the repository root, with `grimoire` on `PATH`:

```sh
grimoire run grimoire/examples/local-run/app
# 8080
grimoire test grimoire/examples/package-tests
```

[`local-run`](examples/local-run/app/witchy.toml) reads a port from `settings.conf`.
Its executable passes a single read-only file to a sibling Witchy package, which
parses the port. Its policy lets that package use `File<Read>` and nothing else.

[`build-script`](examples/build-script/build.wy) makes a record type from a list of names.

[`http-file-server`](examples/http-file-server/README.md) serves a directory over
HTTP through a package that can reach only the connection and the files it is handed.

## Develop Grimoire

Run the package suites and the witnesses that drive the installed commands from
the repository root with `t/test native`. The witnesses under `tests/` are shell and
Python programs; nothing Grimoire installs or runs needs Python.
