# Native builds

`witchyc build FILE -o EXECUTABLE --target=macos-arm64` uses Cranelift
0.138.1 to emit ARM64 Mach-O and an Apple-linked runtime. Install the
macOS Command Line Tools or Xcode on the build machine. The linked executable
runs with macOS system libraries. On Linux with glibc, `--target=linux-arm64`
and `--target=linux-x86-64` emit ELF with the corresponding Cranelift backend
and link with the system `cc`. The Rust runtime uses Landlock and seccomp.
Build on the host of the selected target, or let `--target=native` select it.
The default build emits Wasm via `witchyc build FILE -o MODULE.wasm`.
Linux uses the same fresh Lean checks and policy pin format, with the RustCrypto
SHA-2 provider for compiler digests.

## Compile and run

From `witchyc/`, with an owned target directory:

```sh
mbx build --release --locked --target-dir "$COMPILER_TARGET"
witchyc="$COMPILER_TARGET/release/witchyc"
work=$(mktemp -d)
cp examples/native-scalar.wy "$work/scalar.wy"

"$witchyc" build "$work/scalar.wy" -o "$work/scalar" --target=native --measure
"$work/scalar" --output

sed 's/value + 1/value + 2/' "$work/scalar.wy" > "$work/edited.wy"
mv "$work/edited.wy" "$work/scalar.wy"
"$witchyc" build "$work/scalar.wy" -o "$work/scalar" --target=native
"$work/scalar" --output
```

The executable prints `42` before the edit and `43` afterward. With a trusted Lean
4.37.0 installation selected by `WITCHY_WASM_LEAN_ROOT`, or with a configured
ready binding, build the existing [Tape example](../tests/fixtures/slices/counted-projection.wy):

```sh
cp tests/fixtures/slices/counted-projection.wy "$work/tape.wy"
"$witchyc" build "$work/tape.wy" -o "$work/tape" --target=native --measure
"$work/tape" --output

cp "$work/tape" "$work/tape.good"
sed 's/invariant used <= 4/invariant used <= 5/' "$work/tape.wy" > "$work/edited.wy"
mv "$work/edited.wy" "$work/tape.wy"
if "$witchyc" build "$work/tape.wy" -o "$work/tape" --target=native; then
    exit 1
fi
cmp "$work/tape.good" "$work/tape"
"$work/tape" --output
```

The valid example prints `7`. The relaxed invariant allows a logical length of
five in a four-cell array, and the build refuses the `nopanic` claim. The
existing executable continues to print `7`. Replacing `ensures true` with
`ensures false` in the original example also produces `W0402` from proof
admission and preserves the old executable.

## Supported operations and trust boundary

Native supports unsigned and signed integer arithmetic, binary64 floating
point, Bool, control flow, ordinary and generic calls, fixed arrays, records,
and sums. It supports shared and unique borrows, slices and sub-slices, and
typed pointer storage and `Allocation<T>`. The internal calling convention carries scalar values in
64-bit registers. Addressable values have a separate memory layout. Unsigned integers
occupy their declared width, Bool occupies one byte, records align each field, and
arrays and allocations use the element's padded size as their stride. Slices carry an
address and a count and use this same stride for indexing and copying. The default
private convention uses caller-owned storage for results larger than two
lanes. Specializations can remove unused fields, pack lanes or use extra
registers on ARM64. A sum normally reserves a word for its tag and
whole-word space for its largest flattened payload. Within that space the selected variant
has its ordinary memory layout, including when borrowed across a call. Native
uses the checker's bounds facts for counted walks and guarded slice reads. It
also uses admitted proofs for individual array indexes, slice reads,
element borrows and writes. A dynamic access in the same function
retains its own check.

A checked result bound can justify a single index in a caller without a
contract. For example, `Ascii.byte` returns the field constrained by
`Ascii`'s sealed invariant. If the caller has checked that a table has
at least 128 entries, it can use that byte to index the table. The
verifier proves the getter's scalar result and a separate obligation at
the specific access. This works across a call boundary. A different
table, a replaced index or an unknown result arm retains its check.

Loan data also reaches Cranelift after inlining. Shared slices of plain
elements can overlap, including through a shared record. Their reads use
the same region. Unique parameter storage and distinct local stack slots
can have independent regions. A pointer and its slice length are separate
arguments, and only the pointer carries provenance. Unknown addresses or
possible changes of allocation ownership disable classification for the
function. Large frames keep the original barriers on stack stores. Region
metadata supplies no extra alignment or permission to speculate loads.
`WITCHY_NATIVE_ALIAS=0` during compilation disables these regions.

Per function, the classifier budgets 4,096 fields for pointer offsets,
16,384 tagged accesses and 65,536 region and block pairs. It distinguishes
up to 16 stack slots. Tracing one address stops at depth 64. The optional
analysis of tagged joins has separate limits of 65,536 input comparisons
for tag sets and 65,536 lane and block pairs for cached tests. Exhausting
the tag budget leaves ordinary unambiguous joins usable.

When considering a small `nopanic` wrapper with complete arithmetic,
array and slice coverage, the inliner counts each direct leaf call's
instructions and logical frame. The group must fit within one quarter of
the ordinary budgets and within the caller's remaining space. The normal
limits on actual inlining still apply.

Private calls share one physical signature per specialization. The compiler
omits unused parameters and can carry only the live fields of a plain
scalar record. It reconstructs immutable unsigned integer and Bool
literals when all incoming calls agree. It propagates agreement through recursive forwarding. Conflicting
literals and computed values keep the original parameter when used.
A task entry takes its input from the task adapter, so a literal at a
spawn site cannot establish agreement. Caller evaluation order, result
storage, logical frame limits, and grant checks are independent of these
choices. Descriptor values are never inferred from their types.

An expanded callee can have a short return and a long alternative.
The native compiler can keep the guard and short arm in the caller and
enter a private continuation on the other edge. This path can carry up
to three scalar words already read by the guard. The continuation starts
on the selected edge, with the original argument order and the values
observed before any mutation. The compiler charges the original logical
frame. It declines a shortcut that reads a descriptor just to return a
constant on equality with a single literal. A private owned sum can use
a tag-only result when every caller immediately matches it and every arm
with a payload traps before doing any work. Recovery, cleanup, forwarding
and task entry all preclude this shortcut.

Loop promotion can carry up to three fields of an exclusive record,
including a direct allocation handle for plain elements. A refill edge
reloads the state it could have changed. Deferring a scalar store requires
an unconditional initial store, complete alias classification and a
known value on every path to an observer. The current value is written
before calls and returns and on the failing edge of each conditional
trap. Stores of ownership handles stay in place.

An initialized element with a tag can have its data loads delayed until
the branch that consumes them. Moving a load past an update to the owner
requires a distinct field of the owning record. Other stores, calls and
ordered operations stop the motion. A small function that takes a record
by value and passes its fields on can forward private copies even when
each field is read once. The compiler requires a straight-line handoff
with no loads after the first call. If a consuming traversal becomes a
finite walk over accessible cells with no observable body, the final
cursor is the greater of the start and limit for an ascending walk
and the lesser for a descending walk. Each path back to the header must
take one step toward the limit and preserve all other carried values.
A strict unsigned comparison makes that step safe. For an ascending
walk starting at zero on every entry, the final cursor is the limit. This can also discharge a completion check. The allocation
releases and any observable destructors remain. A possible exit, trap,
observable write, call or divergent inner loop keeps the traversal.

For a private shared table, the compiler can combine the upper bound on
all values written to a row with the minimum proven extent of a second
table. It ties each fact to a particular load, field offset and shared
argument. Every reaching producer must support the fact. An unknown
caller, mutable access to the descriptor or a possible owner exchange
can invalidate it. The initial access still requires its own bounds check.

For diagnosis, `WITCHY_NATIVE_OPT_DISABLE` accepts the comma-separated
names `resume`, `traptags`, `descriptors`, `publish`, `payloads`,
`traversals`, `widepairs` and `linkedtables`. The per-instance report
includes the inlining decisions, deferred stores and refreshes, moved
loads, removed traversals and the number of linked fields and elements.

Set `WITCHY_NATIVE_ARGUMENTS=off` during compilation to compare the original
private signatures. Use `WITCHY_NATIVE_INLINING=off` to inspect calls in
isolation. Wasm keeps its full parameter list and suspension frames.

Native and WebAssembly use the same source graph and policy gate, checker for ownership
and borrowing, suspension checker, instance selection, and proof admission.
The native build reuses the existing Wasm-plan trap analysis to validate
`nopanic`, so a program making that promise must also fit the trap analyzer's
current Wasm planning limits. The compiler compares the source and policy again
before atomically publishing the executable. A refusal or linker failure
preserves the old output.

A build with `--manifest=GRANTS.toml` embeds a checked launch plan instead, and the
executable reads only the arguments that plan declares ([manifest-bound
executables](native-trusted-executables.md)): `./hello` prints with no flag. The flags below
are the development launch, for builds without a manifest.

The native runtime grants `Console<Write>` through `--output` and
`Allocator` through `--allocator`. A declared grant must be explicitly
enabled when launching the executable. The console supports decimal integer
lines, bytes, and low-byte-first words. On macOS, a declared `Console<Read>`
requires `--input-stdin` (also `--input`) or `--input=PATH`. A named path
must be a regular file reached without symlinks. The program reads through
a read-only stdin descriptor
(or a terminal reopened for reading). `next_byte`, `next_run` and
`next_bytes` share a single cursor. Other inherited input descriptors
are closed before entry. A declared `Clock`
requires `--clock` and exposes wall-clock milliseconds since the Unix epoch
through `now_ms`. A declared `Rand` requires `--rand` and supplies
`next_u64` using macOS system randomness. Clock timers participate in native network polling.
A declared `Args` requires `--args=COUNT:BYTES`, with launch words supplied
as repeated `--arg=WORD` flags. The launcher checks UTF-8 and both ceilings
before entry. Other launch flags stay outside the capability.
A declared `Env` requires one or more `--env=NAME[=VALUE]` bindings.
Without an explicit value, startup reads the named variable from the parent
environment. The guest's `Env` can only look up the named bindings.
Grantable capability fields use `--grant=Type.field=VALUE`. The launcher
rejects malformed and duplicate bindings. Constructing the entry capability
requires a binding for each field.

A native program is one process. Every I/O operation (`Dir`, `File`, the
console, standard input, `Net`, `Listener`, `LocalService`, `Exec`) is a
direct call into the runtime's I/O state, which calls the kernel. No helper
process runs beside the program. A run has no deadline and no byte, entry or
heap budget; operators limit a run with the operating system's tools. See
"A native program is one process that calls the kernel itself" in
[decisions](decisions.md).

### Reading an array through a call

For a [fixed array read](wasm-index.md#fixed-arrays-and-evaluation-order),
fields and indices that cannot write or call can be resolved first.
Before evaluating the first remaining index, copy the selected array's
storage cells into a frame slot. The read, including any subsequent
indices, uses the saved cells. A nested index can require another
slot. Return each slot to the pool for its type after loading the value
or copying the selected record into the result. The ordinary 64 KiB
frame limit applies. Constant tables are immutable.

A borrow, assignment or exchange keeps its destination address.
See [the original order case](../tests/fixtures/arithmetic/array-index-order.wy),
[large records](../tests/fixtures/arithmetic/array-index-record.wy)
and [packed bytes](../tests/fixtures/arithmetic/array-index-packed.wy).

### Endpoint-scoped networking

The [Redis example](../examples/redis/README.md) uses a shared `Net` and owned
`Socket`. Native launch accepts up to 16 comma-separated endpoints with
`--net=HOST:PORT,...` when `main` declares `Net`. The launcher resolves each
endpoint to at most eight numeric answers before installing the sandbox.
A dial selects one granted endpoint. `Net.only` narrows that choice.
Linux also restricts TCP connect to the granted ports through Landlock.

For a declared `Listener`, `--listen=IP:PORT` binds a numeric IPv4 or IPv6
address at startup. Port zero selects an available port. Accepted sockets
report the bound port. Blocking accept waits up to five seconds.
`try_accept` returns `WouldBlock` if no connection is ready.

Native socket storage grows on demand across both grants. Up to 1,048,576
socket slots are representable. Available memory and the process descriptor
limit usually bind much earlier. Closing a socket invalidates its generation.
A group owns each socket from `add` to `take` or group close. There are 64
group handles per process. A vacant group slot reads as closed. A new member
can reuse that slot, so update the corresponding wait entry after `add`.

Use [suspending I/O](parallel.md#native-event-io) for a task. Native TCP
sockets stay nonblocking, including those returned by `connect` and
`accept_blocking`. Synchronous methods wait on the calling thread.

Native `File<Read>` uses an explicit `--file=PATH` startup grant on macOS.
Startup opens a regular file, rejecting symlinks in any path component, and
keeps the descriptor. The program reads it through an 8 KiB read-ahead
buffer, with no size cap. Closing the capability closes the descriptor.

Native `File<Write>` uses `--write-file=PATH` on macOS. Writes stream
through an 8 KiB buffer to a staged temporary file, with no size cap.
Closing fsyncs the staged file and renames it into place, relative to the
destination directory's descriptor. Abandoning the handle discards its
contents. Existing nonregular targets are refused.

macOS `Dir<Read>` accepts a single `--dir=PATH` grant. The runtime
holds the root descriptor and opens regular files relative to it.
It rejects absolute paths, dot components, traversal and symlinks.
It refuses a regular file with more than one link (status `InvalidPath`), for reads,
replacement, append and either side of a rename, as `--file` and `--input` do: a hard
link planted in a granted directory may name a file outside it.
Opened files support byte and bulk reads and can be closed independently.
Child directories can be opened and closed independently. Listings are sorted and grow as needed. A separate `--write-dir=PATH` grant supports rooted directory creation, writable child directories, buffered file replacement, exclusive creation, append, removal and rename.

A combined `Dir` uses `--dir=PATH --dir-rights=read,write`. Both rights
are backed by the same opened directory, and a combined child keeps
both rights when opened through the full capability.

Keep monotonic time distinct from the wall-clock observation exposed by Clock.now_ms. Capability reports
should identify requirements, launcher-supplied grants, effective authority,
and startup refusals.

An `Allocation<T>` or `Box<T>` owns a pointer to its payload. Code
allocates only through the `Allocator` capability it was given. The native
`Allocator` is backed by the system `malloc`, and refuses a request when
`malloc` fails. Its heap counters are atomics; there is no heap byte
ceiling and no custom heap. Ordinary builds emit
proved storage operations as pointer accesses. Diagnostic checked builds track
live extents and initialized ranges by payload address.

A `Vec<T>` stores a pointer, length and capacity. The length describes the
initialized prefix, and replacement exchanges an element in place. `String`
uses the same allocation through its byte vector. See [pointer memory](pointer-memory.md)
for the supported layouts and proof obligations.

The native emitter, linker, and runtime are trusted for code and layout
correctness. Native artifact integrity depends on the compiler, linker, OS
and distribution path. Wasmtime independently validates Wasm and enforces
linear-memory confinement, fuel, deadlines, and output limits.

On both native targets, tasks keep their frames on a separate guarded stack.
Spawn copies the flattened task input, and a compiler-generated entry
adapter passes it to the selected Witchy function. A step normally runs on
the calling thread. [`Cores`](cores.md) can lend a movable task to a team.
A worker may requeue a paused task on the same ticket when the next
resume word is already known. Queue release and acquisition transfer
exclusive access to the packet and stack. The scheduler collects the
ticket under the registry mutex before reading or closing the stack.
Each table slot is claimed atomically and carries a generation. A failed
allocation gives back the claim. Close releases a finished task before
publishing the slot as free. Native stacks have a 64 KiB minimum and a
1 MiB maximum. The process has 16,384 task slots and 16,384 timers.
Each scheduler admits up to 4,096 tasks. On Linux, the guest seccomp filter permits an
allocator-enabled program to remove access with `mprotect(PROT_NONE)` for these
guards. Adding access with `mprotect` is denied.

[Threads and parallel work](parallel.md) use pthreads with an 8 MiB
stack. `Thread.try_start` distinguishes independent launch from refusal.
`Thread.spawn` may run inline. Inline workers save and clear the current
task on entry, restore it on return and keep the caller's stack bounds.
On Wasm, `Thread.spawn` and scoped work run inline. A strict start or
offload submission returns its uncalled closure.

`import parallel` provides blocking scoped teams and task-aware offload.
Both use [the native pool](../runtime/native/workers.rs). A pooled handle
is an odd generation value. A dedicated handle is an aligned pointer.
The sealed library owns the pairing of a raw handle with its result type.
The generated adapter loads the selected physical parameters before
writing the return value into the same transfer buffer. It supports
packed two-lane parameters and results. The runtime checks result size,
and collection frees the buffer after publication.

The [runtime lock](../runtime/native/threads.rs) protects shared tables
once threading begins. The socket, poll and timer tables share a dedicated
network lock. Each standard stream has a separate lock.
`Console.share` keeps individual writes whole. `Dir.try_clone` provides
another directory handle. The table holds 255 directories and files at
once across all threads. File reads and selected directory calls can release
the runtime lock while using reserved resources. Each socket transfer
reserves its descriptor and buffer before dropping the network lock.
The pool has a separate mutex for admission and completion.

Native qualification compiled and ran all 25 successful fixtures under
`tests/fixtures/tasks` with expected output, including nested tasks,
cancellation, borrowed locals, floating-point values across a pause and
wide task frames. Both runtime refusal fixtures trapped. The network
timeout fixture also ran natively: the clock task won and the blocked
socket task handled cancellation.

Native `--data-only` applies the path and listing name rules to read-only,
write-only and combined `--dir=PATH` grants. Writable grants exclude
protected names and stage file writes in a private `.witchy-staging`
directory at the grant root. Native and Wasmtime hosts share the staging
lock and clean up abandoned temporary files before use. Native data-only
rename validates both paths and refuses directory trees containing protected
names, links, or entries on another device. The tree scan is bounded and
assumes the granted data root is not concurrently modified by an unrestricted writer.

A native server takes the `Listener` and accepts its own connections in its
one sandboxed process. The runtime binds the address before `main` and
performs each accept, and each accepted `Socket` is a descriptor the program
holds. A trap ends the service.

With `--output --stream-output --plain-output`, native output prefixes every
line with `| ` and escapes bytes outside printable ASCII other than tabs and
newlines. Wasmtime preserves safe Unicode and marks only host-like lines.

Native launches accept explicit `--unmetered` for manifests that select
unmetered execution. Numeric instruction fuel remains a Wasmtime feature and
is outside native parity scope; a native launch refuses `--fuel`.

Public SHA-256, SHA-384 and SHA-512 use macOS CommonCrypto by default. A compiler
built with `WITCHY_NATIVE_AWS_LC_ROOT=/absolute/install` uses AWS-LC for
these digests and the `Rand` capability, and supports public ML-DSA-65 and ML-DSA-87 verification. The
`witchy-2` profile uses ML-DSA-65. It requires the matching prefixed AWS-LC
headers under `include` and `libaws_lc_fips_0_14_4_crypto.dylib` under
`lib`. AWS-LC 4.2.0 rejects a static FIPS build on macOS.

On macOS ARM64, the pinned AWS-LC provider also supplies the AES-GCM
record operations and the 48-byte constant-time tag check. The Witchy
`tls_record` module owns per-direction sequence numbers and performs
TLS record framing on both macOS ARM64 and Wasmtime.

`import key_agreement` uses the same provider for ephemeral P-384
agreement. Generating a key requires `Rand`. The runtime holds up to
16 unfinished keys per process. An application can publish a
key share, then consume the opaque key by finishing agreement or
closing it. A rejected peer point leaves the shared-secret output
intact.

The [HTTPS client example](wasm-tls.md#run-the-client-example) verifies
the certificate path with explicit roots, DNS identity and clock time.
It shares the bounded certificate verification policy with Wasmtime
and uses the same TLS 1.3 and HTTP/1.1 Witchy source.

Use an operator-controlled installation directory that is also present on
the deployment machine. Native binaries that use the provider record that
absolute library directory as their runtime search path. The build does
not provision or validate the installation's provenance. The provider
must report FIPS mode before a crypto operation proceeds. This carries no
FIPS module validation claim for the deployed executable.

The native compiler and sandbox ran the shared ML-DSA-65 fixture with
this configuration. The expected vector and role verified, and the
altered and truncated cases matched the shared refusal output.

With AWS-LC enabled, native `Signer` binds a 32-byte seed from
`--secret-slot=PARAM:sign/witchy-2/ROLE:fd:N` before entering the sandbox.
The compiler emits the checked parameter names, and the runtime refuses
missing, duplicate or unknown bindings. The seed is cleansed after key
construction. The handle can export the public key and sign messages
beginning with the granted role's NUL-terminated domain. Native signing
admits descriptor sources only. Beside any `--dir` or `--write-file`, the runtime
compares every file it opens to read or to append with the secrets' objects on the opened
descriptor, before a byte moves, and stops the run on a match; replaces and creates write
new files, and a replace, rename or remove of a name that is a secret's object is refused
(docs/native-trusted-executables.md, "Secrets beside file grants").
`--secret-object=DEVICE:INODE` adds the identity of a file a
launcher read a secret from, which no grant may then reach. A `File<Read>` or `Console<Read>` beside a
secret is allowed when its opened object (device and inode, so names and hard
links do not matter) is no descriptor source of a bound secret. The runtime
checks this before entry. A launcher that reads a key file and passes it on a
pipe must not also grant that file, since the runtime sees only the pipe.

Fixed `Secret<Reveal>` parameters can bind descriptor sources with
`--secret-slot=PARAM:reveal-bytes:fd:N`. Reveal slots and signers share the
source identity checks. The same directory, file
and console input rules apply.

Fixed `Secret<Seal>` parameters can bind a descriptor with
`--secret-slot=PARAM:seal:fd:N`. The native runtime keeps an AWS-LC
HMAC-SHA-256 context per slot and resets its message state after each tag.

Reveal and seal slots also accept `env:VARIABLE`. The launcher consumes
the variable, and refuses a matching `Env` grant regardless of flag order.
Signer seeds remain descriptor-only.

Native `SecretStore` supports named reveal-and-seal and seal-only grants,
using environment, explicit descriptor, or inline sources. Each successful
lookup has independent HMAC state. The store admits up to 64 bound names and
128 successful lookups per run.

Native `Exec` uses `--exec=DIR`, with the Wasmtime host as the reference. It is the authority to
run arbitrary code as the user ([what a command can ask for](wasm-capabilities.md)). At launch
the runtime opens the directory that plain names are in. A run starts a program by its path with
`posix_spawn`, on both macOS and Linux: arguments as given, an empty environment unless the
command gives or shares one, `/dev/null` as input unless the command gives bytes or shares this
program's, its output and error output captured unless they are shared, no other descriptor than
the ones passed, and a session and process group of its own. It runs in the caller's directory
unless the command names one. A program granted `Exec` installs no OS sandbox, since every
program it starts would inherit it (and macOS refuses a second Seatbelt profile). A Witchy
program it starts installs its own. A command has the deadline and output limit it asks for, or
none, as a timeout on a spawned process would. When it is stopped, its process group is stopped
with it.

Native Linux currently implements a smaller subset.

### Repeated native builds

Use the normal release command, for example
`witchyc build app.wy -o app --target=native --profile=release --measure`.
The CLI can keep a compiler running between invocations on macOS ARM64
and GNU Linux ARM64 and x86-64. The default avoids paying for a second
compiler process on a fresh build or a tiny input.

| `WITCHY_COMPILER_WORKER` | Behavior |
|---|---|
| unset or `auto` | Try a worker when the output exists and the combined source is at least 1 KiB. The first such build warms the worker. |
| `on` | Also try it for a fresh output or a smaller program. |
| `off` | Compile in the invoking process. |

Debug builds, `WITCHY_NATIVE_*` options, `WITCHY_DEBUG_*`, loan timings,
source bundles over 512 KiB and bundles with more than 64 modules use
the local path. Workers are optional. A busy slot, an unavailable proof,
a diagnostic, a broken connection or a message over the limit also sends
the build to the ordinary local compiler. Requests and replies carrying
source, module or proof data are limited to 2 MiB each. The object reply
is limited to 8 MiB. Wasm and library API calls do not start a worker.

The invoking process reads the input, policy and launch manifest.
The worker receives their contents and module boundaries over a private
Unix socket. It can prepare an object. The client checks resolved imports
and trusted library dependencies against the files it read. It checks
policy pins and the worker checks the program's capability uses. For each
selected obligation, the client requires a current acceptance for the
configured proof binding and checks refusals first. Missing evidence goes
through the ordinary proof checker. The client alone links, rechecks
the proof session and input snapshots and publishes by atomic replacement.
A refused build preserves the previous output. A worker cannot publish
after its caller has exited.

Each user has two worker slots for different compiler images. The CLI
checks the peer user and executable and compares the build ID, file
identity, length and modification and status-change times. Replacing the
compiler selects a new worker or falls back locally. A worker inherits
a private connection and null outputs, starts with an empty environment
and exits after 30 seconds of inactivity. A worker whose process high
water mark reaches 160 MiB retires after the current request. This limits
retained memory. A single compilation can use more. Worker state lives in
memory. The local socket and locks live in a private directory in the
system temporary directory. The worker is part of the same user's trusted
compiler. Only use it within a trusted user account.

The most recent byte-identical request without a policy or launch
manifest can reuse an entire object up to 1 MiB. Its import and proof
questions must still pass for the current caller. In `--measure`,
`worker_pid` identifies the worker that supplied the object (zero for
local compilation), and `reused_object` identifies a whole-object hit.
`reused_bodies` counts checked function bodies and `reused_functions`
counts specialized functions that skipped Cranelift compilation. These
counts can differ because a checked function can have zero or many
specializations and an inlined callee can change its caller's code.

From `witchyc/`, run `python3 scripts/test-native-worker.py target/release/witchyc`
on a supported host with a free worker slot. The check builds through
separate CLI processes, edits an imported function and compares output
with local compilation. It also checks refusals, debug builds and opt-out.
Add `--proofs` with `WITCHY_WASM_READY_BINDING` configured to exercise
proof removal and refusal against a temporary journal. The test uses a
private compiler copy and leaves its worker to exit on the idle timer.

### Explicit sessions and incremental compilation

`witchyc build-session FILE -o EXECUTABLE --target=native` accepts the
same `build REQUEST_ID SOURCE_SHA256` requests as the Wasm build session.
It retains the configured proof checker and responds with
`witchy.native-build.v1` measurement records. A manifest-bound
`compiler-session` also retains incremental native compiler data on
its build thread. It opens a fresh proof session and resolves linker
settings for each request. Neither explicit session needs the automatic
worker. Every build checks the current source and requested identities.

A native session can reuse parsed imports when the observed tokens,
source locations, target, module boundaries and whole-program parser
inputs agree. A change confined to the entry body can reuse the resolved
declarations when the signature and all other inputs to declaration
checking match. Other edits resolve headers again. The checker can keep
imports and the prefix preceding the edited declarations only if their
inputs and the resolved environment agree. It learns one edited interval,
including up to 16 unchanged runs between edits. When two helpers in
one module before `main` change on alternating builds, the checker can
learn one interval spanning both. It checks the two endpoints and can
reuse the functions in between. When the program infers constant types,
all those initializers must precede the interval. A matching prefix
restores their checked result types. Static evaluation still validates
the current inputs. A run must preserve the shared type table and
assertion labels. Reusing any suffix requires the
same declarations, function numbering, types and labels at its entry.
Cross-function validation, proof selection and specialization still run on
edited builds. The session drops the parser and body checkpoints for source
bundles over 512 KiB.

For a build with at least 16 specialized functions, the compiler can
send independent cache misses to at most two Cranelift workers. It keeps
the workers for subsequent edits in the same session. Only the lowering
thread writes to the object module. It publishes both hits and newly
compiled functions in the original order with current relocations.
At most six functions are in flight. An unusually large body drains the
queue and compiles on the lowering thread. Small builds and single-core
hosts use the serial path. The reported code generation time includes
waiting for pending work and measures elapsed time on the build thread.

The proof session can retain up to 1,024 derived cache keys within
a 512 KiB statement and script budget. Every request still checks the
current proof binding, journals, refusals and required inventory.
The machine code cache saves up to 256 functions from the previous
generation, with a combined budget of 32,768 instructions, blocks, values
and constant bytes. Saved argument lists, machine code and relocations
share a separate 1 MiB limit. Reuse requires equality of the complete
Cranelift function input, including its signature and external references.
The compiler resolves relocations in the new module.

### Native linking

On macOS ARM64 the compiler build asks Apple Clang to link the plain
runtime with reserved space for application text, constants and zero-fill.
When the host, selected toolchain, SDK and program fit, `witchyc` places the
live application functions and checked launch data into a copy of one of
these images. It resolves branches and addresses, updates function starts,
local symbols and the UUID, and regenerates the ad hoc signature. This path
works for both individual builds and sessions. It can increase executable
size because unused space and some additional runtime functions remain in
the file. `--measure` and session replies report `prelinked` and `link_ns`.
Set `WITCHY_NATIVE_PRELINK=0` to compare with the system linker.

If no image fits, a relocation or toolchain setting is unsupported, or
the build needs foreign C, a separate crypto provider or sanitizers,
the ordinary link path remains available. For a plain macOS link on that
path, a session asks Clang to show its invocation of `ld`. Later plain
links can use that command directly when the trace names one unambiguous
linker in the selected toolchain. Restart the session after changing the
toolchain. All paths use private staging and check the source, proof
session and launch inputs before publication.

Use `scripts/bench-native-go.py "$WITCHYC" --session` to include the warm
session in the scalar edit comparison. The benchmark checks the output of
each edit and compares both Witchy executables byte for byte.

A macOS session smoke check with the fresh Lean checker built two revisions
of a function with a verified return-value contract. Each build reported
one Lean invocation, and the executables printed `41` and `42`. A third
revision with a matching source digest and a false contract was refused
with W0402, leaving the second executable byte-identical. This checks
fresh proof admission in the resident compiler process.

The same three-request check with a configured `body-interface-v2` binding
also admitted the two valid edits and refused the false claim. The first
request reported two SDK installation snapshots (1.94 s combined); the
second reported zero. Each valid request checked one goal, so this
demonstrates reuse of the validated SDK generation while still checking the
changed proof. The refused request left the previous executable intact.

### Boxes and raw pointers

Native `Box<T>` owns a non-null pointer to its payload. `Option<Box<T>>` uses
zero for the empty variant. Raw pointers carry an address, and recovering a
reference requires a live loan and proof of allocation identity.

`memory.ptr_address` returns the address as a `U64`, with zero for null. Wasm
zero-extends a linear-memory address. Native targets return the full machine
address. See the [pointer memory contract](pointer-memory.md).

## Native startup sandbox

Both native targets install their sandbox before entering Witchy code. They
use the capability set from the checked `main` signature and the caller's
explicit launch flags. Missing required flags or failed sandbox setup prevent
entry. The OS loader and native runtime startup are trusted.

### Linux ARM64

```sh
mbx build --release --locked --target-dir "$COMPILER_TARGET"
witchyc="$COMPILER_TARGET/release/witchyc"
"$witchyc" build examples/native-scalar.wy -o ./scalar --target=linux-arm64
./scalar --output
```

- Landlock ABI 3 or newer (4 for network grants) denies new filesystem access
  covered by its rights. The ruleset allows only the granted roots and files,
  held as descriptors opened at launch, and TCP connect to the granted ports.
- Seccomp allows the calls the runtime makes for its own file and network I/O,
  and process exit. `Console<Write>` adds writes to inherited stdout.
  `Allocator` adds heap growth, unmapping, and private anonymous read-write
  mappings, and removing memory access for task stack guards. `clone` is
  allowed only with `CLONE_THREAD`, so a program can start threads but not
  processes; `clone3` answers `ENOSYS`. Executable mappings are denied. A
  program granted `Exec` installs neither Landlock nor seccomp, since every
  program it starts would inherit them.
  Inherited descriptors above stderr and stdin are closed before Witchy starts.
  Stderr is used for startup diagnostics. The caller chooses the stdout sink.

The Linux kernel must enable Landlock and seccomp and any outer sandbox must
allow their installation. The dynamic loader and runtime initialization are
trusted startup code. Launch with trusted libraries and loader settings. This
policy limits OS operations. CPU time and output size need separate resource
limits. See the kernel documentation for [Landlock](https://docs.kernel.org/userspace-api/landlock.html)
and [seccomp](https://docs.kernel.org/userspace-api/seccomp_filter.html).

### macOS ARM64

A program with a package's C code installs a deny-by-default Seatbelt profile in
process, built from the grants. Checked Witchy code reaches only what its
capabilities name, so a program without C code or `Exec` installs none by default:
the profile takes milliseconds of each launch. `[launch] seatbelt = true` or `false`
in the manifest chooses for either kind. A build without a manifest takes the default.
The stream checks and descriptor cleanup below apply to every program.

The profile allows the granted roots and files (paths taken
from the held descriptors), outbound connections when `Net` is granted (the
endpoint list is checked in-process at connect), and binding when `Listener` is
granted. Everything else is denied. A program granted `Exec` may also start
others, which inherit the profile: it reads and runs the system's programs and
those in the grant's directory, and lists the startup directory, which
`getcwd` opens. macOS refuses a second profile, so a Witchy program that
installs its own does not start under one. `[launch] sandbox = false` in the
parent's manifest installs none.
The runtime closes inherited descriptors, retaining only stdout for a granted
`Console<Write>` and the descriptors it opened for grants. It accepts a write-only sink, or reopens a read-write
terminal for writing and verifies that it is the same terminal. For a duplex
redirection, use a write-only pipe such as `./scalar --output | cat`.

This uses the deprecated standalone custom-profile interface, tested on macOS
27.2.1 with SDK 27.0. If a wanted profile or the descriptor cleanup fails,
startup refuses execution. Apple's entitlement-based App Sandbox has different
defaults. Seatbelt controls resources through its own policy hooks. Darwin
memory allocation is available to the trusted runtime, with Witchy's checked
grant controlling the language's allocation operations. [Apple App Sandbox](https://developer.apple.com/documentation/security/app-sandbox).

### Tightening after setup

Linux can add restrictive Landlock layers and seccomp filters to an existing
policy. A future source-level `lockdown` can use an explicit handoff to a
continuation whose checked capabilities describe its upper bound, with actual
retained handles supplied by the trusted runtime. Deferring the final profile
would still install a bounded setup profile at startup. Setup could read an
explicitly granted config file, close its handle, and enter the continuation
with the parsed configuration and console output.

A type describes operations, while a launch grant identifies resources such as
paths and descriptors. Reapplying Landlock leaves open file descriptors usable
for existing access, so the transition must close relinquished handles and
exclude live borrows or copies. The policy also has to allow cleanup of retained
values. For example, a buffer may need to free its storage after setup completes.
The setup profile would permit installing the final layer, which can revoke
that permission. A threaded program has to enforce the transition across
the participating threads. The current runtime installs the startup policy
before `main`, before a second thread can exist. The typed handoff is future
work.
[Landlock kernel API](https://docs.kernel.org/userspace-api/landlock.html),
[seccomp kernel API](https://docs.kernel.org/userspace-api/seccomp_filter.html).

The macOS probe could install a setup profile but a later call with a different
profile returned `EPERM`, so macOS has no in-process tightening after setup.

## Timing and test commands

```sh
python3 benchmarks/run.py --compiler "$witchyc" --target macos-arm64 --runs 5
python3 scripts/bench-native-go.py "$witchyc" --samples 9 > "$work/native-go.json"
mbx test --profile suite --locked --offline --target-dir "$COMPILER_TARGET"
```

The [application runner](benchmarks.md) checks stdout byte for byte and
reports median elapsed times excluding each Witchy launch's sandbox setup.
Its `--include-sandbox` option restores full launch-through-exit timing.

The native executable accepts `--measure-sandbox` once on programs with
output authority. It requires the usual output grant and runs the same
confinement checks. The launcher times `witchy_confine` with a monotonic
clock after binding grants and before entering the program. This includes
stream checks, policy installation and descriptor cleanup. After flushing
program output it appends `witchy sandbox ns <N>\n` to stdout, where N
is a decimal nanosecond count. The harness removes only that final record
before comparing the bytes, including for binary output. Normal launches
omit the timer and record.

The scalar build benchmark measures from process invocation to executable publication and
times launch through exit separately. Clean samples remove both output files,
use a fresh Go build cache per sample, and retain warmed OS caches. Warm edits
start with one primed Go build cache and use a distinct edit to the called leaf
per sample. The script checks exact stdout for every executable. Both builds
use ordinary one-shot commands. Witchy runs source checking and any required
proof work per invocation. The scalar sample has zero Lean calls. Native
currently recompiles every selected instance on each build. `--measure`
reports nanoseconds for each phase and the actual instance and Lean counts.

For byte-processing loops, record retired instructions per input byte alongside
elapsed time for the same phase. The [string benchmark](../benchmarks/witchy/str.wy)
prints its byte length after construction and its checksum after scanning. Sample
the process instruction counter and clock at those two print calls, then divide
the instruction delta by the printed length. At `3b0b5421` on Apple M4, the checksum
retired 115.4 instructions per byte and took about 47 ms for 10 million bytes.
Counting the successful path in disassembly, including library and runtime calls,
gives 115 instructions per byte, down from 142.

### First measurement

Apple M4, macOS 27.2.1, release Witchy built with Rust 1.100.0 and MBX 1.29.1,
Cranelift 0.136.3, Apple clang 21.0.0 and ld 27037.1, and Go 1.27.3. Nine
paired samples in each mode, alternate order. Times are milliseconds, median
with min–max in parentheses.

| Build mode | Witchy build | Go build | Witchy launch through exit | Go launch through exit |
| --- | ---: | ---: | ---: | ---: |
| Clean | 56.5 (54.3–59.6) | 2035.3 (1990.7–2198.3) | 5.6 (5.4–6.7) | 11.8 (11.1–12.7) |
| Warm leaf edit | 70.8 (55.1–77.8) | 161.1 (143.5–203.8) | 127.2 (5.9–181.9) | 259.8 (247.5–301.2) |

The clean Go build includes rebuilding its standard-library dependencies. Both
outputs matched for all 18 pairs. The warm build compiled two Witchy functions
per edit. Its median phases were 0.83 ms across source read, parse, checks, VC
generation and instance planning, 0.003 ms in proof admission, 0.26 ms across
CLIF lowering and Cranelift codegen, 0.36 ms writing the objects, 55.56 ms from
linker invocation through exit, and 0.37 ms for final recheck and publication.
Wall time also includes compiler process startup and time outside the measured
phases. Repeated launches use the clean sample's identical source, while warm
edits launch different executables. The launch column includes macOS process
startup and the single printed result.

The successful Tape build compiled five functions and used one fresh Lean
invocation. Its proof phase took 5.32 s, including 4.42 s for the two trusted
Lean installation hashes and 0.89 s from Lean spawn through exit. Its link
took 47.7 ms. The nearest opportunities are reducing Apple linker driver
overhead for small scalar builds and amortizing SDK validation through the
existing trusted proof session for proof-bearing edits. Caching unchanged
functions would save only a fraction of a millisecond on the measured scalar
program.

Embedding the fixed runtime object in the compiler reduced median link-stage
time from 80.7 to 50.3 ms in a separate nine-pair scalar run. The compiler
test suite, with its Rust test binaries already built, took 2.78–2.95 s over
three complete runs through MBX's `suite` profile. Each run passed 447 tests
with one existing ignored test. Fresh Lean and Wasmtime demonstrations were
measured separately.

Two environment variables help when measuring native code. `WITCHY_NATIVE_NAMES=1` at build
time names each function's symbol `witchy_function_N_Name` (for `sample`, `otool -tv -p`);
without it symbols are numbered only. `WITCHY_COUNT_ALLOCATIONS=1` at run time makes the
runtime print `allocations: N` on standard output when the program returns: how many
allocations it asked for.

## Allocation values and the three builds

A native `Allocation<T>` stores a direct pointer. A proved element access computes its address from that pointer and the element stride. The default build emits the load or store directly. Checked and observed builds track allocation bounds and initialization in separate instrumentation and compare the independently computed address.

[Fallible growth](wasm-proof-memory.md#fallible-growth) normally uses the
system `realloc` on a nonempty allocation. On macOS, repeated in-place
doublings can leave large blocks cached at sizes the next batch cannot
reuse. When an old payload above 2 MiB grows past its next power-of-two
boundary, the runtime requests fresh storage, transfers only the live
prefix and frees the old block. An exact power of two belongs to the
smaller range. This policy affects physical storage only.

`WITCHY_COUNT_ALLOCATIONS` counts each nonzero growth request once.
`WITCHY_REPORT_LIVE` and `WITCHY_REPORT_PEAK` track requested payload
bytes. A successful `realloc` adds only the increase. The fresh storage
path charges both blocks until the old one is freed. Measure resident
memory separately to see pages retained by the system allocator.

## Full native qualification on macOS ARM64

From `witchyc/`, build with `mbx build --release --offline --target-dir
/absolute/owned-target` and set `WITCHYC` to that target’s `release/witchyc`.
Set `WITCHY_WASM_READY_BINDING` to the [selected proof checker binding](wasm-production-build.md). For a
cold and warm comparison, start with an empty directory and keep it
for the second invocation. Use a directory created for this purpose,
owned by the account running the compiler.

```zsh
qualification_cache=$(mktemp -d)
fixtures=("${(@f)$(find tests/fixtures -name '*.wy' | LC_ALL=C sort)}")
git rev-parse HEAD
sysctl -n hw.logicalcpu
for cache_state in cold warm; do
  uptime
  result=0
  /usr/bin/time -p python3 scripts/native-checked.py \
    --compiler "$WITCHYC" --binding "$WITCHY_WASM_READY_BINDING" \
    --jobs 4 --proof-cache "$qualification_cache" --measure "${fixtures[@]}" \
    >"qualification-$cache_state.out" 2>"qualification-$cache_state.timing" || result=$?
  printf '%s exit=%s\n' "$cache_state" "$result"
done
```

Both invocations run the three proof-refusal controls with fresh admission and check that each leaves the output path empty.
Check both exit statuses and keep the output files with the timing logs.
`--private-proof-cache` instead starts with an empty directory that the runner
removes at exit. A small cold admission check uses that option with
`--jobs 1 --measure --no-control tests/fixtures/native-checked/stale-link.wy`.
Check the three `lean_invocations` values in mode order. The recorded run had
one invocation in default and zero in checked and observed. The check took
0.89 s.

At `465e9b0c34a0a891e498c9c02f07e22fb45c5e7e`, four workers on a
10-logical-CPU macOS host evaluated 2,232 fixture paths. The cold run took
551.27 s at a starting load of 20.14 / 31.37 / 23.94. The warm run took
194.78 s at a starting load of 14.40 / 19.79 / 20.92. Observed
`programs/heap-full.wy` reached the 60 s run limit cold and completed in
36.12 s warm. It was the only per-mode status difference. A second warm run
took 201.25 s at a starting load of 14.54 / 16.89 / 18.33 and matched
every fixture result, per-mode status, and control outcome.

The heap exhaustion fixture now reserves most of the available heap before it
pushes the first queue item. It still verifies that the refused item comes back
and that every admitted item comes out in order. Each native execution mode
took under 0.06 s in the focused qualification run.

The warm run passed 1,068 source refusals, 877 output fixtures, and 57
trap fixtures. For each mode, 964 fixtures built, 60 listed builds were refused,
886 executions returned zero, 57 trapped, 18 had the expected launcher
refusal, and three ended with the expected signal. The 1,068 ordinary source
refusals were checked at the default build as usual. The run preserved the
six listed differences, three listed acceptances, one skip, and 139 imported
files without expectations. All four false-proof controls passed.

The original runner from `a22de9523` took 250.85 s with the same patched
compiler, fixture list, cache, and four workers at a starting load of
7.44 / 13.53 / 17.83. Its fixture results and false-proof control output
matched the instrumented warm run after stripping retry notices. Both
runners also returned the same failure for injected build and run timeouts.

Cumulative worker seconds from the compiler and runner logs are shown below.
Build phase measurements cover successful builds. Elapsed wall time also
includes failed builds and the controls.

| Run | Proof | Parse, type check, and VC | Code generation | Link | Fixture execution | Retry waits |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original runtime, fresh cache, 8 workers | 937.09 | 69.69 | 37.05 | 607.84 | 484.69 | 1,018.38 |
| Patched runtime, cold cache, 4 workers | 300.34 | 50.07 | 11.84 | 325.04 | 679.31 | 28.05 |
| Patched runtime, warm cache, 4 workers | 10.56 | 43.35 | 10.58 | 266.74 | 209.75 | 28.05 |

The original runtime accounted for 900.30 worker seconds of retry waits in
`net/` fixtures. With immediate loopback listener rebinding, the cold and warm
runs each waited about 10 s for two retries of `net/write-stalled.wy`. It
retained its expected deadline signal in every mode.

Linking was the largest compiler phase in the warm run and accounted for
37% of total measured worker time. A 12-pair startup probe using a minimal
object and the runtime archive took a median 95.7 ms through Clang and 54.8 ms
when replaying the exact linker command. Calling the resolved Clang binary
directly selected a different deployment target and omitted the SDK root.
The qualification result uses the system driver and its existing toolchain
selection. The compiler interface is unchanged.

### Faster repeat qualification

On macOS ARM64, use the same warmed proof cache and a previous
`--measure` log to put long fixtures first:

```zsh
/usr/bin/time -p python3 scripts/native-checked.py \
  --compiler "$WITCHYC" --binding "$WITCHY_WASM_READY_BINDING" \
  --fast --proof-cache "$qualification_cache" --measure \
  --timings-from qualification-warm.timing "${fixtures[@]}" \
  >qualification-fast.out 2>qualification-fast.timing
```

The fast runner defaults to seven fixture workers and runs the three
proof-refusal controls through fresh admission. Each resident compiler process has one fixed mode
and runs the ordinary build pipeline with a fresh proof session per request.
Clang supplies the native linker command for the run. For plain native
objects, the runner links an object once per sweep and reuses the result
when another build emits the same bytes. The link cache is private and
empty at the start of every sweep. Provider and sanitizer links keep their
existing driver path. The selected fixture may overlap modes only when
it has no launcher flags after Wasm metering flags are removed.

A seven-worker run on a Mac with ten logical CPUs took 91.33 s at a
starting load of 15.73 / 9.15 / 4.74. It reused 727 links and matched the
ordinary runner's fixture and per-mode outcomes, including all four
false-proof controls. In an earlier run, `net/cancel.wy` printed a shorter
received prefix than expected. The same mismatch reproduced with the
ordinary runner when the fixture was run on its own.

Pass `--linker /absolute/path/to/ld64.mold` with `--fast` to select a
Mach-O build of Mold. Keep the `ld64.mold` invocation name, including when
it is a symlink to `mold`. Clang still selects the SDK and derives the
link arguments. The alternate linker applies to plain native qualification
workers. Proof-refusal controls, provider links, and sanitizer links retain
their existing driver paths. Each invocation starts with an empty link
cache.

## Native runtime sanitizer build

On macOS ARM64, use an isolated target directory and a compatible nightly Rust
compiler and upstream Clang. Both must agree on the ASan runtime ABI. Apple
Clang's ASan version marker may differ from upstream Rust's marker.

```sh
export WITCHY_NATIVE_SANITIZER_RUSTC="$(rustup which --toolchain nightly rustc)"
export WITCHY_NATIVE_SANITIZER_CLANG="$(brew --prefix llvm)/bin/clang"
mbx test --locked --offline --target-dir "$SANITIZER_TARGET" --test wasm_cli macos_native_
"$SANITIZER_TARGET/debug/witchyc" build examples/native-scalar.wy \
  -o "$work/scalar-asan" --target=macos-arm64
"$work/scalar-asan" --output
```

This instruments the embedded Rust runtime with ASan. The linker uses the
selected Clang's sanitizer runtimes. UBSan requires compiler instrumentation,
and the embedded runtime is now entirely Rust. Cranelift guest instructions
and handwritten stack-switch assembly are outside this instrumentation.

Nightly Rust can add its UB checks to both the compiler tests and the embedded
runtime. `WITCHY_NATIVE_UB_CHECKS` selects a diagnostic runtime archive that
includes Rust's core library for its check failure paths.

```sh
RUSTUP_TOOLCHAIN=nightly RUSTFLAGS=-Zub-checks=yes WITCHY_NATIVE_UB_CHECKS=1 \
  mbx test --locked --offline --target-dir "$UB_TARGET" --test wasm_cli macos_native_
```

Set `WITCHY_NATIVE_AWS_LC_ROOT` as well to include signer and secret-store
tests. These checks do not cover Cranelift guest instructions, system libraries,
or all possible undefined behavior.

The separate Miri harness uses the runtime's core sources directly, including an
allocation, transfer and release test. On macOS ARM64 with nightly Miri installed:

```sh
MIRIFLAGS='-Zmiri-strict-provenance -Zmiri-tree-borrows' \
  RUSTUP_TOOLCHAIN=nightly mbx miri test --offline \
  --manifest-path tools/native-core-miri/Cargo.toml --lib -- --test-threads=1
```

All 20 core tests passed with strict provenance and Tree Borrows on macOS ARM64. The allocator lifecycle and
overlap fixtures passed separately with strict provenance under both
Stacked Borrows and Tree Borrows. The allocator test under Miri compares the
ABI's integer address with the live allocation's address and reads via the
allocation pointer. The regular test still reconstructs a pointer from the
ABI address and reads through it. Native guest code, the OS adapters
and external cryptographic libraries still require separate testing.

## Native runtime core fuzzing

The standalone fuzz target runs the allocator's pointer ABI and its
checked range operations, comparing values and initialization against an
independent model.
Build with coverage instrumentation on the harness crate, then run the driver.

```sh
mbx rustc --locked --offline --manifest-path tools/native-core-fuzz/Cargo.toml -- \
  -Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=3 \
  -Cllvm-args=-sanitizer-coverage-inline-8bit-counters \
  -Cllvm-args=-sanitizer-coverage-pc-table
tools/native-core-fuzz/target/debug/witchy-native-core-fuzz -runs=10000 -max_len=1024
```

The heap harnesses check allocation layout arithmetic and rejection on an
invalid grant or layout. The OS adapters and generated
machine code are outside the core harnesses.

With Kani 0.68.0 installed:

```sh
mbx exec cargo-kani kani --manifest-path tools/native-core-kani/Cargo.toml --default-unwind 16
```

The slice-copy harness checks overlapping and empty transfers. For a
nonempty copy the ABI caller supplies live ranges and an initialized source.

Kani checks the stack layout routine used by task spawn for every admitted
size and 4, 16, or 64 KiB page sizes. It verifies the rounded stack size,
the two guard extents and page boundaries, and 16-byte initial stack
alignment assuming a page-aligned mapping base. Both the beginning and
end of the usable stack are strictly inside the mapping. A separate
harness checks rejection for a zero page size and representative
nondivisors of the guard size, including `usize::MAX`. Mapping behavior and
stack switching are separate from this arithmetic proof. With the
routine inlined, the optimized runtime instructions match the baseline
on macOS ARM64 and Linux ARM64 musl.

The task switch shares the initial x19, link register, and stack-pointer slots
between Rust and assembly. Compile-time Rust assertions check the context size
and alignment. A source check matched each save and restore slot for x19–x30,
d8–d15, and SP. Both native object disassemblies put the second register
of the x29/x30 pair at byte 88 in the source and destination contexts.
The emitted switch restores SP and then returns through the loaded x30. Stack allocation relies on libc returning suitably aligned
storage from `malloc`. Rust checks the task's 16-byte alignment and both
context offsets at compile time. The ARM64 glibc probe checks 16-byte
fundamental C alignment. Darwin ARM64's SDK reports 8-byte alignment for
`max_align_t`. Apple's allocator documentation independently specifies
16-byte minimum allocation alignment. [Apple's heap memory documentation](https://developer.apple.com/videos/play/wwdc2024/10173/).
The code also relies on a successful `mmap` supplying a page-aligned mapping
of the requested length. The OS must apply the requested protection to the
guard pages. These assumptions need platform evidence. The assertions do not
check actual guard-page faults, register preservation, or task reclamation.
The `wasm_cli::native_tasks` tests exercise a pause/resume cycle with live
locals, normal task completion, and a guard-page fault. These scenarios do
not independently inspect every saved register or cover nested task stacks.
Run the tests on each native host to exercise its libc and guard behavior.
A standalone fixture passed on macOS ARM64 and Linux ARM64 musl, including
a rerun after extracting the stack-layout routine. It resumed
a parent and child across nested stack switches, checked the values and
finished states, and reclaimed both task records. A separate completed task captured
its entry SP, which the fixture rounds up from the top writable page
to locate the mapping. On both targets, `mprotect` returned `ENOMEM`
for every page in the calculated mapping immediately after finish,
including the two guard regions. Separate processes verified that
attempting reclamation of a new, paused, or currently running task traps
on both targets. Another child process
reused a task slot and confirmed that its old handle traps while the new
handle remains valid. The stack-exhaustion child ended with the expected
protection signal on both platforms. Separate subprocesses each issued a
single byte load at the first address of the lower or upper guard and
observed the same protection signal. The fixture does not read the
address reported by the kernel for the recursive overflow. A fixture-only assembly wrapper also
observed that x19–x29, d8–d15, and SP retain their values across the switch
on both platforms with distinct seeded values on the two stacks. A macOS
scratch build with the d8/d9 save and restore removed trapped in this
check. A fixture-only round trip calls the real switch with two independent
contexts and an alternate stack. On both platforms it compares x30 on
entry and on resume with the expected instruction addresses, and checks
both contexts' saved x30 at byte 88. Its source is
`tests/fixtures/native-sandbox/nested-task-abi.rs`.
On both ARM64 targets, direct reads from the computed lower and upper
guard pages faulted. In separate subprocesses, making only the selected
page readable with `mprotect` let the same load return. This tests that
the direct reads fault because of the selected guard's protection.
The standard stack-overflow case checks the terminating signal. A
separate offline probe installs a C signal handler on an alternate
stack and compared `si_addr` with the lower guard range recorded
by the mapping wrapper. The recursive task overflow reached that
range on both ARM64 targets, with SIGBUS on macOS and SIGSEGV on Linux.
The fixture also fills the task table, checks that a further spawn
returns zero, finishes one task and replaces it with a distinct handle.
It checks that the table is full again and runs and finishes every
remaining task. The original 256-slot check passed on both ARM64 targets. The test exercises
slot exhaustion. A separate scratch build redirected only the task
module's OS symbols and injected failures at `mmap`, the first
`mprotect`, and task-record `malloc`. On macOS and Linux ARM64,
each spawn returned zero, any mapping obtained before failure was
unmapped successfully, and a subsequent task ran and finished.
The extended probe also failed the second Linux guard setup after the
first succeeded and observed the same cleanup and recovery. On both
targets, injecting `munmap` failure when finishing a completed task
terminated the child with the runtime's trap signal. Injecting a failed
task-record allocation together with failed cleanup `munmap` during
spawn returned zero on both targets and left the mapping live until
process exit. The next spawn acquired a distinct mapping and finished
normally. The failed task publishes no handle, so this case leaks the
mapping without exposing it through a task slot.

To build the fault-injection fixture from `witchyc/`, make a temporary
copy of the task module and redirect its four foreign declarations.
The fixture's wrappers call the real libc functions except at the
selected failure point.

```sh
scratch=$(mktemp -d)
for file in tasks task_switch task_stack_layout global; do
    cp "runtime/native/$file.rs" "$scratch/"
done
cp tests/fixtures/native-sandbox/task-allocation-probe.rs "$scratch/probe.rs"
python3 - "$scratch/tasks.rs" <<'PY'
import sys
from pathlib import Path

path = Path(sys.argv[1])
source = path.read_text()
for symbol in ("mmap", "mprotect", "munmap", "malloc"):
    declaration = f"    fn {symbol}("
    assert source.count(declaration) == 1
    source = source.replace(declaration, f'    #[link_name = "probe_{symbol}"]\n{declaration}')
path.write_text(source)
PY
mbx exec rustc --edition=2024 -C opt-level=2 -C panic=abort "$scratch/probe.rs" -o "$scratch/probe"
"$scratch/probe"
```

To check the overflow address as well, compile
`tests/fixtures/native-sandbox/task-overflow-address.c` to an object with
the target C compiler. Add `--cfg overflow_address` and
`-C link-arg=/absolute/path/to/overflow.o` to the Rust command above.
The probe expects its overflow subprocess to report the fault address
inside the lower guard through a dedicated exit code.
Build it with `mbx exec rustc --edition=2024 -C opt-level=2 -C panic=abort`
and run the executable on the target. For a macOS-to-musl cross build,
add `--target=aarch64-unknown-linux-musl -C linker-flavor=ld -C linker=ld.lld`
with an equipped Rust toolchain and LLVM linker.

The macOS SDK declarations for `pollfd`, `timespec`, `rlimit`, `siginfo_t`,
and `nfds_t` can be checked without running a program:

```sh
xcrun clang -std=c11 -D_DARWIN_C_SOURCE -Wall -Werror -fsyntax-only \
  tests/fixtures/native-sandbox/darwin-abi-layout.c
```

The Darwin probe also checks the descriptor record and selector used for
`proc_pidinfo`. The runtime checks the returned byte count against the
allocation and requires whole records before forming a slice. This relies
on `proc_pidinfo` initializing the bytes it reports and on exclusive
ownership of the descriptor table during startup. The regular native
startup test exercises inherited-descriptor cleanup. It leaves malformed
or partial foreign replies outside its coverage.

Both header probes check the directory-stream signatures and the offsets of
the name and kind fields returned by `readdir`. The directory callers close
their descriptor when `fdopendir` fails. On success the stream owns it and
`Entries::drop` calls `closedir`. The entry borrows the mutable stream until
the caller finishes with the name, so a second read cannot invalidate it
while borrowed. These checks rely on libc preserving descriptor ownership on failure and
providing a live NUL-terminated name until the next read or close.

Both probes check the resolver record and function signatures. The Rust
resolver keeps the original list head, accepts only non-null address
pointers with lengths from 1 through 128, and copies each address into
its own 128-byte record before freeing the list. The source proof of that
destination bound still relies on libc returning a live, aligned list and
providing initialized bytes for each reported address length.

On Linux ARM64 with glibc, run:

```sh
cc -std=c11 -D_GNU_SOURCE -Wall -Werror -fsyntax-only \
  tests/fixtures/native-sandbox/linux-abi-layout.c
```

The probes check sizes, alignments, and selected offsets against the Rust
assertions in `runtime/native/sys.rs` and `runtime/native/linux_stat.rs`.
The Linux probe also checks the `openat2` argument layout, syscall number
and resolve flags against the Linux headers. The Rust layout assertions
compiled for ARM64 musl. The optimized `open_no_symlinks` wrapper emitted
identical instructions before and after the assertions.
The clock and randomness adapter uses a second Rust timespec declaration
with compile-time size, alignment, and offset assertions. The C probes
check the realtime clock selector and the `arc4random_buf`, `getrandom`,
and pinned `RAND_bytes` signatures. The standalone
`tests/fixtures/native-sandbox/clock-random-abi.rs` fixture passed on macOS
ARM64 and Linux ARM64 musl. Build it with `mbx exec rustc --edition=2024
--test` and run on the target. This exercises the live clock and random
calls. An optional Linux fixture build with `--cfg witchy_test_wrapped_getrandom`
and GNU linker option `--wrap=getrandom` also passed. It forces an
`EINTR` followed by three- and five-byte reads, and checks the exact
returned bytes and requested lengths. Unscripted calls delegate to libc.

The signal action and signal set layouts (`deadline.rs`, used to give an
`Exec` child default signal handling) are checked against the Rust
assertions.

The resolver's `Address` and `AddrInfo` layouts are checked in
Rust and against both C headers. The existing endpoint fixture passed
numeric and localhost resolution on macOS ARM64 and Linux ARM64 musl.
The Rust loop skips null, oversized and unsupported address records,
copies each accepted address into its own buffer, and frees the
original list after traversal. It relies on libc keeping the list and
the advertised address bytes readable until `freeaddrinfo`.

The socket timeout fixture ran on macOS ARM64 and Linux ARM64 musl.
It reads back both five-second timeout values using the standard library
after the runtime sets them through its C wrapper. Passing an
invalid descriptor also returned failure on both platforms.

The same fixture verified the byte I/O wrappers with a pipe, a file,
and a Unix socket pair. On both targets, a short read preserved the
unwritten tail of the destination buffer. The positional file read
also left the descriptor offset unchanged, and the plain reads and
socket receive returned zero at end of input.

The glibc 2.39 ARM64 headers require eight-byte alignment for `siginfo_t`.
The Rust mirror declares that alignment explicitly. A Linux ARM64 VM smoke
test (`tests/fixtures/native-sandbox/linux-waitid-abi.rs`) called the Rust
`waitid` wrapper against glibc and checked the PID and
exit status of a child that exited normally. A `WNOWAIT` call and the
subsequent reaping call both reported the same PID and status. A final
wait for the reaped child returned `-1` with `ECHILD`. With a child
held open by a pipe, `WNOHANG | WNOWAIT | WEXITED` returned success with
a zero PID, which callers treat as no event. A blocking wait interrupted
by a signal with restart disabled returned `-1` with `EINTR`. The probe
covers these wrapper calls. Caller retry behavior and other child state
changes need separate evidence.

To reproduce the smoke test, compile the fixture to a position-independent
ARM64 Linux object with `mbx exec rustc --crate-type lib --edition 2024 -C
opt-level=2 -C panic=abort -C relocation-model=pic --emit=obj`. On a cross
host, add the installed ARM64 Linux Rust target. Link the object with
`ld.lld -shared -o probe.so probe.o`. On the Linux ARM64 test host, run
`timeout 10 python3 tests/fixtures/native-sandbox/linux-waitid-abi.py ./probe.so`.
The shared object resolves the C calls through the test host's libc. The
driver compares device, inode, mode, link count, UID and size from both
Rust metadata wrappers against Python's `os.fstat` and checks the child
PID and exit status reported by `waitid`. It also checks that both metadata
wrappers return `None` for an invalid descriptor and that the directory-relative
wrapper returns `None` for a missing name.

On macOS ARM64, the separate `tests/fixtures/native-sandbox/darwin-waitid-abi.rs`
fixture passed against libSystem with its C driver. From `witchyc/`, run

```sh
scratch=$(mktemp -d)
mbx exec rustc --crate-type lib --edition 2024 -C opt-level=2 -C panic=abort \
  -C relocation-model=pic --emit=obj tests/fixtures/native-sandbox/darwin-waitid-abi.rs \
  -o "$scratch/probe.o"
xcrun clang -arch arm64 -std=c11 -Wall -Werror \
  tests/fixtures/native-sandbox/darwin-waitid-abi.c "$scratch/probe.o" \
  -o "$scratch/probe"
"$scratch/probe"
```

The fixture checks that a child held open by a pipe produces a zero PID
with `WNOHANG`, that the peek and reap both report the child PID after it
exits, and that waiting again returns `-1` with libSystem's `ECHILD`.
The fixture reads the error through the runtime's thread-local errno wrapper.

With `opt-level=2` and `panic=abort`, the native runtime text disassembly
matched baseline `1a66ce305` on macOS ARM64 and when cross-compiling an ARM64
Linux object with the installed musl Rust target. The Linux glibc probe above
separately checks the `waitid` ABI on that host.

A repeat after the heap proof and Linux layout additions compared the
full optimized runtime objects. Darwin instruction and relocation
disassembly matched. Linux instruction disassembly matched, with
relocation differences confined to offsets within the string data
section. Resolving those relocations to their NUL-terminated strings
produced identical disassembly after normalizing the absolute checkout
prefixes in source locations. Both objects used the default crypto
provider for their target.

With pinned AWS-LC enabled on macOS ARM64, both the instruction and
relocation disassembly match baseline `1a66ce305` after the task,
digest, P-384, and TLS proof changes. The P-384 and TLS record fixtures
passed against the latest compared object. The digest fixture passed
against the object compared after the digest proof changes.
The PKIX `X509_get0_pubkey` input was corrected to match the provider's
const pointer declaration. With AWS-LC enabled, optimized runtime
objects before and after that correction were byte-identical on both
ARM64 Darwin and the ARM64 Linux musl Rust target.

The default-provider comparison was repeated after the clock, deadline,
resolver and socket timeout layout checks. Both ARM64 runtime objects
still emit identical instruction disassembly to the baseline.

After compiling both variants, two alternating pairs of `mbx test --offline
--locked --release --no-fail-fast` with the same proof-checker binding ran on
macOS ARM64. Wall times were 13.05 s baseline and 10.45 s candidate, then
6.82 s candidate and 7.21 s baseline. Each run had the same 580 passing
tests and one ignored test. Neither pair showed a test-time regression.
The variation between pairs limits what can be inferred about speedup.
A repeat against the verification changes available at the time measured 7.06 s baseline
and 8.11 s candidate, then 7.20 s candidate and 7.56 s baseline. The
same test names and outcomes appeared in all four runs. The maximum
observed regression was 1.05 s.

After adding the word and slice proofs and the remaining Linux layout
assertions, two further alternating runs used the same baseline and
compiler source, with only the runtime changes applied to the candidate.
Baseline/candidate pairs were 7.07/10.23 s and 7.87/7.42 s, then
8.61/7.86 s and 8.33/7.32 s. All eight invocations ran the same
580 passing tests and one ignored test. The +3.16 s observation came
from the integration test binary on a busy host and exceeded the
budget. It did not recur in the other three pairs. The host was shared
and reported one-minute load above 30 on ten logical CPUs around these
runs, so the comparison does not isolate the cause of the outlier.

A follow-up with the task and digest changes used prebuilt release
artifacts and the same baseline and test identities. The first pair was
6.69 s baseline and 8.66 s candidate. The reversed pair was 6.68 s
candidate and 6.85 s baseline. The largest regression in this follow-up
was 1.97 s. One-minute host load was 24.89 at the start and 30.65 after
the run. The results did not identify a consistent overhead to offset.

A later refresh applied the current native runtime and PKIX declaration
to the same matched test checkout. With prebuilt release artifacts,
baseline/candidate ran in 8.07/7.33 s, then the reversed
candidate/baseline pair ran in 7.16/7.33 s. All four runs had identical
test names and outcomes, with 580 passing tests and one ignored test.
One-minute load was 18.29 before the four runs and 18.32 afterward.
Neither pair showed a regression to offset.

### Native runtime verification scope

Kani harnesses cover the core, the global state, runtime logic and the
Linux sandbox; the crates are described below.

| Boundary | Current evidence | Remaining obligation |
|---|---|---|
| Heap allocation and raw copies | Core harnesses cover allocation layout, checked ranges and overlapping copies. | Establish raw-pointer preconditions at each ABI caller and cover cases outside the modeled bounds. |
| Global state | Kani exercises table and in-place state operations sequentially. Pool tests exercise publication and shutdown. | Verify the synchronization discipline for each shared cell, including callbacks, socket waits and separate stream locks. |
| Task stacks | Kani verifies stack layout arithmetic. The macOS and Linux musl fixtures check register preservation, guard protection and overflow fault location, stack reclamation, slot exhaustion, and injected setup and cleanup failures. | The switching and overflow checks exercise selected call sequences. They do not prove all task interleavings or OS failure combinations. |
| OS adapters | Selected Darwin and Linux layouts and signatures are compared against C headers. Runtime fixtures exercise child waits and Linux metadata. Kani logic and sandbox harnesses cover bounded parsing and state transitions. | Check remaining C signatures and layouts, Linux ABI behavior, initialized return lengths, and descriptor ownership through failure and cleanup paths. |
| Crypto | Kani proves digest length admission and early rejection. CommonCrypto and pinned AWS-LC fixtures exercise selected calls on macOS and Linux ARM64. | Check the remaining Rust pointer, buffer, ownership and callback contracts against the linked provider on each supported platform. |

The two direct task-switch call sites are `resume` and
`yield_task`. Both pass raw pointers to the two embedded contexts and
retain a raw task pointer across the switch. The bootstrap passes a raw
pointer to the task input and creates no Rust borrow that spans the
entry call. Task status and an outstanding worker ticket protect the mapping from
reclamation while a caller can still switch into it. The scheduler can
read the status again only after collecting the worker's last step. This trace covers the references
created by the switch and bootstrap code itself.

The installed runtime signal handler has its own state path.
`request_stop`, installed while an `Exec` child runs, sets an atomic flag.
It does not touch `Global` or `State`. The runtime's other signal
dispositions install SIG_IGN or SIG_DFL. Dedicated and pooled workers start through
`threads.rs`. Shared tables use the runtime or network lock once
threading starts. Standard streams, worker coordination, channels and
per-socket buffers use their own synchronization. Allocation accounting
uses atomics. Task switches use the current thread's context. Tracing every
`State::with` closure through its callees remains open.

The timer ABI confines its `TIMERS` borrows to table lookup, insertion
or retirement. It copies the deadline before writing to the ABI output.
Socket operations reserve a slot under the network lock. A transfer
retains exclusive use of that slot's buffer while the lock is released.
The descriptor poll rechecks tokens after an unlocked wait. Reuse of a
cached registration set requires its version to remain current. Concurrent
close, dial replacement and membership changes invalidate that version.
Group membership edits nest the
`SOCKETS` borrow inside `GROUPS`, and address assembly returns owned
copies of its temporary data. The Exec state is moved out of its cell
before a request is served, so a spawn during the request does not find
an active borrow of that cell.

Launch argument and policy grant helpers return copied bytes, scalar
results or failure. Manifest loading borrows `PLAN` while it reads
and binds launch data, including calls into separate argument and
grant cells, then returns the launch value before guest entry.
The directory dispatcher keeps its path borrow through synchronous
file calls. The output opener uses the path as a readable
slice for that call and returns a handle. Exec program setup keeps its
borrow through descriptor operations and metadata queries. The guest
Exec dispatcher takes its owned mutable entry out of `HANDLES` before
using it. These observations cover source
paths and depend on the corresponding libc and provider calls
returning without re-entering the runtime.

The Exec environment cell returns only validation results. Its closures
call the name policy and inspect or copy bytes. The program cell returns
copies of its records or scalar metadata. Its descriptor export copies
descriptor numbers to caller-owned output. No reference into either cell travels
with these results. The mutable Exec entry moved out by
`Option::take` points to a separate allocation.

A Miri-only harness uses the real `State::with` under strict provenance.
It checks that same-state re-entry panics before running the inner
closure, that the outer reference remains usable when the harness
catches that panic, and that a later borrow observes the outer write.
The harness passed with Stacked Borrows and Tree Borrows. The shipped
runtime aborts on panic.

The timer ABI proof calls `witchy_timer_due` against arbitrary contents
of the eight-slot model. A matching nonzero handle initializes its
deadline output with the stored value. Every other handle returns
false even when the output pointer is null. A writable output pointer
remains a caller obligation on success.
A second timer harness exercises allocation, retirement, and slot
reuse through the real ABI. A retired handle returns false without
accessing a null output after its slot is reused. The replacement
handle writes the replacement deadline.

The Miri launch-argument fixture calls the actual bind, select and byte
operations. It covers an empty word, multibyte UTF-8, rejection of
invalid UTF-8, reads at word boundaries, overflow-sized indices and
clearing a selection after an invalid index. It starts with Rust-owned
C strings. The launcher separately relies on the C entrypoint's argv
pointer and string lifetime contract.

A separate Kani proof verifies `Argv`'s raw indexing for every index in
a two-entry caller-owned model, including null entries, negative counts,
and access beyond the declared list length. It also checks that the
text accessor returns early for those absent entries. Kani cannot model
the foreign `strlen` used by `CStr::from_ptr` for a present entry.
A separate Miri fixture checks that a present argv entry can be read,
then split through its raw pointer after the previous borrow ends.
Both substrings remain readable. This passed with strict provenance
and Tree Borrows.

Four launch-plan tests also passed in that mode, including reading
copied plan fields after dropping the input and taking a duplicated
descriptor only once. The Miri harness supplies a `strdup` shim backed
by its libc allocator because its Darwin emulation lacks that call.
The shim exercises the Rust ownership and pointer use with a distinct
allocation. The four ownership tests also passed against native libc
on macOS ARM64 and Linux ARM64 musl, using the real `strdup`. The
extended descriptor test also verifies that the copy is close-on-exec
and can read from the pipe after closing the original. That extension
passed on macOS ARM64 and Linux ARM64 musl against libc, and under Miri.

The P-384 adapter gives AWS-LC a 97-byte output for the public point
and a 48-byte output for the shared secret. Both arrays are initialized
before the calls, and the adapter checks the returned lengths. Owned
key and point wrappers free the allocations on drop, including early
returns. Borrowed group and public-point pointers remain inside the
key operation. The slot table serializes its mutable access and moves
ownership out on take. These source checks rely on the pinned provider
honoring buffer capacities and its owned and borrowed pointer contracts.
The raw ABI output copies also rely on the emitter supplying writable,
non-overlapping output ranges. The C signatures were checked against the headers bundled with
`aws-lc-fips-sys` 0.14.4. Run the offline probe with
`clang -I "$AWS_LC_INCLUDE" -std=c11 -Wall -Werror -fsyntax-only
tests/fixtures/native-sandbox/aws-lc-abi.c`, with `AWS_LC_INCLUDE`
pointing to those headers. The probe also checks the HMAC context and
SHA-256 signatures used by the secret adapter, including the width
of the HMAC output length. It passed for Darwin and Linux ARM64.
The same probe checks all PKIX provider declarations on both targets.
The PKIX adapter passes each bounded DER slice to `d2i_X509` with a
null destination and a writable local cursor. It immediately wraps the
returned certificate in an owning guard, so trailing bytes and partial
chains release all certificates parsed so far. AWS-LC takes its own
reference when a root is added to the store. The intermediate stack
holds borrowed certificate pointers, and its destructor frees just
the stack. The verification context drops before the store, stack
and certificate owners on both success and early return. The adapter
uses the verified chain and its borrowed elements only while the
context is live, and uses the borrowed leaf public key only while
the leaf is live. The digest verification context drops before the
leaf. These lifetime checks use the pinned provider's ownership
contracts and Rust's local drop order. A scratch Linux ARM64 PIE
linked the pinned static provider and used linker wrappers around
`X509_STORE_new`, `OPENSSL_sk_new_null`, `X509_STORE_CTX_new` and
`EVP_MD_CTX_new`. With the PKIX known-answer inputs, it returned null
at each of the 36 observed wrapped calls in separate verification
attempts. Every attempt reached the injected failure and a subsequent
unmodified verification succeeded. A second run redirected only the
Rust runtime archive's references to those four constructors and their
matching destructors. Each constructor failure returned false, left no
tracked object outstanding, and was followed by a successful verification.
The tracking covers objects returned directly by those constructors.
Certificate reference counts and provider-internal allocations remain
outside that tracking.

To rerun the four-constructor sweep on Linux ARM64, run from
`witchyc/` with `WITCHY_RUNTIME_RUST_ARCHIVE` set to the AWS-LC-enabled
runtime archive and `AWS_LC_ROOT` set to the pinned provider install.
The symbol rewrites apply to a temporary copy of the Rust archive.

```sh
scratch=$(mktemp -d)
for symbol in X509_STORE_new X509_STORE_free OPENSSL_sk_new_null OPENSSL_sk_free \
    X509_STORE_CTX_new X509_STORE_CTX_free EVP_MD_CTX_new EVP_MD_CTX_free; do
    printf 'aws_lc_fips_0_14_4_%s __wrap_aws_lc_fips_0_14_4_%s\n' "$symbol" "$symbol"
done > "$scratch/symbols"
llvm-objcopy --redefine-syms="$scratch/symbols" \
    "$WITCHY_RUNTIME_RUST_ARCHIVE" "$scratch/runtime.a"
cc -O2 -Wall -Werror -Wl,--gc-sections -I "$AWS_LC_ROOT/include" \
    tests/native-linux/pkix-allocation-probe.c "$scratch/runtime.a" \
    "$AWS_LC_ROOT/lib/libaws_lc_fips_0_14_4_crypto.a" -lpthread -o "$scratch/pkix-probe"
"$scratch/pkix-probe"
```
The regular timing run used the default provider
configuration. A separate macOS ARM64 build linked the pinned AWS-LC
shared library and passed all 92 `wasm_cli` tests, including P-384,
PKIX, digest and signer tests. The linked library exported the pinned
symbols declared by the P-384, digest, signer and TLS adapters. The
native qualification runner separately passed `crypto/tls-aead.wy` in
default, checked, and observed modes with the pinned provider. It exercises
AES-128-GCM and AES-256-GCM record seal/open against known answers. The
TLS signer smoke fixture (`tests/fixtures/native-sandbox/tls-signer-abi.wy`)
also passed on macOS ARM64. It received a generated P-384 PKCS#8 key over
a launch descriptor and emitted an ECDSA signature. OpenSSL verified the
signature against the TLS 1.3 server CertificateVerify domain and the
fixture's 48-byte transcript hash. The fixture also checks that a
truncated DER key and a valid P-256 key both fail at launch without
emitting a signature. Other
provider failures and raw ABI pointer preconditions remain open.

Run the signer smoke test from the repository root with the provider-enabled
compiler and its qualification ready binding. Set `WITCHYC` and
`WITCHY_WASM_READY_BINDING` to their absolute paths.

```sh
(
    set -eu
    export WITCHY_WASM_READY_BINDING
    scratch=$(mktemp -d)
    trap 'rm -rf "$scratch"' EXIT
    cp witchyc/tests/fixtures/native-sandbox/tls-signer-abi.wy "$scratch/main.wy"
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:secp384r1 -out "$scratch/key.pem"
    openssl pkcs8 -topk8 -nocrypt -outform DER -in "$scratch/key.pem" -out "$scratch/key.der"
    openssl pkey -in "$scratch/key.pem" -pubout -out "$scratch/public.pem"
    "$WITCHYC" build "$scratch/main.wy" -o "$scratch/program" --target=macos-arm64
    "$scratch/program" --output --secret-slot=signer:sign/tls13/server-p384:fd:3 \
        3<"$scratch/key.der" >"$scratch/signature.der"
    python3 -c 'import sys; sys.stdout.buffer.write(b" " * 64 + b"TLS 1.3, server CertificateVerify\x00" + bytes([7]) * 48)' \
        >"$scratch/message"
    openssl dgst -sha384 -verify "$scratch/public.pem" \
        -signature "$scratch/signature.der" "$scratch/message"
    head -c 12 "$scratch/key.der" >"$scratch/truncated.der"
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -out "$scratch/p256.pem"
    openssl pkcs8 -topk8 -nocrypt -outform DER -in "$scratch/p256.pem" -out "$scratch/p256.der"
    for invalid_key in "$scratch/truncated.der" "$scratch/p256.der"; do
        if "$scratch/program" --output --secret-slot=signer:sign/tls13/server-p384:fd:3 \
            3<"$invalid_key" >"$scratch/rejected.out" 2>"$scratch/rejected.err"; then
            exit 1
        fi
        test ! -s "$scratch/rejected.out"
        rg -Fx 'invalid or duplicate native secret slot binding' "$scratch/rejected.err"
    done
)
```

Kani verifies the size checks used by the digest ABI for every 64-bit
length and capacity when the digest mode is valid. An admitted output
fits the 64-byte scratch buffer, and an admitted input fits the provider's
length type without truncation. A separate harness calls the actual
digest entry point with null addresses for all rejected lengths and
capacities and proves that the call returns its expected error before
reaching the provider. Admitted nonempty spans require readable input
and writable output storage. The inlined checks
produced identical instructions in both default ARM64 runtime builds.

The offline `tests/fixtures/native-sandbox/digest-abi.rs` fixture passed
against CommonCrypto on macOS ARM64. It checks that SHA-256, SHA-384 and
SHA-512 produce the same output with shared input/output storage as with
separate buffers, leave the bytes beyond the digest unchanged, accept a
null address for an empty input, and reject invalid capacity or oversized
length before accessing either guest address. Build it with
`mbx exec rustc --edition=2024 -C opt-level=2 -C panic=abort` and run the
executable on macOS. Nonempty, admitted spans still require valid
caller-provided storage. For each digest width, the fixture also hashes
64 MiB of zeros, checks an independent SHA-2 known answer, and verifies
the bytes after the digest remain untouched.

On Linux ARM64 musl without a provider, the fixture also passed the
capacity and length error cases and received the provider-unavailable
result with null addresses. This verifies the early-return path in
the provider-free build. A separate Linux ARM64 VM run exercised the real
digest export against a scratch ELF build of pinned AWS-LC FIPS 0.14.4.
It checked all three SHA-2 widths against Python's hashlib, including
64 MiB inputs, output sentinels, empty input with a null address,
overlapping input and output, and early rejection of invalid spans.
The Rust runtime object targeted ARM64 musl with LSE atomics enabled
and was loaded through a small shared object in the glibc VM.
Witchy's Linux linker uses a static provider archive in a PIE. A second
Linux ARM64 VM run used the pinned FIPS static archive, including the
delocated object with its injected integrity hash, in a glibc PIE.
The P-384 fixture passed there as well.
The existing `tests/native-linux/signer-probe.c` passed in a separate
PIE using the same provider archive and the Rust runtime static library.
It reported FIPS mode enabled, matched the expected ACVP public-key
digest, produced a verifiable signature after installing the guest
sandbox, and rejected a message outside the slot's role.
An ML-DSA-65 probe in the same static-provider configuration signed an
empty message with AWS-LC and verified it through the runtime export
with a null message address. A corrupted signature failed. A short key,
short signature, and message longer than 64 MiB all returned false with
null addresses. The adapter checks lengths before constructing slices
and substitutes static storage for an empty message. It frees the
provider digest context before the public key, including after failed
initialization or verification. These observations cover the listed
ML-DSA-65 cases on Linux. The standalone
`tests/fixtures/native-sandbox/mldsa-abi.c` probe passed the same cases
for suite 65 on Linux ARM64 with the current Rust runtime archive and
the pinned static provider, and for suites 65 and 87 on macOS ARM64.
On Linux, use the signer probe's static link command in
`tests/native-linux/manifest-checks.sh` with the ML-DSA fixture in
place of `signer-probe.c`. The VM run cross-linked it as a PIE with
a scratch startup object. On macOS, build the runtime
dylib as for the digest fixture with `_witchy_public_mldsa_verify`
exported, then compile the probe with the pinned headers and link
against both the runtime dylib and the provider. Admitted nonempty spans still require readable
caller storage, and provider allocation failure was not injected here.
These fixtures used a scratch startup object in place of the normal
compiler-driven executable link.

The fixture also passed on macOS ARM64 with the pinned AWS-LC FIPS
provider. From `witchyc/`, set `AWS_LC_LIB` to the absolute path to
the provider's library directory and run:

```sh
scratch=$(mktemp -d)
mbx exec rustc --crate-type=lib --edition=2024 -C opt-level=2 -C panic=abort \
  --cfg witchy_native_aws_lc --emit=obj runtime/native/runtime_abi.rs -o "$scratch/runtime.o"
xcrun clang -arch arm64 -dynamiclib "$scratch/runtime.o" -L "$AWS_LC_LIB" \
  -laws_lc_fips_0_14_4_crypto -Wl,-rpath,"$AWS_LC_LIB" -Wl,-dead_strip \
  -Wl,-exported_symbol,_witchy_public_digest -o "$scratch/libwitchy_digest_runtime.dylib"
mbx exec rustc --edition=2024 -C opt-level=2 -C panic=abort --cfg witchy_native_aws_lc \
  -L "native=$scratch" -l dylib=witchy_digest_runtime \
  tests/fixtures/native-sandbox/digest-abi.rs -o "$scratch/digest-abi"
"$scratch/digest-abi"
```

The P-384 boundary fixture `tests/fixtures/native-sandbox/p384-abi.c`
passed on macOS ARM64 and in the Linux ARM64 scratch configuration
above with the pinned provider. It checks invalid
lengths before pointer access, unchanged outputs when an invalid peer
is rejected, and agreement between the one-shot and stateful APIs. It
also checks a sentinel immediately after each successful output span.
A failed stateful finish consumes its handle without changing the
secret buffer, and a later public-key request on that handle returns
an error without changing its output. Filling all 16 slots, releasing
one, and allocating its replacement also left the old handle invalid.
A separate Kani harness calls the same slot table with modeled key
values and proves sequential transfer out, reuse of the freed slot,
and rejection of the stale handle. A second proof starts at the last
two counter values and verifies that exhausting the handle space
prevents insertion even when a slot is free. The models exclude
simultaneous access and provider key allocation and destruction.
A separate Miri test uses the real slot guard with modeled keys and
two threads. It passed with strict provenance, Tree Borrows, and
forced preemption across four additional scheduling seeds. This
samples interleavings of insertion, lookup and removal.
To reproduce it, link the AWS-LC runtime object as above with only
`_witchy_p384_start`, `_witchy_p384_public`, `_witchy_p384_finish`,
`_witchy_p384_close`, and `_witchy_p384_agree` exported. Then compile the C fixture with
`xcrun clang -arch arm64 -std=c11 -Wall -Werror`, passing that dylib
as a link input, and run the executable.

The pinned provider source in `crypto/fipsmodule/cipher/aead.c`
checks the output capacity before seal and the default open path
forward to their cipher callbacks. On success it reports the produced
length. On error it zeros the passed output capacity and resets the
reported length. The selected TLS AES-GCM seal callback delegates to
the AES-GCM implementation in `crypto/fipsmodule/cipher/e_aes.c`.
`OPENSSL_cleanse` in `crypto/mem.c` writes zeros over the supplied range
without requiring its prior contents to be initialized. The Rust
adapter passes only its own scratch buffer, copies out only after
success with the exact expected length, and frees the provider context
before the copy. The cipher callback and assembly implementations
remain trusted for the bytes they actually write.

Kani checks the actual TLS record entry point with arbitrary mode and
length fields. All combinations rejected by the size, mode, or shape
checks return the expected code with null addresses. Provider imports
are left unresolved in the model, so a rejected request reaching them
fails verification. A second harness verifies early rejection for all
tag comparisons whose lengths differ from 48 bytes. The native
fixture checks that the provider compares exactly 48 bytes, including
a difference at byte 47 and ignoring a different byte at offset 48.

The standalone `tests/fixtures/native-sandbox/tls-record-abi.c`
fixture checks the real AES-128 and AES-256 adapters with the pinned
provider. Empty records accept a null address for the zero-length
span. Three-byte records round-trip with unchanged output sentinels,
and corrupted tags leave the entire output untouched. Wrong and
oversized lengths are rejected before memory access. The fixture
also seals and opens a 16,640-byte ciphertext at the adapter limit
and checks both output sentinels. An in-place AES-128 case exercises
overlap through the separate provider scratch buffer. On failure it
leaves the entire record intact, and on success it replaces only the
plaintext prefix. Use the same dylib link procedure as the P-384 fixture with
`_witchy_tls13_aead` and `_witchy_verify_tag48` exported.

The inventory covers the files under `runtime/native/` with explicit
unsafe blocks, unsafe functions or foreign declarations, or global
assembly. Files that use only unsafe symbol export attributes, such as
`io_calls.rs` and `signer_binding.rs`, are also in scope: their
exported names and calling conventions still form part of the runtime
ABI. The AWS-LC-enabled runtime also includes `src/compiler/pkix.rs`
directly. Its provider calls and ownership wrappers are in scope with
the cryptographic providers below.

| Boundary | Files in `runtime/native/` | Safety obligations |
|---|---|---|
| Heap, runtime entry, global state and threads | `global.rs`, `heap.rs`, `runtime_abi.rs`, `threads.rs`, `workers.rs` | Raw payload pointer provenance and lifetime, occupancy, generation checks, mutex and stream ownership, admission rollback, publication before collection, thread start and join. |
| Task contexts | `task_switch.rs`, `tasks.rs` | Live stack and context ownership across switches and reclamation, including abnormal termination. |
| Libc and platform setup | `sys.rs`, `errno.rs`, `linux_stat.rs`, `linux_sandbox.rs`, `seatbelt.rs`, `seatbelt_fds.rs`, `secret_guard.rs`, `deadline.rs`, `clock_random.rs` | FFI argument layout, initialized kernel outputs, signal behavior, and lifetime of process resources. |
| Launcher and grants | `launch_args.rs`, `launch_env.rs`, `launch_flags.rs`, `launch_lock.rs`, `launch_plan.rs`, `launch_walk.rs`, `file_grant.rs`, `read_aliases.rs`, `policy_grants_abi.rs` | Bounds and lifetimes for argv, environment and launch-plan buffers, plus grant ownership. |
| I/O state, network, and timers | `dir_access.rs`, `endpoint_resolve.rs`, `io_state.rs`, `net_access.rs`, `local_service.rs`, `net_guest.rs`, `socket_primitives.rs`, `timers.rs` | Socket address lengths, descriptor ownership, and buffer and state lifetimes across I/O calls. |
| File and console I/O | `console.rs`, `directory.rs`, `file_reader.rs`, `file_writer.rs`, `input_stream.rs` | Initialized counts from reads, writable output ranges, and file and descriptor ownership on cleanup. |
| Child processes | `exec_spawn.rs`, `exec_capture.rs`, `exec_grant.rs`, `exec_handles.rs`, `exec_pending.rs`, `exec_programs.rs` | Child and descriptor lifetime across `posix_spawn`, wait, cancellation, and partial I/O. |
| Cryptographic providers | `digest.rs`, `p384.rs`, `p384_slots.rs`, `pkix_abi.rs`, `signer_crypto.rs`, `tls_record.rs`, `tls_signer.rs` | Provider-specific pointer ranges, initialization, ownership, and callback lifetime. |

The runtime's process-state cells (`runtime/native/global.rs`) have their own harness crate,
`tools/native-global-kani` (run the same way). It checks that a `Table` agrees with a plain array
and count over any six pushes and clears of four places, and that the pointer handed to C reaches
every item in use; and that a `State`, the cell for a value changed in place, keeps what a use
writes and stops the process on a second use inside a first. It does not check the claim the cells rest on: that one thread at a time reaches them, under the runtime lock.

`tools/native-logic-kani` checks pure logic the launcher and the runtime's I/O
state rest on (proofs of a file's private functions sit in that file under
`cfg(kani)`). Each holds for every input up to the bound given, and each `kani::cover!` in it is
satisfied:

- launch plan: a line splits into one to eight fields that are the whole line, with no empty field
  and no control byte (lines to 17 bytes); a record's width fits a line; an inherited descriptor's
  number is 3 to 1023 and is its one to four digits (6 bytes); an object identity is digits, a
  colon, digits, at most twenty a side (43 bytes).
- launch arguments: the stated limits are at most 65,536 words and 1 MiB (12 bytes); one limit
  is its digits' value and no more than its bound, for every bound (11 bytes); the runtime's UTF-8
  check agrees with `core::str::from_utf8` (5 bytes).
- listener address: it is written whole or not at all, with the port's digits and brackets round
  a bare IPv6 host (host text to 5 bytes, buffer to 12, every port).
- I/O state: a DNS endpoint that is accepted is a host of letters, digits, dots and inner hyphens, a colon and a
  port that is not zero (10 bytes); a staged file's name is digits, a hyphen, digits (43 bytes); a
  directory path's length stays inside its 4096-byte array for every push.
- Exec: accepted argument offsets are exactly `count` zero-ended texts that are the whole buffer
  (7 bytes).
- timers, on a table cut to eight places for the proof (`SLOTS` under `cfg(kani)`): a handle finds
  only the timer that holds it; a new timer takes the first free place from `next`, changes no
  other, and is found by its handle.
- an accepted environment name is plain; a file identity is two decimal numbers.
- task handles keep the slot number and cannot wrap. Jobs survive stealing
  and each leaves the queues once. A worker rotating its queue preserves
  FIFO order and cannot treat a fresh job as a paused task.
  A round trip through a channel ring
  preserves order and a closing receiver only drains published slots.
  A reused channel gate cannot revive an old wait. The number of jobs
  counted as possible producers stays bounded by the team width.

From `witchyc`, run the scheduling proofs with

```sh
mise exec -- mbx exec cargo-kani kani --manifest-path tools/native-logic-kani/Cargo.toml \
  --default-unwind 16 -Z unstable-options --ignore-global-asm \
  --harness timers:: --harness channel_slots:: --harness channel_epoch:: \
  --harness run_queue:: --harness a_task_handle_cannot
```

The proofs exclude the stack switch assembly. See the
[multicore tests](cores.md#checking-changes) for real stack switches,
wake races and bounded searches over interleavings.

They bound input length, and say nothing of the code that calls these functions. The crate
includes most of the runtime's files to reach these functions, so a file that gains a dependency
on one not listed in its `lib.rs` stops the crate from building until that file is added. The
whole run takes about fifteen minutes; the slowest harness takes under three.

`tools/native-sandbox-kani` (run the same way; `linux_sandbox.rs` and macOS's `seatbelt.rs` export
the same symbol, so it has its own crate) checks the three seccomp programs the Linux runtime
builds, at the point where it would install them: for every grant and every descriptor, the
program is at most 256 instructions, ends by returning, and every jump lands inside it; a rule
made by the builder's `syscall` helper has a body no longer than its one-byte skip. It builds
the x86-64 rules on any host, and takes about four minutes. The files `linux_sandbox.rs` asks
for a launch's grants are stand-ins in its `lib.rs`, since no proof reaches them. It does not
check what the programs allow, or that a hand-counted skip lands on the start of the next rule.
The endpoint and argument harnesses bound their input to ten and seven bytes, so they do not
reach the length limits those functions also apply (63-byte labels, 253-byte hosts, 4096-byte
arguments).

Native allocation returns the payload pointer. A null pointer signals
failure. A zero-byte allocation returns a non-null aligned sentinel.
Box lowering returns the original value on the failure branch.
[Pointer memory](pointer-memory.md) specifies the layout and provenance rules.

## Integer SIMD and byte hashing

`import simd` provides four unsigned 128-bit vectors, `U8x16`, `U16x8`,
`U32x4`, and `U64x2`. The two fields `low` and `high` hold packed words.
Lane zero occupies the least significant bits of `low`. Use `from_lanes` to
construct a vector from individual values, or `splat` to broadcast one value.
The ARM64 executable uses Cranelift vector instructions and the Wasm backend
emits SIMD128. Arithmetic wraps within each lane. Some operations require more
than one instruction, including 64-bit lane multiplication on ARM64.

`cmp_eq`, `cmp_gt`, and `cmp_lt` produce all-ones or all-zero lanes. For
byte vectors, `group.eq_mask(U8x16.splat(tag))` compares the lanes and
returns a U64 whose low 16 bits identify matching byte positions. `select` selects bits from two
vectors. Other operations include wrapping add/sub/mul, bitwise operations,
unsigned min/max, lane lookup, reversal, and wrapping horizontal sum.
For `table.swizzle(indices)` on `U8x16`, each output lane reads the table
at the corresponding unsigned byte index. Indices 16 through 255 produce
zero. A lane can be selected more than once. For example, a table containing
the ASCII hexadecimal digits can encode 16 low nibbles at once.
`load` and `store` use a slice of the lane type and check the entire range.
`load_words` and `store_words` use two U64 elements.

On little-endian ARM64, `pairbits` can replace a word extracted from a
constant swizzle with an even or odd shuffle of 8-, 16- or 32-bit lanes.
Every selected byte must agree. Other users still get the full swizzle,
including any zero lanes. The same bounded pass can turn a word repeated
by multiplication into a lane broadcast when all its input bits fit in
one lane. It leaves checked multiplication and the carry case alone.

`U8x32` and `U8x64` hold two ordered halves. All three byte widths offer
`chunks(input)` for complete vectors and `remainder()` for the final slice.
`load_partial(input)` reads at most one vector, zero-fills missing bytes and
returns the vector in `data` with a `valid` mask. Call `matches(byte)` on
the partial value to exclude padding even when searching for zero. Calling
it on `data` includes the padding. A `ByteMask` iterates matching offsets
in increasing order. Its `all()` tests only active lanes and returns true
for an empty input.

`import word` provides scalar `a.widening_mul(b)`, returning both U64 halves
of the product. `import foldhash` provides `foldhash(bytes: &[U8])`. It uses
the existing checked `read_le64` byte-slice operation and matches a single
64-bit little-endian upstream fast write with per-hasher seed `U64::MAX` and
the fixed shared seed. Run `scripts/bench-foldhash.py` with Python and the path
to a built compiler to benchmark the executable.

For a standalone vector-ABI object, use
`witchyc build-object examples/native-simd-object.wy -o add.o`. This entry
point accepts functions with same-shape vector parameters and result, and a
single return expression using binary vector operations. It selects native
source branches for the host before invoking Clang for ARM64 Advanced SIMD
or x86-64 SSE2. Full native guest executables use the targets documented above.

#### Wide byte batches in standalone objects

The original 128-bit functions retain their by-value vector ABI. A standalone
function over `U8x32` or `U8x64` uses a batch ABI so the caller can amortize
CPU selection over the whole array. For example,

```witchy
fn classify32(a: U8x32, b: U8x32) -> U8x32:
    return a.cmp_gt(b).bit_and(a)
```

exports the following C interface.

```c
void classify32(unsigned char *out, size_t count,
                const unsigned char *a, const unsigned char *b);
```

Each pointer covers `count` consecutive vectors of the declared width in
bytes. No alignment is required. The caller provides valid readable inputs
and writable output. Exact in-place operation is supported. Otherwise output
must be disjoint from each input. Zero count permits null pointers. The
supported operations are unsigned `cmp_gt`, `cmp_eq`, `bit_and`, `bit_or`
and `bit_xor`. A true comparison sets every bit of its byte.

On x86-64 the entry point queries Clang's CPU feature support once per
batch and selects an AVX2 function with 32-byte registers when available.
Link with the normal C compiler driver for its CPU support library.
The baseline x86-64 and ARM64 paths use 16-byte pieces. Ordinary Witchy
executables and Wasm still use the portable split representation for wide
vectors. They have no dependency on the batch ABI.

### Packed binary64

`import simd` exposes `F64x2(low, high)`, `F64x2.splat(value)`, and the
`low` and `high` fields. `add`, `mul`, and `div` apply the corresponding
binary64 operation independently to each lane. They use the same rounding
and exceptional-value rules as scalar `F64`, including signed zero and
division by zero. NaN payloads are unspecified. There is no reassociation
or fused multiply-add in these operations.

On ARM64 native targets the backend emits packed operations. The public
methods use two scalar operations on Wasm, so they work with the scalar
Wasmtime profile. Like the integer SIMD records, these values currently
use a two-word language representation. Keeping them in vector registers
across operations is an optimization opportunity.

`benchmarks/witchy/parts/spectral-paired.wy` is a paired-row experiment.
Each lane accumulates one output row in the original summation order.
The default spectral benchmark keeps the scalar implementation.

In a macOS ARM64 comparison at n=1000, both programs printed
`1.274224148`. An instrumented build compared all 2,000 final vector
elements bit for bit. The Wasmtime fallback printed the same result.
ARM64 disassembly shows `fdiv.2d`, `fmul.2d`, and `fadd.2d`, each
emitted twice in the paired loop as it computes the two result words.

Seven alternating samples after warm-up gave these launch-to-exit
medians. Runtime ranges were wide on the shared host.

| Variant | Cached-proof build | Runtime | Runtime range |
| --- | ---: | ---: | ---: |
| Scalar | 162.1 ms | 118.9 ms | 89.2–225.0 ms |
| Paired | 164.2 ms | 1569.6 ms | 824.2–2246.4 ms |

The paired loop also uses checked index and denominator arithmetic,
while the scalar version proves some of those checks redundant. This
comparison measures the complete implementations, including those
differences and the cost of packing and extracting lanes.

The two-result packed primitive replaces the original pair of single-lane
intrinsics. It receives four binary64 operands and emits one vector
instruction before extracting its two results. The same primitive emits two
scalar operations on Wasm. ARM64 disassembly of the paired benchmark now
shows one packed divide, multiply and add each. A fresh interleaved
comparison (nine measured runs per variant) took 137.3 ms for scalar,
938.0 ms for the original paired variant, and 847.0 ms for the new one.
The original and new paired runtime ranges overlapped on the shared host.
This change preserves the existing two-word layout and calling convention.

#### Register-resident floating-point pairs

Native lowering now carries a record with exactly two binary64 fields in
one vector SSA value when the local has no address. Internal function
parameters and returns of that shape use a vector carrier. Addressed values,
arrays, and enclosing aggregates still use their declared memory layout.
When an operation consumes the two matching projections of one local, it
uses the existing vector value. Equal SSA operands use one broadcast.

On macOS ARM64 a pair of running sums can use separate registers after
inlining. Packing a quotient into a pair can make both sums wait for
the later division operand. Both division inputs must already come
from scalar values. The cost model looks for two integer-to-float
conversions where one integer feeds the calculation of the other
through one or two arithmetic operations in the update block. One
division can begin while the other divisor is being formed. Independent
conversions and ordinary floating-point pairs keep their packed
arithmetic. The private argument and result conventions stay unchanged.

The rewrite needs one incoming seed and one update, both passed by
unconditional jumps. It checks all uses, including branch arguments and
unreachable blocks. A whole-pair consumer, another use of the quotient
or update, a vector memory operand, a call in the update block, or an
extra predecessor keeps the original loop. Either ordering of addition
or subtraction retains the source operand order. Each lane takes its own
seed and processes the same terms in the original sequence. No input load
is split or moved. An empty iteration range returns the original bits.

Only functions with at most 512 CLIF instructions qualify. Validation
uses up to 4,096 visits per function. The module budget of 32,768
visits covers both the candidate search and validation. The compiler can
replace one pair per function with up to eight scalar projections.
The `pairfolds` report
records `scalar-divide-fold` for a successful split. Disable just this
decision with `WITCHY_NATIVE_OPT_DISABLE=pairfolds`. Disabling all
pair arithmetic can keep the sum in a vector while performing scalar
operations, which adds lane transfers.

At n=1000, the scalar, paired-scalar and paired-SIMD builds printed
`1.274224148`. A separate instrumented run compared all 2,000 final
vector elements bit for bit across the three versions. The paired Wasm
build uses scalar arithmetic and printed the same result in Wasmtime.
To reproduce the native control, change the `static if` backend comparison
in `parts/spectral-paired.wy` from `.Native` to `.Wasm` in a temporary copy.
The two paired variants share denominator arithmetic, input reads, loop
checks, and output stores. The original scalar benchmark uses its original
proved per-row computation.

| macOS ARM64 variant | Cached-proof build median | Runtime median | Runtime range |
| --- | ---: | ---: | ---: |
| Original scalar | 129.1 ms | 61.7 ms | 56.7–79.9 ms |
| Paired scalar | 132.0 ms | 59.2 ms | 50.6–62.8 ms |
| Paired SIMD | 138.9 ms | 53.6 ms | 44.1–65.1 ms |

Seven build and eleven runtime samples per variant, rotating run order after
warm-up. Runtime is launch to exit. The shared host's runtime ranges overlap.

Disassembly shows one `fdiv.2d`, one `fmul.2d`, and one `fadd.2d` in the
hot loop. The last updates `v4` in place, with no helper call, accumulator
spill, or lane extraction before the backedge. The denominators still need
two integer-to-float conversions and one pack, and the shared input needs a
broadcast. Remaining scalar work includes overflow branches, constant
integer division lowering, and reloads of the slice header. The two lanes
are extracted once outside the inner loop for the checked output writes.

#### Proved arithmetic and scaled loads

The native backend now uses the same admitted arithmetic coverage and
counted-step facts as the Wasm emitter for unsigned additions,
subtractions, and multiplications. Other arithmetic retains its checks.
Slice headers without an address stay in SSA, and power-of-two strides
are expressed as shifts that ARM64 can fold into an indexed load.

The paired spectral benchmark computes denominators by recurrence. It
selects the transpose-dependent offsets outside the inner loop and
proves the recurrence stays in range. At n=999 and n=1000 all final
vector elements matched the scalar benchmark bit for bit in both paired
modes. Wasmtime also matched the expected output at n=1000. A false range
invariant was refused and an unproved overflowing addition still trapped.

The native SIMD inner loop has a single scaled input load, two
integer-to-float conversions, and one packed divide, multiply, and add.
It has no denominator overflow branches, transpose branch, helper
calls, or accumulator spills. The denominator pack, input broadcast,
and scalar recurrence updates remain.

| macOS ARM64 variant, n=1000 | Cached-proof build median | Runtime median | Runtime range |
| --- | ---: | ---: | ---: |
| Paired SIMD before the lowering audit | — | 49.01 ms | 43.34–52.18 ms |
| Original scalar with current compiler | 109.47 ms | 49.18 ms | 44.42–56.60 ms |
| Matched paired scalar | 116.90 ms | 55.31 ms | 50.98–59.59 ms |
| Paired SIMD | 110.44 ms | 34.19 ms | 28.18–35.73 ms |

Seven build samples and eleven launch-to-exit runtime samples per variant,
rotating order after warm-up. The before/after row includes both native
lowering changes and the proved denominator recurrence.

#### General lowering and bulk byte paths

The compiler follows worker calls, including task entries and destructors,
to determine which console streams workers can reach. A stream confined to
the launching thread can skip the runtime stream mutex. Input and output
are decided separately. Foreign calls or unresolved worker calls keep both
streams synchronized. Grant checks, output rendering and flush rules still
apply. The [buffered console adapter](wasm-bufio.md) lets callers work on
larger chunks.

When only the launching thread can print, the native runtime batches
small redirected writes into a 16 KiB buffer. Single bytes and borrowed
byte slices use the same append path. The runtime consumes the slice
before returning and keeps only the copied bytes. It drains pending bytes
before large writes, normal shutdown, and the optional sandbox timing
trailer. Process exit can flush only a complete published prefix. Terminals,
streaming output, plain rendering, shared output and stderr keep their
existing paths. Use `--stream-output` for interactive pipe protocols.

If every input operation is a byte read and workers cannot read, the native
inliner can put the fast path in the caller. All readers share one 8 KiB
buffer in the executable. A refill checks the grant and accepts a short
read immediately. A zero-length read yields the usual 256 sentinel.
Mixed readers keep the runtime cursor so a block read can drain bytes
fetched by an earlier byte read.

After inlining, a loop that appends unchanged bytes with or without
delimiter tests can copy several bytes per iteration. The compiler checks the original
grant, the bytes already read, destination capacity, address overlap
and any state that controls the ordinary path. A group of 16 ordinary
bytes needs one vector load and store. A separate walk can prove that
a separator only advances the input cursor. Groups of these separators
need no access to the destination. Mixed groups keep both cursors in
registers and append only the retained bytes. An ordinary prefix of
eight to fifteen bytes uses two overlapping word copies that both
stop before the delimiter. If that delimiter is a proved separator,
the next group starts at the following byte. Any other delimiter
resumes the original path at that byte. Growth, short tails, refills
and errors also stay on the original path. An additional observable
update on the ordinary path prevents this transformation.

If a loop repeatedly calls a private function that dispatches on two to
four literal bytes in an immutable shared byte slice, the caller can pass
a bit mask of matching positions. The callee skips positions where its
only work is a checked in-bounds read and a unit cursor step. At a match
it runs the original branch, including early returns. Slices longer than
64 bytes and calls without an index use the scalar path. The parameter
is private and never added to a task adapter.

A repeated call can also classify a byte window using a literal passed
to the enclosing function. After verification, the compiler follows the
helper's path for bytes unequal to the constants it tests. It records
each prefix that might change the result. For a wider window it must
also follow every recorded prefix and prove the same result whenever
the next byte misses. The evaluator admits only bounded work on local
scalars, shared bytes and known control flow. A possible trap or effect
on the path being replaced rules it out.

The caller passes one private mask word. A one-, two- or four-byte
read at the cursor can select a proved result only if the whole window
is in bounds and its mask bit is set. The compiler clears the bit for
every exceptional prefix, so a hash collision keeps the ordinary call.
Dynamic arguments, short tails and unsupported literals also keep that
call. Arguments still run once in their original order. The extra word
requires no runtime allocation and never crosses a task boundary.

The compiler considers at most 128 literal arguments of up to 64 bytes.
It tracks at most 16 exceptional prefixes per width with a total module
budget of 131,072 work units. The first 32,768 units are reserved for
the shorter windows. The scan report identifies the selected width as
`byte-path`, `byte-path2` or `byte-path4`.

After verification, a private function from one byte to an unsigned
integer with enough branching can become a table lookup. The compiler
evaluates all 256 inputs under a fixed work limit. Every path taken must
produce a result in the range 0 through 255 using only
supported operations and in-bounds reads of known literals. An unresolved
load, effect, possible failure or exhausted budget keeps the call. Lookup
still evaluates the caller's argument once.

On ARM64, a byte map can use the same verified table in vector registers.
Start with the input or a constant. If all differences fit in at most
four 16-byte pages, each page supplies its own XOR correction using a
byte shuffle. Out-of-page indices contribute zero. The compiler checks
all 256 results before selecting the representation. Other tables and
baseline x86-64 use the scalar lookup.

After inlining and scalar simplification the compiler revisits byte
counts. A helper may return the updated total or a zero or one to add to
it. The loop must advance by one under an unsigned extent test, read one
byte and have only the index and total as changing arguments. The base,
extent and comparison operand must be invariant. A surviving bounds check,
another possible failure, a store or a call keeps the original loop.

The fast path checks for a full 16-byte chunk and enough room in the
accumulator for every remaining byte to match. It checks that a dynamic
comparison operand fits in one byte before narrowing it. The scalar loop
handles the tail and every failed guard. The typed and post-inline loops
use the same exact lane count. See the `latecounts` report or disable
this step with `WITCHY_NATIVE_OPT_DISABLE=latecounts`. The `scan` switch
covers both stages. The pass examines expanded bodies of up to 2,048
instructions and adds at most four prefixes per body within the shared
expansion allowance and a 131,072 instruction module budget.

An in-place traversal can exchange two 16-byte chunks while applying
independent total byte maps at each end. The compiler checks the slice
extent and the distance between the cursors before the first wide
access. Both loads precede either store. Inclusive and exclusive right
cursors have separate entry tests. Invalid bounds, overlapping chunks,
and the remaining center run the original scalar code. This uses the
existing `maps` switch and charges the map expansion budget.

A known argument can select a constant result from a larger leaf that
dispatches to static data. This also handles text literal lookups when
unrelated strings enlarge the dispatch. The compiler follows at most 16
blocks and admits only pure tests, addresses and constants. It copies
the selected values, remaps their symbols and charges the original
logical frame. This requires both `literals` and `specialize`.

Before inlining a one-argument leaf that selects static data, the
compiler can recover a literal carried by nested loop parameters. Every
incoming path must copy the same entry definition. A forwarding cycle
alone provides no evidence. The query shares the guard pass’s incoming
value check. It searches up to 16 parameters and budgets 64 predecessor
visits per caller of up to 128 instructions and 48 blocks. It changes
only the call operand and leaves the original evaluations in place.

When a private helper immediately tests a two-word result and its caller
does the same, `tagcalls` can expose both tests to edge simplification.
Try constant specialization first. Otherwise, consider a wrapper of at
most 32 instructions with one direct call to an eligible leaf. Both
bodies must already be available and free of explicit stack slots and
globals. They must fit 64 instructions together and the caller's
remaining instruction and logical frame budgets. Checking the wrapper
uses the specialization visit and clone budgets. The inliner copies
the original arguments and operations in order. It assumes no meaning
for the first word. Only subsequent analysis can eliminate a branch.

For a private sum larger than four words, `armresults` lets a constructor
write the tag and only the active payload into the usual return slot.
A match reads the tag first, checks it, then loads only the fields of
the selected binding at their typed offsets. This uses the little-endian
payload layout. A tail call can forward the slot without opening it.
The original frame charge, evaluation of the payload, drop paths and
invalid-tag trap are unchanged.

Every reader must immediately match the result or return it unchanged
to another such reader. A saved result, unknown use, task adapter or
caller needing a full value propagates full demand back through all
tail returns, including cycles. This shares the bounded private result
graph, skips plans above 4096 instances and requires `tagcalls`. The
signature report records `return=active-arm`. Checked builds keep the
ordinary result layout.

After an inlined result tag changes control flow, a bounded second
look at the result slot can forward active fields. Each load needs
one dominating store of the same type and range along a single chain
of reachable predecessors. Unknown writes, calls, fences, overlapping
stores or a second incoming edge stop the search. This requires
`revisit` and shares the field promotion budget.

For a small branching recursion, the inliner can expose the base case at
both direct self calls. The entry must branch to disjoint straight-line
returns. One arm makes exactly two self calls and the other makes none.
No other calls, stack slots or globals are allowed. A short integer test
made only of constants, comparisons, masks and integer conversions can
repeat. In that case the inliner copies the base case and calls the
original function on the other path (`recursive-base`). When the prefix
reads memory, writes or can fail, it copies one complete level instead
(`recursive-step`). Every argument is still evaluated once, in order.

The compiler inspects at most five blocks, 64 instructions and 128 values
per candidate, with up to eight parameters and two result words. Both
copies must fit the specialization and logical frame budgets. Each copy
uses the original full frame charge. The inliner never descends into the
copies. See the `specialize` report or use
`WITCHY_NATIVE_OPT_DISABLE=recursion`.

Before inlining, a direct self call immediately returning all of its
results can instead jump to a new loop header. It carries only the
arguments that change. The original entry parameters and loan roots
keep their identities. Mutual recursion, calls with pending cleanup and
indirect results stay on the ordinary path. The pass skips functions
with stack slots or globals and modules with explicit task stacks,
foreign operations or disabled private argument planning. Small
branching builders and cheap branching arithmetic can keep the
base-case strategy above.

One return site may add a previously evaluated unsigned 64-bit term
to the recursive result and trap on carry. The loop accumulates the
terms and remembers any carry. Since all terms are nonnegative, some
addition overflows exactly when the mathematical total including the
base result exceeds the maximum. The loop waits until a normal base
return to test for failure at that same source site. This preserves
earlier writes, traps and divergence, including when a partial sum
already overflowed. Other recursive calls, for example a left subtree
needed to compute the term before visiting the right, still execute.

When all base results are positive constants, reaching the maximum
partial sum guarantees overflow on the final addition. In that case
the loop can saturate at the maximum and omit the separate carry. A
zero or unknown base result keeps the carry because the exact maximum
can then be a valid answer.

At most four calls and sixteen normal exits can change in one body,
with limits of 512 instructions, 1536 values, twelve arguments and
two direct result words. Charge work and growth to separate module
budgets before changing the body. See `tailcalls` in the optimization
report or use `WITCHY_NATIVE_OPT_DISABLE=tailcalls` to isolate the
rewrite. Disabling recursion or selective inlining also turns it off.

The private argument walk records at most 256 calls returning sum
types. When a later caller would be lowered before a shared wrapper,
up to 32 small wrappers can move just after their leaf dependencies.
This changes availability only. The same CLIF shape and cost checks
apply to each call. The compiler releases the scheduling hints before
lowering any bodies.

For descending loops, a cursor with a stable initial limit stays below or
equal to that limit if every back edge subtracts a positive constant and
the loop guard excludes underflow. This combines with a strict comparison
against the cursor to bound a second index. A repeated guard can also use
equal loads along a single path with no intervening call, write or fence.

Unsigned minima and maxima bound the chosen value against both operands.
Range analysis recognizes the operations, selects and two-arm branches
that join before select formation. Each arm must have one entry, jump
to the same merge and supply the corresponding value. Repeating the
same addition or subtraction on the same SSA operands produces the same
low word even if it wraps. Proving the arithmetic safe is a separate step.
For a slice ending at `start + min(length - start, count)`, the compiler
can use `start <= length` to prove the addition safe and both parts of
the slice check false. An unknown comparison keeps the combined trap.
These facts share the existing 24-bound limit and cost at most 4,096 work
units per function and 65,536 per module. Set
`WITCHY_NATIVE_OPT_DISABLE=choicebounds` to omit them.

The `joinbounds` analysis translates a requested unsigned comparison or
checked addition or subtraction through the actual arguments of a forward
join. For instance, different branches can each establish that the selected
count is positive before a common decrement. Every edge must prove the
same conclusion, including both arms when they share a destination. An
unknown edge, a later latch or exhausted budget prevents publication.
The analysis can still reuse a dominating equality between two extents
inside a loop when checking the same index against both original extents.
It considers bodies of at most 768 instructions, up to eight incoming
edges, four goals per join and sixteen per function. It has a separate
65,536-unit module budget and requires `choicebounds` and `joined`.
Use `WITCHY_NATIVE_RANGE_REPORT` to inspect individual proofs.

An entry loop may carry an integer field of an exclusive record loan
through branches and back edges. The first read must be unconditional
and stay after every effect before the loop. Subsequent stores must
target that same field, with matching width and memory flags. All
stores stay in place so an early exit observes the same state. Owner
fields, unknown stores and calls other than synchronous console output
block the rewrite. The compiler examines at most 384 instructions and
96 edges in one function. Use `fieldcycle` to disable this forwarding.

For more complex control flow, `statewords` can carry two initialized
words, plus a third for a collection descriptor on the same exclusive
loan. The compiler derives eligible offsets from the checked record
layout. It rejects ambiguous writes and owner exchanges and checks
separate payload stores against loan provenance. It preserves separately
proven nontrapping loads. The limits are 640 instructions, 128 blocks,
160 edges, eight loop headers and four refresh sites per field.

After selecting a modified field, the compiler can carry a stable field
of the same loan. Hoisting its read to entry requires that the read
dominate a backedge, with no overlapping writes or reborrows. The field
must be initialized even on a zero-trip path. For a descriptor this can
include the direct allocation handle of plain elements. A synchronous
call that may change the handle requires a fresh value before its next
use. The compiler can refresh related words together on the refill edge
when the loop has a path around the call. Inactive payloads and padding
remain ineligible.

The `publish` step can defer writes to one initialized scalar on this
path. It requires a dominating store, proof that other memory accesses
are disjoint and a known value at each observer. It writes the scalar before
calls and returns and on the failing edge of conditional traps. The
limits are two refresh sites, twelve conditional traps and eight other
observers. Other stores stay in place. Disable this step with
`WITCHY_NATIVE_OPT_DISABLE=publish` or the broader `descriptors` switch.

Loop optimization checks for remaining calls when inlining has left
unused function declarations in a body of at most 640 instructions.
For larger control-flow graphs, the initial and revisit passes can
track up to sixteen blocks containing calls. Each loop containing any
of these blocks, including a call inside a nested loop, keeps the
conservative cost decision. Other loops in the function remain eligible.
Look for `loop-local` and `crosses-call` in the `induction` report.
Once a field becomes a loop argument, induction analysis can run once
more on a call-free body to combine equal recurrences. It checks the
seed and every backedge again. This step adds no new strides or branch
placement proposals. Look for `no-live-call` and the `post-state`
stage in the `induction` rows. The call checks share a 65,536
instruction module budget. The recurrence analysis spends the existing
induction budget. Use `WITCHY_NATIVE_OPT_DISABLE=repriceloops` to
restore the earlier eligibility rule and skip the extra visit.

When induction analysis forwards a loop argument, the existing
`columns` walk in reverse postorder can forward it through a chain
of joins. The same SSA definition must reach every incoming edge,
including both arms of a conditional and disconnected predecessors.
Its defining block must strictly dominate the join. This removes
arguments without moving evaluations or traps. The walk handles up
to eight incoming edges and twelve parameters per join, charging
comparisons to the existing work budget. The post-inline report
records `/forward=`. Use `WITCHY_NATIVE_OPT_DISABLE=forwardjoins` to
disable this rule independently. Disabling `joined` also turns it off.

After inlining, a local address can still be an argument to a join
even though the last call borrowing it now takes the word directly.
For up to four private slots of at most 64 bytes in a body of at most
384 instructions, `forwardjoins` can remove such a column when the same
address dominates every incoming edge. Only then does `captures`
recheck initialization, overlapping accesses and escape for the whole
frame. A loop's register-pressure refusal still applies. This retry
requires `recordtemps`, `fragments` and `revisit`.

Range analysis accepts a loop bound either as a header parameter or
as its original value defined in a strict dominator. For a checked
unsigned subtraction such as `limit - index`, it substitutes each
incoming argument and retains the exact dominating operand. Every
entry and backedge must establish that the subtraction succeeds.
A value computed in the header, an unproved initial cursor or an
oversized step cannot justify deleting the check by this rule.

With no workers, worker pools or foreign code, an eligible byte write
can append directly to the runtime's existing 16 KiB output buffer.
The launcher enables that path only for buffered, nonterminal stdout
with an exit handler. The generated code checks the grant, byte range
and remaining space. A failed check executes the original call, as do
streaming output and stderr. To limit code growth it only expands writes
inside the layout interval of a backwards jump or conditional branch.
This includes a branch back to its own block. The compiler lowers at
most four sites per function after the other passes have seen the
original output effects.

With workers, the same optimization requires the checked worker call
graph to exclude output and the program to contain no foreign code.
A worker can still exit the process. On ARM64 the sole producer loads
the length atomically, writes to the unpublished suffix, then publishes
its new length with an atomic store. The exit handler can read a
complete prefix and leaves that prefix occupied. Only the producer
can drain and reset a full window.
On x86-64 the runtime retains its release store because the backend
would add a full fence for every byte. Use `workeroutput` to disable
lowering with workers or `byteoutput` to disable both variants.

On both architectures the compiler can combine an adjacent slice
write and byte write to the same grant into one call. Only constants
and a repeated plain load of the identical grant may intervene. The
runtime checks available capacity once, then publishes each completed
prefix separately. Original call boundaries remain on the slow path
for streaming, terminal output, stderr and a full buffer. The
`outputpairs` switch disables this combination. The `byteoutput`
and `workeroutput` rows distinguish single writes and pairs.

Use `WITCHY_NATIVE_OPT_REPORT` to inspect the stream and byte-table
decisions. For local comparisons, `WITCHY_NATIVE_OPT_DISABLE` accepts
`stdio` (shared streams), `byteinput` (runtime cursor), `inputruns`
(scalar appends), `indexes` (scalar dispatch), `bytepaths` (ordinary
helper calls), `bytetable` (ordinary byte classification) and
`descending` (omit the countdown proof).

The optional report formats and flushes each row together so that
a write failure reaches the pass that produced it. The post-inline
`captures` timer starts after `linear` finishes its own report.
Leave reporting off when measuring compilation speed.

#### Private returns, temporary pointers and conditional counts

The private signature plan can return a three- or four-word sum in integer
registers on ARM64. This is useful for larger callees and loops that would
otherwise write the tag and payload to a caller's stack slot. Projected
results, task adapters, suspending functions, foreign programs and public
entry points retain their existing plans. Calls still charge the logical
space for the result. The signature report records `return=registers(N)`.
Use `WITCHY_NATIVE_OPT_DISABLE=widereturns` to disable this choice.

A raw pointer local can stay in SSA when its own address is never taken.
The pointee keeps the same storage, alias rules and proof requirements.
The `temporaries` switch also controls this promotion.

The `increments` transformation turns a conditional unit increment of an
unsigned word in SSA into a checked addition of zero or one. It evaluates
the condition once before reading the counter. A false predicate cannot
overflow. A true predicate keeps the original failure site. Stores through
an address and branches with other effects retain their control flow.

The range pass uses the zero low bits of an integer product or left shift
to bound its unsigned value. Multiplying by eight, for example, leaves
room for an addition of up to seven. Any overflow check on the
multiplication itself remains independent. These facts apply to the low
word even when the source program explicitly requests wrapping arithmetic.

#### Constant fields and initialization

Private calls can omit fields that have an all-zero representation in
every incoming argument. The ordinary input plan still accounts for every
field use. For an immutable scalar record without an address or vector
carrier, the compiler intersects the zero-field masks of the constructors
and follows whole-parameter forwarding. Task adapters and unknown sources
break the inference. Each argument is evaluated in order before the call.
The callee reconstructs the omitted words as zeros. This analysis uses
the existing expression budget and requires `calls` and `computed`.

A local or parameter with one scalar field can use the same SSA
representation as a scalar pair. This keeps the field visible to
comparisons and address calculations, including for a move-only index.
The local must have no exposed address. Borrowed storage, call layouts,
ownership checks and logical frame charges are unchanged. Disable
single-field promotion with `WITCHY_NATIVE_OPT_DISABLE=recordcopies`.

When a whole large local initializes a proven vacant allocation cell,
the native compiler can copy consecutive runs of fields directly in
chunks of up to 16 bytes. Each load can be followed by its store.
The copy skips padding. Replacement, computed inputs and checked
allocation transitions keep the ordinary evaluation order. Disable
the large record path with `WITCHY_NATIVE_OPT_DISABLE=recordcopies`.

For a dense constant object of two, four or eight bytes, the compiler can
combine its fields into one little-endian store. The inliner and stack
promotion first see the original field widths. A bounded late check
reconstructs the address, constants, flags and contiguous offsets from
the remaining instructions. Removed or changed stores cancel the plan.
When all bytes are equal,
a proved range fill can use the runtime byte fill with the original byte
extent. Padding, unknown lanes and nonuniform fills keep the corresponding
ordinary operations. The allocation, failure path and logical sizes stay
intact. The `pairs` report records `constant-store` and `byte-fill`.
Disable both initialization steps and the zero argument analysis with
`WITCHY_NATIVE_OPT_DISABLE=initializers`.

#### Bounded arithmetic loops

Small loops over fixed arrays can be expanded when the compiler can
evaluate their induction variables and bounds in advance. This includes
triangular nests. The whole expansion must fit before lowering starts.
Constant offsets then expose individual fields to store forwarding.
The `fixed-indirect` case also accepts checked indices read from a
slice or an array and short conditional updates. It expands at most
four iterations within 192 work units. Each copy evaluates its own
address, guard, check and store in source order. Repeated indices can
observe earlier writes. A branch that changes the simulated induction
variable or bound rules out this expansion.
In a single block, final disjoint stores into one exclusive plain-data
loan can be grouped by offset. A possible trap, load or other effect
ends the group.

For straight-line updates through up to four direct plain-data loans,
the compiler estimates how many integer and vector values stay live
across the same stores. It can delay loads and pure computations until
their first user or the first overlapping write. Shared inputs may alias
each other. Each write must use an exclusive loan. The compiler checks
every offset and width, preserves partial overlaps and keeps store order.
A call, trap, fence or unknown address prevents scheduling in that
block. Within a function of at most 32 blocks the scheduler can inspect
up to four large blocks, including loop bodies and conditional arms.
It moves no instruction across an edge. Live outputs are due before
the terminator. The threshold on ARM64 is twelve overlapping intervals
in either register bank, with at least 24 reads for the floating-point
case. On x86-64 these thresholds are ten and sixteen. Limits are 96 reads,
64 stores and 2,048 instructions in the layout. Inlining and unrolling
can leave unused instruction numbers. Both allocated instructions and
SSA values are capped at 3,072 and the full scan is charged to the
budget. The `pressure` report shows `live-int` and `live-vector`.
Disable it with `WITCHY_NATIVE_OPT_DISABLE=pressure`.

On ARM64 and x86-64 the scheduler can pair adjacent F64 and I64 fields.
The integer path covers wrapping addition, subtraction and bitwise logic.
Each candidate block must read the original state and write disjoint
results. A loop or conditional arm can qualify independently. Both
producers in a pair must be local to that block. A common scalar can
come from a dominator. Scalar results used on outgoing edges remain
available through lane extraction before the terminator.
Starting with pairs of stores, the compiler checks operand order and
lane correspondence back to the loads, including scalar broadcasts.
An early scalar use can prevent packing. Extracting a lane leaves the
scalar calculation in its original order, including reductions. At
least two pairs of stores and four pairs of arithmetic operations must
qualify. The pass stops at 160 pairs and 24 levels. The `pressure`
report includes `paired=` with the number of store pairs. Disable
packing with `WITCHY_NATIVE_OPT_DISABLE=fieldpairs`.

On little-endian ARM64, a verified uninitialized cell of up to sixteen
fields can use register-pair stores for adjacent eight-byte words.
The compiler checks each offset and width. It leaves padding untouched
and writes narrow fields and unpaired words separately. All operands
are evaluated first. Allocation checks and replacement keep their
existing paths. A short inlined arm can include the integer pair
adapter, with its full cost charged to expansion. Inspect
`initialized=` under `pairs`. Set `WITCHY_NATIVE_OPT_DISABLE=widepairs`
to restore the original limit of two to four contiguous words.
The `storepairs` switch disables paired allocation initialization.
The original two-word token initialization responds to `pairs`.

The `frames` pass can also drop an earlier initializer of a private
stack slot when later stores in the same block cover all its bytes
before any observer. An overlapping read ends the fact for that
interval. A call, trap, fence or unknown address ends all facts.
Source expressions and logical frame charges are unchanged. This walk
tracks at most 32 intervals in bodies of up to 2,048 instructions
and 64 slots. See `overwritten` and `folded` in the frame report.
Disable the walk with `overwrites`, `frames` or `initializers`.

A caller can carry a changing stack word in SSA across direct calls
that borrow it. For an immutable U64 or I64 loan the compiler checks
each use in the lowered callee, after inlining. Only plain full-word
reads at offset zero and block arguments with a single proven origin
qualify. Returning the pointer, forwarding it through a surviving call,
or permitting an unknown store rejects that argument. The caller retains
the stores, call and borrow. Only its own reloads from the exact private
slot disappear. The same initialization and join limits apply as for
capture promotion. Each side is limited to 512 instructions, with up to
128 summaries and 65,536 instructions per module. Look for `loan-read`
under `captures` or disable the transformation with `loanreads`.

The scalar pass numbers stack addresses and ordered shifts along with
other integer operations. A later load can reuse a completed read if the
first dominates the second and their address, offset, operation, result
type and memory flags agree. The compiler follows forwarded arguments
and combines constant field offsets. It checks every intervening path,
including loop backedges. Stores in disjoint regions preserve the read.
Within one known region, ordinary accesses at constant offsets from the
same pointer must have disjoint byte ranges in both directions, accounting
for wraparound. For two single bytes at the same displacement from a
common base, a dominating equality or inequality test can establish that
the indices differ on the store path. The chosen edge must be the sole
entry into its successor. This checks at most twelve dominators within
the existing path budget. It never treats distinct indices alone as
evidence for wider stores. Calls, synchronization and volatile accesses
block reuse. The first read stays at its original failure site.

This runs during scalar simplification and its bounded revisits, so
guard removal and branch conversion can use the result before code
generation. A fixed table has 32 buckets. Each holds two packed instruction
IDs, so an unrelated load can share the bucket with a still useful
descriptor read. A hit only suggests a candidate. Each query checks at
most 64 instructions and edges across at most 12 work items. The
extra path budget per walk is at most twice the instruction count and
comes from the remaining scalar budget after reserving range queries.
Look for `reuse-read` in `scalar` and `revisit` rows. Disable address
numbering and read reuse with `WITCHY_NATIVE_OPT_DISABLE=readreuse`.

With `ownerfields`, two direct allocations of plain data at distinct
fixed offsets in an exclusive record get separate alias regions.
For example, a write to a row preserves the previously checked byte
in a separate occupancy buffer. A store to that byte invalidates it.
Shared loans stay in their common region. A possible write to an owner
field prevents annotation. A call without a proven empty write set or
a fence merges the payload regions for the entire function. Calls still
fence load reuse. Direct writes to the hidden output can stay untagged
only in a final sequence of result stores with no later memory access
before return. Each remains a barrier. The existing limits on memory
accesses and the product of blocks and regions apply. Use
`WITCHY_NATIVE_OPT_DISABLE=ownerfields` to restore one payload region
per exclusive root and the earlier indirect result handling.

For a verified replacement, `payloads` lets the backend drop unused
reads of the old cell just as for a get or take. The input is evaluated
before the store. A live previous value and any cleanup still run.
Checked builds keep the original range and initialization checks.

In functions containing calls, `bitfacts` can also test an equality
or inequality between a constant and an offset, a shift or a
zero-extended scalar. A biased bit field may exclude a sentinel.
The ordinary width and wrap rules and the existing range budget apply.

After scalar forwarding the guard pass checks up to sixteen conditional
traps against dominating integer comparisons. It can match equivalent
loads in a read-only function, in a region with no writes or using the
same path check. This pass leaves the loads in place and removes a trap
only when the comparison proves success. A known failure stays at its
source. The `guards` report records `proved-check` decisions and counts
them in `folded`. Disable this step with `WITCHY_NATIVE_OPT_DISABLE=guardchecks`.

For an unsigned sum compared with a limit, the same guard walk can
combine up to eight branch or trap outcomes after forwarding. For example,
if a window of width `w` fits at `start` and `lane < w`, the access
at `start + lane` is in bounds. A comparison with `length - w` only
establishes a window after the compiler proves that subtraction cannot
wrap. The proof uses the mathematical sum and keeps overflow checks.
It can follow up to 24 predecessor steps through inlined helpers, charging
each edge. An aliased condition can use the same longer walk to find
a dominating test after value reuse, even when several inlined calls
intervene. Both checks use the original control flow and stop at the
shared work limit. Look for `bounded-offset` for the window proof or
disable both extensions with `WITCHY_NATIVE_OPT_DISABLE=boundinputs`.

At the end of private lowering, `retguards` can preserve these checks
across calls returning two words. A callee may establish that its
second result compares a particular way with a borrowed record field,
or that the byte it indexes in an owned buffer is zero or nonzero.
Every reachable return of the same first word must establish the same
relation. A directly forwarded pair carries only the callee's facts,
translated to the wrapper's own checked arguments. An unclassified
exit, possible nonlocal write, or unknown call prevents publication.

A caller must test that exact tag, pass the same storage, and reach
the comparison along a single path without interference. The compiler
only retires dead ordinary reads after the successful tag edge that
were already observed in the callee. It keeps the call, its failure
paths and any still-used load. Nothing establishes a persistent right
to an entry after a mutation. The report shows published facts, word
and byte comparisons, and removed loads. The analysis considers up to
16 returns and 16 uses per body, at most eight facts per summary, and
charges a module budget. Use `WITCHY_NATIVE_OPT_DISABLE=retguards` to
disable it.

Scalar and return checks follow unconditional value equivalences on
reachable edges. A packed table maps forwarded parameters to their
providers. A refresh clears the entries and reuses the storage. Heap
annotation separately checks every predecessor and records conditional
lanes with the tag values that exclude other arms. An exhausted tag
budget discards all conditional lanes for the function.

The compiler first tries to redirect edges with known outcomes after
inlining. Scalar simplification and field forwarding can then remove
the last load or calculation before a tag test. Before converting
branches to selects, the compiler checks short joins with an incoming
constant again. A known input can go directly to its arm. Unknown
inputs keep the test. Any remaining side effect, trap or use of the
payload outside its arm can prevent the rewrite. The compiler refreshes
dominance after an edge edit before consulting it again. This final
walk tries up to six joins per changed function of at most 2,048
instructions and charges up to 131,072 units per module. Inspect
`lateedges` in the report or use `WITCHY_NATIVE_OPT_DISABLE=lateedges`.

Keep jump tables through inlining, loop versioning and field promotion.
Just before code generation, the compiler groups adjacent destinations
that are identical or produce the same constant tuple at the same exit.
It can pack a single varying 64-bit integer result into one word when
the whole table fits, optionally relative to a common base. The other
result lanes must be constant and identical. Only constants followed by
a return or a jump to the same join may be bypassed. Otherwise, up to
seven ranges can use direct unsigned branches to the original arms,
preserving effects and cleanup. Larger dispatches retain the table.

Both forms preserve the default edge. A full-width tag comparison can
subsume an earlier high-bit guard only when the default destinations
agree and the intervening block just narrows the index. Decisions accept
2 to 32 entries per table, up to 32 tables per function and a combined
limit of 8,192 instructions, blocks and table edges. The module budget
is 65,536 units plus the shared code growth limit. Inspect the `dispatch`
row for range count, packed bit width and full-width comparisons, or
disable this last step with `WITCHY_NATIVE_OPT_DISABLE=dispatch`.

On ARM64 a loop that repeatedly reverses intervals of a private fixed
array may keep up to sixteen unsigned elements in one vector register.
The array must be fully initialized and its address cannot escape.
For elements wider than a byte the compiler checks all upper bytes on
entry. Any nonzero bit selects the original scalar loop. Only exchanges
can modify the array, so the check holds across iterations. Empty ranges
do no index checks. For nonempty exchanges the two endpoints are checked
in source order before the shuffle. All values are written back at their
original widths. This transformation shares the fixed-array and map
budgets. Disable either `fixedloops` or `maps` to isolate it.

Independent floating-point recurrences can execute a common prefix on
two pairs of binary64 values. Only total operations on scalar values
qualify. Every real outer iteration tests the original bound and
executes the checked counter step. Ordinarily it also recomputes the
initial values and compares the actual inputs with the predicted bits.
For functions with at most 512 checked nodes, the compiler can prove
that the remaining statements leave the counter and all captured
inputs untouched. A saved lane then supplies the exact initial values
as well as its updated state, avoiding repeated work such as division
by a scale. The report marks this case with `+saved-seeds`. Disable it
with `WITCHY_NATIVE_OPT_DISABLE=savedseeds` to keep the bit comparisons.

When a lane stops, each scalar loop resumes at its first unexecuted
iteration. Operations within each lane and effects of the outer loop
remain in source order. Multiplication by a literal positive two can
use addition of the same value to itself.

The native optimizer also recognizes a wrapping low word together with
its exact carry or borrow into the high word. It forms a two-word
operation for Cranelift. A straight-line word loop with a stable extent
can execute groups of four followed by the original scalar tail. The
copies preserve the order of loads, stores and carry propagation.
Within a group, accesses of the form `base + (index << 3)` with the
same SSA base can share the first address. The remaining copies use
byte offsets of 8, 16 and 24 in addition to the original displacement,
provided it still fits. A different base or index keeps its original
calculation. The `wordloops` report counts these accesses as `offsets`.
Disable just this part with `WITCHY_NATIVE_OPT_DISABLE=wordoffsets`.

`wordloops` also recognizes a nonzero unsigned word shifted by a fixed
1 to 63 bits per iteration, with one unit counter and no other changes.
For right shifts the count is the bit length rounded up in groups of
the shift width. Left shifts use trailing zeros instead of leading zeros.
The loop guard still handles zero, and the final word is zero. The counter
retains its original addition and overflow check. A second way to enter
the body, another possible failure or any visible effect prevents folding.
The report records these folds as `clz` or `ctz` at the loop header.

For a cursor that searches an invariant word one bit at a time, the
`scan` pass can mask the suffix and count its trailing zeros. The
`next-one` and `next-zero` cases recognize either shift direction.
The result stays between the initial cursor and the stopping bound,
and an already finished cursor stays unchanged. Reaching bit 64 with
work remaining still fails at the shift unless its exact proof site
permits omitting the check.

On little-endian ARM64, `pairs` can initialize a fresh pool, chunk or
token cell with one register-pair store. The two fully evaluated words
must cover all 16 bytes without padding. The token check precedes the
store. This uses the ordinary storage alignment, with no atomicity
guarantee. Checked allocation tracking and partial updates retain
individual stores. The pairs report counts these sites in `initialized`.

On ARM64, when one arm of an integer select is a zero-extended
comparison of the same operands as its test, code generation can
share one comparison between the two conditions. Reading the flag
as an integer leaves the condition codes available for the select.

Use `WITCHY_NATIVE_OPT_DISABLE` with `fixedloops`, `recurrences`, `double`,
`carries` or `wordloops` to isolate these changes. The report includes
fixed-array decisions under `unroll`, grouped stores under `regions`
and recurrences under `pairs`.

#### Composing numeric aggregates and loops

These release optimizations consume already admitted instances. Source
checking, proof selection, capability checks and logical frame charges
remain in force. Set `WITCHY_NATIVE_OPT=off` for the baseline pipeline or
pass comma-separated names to `WITCHY_NATIVE_OPT_DISABLE` when isolating
a decision. `WITCHY_NATIVE_OPT_REPORT` writes per-instance decisions to
a fresh file. A selection in that report can disappear in later passes.
Use `WITCHY_NATIVE_CLIF` with a function name to inspect both sides of
Cranelift's optimizer. The executable checks in
[check-optimization.py](../scripts/check-optimization.py) exercise the
rules below, including cases that must stay scalar or fail.

**Private calls.** `calleeorder` records ordinary calls during argument
analysis. After the early summary producers, it schedules callees before
their callers, keeping prior preferences within recursive components.
The same inline, private signature and frame checks apply. The previous
order is retained above 4096 instances or 32768 combined instances and
call sites, or on budget exhaustion. A small tagged wrapper can also
be made available by `tagcalls`. Disable both to isolate discovery order.

The private word convention can propagate up a chain of readers.
With `forwardwords`, the compiler revisits uses of a shared U64 or I64
address after inlining, before saving any fallback template. A callee
that now takes a word exposes an ordinary read at its caller. Stores
in the callee's private frame are permitted. A store within a distinct
exclusive plain loan can also preserve the key, but the function then
cannot supply a local-writes-only summary to its callers. Unknown
effects, observable addresses, incompatible adapters, recursive callers
already lowered or uncertain provenance keep the address convention.
The `loanvalues` report shows each decision.

The scalar pass can recover `r < n` for `r = x % n` after load forwarding.
`rembounds` requires the same unsigned divisor, matched arguments at
each incoming edge, or identical ordinary reads along a bounded path
without an intervening clobber. The original remainder still runs,
including its zero-divisor failure. This fact says nothing about
whether the selected slot has an initialized payload.

**Small values.** Before choosing storage, `arrays` recognizes complete
counted maps over two, four, six or eight U64 or F64 elements. The same
lane operations apply to homogeneous copyable records of four, six or
eight fields. Independent comparisons can feed a bit mask. `arrayinline`
prices total, field-by-field constructors and pure maps at the actual
call. Nested producers must supply each lane exactly once. Expansion is
limited to three levels, six calls and a per-function growth budget.
A failed attempt commits no changes to loans or frame accounting.
Checked operations, observable arguments and cleanup keep their
original evaluation.

For ordinary private numeric calls, `arrayabi` passes complete aggregates
in pairs of lanes and returns up to two such registers directly. Larger
results keep a return area. Dense computed results can use packed stores
after the final read. A partial field mask still passes just the requested
words. Both sides use the same signature plan. Task adapters and foreign
interfaces stay outside this convention. `temporaries` can also select a
word of a short array result without giving the temporary an address.
The index is evaluated after its producer and retains its bounds check.

For a typed aggregate element reached through a slice, a checked array
temporary or a live reference, `fieldloads` marks the element's cells
accessible at the original read. Unused fields can disappear after
inlining. The loads remain conditional on the original bounds and
initialization guarantees. This gives no permission to speculate a read
or to reuse one across a write. The report counts cells marked at
lowering. Inspect the final assembly to count surviving loads.

After private call planning the compiler can mark direct reads in the
first 32 entry instructions with the same permission. The entry proof
covers a fixed interval of the loan or an admitted descriptor word.
It ends at the first possible clobber and never follows a pointer into
the underlying allocation. The `fieldloads` entry report counts these
permissions separately. Final instruction selection can omit a read
that still appears in optimized CLIF.

**Checked loops.** `extentguards` can version a bounded tree of U64
loops with a common scalar extent. It tests the extent against the U32
maximum. A square in the loop condition also needs a bounded starting
index. Nested square tests require a dominating literal initialization.
The analysis bounds each index on the taken edge and verifies the next
test at every step. It proves individual products, sums and ordered
differences, including products of related indices inside an ordered
branch. A successful guard removes checks only at the established sites.
Other operations, calls and writes remain in order. Unknown steps,
escaping counters and writes to protected variables disqualify the plan.
A failed guard starts the unchanged checked loop at its first test.

`loopbounds` tracks a strict unsigned comparison between a cursor and a
fixed or carried limit after inlining and field promotion. Unchanged
pairs, a completed checked decrement and a successful range test can
preserve the relation. A validated cursor can also increase by one
without overflowing. Every unproved incoming pair goes through a
nontrapping comparison, including new values after a call. An invalid
pair enters a cold copy of the iteration. That copy can exit without
accessing the cursor, repair it, or fail at the original check after
executing the preceding effects. It returns to validation with all
current loop arguments. If every entry and latch is already proved,
the compiler needs no copy. Otherwise the copy costs at most 64 IR
instructions per repeated check and 192 in total, subject to the
module growth budget.

**Ordered byte extrema.** `extrema` uses sixteen-byte groups for strict
unsigned minima and maxima that also keep the winning index. Equal
values keep the earlier index. The output must be a private scalar or
one fixed slot of a local array. The compiler checks the extents before
reading a group. For a monotone stopping condition it finds the first
lane that improves the previous best and meets the condition, then
resumes the original scalar loop at that lane. Otherwise it reduces the
group and selects the earliest winning lane. Short inputs, failed
extent checks and tails use the scalar loop. See the `argmin` and
`argmax` entries under `scan`.

**Slice loops.** `numeric` builds a bounded expression for an element
from at most two input streams, constants, local scalars and small total
helpers. A runtime check covers both lanes of each pair. It verifies
lengths and requires disjoint access ranges or an allowed exact in-place
update. Short inputs, failed guards and odd tails use the original scalar
code. Floating-point operations keep their order within each lane.
Wrapping unsigned sums and bitwise folds combine independent lanes with
the initial accumulator exactly once.

For an ordered floating-point reduction with an independent arithmetic
term, `numeric-fold-ordered` evaluates the terms in pairs. Each pair
feeds the left accumulator one lane at a time, in index order. Addition,
subtraction and multiplication preserve the original seed and each
rounding step. There is no horizontal reassociation or contraction.
Small expressions can share one extent guard across four pairs. A lone
scalar load or a term depending on the accumulator keeps its scalar loop.

For checked U64 sums, `checkedsums` bounds the seed plus the full count
times the largest possible term, for example from a U32 load or a mask.
For wider terms a read-only reduction remembers each lane's carries and
checks the final combination. Any overflow restores the starting index
and seed and replays the original scalar loop to raise the first failure.
There is no replay after a store.

`fusion` can join an adjacent map and reduction over the same extent.
The map's stores remain visible. `mapoverwrites` can also forward a
producer's values to a second map on the same output or skip a fully
overwritten store. Other streams of the second map must be disjoint
from the output. Both counters advance together for the guarded prefix.
The original loops handle the remainder in source order. Only total
setup independent of the producer can move ahead of it.

**Storage.** `destinations` lets a private call write its full indirect
result into a local slot that cannot be reached by its arguments. It
also works for moved owners. The arguments still evaluate before the
write. An outstanding loan that could observe the slot retains a separate
return area. `sparsefields` promotes individual words in up to four
private slots of at most 512 bytes each, with at least one slot over
64 bytes and at most eight loads. It checks every access for escape
and overlap, including overwritten initializers. Only observed fields
need values at joins. `unread` tracks
read ranges across the entire body before removing private stores.
Address escape, unknown offsets, overlapping reads and stack metadata
keep affected storage live.

For a single private slot of up to 64 bytes, `localfields` can bypass
an intermediate record copy even when each field is read just once.
The compiler first checks every use for escape, overlap and exact type.
Each load must have a matching store in the same block after the last
call. Different branches can supply different values. This avoids new
block arguments and keeps ownership transfers and destructor calls in
place. The straight-line rule handles at most eight observed fields in
bodies of up to 128 instructions. Look for `local-fields` in the
`captures` report.

After field promotion, the inliner can reconsider an oversized private
leaf that returns through a caller-owned slot. It prices the remaining
instructions against the same leaf and stack exposure limits and still
charges the original body and logical frame at each call. The compiler
retains these candidates before assigning callee-specific alias regions.
This review is limited to 128 instructions and 256 values per leaf and
4,096 instructions per module. A `promoted-leaf` decision in the
`specialize` report identifies an inlined call. Disable this review with
`WITCHY_NATIVE_OPT_DISABLE=promotedleaves`.

The `leafwrappers` review runs after inlining and before attaching
callee-local alias regions. A private wrapper returning a scalar or
nothing can qualify as a `resolved-leaf` if all calls have disappeared
and at most 48 live instructions remain. A two-word result can instead
qualify for `tested-return` at a caller that tests the first word. The
wrapper must have a data-bearing direct return and exactly one remaining
direct fallback call whose results are returned unchanged. This path
requires `partial` and `tagcalls`. The fallback stays a call and argument
evaluation, loads and checks keep their order. Both reviews reject
stack slots, global values and alias regions. They allow at most 128
allocated instructions and 256 values per candidate, share 16,384
instructions of module review and charge the caller for nested frames.

The `recordtemps` pass can promote fields of small private records
initialized inside a loop. For larger bodies with at most 768 allocated
instructions, the sparse case requires up to four updated fields, each
with one definition after entry. The compiler checks that the definition
reaches each read, then charges just the edges that carry live fields
against the existing limit of 128 added arguments. An escaping address,
ambiguous initialization or overlapping store keeps the affected storage.

For a direct leaf of 49 to 64 instructions, the compiler can discount
extracts from a splat or a known inserted lane when estimating the
remaining work. The estimate must fit the normal 48-instruction limit.
Every instruction still counts toward expansion. This review costs
at most 4,096 instructions per module. Look for `forwarded-lanes` in
the same report. Use `WITCHY_NATIVE_OPT_DISABLE=laneleaves` to skip it.

At an inlined return, `joinresults` can forward a field even when
different branches supply it. Each incoming jump must end with an exact
store of that field, allowing other nonoverlapping field stores and
simple scalar operations. A missing definition, partial overlap,
unknown store or call blocks forwarding. The continuation receives the
value as a block argument. Escape analysis separately decides whether
the stores can disappear. The walk considers up to four return slots
and sixteen fields per caller, with at most four predecessors and
24 instructions per predecessor per field. It spends only remaining
specialization visits. The `forwarded` column of `specialize` counts
these fields. Disabling `joinresults` also disables `promotedleaves`.

`emptyalloc` removes a zero-byte array request only with a known allocator
grant, supported alignment and ordinary allocation mode. It produces
the runtime's aligned sentinel and can omit zero-byte releases. Checked
and allocation-observing builds keep the runtime calls. A nonempty
request still has an observable failure path, even for a local buffer.

**Calls and control flow.** `callranges` propagates scalar intervals,
slice extents and explicit sum tags through private calls. All incoming
sources, including recursive edges, must agree on a usable bound. An
unknown caller or exhausted analysis leaves the value unconstrained.
Range analysis can discharge a checked product when the operand bounds
prove the intermediate fits. `residual` follows known branch decisions
through an oversized callee and prices the reachable instructions.
The result must fit the inline limit and remove at least half the
original instructions. Argument evaluation and surviving traps remain.
For callers with at most 128 instructions and 256 values, a bounded
preview of scalar operations can reveal a computed constant argument
before the inliner chooses this path. The call still evaluates the
original computations, including checked arithmetic. The preview can
select a branch without changing the argument. Substitution also
requires an existing literal whose definition dominates the call,
including instruction order in the entry block.

On the successful edge of an equality test, `callranges` can use each
word as a bound for the other. For example, a check that two slice
lengths agree lets a loop over either length index the other slice.
These facts refer to the exact SSA values. A new load has to prove
stability separately. A conjunction can be discharged when the two
required inequalities contradict a known bound, as when a cursor
must be both below the end and at least 64 with an end at most 64.

The same pass can bound an unsigned remainder by its divisor and a bitwise
intersection by either operand. After checking `n > 0`, both `hash % n`
and `hash & (n - 1)` are valid indices for length `n`. This proves only
the range. Replacing remainder by masking would separately require a
power of two. The pass preserves the original subtraction or division
failure and considers only the exact operand versions in scope.

After inlining, `fieldmotion` can hoist a load inside a live direct
plain-data loan. A shared record containing a buffer or slice can also
provide its own stable descriptor fields. The loan must exclude interior
mutation. The pointer stored in a field grants no additional permission
to read its payload. All writes in the loop, including nested loops and
calls, must preserve the field. The `pre` pass can reuse a field or a
total arithmetic expression at a two-way join. It supplies any missing
value just before the corresponding unconditional jump. Unknown effects
block memory reuse. See the `motion` stage of `regions`. For an invariant
factor and a counter with a fixed step of magnitude one through sixteen,
`strength` can update a wrapping product on the latch. A checked overflow
result still needs its own justification.

For an exclusive record loan, `fieldmotion` can use the checked
descriptor inventory to move up to four distinct initialized words
from a group of reads to the loop preheader. The proof separates
writes to payloads and private storage from the record itself. Direct
record writes, unknown destinations, calls and ordered accesses block
this rule. It never speculates an element load, even on an empty loop.
Look for `descriptors=` at the `motion` stage. Disabling `descriptors`
or `fieldmotion` disables this rule.

**Word arithmetic and recursion.** On ARM64, `wordchains` peels a limb
to establish the incoming carry or borrow for a grouped loop. Cranelift
can forward the carry flag through successive words only when the
intervening operations preserve it and the materialized values have no
other users. Other entries and the tail use the original arithmetic.

`tailcalls` can accumulate a common wrapping sum, product or bitwise
operator in place of recursive returns. For `affine-fold` each recursive
return applies a wrapping map `m * x + term` to the recursive result.
The loop composes pending maps as a scale and offset, starting at one
and zero. Only the total multiply and add move before the self call.
The base result receives the accumulated map once. A second use of the
recursive result or a checked multiply keeps the original recursion.
For a small read-only branching
fold, `splitrecursion` separates the base case from a private continuation.
The continuation receives values already computed by the test. Inlining
the test at the remaining recursive call lets base cases avoid that call
and its register saves. Unknown effects or incompatible control flow
keep the ordinary call.

#### Scalar operations and private calls

Unsigned division by a constant nonzero divisor uses an exact scaled reciprocal
or a shift. Remainder shares the division quotient when both use the same SSA
dividend in one block. Indexed address calculations are likewise reusable
within a block. The bounds decisions and memory loads remain separate from
address calculation. Float expressions load into floating-point registers.

After inlining and merging linear blocks, the quotient pass rechecks
constant remainders against the full reciprocal recipe. This includes
the source value, correction, multiplier, shift and divisor. If the
unsigned dividend is always below the divisor, the quotient and product
are zero. If the dividend is always below twice the divisor, a single
comparison supplies the quotient and selects either the divisor or
zero for subtraction. Both decisions preserve other uses of the quotient
and the original evaluation of the dividend. The bound is tested without
doubling the divisor. These queries share the eight-rewrite limit and
charge up to 192 extra visits per body to the module budget. Look for
`small-dividend` or `single-subtraction` under `quotient`.

For a dynamic unsigned divisor the scalar pass can prove that at most
one bit is set. It follows the incoming values of a join, including loop
seeds and back edges, through shifts, doubling, products and selects.
On success a remainder becomes a mask and a quotient becomes a right
shift by the count of trailing zeros. A wrapped product or shift can
still produce zero. Keep the divide-by-zero trap unless every seed
is positive and every arithmetic step has an immediate overflow check.
In that case the continuing path has exactly one bit set. The report
records `nonzero-divisor` and the producer checks remain in place.
Each query tracks at most 32 values within the scalar work budget, with
up to eight rewrites per walk. Look for `single-bit-divisor` in the
scalar report. Disabling `bitfacts` or `quotient` disables this rewrite.

Two-word native results return directly, and unaddressed records with two
scalar fields can live in SSA. The inliner accepts small call-bearing
wrappers and charges their original frames and instruction counts. The
benchmark programs also use the library's borrowed byte output and append
paths. These library calls keep the usual capability and allocator checks.

When a direct call exposes a stack-backed argument or an indirect result,
the inliner can spend up to 16 additional instructions on the callee within
the 512-instruction caller budget. After such an inline, the
compiler forwards exact stack stores to loads along linear control flow
and removes stores from slots with no remaining readers or escaping
addresses. These passes run after proof admission. Calls and unresolved
writes invalidate the forwarding state. The pass keeps runtime memory
checks and does not treat heap accesses as stack accesses.

For local A/B builds, `WITCHY_NATIVE_INLINING=off` disables inlining and
`WITCHY_NATIVE_INLINING=baseline` selects the earlier small-body policy.
The default and `selective` select the aggregate-aware policy. In an
ARM64 diagnostic with ten million calls updating a three-field record,
the baseline and selective policies took 64.5 and 23.4 ms. Warm build
medians were 68.7 and 68.4 ms, and both binaries were 191,224 bytes.
Mandelbrot and fannkuch emitted identical assembly under both policies.
Paired spectral norm grew by 32 bytes and showed no repeatable runtime
improvement.

The following macOS ARM64 medians compare `8d2fa729` with `3de97fca`.
The runtime comparison includes the source edits in FASTA and string.
Five cached-proof builds and nine launch-to-exit runs per variant were
measured in alternating order after warm-up. All nine pairs matched stdout.

| Benchmark | Build before / after (ms) | Runtime before / after (ms) |
| --- | ---: | ---: |
| FASTA | 118.62 / 125.35 | 86.13 / 80.21 |
| Mandelbrot | 113.90 / 116.81 | 256.62 / 211.74 |
| N-body | 163.64 / 190.95 | 111.69 / 94.32 |
| Spectral norm | 174.06 / 159.80 | 34.69 / 36.03 |
| Sort | 304.50 / 276.86 | 118.84 / 122.72 |
| Map | 87.83 / 87.94 | 86.43 / 68.85 |
| Trees | 85.05 / 84.79 | 130.03 / 137.45 |
| String | 105.11 / 117.31 | 96.55 / 60.17 |
| Words | 159.34 / 142.92 | 123.13 / 93.44 |

Repeated sort, trees, and spectral measurements had overlapping ranges.
Trees reversed direction in the repeat, and sort's before/after direction
changed in a seven-variant follow-up. Treat these results as mixed.
