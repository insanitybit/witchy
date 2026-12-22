# Native trusted executable manifests

Status: implementation spec, launch plan version 1 (macOS ARM64). Decided 2026-11-23; see
[decisions](decisions.md#one-grant-document-and-an-embedded-launch-plan-2026-11-23). Since
2026-12-11 the program runs as one process that calls the kernel itself, with no broker and no
budgets: see "A native program is one process that calls the kernel itself" in
[decisions](decisions.md) and [the design](design-native-runtime.md).

A native Witchy executable can carry the grant policy chosen by its binary author. When the
user runs it, the trusted runtime resolves values such as paths and descriptors according to
that policy and constructs every capability before Witchy code runs. A library receives
authority only through the capability values the program passes to it.

## What it looks like

```rust
fn main(out: Console<Write>):
    out.print_int(42)
```

```toml
[launch]
version = 1
```

```sh
witchyc build hello.wy -o hello --target=native --manifest=hello.grants.toml
./hello
```

`--target=native` selects the native target supported by the running compiler.
Use `--target=macos-arm64` or `--target=linux-arm64` to require that host explicitly.

`Console<Write>` and `Allocator` need no entry, as in a `wasm-grants` document. A tool that
reads an operator-selected project:

```toml
[launch]
version = 1

[flags]
project = { type = "path", required = true }

[dirs]
project = { root = { from = "arg", name = "project" }, rights = ["Read"] }
```

`./notes-tool --project ./notes` (or `--project=./notes`) passes a read-only `Dir` to
`main(project: Dir<Read>, out: Console<Write>)`. The release executable runs without
Grimoire or the TOML file. `witchyc native-plan PROGRAM MANIFEST` prints the plan a build
would embed, with each source and no resolved value.

## One document

The manifest is a [grant document](../src/compiler/grant_document.rs): the same parser, sections
and parameter mapping that `wasm-grants` reads (`[dirs]`, `[files]`, `[input]`, `[env]`,
`[args]`, `[net]`, `[listen]`, `[clock]`, `[rand]`, `[secrets]`, `[local_service]`,
`[user_caps]`, `[paths]`).
A manifest adds:

- `[launch] version = 1`, required.
- `[launch] seatbelt = BOOL`, optional: whether macOS installs a Seatbelt profile. Unstated, it
  installs one only for a program with a package's C code or `Exec`.
  Linux installs Landlock and seccomp whatever this says.
- `[launch] sandbox = false`, optional, and only for a program granted `Exec`: neither system
  installs its sandbox. A sandbox is inherited, so without this entry the programs it starts have
  this program's grants, and read and run only the system's programs and those in the `[exec]`
  directory. State it when they need more. It also removes the only limit on a dependency's C
  code, so the plan's review says `NO OS SANDBOX`.
- `[flags]`, the declared launch arguments: `NAME = { type = "path" | "fd", required = true,
  secret = BOOL }`. The flag is `--NAME`. Every declared argument is required (an optional one
  would need a default, which version 1 does not have). `secret = true` is a descriptor that
  feeds a secret. A name of a development launch flag (`output`, `dir`, `secret-slot`, ...)
  is refused.
- Typed sources wherever a path or secret source is written. A string is a literal.

| Source | Meaning | Taken by |
| --- | --- | --- |
| `"..."` or `{ from = "literal", value = "..." }` | Fixed by the binary author, absolute | dir, file, input, `within` |
| `{ from = "arg", name = "project" }` | A declared argument | dir, file, input (path or fd argument), secrets (secret fd argument) |
| `{ from = "home", path = "..." }` | Under the launching account's home, from the account database | dir, file, input, `within` |
| `{ from = "cwd", path = "..." }` | Under the startup directory, captured once | dir, file, input, `within` |
| `{ from = "env", name = "NAME" }` (or `"env:NAME"`) | A variable, taken out of the environment | `Secret<Seal>`, `Secret<Reveal>` |
| `{ from = "fd", number = 3 }` (or `"fd:3"`) | One inherited descriptor, checked against the grant's kind | dir, file, input, secrets |

`home` and `cwd` paths are relative and plain: no `.`, `..`, empty component, or control
character. A directory entry takes `root`, `rights` (which must be the type's), `policy =
"data-only"` or `"user-paths"` (see "Paths the user names") and `within`. A file or input is a source, `{ path = SOURCE, within = SOURCE }`,
or for input `{ stdin = true }`. `within` restricts a path argument only, and is a literal,
home or cwd source: the argument cannot choose its own boundary. `[paths] links = false` is
accepted and changes nothing: a native launch never follows a link, except in a path the user
names to a `user-paths` root.

`wasm-grants` accepts the same document when every source is a literal, and refuses a
declared argument or a runtime source, which only a manifest-bound native executable
resolves.

## Command-line programs

An `Args` grant normally binds the words following a literal `--`. A native
command-line program can use `[args]` with
`args = { count = 16, max-bytes = 4096, command-line = true }` to bind every
word after the executable name, including any `--`. Count, byte and UTF-8
checks still apply. The most a manifest can ask for is 65,536 words and 1 MiB. A command-line grant cannot be combined with `[flags]`.
The manifest can use fixed paths, inherited descriptors, and other sources
that need no launch flags.

## Standard error

Declare `problem: Stderr` in the entry and grant it with
`[stderr]` and `problem = true`. Its `print_byte`, `print_word`, and
`print_int` methods write to inherited standard error. Standard output
continues through `Console<Write>`.
The launcher checks that standard error is write-only or a terminal and
refuses a descriptor that reaches a protected key, executable, or multiply
linked regular file. A Wasm build refuses `Stderr`.

## Process status

A native `main` may return `Result<(), U64>`. `Ok(())` exits with status 0.
`Err(code)` exits with `code` in the range 1 through 255, or status 1 for any
other value. Output is flushed after a normal return. A unit entry returns
status 0 on normal completion. WebAssembly's entry
continues to require unit.

## Compiler checks

Grimoire hashes the native launch document as it reads it. The standalone
`native-plan` and `build` commands accept `--manifest-digest=SHA256` to
check that document against the digest. Supply 64 lowercase hexadecimal
characters and include `--manifest=PATH` on the build. Grimoire's
resident build sends the same digest through its compiler session.
A changed launch document is refused before the executable can replace
the output.

`--manifest=PATH` is given once, on a native `build` or `build-session`. The compiler
reads the manifest once (a regular UTF-8 file of at most 64 KiB) and checks it against the
checked `main`, before proof work:

- Each parameter maps to its section by name, kind and rights. A missing grant, a stated right
  the type lacks, an entry no parameter takes, an unknown section, source or field, and a
  declared argument no source takes are errors. An argument reaches one grant.
- `[net] NAME = ["host:443"]` binds a fixed endpoint list. To bind one endpoint
  at launch, declare `[flags] remote = { type = "endpoint" }` and
  `[net] NAME = { from = "arg", name = "remote" }`. Pass `--remote HOST:PORT`
  with a nonzero port. The launcher resolves that endpoint once, before the
  sandbox is installed. The program can dial the resulting addresses for that endpoint.
- A process can take an exclusive lock on one directory grant with
  `[dirs] state = { root = SOURCE, lock-ms = 30000 }`. The launcher requires an
  owner-only directory without an extended access ACL and acquires the lock
  on the opened directory before guest entry. The runtime holds the lock
  for the whole run, even after the program closes its directory capability. A value of 0 attempts
  to acquire the lock without waiting.
- `lock-public-ms` takes the same lock on an owner-writable directory.
  The directory may grant group and public read or search access. For a
  writable grant, add `policy = "data-only"`. The launcher checks the
  `metadata` and `targets` trees for ownership, device boundaries, hard
  links, and access ACLs under the lock. The runtime creates public files and
  directories with modes `0644` and `0755`, and syncs the containing
  directory before acknowledging publication. Use `lock-ms` for private
  state and locked-link inputs.
- A process can attach up to two read-only directory aliases under a
  `Dir<Read>` grant. Use `read-aliases = { incoming = { root = SOURCE } }`
  inside the directory grant and open the alias by name. The launcher
  requires separate roots, and the runtime follows no symbolic links.
  An alias can take the process's one public directory lock with
  `lock-public-ms`, which also checks the published metadata and targets.
- `[exec] NAME = true`: the program can run other programs, inside its own sandbox unless
  `[launch] sandbox = false`. A plain name is one beside
  this executable, after any links that lead to it. `[exec] NAME = { dir = SOURCE }` looks for
  plain names in another directory. Either way a name with a `/` is a path.
- A `File<Read>` holds its opened descriptor, read through an 8 KiB read-ahead buffer, with
  no size cap. A written file and a file opened through a writable directory have no size
  cap either.
- `[files] NAME = { link-in-locked-directory = "cursor.json" }` grants a
  `File<Read>` containing the raw target bytes of one link in the directory
  with `lock-ms`. The launcher reads the entry after acquiring the lock
  and follows no link. An absent entry yields an empty file. A non-link
  entry or a target beyond 1024 bytes is refused.
- `File<Write>`: a path source, or `{ path = SOURCE, mode = "replace" | "create" | "replace-link", within =
  SOURCE, sync = BOOL }`. The directory part is resolved as a directory source is; the leaf is a plain
  name. `replace` (the default) makes or replaces the file whole when it is closed; `create`
  makes it only if absent. A descriptor cannot name a written file. Writes stream through an
  8 KiB buffer to a staged temporary file, which is fsynced and renamed into place when the
  file is closed. With `sync = true`, the runtime also syncs the containing directory after
  publishing. A directory sync failure
  is reported even if the atomic replacement has already taken effect.
  `replace-link` names one fixed leaf in an owner-only current directory
  without an access ACL. Bytes written to the capability name a relative
  data path of at most 1023 bytes. Every path component must be free of
  symbolic links and the target must be an existing regular file with one
  hard link in the same filesystem. Finishing creates or atomically replaces
  the symbolic link itself, then syncs its containing directory. An existing
  regular file or directory at the output name is refused.
  Combinations the runtime cannot keep apart are refused: two parameters of one
  kind (other than secrets and user capabilities), any directory pair other than one
  `Dir<Read>` with one `Dir<Write>`, and data-only with two directories. A secret beside a `File<Read>`, `Console<Read>`, a directory of any rights or a written
  file is allowed (see "Secrets beside file grants"); the runtime refuses the launch when that
  file or input is a secret's source or declared object (device and inode), and stops the run
  when a directory open reaches one. One secret source reaches one slot, and a secret's variable
  is not also `[env]` or a store's secret.
  A `TlsSigner` loads a P-384 PKCS#8 key from a descriptor and can sign
  TLS server CertificateVerify transcripts. Its launch also excludes
  writable files and directories. Set `private_tls_key = true` to bind the
  key to a launch path argument. The private-file checks below also apply
  to that key, with a size limit of 4096 bytes. A private TLS key can also
  specify `identity = { from = "arg", name = ID }` to require the opened key's
  `DEVICE:INODE` to match an object argument.
  An `Mldsa87Signer` loads a 32-byte seed from a descriptor and exposes
  signing and the public key. Its `use` fixes either an application domain
  (`sign/ml-dsa-87/DOMAIN`, with spaces escaped as `%20`) or TUF targets
  metadata (`sign/tuf/targets-ml-dsa-87`). Set `private_seed = true` when
  binding the seed to a launch path argument. The launcher then requires a
  regular, singly linked file owned by the launching user, with no access
  for group or other users and no access ACL. It opens the path without
  following symbolic links.
- No budgets or limits: the compiler refuses a `[limits]` section, except
  `local-service-reply-bytes` (below). A run has no deadline, no byte or entry quota and no
  heap ceiling. Operators limit a run with the operating system's tools (ulimit, cgroups, a
  container).
- `identity = { from = "arg", name = ID }` on a directory, a read file or an input binds the
  opened root to a launcher's check: `ID` is a declared `type = "object"` argument, and the
  launch refuses unless the object it opened (as the plan says, without links) has that
  `DEVICE:INODE`. A launcher such as Grimoire checks a root's place, then passes its identity.
- An optional argument is `required = false` with `default = SOURCE` (a fixed absolute path,
  home or cwd source); when it is absent, its grant is resolved from that source under the same
  `within`. Only path arguments have defaults: a missing descriptor refuses the launch.
- A server takes the `Listener` (`[listen] NAME = "HOST:PORT"`) and accepts its own
  connections in its one sandboxed process, with its other grants beside it. A trap ends the
  service.
- A `Listener` grant can take its loopback address from a declared
  `type = "endpoint"` argument with `[listen] NAME = { from = "arg", name = ARG }`.
  The native launcher requires `127.0.0.1:PORT` or `[::1]:PORT`, with a decimal port
  from 1 through 65535 and no leading zeros.
  On a `main` with no `Console<Write>`, add `ready-stdout = true` to the
  grant: the launcher writes exactly `READY\n` to standard output once the address is
  bound, then closes standard output.
- A `LocalService` goes with a `Listener`. It binds an inherited connected Unix stream,
  for example `[local_service]` with `transactions = "fd:5"`. It is served in the program's
  own process: a round trip on the granted descriptor, with the reply read straight into the
  program's buffer. The program has one exchange for each connection it accepts, and the
  round trip must finish within 20 seconds of the accept.
  `local-service-reply-bytes` in `[limits]` defaults to 16384 and may be set as
  high as 20971520. A failed round trip closes the stream: that exchange and every
  later one fail without sending another request.
- There is no `[sqlite]` section. SQLite is the `@sqlite3` package, C bindings over a
  granted directory ([C bindings](c-bindings.md)).
- Source-only fields (comments, review text, the document's path) are stripped. What remains is
  the plan, embedded as `witchy_launch_plan`: read-only data, tab-separated records, one per
  line, beginning `witchy-launch-plan\t1\tMANIFEST_SHA256` and ending `end`. A development build
  embeds a single NUL there.

The manifest's bytes are build input. The compiler reads them again before publication and
refuses to publish if they changed, leaving the prior executable intact; the manifest is never
the output. `build-session FILE -o OUT --target=macos-arm64 --manifest=PATH` takes
`build REQUEST_ID SOURCE_SHA256 MANIFEST_SHA256`, and a request whose manifest digest is not the
file's is refused with the prior output intact. The resident compiler (`compiler-session`)
takes `build-native ENTRY OUTPUT MANIFEST INPUT_KEY MANIFEST_SHA256`: `INPUT_KEY` is the
`input-key` answer for the entry, checked against the snapshot the build reads and again
before publication, and the manifest digest as above. The plan carries the manifest's digest,
so the executable names the policy it was checked against.

## Launch

A manifest-bound executable has no development flag parser. Startup:

1. Reads the embedded plan with no tolerance (unknown record, field count, missing end) and
   requires the grant kinds it names to equal the compiled entry's.
2. Binds the command line: each argument must be a declared `--NAME VALUE` or `--NAME=VALUE`,
   once, of its declared type (a path of 1 to 4096 bytes; a descriptor number 3 to 1023).
   Anything else, including any development grant flag, refuses the launch. Words after `--`
   are the `Args` words, only when `main` takes `Args`. Every required argument must be
   present. Nothing has been opened yet.
3. Resolves each grant in plan order. Paths are walked one component at a time from a
   directory descriptor (`/`, the captured startup directory, or the home directory) with
   `O_NOFOLLOW_ANY`, so no component is a link. With `within`, the boundary is opened first;
   the walk refuses `..`, must pass through the boundary (or start below it, found by walking
   `..` from the base descriptor), and every directory after it must be on the boundary's
   device. A restricted file must have one link. Home is the account database entry for the
   real user ID (`getpwuid_r`), never `$HOME`. An inherited descriptor is one open before the
   launch opened anything (recorded after step 2), so a descriptor source never names the
   startup directory or a root the launch opened itself. It must be the grant's kind
   (a directory, a regular file, or for input also a FIFO) and read-only for a file or input.
4. Keeps every opened descriptor for the run (directories, files, the exec directory and its
   programs), places input on standard input, and binds secrets through the existing slot
   binder (a secret argument supplies only the descriptor number).
5. Runs the shared startup checks and installs the sandbox (Landlock and seccomp on Linux; on
   macOS a Seatbelt profile built from the grants, when the program has one, see below), then
   enters Witchy code in the same process. No other process is started.

Any refusal exits with status 2 before entry; the kernel closes what was opened.
Diagnostics name the argument and the reason, never a value.

A directory's rights are the type's: a `Dir<Read>` grant has no writable root, the runtime
traps a write operation on a read handle, and an installed sandbox allows writes only under
writable grants.
`data-only` is the existing host policy: plain ASCII names, no dot components, protected names
kept from writes.

## Paths the user names

A command-line tool, such as a search, takes paths among its other words. Only the program can tell
which words are paths, and whoever runs it trusts the program (not its dependencies) with them. So
`main` can take a root that opens whatever path its user names:

```toml
[dirs]
root = { root = { from = "cwd" }, rights = ["Read"], policy = "user-paths" }
```

- The root opens a path as the user's shell would: a relative one from the startup directory,
  through `..`, an absolute one, and through links. What it opens is an ordinary `Dir<Read>` or
  `File<Read>`: below it, links and `..` are refused as everywhere else. So the program applies
  its own precedence, such as "the paths given, else the current directory", in its own code.
- The protected-object and link-count checks still apply to what it opens.
- It is `main`'s one directory grant, a `Dir<Read>`, rooted at the plain startup directory, with
  no `within`, `identity`, lock or aliases.
- `root.confine()` ends it: the root opens nothing more. On Linux the launch's Landlock ruleset
  lets the program read anywhere, and `confine` adds a layer that reads only beneath the
  directories the program then holds (layers only narrow; open descriptors keep their access). A
  layer binds the thread that adds it and the threads it starts later, so `confine` must come
  before the first thread, and returns `Io` after it. On macOS a Seatbelt profile, installed for a
  program with C code or by `seatbelt = true`, allows reading anywhere and cannot be narrowed.
- So a program opens what its user named, calls `confine`, and only then gives work to its
  dependencies, which receive only the handles `main` passes them.

An explicitly unrestricted path argument lets the operator name any directory they can open,
and the reviewed plan says "unrestricted". Embedding the plan binds the policy to the
executable and creates no new OS privilege. Installation and distribution still determine
which executable the user trusts.

## Development builds

A native build without `--manifest` keeps the raw launch flags (`--output`, `--dir=PATH`, ...)
for compiler development and tests. The two cannot be confused: a manifest-bound executable
refuses every flag it did not declare, and a declared argument never has a development flag's
name.

## Secrets beside file grants

A secret's objects are the files its bytes came from: the regular file behind a secret's
descriptor source, and any declared `object` (`DEVICE:INODE`). Beside them a run may hold any
directory grant and a written file. What keeps the secret's bytes out of the guest, and the
guest's bytes out of the secret, is checked on descriptors, never on names. Each operation:

- *Open to read* (a directory's file, a listing's directory, data-only paths): the runtime opens,
  `fstat`s the opened descriptor and compares device and inode with every secret's object
  before a byte is read. A match stops the run.
- *Open to append*: the same, on the descriptor opened `O_APPEND`, before a byte is written.
- *Create only* (`open_new`, `mode = "create"`): the bytes go to a new file made `O_EXCL` in the
  staging directory and published with `RENAME_EXCL`: a file that did not exist is no secret's.
- *Replace* (`open_file` on a writable directory, a written file's `replace`): the bytes go to a
  new file, and a rename moves the name onto it. The secret's inode is never opened for
  writing; at most a name stops naming it.
- *A writable root holding a secret's object* at any depth (so also any directory on the way to
  it) is refused at launch: the runtime walks the root on opened descriptors, into every device
  and through no link, and refuses when it finds one or cannot finish (65536 entries, depth 64).
  A plan names no secret's path (its sources are descriptors and variables), so this is a launch
  check. The exec directory and its programs are kept out of every writable grant the same way
  (identity overlap check).
- *Rename* (either side) and *remove*, in every mode: the runtime walks the tree being moved,
  replaced or dropped on opened descriptors and refuses (`NotGranted`) when any entry is a
  secret's object or a granted program, or the walk cannot finish. This covers a secret moved
  into the root by another process after launch; a rename of a directory holding it is refused.
  They read and write no file's bytes.
- A *racing process* may swap names between any two of the runtime's calls. It changes which
  object an open reaches, never which object is checked: the check is on the descriptor that
  will be read or written. Tested by swapping a key's and a decoy's names while the guest
  appends to and reads the decoy's name: the key's inode is never read or written, and every
  open that reached it stopped the run.
- Names: a replace, rename (either side) or remove whose name is a secret's object when the
  runtime looks at it is refused (`NotGranted`), so the guest cannot drop or replace the
  launcher's key file's name (and choose the key its next run reads). The runtime's I/O state
  is reached by one thread at a time, so only another process can come between that look and
  the change, and a process that can write the directory could replace the key file itself. This protects the
  name; confidentiality does not rest on it.
- *Exec* stays refused beside a secret: a program runs with the user's authority and could
  reach a secret's file by a name, or this process, which no descriptor check follows. Its
  children never get a secret's bytes or a descriptor because none run.

## Not in version 1

- A secret's `object = { from = "arg", name = "..." }`, of an argument of `type = "object"`
  (`DEVICE:INODE`), names the file a launcher read the secret from when it passes the bytes on
  a pipe (`--secret-object=DEVICE:INODE` in a development launch). It only restricts: no file,
  input or directory grant may reach that object during the run.
- `within` is checked once, at launch, on the opened descriptors. It bounds an operator who
  cannot write inside the boundary: one who can may move an outside directory into it first.
  Only an unrestricted path argument may use `..`; a regular file is checked before it is
  opened, so no device node is opened to be refused.
- `within` bounds the root object. Inside a granted directory, the runtime refuses links and
  `..`, and `data-only` also refuses other devices.
- A regular file with more than one link is refused on every native route to a file, in both
  launch modes: a directory's open, replacement, append and rename (as source or target), a
  `File<Read>`, a named or descriptor input, and a regular file on standard input. A second
  name may be a file outside the grant. No grant opts out.
- Linux ARM64 supports native secrets when the compiler is built with the pinned AWS-LC FIPS
  archive. See "Linux: what is done".

## Linux: what is done

Linux ARM64 runs the same plan reader, binder and I/O code as macOS, in one process. Its checks
are in tests/native-linux/manifest-checks.sh and tests/wasm_cli/native_linux.rs.

- **Plan and arguments**: the same Rust reader and binder as macOS; inherited
  descriptors are closed with `close_range` around every kept one.
- **Paths**: every link-free open is `openat2` with `RESOLVE_NO_SYMLINKS |
  RESOLVE_NO_MAGICLINKS`, and with `RESOLVE_BENEATH | RESOLVE_NO_XDEV` for a path relative to a
  granted directory. Stricter than macOS: a mount inside a granted directory is not
  crossed. `renameatx_np` is `renameat2` (`RENAME_NOREPLACE`, `RENAME_EXCHANGE`).
- **Sandbox**, installed in-process before `main`. `no_new_privs` is set and the process made
  non-dumpable before the launch opens any grant, so a setuid or file-capability program
  gains no privilege through Exec. Landlock (ABI 3 at least, 4 for network): every file-system
  right the kernel's ABI handles is handled; a read root is granted `READ_FILE | READ_DIR`, a
  writable root and the staging directory also `WRITE_FILE`, make, remove, `REFER` and
  `TRUNCATE`; a written file's directory gets write, make-file and remove-file rights. TCP bind and connect are handled and connect is granted to
  the planned ports only. Hard-link, program and secret identity checks are the macOS ones, on
  the opened descriptor. Seccomp allows the calls the runtime's own I/O makes, thread creation
  (`clone` with `CLONE_THREAD` only; `clone3` answers `ENOSYS`), `futex`, `set_robust_list`,
  `rseq` and `sched_yield`, and denies the rest with `EPERM`.
- **Exec**: programs start with `posix_spawn`, as on macOS: by their own path, in a session of
  their own, with standard streams only and an empty environment unless the command gives one.
  Every program it starts inherits its Landlock rules and a seccomp filter. The rules add the
  system's programs and the `[exec]` directory, to read and run. The filter allows what any
  program calls, except internet sockets without a network grant and `io_uring`. A Witchy
  program it starts adds its own sandbox inside that one. `[launch] sandbox = false` installs
  neither. A command has the deadline and output limit it asks for, or none; when it
  is stopped, its process group is stopped with it.
- **The Exec builder natively**: `exec.command(name)` (library/wasm-exec.wy,
  docs/wasm-capabilities.md) has the same operations on both systems: input bytes (written to the
  program's standard input through a pipe polled beside its output, so a program that answers
  before reading all of it never blocks the run), a time limit and an output limit for that one
  command, and standard error (a second pipe; output and error both count against the command's
  output limit).
- **Exec variables and working directory**: `Command.env` gives a program any variable, and
  `share_env` this program's own. `Command.cwd` moves a granted `Dir` to the run: the runtime
  duplicates its opened descriptor and the program starts in it. `cwd_path` names any directory.
- **Signing on Linux** uses the AWS-LC FIPS module (aws-lc-fips-sys 0.14.4).
  [`build-aws-lc.sh`](../tests/native-linux/build-aws-lc.sh) builds the pinned
  dependency graph offline with MBX, CMake, a C compiler, Perl, and Go.
  A single build job bounds memory use. The resulting static archive is
  `libaws_lc_fips_0_14_4_crypto.a` (symbols prefixed `aws_lc_fips_0_14_4_`), linked whole into
  the executable; a compiler built with `WITCHY_NATIVE_AWS_LC_ROOT` pointing at its prefix
  admits `secret`, `store` and `object` records on Linux, with the same `sign/witchy-2/ROLE`
  profile and descriptor-only seed rules. Checked in the container: FIPS mode is on, the ACVP
  ML-DSA-65 key-generation vector gives the expected public key, a signature made after the
  sandbox is installed verifies, another role's domain is refused, and the language's
  `Signer` binds only a declared descriptor argument (not an unopened one, not a development
  flag, not a short seed); Exec beside a secret is refused at build.
- **TLS record crypto on Linux** uses the same pinned AWS-LC provider. An executable
  that calls TLS 1.3 AES-GCM initializes the provider's two algorithm selectors
  before confinement. Sealing and opening run under the program's seccomp filter.
  The native CLI test checks both AES-GCM suites, a bad tag, a
  short nonce, unchanged output on refusal, and 48-byte tag comparison.
- **Threads and tasks** use the same [worker contract](parallel.md) as macOS.
  Independent starts and bounded pools use pthreads. Worker completions wake
  the cooperative scheduler. Local and pinned tasks stay on its thread.
  [Movable tasks](cores.md) can resume on another worker after a stack
  switch. Each Linux task has inaccessible guard regions at both ends of
  its stack.
- **Refused without the AWS-LC FIPS build**: secrets (`[secrets]`, a store,
  and object identities of secrets).
