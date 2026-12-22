# Build scripts

A build script is a Witchy program that makes some of a project's source, such as
types from a schema. Use one only when a [constant](../../witchyc/docs/wasm-constants.md)
cannot do the job: a constant can parse an embedded file, but it cannot declare a type or
a function.

[`examples/build-script`](../examples/build-script/build.wy) makes a record type from a
list of names:

```sh
grimoire run grimoire/examples/build-script
# User 7 is 36
```

## Declare a script

Add `[build]` to `witchy.toml`:

```toml
[build]
script = "build.wy"
inputs = ["schema", "words.txt"]
env = ["PROFILE"]
output = "generated"
```

| Key | Meaning |
|---|---|
| `script` | The program, a `.wy` file of the project |
| `inputs` | The files and directories it may read. None by default |
| `env` | The variables it may read. None by default |
| `output` | The directory it makes. `generated` by default |

The script always has this `main`:

```witchy
fn main(inputs: Dir<Read>, output: Dir<Write>, env: Env, err: Stderr, allocator: Allocator) -> Result<(), U64>:
```

- `inputs` holds private copies of the listed files, at the same paths as in the project.
  Nothing else is there.
- `output` starts empty. Create directories in it with `make_dir`.
- `env` has the listed variables that are set, and always `WITCHY_TARGET`, such as
  `macos-arm64`.
- Return `Ok` to keep the output. If the script returns an error, the last output stays.

A script has no network, clock, random numbers, secrets or other programs. It cannot ask
for them: a different `main` is refused. It may import files of the project and local
checkout packages, but not registry packages.

Import what it makes like any other source:

```witchy
import "generated/user.wy"
```

Generated source is checked, proved and held to the project's policy. A script cannot give
its project a capability the policy does not allow. To hold the script itself to a policy,
put `build.policy` beside it.

## When it runs

`grimoire build`, `run`, `test` and `review` run the script first if its output is out of
date. `grimoire generate` does only that. The output is out of date when any of these changed
since the last run:

- the script, a file it imports or embeds, or its policy
- the contents or names of its inputs
- the value of a listed variable, or whether it is set
- the compiler or target
- a file in the output directory

A run may take 60 seconds, read 4,096 files and 64 MiB, and make 512 files and 32 MiB.

Grimoire replaces the output directory as a whole. It stops first if the directory holds a
file that neither this run nor the last one made, so keep your own files elsewhere.

## Commit the output

Witchy does not promise that a script is deterministic. Commit its output, so that a review
shows what is built, and check it in CI:

```sh
grimoire generate --check
```

This always runs the script and changes none of the project's files. It fails if the
project's output differs from what the script made. It also reports a script that gave two
answers for one input.

## Dependencies

Building a dependency never runs its code. Coven releases hold generated files as source, and
`coven pack` does not run a script, so run `grimoire generate --check` before it. Grimoire
does not read a dependency's `[build]`.

A script therefore cannot look for a library on the machine of whoever uses the package.
Include the [C source](../../witchyc/docs/c-bindings.md) in a local package, or take a path when the
program runs.
